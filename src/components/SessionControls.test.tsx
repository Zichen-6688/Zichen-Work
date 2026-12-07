/**
 * 输入框下方运行环境开关的测试。
 *
 * 这两个开关直接决定助手"能碰什么文件"和"要不要先问你"，
 * 是安全相关的界面，切换必须真的写进对应的存储，且状态要如实反映。
 *
 * 注意两者的作用域不同：
 * - 工作目录是**会话级**的，每个对话各有一份
 * - 权限是全局的
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const setSessionWorkspace = vi.fn();
const setPermission = vi.fn();
const pickDirectory = vi.fn();

vi.mock("../lib/ipc", async () => {
  const actual = await vi.importActual<typeof import("../lib/ipc")>("../lib/ipc");
  return {
    ...actual,
    setSessionWorkspace: (...a: unknown[]) => setSessionWorkspace(...a),
    setPermission: (...a: unknown[]) => setPermission(...a),
    pickDirectory: () => pickDirectory(),
  };
});

import { SessionControls } from "./SessionControls";
import { useApp } from "../store/app";
import type { AppConfig, Session } from "../lib/types";

function config(overrides: Partial<AppConfig> = {}): AppConfig {
  return {
    models: [],
    activeModel: null,
    workspace: { mode: "none", root: null, maxReadBytes: 262144 },
    permission: { mode: "manual", alwaysAllow: [] },
    search: {
      maxResults: 8,
      maxPageChars: 20000,
      timeoutSecs: 20,
      htmlToMarkdown: true,
    },
    memory: { enabled: true, maxTokens: 3000, autoLearn: true },
    ui: { theme: "dark", sendOnEnter: true, streaming: true },
    ...overrides,
  };
}

function session(id: string, workspaceRoot: string | null): Session {
  return {
    id,
    title: `会话 ${id}`,
    createdAt: 0,
    updatedAt: 0,
    workspaceRoot,
    modelId: null,
    pinned: false,
    archived: false,
    messageCount: 0,
  };
}

/** 准备一个带活跃会话的 store。 */
function withSession(active: Session) {
  useApp.setState({
    config: config(),
    sessions: [active],
    activeSessionId: active.id,
  });
}

describe("运行环境开关", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // zustand 的 store 是模块级的，测试之间会互相污染（上一条 toast
    // 或上一个会话会残留），必须显式重置。
    useApp.setState({
      config: null,
      sessions: [],
      activeSessionId: null,
      toast: null,
      messages: [],
    });

    setSessionWorkspace.mockImplementation(async (id, root) =>
      session(id as string, root as string | null),
    );
    setPermission.mockImplementation(async (mode) =>
      config({ permission: { mode, alwaysAllow: [] } }),
    );
    // 默认让目录选择返回一个有效路径，未单独打桩的测试也能走到真实分支
    pickDirectory.mockResolvedValue("/Users/me/picked");
  });

  // -------------------------------------------------------------- 展示

  it("如实显示当前会话的工作目录与全局权限", () => {
    withSession(session("a", null));
    render(<SessionControls />);

    expect(screen.getByText("无工作目录")).toBeTruthy();
    expect(screen.getByText("手动批准")).toBeTruthy();
  });

  it("工作目录只显示路径尾部，避免撑爆布局", () => {
    withSession(session("a", "/Users/me/Documents/Projects/Zichen-Work"));
    render(<SessionControls />);

    expect(screen.getByText("…/Projects/Zichen-Work")).toBeTruthy();
  });

  it("切换会话后显示的是新会话自己的目录", async () => {
    const a = session("a", "/Users/me/work-a");
    const b = session("b", "/Users/me/work-b");
    useApp.setState({ config: config(), sessions: [a, b], activeSessionId: "a" });

    const { rerender } = render(<SessionControls />);
    expect(screen.getByText("…/me/work-a")).toBeTruthy();

    // 切到另一个会话，控件必须跟着变——这正是"每个对话目录不同"的体现
    useApp.setState({ activeSessionId: "b" });
    rerender(<SessionControls />);

    expect(screen.getByText("…/me/work-b")).toBeTruthy();
    expect(screen.queryByText("…/me/work-a")).toBeNull();
  });

  // -------------------------------------------------------------- 工作目录

  it("选择目录后写入的是该会话而非全局配置", async () => {
    const user = userEvent.setup();
    pickDirectory.mockResolvedValue("/Users/me/new-dir");
    withSession(session("s1", null));

    render(<SessionControls />);

    await user.click(screen.getByText("无工作目录"));
    await user.click(await screen.findByText("工作目录模式"));

    await waitFor(() =>
      expect(setSessionWorkspace).toHaveBeenCalledWith("s1", "/Users/me/new-dir"),
    );
  });

  it("用户取消目录选择时不改动配置", async () => {
    const user = userEvent.setup();
    pickDirectory.mockResolvedValue(null); // 用户点了取消
    withSession(session("s1", null));

    render(<SessionControls />);

    await user.click(screen.getByText("无工作目录"));
    await user.click(await screen.findByText("工作目录模式"));
    await new Promise((r) => setTimeout(r, 50));

    expect(setSessionWorkspace).not.toHaveBeenCalled();
  });

  it("切换回无工作目录模式", async () => {
    const user = userEvent.setup();
    withSession(session("s1", "/Users/me/work"));

    render(<SessionControls />);

    // 触发按钮此时显示的是路径，弹层里才有"无工作目录"这一项
    await user.click(screen.getByText("…/me/work"));
    await user.click(await screen.findByText("无工作目录"));

    await waitFor(() =>
      expect(setSessionWorkspace).toHaveBeenCalledWith("s1", null),
    );
  });

  it("没有活跃会话时不写入，而是提示先新建对话", async () => {
    const user = userEvent.setup();
    useApp.setState({ config: config(), sessions: [], activeSessionId: null });

    render(<SessionControls />);


    await user.click(screen.getByText("无工作目录"));
    await user.click(await screen.findByText("工作目录模式"));

    await waitFor(() =>
      expect(useApp.getState().toast?.text).toContain("新建一个对话"),
    );
    expect(setSessionWorkspace).not.toHaveBeenCalled();
  });

  // -------------------------------------------------------------- 权限

  it("切到完全自动时写入配置", async () => {
    const user = userEvent.setup();
    withSession(session("s1", null));

    render(<SessionControls />);

    await user.click(screen.getByText("手动批准"));
    await user.click(await screen.findByText("完全自动"));

    await waitFor(() => expect(setPermission).toHaveBeenCalledWith("auto", []));
  });

  it("处于完全自动时持续显示警示", () => {
    useApp.setState({
      config: config({ permission: { mode: "auto", alwaysAllow: [] } }),
      sessions: [session("s1", null)],
      activeSessionId: "s1",
    });

    const { container } = render(<SessionControls />);

    expect(screen.getByText("完全自动")).toBeTruthy();
    expect(container.querySelector('[data-warn="true"]')).toBeTruthy();
  });

  // -------------------------------------------------------------- 浮层

  it("点击浮层外部会关闭它", async () => {
    const user = userEvent.setup();
    withSession(session("s1", null));

    render(
      <div>
        <SessionControls />
        <div data-testid="outside">外部区域</div>
      </div>,
    );

    await user.click(screen.getByText("手动批准"));
    expect(await screen.findByText(/操作权限/)).toBeTruthy();

    await user.click(screen.getByTestId("outside"));
    await waitFor(() => expect(screen.queryByText(/操作权限/)).toBeNull());
  });

  it("按 Esc 关闭浮层", async () => {
    const user = userEvent.setup();
    withSession(session("s1", null));

    render(<SessionControls />);

    await user.click(screen.getByText("手动批准"));
    expect(await screen.findByText(/操作权限/)).toBeTruthy();

    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByText(/操作权限/)).toBeNull());
  });
});
