//! `create_task`：让模型把「以后定期做某事」的意图落成一条真实的定时任务。
//!
//! 这是**写操作**（见 `tools::is_mutating`）：任务会在无人值守时自动执行，
//! 而它调用的工具里包含 `run_command`。手动批准模式下每次创建都会弹窗，
//! 且批准框里不给"同类都允许"的选项——批准一次「每天 9 点跑」不应等于
//! 永久放行此后所有定时任务。
//!
//! 任务一律绑定到**当前会话**（`env.session_id`），schema 里刻意不暴露
//! `session_id`：模型没有能力把任务写进别的对话。

use chrono::{Local, NaiveDateTime, TimeZone};
use serde_json::Value;

use super::{ToolEnv, ToolOutcome, arg_str, arg_usize};
use crate::error::{AppError, AppResult};
use crate::storage::tasks::NewTask;

/// 单个会话能创建的任务数上限。
///
/// 定时任务会持续消耗额度，给它一道闸门，避免模型在一次对话里批量造任务。
const MAX_TASKS_PER_SESSION: usize = 10;

/// 任务指令的长度上限。执行时这是一段独立的 prompt，过长通常意味着
/// 模型把整段对话都塞了进来。
const MAX_PROMPT_CHARS: usize = 2_000;

pub fn create(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let name = arg_str(args, "name")?.trim().to_string();
    let prompt = arg_str(args, "prompt")?.trim().to_string();
    let schedule = arg_str(args, "schedule")?.trim().to_string();

    if name.is_empty() {
        return Err(AppError::Config("任务名称不能为空".into()));
    }
    if prompt.is_empty() {
        return Err(AppError::Config("任务指令不能为空".into()));
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(AppError::Config(format!(
            "任务指令过长（{} 字，上限 {MAX_PROMPT_CHARS} 字）。\
             请把它压缩成一段自足的指令——执行时不会带上当前对话的上下文。",
            prompt.chars().count()
        )));
    }

    let existing = env.db.list_tasks_by_session(&env.session_id)?;

    if existing.iter().any(|t| t.name == name) {
        return Err(AppError::Config(format!(
            "本对话里已经有一个叫「{name}」的任务了。\
             如需改动，请让用户直接在输入框旁的任务面板里修改或删除它，不要重复创建。"
        )));
    }
    if existing.len() >= MAX_TASKS_PER_SESSION {
        return Err(AppError::Config(format!(
            "本对话的任务数已达上限（{MAX_TASKS_PER_SESSION} 个）。\
             请先让用户清理掉不再需要的任务。"
        )));
    }

    let mut input = NewTask {
        name: name.clone(),
        prompt,
        schedule_kind: schedule.clone(),
        run_at: None,
        interval_secs: None,
        cron_expr: None,
        // 绑定当前会话：执行过程与结果都会出现在这个对话里。
        session_id: Some(env.session_id.clone()),
        // 绑定会话后工作目录取自会话本身，这里留空即可
        // （见 `Task::workspace_root` 的说明）。
        workspace_root: None,
        background: false,
        enabled: true,
    };

    match schedule.as_str() {
        "once" => {
            let raw = arg_str(args, "run_at")?;
            input.run_at = Some(parse_local_time(&raw)?);
        }
        "interval" => {
            let minutes = arg_usize(args, "interval_minutes")
                .ok_or_else(|| AppError::Config("循环任务需要提供 interval_minutes".into()))?;
            if minutes == 0 {
                return Err(AppError::Config("间隔至少要 1 分钟".into()));
            }
            input.interval_secs = Some((minutes as i64) * 60);
        }
        "cron" => {
            input.cron_expr = Some(arg_str(args, "cron_expr")?);
        }
        "manual" => {}
        other => {
            return Err(AppError::Config(format!(
                "无法识别的排期方式「{other}」，只能是 once / interval / cron / manual"
            )))
        }
    }

    // 排期参数的具体校验（间隔下限、cron 语法、run_at 是否有值）复用存储层，
    // 那里的错误文案已经是给人看的。
    let task = env.db.create_task(input)?;

    let mut text = format!(
        "已创建定时任务「{}」（id: {}）。\n排期：{}",
        task.name,
        task.id,
        crate::tasks::describe_schedule(&task)
    );
    if let Some(next) = task.next_run_at {
        text.push_str(&format!("，下次触发 {}", format_ms(next)));
    }
    text.push_str(
        "\n\n它会在这个对话里执行，过程和结果都会作为消息出现。\
         无需重复创建；用户也可以在输入框旁的任务面板里停用或删除它。",
    );

    Ok(ToolOutcome::text(text))
}

/// 解析模型给的本地时间字符串，如 `2026-09-24T09:00`。
///
/// 接受带秒与不带秒两种写法。夏令时切换导致的歧义时刻取较早的那个——
/// 一年只有一次，不值得为此让任务创建失败。
fn parse_local_time(raw: &str) -> AppResult<i64> {
    let raw = raw.trim();

    let naive = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|fmt| NaiveDateTime::parse_from_str(raw, fmt).ok())
        .ok_or_else(|| {
            AppError::Config(format!(
                "无法识别的时间「{raw}」，请用 2026-09-24T09:00 这样的格式"
            ))
        })?;

    let dt = naive
        .and_local_timezone(Local)
        .earliest()
        .ok_or_else(|| AppError::Config(format!("时间「{raw}」在本机时区无法解析")))?;

    let ms = dt.timestamp_millis();
    if ms <= crate::storage::now_ms() {
        return Err(AppError::Config(format!(
            "时间「{raw}」已经过去了，请给一个未来的时间"
        )));
    }
    Ok(ms)
}

fn format_ms(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::models::TaskScheduleKind;
    use serde_json::json;

    fn env() -> (ToolEnv, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (crate::tools::test_env(dir.path()), dir)
    }

    #[test]
    fn creates_a_task_bound_to_the_current_session() {
        let (env, _dir) = env();

        let out = create(
            &env,
            &json!({
                "name": "每日汇总",
                "prompt": "搜索今天的行业新闻并汇总",
                "schedule": "interval",
                "interval_minutes": 60
            }),
        )
        .unwrap();

        assert!(out.content.contains("每日汇总"));
        assert!(out.content.contains("每 1 小时"));

        let tasks = env.db.list_tasks_by_session(&env.session_id).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].session_id.as_deref(), Some(env.session_id.as_str()));
        assert_eq!(tasks[0].schedule_kind, TaskScheduleKind::Interval);
        assert_eq!(tasks[0].interval_secs, Some(3600));
    }

    /// 模型不能把任务写进别的对话——即使它在参数里塞了 session_id。
    #[test]
    fn a_session_id_in_the_arguments_is_ignored() {
        let (env, _dir) = env();

        create(
            &env,
            &json!({
                "name": "越界尝试",
                "prompt": "做点什么",
                "schedule": "manual",
                "session_id": "别人的会话"
            }),
        )
        .unwrap();

        let tasks = env.db.list_tasks_by_session(&env.session_id).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].session_id.as_deref(), Some(env.session_id.as_str()));
        assert!(env.db.list_tasks_by_session("别人的会话").unwrap().is_empty());
    }

    #[test]
    fn rejects_a_duplicate_name_within_the_session() {
        let (env, _dir) = env();
        let args = json!({ "name": "重名", "prompt": "做事", "schedule": "manual" });

        create(&env, &args).unwrap();
        let err = create(&env, &args).unwrap_err();

        assert!(err.to_string().contains("已经有一个"), "错误文案要能指导模型: {err}");
    }

    #[test]
    fn rejects_more_than_the_session_limit() {
        let (env, _dir) = env();

        for i in 0..MAX_TASKS_PER_SESSION {
            create(
                &env,
                &json!({ "name": format!("任务 {i}"), "prompt": "做事", "schedule": "manual" }),
            )
            .unwrap();
        }

        let err = create(
            &env,
            &json!({ "name": "超额", "prompt": "做事", "schedule": "manual" }),
        )
        .unwrap_err();

        assert!(err.to_string().contains("上限"), "{err}");
    }

    #[test]
    fn once_requires_a_future_time() {
        let (env, _dir) = env();

        let missing = create(
            &env,
            &json!({ "name": "定时", "prompt": "做事", "schedule": "once" }),
        );
        assert!(missing.is_err(), "缺少 run_at 应被拒绝");

        let past = create(
            &env,
            &json!({
                "name": "定时", "prompt": "做事", "schedule": "once",
                "run_at": "2020-01-01T09:00"
            }),
        );
        assert!(past.unwrap_err().to_string().contains("已经过去"));
    }

    #[test]
    fn cron_expression_is_validated() {
        let (env, _dir) = env();

        create(
            &env,
            &json!({
                "name": "上班日早报", "prompt": "汇总", "schedule": "cron",
                "cron_expr": "0 9 * * 1-5"
            }),
        )
        .unwrap();

        let bad = create(
            &env,
            &json!({
                "name": "坏 cron", "prompt": "汇总", "schedule": "cron",
                "cron_expr": "这不是 cron"
            }),
        );
        assert!(bad.is_err());
    }

    #[test]
    fn unknown_schedule_is_rejected() {
        let (env, _dir) = env();
        let err = create(
            &env,
            &json!({ "name": "x", "prompt": "y", "schedule": "每小时" }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("once / interval / cron / manual"));
    }

    #[test]
    fn overlong_prompt_is_rejected() {
        let (env, _dir) = env();
        let err = create(
            &env,
            &json!({
                "name": "太长", "prompt": "x".repeat(MAX_PROMPT_CHARS + 1),
                "schedule": "manual"
            }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("过长"));
    }

    #[test]
    fn parse_local_time_accepts_the_documented_format() {
        assert!(parse_local_time("2027-09-24T09:00").is_ok());
        assert!(parse_local_time("2027-09-24T09:00:30").is_ok());
        assert!(parse_local_time("明天早上").is_err());
    }
}
