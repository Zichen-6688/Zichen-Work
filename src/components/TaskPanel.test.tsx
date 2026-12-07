/**
 * 对话内任务面板的测试。
 *
 * 这是"在对话过程中创建任务"的落点，界面上最容易出错的地方有两处：
 * 1. 面板里显示的任务必须**只属于当前会话**（调 listSessionTasks 而不是全量）
 * 2. 从面板新建的任务必须带上当前会话 id，否则它不会被归到这个对话里
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const listSessionTasks = vi.fn();
const setTaskEnabled = vi.fn();
const deleteTask = vi.fn();
const runTaskNow = vi.fn();
const listTaskRuns = vi.fn();
const setTodoStatus = vi.fn();
const deleteTodo = vi.fn();
const listSessionTodos = vi.fn();
const onTaskEvent = vi.fn();

// 每个转发都写成箭头函数体：vi.mock 会被提升到文件顶部，
// 而上面那些 const 在工厂执行时还没初始化——直接引用会踩 TDZ。
vi.mock("../lib/ipc", async () => {
  const actual = await vi.importActual<typeof import("../lib/ipc")>("../lib/ipc");
  return {
    ...actual,
    listSessionTasks: (...a: unknown[]) => listSessionTasks(...a),
    setTaskEnabled: (...a: unknown[]) => setTaskEnabled(...a),
    deleteTask: (...a: unknown[]) => deleteTask(...a),
    runTaskNow: (...a: unknown[]) => runTaskNow(...a),
    listTaskRuns: (...a: unknown[]) => listTaskRuns(...a),
    setTodoStatus: (...a: unknown[]) => setTodoStatus(...a),
    deleteTodo: (...a: unknown[]) => deleteTodo(...a),
    listSessionTodos: (...a: unknown[]) => listSessionTodos(...a),
    onTaskEvent: (...a: unknown[]) => onTaskEvent(...a),
  };
});

import { TaskPanel } from "./TaskPanel";
import { Popover } from "./Popover";
import { useApp } from "../store/app";
import type { Task, Todo } from "../lib/types";

function task(overrides: Partial<Task> = {}): Task {
  return {
    id: "t1",
    name: "每日汇总",
    prompt: "汇总行业新闻",
    scheduleKind: "interval",
    runAt: null,
    intervalSecs: 3600,
    cronExpr: null,
    sessionId: "s1",
    workspaceRoot: null,
    background: false,
    enabled: true,
    status: "idle",
    lastRunAt: null,
    nextRunAt: Date.now() + 3_600_000,
    consecutiveFailures: 0,
    runCount: 0,
    createdAt: 0,
    updatedAt: 0,
    scheduleText: "每 1 小时",
    ...overrides,
  };
}

function todo(content: string, status: Todo["status"]): Todo {
  return {
    id: `todo-${content}`,
    sessionId: "s1",
    content,
    status,
    position: 0,
    createdAt: 0,
    updatedAt: 0,
  };
}

/** 渲染一个已展开的面板。 */
function renderPanel(sessionId: string | null = "s1") {
  useApp.setState({ activeSessionId: sessionId, view: "chat" });
  return render(<TaskPanel open onOpenChange={() => {}} sessionId={sessionId} />);
}

beforeEach(() => {
  vi.clearAllMocks();
  useApp.setState({
    todos: {},
    activeSessionId: "s1",
    view: "chat",
    sessions: [],
    config: null,
  });
  listSessionTasks.mockResolvedValue([]);
  listSessionTodos.mockResolvedValue([]);
  listTaskRuns.mockResolvedValue([]);
  onTaskEvent.mockResolvedValue(() => {});
  setTodoStatus.mockResolvedValue(undefined);
  deleteTodo.mockResolvedValue(undefined);
});

describe("对话内任务面板", () => {
  it("没有待办与任务时给出引导文案", async () => {
    renderPanel();

    expect(screen.getByText(/助手处理需要多个步骤/)).toBeDefined();
    await waitFor(() => {
      expect(screen.getByText(/还没有定时任务/)).toBeDefined();
    });
  });

  it("只拉取当前会话的任务", async () => {
    renderPanel("s1");

    await waitFor(() => {
      expect(listSessionTasks).toHaveBeenCalledWith("s1");
    });
  });

  it("展示待办及其进度", async () => {
    useApp.setState({
      todos: { s1: [todo("读代码", "done"), todo("改实现", "in_progress")] },
    });
    renderPanel();

    expect(screen.getByText("读代码")).toBeDefined();
    expect(screen.getByText("改实现")).toBeDefined();
    expect(screen.getByText("1/2")).toBeDefined();
  });

  it("勾选待办会写回后端", async () => {
    useApp.setState({ todos: { s1: [todo("读代码", "pending")] } });
    renderPanel();

    await userEvent.click(screen.getByTitle("标记为完成"));

    await waitFor(() => {
      expect(setTodoStatus).toHaveBeenCalledWith("todo-读代码", "done");
    });
  });

  it("删除待办会写回后端", async () => {
    useApp.setState({ todos: { s1: [todo("读代码", "pending")] } });
    renderPanel();

    await userEvent.click(screen.getByTitle("删除"));
    await waitFor(() => {
      expect(deleteTodo).toHaveBeenCalledWith("todo-读代码");
    });
  });

  it("展示本会话的任务与排期", async () => {
    listSessionTasks.mockResolvedValue([task()]);
    renderPanel();

    await waitFor(() => {
      expect(screen.getByText("每日汇总")).toBeDefined();
    });
    expect(screen.getByText(/每 1 小时/)).toBeDefined();
  });

  it("删除任务会写回后端", async () => {
    listSessionTasks.mockResolvedValue([task()]);
    renderPanel();

    await waitFor(() => screen.getByText("每日汇总"));
    await userEvent.click(screen.getByTitle("删除"));

    await waitFor(() => {
      expect(deleteTask).toHaveBeenCalledWith("t1");
    });
  });

  it("「全部任务」切到总览视图", async () => {
    renderPanel();

    await userEvent.click(screen.getByText("全部任务"));
    expect(useApp.getState().view).toBe("tasks");
  });

  it("没有活跃会话时不能新建任务", async () => {
    renderPanel(null);

    const btn = screen.getByText("新建任务").closest("button");
    expect(btn?.disabled).toBe(true);
    expect(screen.getByText(/先发送一条消息/)).toBeDefined();
  });
});

/**
 * 面板的打开/关闭由 Popover 承载。这里单独确认一件事：
 * 关闭时面板正文不能还挂在树上——它内部订阅了任务事件，
 * 常驻订阅会让每个任务事件都触发一次无谓的查询。
 */
describe("面板的挂载时机", () => {
  it("关闭时不渲染正文", () => {
    useApp.setState({ activeSessionId: "s1" });
    render(
      <Popover open={false} onOpenChange={() => {}} trigger={<button>打开</button>}>
        <div>面板正文</div>
      </Popover>,
    );

    expect(screen.queryByText("面板正文")).toBeNull();
    expect(listSessionTasks).not.toHaveBeenCalled();
  });
});
