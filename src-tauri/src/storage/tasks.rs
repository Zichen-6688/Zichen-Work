//! 后台任务 / 定时任务 / 定时循环任务的持久化。

use rusqlite::{params, OptionalExtension};

use super::models::{Task, TaskRun, TaskScheduleKind, TaskStatus};
use super::{new_id, now_ms, Db};
use crate::error::{AppError, AppResult};

/// 连续失败多少次后自动熔断，避免一个坏任务无限重试烧 token。
pub const MAX_CONSECUTIVE_FAILURES: i64 = 3;

/// 新建任务的入参（来自前端）。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTask {
    pub name: String,
    pub prompt: String,
    #[serde(default = "default_manual")]
    pub schedule_kind: String,
    pub run_at: Option<i64>,
    pub interval_secs: Option<i64>,
    pub cron_expr: Option<String>,
    pub session_id: Option<String>,
    pub workspace_root: Option<String>,
    #[serde(default)]
    pub background: bool,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_manual() -> String {
    "manual".into()
}

fn default_enabled() -> bool {
    true
}

impl Db {
    pub fn create_task(&self, input: NewTask) -> AppResult<Task> {
        let now = now_ms();
        let kind = TaskScheduleKind::parse(&input.schedule_kind);

        validate_schedule(kind, &input)?;

        let task = Task {
            id: new_id(),
            name: input.name.trim().to_string(),
            prompt: input.prompt.trim().to_string(),
            schedule_kind: kind,
            run_at: input.run_at,
            interval_secs: input.interval_secs,
            cron_expr: input.cron_expr.clone(),
            session_id: input.session_id,
            workspace_root: input.workspace_root,
            background: input.background,
            enabled: input.enabled,
            status: if input.enabled {
                TaskStatus::Idle
            } else {
                TaskStatus::Disabled
            },
            last_run_at: None,
            next_run_at: None,
            consecutive_failures: 0,
            run_count: 0,
            created_at: now,
            updated_at: now,
        };

        let next = compute_next_run(&task, now);
        let task = Task {
            next_run_at: next,
            ..task
        };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO tasks
               (id, name, prompt, schedule_kind, run_at, interval_secs, cron_expr,
                session_id, workspace_root, background, enabled, status,
                last_run_at, next_run_at, consecutive_failures, run_count,
                created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,NULL,?13,0,0,?14,?15)",
            params![
                task.id,
                task.name,
                task.prompt,
                task.schedule_kind.as_str(),
                task.run_at,
                task.interval_secs,
                task.cron_expr,
                task.session_id,
                task.workspace_root,
                task.background as i32,
                task.enabled as i32,
                task.status.as_str(),
                task.next_run_at,
                task.created_at,
                task.updated_at,
            ],
        )?;

        Ok(task)
    }

    pub fn list_tasks(&self) -> AppResult<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, prompt, schedule_kind, run_at, interval_secs, cron_expr,
                    session_id, workspace_root, background, enabled, status,
                    last_run_at, next_run_at, consecutive_failures, run_count,
                    created_at, updated_at
             FROM tasks
             ORDER BY enabled DESC, COALESCE(next_run_at, 9223372036854775807) ASC",
        )?;
        let rows = stmt.query_map([], map_task)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 列出归属于某会话的任务。排序与 `list_tasks` 一致。
    pub fn list_tasks_by_session(&self, session_id: &str) -> AppResult<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, prompt, schedule_kind, run_at, interval_secs, cron_expr,
                    session_id, workspace_root, background, enabled, status,
                    last_run_at, next_run_at, consecutive_failures, run_count,
                    created_at, updated_at
             FROM tasks
             WHERE session_id = ?1
             ORDER BY enabled DESC, COALESCE(next_run_at, 9223372036854775807) ASC",
        )?;
        let rows = stmt.query_map(params![session_id], map_task)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 把归属于某会话的任务全部解绑（`session_id` 置空）。
    ///
    /// 删会话时调用。不解绑的话，任务触发后 `resolve_session` 会发现会话
    /// 已不存在而**静默新建**一个 `[定时] xxx` 会话——用户会莫名其妙多出一堆
    /// 从没创建过的对话。
    ///
    /// 置空而非删除：任务本身是用户的心血（名称、指令、排期），
    /// 会话没了不代表这个任务该消失。
    pub fn unbind_session_tasks(&self, session_id: &str) -> AppResult<usize> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE tasks SET session_id = NULL, updated_at = ?1 WHERE session_id = ?2",
            params![now_ms(), session_id],
        )?;
        Ok(n)
    }

    pub fn get_task(&self, id: &str) -> AppResult<Task> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, prompt, schedule_kind, run_at, interval_secs, cron_expr,
                    session_id, workspace_root, background, enabled, status,
                    last_run_at, next_run_at, consecutive_failures, run_count,
                    created_at, updated_at
             FROM tasks WHERE id = ?1",
            params![id],
            map_task,
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("任务 {id}")))
    }

    pub fn set_task_enabled(&self, id: &str, enabled: bool) -> AppResult<()> {
        let mut task = self.get_task(id)?;
        task.enabled = enabled;
        task.status = if enabled {
            // 重新启用时清空失败计数，给它一次干净的机会。
            TaskStatus::Idle
        } else {
            TaskStatus::Disabled
        };
        task.consecutive_failures = if enabled { 0 } else { task.consecutive_failures };

        let now = now_ms();
        task.next_run_at = if enabled { compute_next_run(&task, now) } else { None };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET enabled = ?2, status = ?3, next_run_at = ?4,
                    consecutive_failures = ?5, updated_at = ?6
             WHERE id = ?1",
            params![
                id,
                task.enabled as i32,
                task.status.as_str(),
                task.next_run_at,
                task.consecutive_failures,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 取出所有"已启用且到期"的任务。
    pub fn due_tasks(&self, at: i64) -> AppResult<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, prompt, schedule_kind, run_at, interval_secs, cron_expr,
                    session_id, workspace_root, background, enabled, status,
                    last_run_at, next_run_at, consecutive_failures, run_count,
                    created_at, updated_at
             FROM tasks
             WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?1",
        )?;
        let rows = stmt.query_map(params![at], map_task)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 标记任务开始执行。
    pub fn mark_task_running(&self, id: &str) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET status = 'running', updated_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        Ok(())
    }

    /// 记录一次成功执行，并推进到下一次触发时间。
    pub fn mark_task_success(&self, id: &str) -> AppResult<Task> {
        let task = self.get_task(id)?;
        let now = now_ms();

        // 一次性任务执行完就完结，不再排期。
        let finished = task.schedule_kind == TaskScheduleKind::Once;
        let mut updated = Task {
            last_run_at: Some(now),
            run_count: task.run_count + 1,
            consecutive_failures: 0,
            status: if finished {
                TaskStatus::Completed
            } else {
                TaskStatus::Idle
            },
            updated_at: now,
            ..task
        };
        updated.next_run_at = if finished {
            None
        } else {
            compute_next_run(&updated, now)
        };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET last_run_at = ?2, run_count = ?3, consecutive_failures = 0,
                    status = ?4, next_run_at = ?5, updated_at = ?6
             WHERE id = ?1",
            params![
                id,
                updated.last_run_at,
                updated.run_count,
                updated.status.as_str(),
                updated.next_run_at,
                updated.updated_at,
            ],
        )?;
        Ok(updated)
    }

    /// 记录一次失败。连续失败达到阈值则熔断。
    pub fn mark_task_failure(&self, id: &str, error: &str) -> AppResult<Task> {
        let task = self.get_task(id)?;
        let now = now_ms();
        let failures = task.consecutive_failures + 1;
        let tripped = failures >= MAX_CONSECUTIVE_FAILURES;

        let mut updated = Task {
            last_run_at: Some(now),
            run_count: task.run_count + 1,
            consecutive_failures: failures,
            status: if tripped {
                TaskStatus::Failed
            } else {
                TaskStatus::Idle
            },
            enabled: if tripped { false } else { task.enabled },
            updated_at: now,
            ..task
        };
        updated.next_run_at = if tripped {
            None
        } else {
            compute_next_run(&updated, now)
        };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET last_run_at = ?2, run_count = ?3, consecutive_failures = ?4,
                    status = ?5, enabled = ?6, next_run_at = ?7, updated_at = ?8
             WHERE id = ?1",
            params![
                id,
                updated.last_run_at,
                updated.run_count,
                updated.consecutive_failures,
                updated.status.as_str(),
                updated.enabled as i32,
                updated.next_run_at,
                updated.updated_at,
            ],
        )?;

        if tripped {
            log::warn!("任务 {id} 连续失败 {failures} 次，已熔断: {error}");
        }
        Ok(updated)
    }

    // ------------------------------------------------------------ 执行记录

    pub fn start_task_run(&self, task_id: &str, session_id: Option<&str>) -> AppResult<String> {
        let id = new_id();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO task_runs (id, task_id, session_id, started_at, status, output)
             VALUES (?1, ?2, ?3, ?4, 'running', '')",
            params![id, task_id, session_id, now_ms()],
        )?;
        Ok(id)
    }

    pub fn finish_task_run(
        &self,
        run_id: &str,
        status: &str,
        output: &str,
        error: Option<&str>,
    ) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE task_runs SET finished_at = ?2, status = ?3, output = ?4, error = ?5
             WHERE id = ?1",
            params![run_id, now_ms(), status, output, error],
        )?;
        Ok(())
    }

    pub fn list_task_runs(&self, task_id: &str, limit: usize) -> AppResult<Vec<TaskRun>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, task_id, session_id, started_at, finished_at, status, output, error
             FROM task_runs WHERE task_id = ?1
             ORDER BY started_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![task_id, limit as i64], |row| {
            Ok(TaskRun {
                id: row.get(0)?,
                task_id: row.get(1)?,
                session_id: row.get(2)?,
                started_at: row.get(3)?,
                finished_at: row.get(4)?,
                status: row.get(5)?,
                output: row.get(6)?,
                error: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 进程重启后，把残留的 `running` 状态清理掉——
    /// 否则界面上会永远显示"执行中"。
    pub fn reset_stale_running(&self) -> AppResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET status = 'idle' WHERE status = 'running' AND enabled = 1",
            [],
        )?;
        conn.execute(
            "UPDATE task_runs SET status = 'interrupted', finished_at = ?1
             WHERE status = 'running'",
            params![now_ms()],
        )?;
        Ok(())
    }
}

/// 校验排期参数，尽早给出人话错误，而不是等到触发时才炸。
fn validate_schedule(kind: TaskScheduleKind, input: &NewTask) -> AppResult<()> {
    if input.prompt.trim().is_empty() {
        return Err(AppError::Config("任务指令不能为空".into()));
    }

    match kind {
        TaskScheduleKind::Manual => Ok(()),
        TaskScheduleKind::Once => {
            if input.run_at.is_none() {
                return Err(AppError::Config("一次性任务必须指定触发时间".into()));
            }
            Ok(())
        }
        TaskScheduleKind::Interval => match input.interval_secs {
            Some(s) if s >= 10 => Ok(()),
            Some(s) => Err(AppError::Config(format!(
                "循环间隔至少 10 秒，当前 {s} 秒"
            ))),
            None => Err(AppError::Config("循环任务必须指定间隔秒数".into())),
        },
        TaskScheduleKind::Cron => {
            let expr = input
                .cron_expr
                .as_deref()
                .ok_or_else(|| AppError::Config("cron 任务必须提供表达式".into()))?;
            crate::schedule::CronExpr::parse(expr)?;
            Ok(())
        }
    }
}

/// 计算下一次触发时间。返回 `None` 表示不再触发。
pub fn compute_next_run(task: &Task, now: i64) -> Option<i64> {
    match task.schedule_kind {
        TaskScheduleKind::Manual => None,
        TaskScheduleKind::Once => {
            // 已经触发过就不再排期。
            if task.last_run_at.is_some() {
                None
            } else {
                task.run_at
            }
        }
        TaskScheduleKind::Interval => {
            let secs = task.interval_secs.filter(|s| *s > 0)?;
            let delta = secs * 1000;
            // 从上次执行时间推算，避免进程休眠后"补跑"一长串。
            match task.last_run_at {
                Some(last) => {
                    let mut next = last + delta;
                    while next <= now {
                        next += delta;
                    }
                    Some(next)
                }
                None => Some(now + delta),
            }
        }
        TaskScheduleKind::Cron => {
            let expr = crate::schedule::CronExpr::parse(task.cron_expr.as_deref()?).ok()?;
            expr.next_after(now)
        }
    }
}

fn map_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let kind: String = row.get(3)?;
    let status: String = row.get(11)?;
    Ok(Task {
        id: row.get(0)?,
        name: row.get(1)?,
        prompt: row.get(2)?,
        schedule_kind: TaskScheduleKind::parse(&kind),
        run_at: row.get(4)?,
        interval_secs: row.get(5)?,
        cron_expr: row.get(6)?,
        session_id: row.get(7)?,
        workspace_root: row.get(8)?,
        background: row.get::<_, i32>(9)? != 0,
        enabled: row.get::<_, i32>(10)? != 0,
        status: TaskStatus::parse(&status),
        last_run_at: row.get(12)?,
        next_run_at: row.get(13)?,
        consecutive_failures: row.get(14)?,
        run_count: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(kind: TaskScheduleKind, now: i64) -> Task {
        Task {
            id: "t".into(),
            name: "n".into(),
            prompt: "p".into(),
            schedule_kind: kind,
            run_at: Some(now + 60_000),
            interval_secs: Some(60),
            cron_expr: Some("0 * * * *".into()),
            session_id: None,
            workspace_root: None,
            background: false,
            enabled: true,
            status: TaskStatus::Idle,
            last_run_at: None,
            next_run_at: None,
            consecutive_failures: 0,
            run_count: 0,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn interval_advances_past_now_without_burst() {
        let now = 1_000_000_000_000i64;
        // 上次执行在很久以前（模拟机器休眠），下一次必须落在未来，
        // 且只推进一格而不是补跑几百次。
        let mut t = task(TaskScheduleKind::Interval, now);
        t.last_run_at = Some(now - 3_600_000);
        let next = compute_next_run(&t, now).unwrap();
        assert!(next > now);
        assert!(next - now <= 60_000);
    }

    #[test]
    fn once_does_not_reschedule_after_run() {
        let now = 1_000_000_000_000i64;
        let mut t = task(TaskScheduleKind::Once, now);
        assert!(compute_next_run(&t, now).is_some());
        t.last_run_at = Some(now);
        assert!(compute_next_run(&t, now).is_none());
    }

    #[test]
    fn circuit_breaker_disables_after_threshold() {
        let db = Db::open_in_memory().unwrap();
        let t = db
            .create_task(NewTask {
                name: "循环任务".into(),
                prompt: "做点事".into(),
                schedule_kind: "interval".into(),
                run_at: None,
                interval_secs: Some(60),
                cron_expr: None,
                session_id: None,
                workspace_root: None,
                background: false,
                enabled: true,
            })
            .unwrap();

        for _ in 0..MAX_CONSECUTIVE_FAILURES {
            db.mark_task_failure(&t.id, "boom").unwrap();
        }

        let after = db.get_task(&t.id).unwrap();
        assert!(!after.enabled, "达到阈值后应熔断停用");
        assert_eq!(after.status, TaskStatus::Failed);
        assert!(after.next_run_at.is_none());
    }

    #[test]
    fn rejects_bad_schedule() {
        let db = Db::open_in_memory().unwrap();
        let bad = db.create_task(NewTask {
            name: "x".into(),
            prompt: "y".into(),
            schedule_kind: "interval".into(),
            run_at: None,
            interval_secs: Some(1), // 太短
            cron_expr: None,
            session_id: None,
            workspace_root: None,
            background: false,
            enabled: true,
        });
        assert!(bad.is_err());

        let bad_cron = db.create_task(NewTask {
            name: "x".into(),
            prompt: "y".into(),
            schedule_kind: "cron".into(),
            run_at: None,
            interval_secs: None,
            cron_expr: Some("不是表达式".into()),
            session_id: None,
            workspace_root: None,
            background: false,
            enabled: true,
        });
        assert!(bad_cron.is_err());
    }

    #[test]
    fn stale_running_is_reset() {
        let db = Db::open_in_memory().unwrap();
        let t = db
            .create_task(NewTask {
                name: "n".into(),
                prompt: "p".into(),
                schedule_kind: "manual".into(),
                run_at: None,
                interval_secs: None,
                cron_expr: None,
                session_id: None,
                workspace_root: None,
                background: false,
                enabled: true,
            })
            .unwrap();
        db.mark_task_running(&t.id).unwrap();
        assert_eq!(db.get_task(&t.id).unwrap().status, TaskStatus::Running);

        db.reset_stale_running().unwrap();
        assert_eq!(db.get_task(&t.id).unwrap().status, TaskStatus::Idle);
    }
}
