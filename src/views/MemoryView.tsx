import { useCallback, useEffect, useState } from "react";
import { Brain, Eye, Pencil, Plus, RefreshCw, Trash2, X } from "lucide-react";

import * as ipc from "../lib/ipc";
import { useApp } from "../store/app";
import type { Memory, MemoryKind, MemoryUsage } from "../lib/types";

const KIND_LABEL: Record<MemoryKind, string> = {
  preference: "偏好",
  fact: "事实",
  procedure: "流程",
  lesson: "经验",
};

const KIND_ORDER: MemoryKind[] = ["preference", "fact", "procedure", "lesson"];

export function MemoryView() {
  const showToast = useApp((s) => s.showToast);

  const [memories, setMemories] = useState<Memory[]>([]);
  const [usage, setUsage] = useState<MemoryUsage | null>(null);
  const [loading, setLoading] = useState(true);
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<Memory | null>(null);
  const [previewing, setPreviewing] = useState(false);
  const [preview, setPreview] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const [list, u] = await Promise.all([ipc.listMemories(), ipc.memoryUsage()]);
      setMemories(list);
      setUsage(u);
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setLoading(false);
    }
  }, [showToast]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const remove = async (m: Memory) => {
    try {
      await ipc.deleteMemory(m.id);
      await refresh();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const showPreview = async () => {
    setPreviewing(true);
    try {
      setPreview(await ipc.previewMemoryPrompt());
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setPreviewing(false);
    }
  };

  const percent = usage ? Math.min(100, (usage.usedTokens / usage.maxTokens) * 100) : 0;
  const grouped = KIND_ORDER.map((k) => ({
    kind: k,
    items: memories.filter((m) => m.kind === k),
  })).filter((g) => g.items.length > 0);

  return (
    <div className="view">
      <div className="view-inner">
        <div className="view-header">
          <h1 className="view-title">记忆</h1>
          <p className="view-desc">
            助手跨会话保留的长期信息。容量上限 3000 token，超出后会自动淘汰
            价值最低的条目——你可以随时手动增删改，改完立即生效。
          </p>
        </div>

        {/* 用量条 */}
        {usage && (
          <div className="card" style={{ marginBottom: 24 }}>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                marginBottom: 8,
              }}
            >
              <span className="card-title" style={{ margin: 0, fontSize: 13 }}>
                容量占用
              </span>
              <span style={{ fontSize: 12, color: "var(--text-tertiary)" }}>
                {usage.usedTokens} / {usage.maxTokens} token
                {memories.length > 0 && ` · ${memories.length} 条`}
              </span>
            </div>
            <div
              style={{
                height: 5,
                borderRadius: 3,
                background: "var(--bg-sunken)",
                overflow: "hidden",
              }}
            >
              <div
                style={{
                  height: "100%",
                  width: `${percent}%`,
                  background:
                    percent > 85 ? "var(--warning)" : "var(--accent-gradient)",
                  transition: "width var(--duration-slow) var(--ease-out)",
                }}
              />
            </div>
            {percent > 85 && (
              <div
                className="field-hint"
                style={{ marginTop: 8, color: "var(--warning)" }}
              >
                容量接近上限，新记忆会挤掉评分最低的旧条目。
              </div>
            )}
          </div>
        )}

        <div className="section-title">
          全部记忆
          <div style={{ marginLeft: "auto", display: "flex", gap: 8 }}>
            <button className="btn btn-ghost btn-sm" onClick={() => void showPreview()}>
              <Eye size={12} />
              {previewing ? "生成中…" : "预览注入内容"}
            </button>
            <button className="btn btn-ghost btn-sm" onClick={() => void refresh()}>
              <RefreshCw size={12} />
              刷新
            </button>
            <button className="btn btn-primary btn-sm" onClick={() => setAdding(true)}>
              <Plus size={13} />
              手动添加
            </button>
          </div>
        </div>

        {preview !== null && (
          <div className="card" style={{ marginBottom: 16, background: "var(--bg-sunken)" }}>
            <div
              style={{ display: "flex", alignItems: "center", marginBottom: 8 }}
            >
              <span className="card-title" style={{ margin: 0, fontSize: 12 }}>
                实际注入给模型的内容
              </span>
              <button
                className="btn btn-icon"
                style={{ marginLeft: "auto" }}
                onClick={() => setPreview(null)}
              >
                <X size={13} />
              </button>
            </div>
            <pre
              style={{
                margin: 0,
                fontSize: 12,
                lineHeight: 1.6,
                color: "var(--text-secondary)",
                whiteSpace: "pre-wrap",
                fontFamily: "var(--font-mono)",
                maxHeight: 320,
                overflowY: "auto",
              }}
            >
              {preview}
            </pre>
          </div>
        )}

        {loading && (
          <div className="card-desc" style={{ textAlign: "center", padding: 24 }}>
            加载中…
          </div>
        )}

        {!loading && memories.length === 0 && (
          <div className="empty">
            <Brain size={28} className="empty-icon" />
            <div className="empty-title">记忆层还是空的</div>
            <div className="empty-desc">
              完成几次对话后，助手会自动沉淀你的偏好与项目背景。
              你也可以点「手动添加」直接写入一条。
            </div>
          </div>
        )}

        {grouped.map(({ kind, items }) => (
          <div key={kind} style={{ marginBottom: 24 }}>
            <div className="session-group-label" style={{ padding: "0 0 8px" }}>
              {KIND_LABEL[kind]} · {items.length}
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {items.map((m) => (
                <div
                  key={m.id}
                  className="card"
                  style={{ padding: "10px 14px", display: "flex", gap: 10, alignItems: "flex-start" }}
                >
                  <div style={{ flex: 1, minWidth: 0 }}>
                    <div style={{ fontSize: 13, lineHeight: 1.6 }}>{m.content}</div>
                    <div
                      style={{
                        display: "flex",
                        gap: 10,
                        marginTop: 5,
                        fontSize: 11,
                        color: "var(--text-disabled)",
                      }}
                    >
                      <span>重要度 {"★".repeat(m.importance)}</span>
                      {m.useCount > 0 && <span>被召回 {m.useCount} 次</span>}
                      <span>{formatDate(m.updatedAt)}</span>
                    </div>
                  </div>
                  <button
                    className="btn btn-icon"
                    onClick={() => setEditing(m)}
                    title="编辑"
                  >
                    <Pencil size={13} />
                  </button>
                  <button
                    className="btn btn-icon"
                    onClick={() => void remove(m)}
                    title="删除"
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        ))}
      </div>

      {(adding || editing) && (
        <MemoryDialog
          memory={editing}
          onClose={() => {
            setAdding(false);
            setEditing(null);
          }}
          onSaved={async () => {
            setAdding(false);
            setEditing(null);
            await refresh();
            showToast("success", "已保存");
          }}
        />
      )}
    </div>
  );
}

function MemoryDialog({
  memory,
  onClose,
  onSaved,
}: {
  memory: Memory | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const showToast = useApp((s) => s.showToast);
  const [content, setContent] = useState(memory?.content ?? "");
  const [kind, setKind] = useState<MemoryKind>(memory?.kind ?? "fact");
  const [importance, setImportance] = useState(memory?.importance ?? 3);
  const [saving, setSaving] = useState(false);

  const submit = async () => {
    if (!content.trim()) {
      showToast("error", "内容不能为空");
      return;
    }
    setSaving(true);
    try {
      if (memory) {
        await ipc.updateMemory(memory.id, content.trim(), importance);
      } else {
        await ipc.addMemory(content.trim(), kind, importance);
      }
      onSaved();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="overlay" role="dialog" aria-modal="true" onClick={onClose}>
      <div className="dialog" style={{ maxWidth: 460 }} onClick={(e) => e.stopPropagation()}>
        <div className="dialog-header">
          <div className="dialog-title">{memory ? "编辑记忆" : "添加记忆"}</div>
        </div>

        <div className="dialog-body">
          <div className="field">
            <div className="field-label">内容</div>
            <textarea
              className="textarea"
              placeholder="一句话事实，例如：用户偏好用中文回复，代码示例用 Rust。"
              value={content}
              onChange={(e) => setContent(e.target.value)}
              autoFocus
            />
            <div className="field-hint">
              记忆层容量有限，请尽量精炼。单条超过 300 token 会被拒绝。
            </div>
          </div>

          {!memory && (
            <div className="field">
              <div className="field-label">类别</div>
              <div className="segmented" style={{ width: "100%" }}>
                {KIND_ORDER.map((k) => (
                  <button
                    key={k}
                    data-active={kind === k}
                    onClick={() => setKind(k)}
                    style={{ flex: 1 }}
                  >
                    {KIND_LABEL[k]}
                  </button>
                ))}
              </div>
            </div>
          )}

          <div className="field" style={{ marginBottom: 0 }}>
            <div className="field-label">重要度：{importance}</div>
            <input
              type="range"
              min={1}
              max={5}
              value={importance}
              onChange={(e) => setImportance(Number(e.target.value))}
              style={{ width: "100%", accentColor: "var(--accent)" }}
            />
            <div className="field-hint">
              重要度决定记忆在容量超限时的留存优先级。
            </div>
          </div>
        </div>

        <div className="dialog-footer">
          <button className="btn btn-ghost" onClick={onClose}>
            取消
          </button>
          <button className="btn btn-primary" onClick={() => void submit()} disabled={saving}>
            保存
          </button>
        </div>
      </div>
    </div>
  );
}

function formatDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
}
