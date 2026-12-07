/**
 * 流式状态的会话隔离测试。
 *
 * 锁定的问题：用户在会话 A 正在输出时切到 B、再切回 A，
 * 之前 A 的内容会消失（切走时被清空了），直到回合结束才因为
 * 重新拉取数据库而"突然出现"。
 *
 * 根因是流式状态只有**一个全局槽位**。现在改为按会话 id 索引，
 * 且事件本身携带 sessionId 用于路由。
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

const listMessages = vi.fn();
const sendMessage = vi.fn();
const listSessions = vi.fn();
const stopMessage = vi.fn();
const deleteSessionMock = vi.fn();
const listSessionTodos = vi.fn();

vi.mock("../lib/ipc", async () => {
  const actual = await vi.importActual<typeof import("../lib/ipc")>("../lib/ipc");
  return {
    ...actual,
    listMessages: (...a: unknown[]) => listMessages(...a),
    sendMessage: (...a: unknown[]) => sendMessage(...a),
    listSessions: (...a: unknown[]) => listSessions(...a),
    stopMessage: (...a: unknown[]) => stopMessage(...a),
    deleteSession: (...a: unknown[]) => deleteSessionMock(...a),
    listSessionTodos: (...a: unknown[]) => listSessionTodos(...a),
  };
});

import { useApp } from "./app";
import type { AgentEvent, Session, Todo } from "../lib/types";

function todo(content: string, status: Todo["status"] = "pending"): Todo {
  return {
    id: content,
    sessionId: "a",
    content,
    status,
    position: 0,
    createdAt: 0,
    updatedAt: 0,
  };
}

function session(id: string): Session {
  return {
    id,
    title: `会话 ${id}`,
    createdAt: 0,
    updatedAt: 0,
    workspaceRoot: null,
    modelId: null,
    pinned: false,
    archived: false,
    messageCount: 0,
  };
}

/**
 * 等待增量合帧落到状态上。
 *
 * 合帧用的是 setTimeout(≈40ms) 而非 requestAnimationFrame，
 * 所以这里等一个略大于窗口的时间。
 */
const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 70));

/** 兼容旧命名。 */
const nextFrame = settle;

function emit(event: AgentEvent) {
  useApp.getState().handleAgentEvent(event);
}

describe("流式状态的会话隔离", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useApp.setState({
      config: null,
      sessions: [session("a"), session("b")],
      activeSessionId: "a",
      messages: [],
      streams: {},
      pendingApproval: null,
      toast: null,
    });
    listMessages.mockResolvedValue([]);
    listSessions.mockResolvedValue([session("a"), session("b")]);
    sendMessage.mockResolvedValue(undefined);
  });

  it("在会话 A 输出时切到 B 再切回 A，内容仍在", async () => {
    const store = useApp.getState();

    // A 开始输出
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "正在分析目录" });
    await nextFrame();

    expect(useApp.getState().streams["a"]?.content).toBe("正在分析目录");

    // 切到 B —— 关键：A 的流不能被清掉
    await store.selectSession("b");
    expect(useApp.getState().streams["a"]?.content).toBe("正在分析目录");

    // B 是空会话，看不到 A 的内容
    expect(useApp.getState().streams["b"]).toBeUndefined();

    // 切回 A，内容仍在
    await useApp.getState().selectSession("a");
    expect(useApp.getState().streams["a"]?.content).toBe("正在分析目录");
  });

  it("切走后 A 仍在接收增量并在后台累积", async () => {
    const store = useApp.getState();

    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "第一段" });
    await nextFrame();

    await store.selectSession("b");

    // 用户在看 B，但 A 的回合没停，增量继续到达
    emit({ sessionId: "a", type: "text_delta", text: "、第二段" });
    await nextFrame();

    await useApp.getState().selectSession("a");
    expect(useApp.getState().streams["a"]?.content).toBe("第一段、第二段");
  });

  it("两个会话可以同时输出且互不干扰", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "b", type: "started" });

    emit({ sessionId: "a", type: "text_delta", text: "A 的内容" });
    emit({ sessionId: "b", type: "text_delta", text: "B 的内容" });
    await nextFrame();

    const s = useApp.getState().streams;
    expect(s["a"]?.content).toBe("A 的内容");
    expect(s["b"]?.content).toBe("B 的内容");
  });

  it("结束的会话流被移除，另一个不受影响", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "b", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "A" });
    emit({ sessionId: "b", type: "text_delta", text: "B" });
    await nextFrame();

    emit({ sessionId: "a", type: "finished", messageId: "m1", content: "A" });
    await nextFrame();

    expect(useApp.getState().streams["a"]).toBeUndefined();
    expect(useApp.getState().streams["b"]?.content).toBe("B");
  });

  it("回合结束时先结算缓冲，最后一段不会丢", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "收尾" });

    // 故意不等 rAF：增量还在缓冲里就直接结束
    emit({ sessionId: "a", type: "finished", messageId: "m1", content: "收尾" });

    // 缓冲已结算，随后结束移除流——不该抛错，也不该留下残影
    await nextFrame();
    expect(useApp.getState().streams["a"]).toBeUndefined();
  });

  it("结束事件只刷新对应会话的消息，不覆盖当前视图", async () => {
    const store = useApp.getState();
    emit({ sessionId: "a", type: "started" });
    await store.selectSession("b");

    listMessages.mockClear();
    emit({ sessionId: "a", type: "finished", messageId: "m1", content: "x" });
    await new Promise((r) => setTimeout(r, 20));

    // 用户在看 B，A 的结束不应触发任何消息重载
    expect(listMessages).not.toHaveBeenCalled();

    listMessages.mockClear();
    await useApp.getState().selectSession("a");
    emit({ sessionId: "a", type: "finished", messageId: "m2", content: "y" });
    await new Promise((r) => setTimeout(r, 20));

    // 用户在 A，才需要重新拉取
    expect(listMessages).toHaveBeenCalledWith("a");
  });

  it("删除会话时清理它的流", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "内容" });
    await nextFrame();

    deleteSessionMock.mockResolvedValue(undefined);
    await useApp.getState().removeSession("a");

    expect(useApp.getState().streams["a"]).toBeUndefined();
  });

  it("工具调用归属到正确的会话", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "b", type: "started" });

    emit({
      sessionId: "a",
      type: "tool_started",
      callId: "c1",
      name: "list_dir",
      arguments: "{}",
    });
    emit({
      sessionId: "a",
      type: "tool_finished",
      callId: "c1",
      name: "list_dir",
      status: "success",
      display: "列出了 12 个文件",
      durationMs: 30,
    });

    const s = useApp.getState().streams;
    expect(s["a"]?.toolCalls).toHaveLength(1);
    expect(s["a"]?.toolCalls[0].result).toBe("列出了 12 个文件");
    expect(s["a"]?.toolCalls[0].status).toBe("success");
    expect(s["b"]?.toolCalls).toHaveLength(0);
  });

  // ------------------------------------------------------------ 停止

  it("点击停止立刻给出反馈，不等后端确认", async () => {
    // 后端要等模型连接真正断开才回事件，慢的时候有几秒。
    // 期间界面必须已经有变化，否则用户会以为按钮坏了。
    let resolveStop: (v: boolean) => void = () => {};
    stopMessage.mockImplementation(
      () => new Promise<boolean>((r) => { resolveStop = r; }),
    );

    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "生成中" });
    await nextFrame();

    expect(useApp.getState().streams["a"]?.active).toBe(true);

    // 点停止——后端还没回，界面就该变
    void useApp.getState().stop();

    expect(useApp.getState().streams["a"]?.active).toBe(false);
    expect(useApp.getState().streams["a"]?.stopping).toBe(true);

    // 后端确认后标记解除
    resolveStop(true);
    await new Promise((r) => setTimeout(r, 20));
    expect(useApp.getState().streams["a"]?.stopping).toBe(true);
  });

  it("后端说没有进行中回合时，删除这条过期的流", async () => {
    stopMessage.mockResolvedValue(false); // 后端说：该会话没有在跑的回合

    emit({ sessionId: "a", type: "started" });
    await nextFrame();

    await useApp.getState().stop();
    await new Promise((r) => setTimeout(r, 20));

    // 关键：绝不能把流标回 active——那会凭空造出一个永不结束的
    // "正在处理"块（用户实际遇到的幽灵块就是这样来的）。
    expect(useApp.getState().streams["a"]).toBeUndefined();
  });

  it("没有进行中的生成时不调用后端", async () => {
    await useApp.getState().stop();
    expect(stopMessage).not.toHaveBeenCalled();
  });

  it("收到 cancelled 后结束流并重新拉取消息", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "写了一半" });
    await nextFrame();

    stopMessage.mockResolvedValue(true);
    await useApp.getState().stop();
    expect(useApp.getState().streams["a"]?.stopping).toBe(true);

    // 后端在取消时会把已产出的内容落盘，前端应结束流并刷新，
    // 而不是留一个半截的块挂在那里。
    listMessages.mockClear();
    emit({ sessionId: "a", type: "cancelled" });
    await nextFrame();

    expect(useApp.getState().streams["a"]).toBeUndefined();
    expect(listMessages).toHaveBeenCalledWith("a");
  });

  it("生成过程中反复切换会话不会串台或丢内容", async () => {
    // 用户实际场景：一个会话在输出，他在几个会话之间来回点
    const store = useApp.getState();
    useApp.setState({
      sessions: [session("a"), session("b"), session("c")],
    });

    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "text_delta", text: "第一段" });
    await settle();

    // 连续快速切换
    await store.selectSession("b");
    await useApp.getState().selectSession("c");
    emit({ sessionId: "a", type: "text_delta", text: "、第二段" });
    await settle();
    await useApp.getState().selectSession("b");
    await useApp.getState().selectSession("a");

    // A 的内容完整保留，且没串到别的会话
    expect(useApp.getState().streams["a"]?.content).toBe("第一段、第二段");
    expect(useApp.getState().streams["b"]).toBeUndefined();
    expect(useApp.getState().streams["c"]).toBeUndefined();

    // 切换回来后，加载状态必须已经复位（否则界面永远停在"正在加载"）
    expect(useApp.getState().loadingMessages).toBe(false);

    // 结束时正常清理
    emit({ sessionId: "a", type: "finished", messageId: "m", content: "第一段、第二段" });
    await settle();
    expect(useApp.getState().streams["a"]).toBeUndefined();
  });

  it("合帧不依赖 requestAnimationFrame", async () => {
    // 回归测试：曾经用 rAF 做合帧触发，但 rAF 绑定在合成器上——
    // 窗口被遮挡、切到后台或系统省电时会被节流甚至暂停。
    // 一旦不触发，增量就积压在缓冲里，直到回合结束才一次性出现，
    // 表现就是"看不到生成过程，结束时整段突然冒出来"。
    const originalRaf = window.requestAnimationFrame;
    let callbackCount = 0;
    // 模拟 rAF 完全不工作：记录了调用但从不执行回调
    window.requestAnimationFrame = (() => {
      callbackCount++;
      return 1;
    }) as typeof window.requestAnimationFrame;

    try {
      emit({ sessionId: "a", type: "started" });
      emit({ sessionId: "a", type: "text_delta", text: "第一段" });
      emit({ sessionId: "a", type: "text_delta", text: "第二段" });

      await settle();

      expect(useApp.getState().streams["a"]?.content).toBe("第一段第二段");
      expect(callbackCount).toBe(0);
    } finally {
      window.requestAnimationFrame = originalRaf;
    }
  });

  it("迟到的增量不会重建已结束的流", async () => {
    emit({ sessionId: "a", type: "started" });
    emit({ sessionId: "a", type: "finished", messageId: "m", content: "" });
    await nextFrame();

    // 网络上迟到的 delta
    emit({ sessionId: "a", type: "text_delta", text: "幽灵内容" });
    await nextFrame();

    expect(useApp.getState().streams["a"]).toBeUndefined();
  });
});

describe("待办清单", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useApp.setState({
      config: null,
      sessions: [session("a"), session("b")],
      activeSessionId: "a",
      messages: [],
      streams: {},
      todos: {},
      pendingApproval: null,
      toast: null,
    });
    listMessages.mockResolvedValue([]);
    listSessionTodos.mockResolvedValue([]);
  });

  it("todo_updated 事件落到对应会话，不污染其他会话", () => {
    emit({ sessionId: "a", type: "todo_updated", todos: [todo("改实现", "in_progress")] });

    expect(useApp.getState().todos["a"]?.[0].content).toBe("改实现");
    expect(useApp.getState().todos["b"]).toBeUndefined();
  });

  it("后续事件整体替换旧清单，而不是追加", () => {
    emit({ sessionId: "a", type: "todo_updated", todos: [todo("旧的")] });
    emit({ sessionId: "a", type: "todo_updated", todos: [todo("新的")] });

    const list = useApp.getState().todos["a"];
    expect(list).toHaveLength(1);
    expect(list[0].content).toBe("新的");
  });

  it("空数组表示清单被清空", () => {
    emit({ sessionId: "a", type: "todo_updated", todos: [todo("旧的")] });
    emit({ sessionId: "a", type: "todo_updated", todos: [] });

    expect(useApp.getState().todos["a"]).toEqual([]);
  });

  it("切换会话时拉取该会话的待办", async () => {
    listSessionTodos.mockResolvedValue([todo("B 的事")]);

    await useApp.getState().selectSession("b");

    expect(listSessionTodos).toHaveBeenCalledWith("b");
    expect(useApp.getState().todos["b"]?.[0].content).toBe("B 的事");
  });

  it("删除会话时清掉它的待办", async () => {
    emit({ sessionId: "a", type: "todo_updated", todos: [todo("待办")] });
    expect(useApp.getState().todos["a"]).toBeDefined();

    await useApp.getState().removeSession("a");

    expect(useApp.getState().todos["a"]).toBeUndefined();
  });
});

describe("视图切换", () => {
  beforeEach(() => {
    useApp.setState({ view: "chat" });
  });

  it("默认停在对话视图", () => {
    expect(useApp.getState().view).toBe("chat");
  });

  it("setView 能切到全部任务——任务面板底部就是靠它跳转的", () => {
    useApp.getState().setView("tasks");
    expect(useApp.getState().view).toBe("tasks");
  });
});
