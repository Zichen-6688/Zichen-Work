//! 永久记忆层。
//!
//! 设计约束：**总量硬上限 3000 token**。因此记忆不是"能存多少存多少"，
//! 而是一个容量固定的缓存——新记忆要进来，就得有价值更低的记忆被淘汰。
//!
//! 三条规则：
//! 1. 写入时去重（同一事实反复出现 → 合并，提升重要度而不是新增行）。
//! 2. 注入时按预算挑选（重要度高、最近用过、新近度高的优先）。
//! 3. 超限时淘汰（综合评分最低的先出局）。

use rusqlite::params;

use super::models::{Memory, MemoryKind};
use super::{new_id, now_ms, Db};
use crate::error::AppResult;
use crate::tokens;

/// 一条候选记忆，由反思步骤产出。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCandidate {
    pub content: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default = "default_importance")]
    pub importance: i64,
}

fn default_kind() -> String {
    "fact".into()
}

fn default_importance() -> i64 {
    3
}

impl Db {
    /// 全量（未淘汰）记忆，按重要度排序。
    pub fn list_memories(&self) -> AppResult<Vec<Memory>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, content, importance, created_at, updated_at,
                    last_used_at, use_count, source_session, superseded_by
             FROM memories
             WHERE superseded_by IS NULL
             ORDER BY importance DESC, updated_at DESC",
        )?;
        let rows = stmt.query_map([], map_memory)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn memory_token_usage(&self) -> AppResult<usize> {
        Ok(self
            .list_memories()?
            .iter()
            .map(|m| tokens::estimate(&m.content) + OVERHEAD_PER_MEMORY)
            .sum())
    }

    /// 修改一条已有记忆的内容与重要度（用户在界面上直接编辑）。
    pub fn update_memory_content(&self, id: &str, content: &str, importance: i64) -> AppResult<()> {
        let content = content.trim();
        if content.is_empty() {
            return Err(crate::error::AppError::Config("记忆内容不能为空".into()));
        }
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE memories SET content = ?2, importance = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, content, importance.clamp(1, 5), now_ms()],
        )?;
        if n == 0 {
            return Err(crate::error::AppError::NotFound(format!("记忆 {id}")));
        }
        Ok(())
    }

    pub fn delete_memory(&self, id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 手工新增一条记忆（用户可在界面上直接补充）。
    pub fn add_memory(
        &self,
        content: &str,
        kind: MemoryKind,
        importance: i64,
        source_session: Option<&str>,
    ) -> AppResult<Memory> {
        let now = now_ms();
        let mem = Memory {
            id: new_id(),
            kind,
            content: content.trim().to_string(),
            importance: importance.clamp(1, 5),
            created_at: now,
            updated_at: now,
            last_used_at: 0,
            use_count: 0,
            source_session: source_session.map(str::to_string),
            superseded_by: None,
        };

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO memories
                   (id, kind, content, importance, created_at, updated_at,
                    last_used_at, use_count, source_session, superseded_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0, ?7, NULL)",
                params![
                    mem.id,
                    mem.kind.as_str(),
                    mem.content,
                    mem.importance,
                    mem.created_at,
                    mem.updated_at,
                    mem.source_session,
                ],
            )?;
        }

        Ok(mem)
    }

    /// 吸收一批候选记忆，并在超出预算时执行淘汰。
    ///
    /// 返回 (新增数, 合并数, 淘汰数)。
    pub fn learn(&self, candidates: &[MemoryCandidate], session_id: Option<&str>, max_tokens: usize) -> AppResult<(usize, usize, usize)> {
        let mut added = 0;
        let mut merged = 0;

        for cand in candidates {
            let content = cand.content.trim();
            if content.is_empty() {
                continue;
            }
            // 过长的候选多半是模型跑偏写成了段落，不适合固定容量的记忆层。
            if tokens::estimate(content) > MAX_SINGLE_MEMORY_TOKENS {
                continue;
            }

            match self.find_similar(content)? {
                Some(existing) => {
                    // 同一事实再次出现 → 视为"更重要了"，抬升权值而非新增。
                    let bump = (existing.importance + 1).min(5);
                    let merged_content = if content.chars().count() > existing.content.chars().count()
                    {
                        content.to_string()
                    } else {
                        existing.content.clone()
                    };
                    let conn = self.conn.lock().unwrap();
                    conn.execute(
                        "UPDATE memories SET content = ?2, importance = ?3, updated_at = ?4
                         WHERE id = ?1",
                        params![existing.id, merged_content, bump, now_ms()],
                    )?;
                    merged += 1;
                }
                None => {
                    self.add_memory(
                        content,
                        MemoryKind::parse(&cand.kind),
                        cand.importance,
                        session_id,
                    )?;
                    added += 1;
                }
            }
        }

        let evicted = self.enforce_budget(max_tokens)?;
        Ok((added, merged, evicted))
    }

    /// 用归一化后的内容做近似去重。
    ///
    /// 不走向量检索：记忆条目都是短句，字符级归一化后的包含关系
    /// 已经能覆盖绝大多数"同一件事换个说法"的情况，且零依赖。
    fn find_similar(&self, content: &str) -> AppResult<Option<Memory>> {
        let needle = normalize_for_compare(content);
        if needle.is_empty() {
            return Ok(None);
        }

        for m in self.list_memories()? {
            let hay = normalize_for_compare(&m.content);
            if hay.is_empty() {
                continue;
            }
            if hay == needle || hay.contains(&needle) || needle.contains(&hay) {
                return Ok(Some(m));
            }
        }
        Ok(None)
    }

    /// 渲染成注入 system prompt 的 Markdown 块。
    ///
    /// 返回 `None` 表示没有记忆可注入。
    pub fn render_for_prompt(&self, max_tokens: usize) -> AppResult<Option<String>> {
        let selected = self.select_within_budget(max_tokens)?;
        if selected.is_empty() {
            return Ok(None);
        }

        // 按类别分节，让模型一眼看出哪些是偏好、哪些是事实。
        let mut buf = String::from("## 关于用户的长期记忆\n");
        buf.push_str("（以下为跨会话累积的稳定信息，无需复述，直接运用）\n\n");

        for (label, kind) in [
            ("偏好", MemoryKind::Preference),
            ("事实", MemoryKind::Fact),
            ("流程", MemoryKind::Procedure),
            ("经验", MemoryKind::Lesson),
        ] {
            let items: Vec<&Memory> = selected.iter().filter(|m| m.kind == kind).collect();
            if items.is_empty() {
                continue;
            }
            buf.push_str(&format!("**{label}**\n"));
            for m in items {
                buf.push_str(&format!("- {}\n", m.content.trim()));
            }
            buf.push('\n');
        }

        Ok(Some(buf))
    }

    /// 按预算挑选要注入的记忆（重要度 → 新近度 → 使用频次）。
    fn select_within_budget(&self, max_tokens: usize) -> AppResult<Vec<Memory>> {
        let mut all = self.list_memories()?;
        let now = now_ms();
        all.sort_by(|a, b| {
            score(b, now)
                .partial_cmp(&score(a, now))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut out = Vec::new();
        let mut used = 0usize;
        for m in all {
            let cost = tokens::estimate(&m.content) + OVERHEAD_PER_MEMORY;
            if used + cost > max_tokens {
                continue;
            }
            used += cost;
            out.push(m);
        }

        self.touch(&out)?;
        Ok(out)
    }

    /// 记录"这条记忆被用到了"，供后续评分参考。
    fn touch(&self, used: &[Memory]) -> AppResult<()> {
        if used.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        let conn = self.conn.lock().unwrap();
        for m in used {
            conn.execute(
                "UPDATE memories SET last_used_at = ?2, use_count = use_count + 1 WHERE id = ?1",
                params![m.id, now],
            )?;
        }
        Ok(())
    }

    /// 淘汰：只要总量超过预算，就反复移除评分最低的一条。
    ///
    /// 返回被淘汰的条数。这是"硬上限"的最终保证。
    pub fn enforce_budget(&self, max_tokens: usize) -> AppResult<usize> {
        let mut all = self.list_memories()?;
        let total: usize = all
            .iter()
            .map(|m| tokens::estimate(&m.content) + OVERHEAD_PER_MEMORY)
            .sum();
        if total <= max_tokens {
            return Ok(0);
        }

        let now = now_ms();
        all.sort_by(|a, b| {
            score(a, now)
                .partial_cmp(&score(b, now))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut remaining = total;
        let mut victims = Vec::new();
        for m in all {
            if remaining <= max_tokens {
                break;
            }
            remaining -= tokens::estimate(&m.content) + OVERHEAD_PER_MEMORY;
            victims.push(m.id);
        }

        let conn = self.conn.lock().unwrap();
        for id in &victims {
            conn.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
        }
        Ok(victims.len())
    }
}

/// 每条记忆在提示词里还要带上 "- " 与换行，计入预算。
const OVERHEAD_PER_MEMORY: usize = 2;

/// 单条记忆不得超过预算的 1/10——否则一条就能挤掉整个记忆层。
const MAX_SINGLE_MEMORY_TOKENS: usize = 300;

/// 为归一化比较做的小写化 + 去标点。
fn normalize_for_compare(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !is_punct(*c))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn is_punct(c: char) -> bool {
    matches!(c,
        '，' | '。' | '、' | '；' | '：' | '？' | '！' | '“' | '”' | '‘' | '’'
        | '（' | '）' | '《' | '》' | '【' | '】' | '—' | '…' | '·'
        | ',' | '.' | ';' | ':' | '?' | '!' | '"' | '\'' | '(' | ')' | '-' | '_'
    )
}

/// 记忆的保留价值。越大的越该留下。
///
/// 重要度占主导；最近用过的、新近产生的加权。
fn score(m: &Memory, now: i64) -> f64 {
    let importance = m.importance as f64;

    // 使用频次：对数压缩，避免高频低价值的记忆长期霸占容量。
    let usage = ((m.use_count.max(0) as f64) + 1.0).ln();

    // 新近度：30 天半衰期。
    let age_days = ((now - m.updated_at).max(0) as f64) / 86_400_000.0;
    let recency = 0.5_f64.powf(age_days / 30.0);

    importance * 2.0 + usage * 0.8 + recency * 1.5
}

fn map_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    let kind: String = row.get(1)?;
    Ok(Memory {
        id: row.get(0)?,
        kind: MemoryKind::parse(&kind),
        content: row.get(2)?,
        importance: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        last_used_at: row.get(6)?,
        use_count: row.get(7)?,
        source_session: row.get(8)?,
        superseded_by: row.get(9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(content: &str, importance: i64) -> MemoryCandidate {
        MemoryCandidate {
            content: content.into(),
            kind: "fact".into(),
            importance,
        }
    }

    #[test]
    fn learns_and_renders() {
        let db = Db::open_in_memory().unwrap();
        db.learn(&[cand("用户偏好用中文回复", 4)], None, 3000)
            .unwrap();
        let rendered = db.render_for_prompt(3000).unwrap().unwrap();
        assert!(rendered.contains("用户偏好用中文回复"));
    }

    #[test]
    fn duplicate_bumps_importance_instead_of_adding_row() {
        let db = Db::open_in_memory().unwrap();
        db.learn(&[cand("用户的时区是 UTC+8", 2)], None, 3000).unwrap();
        let (added, merged, _) = db
            .learn(&[cand("用户的时区是UTC+8", 2)], None, 3000)
            .unwrap();

        assert_eq!(added, 0, "近似重复不应新增");
        assert_eq!(merged, 1);
        let all = db.list_memories().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].importance, 3, "重复出现应提升重要度");
    }

    #[test]
    fn enforces_hard_token_budget() {
        let db = Db::open_in_memory().unwrap();
        // 塞入远超预算的记忆
        let many: Vec<MemoryCandidate> = (0..80)
            .map(|i| cand(&format!("这是一条用于填充容量的测试记忆编号{i}"), 3))
            .collect();
        db.learn(&many, None, 500).unwrap();

        let usage = db.memory_token_usage().unwrap();
        assert!(usage <= 500, "记忆层用量 {usage} 超出预算 500");
    }

    #[test]
    fn keeps_high_importance_when_evicting() {
        let db = Db::open_in_memory().unwrap();
        db.add_memory("低价值琐事内容", MemoryKind::Fact, 1, None)
            .unwrap();
        db.add_memory("用户是资深 Rust 工程师", MemoryKind::Fact, 5, None)
            .unwrap();

        // 预算只够放下大约一条
        db.enforce_budget(20).unwrap();

        let left = db.list_memories().unwrap();
        assert!(
            left.iter().any(|m| m.content.contains("资深 Rust")),
            "高重要度记忆不应被淘汰，剩余: {left:?}"
        );
    }

    #[test]
    fn rejects_oversized_candidate() {
        let db = Db::open_in_memory().unwrap();
        let huge = "很长的一段内容".repeat(500);
        let (added, _, _) = db.learn(&[cand(&huge, 3)], None, 3000).unwrap();
        assert_eq!(added, 0, "超长候选应被拒绝");
    }

    #[test]
    fn render_is_none_when_empty() {
        let db = Db::open_in_memory().unwrap();
        assert!(db.render_for_prompt(3000).unwrap().is_none());
    }
}
