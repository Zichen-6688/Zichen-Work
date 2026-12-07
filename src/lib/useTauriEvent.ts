import { useEffect } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";

/**
 * 订阅一个 Tauri 事件流，并正确处理异步注销。
 *
 * 为什么不能用「`useEffect` 里 `listen().then(fn => unlisten = fn)`，
 * 清理函数里 `unlisten?.()`」这个直觉写法：
 *
 * `listen()` 返回 Promise，而 React 的 StrictMode 在开发模式下会
 * mount → unmount → mount。第一次 unmount 时 Promise 往往还没 resolve，
 * `unlisten` 仍是 `undefined`，清理函数什么也没做 —— 第一个监听器就此
 * 泄漏。随后第二次 mount 又注册一个，于是**同一事件被处理两遍**。
 * 在流式输出上的表现就是每个字都重复两次。
 *
 * 正确做法是用一个 `cancelled` 标记记住"已经卸载了"，等 Promise resolve
 * 时若发现已卸载就立刻注销。
 *
 * @param subscribe 稳定的订阅函数（需用 useCallback 包住）
 * @param handler   稳定的事件处理函数（同上）
 */
export function useTauriEvent<T>(
  subscribe: (handler: (event: T) => void) => Promise<UnlistenFn>,
  handler: (event: T) => void,
): void {
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;

    void subscribe(handler)
      .then((fn) => {
        if (cancelled) {
          // 订阅完成时组件已卸载：立即注销，不留孤儿监听器。
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch((e) => {
        console.error("订阅事件失败:", e);
      });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [subscribe, handler]);
}
