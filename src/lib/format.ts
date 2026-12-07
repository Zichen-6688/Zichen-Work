/**
 * 界面里共用的时间格式化。
 *
 * 抽出来是因为任务卡片（总览与对话内面板）和新建任务的对话框都要用它们。
 */

/** 简短时间，如 `9/24 09:00`。 */
export function formatTime(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 填进 `<input type="datetime-local">` 所需的本地时间字符串。 */
export function toLocalInput(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(
    d.getHours(),
  )}:${pad(d.getMinutes())}`;
}
