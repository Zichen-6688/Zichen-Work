import { useCallback, useEffect, useState } from "react";
import {
  CheckCircle2,
  Circle,
  Clock,
  ListChecks,
  Loader2,
  Plus,
  X,
} from "lucide-react";

import * as ipc from "../lib/ipc";
import { CreateTaskDialog } from "./CreateTaskDialog";
import { Popover } from "./Popover";
import { TaskCard } from "./TaskCard";
import { useApp, useActiveTodos } from "../store/app";
import { useTauriEvent } from "../lib/useTauriEvent";
import type { Task, TaskEvent, Todo } from "../lib/types";

/**
 * 对话内的任务面板：待办清单 + 归属本对话的定时任务。
 *
 * 挂在输入框旁的按钮上（见 `Composer`）。这是"在对话过程中创建任务"的落点——
 * 侧边栏的全局入口已经移除，跨对话的总览从面板底部进。
 */
export function TaskPanel({
  open,
  onOpenChange,
  sessionId,
  defaultPrompt,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  sessionId: string | null;
  defaultPrompt?: string;
}) {
  const showToast = useApp((s) => s.showToast);
  const [creating, setCreating] = useState(false);
  // 新建成功后让面板正文重拉一次，不必把任务列表提升到这一层。
  const [reloadKey, setReloadKey] = useState(0);

  return (
    <>
      <Popover
        open={open}
        onOpenChange={onOpenChange}
        className="popover-panel"
        trigger={
          <button
            className="btn btn-icon"
            title="本对话的待办与任务"
            data-active={open}
          >
            <ListChecks size={15} />
          </button>
        }
      >
        {/*
          正文只在打开时挂载：它内部要订阅任务事件，而 hooks 不能条件调用，
          靠 Popover 只在 open 时渲染 children 来自然做到挂载/卸载。
        */}
        <PanelBody
          sessionId={sessionId}
          reloadKey={reloadKey}
          onCreateTask={() => setCreating(true)}
          onClose={() => onOpenChange(false)}
        />
      </Popover>

      {/*
        对话框放在 Popover **之外**：`.popover` 的入场动画带 transform，
        那会把它内部的 `position: fixed` 遮罩层变成相对浮层定位。
      */}
      {creating && sessionId && (
        <CreateTaskDialog
          sessionId={sessionId}
          defaultPrompt={defaultPrompt}
          onClose={() => setCreating(false)}
          onCreated={() => {
            setCreating(false);
            setReloadKey((k) => k + 1);
            showToast("success", "任务已创建，会在本对话中执行");
          }}
        />
      )}
    </>
  );
}

function PanelBody({
  sessionId,
  reloadKey,
  onCreateTask,
  onClose,
}: {
  sessionId: string | null;
  reloadKey: number;
  onCreateTask: () => void;
  onClose: () => void;
}) {
  const todos = useActiveTodos();
  const showToast = useApp((s) => s.showToast);
  const loadTodos = useApp((s) => s.loadTodos);
  const setView = useApp((s) => s.setView);

  const [tasks, setTasks] = useState<Task[]>([]);
  const [loading, setLoading] = useState(true);

  const refreshTasks = useCallback(async () => {
    if (!sessionId) {
      setTasks([]);
      setLoading(false);
      return;
    }
    try {
      setTasks(await ipc.listSessionTasks(sessionId));
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setLoading(false);
    }
  }, [sessionId, showToast]);

  useEffect(() => {
    void refreshTasks();
  }, [refreshTasks, reloadKey]);

  // 面板打开期间订阅任务事件，让"执行中/已完成"实时反映出来。
  // 事件不带会话标识，因此不做筛选，直接重拉本会话这一份——一次廉价查询，
  // 换来不必给事件加字段、也不必维护 taskId → session 的反查表。
  const handleTaskEvent = useCallback(
    (_e: TaskEvent) => {
      void refreshTasks();
    },
    [refreshTasks],
  );

  const subscribeTasks = useCallback(
    (cb: (e: TaskEvent) => void) => ipc.onTaskEvent(cb),
    [],
  );
  useTauriEvent(subscribeTasks, handleTaskEvent);

  const refreshTodos = useCallback(() => {
    if (sessionId) void loadTodos(sessionId);
  }, [sessionId, loadTodos]);

  const toggleTodo = async (t: Todo) => {
    try {
      await ipc.setTodoStatus(t.id, t.status === "done" ? "pending" : "done");
      refreshTodos();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const removeTodo = async (t: Todo) => {
    try {
      await ipc.deleteTodo(t.id);
      refreshTodos();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const toggleTask = async (task: Task) => {
    try {
      await ipc.setTaskEnabled(task.id, !task.enabled);
      await refreshTasks();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const runTaskNow = async (task: Task) => {
    try {
      await ipc.runTaskNow(task.id);
      showToast("info", `已触发「${task.name}」`);
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const removeTask = async (task: Task) => {
    try {
      await ipc.deleteTask(task.id);
      await refreshTasks();
      showToast("success", "任务已删除");
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const doneCount = todos.filter((t) => t.status === "done").length;

  return (
    <>
      <div className="popover-title">
        本对话的待办
        {todos.length > 0 && (
          <span className="badge badge-neutral" style={{ marginLeft: 6 }}>
            {doneCount}/{todos.length}
          </span>
        )}
      </div>

      {todos.length === 0 ? (
        <div className="panel-empty">
          让助手处理需要多个步骤的事情时，它会自动把步骤列在这里。
        </div>
      ) : (
        <ul className="todo-list">
          {todos.map((t) => (
            <li key={t.id} className="todo-row" data-status={t.status}>
              <button
                className="todo-toggle"
                onClick={() => void toggleTodo(t)}
                title={t.status === "done" ? "标记为未完成" : "标记为完成"}
              >
                {t.status === "done" ? (
                  <CheckCircle2 size={14} color="var(--success)" />
                ) : t.status === "in_progress" ? (
                  <Loader2 size={14} className="spin" color="var(--accent)" />
                ) : (
                  <Circle size={14} color="var(--text-disabled)" />
                )}
              </button>
              <span className="todo-content">{t.content}</span>
              <button
                className="btn btn-icon todo-remove"
                onClick={() => void removeTodo(t)}
                title="删除"
              >
                <X size={11} />
              </button>
            </li>
          ))}
        </ul>
      )}

      <div className="popover-divider" />

      <div className="popover-title">
        本对话的定时任务
        {tasks.length > 0 && (
          <span className="badge badge-neutral" style={{ marginLeft: 6 }}>
            {tasks.length}
          </span>
        )}
      </div>

      {!sessionId && (
        <div className="panel-empty">先发送一条消息，这个对话才会有待办和任务。</div>
      )}

      {sessionId && loading && (
        <div className="panel-empty">
          <Loader2 size={12} className="spin" /> 加载中…
        </div>
      )}

      {sessionId && !loading && tasks.length === 0 && (
        <div className="panel-empty">
          还没有定时任务。你可以在这里新建，也可以直接让助手创建
          （例如「每天早上 9 点汇总行业新闻」）。
        </div>
      )}

      <div className="panel-tasks">
        {tasks.map((task) => (
          <TaskCard
            key={task.id}
            task={task}
            running={task.status === "running"}
            onToggle={() => void toggleTask(task)}
            onRun={() => void runTaskNow(task)}
            onDelete={() => void removeTask(task)}
          />
        ))}
      </div>

      <div className="popover-divider" />

      <div className="panel-footer">
        <button
          className="btn btn-primary btn-sm"
          onClick={onCreateTask}
          disabled={!sessionId}
          title={sessionId ? "在本对话里新建定时任务" : "先发送一条消息"}
        >
          <Plus size={12} />
          新建任务
        </button>
        <button
          className="btn btn-ghost btn-sm"
          onClick={() => {
            setView("tasks");
            onClose();
          }}
        >
          <Clock size={12} />
          全部任务
        </button>
      </div>
    </>
  );
}
