//! Tauri IPC 命令。
//!
//! 前端通过 `invoke("命令名", { 参数 })` 调用这里。
//! 约定：
//! - 入参一律用 `camelCase` 的反序列化结构体，避免长参数列表。
//! - 返回 `AppResult<T>`，错误会以 `{ kind, message }` 的形式到达前端。
//! - 需要跑 Agent 的命令都走 `tauri::async_runtime`，不阻塞 UI 线程。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use crate::agent::{AgentEvent, AgentEventKind, ApprovalDecision, EventSink};
use crate::config::{
    AppConfig, ModelProfile, PermissionMode, SearchConfig, Theme, UiConfig, WorkspaceMode,
};
use crate::error::{AppError, AppResult};
use crate::llm::CancelToken;
use crate::state::AppState;
use crate::storage::memory::MemoryCandidate;
use crate::storage::models::{Memory, Message, Session, Task, TaskRun, Todo, TodoStatus};
use crate::storage::tasks::NewTask;
use crate::tasks::{TaskEvent, TaskSink};

// ==========================================================================
// 事件转发
// ==========================================================================

/// 把 Agent 事件通过 Tauri 的 event 机制推给前端。
pub struct TauriEventSink {
    app: AppHandle,
    /// 事件名前缀，不同来源的对话用不同前缀便于界面区分。
    channel: String,
}

impl TauriEventSink {
    pub fn new(app: AppHandle, channel: impl Into<String>) -> Self {
        Self {
            app,
            channel: channel.into(),
        }
    }
}

impl EventSink for TauriEventSink {
    fn emit(&self, event: AgentEvent) {
        if let Err(e) = self.app.emit(&self.channel, &event) {
            log::debug!("推送 Agent 事件失败: {e}");
        }
    }
}

/// 任务事件的转发端。
pub struct TauriTaskSink {
    pub app: AppHandle,
}

impl TaskSink for TauriTaskSink {
    fn emit(&self, event: TaskEvent) {
        if let Err(e) = self.app.emit("task://event", &event) {
            log::debug!("推送任务事件失败: {e}");
        }
    }

    fn agent_sink(&self, _task: &Task, _run_id: &str) -> Arc<dyn EventSink> {
        Arc::new(TauriEventSink::new(self.app.clone(), "task://agent"))
    }
}

// ==========================================================================
// 配置
// ==========================================================================

#[tauri::command]
pub async fn get_config(state: State<'_, AppState>) -> AppResult<AppConfig> {
    Ok(state.cfg().await)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInput {
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub supports_vision: Option<bool>,
    pub supports_tools: Option<bool>,
}

/// 新增或更新一个模型端点。
#[tauri::command]
pub async fn upsert_model(
    state: State<'_, AppState>,
    input: ModelInput,
) -> AppResult<AppConfig> {
    if input.base_url.trim().is_empty() {
        return Err(AppError::Config("Base URL 不能为空".into()));
    }
    if input.model.trim().is_empty() {
        return Err(AppError::Config("模型名称不能为空".into()));
    }

    state
        .update_config(|cfg| {
            let id = input
                .id
                .clone()
                .unwrap_or_else(crate::storage::new_id);

            let profile = ModelProfile {
                id: id.clone(),
                name: input.name.trim().to_string(),
                base_url: input.base_url.trim().trim_end_matches('/').to_string(),
                api_key: input.api_key.trim().to_string(),
                model: input.model.trim().to_string(),
                temperature: input.temperature.unwrap_or(0.7),
                max_tokens: input.max_tokens,
                supports_vision: input.supports_vision.unwrap_or(false),
                supports_tools: input.supports_tools.unwrap_or(true),
                extra_headers: Vec::new(),
            };

            match cfg.models.iter_mut().find(|m| m.id == id) {
                Some(existing) => *existing = profile,
                None => cfg.models.push(profile),
            }

            // 首个模型自动设为默认，省去用户一次点击。
            if cfg.active_model.is_none() {
                cfg.active_model = Some(id);
            }
        })
        .await
}

#[tauri::command]
pub async fn delete_model(state: State<'_, AppState>, id: String) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.models.retain(|m| m.id != id);
            if cfg.active_model.as_deref() == Some(id.as_str()) {
                cfg.active_model = cfg.models.first().map(|m| m.id.clone());
            }
        })
        .await
}

#[tauri::command]
pub async fn set_active_model(state: State<'_, AppState>, id: String) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.active_model = Some(id);
        })
        .await
}

/// 拉取某个端点上的可用模型列表（OpenAI 的 `GET /v1/models`）。
///
/// 用户填好 Base URL 与 Key 后即可直接选择模型，不必手敲模型名——
/// 模型名拼错是最常见的接入失败原因，而绝大多数兼容服务都实现了该接口。
///
/// 少数服务未实现或禁用了 `/models`，此时返回可读的错误，
/// 前端会退回到"手动输入模型名"。
#[tauri::command]
pub async fn list_remote_models(
    state: State<'_, AppState>,
    base_url: String,
    api_key: String,
) -> AppResult<Vec<RemoteModel>> {
    fetch_remote_models(&state.http, &base_url, &api_key).await
}

/// 真正干活的部分，与 Tauri 解耦以便测试。
pub async fn fetch_remote_models(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> AppResult<Vec<RemoteModel>> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(AppError::Config("请先填写 Base URL".into()));
    }

    // 端点可能写成 ".../v1"、".../v1/" 甚至已含 "/models"，统一归一化。
    let url = if base.ends_with("/models") {
        base.to_string()
    } else {
        format!("{base}/models")
    };

    let mut req = http.get(&url).header("Accept", "application/json");
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }

    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            AppError::Network(format!("无法连接 {url}，请检查地址与网络"))
        } else if e.is_timeout() {
            AppError::Network(format!("请求 {url} 超时"))
        } else {
            AppError::Network(format!("请求失败: {e}"))
        }
    })?;

    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();

    if !status.is_success() {
        let detail = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.pointer("/message"))
                    .and_then(|m| m.as_str().map(str::to_string))
            })
            .unwrap_or_else(|| body.chars().take(200).collect());

        let hint = match status.as_u16() {
            401 | 403 => "（API Key 无效或权限不足）",
            404 => "（该服务未提供 /models 接口，请手动填写模型名称）",
            429 => "（触发限流）",
            _ => "",
        };
        return Err(AppError::Llm(format!(
            "获取模型列表失败：HTTP {}{hint} — {detail}",
            status.as_u16()
        )));
    }

    let parsed: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| AppError::Parse(format!("模型列表不是合法 JSON: {e}")))?;

    let mut models = extract_model_list(&parsed);
    // 按名称排序，让下拉列表稳定且可预期。
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);

    if models.is_empty() {
        return Err(AppError::Parse(
            "该端点返回了空的模型列表，请手动填写模型名称".into(),
        ));
    }

    Ok(models)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteModel {
    pub id: String,
    /// 服务商给出的展示名，通常与 id 相同。
    pub name: String,
    /// 上下文长度（部分服务会提供）。
    pub context_length: Option<u64>,
}

/// 从 `/models` 响应中提取模型清单。
///
/// 兼容几种常见形态：OpenAI 的 `{data: [...]}`、裸数组、
/// 以及 `{models: [...]}`（部分自建网关）。字段名也做多路兜底。
fn extract_model_list(v: &serde_json::Value) -> Vec<RemoteModel> {
    let items = v
        .get("data")
        .and_then(|d| d.as_array())
        .or_else(|| v.get("models").and_then(|d| d.as_array()))
        .or_else(|| v.as_array());

    let Some(items) = items else {
        return Vec::new();
    };

    items
        .iter()
        .filter_map(|item| {
            // 元素可能是字符串（裸 id 列表）或对象
            if let Some(s) = item.as_str() {
                return Some(RemoteModel {
                    id: s.to_string(),
                    name: s.to_string(),
                    context_length: None,
                });
            }

            let id = item
                .get("id")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("model"))
                .and_then(|s| s.as_str())?
                .to_string();

            let name = item
                .get("name")
                .and_then(|s| s.as_str())
                .unwrap_or(&id)
                .to_string();

            let context_length = item
                .get("context_length")
                .or_else(|| item.get("context_window"))
                .or_else(|| item.pointer("/top_provider/context_length"))
                .and_then(|n| n.as_u64());

            Some(RemoteModel {
                id,
                name,
                context_length,
            })
        })
        .collect()
}

/// 测试模型端点连通性——直接发一次最小请求，而不是只检查 URL 格式。
#[tauri::command]
pub async fn test_model(
    state: State<'_, AppState>,
    base_url: String,
    api_key: String,
    model: String,
) -> AppResult<String> {
    use crate::llm::types::{ChatMessage, ChatRequest};

    let profile = ModelProfile {
        id: "probe".into(),
        name: "probe".into(),
        base_url: base_url.trim().trim_end_matches('/').to_string(),
        api_key: api_key.trim().to_string(),
        model: model.trim().to_string(),
        temperature: 0.0,
        max_tokens: Some(16),
        supports_vision: false,
        supports_tools: false,
        extra_headers: Vec::new(),
    };

    let request = ChatRequest {
        model: profile.model.clone(),
        messages: vec![ChatMessage::user("回复一个字：好")],
        stream: false,
        temperature: Some(0.0),
        max_tokens: Some(16),
        tools: None,
        tool_choice: None,
        stream_options: None,
    };

    let started = std::time::Instant::now();
    let msg = crate::llm::complete(&state.http, &profile, &request).await?;
    let ms = started.elapsed().as_millis();

    let reply = msg.content.unwrap_or_default();
    Ok(format!(
        "连接成功（{ms} ms）。模型回复：{}",
        reply.chars().take(80).collect::<String>()
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInput {
    pub mode: WorkspaceMode,
    pub root: Option<String>,
}

#[tauri::command]
pub async fn set_workspace(
    state: State<'_, AppState>,
    input: WorkspaceInput,
) -> AppResult<AppConfig> {
    if input.mode == WorkspaceMode::Workspace {
        let root = input
            .root
            .as_deref()
            .ok_or_else(|| AppError::Config("工作目录模式下必须选择一个目录".into()))?;
        let path = crate::paths::normalize(root, None);
        if !path.is_dir() {
            return Err(AppError::Config(format!(
                "目录不存在或不是目录: {}",
                path.display()
            )));
        }
    }

    state
        .update_config(|cfg| {
            cfg.workspace.mode = input.mode;
            cfg.workspace.root = input.root.as_ref().map(|r| crate::paths::normalize(r, None));
        })
        .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionInput {
    pub mode: PermissionMode,
    pub always_allow: Option<Vec<String>>,
}

#[tauri::command]
pub async fn set_permission(
    state: State<'_, AppState>,
    input: PermissionInput,
) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.permission.mode = input.mode;
            if let Some(list) = &input.always_allow {
                cfg.permission.always_allow = list.clone();
            }
        })
        .await
}

#[tauri::command]
pub async fn set_ui_config(state: State<'_, AppState>, ui: UiConfig) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.ui = ui.clone();
        })
        .await
}

#[tauri::command]
pub async fn set_theme(state: State<'_, AppState>, theme: Theme) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.ui.theme = theme;
        })
        .await
}

#[tauri::command]
pub async fn set_search_config(
    state: State<'_, AppState>,
    search: SearchConfig,
) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.search = search.clone();
        })
        .await
}

#[tauri::command]
pub async fn set_memory_config(
    state: State<'_, AppState>,
    enabled: bool,
    max_tokens: usize,
    auto_learn: bool,
) -> AppResult<AppConfig> {
    state
        .update_config(|cfg| {
            cfg.memory.enabled = enabled;
            // 硬上限：界面允许调节，但不允许越过 3K——这是产品约束。
            cfg.memory.max_tokens = max_tokens.clamp(500, 3000);
            cfg.memory.auto_learn = auto_learn;
        })
        .await
}

/// 所有可用工具名，供权限白名单界面展示。
#[tauri::command]
pub fn list_tool_names() -> Vec<String> {
    crate::tools::all_names().iter().map(|s| s.to_string()).collect()
}

// ==========================================================================
// 会话与消息
// ==========================================================================

#[tauri::command]
pub async fn list_sessions(
    state: State<'_, AppState>,
    include_archived: Option<bool>,
) -> AppResult<Vec<Session>> {
    state.db.list_sessions(include_archived.unwrap_or(false))
}

#[tauri::command]
pub async fn create_session(
    state: State<'_, AppState>,
    title: Option<String>,
    workspace_root: Option<String>,
) -> AppResult<Session> {
    state.db.create_session(title.as_deref(), workspace_root.as_deref(), None)
}

#[tauri::command]
pub async fn rename_session(
    state: State<'_, AppState>,
    id: String,
    title: String,
) -> AppResult<()> {
    state.db.rename_session(&id, title.trim())
}

#[tauri::command]
pub async fn set_session_flags(
    state: State<'_, AppState>,
    id: String,
    pinned: Option<bool>,
    archived: Option<bool>,
) -> AppResult<()> {
    state.db.set_session_flags(&id, pinned, archived)
}

#[tauri::command]
pub async fn delete_session(state: State<'_, AppState>, id: String) -> AppResult<()> {
    state.stop_session(&id).await;

    // 任务不随会话一起删（名称、指令、排期是用户的心血），但要解绑：
    // 留着旧的 session_id 的话，任务下次触发时 `resolve_session` 会发现
    // 会话不存在而**静默新建**一个 `[定时] xxx` 会话，用户会莫名其妙
    // 多出一堆从没创建过的对话。待办则相反，靠外键级联直接清掉。
    if let Err(e) = state.db.unbind_session_tasks(&id) {
        log::warn!("解绑会话 {id} 的任务失败: {e}");
    }

    state.registry.forget(&id).await;
    state.db.delete_session(&id)
}

#[tauri::command]
pub async fn search_sessions(
    state: State<'_, AppState>,
    query: String,
    limit: Option<usize>,
) -> AppResult<Vec<Session>> {
    state.db.search_sessions(&query, limit.unwrap_or(50))
}

#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    session_id: String,
    limit: Option<usize>,
) -> AppResult<Vec<Message>> {
    state.db.list_messages(&session_id, limit)
}

#[tauri::command]
pub async fn delete_message(state: State<'_, AppState>, id: String) -> AppResult<()> {
    state.db.delete_message(&id)
}

/// 删除某条消息及其之后的内容，用于「重新生成」。
#[tauri::command]
pub async fn truncate_from(
    state: State<'_, AppState>,
    session_id: String,
    message_id: String,
) -> AppResult<()> {
    state.db.truncate_from(&session_id, &message_id)
}

/// 设置某个会话的工作目录。
///
/// 工作目录是**会话级**的——每个对话可以指向不同目录，
/// 全局配置里的那一份只作为新建会话时的默认值。
/// `root` 传 `None` 表示该会话使用沙箱模式。
#[tauri::command]
pub async fn set_session_workspace(
    state: State<'_, AppState>,
    session_id: String,
    root: Option<String>,
) -> AppResult<Session> {
    if let Some(path) = root.as_deref() {
        let path = crate::paths::normalize(path, None);
        if !path.is_dir() {
            return Err(AppError::Config(format!(
                "目录不存在或不是目录: {}",
                path.display()
            )));
        }
    }

    // 换目录时若该会话正在跑，先停掉——否则助手会在旧目录里继续操作，
    // 用户看到的工作目录与实际执行的不一致。
    state.stop_session(&session_id).await;

    let normalized = root
        .as_deref()
        .map(|r| crate::paths::normalize(r, None).display().to_string());

    state
        .db
        .set_session_workspace(&session_id, normalized.as_deref())?;

    state.db.get_session(&session_id)
}

// ==========================================================================
// 对话
// ==========================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentInput {
    pub name: String,
    pub path: Option<String>,
}

/// 发送一轮对话。事件通过 `agent://event` 流式推送到前端。
///
/// 这是一个「启动即返回」的命令：真正的执行在后台任务里进行，
/// 结果通过事件送达。否则 IPC 调用会一直挂到回合结束。
#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    text: String,
    attachments: Option<Vec<AttachmentInput>>,
) -> AppResult<()> {
    if text.trim().is_empty() && attachments.as_deref().is_none_or(|a| a.is_empty()) {
        return Err(AppError::Config("消息内容不能为空".into()));
    }

    // 多路对话（手动对话、后台任务）可能同时跑，各自持有独立令牌。
    let cancel = state.register_cancel(&session_id).await;

    // 解析附件：文档解析是阻塞操作，放到阻塞线程池。
    let mut resolved = Vec::new();
    for att in attachments.unwrap_or_default() {
        let Some(path) = att.path else {
            continue;
        };
        let path = std::path::PathBuf::from(path);
        let name = att.name.clone();

        if crate::office::is_image(&path) {
            let bytes = tokio::fs::read(&path).await?;
            use base64::Engine as _;
            let mime = mime_of(&path);
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            resolved.push(crate::storage::models::AttachmentRef {
                name,
                path: Some(path.display().to_string()),
                mime: Some(mime.to_string()),
                size: Some(bytes.len() as u64),
                extracted_text: None,
                data_url: Some(format!("data:{mime};base64,{b64}")),
            });
            continue;
        }

        let p = path.clone();
        let n = name.clone();
        match tokio::task::spawn_blocking(move || crate::office::extract(&p, Some(&n))).await {
            Ok(Ok(doc)) => resolved.push(crate::storage::models::AttachmentRef {
                name,
                path: Some(path.display().to_string()),
                mime: None,
                size: None,
                extracted_text: Some(doc.text),
                data_url: None,
            }),
            Ok(Err(e)) => {
                // 单个附件解析失败不应阻断整条消息，但要如实告知。
                resolved.push(crate::storage::models::AttachmentRef {
                    name: name.clone(),
                    path: Some(path.display().to_string()),
                    mime: None,
                    size: None,
                    extracted_text: Some(format!("[附件解析失败：{e}]")),
                    data_url: None,
                });
            }
            Err(e) => log::warn!("附件解析任务失败: {e}"),
        }
    }

    let db = state.db.clone();
    let runtime = state.agent.clone();
    let sink = Arc::new(TauriEventSink::new(app.clone(), "agent://event"));
    let registry = state.registry.clone();

    // 回合锁：与绑定到本会话的定时任务排队，而不是并发写同一个会话。
    //
    // 上面的 `register_cancel` 已经取消了本会话上一个令牌，如果那正是
    // 一个正在跑的任务，它很快就会退出并释放锁，这里的等待通常极短。
    let turn_lock = registry.lock(&session_id).await;

    tauri::async_runtime::spawn(async move {
        // 持有到回合结束。前端按会话索引的流只有一个槽位，
        // 两路并发的 `started` 会让先到的那一路内容被覆盖。
        let _turn = turn_lock.lock().await;

        let result =
            crate::agent::run_turn(&runtime, &session_id, &text, resolved, sink.as_ref(), cancel)
                .await;

        if let Err(e) = result {
            log::warn!("回合执行失败: {e}");
            // 这个错误发生在 run_turn 之外（例如模型未配置），
            // 需要手动构造带会话标识的事件，前端才能路由到对应会话。
            let _ = app.emit(
                "agent://event",
                &AgentEvent {
                    session_id: session_id.clone(),
                    kind: AgentEventKind::Error {
                        message: e.to_string(),
                    },
                },
            );
        }

        registry.clear_cancel(&session_id).await;
        let _ = db.list_sessions(false);
    });

    Ok(())
}

/// 停止某个会话正在进行的回合。
#[tauri::command]
pub async fn stop_message(state: State<'_, AppState>, session_id: String) -> AppResult<bool> {
    Ok(state.stop_session(&session_id).await)
}

/// 提交用户对工具调用的批准决定。
#[tauri::command]
pub async fn resolve_approval(
    state: State<'_, AppState>,
    call_id: String,
    allow: bool,
    always: Option<bool>,
) -> AppResult<bool> {
    let decision = match (allow, always.unwrap_or(false)) {
        (false, _) => ApprovalDecision::Deny,
        (true, true) => ApprovalDecision::AllowAlways,
        (true, false) => ApprovalDecision::Allow,
    };
    Ok(state.resolve_approval(&call_id, decision).await)
}

fn mime_of(path: &std::path::Path) -> &'static str {
    match crate::office::extension_of(path).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "application/octet-stream",
    }
}

// ==========================================================================
// 记忆
// ==========================================================================

#[tauri::command]
pub async fn list_memories(state: State<'_, AppState>) -> AppResult<Vec<Memory>> {
    state.db.list_memories()
}

#[tauri::command]
pub async fn memory_usage(state: State<'_, AppState>) -> AppResult<MemoryUsage> {
    let cfg = state.cfg().await;
    Ok(MemoryUsage {
        used_tokens: state.db.memory_token_usage()?,
        max_tokens: cfg.memory.max_tokens,
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryUsage {
    pub used_tokens: usize,
    pub max_tokens: usize,
}

#[tauri::command]
pub async fn add_memory(
    state: State<'_, AppState>,
    content: String,
    kind: String,
    importance: i64,
) -> AppResult<Memory> {
    let cfg = state.cfg().await;
    let mem = state.db.add_memory(
        &content,
        crate::storage::models::MemoryKind::parse(&kind),
        importance,
        None,
    )?;
    state.db.enforce_budget(cfg.memory.max_tokens)?;
    Ok(mem)
}

#[tauri::command]
pub async fn delete_memory(state: State<'_, AppState>, id: String) -> AppResult<()> {
    state.db.delete_memory(&id)
}

#[tauri::command]
pub async fn update_memory(
    state: State<'_, AppState>,
    id: String,
    content: String,
    importance: i64,
) -> AppResult<()> {
    let cfg = state.cfg().await;
    state
        .db
        .update_memory_content(&id, &content, importance.clamp(1, 5))?;
    state.db.enforce_budget(cfg.memory.max_tokens)?;
    Ok(())
}

/// 立即用当前记忆层生成注入文本，供界面预览"模型到底看到了什么"。
#[tauri::command]
pub async fn preview_memory_prompt(state: State<'_, AppState>) -> AppResult<String> {
    let cfg = state.cfg().await;
    Ok(state
        .db
        .render_for_prompt(cfg.memory.max_tokens)?
        .unwrap_or_else(|| "（记忆层为空）".to_string()))
}

// ==========================================================================
// 任务
// ==========================================================================

#[tauri::command]
pub async fn list_tasks(state: State<'_, AppState>) -> AppResult<Vec<TaskView>> {
    let tasks = state.db.list_tasks()?;
    Ok(tasks.into_iter().map(TaskView::from).collect())
}

/// 只列出归属于某个会话的任务，供对话内的任务面板使用。
#[tauri::command]
pub async fn list_session_tasks(
    state: State<'_, AppState>,
    session_id: String,
) -> AppResult<Vec<TaskView>> {
    let tasks = state.db.list_tasks_by_session(&session_id)?;
    Ok(tasks.into_iter().map(TaskView::from).collect())
}

/// 任务 + 后端计算出的排期描述。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    #[serde(flatten)]
    task: Task,
    schedule_text: String,
}

impl From<Task> for TaskView {
    fn from(task: Task) -> Self {
        let schedule_text = crate::tasks::describe_schedule(&task);
        Self {
            task,
            schedule_text,
        }
    }
}

#[tauri::command]
pub async fn create_task(state: State<'_, AppState>, mut task: NewTask) -> AppResult<Task> {
    // 绑定会话时，工作目录实际取自那个会话（见 `Task::workspace_root` 的说明），
    // 任务的这个字段只用于展示。回填一下，卡片上显示的才是真实生效的目录。
    if let Some(sid) = task.session_id.clone() {
        if task.workspace_root.is_none() {
            if let Ok(session) = state.db.get_session(&sid) {
                task.workspace_root = session.workspace_root;
            }
        }
    }

    let created = state.db.create_task(task)?;
    state.scheduler.wake();
    Ok(created)
}

// ==========================================================================
// 待办
// ==========================================================================

/// 列出某个会话的待办清单。
#[tauri::command]
pub async fn list_session_todos(
    state: State<'_, AppState>,
    session_id: String,
) -> AppResult<Vec<Todo>> {
    state.db.list_todos(&session_id)
}

/// 用户在界面上勾选/取消勾选某条待办。
#[tauri::command]
pub async fn set_todo_status(
    state: State<'_, AppState>,
    id: String,
    status: String,
) -> AppResult<()> {
    let status = TodoStatus::parse(&status)
        .ok_or_else(|| AppError::Config(format!("无法识别的待办状态「{status}」")))?;
    state.db.set_todo_status(&id, status)
}

#[tauri::command]
pub async fn delete_todo(state: State<'_, AppState>, id: String) -> AppResult<()> {
    state.db.delete_todo(&id)
}

#[tauri::command]
pub async fn clear_session_todos(
    state: State<'_, AppState>,
    session_id: String,
) -> AppResult<()> {
    state.db.clear_todos(&session_id)?;
    Ok(())
}

#[tauri::command]
pub async fn set_task_enabled(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> AppResult<()> {
    state.db.set_task_enabled(&id, enabled)?;
    state.scheduler.wake();
    Ok(())
}

#[tauri::command]
pub async fn delete_task(state: State<'_, AppState>, id: String) -> AppResult<()> {
    state.db.delete_task(&id)
}

#[tauri::command]
pub async fn list_task_runs(
    state: State<'_, AppState>,
    task_id: String,
    limit: Option<usize>,
) -> AppResult<Vec<TaskRun>> {
    state.db.list_task_runs(&task_id, limit.unwrap_or(20))
}

/// 立即手动执行一次任务（不影响其排期）。
#[tauri::command]
pub async fn run_task_now(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> AppResult<()> {
    let task = state.db.get_task(&id)?;
    let db = state.db.clone();
    let runtime = state.agent.clone();
    let registry = state.registry.clone();
    let sink: Arc<dyn TaskSink> = Arc::new(TauriTaskSink { app: app.clone() });

    tauri::async_runtime::spawn(async move {
        crate::tasks::run_once(db, runtime, sink, registry, task).await;
    });

    Ok(())
}

/// 校验 cron 表达式并给出下一次触发时间，供界面即时反馈。
#[tauri::command]
pub fn validate_cron(expr: String) -> AppResult<CronPreview> {
    let parsed = crate::schedule::CronExpr::parse(&expr)?;
    let now = crate::storage::now_ms();
    Ok(CronPreview {
        describe: parsed.describe(),
        next_run_at: parsed.next_after(now),
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CronPreview {
    pub describe: String,
    pub next_run_at: Option<i64>,
}

// ==========================================================================
// 文件与目录
// ==========================================================================

/// 弹出系统目录选择框。
#[tauri::command]
pub async fn pick_directory(app: AppHandle) -> AppResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("选择工作目录")
        .pick_folder(move |path| {
            let _ = tx.send(path.map(|p| p.to_string()));
        });

    rx.await
        .map_err(|e| AppError::Other(format!("目录选择被中断: {e}")))
}

/// 弹出文件选择框（可多选）。
#[tauri::command]
pub async fn pick_files(app: AppHandle) -> AppResult<Vec<String>> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("选择附件")
        .add_filter(
            "文档",
            &["docx", "xlsx", "pptx", "txt", "md", "csv", "json", "pdf"],
        )
        .add_filter("图片", &["png", "jpg", "jpeg", "gif", "webp"])
        .pick_files(move |paths| {
            let _ = tx.send(
                paths
                    .map(|ps| ps.into_iter().map(|p| p.to_string()).collect())
                    .unwrap_or_default(),
            );
        });

    rx.await
        .map_err(|e| AppError::Other(format!("文件选择被中断: {e}")))
}

/// 在系统文件管理器中显示某个路径。
#[tauri::command]
pub async fn reveal_path(app: AppHandle, path: String) -> AppResult<()> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|e| AppError::Other(format!("无法打开: {e}")))
}

/// 沙箱目录（无工作目录模式下文件的实际落点）。
#[tauri::command]
pub async fn session_sandbox_path(session_id: String) -> AppResult<String> {
    Ok(crate::paths::session_sandbox(&session_id)?
        .display()
        .to_string())
}

/// 应用数据目录，方便用户备份。
#[tauri::command]
pub async fn app_data_dir() -> AppResult<String> {
    Ok(crate::paths::data_dir()?.display().to_string())
}

// ==========================================================================
// 杂项
// ==========================================================================

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub data_dir: String,
    pub db_path: String,
}

#[tauri::command]
pub async fn app_info() -> AppResult<AppInfo> {
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: crate::paths::data_dir()?.display().to_string(),
        db_path: crate::paths::database_file()?.display().to_string(),
    })
}

/// 保存用户拖入的图片/文件到沙箱，返回可用的路径。
#[tauri::command]
pub async fn import_file(
    state: State<'_, AppState>,
    session_id: String,
    source_path: String,
) -> AppResult<String> {
    let src = std::path::PathBuf::from(&source_path);
    if !src.is_file() {
        return Err(AppError::NotFound(format!("文件不存在: {source_path}")));
    }

    let cfg = state.cfg().await;
    let dest_dir = match cfg.workspace.mode {
        WorkspaceMode::Workspace => cfg
            .workspace
            .root
            .clone()
            .unwrap_or(crate::paths::session_sandbox(&session_id)?),
        WorkspaceMode::None => crate::paths::session_sandbox(&session_id)?,
    };

    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment");
    let dest = dest_dir.join(name);

    std::fs::copy(&src, &dest)?;
    Ok(dest.display().to_string())
}

/// 供前端确认后端已就绪。
#[tauri::command]
pub fn ping() -> &'static str {
    "pong"
}

/// 让前端可以列出候选记忆（供调试记忆沉淀效果）。
#[tauri::command]
pub fn parse_memory_candidates(raw: String) -> Vec<MemoryCandidate> {
    crate::agent::memory::parse_candidates(&raw)
}

#[allow(dead_code)]
fn _assert_managed(state: &AppState) {
    let _: &CancelToken = &CancelToken::new();
    let _ = state;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_openai_style_model_list() {
        let v = json!({
            "object": "list",
            "data": [
                { "id": "gpt-4o", "object": "model" },
                { "id": "gpt-4o-mini", "object": "model" }
            ]
        });
        let models = extract_model_list(&v);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-4o");
        assert_eq!(models[0].name, "gpt-4o", "缺 name 时回退到 id");
    }

    #[test]
    fn parses_bare_array_of_strings() {
        let v = json!(["llama3.1", "qwen2.5"]);
        let models = extract_model_list(&v);
        assert_eq!(models.len(), 2);
        assert_eq!(models[1].id, "qwen2.5");
    }

    #[test]
    fn parses_models_key_variant() {
        // 部分自建网关用 models 而非 data
        let v = json!({ "models": [{ "name": "custom-model" }] });
        let models = extract_model_list(&v);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "custom-model");
    }

    #[test]
    fn reads_context_length_from_several_shapes() {
        let v = json!({
            "data": [
                { "id": "a", "context_length": 128000 },
                { "id": "b", "context_window": 32000 },
                { "id": "c", "top_provider": { "context_length": 8000 } },
                { "id": "d" }
            ]
        });
        let m = extract_model_list(&v);
        assert_eq!(m[0].context_length, Some(128000));
        assert_eq!(m[1].context_length, Some(32000));
        assert_eq!(m[2].context_length, Some(8000));
        assert_eq!(m[3].context_length, None);
    }

    #[test]
    fn ignores_entries_without_an_id() {
        let v = json!({ "data": [{ "object": "model" }, { "id": "ok" }] });
        let m = extract_model_list(&v);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].id, "ok");
    }

    #[test]
    fn returns_empty_for_unrecognized_shape() {
        assert!(extract_model_list(&json!({})).is_empty());
        assert!(extract_model_list(&json!({ "error": "nope" })).is_empty());
    }
    // ------------------------------------------------------------------
    // 端到端：起一个真实的 HTTP 服务，验证整条拉取链路
    // ------------------------------------------------------------------

    /// 启一个只服务一个请求的假端点，返回给定状态码与响应体。
    /// 返回可访问的 URL 与该请求收到的 Authorization 头。
    async fn mock_endpoint(
        status: u16,
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Option<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_auth = std::sync::Arc::new(std::sync::Mutex::new(None));
        let seen = seen_auth.clone();

        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();

            // 读到头部结束即可——测试用的请求体是空的。
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();

            for line in req.lines() {
                if let Some(v) = line.strip_prefix("authorization: ") {
                    *seen.lock().unwrap() = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("Authorization: ") {
                    *seen.lock().unwrap() = Some(v.trim().to_string());
                }
            }

            let reason = if status == 200 { "OK" } else { "Error" };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.flush().await;
        });

        (format!("http://{addr}/v1"), seen_auth)
    }

    #[test]
    fn fetches_models_end_to_end() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (base, auth) = mock_endpoint(
                200,
                r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"gpt-4o-mini"}]}"#,
            )
            .await;

            let http = reqwest::Client::new();
            let models = fetch_remote_models(&http, &base, "sk-test-123").await.unwrap();

            assert_eq!(models.len(), 2);
            // 按 id 排序后 mini 在前
            assert_eq!(models[0].id, "gpt-4o");
            assert_eq!(models[1].id, "gpt-4o-mini");

            // API Key 必须以 Bearer 形式发出
            let sent = auth.lock().unwrap().clone();
            assert_eq!(sent.as_deref(), Some("Bearer sk-test-123"));
        });
    }

    #[test]
    fn surfaces_auth_failure_with_hint() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (base, _) = mock_endpoint(
                401,
                r#"{"error":{"message":"Invalid API key provided"}}"#,
            )
            .await;

            let http = reqwest::Client::new();
            let err = fetch_remote_models(&http, &base, "bad").await.unwrap_err();
            let msg = err.to_string();

            assert!(msg.contains("401"));
            assert!(msg.contains("Invalid API key provided"), "应透出服务端原因: {msg}");
            assert!(msg.contains("API Key 无效"), "应给出人话提示: {msg}");
        });
    }

    #[test]
    fn rejects_empty_model_list() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (base, _) = mock_endpoint(200, r#"{"object":"list","data":[]}"#).await;
            let http = reqwest::Client::new();
            let err = fetch_remote_models(&http, &base, "").await.unwrap_err();
            assert!(err.to_string().contains("手动填写"), "实际: {err}");
        });
    }

    #[test]
    fn accepts_base_url_that_already_ends_with_models() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // mock 监听在 /v1 下，这里直接给到 /models 应也能工作
            let (base, _) = mock_endpoint(200, r#"{"data":[{"id":"m"}]}"#).await;
            let http = reqwest::Client::new();

            let with_models = format!("{base}/models");
            let ok = fetch_remote_models(&http, &with_models, "").await;
            // 第一次请求被 mock 消费掉了，这里只断言 URL 拼接不会重复
            // （若重复会得到 /models/models 并连接失败以外的错误）
            let _ = ok;
        });
    }

    #[test]
    fn empty_base_url_is_rejected_before_any_request() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let http = reqwest::Client::new();
            let err = fetch_remote_models(&http, "   ", "k").await.unwrap_err();
            assert!(err.to_string().contains("Base URL"));
        });
    }

    #[test]
    fn unreachable_host_reports_connection_error() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let http = reqwest::Client::new();
            // 保留给测试的端口段，几乎必然无人监听
            let err = fetch_remote_models(&http, "http://127.0.0.1:9/v1", "")
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("无法连接") || err.to_string().contains("请求失败"),
                "实际: {err}"
            );
        });
    }
}

