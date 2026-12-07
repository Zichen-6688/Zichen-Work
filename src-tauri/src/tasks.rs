//! 后台任务调度器。
//!
//! 用一条轮询循环驱动，而不是为每个任务各起一个定时器：
//! 任务数量少（通常个位数），轮询实现简单、状态收敛，
//! 且进程重启后只需从数据库重新读取排期即可恢复。
//!
//! 通过 [`SchedulerHandle`] 可以在运行时唤醒或停止调度器。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use tokio::sync::Notify;

use crate::agent::{self, EventSink};
use crate::error::AppResult;
use crate::storage::models::{Task, TaskScheduleKind, TaskStatus};

/// 轮询间隔。秒级精度的任务用 15 秒足够，
/// 且不会因为频繁查询数据库而浪费资源。
const POLL_INTERVAL_SECS: u64 = 15;

/// 同时执行的任务数上限——避免多个任务同时打满模型配额。
const MAX_CONCURRENT_TASKS: usize = 2;

/// 任务相关事件，推送给前端。
#[derive(Debug, Clone, Serialize)]
// 同 AgentEventKind：字段名必须显式声明 camelCase，
// 前端按 taskId / runId 读取，否则全部 undefined。
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum TaskEvent {
    Started { task_id: String, name: String, run_id: String },
    Finished { task_id: String, name: String, run_id: String, summary: String },
    Failed { task_id: String, name: String, run_id: String, error: String },
    /// 连续失败触发熔断。
    Tripped { task_id: String, name: String, failures: i64 },
}

/// 调度器对外的控制句柄。
pub struct SchedulerHandle {
    /// 唤醒信号：新建/修改任务后立即重算，不必等下一个轮询周期。
    wake: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
}

impl SchedulerHandle {
    pub fn new() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 有任务变动时调用，让调度器立刻重新检查。
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    pub fn is_stopped(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }
}

impl Default for SchedulerHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// 调度器运行所需的依赖。
pub struct SchedulerDeps {
    pub db: Arc<crate::storage::Db>,
    pub runtime: Arc<agent::AgentRuntime>,
    pub handle: Arc<SchedulerHandle>,
    /// 任务事件的输出端。
    pub sink: Arc<dyn TaskSink>,
    /// 与用户回合共用的会话锁与取消令牌表。
    pub registry: crate::state::SessionRegistry,
}

/// 任务事件的接收端。
pub trait TaskSink: Send + Sync {
    fn emit(&self, event: TaskEvent);
    /// 把 Agent 的执行过程也转发给前端（后台任务的可视化）。
    fn agent_sink(&self, task: &Task, run_id: &str) -> Arc<dyn EventSink>;
}

/// 启动调度循环。返回后循环在后台运行，直到 `handle.stop()`。
pub fn spawn(deps: SchedulerDeps) {
    tauri::async_runtime::spawn(async move {
        // 进程重启后清理"执行中"的残留状态，否则界面会永远显示运行中。
        if let Err(e) = deps.db.reset_stale_running() {
            log::warn!("清理残留任务状态失败: {e}");
        }

        // 用一个信号量限制并发执行的任务数。
        let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_TASKS));

        loop {
            if deps.handle.is_stopped() {
                log::info!("任务调度器已停止");
                break;
            }

            match due_and_run(&deps, &semaphore).await {
                Ok(count) if count > 0 => log::debug!("本轮触发了 {count} 个任务"),
                Ok(_) => {}
                Err(e) => log::warn!("任务调度轮询出错: {e}"),
            }

            // 正常轮询或收到唤醒信号，二者先到者生效。
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(POLL_INTERVAL_SECS)) => {}
                _ = deps.handle.wake.notified() => {}
            }
        }
    });
}

/// 检查并触发所有到期的任务，返回本轮触发数。
async fn due_and_run(
    deps: &SchedulerDeps,
    semaphore: &Arc<tokio::sync::Semaphore>,
) -> AppResult<usize> {
    let now = crate::storage::now_ms();
    let due = deps.db.due_tasks(now)?;

    let mut triggered = 0;

    for task in due {
        // 绑定了会话的任务才可能与用户回合相撞——没绑定会话的任务每次都
        // 新开一个会话，天然不争用。
        //
        // 会话正忙时本轮**直接跳过**：不标记 running、不推进 next_run_at，
        // 也不记一条执行记录。下个周期（15 秒后）自然重试，用户一结束
        // 对话任务就会补上。排队等待反而会把一个后台任务拖成用户可感知的
        // 阻塞，而跳过不留下任何痕迹，不会刷屏任务历史。
        let session_guard = match &task.session_id {
            Some(sid) => match deps.registry.try_lock(sid).await {
                Some(guard) => Some(guard),
                None => {
                    log::debug!("会话 {sid} 正忙，任务「{}」本轮跳过", task.name);
                    continue;
                }
            },
            None => None,
        };

        // 立即标记为运行中，防止下一轮轮询重复触发同一个任务。
        deps.db.mark_task_running(&task.id)?;
        triggered += 1;

        let permit = match semaphore.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break, // 信号量已关闭
        };

        let db = deps.db.clone();
        let runtime = deps.runtime.clone();
        let sink = deps.sink.clone();
        let registry = deps.registry.clone();

        tauri::async_runtime::spawn(async move {
            let _permit = permit;
            // 锁跟着任务走，直到整个回合结束。
            let _session = session_guard;
            execute_task(db, runtime, sink, registry, task).await;
        });
    }

    Ok(triggered)
}

/// 手动立即执行一次任务（不影响其既有排期）。
///
/// 与定时触发不同，这里**排队等锁**而不是跳过：用户是主动点的，等一会儿
/// 也比"点了没反应"合理。
pub async fn run_once(
    db: Arc<crate::storage::Db>,
    runtime: Arc<agent::AgentRuntime>,
    sink: Arc<dyn TaskSink>,
    registry: crate::state::SessionRegistry,
    task: Task,
) {
    let guard = match &task.session_id {
        Some(sid) => Some(registry.lock(sid).await.lock_owned().await),
        None => None,
    };

    execute_task(db, runtime, sink, registry, task).await;

    drop(guard);
}

/// 执行一个任务。
async fn execute_task(
    db: Arc<crate::storage::Db>,
    runtime: Arc<agent::AgentRuntime>,
    sink: Arc<dyn TaskSink>,
    registry: crate::state::SessionRegistry,
    task: Task,
) {
    let session_id = match resolve_session(&db, &task) {
        Ok(id) => id,
        Err(e) => {
            let run_id = db.start_task_run(&task.id, None).unwrap_or_default();
            db.finish_task_run(&run_id, "failed", "", Some(&e.to_string()))
                .ok();
            db.mark_task_failure(&task.id, &e.to_string()).ok();
            sink.emit(TaskEvent::Failed {
                task_id: task.id.clone(),
                name: task.name.clone(),
                run_id,
                error: e.to_string(),
            });
            return;
        }
    };

    let run_id = match db.start_task_run(&task.id, Some(&session_id)) {
        Ok(id) => id,
        Err(e) => {
            log::error!("无法创建任务执行记录: {e}");
            return;
        }
    };

    sink.emit(TaskEvent::Started {
        task_id: task.id.clone(),
        name: task.name.clone(),
        run_id: run_id.clone(),
    });

    let agent_sink = sink.agent_sink(&task, &run_id);

    // 任务的回合也登记取消令牌：绑定会话的任务跑在用户的对话里，
    // 界面此时会显示"正在生成"，用户点停止必须真的能停下它——
    // 否则那颗按钮就是个摆设。任务的外层锁保证此刻本会话没有别的回合，
    // 因此这里的登记不会误伤用户手打的回合。
    let cancel = registry.register_cancel(&session_id).await;
    // 留一份用来判断这一轮是不是被用户打断的：run_turn 会把令牌收走。
    let cancelled_flag = cancel.clone();

    let result = agent::run_turn(
        &runtime,
        &session_id,
        &task.prompt,
        Vec::new(),
        agent_sink.as_ref(),
        cancel,
    )
    .await;

    registry.clear_cancel(&session_id).await;

    // 被用户点停止打断的回合：run_turn 按"正常结束"返回（已产出的部分会落盘），
    // 但任务并没有做完。如实记成 cancelled，别让它伪装成一次成功——
    // 任务历史里"成功"的含义应当是"这件事做完了"。
    // 仍然走 mark_task_success：打断不是失败，不该累计失败次数触发熔断，
    // 下次排期也该照常推进。
    let interrupted = cancelled_flag.is_cancelled();

    match result {
        Ok(turn) => {
            let summary: String = turn.content.chars().take(500).collect();
            let status = if interrupted { "cancelled" } else { "success" };
            db.finish_task_run(&run_id, status, &summary, None).ok();

            match db.mark_task_success(&task.id) {
                Ok(updated) => {
                    sink.emit(TaskEvent::Finished {
                        task_id: task.id.clone(),
                        name: task.name.clone(),
                        run_id,
                        summary,
                    });
                    log::info!(
                        "任务「{}」执行成功，下次触发: {:?}",
                        updated.name,
                        updated.next_run_at
                    );
                }
                Err(e) => log::warn!("更新任务状态失败: {e}"),
            }
        }
        Err(e) => {
            let msg = e.to_string();
            db.finish_task_run(&run_id, "failed", "", Some(&msg)).ok();

            match db.mark_task_failure(&task.id, &msg) {
                Ok(updated) => {
                    sink.emit(TaskEvent::Failed {
                        task_id: task.id.clone(),
                        name: task.name.clone(),
                        run_id,
                        error: msg,
                    });
                    if updated.status == TaskStatus::Failed {
                        sink.emit(TaskEvent::Tripped {
                            task_id: task.id.clone(),
                            name: task.name.clone(),
                            failures: updated.consecutive_failures,
                        });
                    }
                }
                Err(e) => log::warn!("记录任务失败状态失败: {e}"),
            }
        }
    }
}

/// 决定任务这次执行要写进哪个会话。
///
/// 未指定会话时新建一个——把每次定时执行的结果独立存放，
/// 避免几十次执行把用户正在看的会话刷屏。
fn resolve_session(db: &crate::storage::Db, task: &Task) -> AppResult<String> {
    if let Some(id) = &task.session_id {
        // 会话可能已被用户删除，此时回退到新建，而不是让任务失败。
        if db.get_session(id).is_ok() {
            return Ok(id.clone());
        }
        log::warn!("任务「{}」绑定的会话不存在，改为新建会话", task.name);
    }

    let title = format!(
        "[定时] {}",
        task.name.chars().take(20).collect::<String>()
    );
    let session = db.create_session(
        Some(&title),
        task.workspace_root.as_deref(),
        None,
    )?;
    Ok(session.id)
}

/// 判断任务是否是一次性的（用于界面展示）。
pub fn is_one_shot(task: &Task) -> bool {
    task.schedule_kind == TaskScheduleKind::Once
}

/// 人类可读的排期描述。
pub fn describe_schedule(task: &Task) -> String {
    use chrono::{Local, TimeZone};

    let fmt = |ms: i64| {
        Local
            .timestamp_millis_opt(ms)
            .single()
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "—".into())
    };

    match task.schedule_kind {
        TaskScheduleKind::Manual => "仅手动触发".into(),
        TaskScheduleKind::Once => match task.run_at {
            Some(t) => format!("{} 执行一次", fmt(t)),
            None => "一次性（未设定时间）".into(),
        },
        TaskScheduleKind::Interval => match task.interval_secs {
            Some(s) if s % 3600 == 0 => format!("每 {} 小时", s / 3600),
            Some(s) if s % 60 == 0 => format!("每 {} 分钟", s / 60),
            Some(s) => format!("每 {s} 秒"),
            None => "循环（未设定间隔）".into(),
        },
        TaskScheduleKind::Cron => task
            .cron_expr
            .clone()
            .unwrap_or_else(|| "cron（未设定表达式）".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::models::{Task, TaskScheduleKind, TaskStatus};

    fn task(kind: TaskScheduleKind) -> Task {
        Task {
            id: "t".into(),
            name: "测试任务".into(),
            prompt: "p".into(),
            schedule_kind: kind,
            run_at: None,
            interval_secs: None,
            cron_expr: None,
            session_id: None,
            workspace_root: None,
            background: false,
            enabled: true,
            status: TaskStatus::Idle,
            last_run_at: None,
            next_run_at: None,
            consecutive_failures: 0,
            run_count: 0,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn describes_each_schedule_kind() {
        assert_eq!(
            describe_schedule(&task(TaskScheduleKind::Manual)),
            "仅手动触发"
        );

        let mut t = task(TaskScheduleKind::Interval);
        t.interval_secs = Some(300);
        assert_eq!(describe_schedule(&t), "每 5 分钟");

        t.interval_secs = Some(7200);
        assert_eq!(describe_schedule(&t), "每 2 小时");

        t.interval_secs = Some(45);
        assert_eq!(describe_schedule(&t), "每 45 秒");

        let mut c = task(TaskScheduleKind::Cron);
        c.cron_expr = Some("0 9 * * *".into());
        assert_eq!(describe_schedule(&c), "0 9 * * *");
    }

    #[test]
    fn one_shot_detection() {
        assert!(is_one_shot(&task(TaskScheduleKind::Once)));
        assert!(!is_one_shot(&task(TaskScheduleKind::Interval)));
    }

    #[test]
    fn missing_session_falls_back_to_new_one() {
        let db = crate::storage::Db::open_in_memory().unwrap();
        let mut t = task(TaskScheduleKind::Manual);
        t.session_id = Some("does-not-exist".into());

        let id = resolve_session(&db, &t).unwrap();
        assert_ne!(id, "does-not-exist");
        assert!(db.get_session(&id).is_ok(), "应新建一个可用会话");
    }

    #[test]
    fn existing_session_is_reused() {
        let db = crate::storage::Db::open_in_memory().unwrap();
        let s = db.create_session(Some("原有会话"), None, None).unwrap();

        let mut t = task(TaskScheduleKind::Manual);
        t.session_id = Some(s.id.clone());

        assert_eq!(resolve_session(&db, &t).unwrap(), s.id);
    }

    #[test]
    fn new_session_title_is_marked_as_scheduled() {
        let db = crate::storage::Db::open_in_memory().unwrap();
        let t = task(TaskScheduleKind::Interval);
        let id = resolve_session(&db, &t).unwrap();
        let s = db.get_session(&id).unwrap();
        assert!(s.title.starts_with("[定时]"), "标题应可辨识: {}", s.title);
    }

    #[test]
    fn handle_wake_and_stop() {
        let h = SchedulerHandle::new();
        assert!(!h.is_stopped());
        h.wake();
        h.stop();
        assert!(h.is_stopped());
    }

    /// 任务事件在测试里不需要接收端。
    struct SilentSink;

    impl TaskSink for SilentSink {
        fn emit(&self, _event: TaskEvent) {}
        fn agent_sink(&self, _task: &Task, _run_id: &str) -> Arc<dyn EventSink> {
            Arc::new(SilentAgentSink)
        }
    }

    struct SilentAgentSink;

    impl EventSink for SilentAgentSink {
        fn emit(&self, _event: agent::AgentEvent) {}
    }

    /// 会话正忙时，绑定到该会话的任务本轮**跳过**：不标记运行中、不推进排期、
    /// 也不留下执行记录——下个周期自然重试。
    ///
    /// 这条断言守的是"任务与用户同时写一个会话"这个真实风险：
    /// 少了它，两边会在同一个会话里交错落盘，前端的流也会互相覆盖。
    #[tokio::test]
    async fn a_task_skips_its_turn_while_the_session_is_busy() {
        use std::sync::Arc as StdArc;

        let db = StdArc::new(crate::storage::Db::open_in_memory().unwrap());
        let session = db.create_session(None, None, None).unwrap();

        // 一次性任务、触发时间就是现在——建出来立刻到期。
        let created = db
            .create_task(crate::storage::tasks::NewTask {
                name: "定时".into(),
                prompt: "做事".into(),
                schedule_kind: "once".into(),
                run_at: Some(crate::storage::now_ms()),
                interval_secs: None,
                cron_expr: None,
                session_id: Some(session.id.clone()),
                workspace_root: None,
                background: false,
                enabled: true,
            })
            .unwrap();

        let registry = crate::state::SessionRegistry::new();
        // 模拟"用户正在这个会话里对话"。
        let held = registry.lock(&session.id).await.lock_owned().await;

        let deps = SchedulerDeps {
            db: db.clone(),
            runtime: StdArc::new(agent::AgentRuntime::new(
                db.clone(),
                reqwest::Client::new(),
                StdArc::new(tokio::sync::RwLock::new(crate::config::AppConfig::default())),
            )),
            handle: StdArc::new(SchedulerHandle::new()),
            sink: StdArc::new(SilentSink),
            registry,
        };

        let semaphore = StdArc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_TASKS));
        let triggered = due_and_run(&deps, &semaphore).await.unwrap();

        assert_eq!(triggered, 0, "会话正忙时不应触发");

        let after = db.get_task(&created.id).unwrap();
        assert_eq!(after.status, TaskStatus::Idle, "不应被标记为运行中");
        assert_eq!(after.run_count, 0, "不应计入一次执行");
        assert!(after.next_run_at.is_some(), "排期不该被清空，下个周期还要重试");
        assert!(
            db.list_task_runs(&created.id, 10).unwrap().is_empty(),
            "跳过不该留下执行记录，否则会刷屏任务历史"
        );

        // 会话空出来后，同一个任务应当能正常触发。
        drop(held);
        let triggered = due_and_run(&deps, &semaphore).await.unwrap();
        assert_eq!(triggered, 1, "会话空闲后应当触发");
    }
}
