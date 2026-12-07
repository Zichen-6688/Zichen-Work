/**
 * 在系统默认应用中打开链接。
 *
 * 集中在这里而不是各处直接调 plugin-opener：好统一处理"不是合法 URL"
 * 的情况——模型生成的链接不一定规范，直接抛错会在界面上留下
 * 未捕获的 Promise 异常。
 */

import { openUrl } from "@tauri-apps/plugin-opener";

export async function openExternal(url: string): Promise<void> {
  const trimmed = url.trim();
  if (!trimmed) return;

  // 只放行 http(s)；其它协议（file:、javascript: 等）一律忽略，
  // 避免把模型输出里的任意内容交给系统处理。
  if (!/^https?:\/\//i.test(trimmed)) {
    console.warn("忽略非 http(s) 链接:", trimmed);
    return;
  }

  try {
    await openUrl(trimmed);
  } catch (e) {
    console.error("打开链接失败:", e);
  }
}
