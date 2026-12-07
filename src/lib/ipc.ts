/**
 * Tauri IPC 的类型化封装。
 *
 * 所有前端对后端的调用都必须经过这里，好处有二：
 * 1. 命令名与参数在一处集中，改后端时一眼能看出影响面。
 * 2. 统一的错误归一化——Tauri 抛出的错误形态不固定，
 *    这里保证调用方永远拿到 `AppErrorShape`。
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type {
  AgentEvent,
  AppConfig,
  AppErrorShape,
  AppInfo,
  CronPreview,
  Memory,
  MemoryUsage,
  Message,
  ModelProfile,
  NewTask,
  PermissionMode,
  RemoteModel,
  SearchConfig,
  Session,
  Task,
  TaskEvent,
  TaskRun,
  Todo,
  TodoStatus,
  Theme,
  UiConfig,
  WorkspaceMode,
} from "./types";

/**
 * 把任意抛出物归一化成 `AppErrorShape`。
 *
 * Rust 侧返回的是 `{ kind, message }`，但 IPC 层故障（如命令不存在）
 * 会抛出字符串，需要兜底。
 */
export function toAppError(e: unknown): AppErrorShape {
  if (e && typeof e === "object" && "message" in e && "kind" in e) {
    return e as AppErrorShape;
  }
  if (typeof e === "string") {
    return { kind: "other", message: e };
  }
  if (e instanceof Error) {
    return { kind: "other", message: e.message };
  }
  return { kind: "other", message: "发生未知错误" };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw toAppError(e);
  }
}

// ==========================================================================
// 配置
// ==========================================================================

export const getConfig = () => call<AppConfig>("get_config");

export const upsertModel = (input: Partial<ModelProfile> & { name: string; baseUrl: string; model: string }) =>
  call<AppConfig>("upsert_model", { input });

export const deleteModel = (id: string) => call<AppConfig>("delete_model", { id });

export const setActiveModel = (id: string) => call<AppConfig>("set_active_model", { id });

export const testModel = (baseUrl: string, apiKey: string, model: string) =>
  call<string>("test_model", { baseUrl, apiKey, model });

/** 拉取端点上可用的模型列表（GET /v1/models）。 */
export const listRemoteModels = (baseUrl: string, apiKey: string) =>
  call<RemoteModel[]>("list_remote_models", { baseUrl, apiKey });

export const setWorkspace = (mode: WorkspaceMode, root: string | null) =>
  call<AppConfig>("set_workspace", { input: { mode, root } });

export const setPermission = (mode: PermissionMode, alwaysAllow?: string[]) =>
  call<AppConfig>("set_permission", { input: { mode, alwaysAllow } });

export const setUiConfig = (ui: UiConfig) => call<AppConfig>("set_ui_config", { ui });

export const setTheme = (theme: Theme) => call<AppConfig>("set_theme", { theme });

export const setSearchConfig = (search: SearchConfig) =>
  call<AppConfig>("set_search_config", { search });

export const setMemoryConfig = (enabled: boolean, maxTokens: number, autoLearn: boolean) =>
  call<AppConfig>("set_memory_config", { enabled, maxTokens, autoLearn });

export const listToolNames = () => call<string[]>("list_tool_names");

// ==========================================================================
// 会话
// ==========================================================================

export const listSessions = (includeArchived = false) =>
  call<Session[]>("list_sessions", { includeArchived });

export const createSession = (title?: string, workspaceRoot?: string) =>
  call<Session>("create_session", { title: title ?? null, workspaceRoot: workspaceRoot ?? null });

export const renameSession = (id: string, title: string) =>
  call<void>("rename_session", { id, title });

export const setSessionFlags = (id: string, pinned?: boolean, archived?: boolean) =>
  call<void>("set_session_flags", { id, pinned: pinned ?? null, archived: archived ?? null });

export const deleteSession = (id: string) => call<void>("delete_session", { id });

export const searchSessions = (query: string, limit = 50) =>
  call<Session[]>("search_sessions", { query, limit });

export const listMessages = (sessionId: string, limit?: number) =>
  call<Message[]>("list_messages", { sessionId, limit: limit ?? null });

export const deleteMessage = (id: string) => call<void>("delete_message", { id });

export const truncateFrom = (sessionId: string, messageId: string) =>
  call<void>("truncate_from", { sessionId, messageId });

/** 设置某个会话的工作目录。`root` 为 null 表示该会话使用沙箱。 */
export const setSessionWorkspace = (sessionId: string, root: string | null) =>
  call<Session>("set_session_workspace", { sessionId, root });

// ==========================================================================
// 对话
// ==========================================================================

export interface AttachmentInput {
  name: string;
  path: string | null;
}

export const sendMessage = (
  sessionId: string,
  text: string,
  attachments: AttachmentInput[] = [],
) => call<void>("send_message", { sessionId, text, attachments });

export const stopMessage = (sessionId: string) => call<boolean>("stop_message", { sessionId });

export const resolveApproval = (callId: string, allow: boolean, always = false) =>
  call<boolean>("resolve_approval", { callId, allow, always });

export const onAgentEvent = (cb: (e: AgentEvent) => void): Promise<UnlistenFn> =>
  listen<AgentEvent>("agent://event", (ev) => cb(ev.payload));

export const onTaskEvent = (cb: (e: TaskEvent) => void): Promise<UnlistenFn> =>
  listen<TaskEvent>("task://event", (ev) => cb(ev.payload));

/**
 * 后台任务执行过程的 Agent 事件。
 *
 * 与 `agent://event` 是两个频道、同一个载荷形状：任务是独立于用户回合启动的，
 * 走自己的通道。绑定会话的任务会把过程与结果写进那个对话，因此前端必须
 * 一并接上——否则用户在对话里既看不到任务在跑，也等不到结果刷新。
 */
export const onTaskAgentEvent = (cb: (e: AgentEvent) => void): Promise<UnlistenFn> =>
  listen<AgentEvent>("task://agent", (ev) => cb(ev.payload));

// ==========================================================================
// 记忆
// ==========================================================================

export const listMemories = () => call<Memory[]>("list_memories");

export const memoryUsage = () => call<MemoryUsage>("memory_usage");

export const addMemory = (content: string, kind: string, importance: number) =>
  call<Memory>("add_memory", { content, kind, importance });

export const updateMemory = (id: string, content: string, importance: number) =>
  call<void>("update_memory", { id, content, importance });

export const deleteMemory = (id: string) => call<void>("delete_memory", { id });

export const previewMemoryPrompt = () => call<string>("preview_memory_prompt");

// ==========================================================================
// 任务
// ==========================================================================

export const listTasks = () => call<Task[]>("list_tasks");

/** 只取归属于某个会话的任务，供对话内的任务面板使用。 */
export const listSessionTasks = (sessionId: string) =>
  call<Task[]>("list_session_tasks", { sessionId });

export const createTask = (task: NewTask) => call<Task>("create_task", { task });

export const setTaskEnabled = (id: string, enabled: boolean) =>
  call<void>("set_task_enabled", { id, enabled });

export const deleteTask = (id: string) => call<void>("delete_task", { id });

export const listTaskRuns = (taskId: string, limit = 20) =>
  call<TaskRun[]>("list_task_runs", { taskId, limit });

export const runTaskNow = (id: string) => call<void>("run_task_now", { id });

export const validateCron = (expr: string) => call<CronPreview>("validate_cron", { expr });

// ==========================================================================
// 待办
// ==========================================================================

export const listSessionTodos = (sessionId: string) =>
  call<Todo[]>("list_session_todos", { sessionId });

export const setTodoStatus = (id: string, status: TodoStatus) =>
  call<void>("set_todo_status", { id, status });

export const deleteTodo = (id: string) => call<void>("delete_todo", { id });

export const clearSessionTodos = (sessionId: string) =>
  call<void>("clear_session_todos", { sessionId });

// ==========================================================================
// 文件与目录
// ==========================================================================

export const pickDirectory = () => call<string | null>("pick_directory");

export const pickFiles = () => call<string[]>("pick_files");

export const revealPath = (path: string) => call<void>("reveal_path", { path });

export const sessionSandboxPath = (sessionId: string) =>
  call<string>("session_sandbox_path", { sessionId });

export const appDataDir = () => call<string>("app_data_dir");

export const importFile = (sessionId: string, sourcePath: string) =>
  call<string>("import_file", { sessionId, sourcePath });

export const appInfo = () => call<AppInfo>("app_info");

export const ping = () => call<string>("ping");
