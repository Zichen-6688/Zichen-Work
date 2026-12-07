//! 记忆相关工具：主动回忆与主动记录。
//!
//! 记忆层本身在 [`crate::storage::memory`]；这里只是把它暴露成模型可调用的工具。
//! 由于记忆层总量被限制在 3000 token，`remember` 必须克制——
//! 工具描述里已明确要求只记录稳定信息，这里再做一道长度闸门。

use serde_json::Value;

use super::{ToolEnv, ToolOutcome, arg_str};
use crate::error::{AppError, AppResult};
use crate::storage::models::MemoryKind;
use crate::tokens;

/// 单条记忆的 token 上限，与淘汰策略保持一致。
const MAX_MEMORY_TOKENS: usize = 300;

pub fn recall(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let query = arg_str(args, "query")?;
    let needle = normalize(&query);
    if needle.is_empty() {
        return Err(AppError::Config("回忆关键词不能为空".into()));
    }

    let all = env.db.list_memories()?;
    let matched: Vec<_> = all
        .iter()
        .filter(|m| normalize(&m.content).contains(&needle))
        .collect();

    if matched.is_empty() {
        // 明确告知"没有"，而不是让模型以为工具失败了。
        return Ok(ToolOutcome::text(format!(
            "记忆层中没有与「{query}」相关的条目。"
        )));
    }

    let mut body = format!("与「{query}」相关的记忆：\n");
    for m in &matched {
        body.push_str(&format!("- [{}] {}\n", m.kind.as_str(), m.content));
    }

    Ok(ToolOutcome::text(body))
}

pub fn remember(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let content = arg_str(args, "content")?;
    let content = content.trim();

    if content.is_empty() {
        return Err(AppError::Config("记忆内容不能为空".into()));
    }

    let cost = tokens::estimate(content);
    if cost > MAX_MEMORY_TOKENS {
        return Err(AppError::Config(format!(
            "记忆条目过长（约 {cost} token，上限 {MAX_MEMORY_TOKENS}）。\
             记忆层容量有限，请压缩成一句话再记录。"
        )));
    }

    let kind = args
        .get("kind")
        .and_then(|v| v.as_str())
        .map(MemoryKind::parse)
        .unwrap_or(MemoryKind::Fact);

    let importance = args
        .get("importance")
        .and_then(|v| v.as_i64())
        .unwrap_or(3)
        .clamp(1, 5);

    let mem = env
        .db
        .add_memory(content, kind, importance, Some(&env.session_id))?;

    // 新增可能让记忆层超限，立即执行淘汰以保证硬上限。
    let evicted = env.db.enforce_budget(env.memory_budget)?;

    let mut msg = format!("已记住：[{}] {}", mem.kind.as_str(), mem.content);
    if evicted > 0 {
        msg.push_str(&format!(
            "\n（记忆层已达容量上限，淘汰了 {evicted} 条价值较低的旧记忆）"
        ));
    }

    Ok(ToolOutcome::text(msg))
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env() -> (tempfile::TempDir, ToolEnv) {
        let dir = tempfile::tempdir().unwrap();
        let env = super::super::test_env(dir.path());
        (dir, env)
    }

    #[test]
    fn remember_then_recall() {
        let (_d, env) = env();

        let out = remember(
            &env,
            &json!({"content": "用户偏好用中文回复", "kind": "preference", "importance": 5}),
        )
        .unwrap();
        assert!(out.content.contains("已记住"));

        let found = recall(&env, &json!({"query": "中文"})).unwrap();
        assert!(found.content.contains("用户偏好用中文回复"));
    }

    #[test]
    fn recall_miss_is_explicit_not_an_error() {
        let (_d, env) = env();
        let out = recall(&env, &json!({"query": "从未记录过的主题"})).unwrap();
        assert!(out.content.contains("没有"));
    }

    #[test]
    fn recall_matches_across_spacing() {
        let (_d, env) = env();
        remember(&env, &json!({"content": "用户的时区是 UTC+8"})).unwrap();
        // 查询时去掉空格也应命中
        let out = recall(&env, &json!({"query": "UTC+8"})).unwrap();
        assert!(out.content.contains("UTC+8"));
    }

    #[test]
    fn rejects_oversized_memory() {
        let (_d, env) = env();
        let huge = "很长的内容".repeat(300);
        let err = remember(&env, &json!({"content": huge})).unwrap_err();
        assert!(err.to_string().contains("过长"), "应拒绝超长记忆: {err}");
    }

    #[test]
    fn rejects_empty_memory() {
        let (_d, env) = env();
        assert!(remember(&env, &json!({"content": "   "})).is_err());
    }

    #[test]
    fn importance_is_clamped_to_valid_range() {
        let (_d, env) = env();
        let out = remember(&env, &json!({"content": "某条事实", "importance": 99})).unwrap();
        assert!(out.content.contains("某条事实"));

        let all = env.db.list_memories().unwrap();
        assert_eq!(all[0].importance, 5, "越界的重要度应被夹到 5");
    }

    #[test]
    fn remember_enforces_layer_budget() {
        let (_d, env) = env();
        // 连续写入直到超过 3K token 预算
        for i in 0..200 {
            let _ = remember(
                &env,
                &json!({"content": format!("用于填充记忆容量的测试条目编号 {i}，内容需要足够长")}),
            );
        }
        let usage = env.db.memory_token_usage().unwrap();
        assert!(
            usage <= env.memory_budget,
            "记忆层用量 {usage} 超出预算 {}",
            env.memory_budget
        );
    }
}
