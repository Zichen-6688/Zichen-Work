//! 应用全局状态。
//!
//! 所有 `#[tauri::command]` 都通过 `tauri::State<AppState>` 访问这里。
//! 状态本身只持有 `Arc`，克隆代价极低。

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

use crate::agent::{AgentRuntime, ApprovalDecision};
use crate::config::AppConfig;
use crate::error::AppResult;
use crate::llm::CancelToken;
use crate::storage::Db;

/// 每个会话当前的取消令牌。
pub type Cancels = Arc<Mutex<HashMap<String, CancelToken>>>;

/// 每个会话的回合锁。
pub type TurnLocks = Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>;

/// 会话级运行状态：回合锁 + 取消令牌。
///
/// 单独拎出来是因为**后台任务调度器也要用同一份**。任务触发的回合与用户
/// 手打的回合争的是同一个会话，两边的锁与令牌必须在同一张表里，否则互相看不见。
#[derive(Clone)]
pub struct SessionRegistry {
    turns: TurnLocks,
    cancels: Cancels,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self {
            turns: Arc::new(Mutex::new(HashMap::new())),
            cancels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 取某会话的回合锁（不存在则创建）。
    ///
    /// 拿到的锁要一直持有到回合结束：同一会话里两路 `run_turn` 并发会
    /// 把消息交错写进库，而前端按会话索引的流只有一个槽位，后到的
    /// `started` 会把前一路正在生成的内容直接覆盖掉。
    pub async fn lock(&self, session_id: &str) -> Arc<Mutex<()>> {
        let mut turns = self.turns.lock().await;
        turns
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// 尝试取锁，会话正忙时立即返回 `None` 而不是排队。
    ///
    /// 定时任务用这个：用户正在对话时，任务让路、本轮跳过即可，
    /// 让任务排在用户后面反而会拖长用户的等待。
    pub async fn try_lock(&self, session_id: &str) -> Option<OwnedMutexGuard<()>> {
        self.lock(session_id).await.try_lock_owned().ok()
    }

    /// 为该会话登记一个取消令牌；已有则替换（等同取消上一次）。
    pub async fn register_cancel(&self, session_id: &str) -> CancelToken {
        let token = CancelToken::new();
        let mut map = self.cancels.lock().await;
        if let Some(old) = map.insert(session_id.to_string(), token.clone()) {
            old.cancel();
        }
        token
    }

    pub async fn clear_cancel(&self, session_id: &str) {
        self.cancels.lock().await.remove(session_id);
    }

    /// 停止某个会话正在进行的回合。返回该会话当时是否真的有回合在跑。
    pub async fn stop(&self, session_id: &str) -> bool {
        let token = self.cancels.lock().await.get(session_id).cloned();
        match token {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    /// 会话被删除时清掉它的运行时条目。
    ///
    /// 不清也不会出错，但这张表会随会话总数无限增长。
    pub async fn forget(&self, session_id: &str) {
        self.cancels.lock().await.remove(session_id);
        self.turns.lock().await.remove(session_id);
    }
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

pub struct AppState {
    pub db: Arc<Db>,
    pub http: reqwest::Client,
    pub config: Arc<RwLock<AppConfig>>,
    pub agent: Arc<AgentRuntime>,
    /// 会话级的回合锁与取消令牌。后台任务调度器共用同一份。
    pub registry: SessionRegistry,
    /// 后台任务调度器的启动句柄。
    pub scheduler: Arc<crate::tasks::SchedulerHandle>,
}

impl AppState {
    pub fn new(db: Arc<Db>, http: reqwest::Client, config: Arc<RwLock<AppConfig>>) -> AppResult<Self> {
        let agent = Arc::new(AgentRuntime::new(db.clone(), http.clone(), config.clone()));
        Ok(Self {
            db,
            http,
            config,
            agent,
            registry: SessionRegistry::new(),
            scheduler: Arc::new(crate::tasks::SchedulerHandle::new()),
        })
    }

    /// 读取配置快照。
    pub async fn cfg(&self) -> AppConfig {
        self.config.read().await.clone()
    }

    /// 更新配置并落盘。
    pub async fn update_config<F>(&self, mutate: F) -> AppResult<AppConfig>
    where
        F: FnOnce(&mut AppConfig),
    {
        let mut guard = self.config.write().await;
        mutate(&mut guard);
        let cfg = guard.clone();
        drop(guard);

        cfg.save(&crate::paths::config_file()?)?;
        Ok(cfg)
    }

    /// 为该会话登记一个取消令牌；已有则替换（等同取消上一次）。
    pub async fn register_cancel(&self, session_id: &str) -> CancelToken {
        self.registry.register_cancel(session_id).await
    }

    pub async fn clear_cancel(&self, session_id: &str) {
        self.registry.clear_cancel(session_id).await;
    }

    /// 停止某个会话正在进行的回合。
    pub async fn stop_session(&self, session_id: &str) -> bool {
        let cancelled = self.registry.stop(session_id).await;
        if cancelled {
            // 审批框也要一并撤掉，否则它会挂在界面上没人应答。
            self.agent.cancel_pending_approvals().await;
        }
        cancelled
    }

    /// 提交用户对工具调用的批准决定。
    pub async fn resolve_approval(&self, call_id: &str, decision: ApprovalDecision) -> bool {
        self.agent.resolve_approval(call_id, decision).await
    }
}
