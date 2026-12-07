import { AlertTriangle, ShieldQuestion } from "lucide-react";

import { useApp } from "../store/app";

/**
 * 工具调用批准弹窗。
 *
 * 手动权限模式下，写入/删除类操作会在这里请用户确认。
 * 刻意**不提供**"以后都不再问"之外的批量放行——那会让手动模式失去意义。
 */
export function ApprovalDialog() {
  const pending = useApp((s) => s.pendingApproval);
  const approve = useApp((s) => s.approve);
  const sessions = useApp((s) => s.sessions);
  const activeSessionId = useApp((s) => s.activeSessionId);

  if (!pending) return null;

  // 请求可能来自另一个正在后台输出的会话（多会话可同时生成），
  // 此时要明确告诉用户是谁在请求，否则他会以为是自己当前这轮。
  const fromOtherSession = pending.sessionId !== activeSessionId;
  const sourceTitle = sessions.find((s) => s.id === pending.sessionId)?.title;

  // 删除类操作不可恢复，给出更醒目的警示。
  const destructive = pending.name === "delete_file";
  const overwrite = pending.name === "write_file";
  // shell 命令能做的事没有边界（可以删除、可以访问工作目录之外的任意路径），
  // 按最高等级警示，并且**不提供**"本次及同类都允许"。
  //
  // 理由：批准一次 `git status` 不应该等于放行以后所有命令。想长期放行仍可以，
  // 但要去设置页的工具白名单里显式添加——那是一个需要刻意为之的动作。
  const shell = pending.name === "run_command";
  // 定时任务同理：批准一次「每天 9 点跑」不应该等于从此以后所有定时任务都免审。
  // 任务会在无人值守时自动执行，而它能调用的工具里包含 run_command——
  // 一次勾选等于交出长期、且不再受审批约束的执行权。
  const scheduled = pending.name === "create_task";
  const needsExplicitAllow = shell || scheduled;

  return (
    <div className="overlay" role="dialog" aria-modal="true">
      <div className="dialog" style={{ maxWidth: 460 }}>
        <div className="dialog-header">
          <div
            className="dialog-title"
            style={{ display: "flex", alignItems: "center", gap: 8 }}
          >
            {destructive || needsExplicitAllow ? (
              <AlertTriangle size={17} color="var(--danger)" />
            ) : (
              <ShieldQuestion size={17} color="var(--accent)" />
            )}
            需要你的授权
          </div>
          <div className="card-desc" style={{ marginTop: 6 }}>
            {shell
              ? "将执行一条 shell 命令。命令不受工作目录限制，可以读写任意路径、也可能不可撤销——请逐字确认它确实是你想运行的。"
              : scheduled
                ? "将创建一个定时任务，它会在你不在场时自动执行。请确认排期与下面这段指令都是你想要的。"
                : destructive
                  ? "这是一次删除操作，执行后无法撤销。"
                  : overwrite
                    ? "将写入文件，同名文件的原有内容会被覆盖。"
                    : "助手请求执行一次会改动数据的操作。"}
          </div>
          {fromOtherSession && sourceTitle && (
            <div
              className="badge badge-accent"
              style={{ marginTop: 8, display: "inline-flex" }}
            >
              来自会话「{sourceTitle}」
            </div>
          )}
        </div>

        <div className="dialog-body">
          <div className="field">
            <div className="field-label">操作</div>
            <div
              style={{
                padding: "10px 12px",
                background: "var(--bg-sunken)",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-subtle)",
                fontSize: 13,
              }}
            >
              {pending.preview}
            </div>
          </div>

          {pending.arguments && pending.arguments !== "{}" && (
            <div className="field" style={{ marginBottom: 0 }}>
              <div className="field-label">详细参数</div>
              <pre
                className="tool-pre"
                style={{
                  margin: 0,
                  maxHeight: 200,
                  padding: 12,
                  background: "var(--bg-sunken)",
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-subtle)",
                }}
              >
                {pretty(pending.arguments)}
              </pre>
            </div>
          )}
        </div>

        <div className="dialog-footer">
          <button className="btn btn-ghost" onClick={() => void approve(false)}>
            拒绝
          </button>
          {!needsExplicitAllow && (
            <button className="btn btn-secondary" onClick={() => void approve(true, true)}>
              本次及同类都允许
            </button>
          )}
          <button
            className={destructive || needsExplicitAllow ? "btn btn-danger" : "btn btn-primary"}
            onClick={() => void approve(true, false)}
            autoFocus
          >
            允许本次
          </button>
        </div>
      </div>
    </div>
  );
}

function pretty(raw: string): string {
  try {
    const v = JSON.parse(raw);
    // 文件内容可能极长，弹窗里只展示前 1500 字符。
    const s = JSON.stringify(v, null, 2);
    return s.length > 1500 ? `${s.slice(0, 1500)}\n…（已截断）` : s;
  } catch {
    return raw;
  }
}
