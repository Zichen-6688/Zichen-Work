/**
 * 输入框上方待办进度条的测试。
 *
 * 它要回答的是"现在做到哪了"，因此最容易出错的是**措辞**：
 * 全部完成时不该再显示"正在做"，没有进行中项时不该留下一个空的冒号。
 * 另外没有待办时整条不该出现——空白条会一直占着输入框上方的位置。
 */

import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { TodoProgress } from "./TodoProgress";
import { useApp } from "../store/app";
import type { Todo } from "../lib/types";

function todo(content: string, status: Todo["status"]): Todo {
  return {
    id: content,
    sessionId: "s1",
    content,
    status,
    position: 0,
    createdAt: 0,
    updatedAt: 0,
  };
}

beforeEach(() => {
  useApp.setState({ activeSessionId: "s1", todos: {} });
});

describe("待办进度条", () => {
  it("没有待办时不渲染", () => {
    const { container } = render(<TodoProgress onClick={() => {}} />);
    expect(container.firstChild).toBeNull();
  });

  it("显示完成数与正在做的那一项", () => {
    useApp.setState({
      todos: {
        s1: [todo("读代码", "done"), todo("改实现", "in_progress"), todo("跑测试", "pending")],
      },
    });
    render(<TodoProgress onClick={() => {}} />);

    expect(screen.getByText(/待办 1\/3/)).toBeDefined();
    expect(screen.getByText(/正在做：改实现/)).toBeDefined();
  });

  it("没有进行中项时不留下空的「正在做」", () => {
    useApp.setState({
      todos: { s1: [todo("读代码", "done"), todo("跑测试", "pending")] },
    });
    render(<TodoProgress onClick={() => {}} />);

    const label = screen.getByText(/待办 1\/2/).textContent ?? "";
    expect(label).not.toContain("正在做");
  });

  it("全部完成时说已完成，而不是显示正在做", () => {
    useApp.setState({ todos: { s1: [todo("读代码", "done")] } });
    render(<TodoProgress onClick={() => {}} />);

    expect(screen.getByText(/待办 1\/1 已完成/)).toBeDefined();
  });

  it("点击打开任务面板", async () => {
    const onClick = vi.fn();
    useApp.setState({ todos: { s1: [todo("读代码", "pending")] } });
    render(<TodoProgress onClick={onClick} />);

    await userEvent.click(screen.getByTitle("查看本对话的待办与任务"));
    expect(onClick).toHaveBeenCalled();
  });
});
