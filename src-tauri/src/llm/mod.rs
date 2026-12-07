//! OpenAI 兼容的 Chat Completions 客户端。
//!
//! 直接用 `reqwest` 手写而不用 `async-openai`：本项目需要对接的是
//! "任何自称兼容 OpenAI 的服务"，各家在错误格式、SSE 细节、可选字段上
//! 都有出入，手写反而更容易做容错。

pub mod types;

// 便于调用方从 `llm` 直接引入，无需深入 `llm::types`。
pub use types::ChatEvent;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

use futures_util::StreamExt;

use crate::config::ModelProfile;
use crate::error::{AppError, AppResult};
use types::*;

/// 单次请求的整体超时。流式响应下这是"首字节 + 空闲"的上限，
/// 由 `reqwest` 的 read timeout 语义决定。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub fn build_http_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("ZichenWork/", env!("CARGO_PKG_VERSION")))
        // 有些自建网关用自签证书，这里不做额外处理但保证不 panic
        .build()
        .map_err(|e| AppError::Network(format!("HTTP 客户端初始化失败: {e}")))
}

/// 可被外部打断的取消信号。
///
/// 除了一个原子标志，还带一个 [`Notify`]：只轮询标志是不够的——
/// 网络读取会阻塞在 `stream.next().await` 上，等不到下一个数据块就
/// 一直卡着（模型思考时可能几秒到几十秒没有输出）。有了通知机制，
/// 等待中的任务能被立刻唤醒。
#[derive(Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        // 用 notify_one 而非 notify_waiters：前者在没有等待者时会存下一个
        // 许可，之后才调用 cancelled() 的任务能立即返回，不会漏掉信号。
        self.notify.notify_one();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// 等待取消信号。已经取消时立即返回。
    ///
    /// 配合 `tokio::select!` 使用，让阻塞中的等待也能被取消。
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        self.notify.notified().await;
    }
}

/// 发起流式对话。每解析出一个事件就调用 `on_event`。
///
/// 返回 `Ok(())` 表示流正常结束（含被取消）。
pub async fn stream_chat<F>(
    http: &reqwest::Client,
    profile: &ModelProfile,
    request: &ChatRequest,
    cancel: &CancelToken,
    mut on_event: F,
) -> AppResult<()>
where
    F: FnMut(ChatEvent),
{
    let url = profile.completions_url();
    let mut req = http
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream");

    if !profile.api_key.trim().is_empty() {
        req = req.bearer_auth(profile.api_key.trim());
    }
    for (k, v) in &profile.extra_headers {
        req = req.header(k.as_str(), v.as_str());
    }

    let resp = req.json(request).send().await.map_err(|e| {
        if e.is_timeout() {
            AppError::Llm(format!("请求 {url} 超时，请检查网络或模型服务状态"))
        } else if e.is_connect() {
            AppError::Llm(format!("无法连接 {url}，请确认服务地址与端口"))
        } else {
            AppError::Llm(format!("请求失败: {e}"))
        }
    })?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(AppError::Llm(describe_http_error(status.as_u16(), &body)));
    }

    let mut stream = resp.bytes_stream();
    // SSE 以行为单位，但 TCP 分片不保证按行到达，需要自己缓冲。
    let mut buf = String::new();

    loop {
        // 关键：把"等下一条数据"和"取消信号"放在一起竞速。
        // 直接 `stream.next().await` 会在模型无输出时一直阻塞，
        // 用户的停止请求要等到下一块数据到达才生效——体感就是"点了没反应"。
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            c = stream.next() => c,
        };

        let Some(chunk) = chunk else {
            break;
        };

        let bytes = chunk.map_err(|e| AppError::Network(format!("流式读取中断: {e}")))?;

        // 服务端可能返回非 UTF-8；用 lossy 避免整条流因一个坏字节而失败。
        buf.push_str(&String::from_utf8_lossy(&bytes));

        // 只处理到最后一个换行，剩余部分留在缓冲里等后续字节。
        while let Some(pos) = buf.find('\n') {
            let line = buf[..pos].trim_end_matches('\r').to_string();
            buf.drain(..=pos);

            let Some(payload) = line.strip_prefix("data:") else {
                // 忽略 event: / id: / 注释行（部分服务会发 ": keep-alive"）
                continue;
            };
            let payload = payload.trim();

            if payload.is_empty() {
                continue;
            }
            if payload == "[DONE]" {
                return Ok(());
            }

            match serde_json::from_str::<StreamChunk>(payload) {
                Ok(chunk) => {
                    if let Some(usage) = chunk.usage {
                        on_event(ChatEvent::Usage {
                            prompt_tokens: usage.prompt_tokens,
                            completion_tokens: usage.completion_tokens,
                        });
                    }
                    for choice in chunk.choices {
                        if let Some(text) = choice.delta.reasoning_content {
                            if !text.is_empty() {
                                on_event(ChatEvent::ReasoningDelta(text));
                            }
                        }
                        if let Some(text) = choice.delta.content {
                            if !text.is_empty() {
                                on_event(ChatEvent::TextDelta(text));
                            }
                        }
                        if let Some(calls) = choice.delta.tool_calls {
                            for c in calls {
                                on_event(ChatEvent::ToolCallDelta {
                                    index: c.index,
                                    id: c.id,
                                    name: c.function.as_ref().and_then(|f| f.name.clone()),
                                    arguments: c
                                        .function
                                        .as_ref()
                                        .and_then(|f| f.arguments.clone())
                                        .unwrap_or_default(),
                                });
                            }
                        }
                        if let Some(reason) = choice.finish_reason {
                            on_event(ChatEvent::Done(reason));
                        }
                    }
                }
                Err(e) => {
                    // 单帧解析失败不应中断整条流——记录后继续。
                    log::debug!("跳过无法解析的 SSE 帧: {e}; payload={payload}");
                }
            }
        }
    }

    Ok(())
}

/// 非流式对话，用于内部短任务（反思、验证、标题生成）。
pub async fn complete(
    http: &reqwest::Client,
    profile: &ModelProfile,
    request: &ChatRequest,
) -> AppResult<ResponseMessage> {
    let url = profile.completions_url();
    let mut req = http
        .post(&url)
        .header("Content-Type", "application/json")
        .json(request);

    if !profile.api_key.trim().is_empty() {
        req = req.bearer_auth(profile.api_key.trim());
    }
    for (k, v) in &profile.extra_headers {
        req = req.header(k.as_str(), v.as_str());
    }

    let resp = req.send().await?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();

    if !status.is_success() {
        return Err(AppError::Llm(describe_http_error(status.as_u16(), &body)));
    }

    let parsed: ChatResponse = serde_json::from_str(&body).map_err(|e| {
        AppError::Parse(format!(
            "模型响应无法解析: {e}; 原始内容前 300 字: {}",
            body.chars().take(300).collect::<String>()
        ))
    })?;

    parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message)
        .ok_or_else(|| AppError::Llm("模型返回了空的 choices".into()))
}

/// 把 HTTP 错误翻译成用户能看懂的话。
fn describe_http_error(status: u16, body: &str) -> String {
    // 尽量从各家五花八门的错误体里挖出 message 字段。
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.pointer("/error/msg"))
                .or_else(|| v.pointer("/message"))
                .or_else(|| v.pointer("/msg"))
                .and_then(|m| m.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| body.chars().take(300).collect());

    let hint = match status {
        401 | 403 => "（API Key 无效或权限不足）",
        404 => "（接口路径不存在，请确认 Base URL 是否包含 /v1）",
        429 => "（触发限流或余额不足）",
        500..=599 => "（模型服务端错误）",
        _ => "",
    };

    format!("模型服务返回 {status}{hint}: {detail}")
}

/// 把流式收到的工具调用分片拼装成完整调用。
///
/// OpenAI 的分片协议里，同一个调用的 `id` / `name` 只在第一片出现，
/// 后续片只带 `arguments` 的增量。
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    slots: Vec<PartialToolCall>,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, index: usize, id: Option<String>, name: Option<String>, args: &str) {
        while self.slots.len() <= index {
            self.slots.push(PartialToolCall::default());
        }
        let slot = &mut self.slots[index];
        if let Some(id) = id {
            if !id.is_empty() {
                slot.id = id;
            }
        }
        if let Some(name) = name {
            if !name.is_empty() {
                slot.name = name;
            }
        }
        slot.arguments.push_str(args);
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(|s| s.name.is_empty())
    }

    /// 产出可回填给模型的完整工具调用。
    ///
    /// 缺少 id 的调用会被补齐——部分兼容实现不发 id，
    /// 而回填 tool 结果时 id 是必填的。
    pub fn finish(self) -> Vec<ToolCall> {
        self.slots
            .into_iter()
            .enumerate()
            .filter(|(_, s)| !s.name.is_empty())
            .map(|(i, s)| ToolCall {
                id: if s.id.is_empty() {
                    format!("call_{i}")
                } else {
                    s.id
                },
                kind: "function".into(),
                function: FunctionCall {
                    name: s.name,
                    // 空参数在部分服务上会被判为非法，补成空对象。
                    arguments: if s.arguments.trim().is_empty() {
                        "{}".into()
                    } else {
                        s.arguments
                    },
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_fragmented_tool_call() {
        let mut acc = ToolCallAccumulator::new();
        acc.push(0, Some("call_1".into()), Some("write_file".into()), "{\"pa");
        acc.push(0, None, None, "th\":\"a.txt\"");
        acc.push(0, None, None, ",\"content\":\"hi\"}");

        let calls = acc.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].function.name, "write_file");
        assert_eq!(
            calls[0].function.arguments,
            r#"{"path":"a.txt","content":"hi"}"#
        );
    }

    #[test]
    fn handles_parallel_tool_calls_by_index() {
        let mut acc = ToolCallAccumulator::new();
        acc.push(0, Some("a".into()), Some("read_file".into()), "{}");
        acc.push(1, Some("b".into()), Some("list_dir".into()), "{}");
        let calls = acc.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].function.name, "read_file");
        assert_eq!(calls[1].function.name, "list_dir");
    }

    #[test]
    fn synthesizes_missing_id_and_empty_args() {
        // 某些兼容实现不发 id、也不发参数
        let mut acc = ToolCallAccumulator::new();
        acc.push(0, None, Some("list_dir".into()), "");
        let calls = acc.finish();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].id.is_empty());
        assert_eq!(calls[0].function.arguments, "{}");
    }

    #[test]
    fn skips_slots_without_name() {
        let mut acc = ToolCallAccumulator::new();
        acc.push(0, Some("a".into()), None, "partial");
        assert!(acc.is_empty());
        assert!(acc.finish().is_empty());
    }

    #[test]
    fn error_message_extraction() {
        let msg = describe_http_error(401, r#"{"error":{"message":"Invalid API key"}}"#);
        assert!(msg.contains("Invalid API key"));
        assert!(msg.contains("API Key 无效"));

        let msg2 = describe_http_error(500, "plain text error");
        assert!(msg2.contains("plain text error"));
    }
    // ------------------------------------------------------------------
    // 取消信号
    // ------------------------------------------------------------------

    #[test]
    fn cancel_flag_is_shared_across_clones() {
        let a = CancelToken::new();
        let b = a.clone();
        assert!(!b.is_cancelled());
        a.cancel();
        assert!(b.is_cancelled(), "克隆体应共享同一个取消状态");
    }

    #[tokio::test]
    async fn cancelled_returns_immediately_when_already_cancelled() {
        let t = CancelToken::new();
        t.cancel();
        // 已经取消：不应挂起
        tokio::time::timeout(std::time::Duration::from_millis(50), t.cancelled())
            .await
            .expect("已取消的令牌应立刻返回");
    }

    #[tokio::test]
    async fn cancelled_wakes_up_on_signal() {
        let t = CancelToken::new();
        let t2 = t.clone();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            t2.cancel();
        });

        tokio::time::timeout(std::time::Duration::from_secs(1), t.cancelled())
            .await
            .expect("应被取消信号唤醒");
    }

    #[tokio::test]
    async fn cancel_before_waiting_is_not_lost() {
        // notify_one 会为"将来的等待者"留下许可，不能漏掉信号。
        let t = CancelToken::new();
        t.cancel();
        // 稍后才开始等待
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        tokio::time::timeout(std::time::Duration::from_millis(50), t.cancelled())
            .await
            .expect("先取消后等待也必须立刻返回");
    }

    // ------------------------------------------------------------------
    // 流式读取的取消：这是"点停止没反应"的核心
    // ------------------------------------------------------------------

    /// 起一个假 SSE 端点：发完头部与一块数据后**长期静默**，
    /// 模拟模型思考时不推送任何内容的阶段。
    async fn stalling_sse_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();

            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;

            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;

            // 推一块数据，让 stream 真正开始
            let frame = "data: {\"choices\":[{\"delta\":{\"content\":\"开头\"}}]}\n\n";
            let chunk = format!("{:X}\r\n{}\r\n", frame.len(), frame);
            let _ = sock.write_all(chunk.as_bytes()).await;
            let _ = sock.flush().await;

            // 之后长期静默——真实场景里模型"卡住"或长时间无输出
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });

        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn stream_chat_cancels_without_waiting_for_next_chunk() {
        let base = stalling_sse_server().await;
        let profile = crate::config::ModelProfile {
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
        };

        let request = ChatRequest {
            model: "m".into(),
            messages: vec![ChatMessage::user("hi")],
            stream: true,
            temperature: None,
            max_tokens: None,
            tools: None,
            tool_choice: None,
            stream_options: None,
        };

        let cancel = CancelToken::new();
        let cancel2 = cancel.clone();
        tokio::spawn(async move {
            // 等服务端静默下来之后再取消
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            cancel2.cancel();
        });

        let http = reqwest::Client::new();
        let chunks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = chunks.clone();

        // 服务端会静默 60 秒。若取消无效，这里会一直挂到超时。
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream_chat(&http, &profile, &request, &cancel, |ev| {
                if let ChatEvent::TextDelta(t) = ev {
                    sink.lock().unwrap().push(t);
                }
            }),
        )
        .await;

        let inner = result.expect("取消应立刻生效，而不是等服务端下一条数据");
        assert!(inner.is_ok());
        assert!(cancel.is_cancelled());
        assert_eq!(
            chunks.lock().unwrap().as_slice(),
            ["开头"],
            "取消前收到的内容应已交付"
        );
    }
}

