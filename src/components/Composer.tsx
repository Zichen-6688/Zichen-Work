import { useEffect, useRef, useState } from "react";
import { ArrowUp, Loader2, Paperclip, Square, X } from "lucide-react";

import * as ipc from "../lib/ipc";
import { SessionControls } from "./SessionControls";
import { TaskPanel } from "./TaskPanel";
import { TodoProgress } from "./TodoProgress";
import { useApp, useActiveStream } from "../store/app";

interface Attachment {
  name: string;
  path: string;
}

export function Composer() {
  const [text, setText] = useState("");
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [busy, setBusy] = useState(false);
  // 任务面板的开合。进度条与工具栏按钮共用它，两处都能打开同一个面板。
  const [panelOpen, setPanelOpen] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const activeSessionId = useApp((s) => s.activeSessionId);

  const stream = useActiveStream();
  const streaming = stream?.active === true;
  const stopping = stream?.stopping === true;
  const send = useApp((s) => s.send);
  const stop = useApp((s) => s.stop);
  const showToast = useApp((s) => s.showToast);
  const sendOnEnter = useApp((s) => s.config?.ui.sendOnEnter ?? true);

  // 高度自适应：内容多高就多高，但不超过 CSS 的 max-height。
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, [text]);

  const canSend = (text.trim().length > 0 || attachments.length > 0) && !busy;

  const submit = async () => {
    if (!canSend) return;
    setBusy(true);
    const payload = text;
    const files = attachments;
    setText("");
    setAttachments([]);
    try {
      await send(payload, files.map((f) => ({ name: f.name, path: f.path })));
    } finally {
      setBusy(false);
      textareaRef.current?.focus();
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    // IME 组合期间的 Enter 是在选词，不能当作发送。
    if (e.nativeEvent.isComposing) return;

    const shouldSend = sendOnEnter
      ? e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey
      : e.key === "Enter" && (e.metaKey || e.ctrlKey);

    if (shouldSend) {
      e.preventDefault();
      void submit();
    }
  };

  const pickFiles = async () => {
    try {
      const paths = await ipc.pickFiles();
      if (paths.length === 0) return;

      setAttachments((prev) => {
        const next = [...prev];
        for (const p of paths) {
          if (next.some((a) => a.path === p)) continue;
          next.push({ name: p.split("/").pop() ?? p, path: p });
        }
        // 附件过多会撑爆上下文，限制在 8 个。
        if (next.length > 8) {
          showToast("info", "最多同时附加 8 个文件");
          return next.slice(0, 8);
        }
        return next;
      });
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  return (
    <div className="composer-wrap">
      <TodoProgress onClick={() => setPanelOpen(true)} />

      <div className="composer">
        {attachments.length > 0 && (
          <div className="composer-attachments">
            {attachments.map((a) => (
              <span className="attachment-chip" key={a.path}>
                <Paperclip size={11} />
                <span title={a.path}>{a.name}</span>
                <button
                  onClick={() =>
                    setAttachments((prev) => prev.filter((x) => x.path !== a.path))
                  }
                  title="移除"
                >
                  <X size={11} />
                </button>
              </span>
            ))}
          </div>
        )}

        <textarea
          ref={textareaRef}
          className="composer-input"
          placeholder={
            stopping
              ? "正在停止…"
              : streaming
                ? "正在生成，可点击停止…"
                : "描述你的需求，或拖入文件…"
          }
          value={text}
          rows={1}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={handleKeyDown}
        />

        <div className="composer-bar">
          <button
            className="btn btn-icon"
            onClick={pickFiles}
            title="添加附件"
            disabled={streaming}
          >
            <Paperclip size={15} />
          </button>

          {/* 把输入框里已经写好的内容带进新建任务的对话框，
              用户想问什么就直说，不必再抄一遍。 */}
          <TaskPanel
            open={panelOpen}
            onOpenChange={setPanelOpen}
            sessionId={activeSessionId}
            defaultPrompt={text.trim() || undefined}
          />

          <span className="composer-hint">
            {sendOnEnter ? "Enter 发送 · Shift+Enter 换行" : "⌘/Ctrl+Enter 发送"}
          </span>

          {stopping ? (
            <button className="stop-btn" disabled title="正在停止">
              <Loader2 size={13} className="spin" />
            </button>
          ) : streaming ? (
            <button
              className="stop-btn"
              onClick={() => void stop()}
              title="停止生成"
            >
              <Square size={12} fill="currentColor" />
            </button>
          ) : (
            <button
              className="send-btn"
              onClick={() => void submit()}
              disabled={!canSend}
              title="发送"
            >
              <ArrowUp size={15} />
            </button>
          )}
        </div>
      </div>

      <SessionControls />
    </div>
  );
}
