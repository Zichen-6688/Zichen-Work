/**
 * 与 Rust 侧数据结构一一对应的类型定义。
 *
 * Rust 端统一用 `#[serde(rename_all = "camelCase")]`，因此这里也用 camelCase。
 * 改动 Rust 结构体时务必同步这里。
 */

// ==========================================================================
// 配置
// ==========================================================================

export type WorkspaceMode = "workspace" | "none";
export type PermissionMode = "auto" | "manual";
export type Theme = "dark" | "light" | "system";

export interface ModelProfile {
  id: string;
  name: string;
  baseUrl: string;
  apiKey: string;
  model: string;
  temperature: number;
  maxTokens: number | null;
  supportsVision: boolean;
  supportsTools: boolean;
  extraHeaders: [string, string][];
}

/** 从 /v1/models 拉取到的模型条目。 */
export interface RemoteModel {
  id: string;
  name: string;
  contextLength: number | null;
}

export interface WorkspaceConfig {
  mode: WorkspaceMode;
  root: string | null;
  maxReadBytes: number;
}

export interface PermissionConfig {
  mode: PermissionMode;
  alwaysAllow: string[];
}

export interface SearchConfig {
  maxResults: number;
  maxPageChars: number;
  timeoutSecs: number;
  htmlToMarkdown: boolean;
}

export interface MemoryConfig {
  enabled: boolean;
  maxTokens: number;
  autoLearn: boolean;
}

export interface UiConfig {
  theme: Theme;
  sendOnEnter: boolean;
  streaming: boolean;
}

export interface AppConfig {
  models: ModelProfile[];
  activeModel: string | null;
  workspace: WorkspaceConfig;
  permission: PermissionConfig;
  search: SearchConfig;
  memory: MemoryConfig;
  ui: UiConfig;
}

// ==========================================================================
// 会话与消息
// ==========================================================================

export interface Session {
  id: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  workspaceRoot: string | null;
  modelId: string | null;
  pinned: boolean;
  archived: boolean;
  messageCount: number;
}

export type Role = "system" | "user" | "assistant" | "tool";

export type ToolCallStatus =
  | "pending"
  | "awaiting_approval"
  | "running"
  | "success"
  | "failed"
  | "rejected";

export interface ToolCallRecord {
  id: string;
  name: string;
  arguments: string;
  result: string | null;
  status: ToolCallStatus;
  durationMs: number | null;
}

export interface SourceRef {
  title: string;
  url: string;
  snippet: string;
}

export interface AttachmentRef {
  name: string;
  path: string | null;
  mime: string | null;
  size: number | null;
  extractedText: string | null;
  dataUrl: string | null;
}

export interface MessageMeta {
  toolCalls: ToolCallRecord[];
  sources: SourceRef[];
  attachments: AttachmentRef[];
  tokens: number | null;
  error: string | null;
}

export interface Message {
  id: string;
  sessionId: string;
  role: Role;
  content: string;
  createdAt: number;
  meta: MessageMeta;
}

// ==========================================================================
// 记忆
// ==========================================================================

export type MemoryKind = "preference" | "fact" | "procedure" | "lesson";

export interface Memory {
  id: string;
  kind: MemoryKind;
  content: string;
  importance: number;
  createdAt: number;
  updatedAt: number;
  lastUsedAt: number;
  useCount: number;
  sourceSession: string | null;
}

export interface MemoryUsage {
  usedTokens: number;
  maxTokens: number;
}

// ==========================================================================
// 任务
// ==========================================================================

export type TaskScheduleKind = "manual" | "once" | "interval" | "cron";
export type TaskStatus = "idle" | "running" | "completed" | "failed" | "disabled";

export interface Task {
  id: string;
  name: string;
  prompt: string;
  scheduleKind: TaskScheduleKind;
  runAt: number | null;
  intervalSecs: number | null;
  cronExpr: string | null;
  sessionId: string | null;
  workspaceRoot: string | null;
  background: boolean;
  enabled: boolean;
  status: TaskStatus;
  lastRunAt: number | null;
  nextRunAt: number | null;
  consecutiveFailures: number;
  runCount: number;
  createdAt: number;
  updatedAt: number;
  /** 后端计算出的排期描述。 */
  scheduleText: string;
}

export interface TaskRun {
  id: string;
  taskId: string;
  sessionId: string | null;
  startedAt: number;
  finishedAt: number | null;
  status: string;
  output: string;
  error: string | null;
}

export interface NewTask {
  name: string;
  prompt: string;
  scheduleKind: TaskScheduleKind;
  runAt?: number | null;
  intervalSecs?: number | null;
  cronExpr?: string | null;
  sessionId?: string | null;
  workspaceRoot?: string | null;
  background?: boolean;
  enabled?: boolean;
}

export interface CronPreview {
  describe: string;
  nextRunAt: number | null;
}

// ==========================================================================
// 待办
// ==========================================================================

export type TodoStatus = "pending" | "in_progress" | "done";

/** 会话内的一条待办。助手在对话过程中自己拆解出来的步骤。 */
export interface Todo {
  id: string;
  sessionId: string;
  content: string;
  status: TodoStatus;
  position: number;
  createdAt: number;
  updatedAt: number;
}

// ==========================================================================
// 事件
// ==========================================================================

/**
 * 事件载荷。Rust 侧用 `#[serde(flatten)]` 把会话标识与事件本体压平，
 * 所以实际收到的 JSON 形如 `{ sessionId, type: "text_delta", text }`。
 */
export type AgentEventPayload =
  | { type: "started" }
  | { type: "text_delta"; text: string }
  | { type: "reasoning_delta"; text: string }
  | {
      type: "tool_approval_required";
      callId: string;
      name: string;
      arguments: string;
      preview: string;
    }
  | { type: "tool_started"; callId: string; name: string; arguments: string }
  | {
      type: "tool_finished";
      callId: string;
      name: string;
      status: ToolCallStatus;
      display: string;
      durationMs: number;
    }
  | { type: "sources"; sources: SourceRef[] }
  | { type: "usage"; promptTokens: number; completionTokens: number }
  | {
      type: "memory_updated";
      added: number;
      merged: number;
      evicted: number;
      usageTokens: number;
    }
  /** 待办清单被整体改写，载荷即改动后的全量列表。 */
  | { type: "todo_updated"; todos: Todo[] }
  | { type: "finished"; messageId: string; content: string }
  | { type: "error"; message: string }
  | { type: "cancelled" };

/**
 * 前端收到的事件 = 载荷 + 它属于哪个会话。
 *
 * 会话标识是必须的：同时可能有多个会话在流式输出（手动对话、后台任务），
 * 靠它把增量路由到各自会话的流上。
 */
export type AgentEvent = AgentEventPayload & { sessionId: string };

export type TaskEvent =
  | { type: "started"; taskId: string; name: string; runId: string }
  | { type: "finished"; taskId: string; name: string; runId: string; summary: string }
  | { type: "failed"; taskId: string; name: string; runId: string; error: string }
  | { type: "tripped"; taskId: string; name: string; failures: number };

/** 后端返回的错误结构。 */
export interface AppErrorShape {
  kind: string;
  message: string;
}

export interface AppInfo {
  version: string;
  dataDir: string;
  dbPath: string;
}

/**
 * 主区域当前显示哪个视图。
 *
 * 定义在类型层而不是 Sidebar 里：它已经进了 zustand store，
 * 而 store 不该反向依赖组件。
 */
export type ViewKey = "chat" | "tasks" | "memory" | "settings";

/** 界面里正在流式生成的一条助手消息（尚未落盘）。 */
export interface StreamingMessage {
  content: string;
  reasoning: string;
  toolCalls: ToolCallRecord[];
  sources: SourceRef[];
  error: string | null;
  active: boolean;
  /** 用户已点停止、正在等待后端确认。 */
  stopping?: boolean;
}
