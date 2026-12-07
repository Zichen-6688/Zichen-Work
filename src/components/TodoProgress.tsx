import { CheckCircle2, Loader2 } from "lucide-react";

import { useActiveTodos } from "../store/app";

/**
 * 输入框上方的待办进度条。
 *
 * 贴着输入框而不是放在聊天区顶部：这是"现在做到哪了"的答案，
 * 而输入框是用户视线停留的固定锚点。没有待办时整条不渲染，
 * 不占任何空间。
 */
export function TodoProgress({ onClick }: { onClick: () => void }) {
  const todos = useActiveTodos();
  if (todos.length === 0) return null;

  const done = todos.filter((t) => t.status === "done").length;
  const current = todos.find((t) => t.status === "in_progress");
  const allDone = done === todos.length;

  return (
    <button className="todo-progress" onClick={onClick} title="查看本对话的待办与任务">
      <span className="todo-progress-head">
        {allDone ? (
          <CheckCircle2 size={13} color="var(--success)" />
        ) : (
          <Loader2 size={13} className="spin" color="var(--accent)" />
        )}
        <span className="todo-progress-label">
          待办 {done}/{todos.length}
          {allDone ? " 已完成" : current ? ` · 正在做：${current.content}` : ""}
        </span>
      </span>
      <span className="todo-progress-track">
        <span
          className="todo-progress-fill"
          style={{ width: `${(done / todos.length) * 100}%` }}
        />
      </span>
    </button>
  );
}
