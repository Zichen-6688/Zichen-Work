import { useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Loader2,
  Pause,
  Play,
  Square,
  Trash2,
  XCircle,
} from "lucide-react";

import * as ipc from "../lib/ipc";
import { formatTime } from "../lib/format";
import type { Task, TaskRun } from "../lib/types";

/**
 * 一条定时任务的卡片：状态、排期、启停与执行记录。
 *
 * 从 `TasksView` 里抽出来，因为对话内的任务面板要展示同一种东西——
 * 两处各写一份的话，状态徽章与执行记录很快会长得不一样。
 */
export function TaskCard({
  task,
  running,
  onToggle,
  onRun,
  onDelete,
}: {
  task: Task;
  running: boolean;
  onToggle: () => void;
  onRun: () => void;
  onDelete: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [runs, setRuns] = useState<TaskRun[] | null>(null);

  const loadRuns = async () => {
    try {
      setRuns(await ipc.listTaskRuns(task.id));
    } catch {
      setRuns([]);
    }
  };

  useEffect(() => {
    if (expanded && runs === null) void loadRuns();
  }, [expanded]); // eslint-disable-line react-hooks/exhaustive-deps

  const statusBadge = () => {
    if (running || task.status === "running") {
      return (
        <span className="badge badge-accent">
          <Loader2 size={10} className="spin" />
          执行中
        </span>
      );
    }
    if (task.status === "failed") {
      return (
        <span className="badge badge-danger">
          <AlertTriangle size={10} />
          已熔断
        </span>
      );
    }
    if (task.status === "completed") {
      return (
        <span className="badge badge-success">
          <CheckCircle2 size={10} />
          已完成
        </span>
      );
    }
    if (!task.enabled) return <span className="badge badge-neutral">已停用</span>;
    return <span className="badge badge-neutral">等待触发</span>;
  };

  return (
    <div className="card" style={{ padding: 0 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 10, padding: "12px 14px" }}>
        <button
          className="btn btn-icon"
          onClick={() => setExpanded((v) => !v)}
          title={expanded ? "收起" : "展开执行记录"}
        >
          {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </button>

        <div style={{ flex: 1, minWidth: 0 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <strong style={{ fontSize: 13 }}>{task.name}</strong>
            {statusBadge()}
            {task.runCount > 0 && (
              <span className="badge badge-neutral">已执行 {task.runCount} 次</span>
            )}
          </div>
          <div className="card-desc truncate" style={{ marginTop: 3 }}>
            {task.scheduleText}
            {task.nextRunAt && task.enabled && (
              <> · 下次 {formatTime(task.nextRunAt)}</>
            )}
          </div>
        </div>

        <button className="btn btn-ghost btn-sm" onClick={onRun} title="立即执行一次">
          <Play size={12} />
        </button>
        <button
          className="btn btn-ghost btn-sm"
          onClick={onToggle}
          title={task.enabled ? "停用" : "启用"}
        >
          {task.enabled ? <Pause size={12} /> : <Play size={12} />}
        </button>
        <button className="btn btn-icon" onClick={onDelete} title="删除">
          <Trash2 size={13} />
        </button>
      </div>

      {expanded && (
        <div style={{ borderTop: "1px solid var(--border-subtle)", padding: "12px 14px" }}>
          <div className="tool-section-label">任务指令</div>
          <pre className="tool-pre" style={{ marginBottom: 12 }}>
            {task.prompt}
          </pre>

          <div className="tool-section-label">最近执行</div>
          {runs === null && <div className="card-desc">加载中…</div>}
          {runs?.length === 0 && <div className="card-desc">还没有执行记录。</div>}
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {runs?.map((run) => (
              <div
                key={run.id}
                style={{
                  display: "flex",
                  gap: 8,
                  padding: "8px 10px",
                  background: "var(--bg-sunken)",
                  borderRadius: "var(--radius-sm)",
                  fontSize: 12,
                }}
              >
                <span style={{ flexShrink: 0 }}>
                  {run.status === "success" ? (
                    <CheckCircle2 size={13} color="var(--success)" />
                  ) : run.status === "running" ? (
                    <Loader2 size={13} className="spin" color="var(--accent)" />
                  ) : run.status === "cancelled" ? (
                    // 被打断不等于失败：既没做成，也没出错，用中性色标出来。
                    <Square size={13} color="var(--text-disabled)" />
                  ) : (
                    <XCircle size={13} color="var(--danger)" />
                  )}
                </span>
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div style={{ color: "var(--text-tertiary)", fontSize: 11 }}>
                    {formatTime(run.startedAt)}
                    {run.finishedAt &&
                      ` · 耗时 ${Math.round((run.finishedAt - run.startedAt) / 1000)}s`}
                  </div>
                  <div
                    style={{
                      color: run.error ? "var(--danger)" : "var(--text-secondary)",
                      marginTop: 3,
                      whiteSpace: "pre-wrap",
                      wordBreak: "break-word",
                    }}
                  >
                    {run.error || run.output || "（无输出）"}
                  </div>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
