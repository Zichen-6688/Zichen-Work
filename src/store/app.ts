/**
 * 全局状态。
 *
 * 用 zustand 而非 Context：Agent 事件流会以极高频率更新
 * （每个 token 一次 delta），Context 会导致整棵子树重渲染。
 * zustand 的选择器订阅让高频更新只影响真正用到的组件。
 *
 * 流式生成中的助手消息**不放进 messages 数组**，而是单独存在
 * `streaming` 里——它尚未落盘、结构也不同，混在一起会让
 * 消息列表的渲染逻辑到处做分支判断。
 */

import { create } from "zustand";

import * as ipc from "../lib/ipc";
import type {
  AgentEvent,
  AppConfig,
  AppErrorShape,
  AttachmentRef,
  Message,
  Session,
  StreamingMessage,
  Todo,
  ViewKey,
} from "../lib/types";
import { toAppError } from "../lib/ipc";

/** 待用户批准的工具调用。 */
export interface PendingApproval {
  callId: string;
  name: string;
  arguments: string;
  preview: string;
  /** 发起该请求的会话，用于在弹窗里说明来源。 */
  sessionId: string;
}

interface AppState {
  // ---- 配置 ----
  config: AppConfig | null;
  configError: AppErrorShape | null;

  // ---- 会话 ----
  sessions: Session[];
  activeSessionId: string | null;
  messages: Message[];
  loadingMessages: boolean;

  // ---- 流式 ----
  /**
   * 各会话正在进行的流式输出，按会话 id 索引。
   *
   * 用 Map 而不是单个槽位：同一时刻可能有多个会话在输出
   * （手动对话、后台任务），且用户会来回切换。
   * 单槽位模型下，切走再切回就看不到进行中的内容了。
   */
  streams: Record<string, StreamingMessage>;
  pendingApproval: PendingApproval | null;

  /**
   * 各会话的待办清单，按会话 id 索引。
   *
   * 与 `streams` 同构而不是只存当前会话的：切走再切回不该丢，
   * 而且后台任务在别的会话里更新清单时也要能落进正确的位置。
   */
  todos: Record<string, Todo[]>;

  // ---- 导航 ----
  /**
   * 主区域显示哪个视图。
   *
   * 放在 store 而不是 App 的局部 state：任务面板在 Composer 深处，
   * 却要能触发「切到全部任务视图」，靠 props 透传要穿过三层组件。
   */
  view: ViewKey;

  // ---- 全局提示 ----
  toast: { kind: "info" | "error" | "success"; text: string } | null;

  // ---- 动作 ----
  bootstrap: () => Promise<void>;
  refreshConfig: () => Promise<void>;
  applyConfig: (config: AppConfig) => void;
  setView: (view: ViewKey) => void;

  refreshSessions: () => Promise<void>;
  selectSession: (id: string) => Promise<void>;
  newSession: () => Promise<void>;
  removeSession: (id: string) => Promise<void>;
  patchSession: (id: string, patch: Partial<Session>) => void;
  loadTodos: (id: string) => Promise<void>;

  send: (text: string, attachments?: ipc.AttachmentInput[]) => Promise<void>;
  stop: () => Promise<void>;
  regenerate: (messageId: string) => Promise<void>;

  handleAgentEvent: (e: AgentEvent) => void;
  approve: (allow: boolean, always?: boolean) => Promise<void>;

  showToast: (kind: "info" | "error" | "success", text: string) => void;
  clearToast: () => void;
}

const emptyStreaming = (): StreamingMessage => ({
  content: "",
  reasoning: "",
  toolCalls: [],
  sources: [],
  error: null,
  active: true,
});

// ---------------------------------------------------------------------------
// 流式增量合帧
//
// 模型每秒可能推送几十上百个 delta，每个都触发一次 setState 会让整棵
// 消息列表在同一秒内重渲染上百次——视觉上就是"抖"。这里把一帧内的所有
// 增量合并成一次状态更新，渲染次数与屏幕刷新率对齐。
//
// 缓冲按会话分开：多个会话并发输出时，增量不能混到一个队列里。
// ---------------------------------------------------------------------------

interface PendingDelta {
  text: string;
  reasoning: string;
}

const pendingBySession = new Map<string, PendingDelta>();
let flushTimer: number | null = null;

/// 增量合并的时间窗口。约 25fps——比人眼能分辨的刷新慢一点，
/// 但足以让文字看起来是连续流出的。
const STREAM_FLUSH_MS = 40;

function bufferFor(sessionId: string): PendingDelta {
  let buf = pendingBySession.get(sessionId);
  if (!buf) {
    buf = { text: "", reasoning: "" };
    pendingBySession.set(sessionId, buf);
  }
  return buf;
}

function scheduleStreamFlush() {
  if (flushTimer !== null) return;

  // 用 setTimeout 而不是 requestAnimationFrame。
  //
  // rAF 绑定在合成器上：窗口被遮挡、切到后台、系统进入省电模式时，
  // 浏览器会把回调节流甚至完全暂停。一旦不触发，增量就一直积压在
  // 缓冲里，只有回合结束才会被 flushSessionNow 一次性落下去——
  // 用户看到的就是"生成过程中没有文字，结束时整段突然出现"。
  // 定时器不受这些因素影响。
  flushTimer = window.setTimeout(() => {
    flushTimer = null;
    flushPendingDeltas();
  }, STREAM_FLUSH_MS);
}

/** 把缓冲里的增量落到各会话的流上。 */
function flushPendingDeltas() {
  if (pendingBySession.size === 0) return;

  const batch = new Map(pendingBySession);
  pendingBySession.clear();

  useApp.setState((s) => {
    let changed = false;
    const streams = { ...s.streams };

    for (const [sessionId, delta] of batch) {
      const current = streams[sessionId];
      if (!current) continue; // 该流已结束，丢弃迟到的增量
      if (!delta.text && !delta.reasoning) continue;

      streams[sessionId] = {
        ...current,
        content: current.content + delta.text,
        reasoning: current.reasoning + delta.reasoning,
      };
      changed = true;
    }

    return changed ? { streams } : {};
  });
}

/** 立刻结算某会话的缓冲（回合结束时调用，避免丢最后一段）。 */
function flushSessionNow(sessionId: string) {
  const delta = pendingBySession.get(sessionId);
  if (!delta) return;
  pendingBySession.delete(sessionId);

  useApp.setState((s) => {
    const current = s.streams[sessionId];
    if (!current) return {};
    return {
      streams: {
        ...s.streams,
        [sessionId]: {
          ...current,
          content: current.content + delta.text,
          reasoning: current.reasoning + delta.reasoning,
        },
      },
    };
  });
}

function clearBuffer(sessionId: string) {
  pendingBySession.delete(sessionId);
}


/** 就地更新某个会话的流。流不存在时（已结束）什么也不做。 */
function updateStream(
  sessionId: string,
  patch: (current: StreamingMessage) => StreamingMessage,
) {
  useApp.setState((s) => {
    const current = s.streams[sessionId];
    if (!current) return {};
    return { streams: { ...s.streams, [sessionId]: patch(current) } };
  });
}

/** 结束并移除某个会话的流。 */
function endStream(sessionId: string) {
  useApp.setState((s) => {
    if (!s.streams[sessionId]) return {};
    const streams = { ...s.streams };
    delete streams[sessionId];
    return { streams };
  });
}

export const useApp = create<AppState>((set, get) => ({
  config: null,
  configError: null,
  sessions: [],
  activeSessionId: null,
  messages: [],
  loadingMessages: false,
  streams: {},
  pendingApproval: null,
  todos: {},
  view: "chat",
  toast: null,

  setView: (view) => set({ view }),

  // ---------------------------------------------------------------- 启动

  bootstrap: async () => {
    await get().refreshConfig();
    await get().refreshSessions();
  },

  refreshConfig: async () => {
    try {
      const config = await ipc.getConfig();
      set({ config, configError: null });
      applyTheme(config.ui.theme);
    } catch (e) {
      set({ configError: toAppError(e) });
    }
  },

  applyConfig: (config) => {
    set({ config });
    applyTheme(config.ui.theme);
  },

  // ---------------------------------------------------------------- 会话

  refreshSessions: async () => {
    try {
      const sessions = await ipc.listSessions(false);
      set({ sessions });

      // 首次加载自动选中最近一次会话，省去用户一次点击。
      const { activeSessionId } = get();
      if (!activeSessionId && sessions.length > 0) {
        await get().selectSession(sessions[0].id);
      }
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  selectSession: async (id) => {
    // 刻意**不**清空 streams：该会话可能仍在输出，切回来要能接着看到。
    set({ activeSessionId: id, loadingMessages: true });
    // 待办与消息并行拉取，不必互相等待。
    void get().loadTodos(id);
    try {
      const messages = await ipc.listMessages(id);
      // 用户可能在加载过程中切走了，避免把旧数据盖上去。
      if (get().activeSessionId !== id) return;
      set({ messages, loadingMessages: false });
    } catch (e) {
      set({ loadingMessages: false });
      get().showToast("error", toAppError(e).message);
    }
  },

  newSession: async () => {
    try {
      const config = get().config;
      const workspaceRoot =
        config?.workspace.mode === "workspace" ? config.workspace.root : null;
      const session = await ipc.createSession(undefined, workspaceRoot ?? undefined);
      set((s) => ({
        sessions: [session, ...s.sessions],
        activeSessionId: session.id,
        messages: [],
        // 新会话的待办一定是空的，直接置位省一次往返。
        todos: { ...s.todos, [session.id]: [] },
      }));
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  removeSession: async (id) => {
    try {
      await ipc.deleteSession(id);
      clearBuffer(id);
      set((s) => {
        const streams = { ...s.streams };
        delete streams[id];
        // 待办随会话一起消失（后端有外键级联，这里同步本地副本）。
        const todos = { ...s.todos };
        delete todos[id];
        return { streams, todos };
      });
      const remaining = get().sessions.filter((s) => s.id !== id);
      const wasActive = get().activeSessionId === id;
      set({ sessions: remaining });
      if (wasActive) {
        if (remaining.length > 0) {
          await get().selectSession(remaining[0].id);
        } else {
          set({ activeSessionId: null, messages: [] });
        }
      }
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  patchSession: (id, patch) =>
    set((s) => ({
      sessions: s.sessions.map((sess) => (sess.id === id ? { ...sess, ...patch } : sess)),
    })),

  loadTodos: async (id) => {
    try {
      const todos = await ipc.listSessionTodos(id);
      // 用户可能已经切走了，但这里仍要落进**它自己的**槽位——
      // 按会话索引就是为了让后台会话的数据也能就位。
      set((s) => ({ todos: { ...s.todos, [id]: todos } }));
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  // ---------------------------------------------------------------- 对话

  send: async (text, attachments = []) => {
    let sessionId = get().activeSessionId;
    if (!sessionId) {
      await get().newSession();
      sessionId = get().activeSessionId;
    }
    if (!sessionId) {
      get().showToast("error", "无法创建会话");
      return;
    }

    // 乐观插入用户消息：等后端落盘再刷新会让输入看起来"卡住"。
    const optimistic: Message = {
      id: `local-${Date.now()}`,
      sessionId,
      role: "user",
      content: text,
      createdAt: Date.now(),
      meta: {
        toolCalls: [],
        sources: [],
        attachments: attachments.map(
          (a): AttachmentRef => ({
            name: a.name,
            path: a.path,
            mime: null,
            size: null,
            extractedText: null,
            dataUrl: null,
          }),
        ),
        tokens: null,
        error: null,
      },
    };

    clearBuffer(sessionId);
    set((s) => ({
      messages: [...s.messages, optimistic],
      streams: { ...s.streams, [sessionId]: emptyStreaming() },
      pendingApproval: null,
    }));

    try {
      await ipc.sendMessage(sessionId, text, attachments);
    } catch (e) {
      const err = toAppError(e);
      set((s) => {
        const streams = { ...s.streams };
        delete streams[sessionId];
        return { streams };
      });
      get().showToast("error", err.message);
    }
  },

  stop: async () => {
    const sessionId = get().activeSessionId;
    if (!sessionId) return;

    const current = get().streams[sessionId];
    if (!current?.active) {
      get().showToast("info", "当前没有正在进行的生成");
      return;
    }

    // 立刻给出反馈，不等后端确认。
    // 后端要等模型连接真正断开才回事件，慢的时候有几秒；
    // 期间界面毫无变化，用户会以为按钮坏了并反复点击。
    set((s) => ({
      streams: {
        ...s.streams,
        [sessionId]: { ...s.streams[sessionId], active: false, stopping: true },
      },
    }));

    try {
      const accepted = await ipc.stopMessage(sessionId);
      if (!accepted) {
        // 后端说这个会话没有进行中的回合——那这条流就是**过期的**。
        //
        // 直接删掉它，绝不能把它标回 active：
        // 那会凭空造出一个永远不会结束的"正在处理"块，
        // 而且此后每次点停止都会重复这一轮。
        clearBuffer(sessionId);
        endStream(sessionId);
        get().showToast("info", "该会话当前没有正在进行的生成");
      }
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  regenerate: async (messageId) => {
    const sessionId = get().activeSessionId;
    if (!sessionId) return;

    try {
      // 删掉这条及其之后的内容，然后重发最后一条用户消息。
      const idx = get().messages.findIndex((m) => m.id === messageId);
      if (idx < 0) return;

      const lastUser = [...get().messages.slice(0, idx)]
        .reverse()
        .find((m) => m.role === "user");
      if (!lastUser) {
        get().showToast("info", "找不到可重发的用户消息");
        return;
      }

      await ipc.truncateFrom(sessionId, lastUser.id);
      const messages = await ipc.listMessages(sessionId);
      clearBuffer(sessionId);
      set((s) => ({
        messages,
        streams: { ...s.streams, [sessionId]: emptyStreaming() },
        pendingApproval: null,
      }));

      await ipc.sendMessage(sessionId, lastUser.content, []);
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  // ---------------------------------------------------------------- 事件

  handleAgentEvent: (e) => {
    // 每个事件都带 sessionId，据此路由到对应会话的流。
    // 这样即便用户切走，该会话的输出仍在后台累积，切回来就是完整的。
    const sid = e.sessionId;

    switch (e.type) {
      case "started":
        clearBuffer(sid);
        set((s) => ({
          streams: { ...s.streams, [sid]: emptyStreaming() },
          pendingApproval: null,
        }));
        break;

      case "text_delta":
        bufferFor(sid).text += e.text;
        scheduleStreamFlush();
        break;

      case "reasoning_delta":
        bufferFor(sid).reasoning += e.text;
        scheduleStreamFlush();
        break;

      case "tool_approval_required":
        // 批准请求是阻塞性的，无论用户当前在看哪个会话都要弹出来，
        // 因此不做会话过滤；弹窗里会说明是哪个会话在请求。
        set({
          pendingApproval: {
            ...e,
            sessionId: sid,
          },
        });
        break;

      case "tool_started":
        updateStream(sid, (cur) => {
          const existing = cur.toolCalls.find((t) => t.id === e.callId);
          const toolCalls = existing
            ? cur.toolCalls.map((t) =>
                t.id === e.callId ? { ...t, status: "running" as const } : t,
              )
            : [
                ...cur.toolCalls,
                {
                  id: e.callId,
                  name: e.name,
                  arguments: e.arguments,
                  result: null,
                  status: "running" as const,
                  durationMs: null,
                },
              ];
          return { ...cur, toolCalls };
        });
        set({ pendingApproval: null });
        break;

      case "tool_finished":
        updateStream(sid, (cur) => ({
          ...cur,
          toolCalls: cur.toolCalls.map((t) =>
            t.id === e.callId
              ? { ...t, status: e.status, result: e.display, durationMs: e.durationMs }
              : t,
          ),
        }));
        break;

      case "sources":
        updateStream(sid, (cur) => ({ ...cur, sources: e.sources }));
        break;

      case "todo_updated":
        // 载荷就是全量列表，直接覆盖，不需要额外往返。
        // 与 streams 一样按会话索引：别的会话改了清单也不会串到当前视图上。
        set((s) => ({ todos: { ...s.todos, [sid]: e.todos } }));
        break;

      case "memory_updated":
        // 记忆层变化对用户是后台行为，只在确实写入时给一条轻提示。
        if (e.added > 0 || e.evicted > 0) {
          set({
            toast: {
              kind: "info",
              text: `记忆层已更新：新增 ${e.added} 条${
                e.evicted > 0 ? `，淘汰 ${e.evicted} 条` : ""
              }（当前 ${e.usageTokens} / 3000 token）`,
            },
          });
        }
        break;

      case "finished":
        // 先把该会话缓冲里剩余的增量落下来，再结束这条流。
        flushSessionNow(sid);
        clearBuffer(sid);
        endStream(sid);

        void (async () => {
          await get().refreshSessions();
          // 只有用户正看着这个会话时才需要重新拉取消息——
          // 否则会把别的会话的内容覆盖到当前视图上。
          if (get().activeSessionId !== sid) return;
          try {
            const messages = await ipc.listMessages(sid);
            if (get().activeSessionId === sid) set({ messages });
          } catch {
            /* 刷新失败不影响已完成的结果展示 */
          }
        })();
        break;

      case "error":
        // 出错时后端不会落盘，已生成的部分只存在于流里。
        // 保留它是为了让用户看到已经产出的内容，但必须标记为已结束，
        // 否则会一直显示"正在处理"。
        flushSessionNow(sid);
        clearBuffer(sid);
        updateStream(sid, (cur) => ({
          ...cur,
          active: false,
          stopping: false,
          error: e.message,
        }));
        set({ pendingApproval: null });
        get().showToast("error", e.message);
        break;

      case "cancelled":
        // 后端在取消时会把已产出的内容落盘，所以这里直接结束流、
        // 重新拉取消息——残留一个半截的流块会让界面看起来很混乱。
        flushSessionNow(sid);
        clearBuffer(sid);
        endStream(sid);
        set({ pendingApproval: null });
        void (async () => {
          if (get().activeSessionId !== sid) return;
          try {
            const messages = await ipc.listMessages(sid);
            if (get().activeSessionId === sid) set({ messages });
          } catch {
            /* 忽略 */
          }
        })();
        break;

      default:
        break;
    }
  },

  approve: async (allow, always = false) => {
    const pending = get().pendingApproval;
    if (!pending) return;

    set({ pendingApproval: null });
    try {
      await ipc.resolveApproval(pending.callId, allow, always);
    } catch (e) {
      get().showToast("error", toAppError(e).message);
    }
  },

  // ---------------------------------------------------------------- 提示

  showToast: (kind, text) => {
    set({ toast: { kind, text } });
    // 错误停留久一点，用户需要时间读完。
    window.setTimeout(
      () => {
        if (get().toast?.text === text) set({ toast: null });
      },
      kind === "error" ? 6000 : 3000,
    );
  },

  clearToast: () => set({ toast: null }),
}));

/** 把主题写到 `<html data-theme>`，供 CSS 令牌选择。 */
function applyTheme(theme: "dark" | "light" | "system") {
  const root = document.documentElement;
  if (theme === "system") {
    root.removeAttribute("data-theme");
  } else {
    root.setAttribute("data-theme", theme);
  }
}

/** 当前会话正在进行的流式输出（若有）。 */
export function useActiveStream(): StreamingMessage | null {
  return useApp(
    (s) => (s.activeSessionId ? s.streams[s.activeSessionId] ?? null : null),
  );
}

/** 当前会话是否正在生成。 */
export function useIsStreaming(): boolean {
  return useActiveStream()?.active === true;
}

/**
 * 当前会话的待办清单。
 *
 * 返回的数组引用只在真正变化时更新，因此可以安全地放进依赖数组。
 */
const EMPTY_TODOS: Todo[] = [];

export function useActiveTodos(): Todo[] {
  return useApp(
    (s) => (s.activeSessionId ? s.todos[s.activeSessionId] ?? EMPTY_TODOS : EMPTY_TODOS),
  );
}
export type { AppState };
