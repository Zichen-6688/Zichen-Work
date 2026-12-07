import { useCallback, useEffect } from "react";
import { AlertCircle, ArrowLeft, CircleDot, Loader2, Plus } from "lucide-react";

import { ApprovalDialog } from "./components/ApprovalDialog";
import { ChatView } from "./components/ChatView";
import { Sidebar } from "./components/Sidebar";
import { SettingsView } from "./views/SettingsView";
import { TasksView } from "./views/TasksView";
import { MemoryView } from "./views/MemoryView";
import { useApp, useActiveStream } from "./store/app";
import * as ipc from "./lib/ipc";
import type { AgentEvent } from "./lib/types";
import { useTauriEvent } from "./lib/useTauriEvent";

export default function App() {
  // 视图状态在 store 里：任务面板藏在 Composer 深处，却要能跳到「全部任务」。
  const view = useApp((s) => s.view);
  const setView = useApp((s) => s.setView);

  const bootstrap = useApp((s) => s.bootstrap);
  const handleAgentEvent = useApp((s) => s.handleAgentEvent);
  const config = useApp((s) => s.config);
  const configError = useApp((s) => s.configError);
  const sessions = useApp((s) => s.sessions);
  const activeId = useApp((s) => s.activeSessionId);
  const streaming = useActiveStream();
  const toast = useApp((s) => s.toast);
  const clearToast = useApp((s) => s.clearToast);
  const newSession = useApp((s) => s.newSession);

  // 启动时拉取配置与会话。
  useEffect(() => {
    void bootstrap();
  }, [bootstrap]);

  // 订阅 Agent 事件流。用 useTauriEvent 而非手写 useEffect：
  // 后者在 StrictMode 下会因异步注销的竞态而泄漏监听器，
  // 表现为流式输出时每个字重复两次。
  const subscribeAgent = useCallback(
    (cb: (e: AgentEvent) => void) => ipc.onAgentEvent(cb),
    [],
  );
  useTauriEvent(subscribeAgent, handleAgentEvent);

  // 后台任务的回合走另一条频道（task://agent），载荷形状与上面完全相同。
  //
  // 必须接上：绑定会话的任务就跑在用户的对话里，不接的话用户既看不到
  // "任务正在这个对话里执行"，也等不到结果刷新。两路事件不会并发写同一个
  // 会话——后端的会话锁已经保证了同一会话的回合是串行的。
  const subscribeTaskAgent = useCallback(
    (cb: (e: AgentEvent) => void) => ipc.onTaskAgentEvent(cb),
    [],
  );
  useTauriEvent(subscribeTaskAgent, handleAgentEvent);

  // 这里**不要**在流式输出期间强制切回 chat 视图。
  // 曾经有过一条 `if (view !== "chat") setView("chat")` 的 effect，本意是
  // 提醒用户"别处有输出"，实际效果却是在生成过程中劫持导航——点任务/记忆/设置
  // 会被立刻顶回来，表现为"按钮没反应"。
  // 而且它并不必要：流式内容在 store 里按 sessionId 索引（见 store/app.ts 的 streams），
  // 切走再切回不会丢内容。

  const activeSession = sessions.find((s) => s.id === activeId);
  const hasModel = (config?.models.length ?? 0) > 0;

  return (
    <div className="app">
      <Sidebar />

      <main className="main">
        <header className="main-header">
          {view === "chat" ? (
            <>
              <div style={{ minWidth: 0 }}>
                <div className="main-title">{activeSession?.title ?? "新对话"}</div>
                {streaming?.active && (
                  <div className="main-subtitle">
                    <CircleDot size={10} color="var(--accent)" />
                    正在生成
                  </div>
                )}
              </div>

              <div style={{ marginLeft: "auto", display: "flex", gap: 8 }}>
                <button
                  className="btn btn-ghost btn-sm"
                  onClick={() => void newSession()}
                  title="新建对话"
                >
                  <Plus size={14} />
                  新对话
                </button>
              </div>
            </>
          ) : (
            <>
              <div className="main-title">
                {view === "tasks" && "全部任务"}
                {view === "memory" && "记忆"}
                {view === "settings" && "设置"}
              </div>

              {/* 明确的退路。侧边栏的「任务」入口移走后，如果只能靠"点某个会话"
                  才能回到对话，就太隐蔽了。 */}
              <div style={{ marginLeft: "auto" }}>
                <button
                  className="btn btn-ghost btn-sm"
                  onClick={() => setView("chat")}
                  title="返回对话"
                >
                  <ArrowLeft size={14} />
                  返回对话
                </button>
              </div>
            </>
          )}
        </header>

        {/* 未配置模型时，任何需要模型的功能都会失败——提前挡住。 */}
        {!hasModel && !configError && view !== "settings" && (
          <div className="card" style={{ margin: "16px 20px 0", borderColor: "var(--warning)" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <AlertCircle size={15} color="var(--warning)" />
              <div style={{ flex: 1, fontSize: 13 }}>
                还没有配置模型服务，助手无法工作。
              </div>
              <button className="btn btn-primary btn-sm" onClick={() => setView("settings")}>
                去配置
              </button>
            </div>
          </div>
        )}

        {configError && (
          <div className="card" style={{ margin: "16px 20px 0", borderColor: "var(--danger)" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <AlertCircle size={15} color="var(--danger)" />
              <div style={{ flex: 1, fontSize: 13, color: "var(--danger)" }}>
                {configError.message}
              </div>
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => void useApp.getState().refreshConfig()}
              >
                重试
              </button>
            </div>
          </div>
        )}

        <div className="main-body">
          {view === "chat" && <ChatView />}
          {view === "tasks" && <TasksView />}
          {view === "memory" && <MemoryView />}
          {view === "settings" && <SettingsView />}
        </div>
      </main>

      <ApprovalDialog />

      {toast && (
        <div className="toast" data-kind={toast.kind} onClick={clearToast} role="status">
          {toast.kind === "error" && <AlertCircle size={14} />}
          {toast.kind === "info" && <Loader2 size={14} />}
          <span>{toast.text}</span>
        </div>
      )}
    </div>
  );
}
