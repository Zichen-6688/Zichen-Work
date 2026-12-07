//! `set_todo_list`：让助手把多步工作拆成一份用户看得见的清单。
//!
//! 语义与 Kimi Code 的 `SetTodoList` / Claude Code 的 `TodoWrite` 一致：
//! **整体替换**——每次提交完整清单，未列出的旧项即被删除，空数组即清空，
//! 省略参数则只查询。
//!
//! 刻意不进 `is_mutating`：它只写本会话的进度数据，不碰文件系统、不消耗额度、
//! 不产生无人值守行为。把它纳入审批会让手动批准模式下的多步任务被弹窗淹没。

use serde_json::Value;

use super::{ToolEnv, ToolOutcome};
use crate::error::{AppError, AppResult};
use crate::storage::models::{Todo, TodoStatus};
use crate::storage::todos::{MAX_TODO_CHARS, MAX_TODOS_PER_SESSION, NewTodo};

pub fn set_todo_list(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    // 省略 todos 参数 = 只查询，不改动（也不推事件）。
    let raw = match args.get("todos") {
        None | Some(Value::Null) => {
            let todos = env.db.list_todos(&env.session_id)?;
            let display = summarize(&todos);
            return Ok(ToolOutcome {
                content: format!("{}\n\n{}", display, render(&todos)),
                display,
                todos: None,
                ..Default::default()
            });
        }
        Some(v) => v,
    };

    let items = parse_items(raw)?;
    let todos = env.db.replace_todos(&env.session_id, &items)?;

    let display = summarize(&todos);
    Ok(ToolOutcome {
        content: format!("{display}\n\n{}", render(&todos)),
        display,
        todos: Some(todos),
        ..Default::default()
    })
}

/// 把模型给的数组解析成待办条目，逐项严格校验。
///
/// 一律**拒绝**而不是静默纠正：模型写错了状态值却得到"成功"的回执，
/// 会让它以为清单已经更新，这种分歧事后极难排查。
fn parse_items(raw: &Value) -> AppResult<Vec<NewTodo>> {
    let array = raw
        .as_array()
        .ok_or_else(|| AppError::Config("todos 必须是一个数组".into()))?;

    if array.len() > MAX_TODOS_PER_SESSION {
        return Err(AppError::Config(format!(
            "待办最多 {MAX_TODOS_PER_SESSION} 条，当前提交了 {} 条。\
             清单是给用户看的进度条，请把粒度合并得粗一些。",
            array.len()
        )));
    }

    let mut items = Vec::with_capacity(array.len());
    let mut in_progress = 0;

    for (idx, item) in array.iter().enumerate() {
        let nth = idx + 1;

        let content = item
            .get("content")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::Config(format!("第 {nth} 项缺少 content，或内容为空"))
            })?;

        if content.chars().count() > MAX_TODO_CHARS {
            return Err(AppError::Config(format!(
                "第 {nth} 项超过 {MAX_TODO_CHARS} 字，请压缩成一句话"
            )));
        }

        let status = match item.get("status").and_then(|v| v.as_str()) {
            None => TodoStatus::Pending,
            Some(s) => TodoStatus::parse(s).ok_or_else(|| {
                AppError::Config(format!(
                    "第 {nth} 项的状态「{s}」无法识别，只能是 pending / in_progress / done"
                ))
            })?,
        };

        if status == TodoStatus::InProgress {
            in_progress += 1;
        }

        items.push(NewTodo {
            content: content.to_string(),
            status: status.as_str().to_string(),
        });
    }

    // "正在做"同一时刻只能有一条——进度条要靠它回答"现在到哪一步了"。
    if in_progress > 1 {
        return Err(AppError::Config(format!(
            "有 {in_progress} 项同时标记为 in_progress，但同一时刻只能有一项正在做。\
             请把其余项改回 pending。"
        )));
    }

    Ok(items)
}

/// 一句话摘要，同时用于工具卡片的显示与前端进度条。
fn summarize(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "待办清单为空".into();
    }

    let done = todos.iter().filter(|t| t.status == TodoStatus::Done).count();
    let mut text = format!("待办 {done}/{} 已完成", todos.len());

    if let Some(current) = todos.iter().find(|t| t.status == TodoStatus::InProgress) {
        text.push_str(&format!(" · 正在做：{}", current.content));
    }
    text
}

/// 渲染成模型可读的清单，让它在后续回合里看得见自己的进度。
fn render(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "当前没有待办。".into();
    }

    todos
        .iter()
        .map(|t| {
            let mark = match t.status {
                TodoStatus::Pending => "[ ]",
                TodoStatus::InProgress => "[>]",
                TodoStatus::Done => "[x]",
            };
            format!("{mark} {}", t.content)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env() -> (ToolEnv, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (crate::tools::test_env(dir.path()), dir)
    }

    fn content_of(out: &ToolOutcome) -> String {
        out.content.clone()
    }

    #[test]
    fn writes_a_list_and_reports_progress() {
        let (env, _dir) = env();

        let out = set_todo_list(
            &env,
            &json!({ "todos": [
                { "content": "读代码", "status": "done" },
                { "content": "改实现", "status": "in_progress" },
                { "content": "跑测试" }
            ]}),
        )
        .unwrap();

        assert_eq!(out.display, "待办 1/3 已完成 · 正在做：改实现");
        assert!(content_of(&out).contains("[x] 读代码"));
        assert!(content_of(&out).contains("[>] 改实现"));
        assert!(content_of(&out).contains("[ ] 跑测试"));

        let stored = out.todos.expect("写入后要带回完整清单");
        assert_eq!(stored.len(), 3);
        assert_eq!(stored[2].status, TodoStatus::Pending, "缺省状态为 pending");
    }

    #[test]
    fn omitting_todos_only_queries() {
        let (env, _dir) = env();
        set_todo_list(&env, &json!({ "todos": [{ "content": "一件事" }] })).unwrap();

        let out = set_todo_list(&env, &json!({})).unwrap();

        assert!(content_of(&out).contains("一件事"));
        assert!(out.todos.is_none(), "查询不应触发前端刷新");
    }

    #[test]
    fn an_empty_array_clears_the_list() {
        let (env, _dir) = env();
        set_todo_list(&env, &json!({ "todos": [{ "content": "一件事" }] })).unwrap();

        let out = set_todo_list(&env, &json!({ "todos": [] })).unwrap();

        assert_eq!(out.display, "待办清单为空");
        assert_eq!(out.todos.unwrap().len(), 0);
        assert!(env.db.list_todos(&env.session_id).unwrap().is_empty());
    }

    #[test]
    fn a_later_call_replaces_the_earlier_list() {
        let (env, _dir) = env();
        set_todo_list(&env, &json!({ "todos": [{ "content": "旧的" }] })).unwrap();

        set_todo_list(&env, &json!({ "todos": [{ "content": "新的" }] })).unwrap();

        let stored = env.db.list_todos(&env.session_id).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].content, "新的");
    }

    #[test]
    fn two_in_progress_items_are_rejected() {
        let (env, _dir) = env();
        let err = set_todo_list(
            &env,
            &json!({ "todos": [
                { "content": "一", "status": "in_progress" },
                { "content": "二", "status": "in_progress" }
            ]}),
        )
        .unwrap_err();

        assert!(err.to_string().contains("只能有一项"));
        assert!(env.db.list_todos(&env.session_id).unwrap().is_empty(), "拒绝时不应写入");
    }

    #[test]
    fn an_unknown_status_is_rejected_rather_than_silently_corrected() {
        let (env, _dir) = env();
        let err = set_todo_list(
            &env,
            &json!({ "todos": [{ "content": "一", "status": "in_progres" }] }),
        )
        .unwrap_err();

        assert!(err.to_string().contains("无法识别"));
    }

    #[test]
    fn empty_or_oversized_content_is_rejected() {
        let (env, _dir) = env();

        assert!(
            set_todo_list(&env, &json!({ "todos": [{ "content": "   " }] })).is_err(),
            "空内容应被拒绝"
        );
        assert!(
            set_todo_list(
                &env,
                &json!({ "todos": [{ "content": "x".repeat(MAX_TODO_CHARS + 1) }] })
            )
            .is_err(),
            "超长内容应被拒绝"
        );
    }

    #[test]
    fn too_many_items_are_rejected() {
        let (env, _dir) = env();
        let items: Vec<Value> = (0..MAX_TODOS_PER_SESSION + 1)
            .map(|i| json!({ "content": format!("第 {i} 项") }))
            .collect();

        let err = set_todo_list(&env, &json!({ "todos": items })).unwrap_err();
        assert!(err.to_string().contains("最多"));
    }

    #[test]
    fn a_non_array_is_rejected() {
        let (env, _dir) = env();
        assert!(set_todo_list(&env, &json!({ "todos": "第一步" })).is_err());
    }

    /// 待办严格按会话隔离——这正是把它挂到环境上的意义。
    #[test]
    fn lists_are_isolated_between_sessions() {
        let (env, _dir) = env();
        set_todo_list(&env, &json!({ "todos": [{ "content": "本会话的事" }] })).unwrap();

        let other = env.db.list_todos("另一个会话").unwrap();
        assert!(other.is_empty());
    }
}
