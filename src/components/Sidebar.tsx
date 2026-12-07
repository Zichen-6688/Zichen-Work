import { useMemo, useState } from "react";
import {
  Archive,
  Brain,
  MessageSquarePlus,
  Pin,
  Search,
  Settings,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";

import { useApp } from "../store/app";
import * as ipc from "../lib/ipc";
import logo from "../assets/logo-256.png";
import type { Session } from "../lib/types";

/**
 * 左侧栏。
 *
 * 「任务」不再出现在这里——它已经下沉到每个对话的输入框旁（见 `TaskPanel`）。
 * 跨对话的总览仍保留，从那个面板底部的「全部任务」进入。
 */
export function Sidebar() {
  const view = useApp((s) => s.view);
  const setView = useApp((s) => s.setView);
  const sessions = useApp((s) => s.sessions);
  const activeId = useApp((s) => s.activeSessionId);
  const selectSession = useApp((s) => s.selectSession);
  const newSession = useApp((s) => s.newSession);
  const removeSession = useApp((s) => s.removeSession);
  const patchSession = useApp((s) => s.patchSession);
  const showToast = useApp((s) => s.showToast);
  const memoryTokens = useApp((s) => s.config?.memory.maxTokens ?? 3000);

  const [query, setQuery] = useState("");
  const [searching, setSearching] = useState(false);
  const [results, setResults] = useState<Session[] | null>(null);

  // 置顶的会话单独成组，其余按时间分组。
  const { pinned, groups } = useMemo(() => {
    const list = results ?? sessions;
    const pinned = list.filter((s) => s.pinned);
    const rest = list.filter((s) => !s.pinned);

    const byDay = new Map<string, Session[]>();
    for (const s of rest) {
      const key = dayLabel(s.updatedAt);
      const arr = byDay.get(key) ?? [];
      arr.push(s);
      byDay.set(key, arr);
    }

    return { pinned, groups: Array.from(byDay.entries()) };
  }, [sessions, results]);

  const runSearch = async (q: string) => {
    setQuery(q);
    if (!q.trim()) {
      setResults(null);
      setSearching(false);
      return;
    }
    setSearching(true);
    try {
      setResults(await ipc.searchSessions(q));
    } catch {
      setResults(null);
    } finally {
      setSearching(false);
    }
  };

  const renderItem = (session: Session) => (
    <div
      key={session.id}
      className="session-item"
      data-active={session.id === activeId}
      onClick={() => {
        setView("chat");
        void selectSession(session.id);
      }}
      role="button"
      tabIndex={0}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          setView("chat");
          void selectSession(session.id);
        }
      }}
    >
      <span className="session-item-title">{session.title}</span>
      <span className="session-item-meta">{session.messageCount}</span>

      <span className="session-item-actions">
        <button
          className="btn btn-icon"
          title={session.pinned ? "取消置顶" : "置顶"}
          onClick={async (e) => {
            e.stopPropagation();
            try {
              await ipc.setSessionFlags(session.id, !session.pinned, undefined);
              patchSession(session.id, { pinned: !session.pinned });
              if (results) await runSearch(query);
            } catch (err) {
              showToast("error", ipc.toAppError(err).message);
            }
          }}
        >
          <Pin size={12} fill={session.pinned ? "currentColor" : "none"} />
        </button>
        <button
          className="btn btn-icon"
          title="归档"
          onClick={async (e) => {
            e.stopPropagation();
            try {
              await ipc.setSessionFlags(session.id, undefined, true);
              await useApp.getState().refreshSessions();
              if (results) await runSearch(query);
            } catch (err) {
              showToast("error", ipc.toAppError(err).message);
            }
          }}
        >
          <Archive size={12} />
        </button>
        <button
          className="btn btn-icon"
          title="删除"
          onClick={async (e) => {
            e.stopPropagation();
            await removeSession(session.id);
            if (results) await runSearch(query);
          }}
        >
          <Trash2 size={12} />
        </button>
      </span>
    </div>
  );

  return (
    <aside className="sidebar">
      <div className="sidebar-header">
        <img className="sidebar-logo" src={logo} alt="" />
        <div style={{ minWidth: 0 }}>
          <div className="sidebar-title">Zichen Work</div>
          <div className="sidebar-subtitle">通用 AI 工作台</div>
        </div>
      </div>

      <div className="sidebar-actions">
        <button
          className="new-chat-btn"
          onClick={() => {
            setView("chat");
            void newSession();
          }}
        >
          <MessageSquarePlus size={15} />
          新建对话
        </button>
      </div>

      <div className="sidebar-search">
        <div style={{ position: "relative" }}>
          <Search
            size={13}
            style={{
              position: "absolute",
              left: 9,
              top: "50%",
              transform: "translateY(-50%)",
              color: "var(--text-disabled)",
              pointerEvents: "none",
            }}
          />
          <input
            className="input"
            style={{ paddingLeft: 28 }}
            placeholder="搜索历史对话…"
            value={query}
            onChange={(e) => void runSearch(e.target.value)}
          />
        </div>
      </div>

      <div className="session-list">
        {searching && (
          <div className="session-group-label">搜索中…</div>
        )}

        {!searching && sessions.length === 0 && (
          <div className="empty" style={{ padding: "32px 16px" }}>
            <div className="empty-desc">还没有对话记录</div>
          </div>
        )}

        {!searching && results && results.length === 0 && (
          <div className="empty" style={{ padding: "32px 16px" }}>
            <div className="empty-desc">没有匹配「{query}」的对话</div>
          </div>
        )}

        {pinned.length > 0 && (
          <>
            <div className="session-group-label">置顶</div>
            {pinned.map(renderItem)}
          </>
        )}

        {groups.map(([label, items]) => (
          <div key={label}>
            <div className="session-group-label">{label}</div>
            {items.map(renderItem)}
          </div>
        ))}
      </div>

      <nav className="sidebar-nav">
        <button
          className="nav-item"
          data-active={view === "memory"}
          onClick={() => setView("memory")}
        >
          <Brain size={15} />
          记忆
          <span className="nav-item-badge">{memoryTokens}</span>
        </button>
        <button
          className="nav-item"
          data-active={view === "settings"}
          onClick={() => setView("settings")}
        >
          <Settings size={15} />
          设置
          <SlidersHorizontal size={11} style={{ marginLeft: "auto", opacity: 0.5 }} />
        </button>
      </nav>
    </aside>
  );
}

/** 把时间戳归类成"今天 / 昨天 / 更早"这类分组标签。 */
function dayLabel(ms: number): string {
  const d = new Date(ms);
  const now = new Date();

  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate();

  if (sameDay(d, now)) return "今天";

  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(d, yesterday)) return "昨天";

  const days = Math.floor((now.getTime() - d.getTime()) / 86_400_000);
  if (days < 7) return "过去 7 天";
  if (days < 30) return "过去 30 天";

  return `${d.getFullYear()} 年 ${d.getMonth() + 1} 月`;
}
