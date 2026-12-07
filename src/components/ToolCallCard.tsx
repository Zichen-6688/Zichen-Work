import { useState } from "react";
import {
  AlertCircle,
  ChevronDown,
  ChevronRight,
  FileText,
  Globe,
  Loader2,
  Pencil,
  Search,
  Trash2,
  Wand2,
  Ban,
  Check,
  Brain,
  Terminal,
} from "lucide-react";

import type { ToolCallRecord } from "../lib/types";

/** 每个工具对应的图标，便于一眼扫出执行了什么。 */
function iconFor(name: string) {
  switch (name) {
    case "read_file":
    case "write_file":
    case "edit_file":
    case "list_dir":
      return name === "edit_file" ? Pencil : FileText;
    case "delete_file":
      return Trash2;
    case "search_files":
      return Search;
    case "web_search":
      return Search;
    case "fetch_url":
      return Globe;
    case "parse_document":
      return FileText;
    case "recall_memory":
    case "remember":
      return Brain;
    case "run_command":
      return Terminal;
    default:
      return Wand2;
  }
}

function statusIcon(status: ToolCallRecord["status"]) {
  switch (status) {
    case "running":
      return <Loader2 size={13} className="spin" />;
    case "success":
      return <Check size={13} />;
    case "failed":
      return <AlertCircle size={13} />;
    case "rejected":
      return <Ban size={13} />;
    default:
      return <Loader2 size={13} />;
  }
}

/**
 * 一条工具调用的记录卡片。
 *
 * 默认折叠：工具的输出常常很长，全部展开会把对话淹没。
 * 摘要行已经给出"做了什么 + 结果如何"，需要细节时再展开。
 */
export function ToolCallCard({ call }: { call: ToolCallRecord }) {
  const [open, setOpen] = useState(false);

  const Icon = iconFor(call.name);
  const summary = summarize(call);

  return (
    <div className="tool-card" data-status={call.status}>
      <button className="tool-head" onClick={() => setOpen((v) => !v)}>
        {open ? (
          <ChevronDown size={13} className="tool-icon" />
        ) : (
          <ChevronRight size={13} className="tool-icon" />
        )}
        <Icon size={13} className="tool-icon" />
        <span className="tool-name">{call.name}</span>
        <span className="tool-summary">{summary}</span>
        <span className="tool-icon">{statusIcon(call.status)}</span>
        {call.durationMs != null && call.durationMs > 0 && (
          <span className="tool-duration">{formatDuration(call.durationMs)}</span>
        )}
      </button>

      {open && (
        <div className="tool-body">
          <div className="tool-section-label">参数</div>
          <pre className="tool-pre">{prettyJson(call.arguments)}</pre>
          {call.result && (
            <>
              <div className="tool-section-label">
                {call.status === "failed" ? "错误" : "结果"}
              </div>
              <pre className="tool-pre">{truncate(call.result, 4000)}</pre>
            </>
          )}
        </div>
      )}
    </div>
  );
}

/** 折叠状态下显示的一句话摘要。 */
function summarize(call: ToolCallRecord): string {
  // 完成后的展示文本优先——它来自后端，是面向人的描述。
  if (call.result && call.status !== "running") {
    return call.result.split("\n")[0];
  }

  try {
    const args = JSON.parse(call.arguments || "{}") as Record<string, unknown>;
    const path = typeof args.path === "string" ? args.path : null;
    const query = typeof args.query === "string" ? args.query : null;
    const pattern = typeof args.pattern === "string" ? args.pattern : null;
    const url = typeof args.url === "string" ? args.url : null;
    const command = typeof args.command === "string" ? args.command : null;

    // 命令优先于路径：run_command 也可能带 cwd，但用户想先看到执行的是什么。
    if (command) return truncate(command, 80);
    if (path) return path;
    if (query) return query;
    if (pattern) return pattern;
    if (url) return url;
  } catch {
    /* 参数不是合法 JSON 时退化为原文 */
  }

  return truncate(call.arguments, 80);
}

function prettyJson(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw || "{}"), null, 2);
  } catch {
    return raw;
  }
}

function truncate(s: string, max: number): string {
  return s.length <= max ? s : `${s.slice(0, max)}\n…（已截断）`;
}

function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}
