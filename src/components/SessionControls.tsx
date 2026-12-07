import { useState } from "react";
import { FolderOpen, ShieldCheck, Zap } from "lucide-react";

import * as ipc from "../lib/ipc";
import { useApp } from "../store/app";
import { MenuItem, Popover } from "./Popover";
import type { PermissionMode, WorkspaceMode } from "../lib/types";

/**
 * 输入框下方的运行环境快捷开关：工作目录与权限模式。
 *
 * 这两项决定了助手"能碰什么"和"要不要问你"，是使用中最常调整的设置，
 * 因此不该藏在设置页里——每次都要跳走会打断心流。
 * 设置页仍然保留同样的选项（那里有更完整的说明），两处状态同源。
 */
export function SessionControls() {
  const config = useApp((s) => s.config);
  const applyConfig = useApp((s) => s.applyConfig);
  const showToast = useApp((s) => s.showToast);
  const patchSession = useApp((s) => s.patchSession);
  const activeSessionId = useApp((s) => s.activeSessionId);
  const sessions = useApp((s) => s.sessions);
  const [openMenu, setOpenMenu] = useState<"workspace" | "permission" | null>(null);

  // 工作目录是**会话级**的：每个对话可以指向不同目录。
  const session = sessions.find((s) => s.id === activeSessionId);
  const workspaceRoot = session?.workspaceRoot ?? null;
  const workspaceMode: WorkspaceMode = workspaceRoot ? "workspace" : "none";

  const permission: PermissionMode = config?.permission.mode ?? "manual";

  const setWorkspace = async (_mode: WorkspaceMode, root: string | null) => {
    if (!activeSessionId) {
      showToast("info", "请先新建一个对话，再为它选择工作目录");
      return;
    }
    try {
      const updated = await ipc.setSessionWorkspace(activeSessionId, root);
      patchSession(activeSessionId, { workspaceRoot: updated.workspaceRoot });
      setOpenMenu(null);
      showToast(
        "success",
        root ? `本会话的工作目录已设为 ${root}` : "本会话已切换到沙箱模式",
      );
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const setPermission = async (mode: PermissionMode) => {
    try {
      applyConfig(await ipc.setPermission(mode, config?.permission.alwaysAllow));
      setOpenMenu(null);
      showToast(
        "info",
        mode === "auto"
          ? "已切换到完全自动：文件写入与删除将不再询问"
          : "已切换到手动批准：有副作用的操作会先问你",
      );
    } catch (e) {
      showToast("error", ipc.toAppError(e).message);
    }
  };

  const pickAndUse = async () => {
    const picked = await ipc.pickDirectory();
    if (picked) await setWorkspace("workspace", picked);
  };

  return (
    <div className="controls">
      {/* ---- 工作目录 ---- */}
      <Popover
        open={openMenu === "workspace"}
        onOpenChange={(v) => setOpenMenu(v ? "workspace" : null)}
        trigger={
          <button className="control-pill" data-active={workspaceMode === "workspace"}>
            <FolderOpen size={12} />
            <span>
              {workspaceMode === "workspace"
                ? shortenPath(workspaceRoot)
                : "无工作目录"}
            </span>
          </button>
        }
      >
        <div className="popover-title">本对话的文件访问范围</div>

        <MenuItem
          selected={workspaceMode === "none"}
          title="无工作目录"
          desc="文件操作限制在会话沙箱内，适合问答与资料检索"
          onClick={() => void setWorkspace("none", null)}
        />

        <MenuItem
          selected={workspaceMode === "workspace"}
          title="工作目录模式"
          desc="助手的读写范围被严格限制在你选择的目录内"
          onClick={() => void pickAndUse()}
          action={workspaceMode === "workspace" ? "更换目录" : undefined}
        />

        {workspaceMode === "workspace" && workspaceRoot && (
          <div className="popover-path" title={workspaceRoot}>
            {workspaceRoot}
          </div>
        )}
      </Popover>

      {/* ---- 权限 ---- */}
      <Popover
        open={openMenu === "permission"}
        onOpenChange={(v) => setOpenMenu(v ? "permission" : null)}
        trigger={
          <button
            className="control-pill"
            data-active={permission === "manual"}
            data-warn={permission === "auto"}
          >
            {permission === "manual" ? <ShieldCheck size={12} /> : <Zap size={12} />}
            <span>{permission === "manual" ? "手动批准" : "完全自动"}</span>
          </button>
        }
      >
        <div className="popover-title">操作权限（全局）</div>

        <MenuItem
          selected={permission === "manual"}
          title="手动批准"
          desc="读取与搜索自动放行；写入、修改、删除前弹窗确认"
          onClick={() => void setPermission("manual")}
        />

        <MenuItem
          selected={permission === "auto"}
          title="完全自动"
          desc="所有操作直接执行。适合批量任务与无人值守场景"
          warn
          onClick={() => void setPermission("auto")}
        />

        {permission === "auto" && (
          <div className="popover-warn">
            助手可以不经确认地修改和删除文件，请确认工作目录内没有重要数据。
          </div>
        )}
      </Popover>
    </div>
  );
}

// ==========================================================================

/** 路径太长时保留尾部的目录名——那才是用户认得的部分。 */
function shortenPath(path: string | null): string {
  if (!path) return "工作目录";
  const parts = path.split("/").filter(Boolean);
  if (parts.length <= 2) return path;
  return `…/${parts.slice(-2).join("/")}`;
}
