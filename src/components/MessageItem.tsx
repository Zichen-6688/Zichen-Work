import { Copy, Link2, Paperclip, RefreshCw, Check } from "lucide-react";
import { useState } from "react";

import { Markdown } from "./Markdown";
import { ToolCallCard } from "./ToolCallCard";
import { openExternal } from "../lib/open";
import type { Message, SourceRef, ToolCallRecord } from "../lib/types";
import logo from "../assets/logo-256.png";

interface Props {
  role: "user" | "assistant";
  content: string;
  reasoning?: string;
  toolCalls?: ToolCallRecord[];
  sources?: SourceRef[];
  attachments?: { name: string; path: string | null }[];
  /** 是否仍在流式生成中。 */
  streaming?: boolean;
  createdAt?: number;
  onRegenerate?: () => void;
  onDelete?: () => void;
}

export function MessageItem({
  role,
  content,
  reasoning,
  toolCalls = [],
  sources = [],
  attachments = [],
  streaming = false,
  createdAt,
  onRegenerate,
  onDelete,
}: Props) {
  const [copied, setCopied] = useState(false);
  const isUser = role === "user";

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(content);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      /* 剪贴板不可用时静默失败，不值得打断用户 */
    }
  };

  return (
    <div className={`msg ${isUser ? "msg-user" : "msg-assistant"}`}>
      <div className={`msg-avatar ${isUser ? "msg-avatar-user" : "msg-avatar-assistant"}`}>
        {isUser ? "我" : <img src={logo} alt="" />}
      </div>

      <div className="msg-content">
        {!isUser && reasoning && reasoning.trim() && (
          <details className="reasoning">
            <summary>思考过程</summary>
            <div className="reasoning-body">{reasoning}</div>
          </details>
        )}

        {!isUser && toolCalls.length > 0 && (
          <div className="tool-list">
            {toolCalls.map((call) => (
              <ToolCallCard key={call.id} call={call} />
            ))}
          </div>
        )}

        {attachments.length > 0 && (
          <div className="composer-attachments" style={{ padding: isUser ? 0 : undefined }}>
            {attachments.map((a, i) => (
              <span className="attachment-chip" key={i}>
                <Paperclip size={11} />
                <span>{a.name}</span>
              </span>
            ))}
          </div>
        )}

        {content ? (
          isUser ? (
            <div className="msg-bubble">{content}</div>
          ) : (
            <div className="msg-bubble">
              <Markdown>{content}</Markdown>
              {streaming && <span className="stream-caret" />}
            </div>
          )
        ) : (
          !isUser && streaming && (
            <div className="thinking">
              <span className="thinking-dots">
                <span />
                <span />
                <span />
              </span>
              <span>正在处理…</span>
            </div>
          )
        )}

        {sources.length > 0 && (
          <div className="sources">
            <div className="sources-label">
              <Link2 size={11} />
              参考来源
            </div>
            <div className="source-chips">
              {sources.map((s, i) => (
                <a
                  className="source-chip"
                  key={i}
                  href={s.url}
                  title={s.snippet || s.url}
                  onClick={(e) => {
                    e.preventDefault();
                    void openExternal(s.url);
                  }}
                >
                  <span>{s.title || s.url}</span>
                </a>
              ))}
            </div>
          </div>
        )}

        {!streaming && (content || createdAt) && (
          <div className="msg-meta">
            {createdAt && <span>{formatTime(createdAt)}</span>}
            {content && (
              <button onClick={copy} title="复制">
                {copied ? <Check size={11} /> : <Copy size={11} />}
              </button>
            )}
            {onRegenerate && (
              <button onClick={onRegenerate} title="重新生成">
                <RefreshCw size={11} />
              </button>
            )}
            {onDelete && (
              <button onClick={onDelete} title="删除这条及其之后的消息">
                删除后续
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

/** 转成消息的展示参数。 */
export function toMessageProps(
  message: Message,
  handlers?: { onRegenerate?: () => void; onDelete?: () => void },
) {
  return {
    role: message.role === "user" ? ("user" as const) : ("assistant" as const),
    content: message.content,
    toolCalls: message.meta.toolCalls,
    sources: message.meta.sources,
    attachments: message.meta.attachments.map((a) => ({ name: a.name, path: a.path })),
    createdAt: message.createdAt,
    ...handlers,
  };
}

function formatTime(ms: number): string {
  const d = new Date(ms);
  const today = new Date();
  const sameDay =
    d.getFullYear() === today.getFullYear() &&
    d.getMonth() === today.getMonth() &&
    d.getDate() === today.getDate();

  const time = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  if (sameDay) return time;
  return `${d.getMonth() + 1}月${d.getDate()}日 ${time}`;
}
