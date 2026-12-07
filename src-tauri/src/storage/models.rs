//! 持久化实体。字段全部 `camelCase` 序列化，供前端直接消费。
//!
//! 注意：这些结构体的字段变动会影响历史数据的反序列化。删除字段是安全的
//! （serde 默认忽略未知字段），但**改名字**会让老数据读不出来。

use serde::{Deserialize, Serialize};

// ==========================================================================
// 会话
// ==========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// 该会话绑定的工作目录；为空表示沙箱模式。
    pub workspace_root: Option<String>,
    /// 会话级模型覆盖。
    pub model_id: Option<String>,
    pub pinned: bool,
    pub archived: bool,
    pub message_count: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "system" => Role::System,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            _ => Role::User,
        }
    }
}

/// 消息上挂载的结构化载荷（工具调用、附件、引用来源等）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MessageMeta {
    /// 模型请求的工具调用。
    pub tool_calls: Vec<ToolCallRecord>,
    /// 本轮引用的网页来源。
    pub sources: Vec<SourceRef>,
    /// 附件（用户上传或模型生成）。
    pub attachments: Vec<AttachmentRef>,
    /// 本轮消耗的 token 估算。
    pub tokens: Option<usize>,
    /// 出错时的错误信息。
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub result: Option<String>,
    pub status: ToolCallStatus,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Pending,
    /// 等待用户批准（手动权限模式）。
    AwaitingApproval,
    Running,
    Success,
    Failed,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRef {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRef {
    pub name: String,
    /// 本地落盘路径（上传的文件会被下载到这里）。
    pub path: Option<String>,
    pub mime: Option<String>,
    pub size: Option<u64>,
    /// 已解析出的纯文本（Office / TXT）。
    pub extracted_text: Option<String>,
    /// 图片的 base64 data URL，供视觉模型使用。
    pub data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub session_id: String,
    pub role: Role,
    pub content: String,
    pub created_at: i64,
    pub meta: MessageMeta,
}

// ==========================================================================
// 记忆
// ==========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    /// 用户的稳定偏好、习惯、表达风格。
    Preference,
    /// 关于用户或其所处环境的事实。
    Fact,
    /// 可复用的做事方法 / 流程。
    Procedure,
    /// 从任务中沉淀的经验教训。
    Lesson,
}

impl MemoryKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryKind::Preference => "preference",
            MemoryKind::Fact => "fact",
            MemoryKind::Procedure => "procedure",
            MemoryKind::Lesson => "lesson",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "preference" => MemoryKind::Preference,
            "procedure" => MemoryKind::Procedure,
            "lesson" => MemoryKind::Lesson,
            _ => MemoryKind::Fact,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub id: String,
    pub kind: MemoryKind,
    /// 一句话事实，尽量紧凑——记忆层总预算只有 3K token。
    pub content: String,
    /// 1–5，由反思步骤给出，决定淘汰优先级。
    pub importance: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_used_at: i64,
    pub use_count: i64,
    /// 来源会话，便于追溯。
    pub source_session: Option<String>,
    /// 已"合并进"另一条记忆时置位，保留痕迹但不参与注入。
    pub superseded_by: Option<String>,
}

// ==========================================================================
// 任务
// ==========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskScheduleKind {
    /// 仅手动触发。
    Manual,
    /// 一次性，在 `run_at` 触发后自动停用。
    Once,
    /// 固定间隔重复（`interval_secs`）。
    Interval,
    /// cron 表达式。
    Cron,
}

impl TaskScheduleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskScheduleKind::Manual => "manual",
            TaskScheduleKind::Once => "once",
            TaskScheduleKind::Interval => "interval",
            TaskScheduleKind::Cron => "cron",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "once" => TaskScheduleKind::Once,
            "interval" => TaskScheduleKind::Interval,
            "cron" => TaskScheduleKind::Cron,
            _ => TaskScheduleKind::Manual,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 等待下次触发。
    Idle,
    /// 正在执行。
    Running,
    /// 已完成（仅 `Once`）。
    Completed,
    /// 连续失败被熔断。
    Failed,
    /// 用户停用。
    Disabled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Idle => "idle",
            TaskStatus::Running => "running",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Disabled => "disabled",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "running" => TaskStatus::Running,
            "completed" => TaskStatus::Completed,
            "failed" => TaskStatus::Failed,
            "disabled" => TaskStatus::Disabled,
            _ => TaskStatus::Idle,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub name: String,
    /// 交给 Agent 的指令。
    pub prompt: String,
    pub schedule_kind: TaskScheduleKind,
    /// `Once`：触发时间戳（毫秒）。
    pub run_at: Option<i64>,
    /// `Interval`：间隔秒数。
    pub interval_secs: Option<i64>,
    /// `Cron`：五段或六段表达式。
    pub cron_expr: Option<String>,
    /// 执行时使用的会话；为空则每次新建一个会话。
    pub session_id: Option<String>,
    /// 执行时使用的工作目录。
    ///
    /// **仅在 `session_id` 为空时生效**：绑定会话后，实际目录取自那个会话的
    /// `workspace_root`（见 `tasks::resolve_session` 与 `agent::build_tool_env`），
    /// 这里只用于卡片展示。
    pub workspace_root: Option<String>,
    /// 是否以后台方式静默执行（完成后仅记录，不弹通知）。
    pub background: bool,
    pub enabled: bool,
    pub status: TaskStatus,
    pub last_run_at: Option<i64>,
    pub next_run_at: Option<i64>,
    /// 连续失败次数，达到阈值后自动熔断。
    pub consecutive_failures: i64,
    pub run_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRun {
    pub id: String,
    pub task_id: String,
    pub session_id: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub status: String,
    /// 执行摘要。
    pub output: String,
    pub error: Option<String>,
}

// ==========================================================================
// 待办
// ==========================================================================

/// 一条待办的进度状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// 还没开始。
    Pending,
    /// 正在做。同一时刻至多一条。
    InProgress,
    /// 已完成。
    Done,
}

impl TodoStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TodoStatus::Pending => "pending",
            TodoStatus::InProgress => "in_progress",
            TodoStatus::Done => "done",
        }
    }

    /// 解析状态字符串；无法识别时返回 `None`。
    ///
    /// 与 `TaskStatus::parse` 的静默兜底不同：待办由模型写入，
    /// 把 `in_progres` 悄悄当成 `pending` 会让它以为写成功了，
    /// 这种分歧很难排查。宁可让调用方报错。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(TodoStatus::Pending),
            "in_progress" => Some(TodoStatus::InProgress),
            "done" => Some(TodoStatus::Done),
            _ => None,
        }
    }
}

/// 会话内的一条待办。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Todo {
    pub id: String,
    /// 所属会话。待办不跨会话存在。
    pub session_id: String,
    pub content: String,
    pub status: TodoStatus,
    /// 清单内的顺序，从 0 开始。
    pub position: i64,
    pub created_at: i64,
    pub updated_at: i64,
}
