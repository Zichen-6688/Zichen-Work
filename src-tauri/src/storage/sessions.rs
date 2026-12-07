//! 会话与消息的读写。

use rusqlite::{params, OptionalExtension};

use super::models::{Message, MessageMeta, Role, Session};
use super::{new_id, now_ms, Db};
use crate::error::{AppError, AppResult};

impl Db {
    // ---------------------------------------------------------------- 会话

    pub fn create_session(
        &self,
        title: Option<&str>,
        workspace_root: Option<&str>,
        model_id: Option<&str>,
    ) -> AppResult<Session> {
        let now = now_ms();
        let session = Session {
            id: new_id(),
            title: title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or("新对话")
                .to_string(),
            created_at: now,
            updated_at: now,
            workspace_root: workspace_root.map(str::to_string),
            model_id: model_id.map(str::to_string),
            pinned: false,
            archived: false,
            message_count: 0,
        };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, created_at, updated_at, workspace_root, model_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session.id,
                session.title,
                session.created_at,
                session.updated_at,
                session.workspace_root,
                session.model_id,
            ],
        )?;
        Ok(session)
    }

    pub fn list_sessions(&self, include_archived: bool) -> AppResult<Vec<Session>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT s.id, s.title, s.created_at, s.updated_at, s.workspace_root,
                    s.model_id, s.pinned, s.archived,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id)
             FROM sessions s
             WHERE (?1 = 1 OR s.archived = 0)
             ORDER BY s.pinned DESC, s.updated_at DESC",
        )?;
        let rows = stmt.query_map(params![include_archived as i32], map_session)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn get_session(&self, id: &str) -> AppResult<Session> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT s.id, s.title, s.created_at, s.updated_at, s.workspace_root,
                    s.model_id, s.pinned, s.archived,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id)
             FROM sessions s WHERE s.id = ?1",
            params![id],
            map_session,
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("会话 {id}")))
    }

    pub fn rename_session(&self, id: &str, title: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, title, now_ms()],
        )?;
        if n == 0 {
            return Err(AppError::NotFound(format!("会话 {id}")));
        }
        Ok(())
    }

    pub fn set_session_flags(
        &self,
        id: &str,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(p) = pinned {
            conn.execute(
                "UPDATE sessions SET pinned = ?2 WHERE id = ?1",
                params![id, p as i32],
            )?;
        }
        if let Some(a) = archived {
            conn.execute(
                "UPDATE sessions SET archived = ?2 WHERE id = ?1",
                params![id, a as i32],
            )?;
        }
        Ok(())
    }

    /// 设置会话的工作目录。`None` 表示该会话使用沙箱模式。
    pub fn set_session_workspace(&self, id: &str, root: Option<&str>) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE sessions SET workspace_root = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, root, now_ms()],
        )?;
        if n == 0 {
            return Err(AppError::NotFound(format!("会话 {id}")));
        }
        Ok(())
    }

    pub fn set_session_model(&self, id: &str, model_id: Option<&str>) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET model_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, model_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 按标题 / 消息内容模糊搜索会话。
    pub fn search_sessions(&self, query: &str, limit: usize) -> AppResult<Vec<Session>> {
        let like = format!("%{}%", query.trim());
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT s.id, s.title, s.created_at, s.updated_at, s.workspace_root,
                    s.model_id, s.pinned, s.archived,
                    (SELECT COUNT(*) FROM messages m2 WHERE m2.session_id = s.id)
             FROM sessions s
             LEFT JOIN messages m ON m.session_id = s.id
             WHERE s.title LIKE ?1 OR m.content LIKE ?1
             ORDER BY s.updated_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![like, limit as i64], map_session)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ---------------------------------------------------------------- 消息

    pub fn append_message(
        &self,
        session_id: &str,
        role: Role,
        content: &str,
        meta: &MessageMeta,
    ) -> AppResult<Message> {
        let msg = Message {
            id: new_id(),
            session_id: session_id.to_string(),
            role,
            content: content.to_string(),
            created_at: now_ms(),
            meta: meta.clone(),
        };

        let meta_json = serde_json::to_string(&msg.meta)?;
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO messages (id, session_id, role, content, created_at, meta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                msg.id,
                msg.session_id,
                msg.role.as_str(),
                msg.content,
                msg.created_at,
                meta_json,
            ],
        )?;
        tx.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![session_id, msg.created_at],
        )?;
        tx.commit()?;
        Ok(msg)
    }

    pub fn update_message(
        &self,
        id: &str,
        content: &str,
        meta: &MessageMeta,
    ) -> AppResult<()> {
        let meta_json = serde_json::to_string(meta)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET content = ?2, meta = ?3 WHERE id = ?1",
            params![id, content, meta_json],
        )?;
        Ok(())
    }

    /// 按时间正序取回会话内的消息。`limit` 为 `None` 时取全部。
    pub fn list_messages(&self, session_id: &str, limit: Option<usize>) -> AppResult<Vec<Message>> {
        let conn = self.conn.lock().unwrap();

        // 取"最近 N 条"需要先倒序再翻回来，否则拿到的是最旧的 N 条。
        // `SELECT *` 不含隐藏的 rowid 列，必须显式取别名才能在子查询外排序。
        let sql = match limit {
            Some(_) => {
                "SELECT id, session_id, role, content, created_at, meta
                 FROM (SELECT id, session_id, role, content, created_at, meta, rowid AS rid
                       FROM messages WHERE session_id = ?1
                       ORDER BY created_at DESC, rid DESC LIMIT ?2)
                 ORDER BY created_at ASC, rid ASC"
            }
            None => {
                "SELECT id, session_id, role, content, created_at, meta
                 FROM messages WHERE session_id = ?1
                 ORDER BY created_at ASC, rowid ASC"
            }
        };

        let mut stmt = conn.prepare(sql)?;
        let rows = match limit {
            Some(l) => stmt
                .query_map(params![session_id, l as i64], map_message)?
                .collect::<Result<Vec<_>, _>>()?,
            None => stmt
                .query_map(params![session_id], map_message)?
                .collect::<Result<Vec<_>, _>>()?,
        };
        Ok(rows)
    }

    /// 删除某条消息及其之后的所有消息，用于"重新生成"。
    pub fn truncate_from(&self, session_id: &str, message_id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        let anchor: Option<i64> = conn
            .query_row(
                "SELECT created_at FROM messages WHERE id = ?1 AND session_id = ?2",
                params![message_id, session_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(anchor) = anchor else {
            return Err(AppError::NotFound(format!("消息 {message_id}")));
        };
        conn.execute(
            "DELETE FROM messages WHERE session_id = ?1 AND created_at >= ?2",
            params![session_id, anchor],
        )?;
        Ok(())
    }

    pub fn delete_message(&self, id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM messages WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 会话尚无标题时，用首条用户消息自动命名。
    pub fn autotitle_if_default(&self, session_id: &str, seed: &str) -> AppResult<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let current: Option<String> = conn
            .query_row(
                "SELECT title FROM sessions WHERE id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;

        let Some(current) = current else {
            return Ok(None);
        };
        if current != "新对话" && !current.trim().is_empty() {
            return Ok(None);
        }

        let title = derive_title(seed);
        conn.execute(
            "UPDATE sessions SET title = ?2 WHERE id = ?1",
            params![session_id, title],
        )?;
        Ok(Some(title))
    }
}

/// 从首条消息里截出一个像标题的短句。
fn derive_title(seed: &str) -> String {
    let cleaned: String = seed
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(seed)
        .trim()
        .trim_start_matches(|c: char| c == '#' || c == '-' || c == '*' || c.is_whitespace())
        .to_string();

    let mut out: String = cleaned.chars().take(24).collect();
    if cleaned.chars().count() > 24 {
        out.push('…');
    }
    if out.is_empty() {
        "新对话".into()
    } else {
        out
    }
}

fn map_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        title: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        workspace_root: row.get(4)?,
        model_id: row.get(5)?,
        pinned: row.get::<_, i32>(6)? != 0,
        archived: row.get::<_, i32>(7)? != 0,
        message_count: row.get(8)?,
    })
}

fn map_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let meta_raw: String = row.get(5)?;
    // meta 解析失败不该让整条会话打不开——退化成空载荷。
    let meta = serde_json::from_str::<MessageMeta>(&meta_raw).unwrap_or_default();
    let role_raw: String = row.get(2)?;
    Ok(Message {
        id: row.get(0)?,
        session_id: row.get(1)?,
        role: Role::parse(&role_raw),
        content: row.get(3)?,
        created_at: row.get(4)?,
        meta,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::open_in_memory().unwrap()
    }

    #[test]
    fn session_roundtrip_and_autotitle() {
        let db = db();
        let s = db.create_session(None, None, None).unwrap();
        assert_eq!(s.title, "新对话");

        let t = db
            .autotitle_if_default(&s.id, "帮我把这个季度的销售数据整理成表格\n第二行")
            .unwrap();
        assert!(t.is_some());
        assert!(db.get_session(&s.id).unwrap().title.starts_with("帮我把这个季度"));

        // 第二次调用不应覆盖已有标题
        assert!(db
            .autotitle_if_default(&s.id, "完全不同的内容")
            .unwrap()
            .is_none());
    }

    #[test]
    fn messages_ordered_and_truncatable() {
        let db = db();
        let s = db.create_session(None, None, None).unwrap();
        let m1 = db
            .append_message(&s.id, Role::User, "第一条", &MessageMeta::default())
            .unwrap();
        db.append_message(&s.id, Role::Assistant, "第二条", &MessageMeta::default())
            .unwrap();
        db.append_message(&s.id, Role::User, "第三条", &MessageMeta::default())
            .unwrap();

        let all = db.list_messages(&s.id, None).unwrap();
        assert_eq!(
            all.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["第一条", "第二条", "第三条"]
        );

        db.truncate_from(&s.id, &m1.id).unwrap();
        assert!(db.list_messages(&s.id, None).unwrap().is_empty());
    }

    #[test]
    fn limit_returns_newest_not_oldest() {
        let db = db();
        let s = db.create_session(None, None, None).unwrap();
        for i in 0..10 {
            db.append_message(&s.id, Role::User, &format!("msg{i}"), &MessageMeta::default())
                .unwrap();
        }
        let last3 = db.list_messages(&s.id, Some(3)).unwrap();
        assert_eq!(
            last3.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["msg7", "msg8", "msg9"]
        );
    }

    #[test]
    fn session_delete_cascades_to_messages() {
        let db = db();
        let s = db.create_session(None, None, None).unwrap();
        db.append_message(&s.id, Role::User, "hi", &MessageMeta::default())
            .unwrap();
        db.delete_session(&s.id).unwrap();
        assert!(db.list_messages(&s.id, None).unwrap().is_empty());
    }
}
