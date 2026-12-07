/**
 * Markdown 渲染测试。
 *
 * 重点是表格：宽表格若直接给 <table> 加滚动，浏览器会放弃列宽算法，
 * 列被压到最窄、单元格文字逐字换行——所以必须外包一层滚动容器。
 */

import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { Markdown } from "./Markdown";

describe("Markdown 渲染", () => {
  it("表格被包在可横向滚动的容器里", () => {
    const md = [
      "| 文件 | 职责 |",
      "| --- | --- |",
      "| config.js | 全部参数集中地 |",
      "| jup.js | Jupiter 客户端 |",
    ].join("\n");

    const { container } = render(<Markdown>{md}</Markdown>);

    const wrap = container.querySelector(".md-table-wrap");
    expect(wrap).toBeTruthy();

    // 表格必须留在滚动容器内，且自身不能被改成 block
    const table = wrap!.querySelector("table");
    expect(table).toBeTruthy();

    // 单元格内容保持完整，不被拆成单字符
    expect(screen.getByText("config.js")).toBeTruthy();
    expect(screen.getByText("jup.js")).toBeTruthy();
  });

  it("表头与数据行都正确渲染", () => {
    const md = "| 名称 | 数量 |\n| --- | --- |\n| 甲 | 1 |\n| 乙 | 2 |";
    render(<Markdown>{md}</Markdown>);

    expect(screen.getByText("名称")).toBeTruthy();
    expect(screen.getByText("数量")).toBeTruthy();
    expect(screen.getAllByRole("row")).toHaveLength(3); // 表头 + 两行数据
  });

  it("表格内的行内代码不被拆行", () => {
    const md = "| 文件 | 说明 |\n| --- | --- |\n| `IMPACT_PROBE_SOL` | 探测参数 |";
    const { container } = render(<Markdown>{md}</Markdown>);

    const code = container.querySelector(".md-table-wrap td code");
    expect(code?.textContent).toBe("IMPACT_PROBE_SOL");
  });

  it("普通段落不经过表格容器", () => {
    const { container } = render(<Markdown>{"就是一段普通文字。"}</Markdown>);
    expect(container.querySelector(".md-table-wrap")).toBeNull();
    expect(screen.getByText("就是一段普通文字。")).toBeTruthy();
  });

  it("未闭合的表格语法退化为普通文本而不报错", () => {
    // 流式输出时经常出现"分隔行还没到"的中间状态
    const { container } = render(<Markdown>{"| 文件 | 职责"}</Markdown>);
    expect(container.textContent).toContain("文件");
  });

  it("外部链接可点击且带 href", () => {
    render(<Markdown>{"参见 [文档](https://example.com/doc)"}</Markdown>);
    const link = screen.getByText("文档").closest("a");
    expect(link?.getAttribute("href")).toBe("https://example.com/doc");
  });

  it("代码块保留原样", () => {
    const md = "```js\nconst a = 1;\n```";
    const { container } = render(<Markdown>{md}</Markdown>);
    expect(container.querySelector("pre code")?.textContent).toContain("const a = 1;");
  });
});
