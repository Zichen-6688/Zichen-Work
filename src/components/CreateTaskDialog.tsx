import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";

import * as ipc from "../lib/ipc";
import { formatTime, toLocalInput } from "../lib/format";
import { useApp } from "../store/app";
import type { CronPreview, NewTask, TaskScheduleKind } from "../lib/types";

/**
 * 新建定时任务。
 *
 * 从 `TasksView` 抽出来共用：总览页新建的是"全局"任务（不绑定会话，
 * 每次执行新开一个 `[定时]` 会话），对话内的面板新建的则绑定当前会话。
 * 两者的表单完全一样，差别只有 `sessionId`。
 */
export function CreateTaskDialog({
  onClose,
  onCreated,
  sessionId,
  defaultPrompt,
}: {
  onClose: () => void;
  onCreated: () => void;
  /** 归属的会话。不传则创建不绑定会话的任务（沿用旧行为）。 */
  sessionId?: string | null;
  /** 从输入框带过来的初始指令。 */
  defaultPrompt?: string;
}) {
  const showToast = useApp((s) => s.showToast);

  const [name, setName] = useState("");
  const [prompt, setPrompt] = useState(defaultPrompt ?? "");
  const [kind, setKind] = useState<TaskScheduleKind>("interval");
  const [intervalMinutes, setIntervalMinutes] = useState(60);
  const [cronExpr, setCronExpr] = useState("0 9 * * *");
  const [runAt, setRunAt] = useState(() => {
    const d = new Date(Date.now() + 3600_000);
    return toLocalInput(d);
  });
  const [background, setBackground] = useState(true);
  const [cronPreview, setCronPreview] = useState<CronPreview | null>(null);
  const [cronError, setCronError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  // cron 表达式即时校验，避免建完才发现写错。
  useEffect(() => {
    if (kind !== "cron") return;
    const t = window.setTimeout(async () => {
      try {
        setCronPreview(await ipc.validateCron(cronExpr));
        setCronError(null);
      } catch (e) {
        setCronPreview(null);
        setCronError(ipc.toAppError(e).message);
      }
    }, 300);
    return () => window.clearTimeout(t);
  }, [cronExpr, kind]);

  const submit = async () => {
    if (!name.trim() || !prompt.trim()) {
      showToast("error", "任务名称与指令都不能为空");
      return;
    }
    if (kind === "cron" && cronError) {
      showToast("error", "cron 表达式有误，请先修正");
      return;
    }

    const payload: NewTask = {
      name: name.trim(),
      prompt: prompt.trim(),
      scheduleKind: kind,
      background,
      enabled: true,
    };

    // 绑定当前会话：执行过程与结果会直接出现在那个对话里。
    if (sessionId) payload.sessionId = sessionId;

    if (kind === "once") {
      payload.runAt = new Date(runAt).getTime();
    } else if (kind === "interval") {
      payload.intervalSecs = Math.max(10, intervalMinutes * 60);
    } else if (kind === "cron") {
      payload.cronExpr = cronExpr.trim();
    }

    setSaving(true);
    try {
      await ipc.createTask(payload);
      onCreated();
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="overlay" role="dialog" aria-modal="true" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <div className="dialog-header">
          <div className="dialog-title">新建任务</div>
        </div>

        <div className="dialog-body">
          {sessionId && (
            <div className="field">
              <div className="field-hint">
                这个任务属于<strong>本对话</strong>：执行时会使用本对话的工作目录与权限设置，
                过程和结果也会作为消息出现在这里。
              </div>
            </div>
          )}

          <div className="field">
            <div className="field-label">任务名称</div>
            <input
              className="input"
              placeholder="例如：每日行业动态汇总"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoFocus
            />
          </div>

          <div className="field">
            <div className="field-label">执行指令</div>
            <textarea
              className="textarea"
              placeholder="描述希望助手做什么。指令越具体，执行结果越稳定。"
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
            />
            <div className="field-hint">
              助手会把它当作一次完整的对话来处理，可以读写文件、联网搜索。
              写成一段自足的话——执行时不会带上当前对话的上下文。
            </div>
          </div>

          <div className="field">
            <div className="field-label">排期方式</div>
            <div className="segmented" style={{ width: "100%" }}>
              {(
                [
                  ["once", "一次性"],
                  ["interval", "固定间隔"],
                  ["cron", "cron 表达式"],
                ] as [TaskScheduleKind, string][]
              ).map(([k, label]) => (
                <button
                  key={k}
                  data-active={kind === k}
                  onClick={() => setKind(k)}
                  style={{ flex: 1 }}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {kind === "once" && (
            <div className="field">
              <div className="field-label">执行时间</div>
              <input
                className="input"
                type="datetime-local"
                value={runAt}
                onChange={(e) => setRunAt(e.target.value)}
              />
            </div>
          )}

          {kind === "interval" && (
            <div className="field">
              <div className="field-label">间隔（分钟）</div>
              <input
                className="input"
                type="number"
                min={1}
                value={intervalMinutes}
                onChange={(e) => setIntervalMinutes(Number(e.target.value) || 1)}
              />
              <div className="field-hint">
                从上次执行完成开始计时，避免机器休眠后集中补跑。
              </div>
            </div>
          )}

          {kind === "cron" && (
            <div className="field">
              <div className="field-label">cron 表达式</div>
              <input
                className="input"
                style={{ fontFamily: "var(--font-mono)" }}
                value={cronExpr}
                onChange={(e) => setCronExpr(e.target.value)}
                placeholder="0 9 * * *"
              />
              {cronError ? (
                <div className="field-hint" style={{ color: "var(--danger)" }}>
                  {cronError}
                </div>
              ) : cronPreview ? (
                <div className="field-hint">
                  {cronPreview.describe}
                  {cronPreview.nextRunAt && (
                    <> · 下次 {formatTime(cronPreview.nextRunAt)}</>
                  )}
                </div>
              ) : null}
              <div className="field-hint">
                五段格式：分 时 日 月 周。例如 <code>0 9 * * 1-5</code> 表示工作日 9 点。
              </div>
            </div>
          )}

          <div className="field-row">
            <div>
              <div className="field-label">静默执行</div>
              <div className="field-hint">
                开启后执行结果只记录在任务历史里，不弹出通知。
              </div>
            </div>
            <button
              className="switch"
              data-on={background}
              onClick={() => setBackground((v) => !v)}
            />
          </div>
        </div>

        <div className="dialog-footer">
          <button className="btn btn-ghost" onClick={onClose}>
            取消
          </button>
          <button className="btn btn-primary" onClick={() => void submit()} disabled={saving}>
            {saving && <Loader2 size={13} className="spin" />}
            创建任务
          </button>
        </div>
      </div>
    </div>
  );
}
