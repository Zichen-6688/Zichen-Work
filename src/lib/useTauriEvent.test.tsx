/**
 * 事件订阅 hook 的回归测试。
 *
 * 锁定的是一个真实踩过的坑：`listen()` 返回 Promise，而 StrictMode 在
 * 开发模式下会 mount → unmount → mount。若清理函数只做 `unlisten?.()`，
 * 第一次 unmount 时 Promise 还没 resolve，监听器就此泄漏；第二次 mount
 * 又注册一个 —— 同一事件被处理两遍，流式输出表现为每个字重复两次。
 */

import { StrictMode, useState } from "react";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { useTauriEvent } from "./useTauriEvent";

/**
 * 一个可控的假事件源。
 *
 * 必须用**数组**而非 Set 记录监听器：泄漏场景下两次订阅注册的是同一个
 * handler 引用，Set 会自动去重，测试就永远发现不了问题。
 * 这里逐个计数，才能反映"挂了几份订阅"。
 */
function makeSource(delayMs = 0) {
  const listeners: ((e: string) => void)[] = [];

  const subscribe = (handler: (e: string) => void) =>
    new Promise<() => void>((resolve) => {
      const register = () => {
        listeners.push(handler);
        resolve(() => {
          const i = listeners.indexOf(handler);
          if (i >= 0) listeners.splice(i, 1);
        });
      };
      // delay > 0 才能复现"Promise 未 resolve 就已卸载"的竞态
      if (delayMs > 0) setTimeout(register, delayMs);
      else queueMicrotask(register);
    });

  return {
    subscribe,
    emit: (e: string) => listeners.forEach((h) => h(e)),
    get count() {
      return listeners.length;
    },
  };
}

function Harness({
  subscribe,
  onEvent,
}: {
  subscribe: (h: (e: string) => void) => Promise<() => void>;
  onEvent: (e: string) => void;
}) {
  useTauriEvent(subscribe, onEvent);
  return <div>ready</div>;
}

describe("useTauriEvent", () => {
  it("正常挂载后只有一个监听器", async () => {
    const src = makeSource();
    const onEvent = vi.fn();

    render(<Harness subscribe={src.subscribe} onEvent={onEvent} />);

    await waitFor(() => expect(src.count).toBe(1));
    await screen.findByText("ready");
  });

  it("StrictMode 重复挂载不会留下孤儿监听器", async () => {
    // 这是核心断言：delay 让订阅晚于第一次卸载完成
    const src = makeSource(20);
    const onEvent = vi.fn();

    render(
      <StrictMode>
        <Harness subscribe={src.subscribe} onEvent={onEvent} />
      </StrictMode>,
    );

    // 等待两次挂载的订阅都完成并结算
    await new Promise((r) => setTimeout(r, 120));

    expect(src.count).toBe(1);
  });

  it("每个事件只被处理一次（不重复）", async () => {
    const src = makeSource(20);
    const onEvent = vi.fn();

    render(
      <StrictMode>
        <Harness subscribe={src.subscribe} onEvent={onEvent} />
      </StrictMode>,
    );
    await new Promise((r) => setTimeout(r, 120));

    src.emit("hello");

    // 有孤儿监听器时这里会是 2
    expect(onEvent).toHaveBeenCalledTimes(1);
    expect(onEvent).toHaveBeenCalledWith("hello");
  });

  it("卸载后不再接收事件", async () => {
    const src = makeSource();
    const onEvent = vi.fn();

    const { unmount } = render(<Harness subscribe={src.subscribe} onEvent={onEvent} />);
    await waitFor(() => expect(src.count).toBe(1));

    unmount();
    await waitFor(() => expect(src.count).toBe(0));

    src.emit("late");
    expect(onEvent).not.toHaveBeenCalled();
  });

  it("处理函数变化时会重新订阅且不泄漏旧的", async () => {
    const src = makeSource();
    const calls: string[] = [];

    function Switching() {
      const [tag, setTag] = useState("a");
      useTauriEvent(
        src.subscribe,
        // 每次渲染都是新函数，模拟未 memo 的处理函数
        (e: string) => calls.push(`${tag}:${e}`),
      );
      return (
        <button onClick={() => setTag((t) => (t === "a" ? "b" : "a"))}>切换</button>
      );
    }

    const user = userEvent.setup();
    render(<Switching />);
    await waitFor(() => expect(src.count).toBe(1));

    await user.click(screen.getByText("切换"));
    await waitFor(() => expect(src.count).toBe(1));

    src.emit("x");
    // 只有最新一次订阅生效
    expect(calls.filter((c) => c.endsWith(":x"))).toHaveLength(1);
  });

  it("订阅失败不会抛出到组件外", async () => {
    const failing = () => Promise.reject(new Error("listen 失败"));
    const onEvent = vi.fn();
    const spy = vi.spyOn(console, "error").mockImplementation(() => {});

    render(<Harness subscribe={failing} onEvent={onEvent} />);
    await screen.findByText("ready");

    await waitFor(() => expect(spy).toHaveBeenCalled());
    spy.mockRestore();
  });
});
