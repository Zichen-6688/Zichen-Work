import { memo, useCallback, useEffect, useRef } from "react";
import { FolderOpen, Sparkles } from "lucide-react";

import { Composer } from "./Composer";
import { MessageItem, toMessageProps } from "./MessageItem";
import { useApp, useActiveStream } from "../store/app";
import type { Message } from "../lib/types";
import * as ipc from "../lib/ipc";
import logo from "../assets/logo-256.png";

const SUGGESTIONS: { title: string; prompt: string }[] = [
  {
    title: "整理一份文档",
    prompt: "帮我读取工作目录里的文档，整理成结构化的 Markdown 笔记。",
  },
  {
    title: "搜索并总结",
    prompt: "搜索最近关于大模型 Agent 的进展，抓取几篇正文，写一份带来源链接的摘要。",
  },
  {
    title: "分析表格数据",
    prompt: "找出工作目录里的表格文件，解析内容并总结关键数据与异常点。",
  },
  {
    title: "写一段代码",
    prompt: "在工作目录里新建一个脚本，读取所有 Markdown 文件并统计字数。",
  },
];

export function ChatView() {
  const messages = useApp((s) => s.messages);
  const streaming = useActiveStream();
  const loading = useApp((s) => s.loadingMessages);
  const activeId = useApp((s) => s.activeSessionId);
  const sessions = useApp((s) => s.sessions);
  const regenerate = useApp((s) => s.regenerate);
  const send = useApp((s) => s.send);
  const showToast = useApp((s) => s.showToast);

  const bottomRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  // 用户往上翻看历史时不要强行把他拽回底部。
  const stickToBottom = useRef(true);

  useEffect(() => {
    const el = listRef.current;
    if (!el) return;
    const onScroll = () => {
      const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
      stickToBottom.current = distance < 120;
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => el.removeEventListener("scroll", onScroll);
  }, []);

  useEffect(() => {
    if (stickToBottom.current) {
      bottomRef.current?.scrollIntoView({ block: "end" });
    }
  }, [messages, streaming?.content, streaming?.toolCalls.length]);

  const session = sessions.find((s) => s.id === activeId);
  // 工作目录是会话级的，提示条要显示**本会话**的目录而非全局默认值。
  const workspaceRoot = session?.workspaceRoot ?? null;

  // 这两个回调必须稳定，否则 memo 化的历史列表会因新函数引用而失去意义。
  const onRegenerate = useCallback(
    (messageId: string) => {
      void regenerate(messageId);
    },
    [regenerate],
  );

  const onDeleteAfter = useCallback(
    async (messageId: string) => {
      const sessionId = useApp.getState().activeSessionId;
      if (!sessionId) return;
      try {
        await ipc.truncateFrom(sessionId, messageId);
        await useApp.getState().selectSession(sessionId);
      } catch (e) {
        showToast("error", ipc.toAppError(e).message);
      }
    },
    [showToast],
  );

  const isEmpty = messages.length === 0 && !streaming;

  return (
    <div className="chat">
      {session && (
        <div className="workspace-bar">
          <FolderOpen size={12} />
          {workspaceRoot ? (
            <>
              <span>工作目录</span>
              <code title={workspaceRoot}>{workspaceRoot}</code>
            </>
          ) : (
            <span>无工作目录模式 · 文件操作限制在会话沙箱内</span>
          )}
          {session.messageCount > 0 && (
            <span style={{ marginLeft: "auto" }}>{session.messageCount} 条消息</span>
          )}
        </div>
      )}

      {isEmpty ? (
        <div className="welcome">
          <img className="welcome-logo" src={logo} alt="" />
          <div className="welcome-title">Zichen Work</div>
          <div className="welcome-desc">
            支持任意 OpenAI 兼容的大模型，能读写文件、联网检索、解析
            Word / Excel / PPT，也能按计划在后台自动执行任务。
          </div>

          <div className="suggestions">
            {SUGGESTIONS.map((s) => (
              <button
                key={s.title}
                className="suggestion"
                onClick={() => void send(s.prompt)}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 4 }}>
                  <Sparkles size={12} style={{ opacity: 0.7 }} />
                  <strong style={{ fontSize: 12 }}>{s.title}</strong>
                </div>
                {s.prompt}
              </button>
            ))}
          </div>
        </div>
      ) : (
        <div className="message-list" ref={listRef}>
          <div className="message-inner">
            {loading && (
              <div className="thinking" style={{ justifyContent: "center" }}>
                正在加载对话…
              </div>
            )}

            <HistoryList
              messages={messages}
              streaming={!!streaming}
              onRegenerate={onRegenerate}
              onDelete={onDeleteAfter}
            />

            {streaming && (
              <MessageItem
                role="assistant"
                content={streaming.content}
                reasoning={streaming.reasoning}
                toolCalls={streaming.toolCalls}
                sources={streaming.sources}
                streaming={streaming.active}
              />
            )}

            <div ref={bottomRef} />
          </div>
        </div>
      )}

      <Composer />
    </div>
  );
}

/**
 * 已落盘的历史消息。
 *
 * 单独抽出来并 memo 化：流式生成时 `streaming` 每一帧都在变，
 * 若历史消息和它渲染在同一个组件里，整段对话每帧都要重解析 Markdown——
 * 长对话下这就是肉眼可见的卡顿。
 */
const HistoryList = memo(function HistoryList({
  messages,
  streaming,
  onRegenerate,
  onDelete,
}: {
  messages: Message[];
  streaming: boolean;
  onRegenerate: (id: string) => void;
  onDelete: (id: string) => void;
}) {
  return (
    <>
      {messages.map((m, i) => {
        const isLastAssistant =
          m.role === "assistant" && i === messages.length - 1 && !streaming;
        return (
          <MessageItem
            key={m.id}
            {...toMessageProps(m, {
              onRegenerate: isLastAssistant ? () => onRegenerate(m.id) : undefined,
              onDelete: () => onDelete(m.id),
            })}
          />
        );
      })}
    </>
  );
});
