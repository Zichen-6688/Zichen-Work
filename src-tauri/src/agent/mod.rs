//! Agent 主循环。
//!
//! 一次「回合」的完整流程：
//! 1. 组装上下文（系统提示词 + 记忆层 + 历史消息 + 本轮输入）
//! 2. 循环调用模型；模型要求调用工具时，经权限门控后执行并把结果回填
//! 3. 落盘对话
//! 4. **记忆沉淀**：独立调用一次模型，提炼值得长期保留的信息
//!
//! 第 4 步是"尽力而为"——失败只记录，不影响已经交付的结果。

pub mod memory;
pub mod prompt;

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use tokio::sync::{Mutex, RwLock, oneshot};

use crate::config::{AppConfig, ModelProfile};
use crate::error::{AppError, AppResult};
use crate::llm::types::{
    ChatMessage, ChatRequest, ContentPart, ImageUrl, MessageContent, StreamOptions, ToolCall,
};
use crate::llm::{CancelToken, ChatEvent, ToolCallAccumulator};
use crate::storage::models::{
    AttachmentRef, Message, MessageMeta, Role, SourceRef, Todo, ToolCallRecord, ToolCallStatus,
};
use crate::storage::Db;
use crate::tokens;
use crate::tools::{self, ToolEnv, ToolOutcome};

/// 单轮最多允许的"模型 → 工具 → 模型"往返次数。
///
/// 设上限是为了防止模型陷入死循环（例如反复读同一个文件），
/// 无限循环会持续消耗 token 且永远不会返回。
///
/// 取 100 而不是更小的值：复杂任务（跨多文件重构、逐项排查）正常就会走到几十轮，
/// 上限太低会把本可完成的任务截断在半路。真正危险的是死循环，而那种情况在几十轮内
/// 就会显现，多给的轮次不会显著放大损失；何况撞限后还有一次不带工具的收尾调用兜底
/// （见 [`request_wrap_up`]），最坏情况也能给用户一份可用的总结。
const MAX_TOOL_ROUNDS: usize = 100;

/// 注入给模型的工具结果总量上限，超出部分会被截断。
const TOOL_RESULT_TOKEN_BUDGET: usize = 8_000;

// ==========================================================================
// 事件
// ==========================================================================

/// 回合过程中发生的各类事件。
///
/// 单独定义而不直接推送给前端：每个事件都必须带上"属于哪个会话"，
/// 由 [`AgentEvent`] 统一封装，避免漏掉某个变体导致前端无法路由。
#[derive(Debug, Clone, Serialize)]
// `rename_all` 只作用于**变体名**；字段名要靠 `rename_all_fields`。
// 少了它，前端拿到的会是 call_id / duration_ms / usage_tokens，
// 而 TypeScript 侧按 callId / durationMs / usageTokens 读取 —— 全部 undefined。
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AgentEventKind {
    /// 回合开始。
    Started,
    /// 正文增量。
    TextDelta { text: String },
    /// 思维链增量。
    ReasoningDelta { text: String },
    /// 模型请求调用工具，等待批准。
    ToolApprovalRequired {
        call_id: String,
        name: String,
        arguments: String,
        /// 一句话说明这次调用要做什么。
        preview: String,
    },
    /// 工具开始执行。
    ToolStarted {
        call_id: String,
        name: String,
        arguments: String,
    },
    /// 工具执行结束。
    ToolFinished {
        call_id: String,
        name: String,
        status: ToolCallStatus,
        display: String,
        duration_ms: u64,
    },
    /// 本轮引用到的网页来源。
    Sources { sources: Vec<SourceRef> },
    /// token 用量。
    Usage {
        prompt_tokens: usize,
        completion_tokens: usize,
    },
    /// 记忆层发生变化。
    MemoryUpdated {
        added: usize,
        merged: usize,
        evicted: usize,
        usage_tokens: usize,
    },
    /// 本会话的待办清单被整体改写。
    ///
    /// 带上**全量列表**而不是"请重新拉取"：写入方就在手里，
    /// 省一次往返，也免得两次快速更新出现"后到的先到"。
    TodoUpdated { todos: Vec<Todo> },
    /// 回合正常结束。
    Finished {
        message_id: String,
        content: String,
    },
    /// 发生错误。
    Error { message: String },
    /// 被用户取消。
    Cancelled,
}

/// 推送给前端的完整事件：事件本身 + 它属于哪个会话。
///
/// 带上会话标识是必须的——同一时刻可能有多个会话在流式输出
/// （手动对话、后台任务），前端要靠它把增量路由到
/// 对应会话的流上，否则切走再切回就会丢内容或串台。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEvent {
    pub session_id: String,
    #[serde(flatten)]
    pub kind: AgentEventKind,
}

/// 事件的接收端。Tauri 层把它桥接到前端，测试里收集进 Vec。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: AgentEvent);
}

/// 绑定了会话的事件发送器。
///
/// 让调用方不必在每个发射点重复写 `session_id`——漏写一个就会导致
/// 该事件在前端路由失败，而这种错误在编译期是看不出来的。
#[derive(Clone, Copy)]
struct Emitter<'a> {
    sink: &'a dyn EventSink,
    session_id: &'a str,
}

impl Emitter<'_> {
    fn emit(&self, kind: AgentEventKind) {
        self.sink.emit(AgentEvent {
            session_id: self.session_id.to_string(),
            kind,
        });
    }
}

/// 把事件收集到 Vec（测试用）。
#[cfg(test)]
#[derive(Default)]
pub struct CollectingSink(pub std::sync::Mutex<Vec<AgentEvent>>);

#[cfg(test)]
impl EventSink for CollectingSink {
    fn emit(&self, event: AgentEvent) {
        self.0.lock().unwrap().push(event);
    }
}

// ==========================================================================
// 审批
// ==========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// 本次允许。
    Allow,
    /// 允许，且本回合内同类操作不再询问。
    AllowAlways,
    /// 拒绝。
    Deny,
}

/// 待批准的调用：`call_id` → 回传用户决定的通道。
pub type PendingApprovals = Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>;

// ==========================================================================
// 运行时
// ==========================================================================

/// Agent 运行所需的共享状态。
pub struct AgentRuntime {
    pub db: Arc<Db>,
    pub http: reqwest::Client,
    pub config: Arc<RwLock<AppConfig>>,
    pub approvals: PendingApprovals,
}

impl AgentRuntime {
    pub fn new(db: Arc<Db>, http: reqwest::Client, config: Arc<RwLock<AppConfig>>) -> Self {
        Self {
            db,
            http,
            config,
            approvals: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 提交用户对某个待批准调用的决定。
    pub async fn resolve_approval(&self, call_id: &str, decision: ApprovalDecision) -> bool {
        let mut pending = self.approvals.lock().await;
        match pending.remove(call_id) {
            Some(tx) => tx.send(decision).is_ok(),
            None => false,
        }
    }

    /// 取消所有等待中的批准（例如用户点了停止）。
    pub async fn cancel_pending_approvals(&self) {
        let mut pending = self.approvals.lock().await;
        for (_, tx) in pending.drain() {
            let _ = tx.send(ApprovalDecision::Deny);
        }
    }
}

/// 一个回合的产出。
pub struct TurnResult {
    pub assistant_message_id: String,
    pub content: String,
}

// ==========================================================================
// 主循环
// ==========================================================================

/// 执行一个完整回合。
pub async fn run_turn(
    rt: &AgentRuntime,
    session_id: &str,
    user_input: &str,
    attachments: Vec<AttachmentRef>,
    sink: &dyn EventSink,
    cancel: CancelToken,
) -> AppResult<TurnResult> {
    // 所有事件都经由 emit 发出，自动带上会话标识。
    let emit = Emitter { sink, session_id };

    emit.emit(AgentEventKind::Started);

    let cfg = rt.config.read().await.clone();

    let profile = memory::ensure_profile(cfg.active_profile())?.clone();

    let env = build_tool_env(rt, &cfg, session_id).await?;

    // 会话首次发言时用首条消息自动命名。
    if let Ok(Some(title)) = rt.db.autotitle_if_default(session_id, user_input) {
        log::debug!("会话自动命名为: {title}");
    }

    // 用户消息落盘（含附件引用）。
    let user_meta = MessageMeta {
        attachments: attachments.clone(),
        ..Default::default()
    };
    rt.db
        .append_message(session_id, Role::User, user_input, &user_meta)?;

    // 组装上下文。
    let memory_block = if cfg.memory.enabled {
        rt.db.render_for_prompt(cfg.memory.max_tokens)?
    } else {
        None
    };

    // 待办清单不在消息历史里，必须单独注入——否则上下文一裁剪，
    // 模型就忘了自己列过哪些步骤。
    let todo_block = prompt::render_todos(&rt.db.list_todos(session_id).unwrap_or_default());

    let system_prompt = prompt::build(&env, memory_block.as_deref(), todo_block.as_deref());
    let mut messages = vec![ChatMessage::system(system_prompt)];

    // 历史消息（不含刚落盘的本轮输入，它在下面单独构造以带上附件）。
    let history = rt.db.list_messages(session_id, Some(60))?;
    for m in history.iter().filter(|m| !m.id.is_empty() && m.role != Role::System) {
        // 最后一条就是本轮用户消息，跳过，改用下面的带附件版本
        if m.role == Role::User && m.content == user_input && m.meta.attachments.len() == attachments.len() {
            continue;
        }
        append_history_message(&mut messages, m, &profile);
    }
    messages.push(build_user_message(user_input, &attachments, &profile));

    let tool_defs = if profile.supports_tools {
        Some(tools::definitions())
    } else {
        None
    };

    // ---- 工具调用往返循环 ----
    let mut final_text = String::new();
    let mut all_tool_records: Vec<ToolCallRecord> = Vec::new();
    let mut all_sources: Vec<SourceRef> = Vec::new();
    let mut all_attachments: Vec<AttachmentRef> = attachments.clone();
    let mut usage = (0usize, 0usize);
    // 是否因撞上轮次上限而退出循环（区别于模型自己给出最终答复而正常结束）。
    let mut hit_round_limit = false;

    for round in 0..MAX_TOOL_ROUNDS {
        if cancel.is_cancelled() {
            return finish_cancelled(
                rt,
                session_id,
                &final_text,
                &all_tool_records,
                &all_sources,
                &all_attachments,
                &emit,
            );
        }

        let request = ChatRequest {
            model: profile.model.clone(),
            messages: messages.clone(),
            stream: cfg.ui.streaming,
            temperature: Some(profile.temperature),
            max_tokens: profile.max_tokens,
            tools: tool_defs.clone(),
            tool_choice: None,
            stream_options: if cfg.ui.streaming {
                Some(StreamOptions {
                    include_usage: true,
                })
            } else {
                None
            },
        };

        let mut text = String::new();
        let mut acc = ToolCallAccumulator::new();

        if cfg.ui.streaming {
            let result = crate::llm::stream_chat(&rt.http, &profile, &request, &cancel, |ev| {
                match ev {
                    ChatEvent::TextDelta(t) => {
                        text.push_str(&t);
                        emit.emit(AgentEventKind::TextDelta { text: t });
                    }
                    ChatEvent::ReasoningDelta(t) => {
                        emit.emit(AgentEventKind::ReasoningDelta { text: t });
                    }
                    ChatEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments,
                    } => acc.push(index, id, name, &arguments),
                    ChatEvent::Usage {
                        prompt_tokens,
                        completion_tokens,
                    } => {
                        usage = (prompt_tokens, completion_tokens);
                        emit.emit(AgentEventKind::Usage {
                            prompt_tokens,
                            completion_tokens,
                        });
                    }
                    ChatEvent::Done(_) => {}
                }
            })
            .await;

            if let Err(e) = result {
                emit.emit(AgentEventKind::Error {
                    message: e.to_string(),
                });
                return Err(e);
            }
        } else {
            // 非流式：一次性拿完整响应。这条路径没有逐步读取的机会，
            // 必须用 select 竞速，否则整个请求期间都无法响应停止。
            let msg = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return finish_cancelled(
                        rt, session_id, &final_text,
                        &all_tool_records, &all_sources, &all_attachments, &emit,
                    );
                }
                r = crate::llm::complete(&rt.http, &profile, &request) => r?,
            };
            if let Some(reasoning) = msg.reasoning_content.clone() {
                if !reasoning.is_empty() {
                    emit.emit(AgentEventKind::ReasoningDelta { text: reasoning });
                }
            }
            text = msg.content.clone().unwrap_or_default();
            if !text.is_empty() {
                emit.emit(AgentEventKind::TextDelta { text: text.clone() });
            }
            for (i, tc) in msg.tool_calls.unwrap_or_default().into_iter().enumerate() {
                acc.push(i, Some(tc.id), Some(tc.function.name), &tc.function.arguments);
            }
        }

        if cancel.is_cancelled() {
            // 用户在生成过程中点了停止：把已产出的部分落盘，
            // 并以 Cancelled 通知前端——而不是伪装成正常结束。
            final_text.push_str(&text);
            return finish_cancelled(
                rt,
                session_id,
                &final_text,
                &all_tool_records,
                &all_sources,
                &all_attachments,
                &emit,
            );
        }

        let tool_calls = acc.finish();

        // 没有工具调用 → 本回合结束
        if tool_calls.is_empty() {
            final_text.push_str(&text);
            break;
        }

        // 模型既要正文又要调工具：把正文也保留下来
        if !text.is_empty() {
            final_text.push_str(&text);
        }

        messages.push(ChatMessage::with_tool_calls(
            if text.is_empty() { None } else { Some(text.clone()) },
            tool_calls.clone(),
        ));

        // 依次执行工具（同一个 assistant 消息里的多个调用按序处理）
        for call in &tool_calls {
            let record = execute_tool_call(rt, &env, call, &emit, &cancel).await;

            if let Some(results) = &record.1 {
                all_sources.extend(results.sources.clone());
                all_attachments.extend(results.attachments.clone());
            }

            messages.push(ChatMessage::tool_result(
                call.id.clone(),
                record.0.result.clone().unwrap_or_default(),
            ));
            all_tool_records.push(record.0);
        }

        // 工具执行可能耗时较久（如抓取慢速网页），执行完再检查一次，
        // 避免用户已经点了停止却还要多跑一轮模型。
        if cancel.is_cancelled() {
            return finish_cancelled(
                rt,
                session_id,
                &final_text,
                &all_tool_records,
                &all_sources,
                &all_attachments,
                &emit,
            );
        }

        if round == MAX_TOOL_ROUNDS - 1 {
            log::warn!("已达工具调用轮次上限 {MAX_TOOL_ROUNDS}，请求模型收尾");
            hit_round_limit = true;
        }
    }

    // 撞限后给模型一次**不带工具**的机会，把"做完了什么、还剩什么"讲清楚。
    // 直接贴一行方括号提示会让用户拿到半截答案，而这时模型其实已经掌握了
    // 足够信息，只是没有机会组织成一份总结。
    if hit_round_limit {
        // 用户在最后一轮里点了停止：按中断处理，不要再多跑一次模型。
        if cancel.is_cancelled() {
            return finish_cancelled(
                rt,
                session_id,
                &final_text,
                &all_tool_records,
                &all_sources,
                &all_attachments,
                &emit,
            );
        }

        match request_wrap_up(rt, &profile, cfg.ui.streaming, &messages, &emit, &cancel).await {
            Ok((text, wrap_usage)) => {
                final_text.push_str(&text);
                usage = (usage.0 + wrap_usage.0, usage.1 + wrap_usage.1);
            }
            Err(e) => {
                // 收尾是尽力而为：失败绝不能连累已经跑完的工作。
                log::warn!("收尾调用失败，退回提示文案: {e}");
                final_text.push_str("\n\n[已达工具调用轮次上限，任务可能未完全完成]");
            }
        }
    }

    if !all_sources.is_empty() {
        emit.emit(AgentEventKind::Sources {
            sources: dedupe_sources(all_sources.clone()),
        });
    }

    // ---- 落盘 ----
    let meta = MessageMeta {
        tool_calls: all_tool_records.clone(),
        sources: dedupe_sources(all_sources.clone()),
        attachments: all_attachments.clone(),
        tokens: Some(usage.0 + usage.1),
        ..Default::default()
    };
    let assistant_msg = rt
        .db
        .append_message(session_id, Role::Assistant, &final_text, &meta)?;

    // ---- 先通知前端回合结束 ----
    //
    // 必须在记忆沉淀**之前**发。记忆沉淀是一次额外的模型调用，可能耗时数秒；
    // 若排在它后面，这段时间里数据库已有答案、前端却仍认为在生成——
    // 一旦此时发生消息重载（用户切走再切回），同一条回复会被显示两次：
    // 一次来自落盘消息，一次来自仍在"进行中"的流。
    emit.emit(AgentEventKind::Finished {
        message_id: assistant_msg.id.clone(),
        content: final_text.clone(),
    });

    // ---- 记忆沉淀（尽力而为）----
    if cfg.memory.enabled && cfg.memory.auto_learn && !cancel.is_cancelled() && !final_text.trim().is_empty() {
        match learn_from_turn(rt, &profile, session_id, user_input, &final_text, &cfg).await {
            Ok(Some((added, merged, evicted))) => {
                let usage_tokens = rt.db.memory_token_usage().unwrap_or(0);
                emit.emit(AgentEventKind::MemoryUpdated {
                    added,
                    merged,
                    evicted,
                    usage_tokens,
                });
            }
            Ok(None) => {}
            Err(e) => log::warn!("记忆沉淀失败（不影响主结果）: {e}"),
        }
    }

    Ok(TurnResult {
        assistant_message_id: assistant_msg.id,
        content: final_text,
    })
}

// ==========================================================================
// 工具执行
// ==========================================================================

/// 执行一次工具调用，返回 (记录, 可选的结果详情)。
async fn execute_tool_call(
    rt: &AgentRuntime,
    env: &ToolEnv,
    call: &ToolCall,
    emit: &Emitter<'_>,
    cancel: &CancelToken,
) -> (ToolCallRecord, Option<ToolOutcome>) {
    let started = std::time::Instant::now();

    let mut record = ToolCallRecord {
        id: call.id.clone(),
        name: call.function.name.clone(),
        arguments: call.function.arguments.clone(),
        result: None,
        status: ToolCallStatus::Running,
        duration_ms: None,
    };

    let args: serde_json::Value = serde_json::from_str(&call.function.arguments)
        .unwrap_or_else(|_| serde_json::json!({}));

    // ---- 权限门控 ----
    if tools::needs_approval(env, &call.function.name) {
        record.status = ToolCallStatus::AwaitingApproval;

        let (tx, rx) = oneshot::channel();
        {
            let mut pending = rt.approvals.lock().await;
            pending.insert(call.id.clone(), tx);
        }

        emit.emit(AgentEventKind::ToolApprovalRequired {
            call_id: call.id.clone(),
            name: call.function.name.clone(),
            arguments: call.function.arguments.clone(),
            preview: describe_call(&call.function.name, &args),
        });

        let decision = tokio::select! {
            r = rx => r.unwrap_or(ApprovalDecision::Deny),
            _ = async {
                // 轮询取消信号，避免用户点了停止但审批框还挂着
                while !cancel.is_cancelled() {
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                }
            } => ApprovalDecision::Deny,
        };

        match decision {
            ApprovalDecision::Allow | ApprovalDecision::AllowAlways => {}
            ApprovalDecision::Deny => {
                record.status = ToolCallStatus::Rejected;
                record.result = Some(
                    "用户拒绝了这个操作。请不要原样重试，改为说明情况或提出替代方案。".into(),
                );
                record.duration_ms = Some(started.elapsed().as_millis() as u64);
                emit.emit(AgentEventKind::ToolFinished {
                    call_id: call.id.clone(),
                    name: call.function.name.clone(),
                    status: ToolCallStatus::Rejected,
                    display: "已被用户拒绝".into(),
                    duration_ms: record.duration_ms.unwrap_or(0),
                });
                return (record, None);
            }
        }
    }

    emit.emit(AgentEventKind::ToolStarted {
        call_id: call.id.clone(),
        name: call.function.name.clone(),
        arguments: call.function.arguments.clone(),
    });

    let outcome = tools::dispatch(env, &call.function.name, &args).await;

    let duration_ms = started.elapsed().as_millis() as u64;
    record.duration_ms = Some(duration_ms);

    match outcome {
        Ok(out) => {
            record.status = ToolCallStatus::Success;
            record.result = Some(out.content.clone());
            emit.emit(AgentEventKind::ToolFinished {
                call_id: call.id.clone(),
                name: call.function.name.clone(),
                status: ToolCallStatus::Success,
                display: out.display.clone(),
                duration_ms,
            });

            // 待办工具改了会话状态，但工具层没有事件通道（ToolEnv 里没有
            // emitter，也不该有）。把清单带回来在这里推送——只有成功路径才发，
            // 失败时列表没有变化，推了反而会让界面闪一下。
            if let Some(todos) = &out.todos {
                emit.emit(AgentEventKind::TodoUpdated {
                    todos: todos.clone(),
                });
            }

            (record, Some(out))
        }
        Err(e) => {
            record.status = ToolCallStatus::Failed;
            // 把错误回填给模型，让它据此调整，而不是让整轮失败。
            record.result = Some(format!("工具执行失败: {e}"));
            emit.emit(AgentEventKind::ToolFinished {
                call_id: call.id.clone(),
                name: call.function.name.clone(),
                status: ToolCallStatus::Failed,
                display: e.to_string(),
                duration_ms,
            });
            (record, None)
        }
    }
}

/// 给审批弹窗用的自然语言描述。
fn describe_call(name: &str, args: &serde_json::Value) -> String {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    match name {
        "write_file" => {
            let path = s("path");
            let lines = s("content").lines().count();
            format!("写入文件 {path}（{lines} 行）")
        }
        "edit_file" => format!("修改文件 {}", s("path")),
        "delete_file" => {
            let extra = if args.get("recursive").and_then(|v| v.as_bool()).unwrap_or(false) {
                "（含子目录，不可恢复）"
            } else {
                ""
            };
            format!("删除 {}{extra}", s("path"))
        }
        "remember" => format!("写入长期记忆：{}", s("content")),
        // 审批弹窗里必须显示**完整命令全文**——用户要批准的正是这条命令，
        // 只显示"执行命令"等于让用户在盲批。
        "run_command" => {
            let cwd = s("cwd");
            if cwd.is_empty() {
                format!("执行命令 {}", s("command"))
            } else {
                format!("在 {cwd} 执行命令 {}", s("command"))
            }
        }
        // 同理：用户批准的是一个**以后会自动执行**的任务，必须让他看清
        // 排期与将被执行的指令全文，而不是只知道"要建个任务"。
        "create_task" => {
            let prompt = s("prompt");
            let brief: String = prompt.chars().take(200).collect();
            let ellipsis = if prompt.chars().count() > 200 { "…" } else { "" };
            format!(
                "创建定时任务「{}」——{}\n会执行的内容：{brief}{ellipsis}",
                s("name"),
                describe_schedule_args(args),
            )
        }
        // 当前 set_todo_list 不需要批准（见 tools::is_mutating）。
        // 这个分支是为"将来若把它纳入审批"留的：宁可现在多三行，
        // 也不要到时候弹出一个人看不出所以然的工具名。
        "set_todo_list" => {
            let n = args
                .get("todos")
                .and_then(|v| v.as_array())
                .map(|a| a.len());
            match n {
                Some(n) => format!("更新待办清单（{n} 项）"),
                None => "查看待办清单".into(),
            }
        }
        other => other.to_string(),
    }
}

/// 把 `create_task` 的参数翻译成一句排期描述，供审批弹窗使用。
///
/// 不复用 `tasks::describe_schedule`：那需要先落库成 `Task`，
/// 而这里是**批准之前**，任务还不存在。
fn describe_schedule_args(args: &serde_json::Value) -> String {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    // 间隔是数字而不是字符串，取字符串会拿到空值——弹窗里就成了"每  分钟"。
    let n = |k: &str| {
        args.get(k)
            .and_then(|v| v.as_u64())
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into())
    };

    match s("schedule") {
        "once" => format!("在 {} 执行一次", s("run_at")),
        "interval" => format!("每 {} 分钟执行一次", n("interval_minutes")),
        "cron" => format!("按 cron 表达式 {} 执行", s("cron_expr")),
        "manual" => "仅保存，等你手动触发".into(),
        other => format!("排期方式：{other}"),
    }
}

// ==========================================================================
// 上下文组装
// ==========================================================================

/// 把一条历史消息转成 API 格式。
fn append_history_message(out: &mut Vec<ChatMessage>, m: &Message, profile: &ModelProfile) {
    match m.role {
        Role::User => {
            if m.meta.attachments.is_empty() {
                out.push(ChatMessage::user(&m.content));
            } else {
                out.push(build_user_message(&m.content, &m.meta.attachments, profile));
            }
        }
        Role::Assistant => {
            // 历史里的工具调用不再回放——结果已经体现在后续的对话里，
            // 重新回放会让上下文迅速膨胀。
            if !m.content.trim().is_empty() {
                out.push(ChatMessage::assistant(&m.content));
            }
        }
        Role::System | Role::Tool => {}
    }
}

/// 构造用户消息，把图片作为视觉输入、把文档正文拼进文本。
fn build_user_message(
    text: &str,
    attachments: &[AttachmentRef],
    profile: &ModelProfile,
) -> ChatMessage {
    let mut body = text.to_string();
    let mut images: Vec<ContentPart> = Vec::new();

    for att in attachments {
        if let Some(url) = &att.data_url {
            if profile.supports_vision {
                // data_url 形如 "data:image/png;base64,XXXX"
                if let Some((meta, b64)) = url.split_once(',') {
                    let mime = meta
                        .trim_start_matches("data:")
                        .split(';')
                        .next()
                        .unwrap_or("image/png");
                    images.push(ContentPart::ImageUrl {
                        image_url: ImageUrl::from_base64(mime, b64),
                    });
                }
            } else {
                body.push_str(&format!("\n\n[用户附了一张图片：{}，但当前模型不支持图片输入]", att.name));
            }
        }

        if let Some(extracted) = &att.extracted_text {
            if !extracted.trim().is_empty() {
                let (content, truncated) =
                    tokens::truncate_to_budget(extracted, 12_000);
                body.push_str(&format!(
                    "\n\n---\n以下是附件《{}》的内容{}：\n\n{}",
                    att.name,
                    if truncated { "（已截断）" } else { "" },
                    content
                ));
            }
        } else if let Some(path) = &att.path {
            if att.data_url.is_none() {
                body.push_str(&format!(
                    "\n\n[用户附了文件：{}（路径 {}）。可用 parse_document 读取其内容]",
                    att.name, path
                ));
            }
        }
    }

    if images.is_empty() {
        return ChatMessage::user(body);
    }

    let mut parts = vec![ContentPart::Text { text: body }];
    parts.extend(images);
    ChatMessage {
        role: "user".into(),
        content: Some(MessageContent::Parts(parts)),
        tool_calls: None,
        tool_call_id: None,
        name: None,
    }
}

/// 调用模型提炼记忆并写入。
async fn learn_from_turn(
    rt: &AgentRuntime,
    profile: &ModelProfile,
    session_id: &str,
    user_input: &str,
    assistant_reply: &str,
    cfg: &AppConfig,
) -> AppResult<Option<(usize, usize, usize)>> {
    let existing: Vec<String> = rt
        .db
        .list_memories()?
        .into_iter()
        .map(|m| m.content)
        .collect();

    let transcript = format!("用户：{user_input}\n\n助手：{assistant_reply}");
    let candidates =
        memory::reflect_for_memory(&rt.http, profile, &existing, &transcript).await?;

    if candidates.is_empty() {
        return Ok(None);
    }

    let (added, merged, evicted) = rt.db.learn(
        &candidates,
        Some(session_id),
        cfg.memory.max_tokens,
    )?;

    if added == 0 && merged == 0 {
        return Ok(None);
    }
    Ok(Some((added, merged, evicted)))
}

// ==========================================================================
// 辅助
// ==========================================================================

/// 根据配置决定工具的可访问根目录。
async fn build_tool_env(
    rt: &AgentRuntime,
    cfg: &AppConfig,
    session_id: &str,
) -> AppResult<ToolEnv> {
    // 工作目录是**会话级**的：每个会话可以指向不同目录。
    // 全局配置里的 workspace 只是新建会话时的默认值。
    let session = rt.db.get_session(session_id)?;
    let (root, sandboxed) =
        decide_root(session.workspace_root.as_deref(), crate::paths::session_sandbox(session_id)?)?;

    let always_allow = cfg.permission.always_allow.iter().cloned().collect();

    Ok(ToolEnv {
        root,
        sandboxed,
        permission: cfg.permission.mode,
        always_allow,
        search: cfg.search.clone(),
        http: rt.http.clone(),
        db: rt.db.clone(),
        session_id: session_id.to_string(),
        max_result_tokens: TOOL_RESULT_TOKEN_BUDGET,
        memory_budget: cfg.memory.max_tokens,
    })
}

/// 用户主动停止时的收尾：把已产出的内容落盘，并通知前端这是被中断的。
///
/// 抽成函数是因为有三个触发点（请求前、生成中、工具执行后），
/// 各自重复一遍落盘逻辑既啰嗦又容易漏字段。
#[allow(clippy::too_many_arguments)]
fn finish_cancelled(
    rt: &AgentRuntime,
    session_id: &str,
    final_text: &str,
    records: &[ToolCallRecord],
    sources: &[SourceRef],
    attachments: &[AttachmentRef],
    emit: &Emitter<'_>,
) -> AppResult<TurnResult> {
    emit.emit(AgentEventKind::Cancelled);

    let msg = rt.db.append_message(
        session_id,
        Role::Assistant,
        final_text,
        &MessageMeta {
            tool_calls: records.to_vec(),
            sources: sources.to_vec(),
            attachments: attachments.to_vec(),
            ..Default::default()
        },
    )?;

    Ok(TurnResult {
        assistant_message_id: msg.id,
        content: final_text.to_string(),
    })
}

/// 撞上工具轮次上限后追加的最后一条用户消息。
///
/// 要点是**明确告诉模型它已经不能再调工具了**——否则模型很可能仍然尝试发起调用，
/// 而请求里已经不带 tools，它只会浪费一次往返。
const WRAP_UP_PROMPT: &str = "\
你已达到本次任务的工具调用轮次上限，**现在无法再调用任何工具**。

请基于已有的对话与工具结果直接给出总结，不要再请求调用工具：
1. **已完成**：已经做成的事，以及关键产出（文件路径、结论、命令输出要点）。
2. **未完成**：还没做完的部分，说明卡在哪里、为什么。
3. **建议的后续步骤**：用户接下来可以怎么做，尽量给出可执行的具体操作。

过程中若已查明某些事实（文件实际内容、命令的真实输出），请如实写进总结，
避免用户重复劳动。";

/// 撞限后的收尾调用：再发一次**不带工具**的模型请求，让模型把话说完整。
///
/// 相比在回复末尾贴一行方括号提示，这份总结通常能让用户直接接着往下走——
/// 跑到上限时模型其实已经掌握了足够信息，只是没机会组织。
///
/// 返回 `(文本, (prompt_tokens, completion_tokens))`。
/// **失败由调用方兜底**：收尾是尽力而为，不能让已经跑完的上百轮工作因为
/// 这一次总结失败而丢掉。这与项目里"记忆沉淀失败不影响主结果"的取舍一致。
async fn request_wrap_up(
    rt: &AgentRuntime,
    profile: &ModelProfile,
    streaming: bool,
    messages: &[ChatMessage],
    emit: &Emitter<'_>,
    cancel: &CancelToken,
) -> AppResult<(String, (usize, usize))> {
    let mut msgs = messages.to_vec();
    msgs.push(ChatMessage::user(WRAP_UP_PROMPT));

    let request = ChatRequest {
        model: profile.model.clone(),
        messages: msgs,
        stream: streaming,
        temperature: Some(profile.temperature),
        max_tokens: profile.max_tokens,
        // 关键：不给工具。既是提示，也是硬约束——模型想调也调不了。
        tools: None,
        tool_choice: None,
        stream_options: if streaming {
            Some(StreamOptions {
                include_usage: true,
            })
        } else {
            None
        },
    };

    let mut text = String::new();
    let mut usage = (0usize, 0usize);

    if streaming {
        crate::llm::stream_chat(&rt.http, profile, &request, cancel, |ev| match ev {
            ChatEvent::TextDelta(t) => {
                text.push_str(&t);
                // 推给前端，让用户看到这是在"总结"而不是卡住了。
                emit.emit(AgentEventKind::TextDelta { text: t });
            }
            ChatEvent::ReasoningDelta(t) => {
                emit.emit(AgentEventKind::ReasoningDelta { text: t });
            }
            ChatEvent::Usage {
                prompt_tokens,
                completion_tokens,
            } => {
                usage = (prompt_tokens, completion_tokens);
                emit.emit(AgentEventKind::Usage {
                    prompt_tokens,
                    completion_tokens,
                });
            }
            _ => {}
        })
        .await?;
    } else {
        let msg = crate::llm::complete(&rt.http, profile, &request).await?;
        text = msg.content.clone().unwrap_or_default();
        if !text.is_empty() {
            emit.emit(AgentEventKind::TextDelta { text: text.clone() });
        }
    }

    Ok((text, usage))
}

/// 由会话的工作目录设置决定工具的实际可访问根目录。
///
/// 返回值第二项表示是否处于沙箱模式。抽成纯函数是为了能直接测——
/// 这段逻辑决定助手"能碰哪些文件"，值得单独锁住。
fn decide_root(
    workspace_root: Option<&str>,
    sandbox: std::path::PathBuf,
) -> AppResult<(std::path::PathBuf, bool)> {
    match workspace_root {
        Some(path) if !path.trim().is_empty() => {
            let path = std::path::PathBuf::from(path);
            if !path.is_dir() {
                return Err(AppError::Config(format!(
                    "本会话的工作目录不存在或不是目录: {}（可在输入框下方重新选择）",
                    path.display()
                )));
            }
            Ok((path, false))
        }
        // 未绑定目录 → 落到该会话专属的沙箱。
        _ => Ok((sandbox, true)),
    }
}

fn dedupe_sources(sources: Vec<SourceRef>) -> Vec<SourceRef> {
    let mut seen = std::collections::HashSet::new();
    sources
        .into_iter()
        .filter(|s| seen.insert(s.url.clone()))
        .collect()
}

/// 前端"停止生成"时调用的便捷入口。
pub async fn cancel_turn(rt: &AgentRuntime, cancel: &CancelToken) {
    cancel.cancel();
    rt.cancel_pending_approvals().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::models::Role as R;

    fn profile() -> ModelProfile {
        ModelProfile {
            id: "t".into(),
            name: "t".into(),
            base_url: "http://localhost:1/v1".into(),
            api_key: String::new(),
            model: "m".into(),
            temperature: 0.7,
            max_tokens: None,
            supports_vision: true,
            supports_tools: true,
            extra_headers: Vec::new(),
        }
    }

    #[test]
    fn user_message_embeds_image_as_vision_part() {
        let att = AttachmentRef {
            name: "pic.png".into(),
            path: None,
            mime: Some("image/png".into()),
            size: None,
            extracted_text: None,
            data_url: Some("data:image/png;base64,QUJD".into()),
        };

        let msg = build_user_message("看这张图", &[att], &profile());
        match msg.content.unwrap() {
            MessageContent::Parts(parts) => {
                assert_eq!(parts.len(), 2);
                match &parts[1] {
                    ContentPart::ImageUrl { image_url } => {
                        assert!(image_url.url.starts_with("data:image/png;base64,"));
                    }
                    _ => panic!("第二个 part 应为图片"),
                }
            }
            _ => panic!("带图片时应使用 content parts"),
        }
    }

    #[test]
    fn text_only_message_stays_a_plain_string() {
        let msg = build_user_message("纯文本", &[], &profile());
        assert!(matches!(msg.content.unwrap(), MessageContent::Text(_)));
    }

    #[test]
    fn document_text_is_inlined_into_message() {
        let att = AttachmentRef {
            name: "报告.docx".into(),
            path: Some("/tmp/报告.docx".into()),
            mime: None,
            size: None,
            extracted_text: Some("这是文档正文内容".into()),
            data_url: None,
        };

        let msg = build_user_message("总结一下", &[att], &profile());
        let text = msg.plain_text();
        assert!(text.contains("报告.docx"), "应注明附件名");
        assert!(text.contains("这是文档正文内容"), "应内联文档正文");
    }

    #[test]
    fn unparsed_file_hints_at_parse_document_tool() {
        let att = AttachmentRef {
            name: "data.xlsx".into(),
            path: Some("/tmp/data.xlsx".into()),
            mime: None,
            size: None,
            extracted_text: None,
            data_url: None,
        };

        let msg = build_user_message("看看", &[att], &profile());
        let text = msg.plain_text();
        assert!(text.contains("parse_document"), "应提示模型可用的工具");
    }

    #[test]
    fn image_on_non_vision_model_degrades_to_note() {
        let mut p = profile();
        p.supports_vision = false;

        let att = AttachmentRef {
            name: "pic.png".into(),
            path: None,
            mime: None,
            size: None,
            extracted_text: None,
            data_url: Some("data:image/png;base64,QUJD".into()),
        };

        let msg = build_user_message("看图", &[att], &p);
        assert!(matches!(msg.content.as_ref().unwrap(), MessageContent::Text(_)));
        assert!(msg.plain_text().contains("不支持图片输入"));
    }

    #[test]
    fn describe_call_is_human_readable() {
        let d = describe_call("write_file", &serde_json::json!({"path": "a.txt", "content": "x\ny"}));
        assert!(d.contains("a.txt"));
        assert!(d.contains("2 行"));

        let d2 = describe_call("delete_file", &serde_json::json!({"path": "dir", "recursive": true}));
        assert!(d2.contains("不可恢复"), "递归删除应给出风险提示");

        let d3 = describe_call("delete_file", &serde_json::json!({"path": "f.txt"}));
        assert!(!d3.contains("不可恢复"));

        // 审批弹窗必须显示完整命令——用户批准的正是这条命令，
        // 只显示工具名等于让用户盲批。
        let d4 = describe_call(
            "run_command",
            &serde_json::json!({"command": "rm -rf build", "cwd": "proj"}),
        );
        assert!(d4.contains("rm -rf build"), "应显示完整命令: {d4}");
        assert!(d4.contains("proj"), "应显示工作目录: {d4}");

        // 没给 cwd 时不该出现空白的"在  执行命令"
        let d5 = describe_call("run_command", &serde_json::json!({"command": "git status"}));
        assert!(d5.contains("git status"), "{d5}");
        assert!(!d5.contains("在 "), "无 cwd 时不应有多余前缀: {d5}");
    }

    #[test]
    fn sources_are_deduped_by_url() {
        let mk = |url: &str| SourceRef {
            title: "t".into(),
            url: url.into(),
            snippet: String::new(),
        };
        let out = dedupe_sources(vec![mk("https://a"), mk("https://a"), mk("https://b")]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn history_skips_tool_and_system_roles() {
        let mut out = Vec::new();
        let mut m = Message {
            id: "1".into(),
            session_id: "s".into(),
            role: R::Tool,
            content: "工具结果".into(),
            created_at: 0,
            meta: Default::default(),
        };
        append_history_message(&mut out, &m, &profile());
        m.role = R::System;
        append_history_message(&mut out, &m, &profile());
        assert!(out.is_empty(), "工具与系统消息不应回放");

        m.role = R::Assistant;
        m.content = "回复".into();
        append_history_message(&mut out, &m, &profile());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn empty_assistant_messages_are_not_replayed() {
        let mut out = Vec::new();
        let m = Message {
            id: "1".into(),
            session_id: "s".into(),
            role: R::Assistant,
            content: "   ".into(),
            created_at: 0,
            meta: Default::default(),
        };
        append_history_message(&mut out, &m, &profile());
        assert!(out.is_empty(), "空的 assistant 消息不应占用上下文");
    }
    // ------------------------------------------------------------------
    // 会话级工作目录
    // ------------------------------------------------------------------

    fn tmp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn session_workspace_root_wins_over_sandbox() {
        let work = tmp_dir();
        let sandbox = tmp_dir();

        let (root, sandboxed) = decide_root(
            Some(&work.path().display().to_string()),
            sandbox.path().to_path_buf(),
        )
        .unwrap();

        assert_eq!(root, work.path());
        assert!(!sandboxed, "绑定了目录就不该是沙箱模式");
    }

    #[test]
    fn missing_session_root_falls_back_to_sandbox() {
        let sandbox = tmp_dir();

        // 未设置
        let (root, sandboxed) = decide_root(None, sandbox.path().to_path_buf()).unwrap();
        assert_eq!(root, sandbox.path());
        assert!(sandboxed);

        // 空串也视作未设置——历史数据里可能是空字符串
        let (root, sandboxed) =
            decide_root(Some("   "), sandbox.path().to_path_buf()).unwrap();
        assert_eq!(root, sandbox.path());
        assert!(sandboxed);
    }

    #[test]
    fn nonexistent_session_root_is_reported() {
        let sandbox = tmp_dir();
        let err = decide_root(Some("/definitely/not/here"), sandbox.path().to_path_buf())
            .unwrap_err();
        // 提示要指向可操作的地方，而不是只报路径不存在
        assert!(err.to_string().contains("输入框下方"), "实际: {err}");
    }

    #[test]
    fn two_sessions_can_use_different_directories() {
        // 这是本次修复的核心：不同会话必须能各自绑定不同目录
        let a = tmp_dir();
        let b = tmp_dir();
        let sb = tmp_dir();

        let (root_a, _) =
            decide_root(Some(&a.path().display().to_string()), sb.path().to_path_buf()).unwrap();
        let (root_b, _) =
            decide_root(Some(&b.path().display().to_string()), sb.path().to_path_buf()).unwrap();

        assert_ne!(root_a, root_b);
        assert_eq!(root_a, a.path());
        assert_eq!(root_b, b.path());
    }
    // ------------------------------------------------------------------
    // 回合内的事件顺序
    // ------------------------------------------------------------------

    /// 起一个假模型端点，按请求体的 `stream` 字段分流：
    /// 流式请求回 SSE，非流式（记忆反思）回 JSON。
    async fn mock_model_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };

                let mut buf = vec![0u8; 65536];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]).to_string();

                // 记忆反思是非流式请求，按 body 里的 "stream":false 判别
                let is_stream = req.contains("\"stream\":true");

                let body = if is_stream {
                    let frames = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"你好！\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        frames.len(),
                        frames
                    )
                } else {
                    // 记忆反思：content 是一段 JSON 数组文本。
                    // 用 serde_json 构造而不是手拼——嵌套引号的转义极易出错，
                    // 而一旦出错模型会解析失败、静默返回空候选，
                    // 测试就变成"永远通过"的空转。
                    let candidates =
                        r#"[{"content":"用户会打招呼","kind":"fact","importance":3}]"#;
                    let json = serde_json::json!({
                        "choices": [{
                            "message": { "role": "assistant", "content": candidates }
                        }]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        json.len(),
                        json
                    )
                };

                let _ = sock.write_all(body.as_bytes()).await;
                let _ = sock.flush().await;
            }
        });

        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn finished_is_emitted_before_memory_reflection() {
        let base = mock_model_server().await;
        let db = std::sync::Arc::new(crate::storage::Db::open_in_memory().unwrap());
        let session = db.create_session(None, None, None).unwrap();

        let cfg = AppConfig {
            models: vec![ModelProfile {
                id: "t".into(),
                name: "t".into(),
                base_url: base,
                api_key: String::new(),
                model: "m".into(),
                temperature: 0.0,
                max_tokens: None,
                supports_vision: false,
                supports_tools: false,
                extra_headers: Vec::new(),
            }],
            active_model: Some("t".into()),
            ..Default::default()
        };
        // 记忆沉淀必须开启，否则测不到与它的先后关系
        let mut cfg = cfg;
        cfg.memory.enabled = true;
        cfg.memory.auto_learn = true;

        let rt = AgentRuntime::new(
            db.clone(),
            reqwest::Client::new(),
            std::sync::Arc::new(RwLock::new(cfg)),
        );

        let sink = CollectingSink::default();
        let result = run_turn(
            &rt,
            &session.id,
            "你好",
            Vec::new(),
            &sink,
            CancelToken::new(),
        )
        .await
        .expect("回合应正常完成");

        let events = sink.0.lock().unwrap();

        let finished_at = events
            .iter()
            .position(|e| matches!(e.kind, AgentEventKind::Finished { .. }))
            .expect("必须发出 Finished 事件");

        let memory_at = events
            .iter()
            .position(|e| matches!(e.kind, AgentEventKind::MemoryUpdated { .. }));

        // 记忆沉淀若发生，必须排在 Finished 之后。
        // 反过来会让界面在"已落盘但仍在生成"的状态里停留数秒，
        // 期间任何消息重载都会把同一条回复显示两次。
        // 先确认记忆沉淀确实发生了，否则下面的顺序断言形同虚设
        let m = memory_at.expect("测试前提：记忆沉淀必须被触发，否则测不到顺序");
        assert!(
            finished_at < m,
            "Finished 必须早于 MemoryUpdated（finished={finished_at}, memory={m}）"
        );

        // 内容确实落盘了
        let msgs = db.list_messages(&session.id, None).unwrap();
        assert_eq!(msgs.len(), 2, "应有用户消息与助手回复");
        assert!(msgs[1].content.contains("你好！"));
        assert_eq!(result.content, msgs[1].content);

        // 所有事件都带会话标识，前端才能路由
        assert!(
            events.iter().all(|e| e.session_id == session.id),
            "每个事件都必须带上会话 id"
        );
    }
    #[test]
    fn event_field_names_match_the_frontend_types() {
        // 前端按 camelCase 读取事件字段（sessionId / callId / durationMs …）。
        // 一旦序列化回落到 snake_case，这些字段会静默变成 undefined——
        // 表现是流式文本不显示、工具卡片不更新、永久停留在"正在处理"。
        // 这类错误在编译期查不出来，只能靠断言 JSON 形状来守。

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::Started,
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"sessionId":"s1","type":"started"}"#
        );

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::TextDelta {
                text: "hi".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"sessionId":"s1","type":"text_delta","text":"hi"}"#
        );

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::ToolFinished {
                call_id: "c1".into(),
                name: "list_dir".into(),
                status: ToolCallStatus::Success,
                display: "done".into(),
                duration_ms: 5,
            },
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(v["sessionId"], "s1");
        assert_eq!(v["callId"], "c1");
        assert_eq!(v["durationMs"], 5);
        assert!(v.get("call_id").is_none(), "不应出现 snake_case 字段");

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::MemoryUpdated {
                added: 1,
                merged: 0,
                evicted: 0,
                usage_tokens: 120,
            },
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(v["usageTokens"], 120);
        assert!(v.get("usage_tokens").is_none());

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::Usage {
                prompt_tokens: 10,
                completion_tokens: 20,
            },
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(v["promptTokens"], 10);
        assert_eq!(v["completionTokens"], 20);

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::Finished {
                message_id: "m1".into(),
                content: "x".into(),
            },
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(v["messageId"], "m1");

        let ev = AgentEvent {
            session_id: "s1".into(),
            kind: AgentEventKind::TodoUpdated {
                todos: vec![Todo {
                    id: "t1".into(),
                    session_id: "s1".into(),
                    content: "改实现".into(),
                    status: crate::storage::models::TodoStatus::InProgress,
                    position: 0,
                    created_at: 1,
                    updated_at: 2,
                }],
            },
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(v["type"], "todo_updated");
        assert_eq!(v["todos"][0]["content"], "改实现");
        assert_eq!(v["todos"][0]["status"], "in_progress");
        assert_eq!(v["todos"][0]["sessionId"], "s1");
        assert!(v["todos"][0].get("session_id").is_none(), "不应出现 snake_case 字段");
    }

    #[test]
    fn describe_call_explains_scheduled_tasks() {
        // 用户批准的是一个**以后会自动执行**的任务，弹窗必须让他看清排期
        // 与将被执行的指令，否则就是在盲批。
        let d = describe_call(
            "create_task",
            &serde_json::json!({
                "name": "每日早报",
                "prompt": "搜索行业新闻并汇总成一段话",
                "schedule": "cron",
                "cron_expr": "0 9 * * *"
            }),
        );
        assert!(d.contains("每日早报"), "{d}");
        assert!(d.contains("0 9 * * *"), "应显示 cron 表达式: {d}");
        assert!(d.contains("搜索行业新闻"), "应显示将被执行的指令: {d}");

        let d = describe_call(
            "create_task",
            &serde_json::json!({
                "name": "稍后提醒",
                "prompt": "提醒我喝水",
                "schedule": "interval",
                "interval_minutes": 30
            }),
        );
        assert!(d.contains("每 30 分钟"), "{d}");
    }

    /// 待办工具改了会话状态，前端要靠这个事件实时更新进度条。
    #[tokio::test]
    async fn todo_updates_are_emitted_after_a_successful_write() {
        let (rt, env) = runtime_with_env();
        let sink = CollectingSink::default();
        let emit = Emitter {
            sink: &sink,
            session_id: &env.session_id,
        };

        let (record, outcome) = execute_tool_call(
            &rt,
            &env,
            &todo_call(serde_json::json!({
                "todos": [{ "content": "改实现", "status": "in_progress" }]
            })),
            &emit,
            &CancelToken::new(),
        )
        .await;

        assert_eq!(record.status, ToolCallStatus::Success);
        assert!(outcome.is_some());

        let events = sink.0.lock().unwrap();
        let updated = events.iter().find_map(|e| match &e.kind {
            AgentEventKind::TodoUpdated { todos } => Some(todos.clone()),
            _ => None,
        });
        let todos = updated.expect("成功写入后必须推送 TodoUpdated 事件");
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].content, "改实现");
    }

    /// 工具失败时列表没有变化，不该推送事件（否则进度条会白闪一下）。
    #[tokio::test]
    async fn no_todo_event_is_emitted_when_the_write_fails() {
        let (rt, env) = runtime_with_env();
        let sink = CollectingSink::default();
        let emit = Emitter {
            sink: &sink,
            session_id: &env.session_id,
        };

        // 两个 in_progress 会被工具拒绝。
        let (record, _) = execute_tool_call(
            &rt,
            &env,
            &todo_call(serde_json::json!({
                "todos": [
                    { "content": "一", "status": "in_progress" },
                    { "content": "二", "status": "in_progress" }
                ]
            })),
            &emit,
            &CancelToken::new(),
        )
        .await;

        assert_eq!(record.status, ToolCallStatus::Failed);
        let events = sink.0.lock().unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, AgentEventKind::TodoUpdated { .. })),
            "失败路径不应推送 TodoUpdated"
        );
    }

    /// 工具环境与运行时必须共用同一个库：待办表对 sessions 有外键约束，
    /// 两边各开一个内存库的话，写入会因为会话不存在而失败。
    ///
    /// 返回的临时目录可以随函数结束被删掉——这两条测试只走待办工具，
    /// 不碰文件系统。
    fn runtime_with_env() -> (AgentRuntime, crate::tools::ToolEnv) {
        let dir = tempfile::tempdir().unwrap();
        let env = crate::tools::test_env(dir.path());
        let rt = AgentRuntime::new(
            env.db.clone(),
            reqwest::Client::new(),
            std::sync::Arc::new(RwLock::new(AppConfig::default())),
        );
        (rt, env)
    }

    fn todo_call(args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            kind: "function".into(),
            function: crate::llm::types::FunctionCall {
                name: "set_todo_list".into(),
                arguments: args.to_string(),
            },
        }
    }
}

