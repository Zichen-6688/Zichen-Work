import { useEffect, useRef } from "react";
import { Check } from "lucide-react";

/**
 * 贴着触发元素向上弹出的浮层。
 *
 * 从 `SessionControls` 里抽出来共用：那里的工作目录/权限开关与本文件
 * 之外的任务面板是同一套交互，重写一份必然会在"点击外部关闭"这类
 * 细节上产生分歧。行为一字未改。
 */
export function Popover({
  open,
  onOpenChange,
  trigger,
  children,
  className,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  trigger: React.ReactNode;
  children: React.ReactNode;
  /** 追加到 `.popover` 上的类，用于更宽或需要滚动的面板。 */
  className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);

  // 点击外部或按 Esc 关闭——这是浮层的标准预期行为。
  useEffect(() => {
    if (!open) return;

    const onPointerDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) {
        onOpenChange(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onOpenChange(false);
    };

    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, onOpenChange]);

  return (
    <div className="popover-anchor" ref={ref}>
      <div
        onClick={() => onOpenChange(!open)}
        role="button"
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpenChange(!open);
          }
        }}
      >
        {trigger}
      </div>

      {open && (
        <div className={`popover${className ? ` ${className}` : ""} animate-slide-up`}>
          {children}
        </div>
      )}
    </div>
  );
}

export function MenuItem({
  selected,
  title,
  desc,
  onClick,
  warn,
  action,
}: {
  selected: boolean;
  title: string;
  desc: string;
  onClick: () => void;
  warn?: boolean;
  action?: string;
}) {
  return (
    <button className="popover-item" data-selected={selected} onClick={onClick}>
      <span className="popover-check">
        {selected && (
          <Check size={12} color={warn ? "var(--warning)" : "var(--accent)"} />
        )}
      </span>
      <span style={{ minWidth: 0, flex: 1 }}>
        <span className="popover-item-title">
          {title}
          {action && <span className="popover-item-action">{action}</span>}
        </span>
        <span className="popover-item-desc">{desc}</span>
      </span>
    </button>
  );
}
