import { useCallback, useEffect, useState } from "react";
import { Clock, Loader2, Plus, RefreshCw } from "lucide-react";

import * as ipc from "../lib/ipc";
import { CreateTaskDialog } from "../components/CreateTaskDialog";
import { TaskCard } from "../components/TaskCard";
import { useApp } from "../store/app";
import { useTauriEvent } from "../lib/useTauriEvent";
import type { Task, TaskEvent } from "../lib/types";

/**
 * 全部任务的跨对话总览。
 *
 * 侧边栏不再直接放它的入口——日常入口已经下沉到每个对话的输入框旁，
 * 从那里的任务面板底部可以进到这里，用于查看和清理整个应用的任务。
 */
export function TasksView() {
  const showToast = useApp((s) => s.showToast);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [loading, setLoading] = useState(true);
  const [creating, setCreating] = useState(false);
  const [runningIds, setRunningIds] = useState<Set<string>>(new Set());

  const refresh = useCallback(async () => {
    try {
      setTasks(await ipc.listTasks());
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setLoading(false);
    }
  }, [showToast]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // 订阅任务事件：让界面能实时反映执行中 / 失败 / 熔断。
  const handleTaskEvent = useCallback(
    (e: TaskEvent) => {
      switch (e.type) {
        case "started":
          setRunningIds((s) => new Set(s).add(e.taskId));
          showToast("info", `任务「${e.name}」开始执行`);
          break;
        case "finished":
          setRunningIds((s) => {
            const n = new Set(s);
            n.delete(e.taskId);
            return n;
          });
          showToast("success", `任务「${e.name}」执行完成`);
          void refresh();
          break;
        case "failed":
          setRunningIds((s) => {
            const n = new Set(s);
            n.delete(e.taskId);
            return n;
          });
          showToast("error", `任务「${e.name}」失败：${e.error}`);
          void refresh();
          break;
        case "tripped":
          showToast("error", `任务「${e.name}」连续失败 ${e.failures} 次，已自动停用`);
          void refresh();
          break;
      }
    },
    [refresh, showToast],
  );

  const subscribeTasks = useCallback(
    (cb: (e: TaskEvent) => void) => ipc.onTaskEvent(cb),
    [],
  );
  useTauriEvent(subscribeTasks, handleTaskEvent);

  const toggle = async (task: Task) => {
    try {
      await ipc.setTaskEnabled(task.id, !task.enabled);
      await refresh();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const runNow = async (task: Task) => {
    try {
      await ipc.runTaskNow(task.id);
      showToast("info", `已触发「${task.name}」`);
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const remove = async (task: Task) => {
    try {
      await ipc.deleteTask(task.id);
      await refresh();
      showToast("success", "任务已删除");
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  return (
    <div className="view">
      <div className="view-inner">
        <div className="view-header">
          <h1 className="view-title">全部任务</h1>
          <p className="view-desc">
            所有对话里的定时任务都汇总在这里。日常创建与查看在对话输入框旁的任务面板里，
            这一页用于跨对话地查看与管理。任务连续失败 3 次会自动停用，避免持续消耗额度。
          </p>
        </div>

        <div className="section-title">
          全部任务
          <span className="badge badge-neutral">{tasks.length}</span>
          <div style={{ marginLeft: "auto", display: "flex", gap: 8 }}>
            <button className="btn btn-ghost btn-sm" onClick={() => void refresh()}>
              <RefreshCw size={12} />
              刷新
            </button>
            <button className="btn btn-primary btn-sm" onClick={() => setCreating(true)}>
              <Plus size={13} />
              新建任务
            </button>
          </div>
        </div>

        {loading && (
          <div className="thinking" style={{ justifyContent: "center", padding: 24 }}>
            <Loader2 size={14} className="spin" />
            <span>加载中…</span>
          </div>
        )}

        {!loading && tasks.length === 0 && (
          <div className="empty">
            <Clock size={28} className="empty-icon" />
            <div className="empty-title">还没有任务</div>
            <div className="empty-desc">
              在任意对话的输入框旁点开任务面板就能创建，任务会归属到那个对话。
              这里新建的任务不属于任何对话，每次执行会新开一个会话存放结果。
            </div>
          </div>
        )}

        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {tasks.map((task) => (
            <TaskCard
              key={task.id}
              task={task}
              running={runningIds.has(task.id) || task.status === "running"}
              onToggle={() => void toggle(task)}
              onRun={() => void runNow(task)}
              onDelete={() => void remove(task)}
            />
          ))}
        </div>
      </div>

      {creating && (
        <CreateTaskDialog
          onClose={() => setCreating(false)}
          onCreated={async () => {
            setCreating(false);
            await refresh();
            showToast("success", "任务已创建");
          }}
        />
      )}
    </div>
  );
}
