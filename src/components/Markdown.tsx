import { memo } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";

import { openExternal } from "../lib/open";

/**
 * Markdown 渲染。
 *
 * 用 `memo` 包一层：消息流每次追加 token 都会重渲染整个列表，
 * 而历史消息的内容是不变的——不 memo 的话长对话会明显卡顿。
 */
export const Markdown = memo(function Markdown({ children }: { children: string }) {
  return (
    <div className="md">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          // 链接一律交给系统浏览器打开——在应用内跳转会让用户
          // 失去当前工作上下文，而且 Tauri 窗口并不适合当浏览器。
          a({ href, children }) {
            return (
              <a
                href={href}
                onClick={(e) => {
                  e.preventDefault();
                  if (href) void openExternal(href);
                }}
              >
                {children}
              </a>
            );
          },
          // 图片在对话里只做提示，不实际加载：模型给出的图片链接
          // 常常失效或体积巨大，直接渲染会拖垮界面。
          img({ src, alt }) {
            return (
              <a
                href={src}
                onClick={(e) => {
                  e.preventDefault();
                  if (src) void openExternal(src);
                }}
                style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
              >
                🖼 {alt || "图片"}
              </a>
            );
          },
          // 表格外包一层滚动容器。若直接给 <table> 设 overflow，浏览器会
          // 放弃表格的列宽算法，列被压到最窄、文字逐字换行——宽表格必须
          // 保持 table 布局，让外层负责横向滚动。
          table({ children }) {
            return (
              <div className="md-table-wrap">
                <table>{children}</table>
              </div>
            );
          },
        }}
      >
        {children}
      </ReactMarkdown>
    </div>
  );
});
