import { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  Eye,
  EyeOff,
  FolderOpen,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
} from "lucide-react";

import * as ipc from "../lib/ipc";
import { useApp } from "../store/app";
import type {
  ModelProfile,
  PermissionMode,
  RemoteModel,
  Theme,
  WorkspaceMode,
} from "../lib/types";

type Tab = "model" | "workspace" | "permission" | "search" | "memory" | "about";

export function SettingsView() {
  const [tab, setTab] = useState<Tab>("model");

  const tabs: { key: Tab; label: string }[] = [
    { key: "model", label: "模型" },
    { key: "workspace", label: "工作目录" },
    { key: "permission", label: "权限" },
    { key: "search", label: "搜索" },
    { key: "memory", label: "记忆" },
    { key: "about", label: "关于" },
  ];

  return (
    <div className="view">
      <div className="view-inner">
        <div className="view-header">
          <h1 className="view-title">设置</h1>
          <p className="view-desc">
            所有配置保存在本机，不会上传到任何服务器。
          </p>
        </div>

        <div className="segmented" style={{ marginBottom: 24, flexWrap: "wrap" }}>
          {tabs.map((t) => (
            <button
              key={t.key}
              data-active={tab === t.key}
              onClick={() => setTab(t.key)}
            >
              {t.label}
            </button>
          ))}
        </div>

        {tab === "model" && <ModelSection />}
        {tab === "workspace" && <WorkspaceSection />}
        {tab === "permission" && <PermissionSection />}
        {tab === "search" && <SearchSection />}
        {tab === "memory" && <MemorySection />}
        {tab === "about" && <AboutSection />}
      </div>
    </div>
  );
}

// ==========================================================================
// 模型
// ==========================================================================

function ModelSection() {
  const config = useApp((s) => s.config);
  const refreshConfig = useApp((s) => s.refreshConfig);
  const showToast = useApp((s) => s.showToast);

  const [editing, setEditing] = useState<Partial<ModelProfile> | null>(null);
  const [testing, setTesting] = useState(false);

  const models = config?.models ?? [];

  // 用函数式 setState 生成补丁，确保异步回调（如拉取模型列表）
  // 永远基于最新状态合并，而不是把发起请求前的旧快照整个回写。
  const update = useCallback((patch: Partial<ModelProfile>) => {
    setEditing((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  const save = async () => {
    if (!editing) return;
    try {
      await ipc.upsertModel({
        id: editing.id,
        name: editing.name ?? "",
        baseUrl: editing.baseUrl ?? "",
        apiKey: editing.apiKey ?? "",
        model: editing.model ?? "",
        temperature: editing.temperature,
        maxTokens: editing.maxTokens ?? undefined,
        supportsVision: editing.supportsVision,
        supportsTools: editing.supportsTools,
      });
      await refreshConfig();
      setEditing(null);
      showToast("success", "模型配置已保存");
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const test = async () => {
    if (!editing) return;
    setTesting(true);
    try {
      const msg = await ipc.testModel(
        editing.baseUrl ?? "",
        editing.apiKey ?? "",
        editing.model ?? "",
      );
      showToast("success", msg);
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setTesting(false);
    }
  };

  return (
    <div className="section">
      <div className="section-title">
        模型端点
        <span className="badge badge-neutral">{models.length}</span>
        <button
          className="btn btn-secondary btn-sm"
          style={{ marginLeft: "auto" }}
          onClick={() =>
            setEditing({
              name: "",
              baseUrl: "",
              apiKey: "",
              model: "",
              temperature: 0.7,
              supportsVision: false,
              supportsTools: true,
            })
          }
        >
          <Plus size={13} />
          添加
        </button>
      </div>

      <p className="card-desc" style={{ marginBottom: 16 }}>
        任何兼容 OpenAI <code>/v1/chat/completions</code> 的服务都可以接入。
        Base URL 填到 <code>/v1</code> 为止即可。
      </p>

      {models.length === 0 && !editing && (
        <div className="empty">
          <div className="empty-title">还没有配置模型</div>
          <div className="empty-desc">
            添加一个 OpenAI 兼容端点后才能开始对话。
          </div>
        </div>
      )}

      <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
        {models.map((m) => (
          <div
            key={m.id}
            className="card"
            style={{
              display: "flex",
              alignItems: "center",
              gap: 12,
              padding: "12px 16px",
              borderColor:
                config?.activeModel === m.id ? "var(--accent)" : undefined,
            }}
          >
            <div style={{ flex: 1, minWidth: 0 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <strong style={{ fontSize: 13 }}>{m.name || m.model}</strong>
                {config?.activeModel === m.id && (
                  <span className="badge badge-accent">当前</span>
                )}
                {m.supportsVision && <span className="badge badge-neutral">视觉</span>}
                {!m.supportsTools && (
                  <span className="badge badge-warning">无工具调用</span>
                )}
              </div>
              <div className="card-desc truncate" style={{ marginTop: 2 }}>
                {m.baseUrl} · {m.model}
              </div>
            </div>

            {config?.activeModel !== m.id && (
              <button
                className="btn btn-ghost btn-sm"
                onClick={async () => {
                  try {
                    await ipc.setActiveModel(m.id);
                    await refreshConfig();
                  } catch (e) {
                    showToast("error", ipc.toAppError(e).message);
                  }
                }}
              >
                设为当前
              </button>
            )}

            <button className="btn btn-icon" title="编辑" onClick={() => setEditing(m)}>
              <Pencil size={13} />
            </button>
            <button
              className="btn btn-icon"
              title="删除"
              onClick={async () => {
                try {
                  await ipc.deleteModel(m.id);
                  await refreshConfig();
                } catch (e) {
                  showToast("error", ipc.toAppError(e).message);
                }
              }}
            >
              <Trash2 size={13} />
            </button>
          </div>
        ))}
      </div>

      {editing && (
        <div className="card" style={{ marginTop: 16 }}>
          <div className="card-title">{editing.id ? "编辑模型" : "添加模型"}</div>

          <ModelForm editing={editing} update={update} />

          <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
            <button className="btn btn-primary" onClick={() => void save()}>
              保存
            </button>
            <button
              className="btn btn-secondary"
              onClick={() => void test()}
              disabled={testing || !editing.baseUrl || !editing.model}
            >
              {testing ? <Loader2 size={13} className="spin" /> : null}
              测试连接
            </button>
            <button className="btn btn-ghost" onClick={() => setEditing(null)}>
              取消
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function ModelForm({
  editing,
  update,
}: {
  editing: Partial<ModelProfile>;
  /** 函数式更新：必须走这里改状态，不能自行拼一个新对象回写。 */
  update: (patch: Partial<ModelProfile>) => void;
}) {
  const [showKey, setShowKey] = useState(false);
  const [models, setModels] = useState<RemoteModel[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [manual, setManual] = useState(false);

  // 拉取是异步的，等它返回时用户可能已继续输入。
  // 用 ref 读"当前选中的模型"，既避免拿到过期值，也让 fetchModels
  // 不必依赖 editing.model——否则每次选中模型都会触发一次多余的重拉。
  const latest = useRef(editing);
  latest.current = editing;

  const baseUrl = (editing.baseUrl ?? "").trim();
  const apiKey = editing.apiKey ?? "";

  const fetchModels = useCallback(
    async (url: string, key: string) => {
      if (!url) {
        setModels(null);
        setError(null);
        return;
      }
      setLoading(true);
      setError(null);
      try {
        const list = await ipc.listRemoteModels(url, key);
        setModels(list);
        setManual(false);

        const current = latest.current.model;
        if (list.length === 1) {
          // 只解析出一个模型时直接选中，省一次点击。
          update({ model: list[0].id });
        } else if (!current || !list.some((m) => m.id === current)) {
          // 当前选中的模型不在新列表里（换了端点），清掉避免保存出不一致的配置。
          update({ model: "" });
        }
      } catch (e) {
        setModels(null);
        setError(ipc.toAppError(e).message);
        // 拉取失败不代表端点不可用（有些服务不开放 /models），
        // 自动切到手动输入，不打断用户。
        setManual(true);
      } finally {
        setLoading(false);
      }
    },
    [update],
  );

  // 输入停止 700ms 后自动拉取；避免每敲一个字符就发一次请求。
  useEffect(() => {
    if (manual) return;
    if (!baseUrl) {
      setModels(null);
      setError(null);
      return;
    }
    const t = window.setTimeout(() => {
      void fetchModels(baseUrl, apiKey);
    }, 700);
    return () => window.clearTimeout(t);
  }, [baseUrl, apiKey, manual, fetchModels]);

  const selected = models?.find((m) => m.id === editing.model);

  return (
    <div style={{ marginTop: 12 }}>
      <div className="field">
        <div className="field-label">Base URL</div>
        <input
          className="input"
          placeholder="https://api.deepseek.com/v1"
          value={editing.baseUrl ?? ""}
          onChange={(e) => update({ baseUrl: e.target.value })}
          autoFocus
        />
        <div className="field-hint">
          指向兼容服务的根地址，结尾的 <code>/v1</code> 要保留。
        </div>
      </div>

      <div className="field">
        <div className="field-label">API Key</div>
        <div style={{ position: "relative" }}>
          <input
            className="input"
            type={showKey ? "text" : "password"}
            placeholder="sk-..."
            value={apiKey}
            onChange={(e) => update({ apiKey: e.target.value })}
            style={{ paddingRight: 36 }}
          />
          <button
            className="btn btn-icon"
            style={{ position: "absolute", right: 4, top: 3, width: 26, height: 26 }}
            onClick={() => setShowKey((v) => !v)}
            type="button"
          >
            {showKey ? <EyeOff size={13} /> : <Eye size={13} />}
          </button>
        </div>
        <div className="field-hint">仅保存在本机配置文件中，不会上传。</div>
      </div>

      <div className="field">
        <div
          className="field-label"
          style={{ display: "flex", alignItems: "center", gap: 8 }}
        >
          模型
          {loading && (
            <>
              <Loader2 size={12} className="spin" />
              <span style={{ color: "var(--text-tertiary)", fontWeight: 400 }}>
                正在获取可用模型…
              </span>
            </>
          )}
          {models && !loading && !manual && (
            <span className="badge badge-success">
              已获取 {models.length} 个
            </span>
          )}
          <button
            className="btn btn-ghost btn-sm"
            style={{ marginLeft: "auto" }}
            onClick={() => void fetchModels(baseUrl, apiKey)}
            disabled={loading || !baseUrl}
            type="button"
          >
            <RefreshCw size={11} />
            重新获取
          </button>
          {models && !manual && (
            <button
              className="btn btn-ghost btn-sm"
              onClick={() => setManual(true)}
              type="button"
            >
              <Pencil size={11} />
              手动输入
            </button>
          )}
        </div>

        {manual || !models ? (
          <input
            className="input"
            placeholder="deepseek-chat"
            value={editing.model ?? ""}
            onChange={(e) => update({ model: e.target.value })}
          />
        ) : (
          <select
            className="select"
            value={editing.model ?? ""}
            onChange={(e) => update({ model: e.target.value })}
          >
            <option value="">请选择模型…</option>
            {models.map((m) => (
              <option key={m.id} value={m.id}>
                {m.id}
                {m.contextLength ? `（${formatContext(m.contextLength)}）` : ""}
              </option>
            ))}
          </select>
        )}

        {error && (
          <div className="field-hint" style={{ color: "var(--warning)" }}>
            {error}
          </div>
        )}
        {!error && !models && !loading && (
          <div className="field-hint">
            填好上面的地址与密钥后会自动获取该端点的可用模型列表。
          </div>
        )}
        {selected?.contextLength && (
          <div className="field-hint">
            上下文长度约 {formatContext(selected.contextLength)} token。
          </div>
        )}
      </div>

      <div className="field">
        <div className="field-label">显示名称</div>
        <input
          className="input"
          placeholder="留空则使用模型名称"
          value={editing.name ?? ""}
          onChange={(e) => update({ name: e.target.value })}
        />
      </div>

      <div style={{ display: "flex", gap: 16 }}>
        <div className="field" style={{ flex: 1 }}>
          <div className="field-label">Temperature</div>
          <input
            className="input"
            type="number"
            min={0}
            max={2}
            step={0.1}
            value={editing.temperature ?? 0.7}
            onChange={(e) => update({ temperature: Number(e.target.value) })}
          />
        </div>
        <div className="field" style={{ flex: 1 }}>
          <div className="field-label">最大输出 token</div>
          <input
            className="input"
            type="number"
            placeholder="留空用服务端默认"
            value={editing.maxTokens ?? ""}
            onChange={(e) =>
              update({ maxTokens: e.target.value ? Number(e.target.value) : null })
            }
          />
        </div>
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">支持图片输入</div>
          <div className="field-hint">开启后可把图片作为视觉输入发给模型。</div>
        </div>
        <button
          className="switch"
          data-on={editing.supportsVision ?? false}
          onClick={() => update({ supportsVision: !editing.supportsVision })}
          type="button"
        />
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">支持工具调用</div>
          <div className="field-hint">
            关闭后模型无法读写文件或联网，只能纯文本对话。
          </div>
        </div>
        <button
          className="switch"
          data-on={editing.supportsTools ?? true}
          onClick={() => update({ supportsTools: !editing.supportsTools })}
          type="button"
        />
      </div>
    </div>
  );
}

/** 把 token 数格式化成人能一眼读懂的量级。 */
function formatContext(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(0)}M`;
  if (n >= 1000) return `${Math.round(n / 1000)}K`;
  return String(n);
}

// ==========================================================================
// 工作目录
// ==========================================================================

function WorkspaceSection() {
  const config = useApp((s) => s.config);
  const applyConfig = useApp((s) => s.applyConfig);
  const showToast = useApp((s) => s.showToast);

  const mode = config?.workspace.mode ?? "none";
  const root = config?.workspace.root ?? null;

  const update = async (nextMode: WorkspaceMode, nextRoot: string | null) => {
    try {
      applyConfig(await ipc.setWorkspace(nextMode, nextRoot));
      showToast("success", "工作目录设置已更新");
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  return (
    <div className="section">
      <div className="section-title">新会话的默认工作目录</div>

      <p className="card-desc" style={{ marginBottom: 16 }}>
        工作目录是<strong>会话级</strong>的——每个对话可以各自指向不同目录，
        在输入框下方随时切换。这里设置的是<strong>新建对话时</strong>使用的默认值，
        不影响已有对话。
      </p>

      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <button
          className="card"
          style={{
            textAlign: "left",
            borderColor: mode === "workspace" ? "var(--accent)" : undefined,
          }}
          onClick={async () => {
            if (mode === "workspace") return;
            const picked = await ipc.pickDirectory();
            if (!picked) return;
            await update("workspace", picked);
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <FolderOpen size={15} />
            <span className="card-title" style={{ margin: 0 }}>
              工作目录模式
            </span>
            {mode === "workspace" && <Check size={14} color="var(--accent)" />}
          </div>
          <div className="card-desc" style={{ marginTop: 6 }}>
            选择一个目录，助手可以读写其中的文件。所有文件操作都被严格限制
            在该目录内，不会越界访问其他位置。
          </div>
          {mode === "workspace" && root && (
            <code
              style={{
                display: "block",
                marginTop: 8,
                fontSize: 11,
                color: "var(--text-secondary)",
                fontFamily: "var(--font-mono)",
              }}
            >
              {root}
            </code>
          )}
        </button>

        <button
          className="card"
          style={{
            textAlign: "left",
            borderColor: mode === "none" ? "var(--accent)" : undefined,
          }}
          onClick={() => void update("none", null)}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span className="card-title" style={{ margin: 0 }}>
              无工作目录模式
            </span>
            {mode === "none" && <Check size={14} color="var(--accent)" />}
          </div>
          <div className="card-desc" style={{ marginTop: 6 }}>
            不绑定任何目录。助手仍然可以读写文件，但只能在自己的会话沙箱内
            操作——适合只做问答、搜索和文档解析的场景。
          </div>
        </button>
      </div>

      {mode === "workspace" && root && (
        <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
          <button
            className="btn btn-secondary"
            onClick={async () => {
              const picked = await ipc.pickDirectory();
              if (picked) await update("workspace", picked);
            }}
          >
            更换目录
          </button>
          <button className="btn btn-ghost" onClick={() => void ipc.revealPath(root)}>
            在访达中打开
          </button>
        </div>
      )}

      <div className="field-row" style={{ marginTop: 24 }}>
        <div>
          <div className="field-label">单次读取上限</div>
          <div className="field-hint">
            超过该大小（KB）的文件会被拒绝读取，避免把大文件塞进上下文。
          </div>
        </div>
        <input
          className="input"
          style={{ width: 100 }}
          type="number"
          value={Math.round((config?.workspace.maxReadBytes ?? 262144) / 1024)}
          onChange={async (e) => {
            const kb = Math.max(1, Number(e.target.value) || 256);
            if (!config) return;
            const next = {
              ...config,
              workspace: { ...config.workspace, maxReadBytes: kb * 1024 },
            };
            try {
              const saved = await ipc.setWorkspace(next.workspace.mode, next.workspace.root);
              applyConfig({ ...saved, workspace: { ...saved.workspace, maxReadBytes: kb * 1024 } });
            } catch (err) {
              showToast("error", ipc.toAppError(err).message);
            }
          }}
        />
      </div>
    </div>
  );
}

// ==========================================================================
// 权限
// ==========================================================================

function PermissionSection() {
  const config = useApp((s) => s.config);
  const applyConfig = useApp((s) => s.applyConfig);
  const showToast = useApp((s) => s.showToast);
  const [tools, setTools] = useState<string[]>([]);

  useEffect(() => {
    void ipc.listToolNames().then(setTools).catch(() => setTools([]));
  }, []);

  const mode: PermissionMode = config?.permission.mode ?? "manual";
  const alwaysAllow = config?.permission.alwaysAllow ?? [];

  const setMode = async (m: PermissionMode) => {
    try {
      applyConfig(await ipc.setPermission(m, alwaysAllow));
      showToast("success", m === "auto" ? "已切换到完全自动" : "已切换到手动批准");
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const toggle = async (tool: string) => {
    const next = alwaysAllow.includes(tool)
      ? alwaysAllow.filter((t) => t !== tool)
      : [...alwaysAllow, tool];
    try {
      applyConfig(await ipc.setPermission(mode, next));
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  return (
    <div className="section">
      <div className="section-title">权限模式</div>

      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <button
          className="card"
          style={{
            textAlign: "left",
            borderColor: mode === "auto" ? "var(--accent)" : undefined,
          }}
          onClick={() => void setMode("auto")}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span className="card-title" style={{ margin: 0 }}>
              完全自动
            </span>
            {mode === "auto" && <Check size={14} color="var(--accent)" />}
          </div>
          <div className="card-desc" style={{ marginTop: 6 }}>
            所有工具调用直接执行，过程中不会打断。适合处理大批量文件或在
            无人值守的定时任务里使用。
          </div>
          <div
            className="card-desc"
            style={{ marginTop: 8, color: "var(--warning)" }}
          >
            ⚠ 助手可以不经确认地写入和删除工作目录内的文件。
          </div>
        </button>

        <button
          className="card"
          style={{
            textAlign: "left",
            borderColor: mode === "manual" ? "var(--accent)" : undefined,
          }}
          onClick={() => void setMode("manual")}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span className="card-title" style={{ margin: 0 }}>
              手动批准
            </span>
            {mode === "manual" && <Check size={14} color="var(--accent)" />}
          </div>
          <div className="card-desc" style={{ marginTop: 6 }}>
            读取、搜索这类无副作用的操作自动放行；写入、修改、删除文件前会
            弹出确认框，由你逐条决定。
          </div>
        </button>
      </div>

      {mode === "manual" && tools.length > 0 && (
        <>
          <div className="section-title" style={{ marginTop: 28 }}>
            免确认白名单
          </div>
          <p className="card-desc" style={{ marginBottom: 12 }}>
            勾选后，这些工具在手动模式下也不再询问。
          </p>
          <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
            {tools.map((t) => {
              const on = alwaysAllow.includes(t);
              return (
                <button
                  key={t}
                  className={`btn btn-sm ${on ? "btn-primary" : "btn-secondary"}`}
                  onClick={() => void toggle(t)}
                >
                  {on && <Check size={11} />}
                  <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>{t}</span>
                </button>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}

// ==========================================================================
// 搜索
// ==========================================================================

function SearchSection() {
  const config = useApp((s) => s.config);
  const applyConfig = useApp((s) => s.applyConfig);
  const showToast = useApp((s) => s.showToast);

  if (!config) return null;
  const s = config.search;

  const update = async (patch: Partial<typeof s>) => {
    try {
      applyConfig(await ipc.setSearchConfig({ ...s, ...patch }));
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  return (
    <div className="section">
      <div className="section-title">网络搜索与网页抓取</div>

      <div className="field-row">
        <div>
          <div className="field-label">搜索结果条数</div>
          <div className="field-hint">每次 web_search 返回的最大结果数。</div>
        </div>
        <input
          className="input"
          style={{ width: 88 }}
          type="number"
          min={1}
          max={20}
          value={s.maxResults}
          onChange={(e) => void update({ maxResults: Number(e.target.value) })}
        />
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">网页正文上限（字符）</div>
          <div className="field-hint">
            抓取到的正文超过此长度会被截断，避免单个网页占满上下文。
          </div>
        </div>
        <input
          className="input"
          style={{ width: 100 }}
          type="number"
          min={2000}
          step={1000}
          value={s.maxPageChars}
          onChange={(e) => void update({ maxPageChars: Number(e.target.value) })}
        />
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">抓取超时（秒）</div>
        </div>
        <input
          className="input"
          style={{ width: 88 }}
          type="number"
          min={5}
          max={120}
          value={s.timeoutSecs}
          onChange={(e) => void update({ timeoutSecs: Number(e.target.value) })}
        />
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">HTML 转 Markdown</div>
          <div className="field-hint">
            开启后，抓到的网页会先提取正文再转成 Markdown 格式塞入上下文，
            比原始 HTML 省下大量 token。
          </div>
        </div>
        <button
          className="switch"
          data-on={s.htmlToMarkdown}
          onClick={() => void update({ htmlToMarkdown: !s.htmlToMarkdown })}
        />
      </div>
    </div>
  );
}

// ==========================================================================
// 记忆
// ==========================================================================

function MemorySection() {
  const config = useApp((s) => s.config);
  const applyConfig = useApp((s) => s.applyConfig);
  const showToast = useApp((s) => s.showToast);

  if (!config) return null;
  const m = config.memory;

  const update = async (patch: Partial<typeof m>) => {
    const next = { ...m, ...patch };
    try {
      applyConfig(
        await ipc.setMemoryConfig(next.enabled, next.maxTokens, next.autoLearn),
      );
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  return (
    <div className="section">
      <div className="section-title">永久记忆层</div>

      <div className="field-row">
        <div>
          <div className="field-label">启用记忆层</div>
          <div className="field-hint">
            开启后，助手会跨会话记住你的偏好与项目背景，并在每轮对话中自动注入。
          </div>
        </div>
        <button
          className="switch"
          data-on={m.enabled}
          onClick={() => void update({ enabled: !m.enabled })}
        />
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">自动学习</div>
          <div className="field-hint">
            每轮任务结束后，用一次独立的模型调用反思并沉淀值得长期保留的信息。
          </div>
        </div>
        <button
          className="switch"
          data-on={m.autoLearn}
          onClick={() => void update({ autoLearn: !m.autoLearn })}
        />
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">容量上限（token）</div>
          <div className="field-hint">
            硬上限 3000。超出后系统会按「重要度 × 使用频次 × 新近度」淘汰
            价值最低的旧记忆——这是保证记忆不会无限膨胀的关键。
          </div>
        </div>
        <input
          className="input"
          style={{ width: 100 }}
          type="number"
          min={500}
          max={3000}
          step={100}
          value={m.maxTokens}
          onChange={(e) => void update({ maxTokens: Number(e.target.value) })}
        />
      </div>
    </div>
  );
}

// ==========================================================================
// 关于
// ==========================================================================

function AboutSection() {
  const [info, setInfo] = useState<{ version: string; dataDir: string; dbPath: string } | null>(
    null,
  );
  const [theme, setTheme] = useState<Theme>("dark");
  const config = useApp((s) => s.config);
  const applyConfig = useApp((s) => s.applyConfig);

  useEffect(() => {
    void ipc.appInfo().then(setInfo).catch(() => setInfo(null));
  }, []);

  useEffect(() => {
    if (config) setTheme(config.ui.theme);
  }, [config]);

  return (
    <div className="section">
      <div className="section-title">外观</div>
      <div className="field-row">
        <div>
          <div className="field-label">主题</div>
          <div className="field-hint">暗色为主题色，也提供浅色与跟随系统。</div>
        </div>
        <div className="segmented">
          {(["dark", "light", "system"] as Theme[]).map((t) => (
            <button
              key={t}
              data-active={theme === t}
              onClick={async () => {
                setTheme(t);
                try {
                  applyConfig(await ipc.setTheme(t));
                } catch {
                  /* 主题切换失败无伤大雅 */
                }
              }}
            >
              {t === "dark" ? "暗色" : t === "light" ? "浅色" : "跟随系统"}
            </button>
          ))}
        </div>
      </div>

      <div className="field-row">
        <div>
          <div className="field-label">Enter 发送</div>
          <div className="field-hint">
            关闭后改用 ⌘/Ctrl + Enter 发送，Enter 用于换行。
          </div>
        </div>
        <button
          className="switch"
          data-on={config?.ui.sendOnEnter ?? true}
          onClick={async () => {
            if (!config) return;
            try {
              applyConfig(
                await ipc.setUiConfig({
                  ...config.ui,
                  sendOnEnter: !config.ui.sendOnEnter,
                }),
              );
            } catch {
              /* 忽略 */
            }
          }}
        />
      </div>

      <div className="section-title" style={{ marginTop: 28 }}>
        数据位置
      </div>
      {info && (
        <div className="card" style={{ fontSize: 12 }}>
          <div style={{ marginBottom: 8 }}>
            <div className="field-label" style={{ marginBottom: 4, fontSize: 11 }}>
              数据目录
            </div>
            <code style={{ fontFamily: "var(--font-mono)", wordBreak: "break-all" }}>
              {info.dataDir}
            </code>
          </div>
          <div style={{ marginBottom: 12 }}>
            <div className="field-label" style={{ marginBottom: 4, fontSize: 11 }}>
              数据库
            </div>
            <code style={{ fontFamily: "var(--font-mono)", wordBreak: "break-all" }}>
              {info.dbPath}
            </code>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button className="btn btn-secondary btn-sm" onClick={() => void ipc.revealPath(info.dataDir)}>
              在访达中打开
            </button>
          </div>
        </div>
      )}

      <div className="card-desc" style={{ marginTop: 16 }}>
        Zichen Work v{info?.version ?? "0.1.0"} · 所有数据仅保存在本机
      </div>
    </div>
  );
}
