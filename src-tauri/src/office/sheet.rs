//! Excel 工作簿解析。
//!
//! 用 `calamine` 读取（它同时支持 xlsx / xlsm / xls / ods）。
//! 输出为 Markdown 表格，让模型能直接理解行列关系。

use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};

use super::ExtractedDoc;
use crate::error::{AppError, AppResult};

/// 超过这个列数就不再用 Markdown 表格（对齐会变得毫无可读性），
/// 改用制表符分隔，信息密度更高。
const MAX_TABLE_COLS: usize = 12;

/// 单元格数超过此值就只取前若干行，避免把整张百万行表读进内存。
const MAX_ROWS_PER_SHEET: usize = 2000;

pub fn extract(path: &Path, name: &str, _ext: &str) -> AppResult<ExtractedDoc> {
    let mut workbook = open_workbook_auto(path).map_err(|e| {
        AppError::Parse(format!(
            "{name} 无法作为表格打开: {e}（旧版 .xls 请先另存为 .xlsx）"
        ))
    })?;

    let sheet_names = workbook.sheet_names().to_vec();
    if sheet_names.is_empty() {
        return Err(AppError::Parse(format!("{name} 中没有工作表")));
    }

    let mut sections: Vec<String> = Vec::new();
    let mut truncated_sheets: Vec<String> = Vec::new();

    for sheet in &sheet_names {
        let Ok(range) = workbook.worksheet_range(sheet) else {
            continue;
        };
        if range.is_empty() {
            continue;
        }

        let (rows, cols) = (range.height(), range.width());
        let rendered = render_range(&range);
        if rendered.trim().is_empty() {
            continue;
        }

        let mut section = format!("### 工作表：{sheet}（{rows} 行 × {cols} 列）\n\n{rendered}");

        if rows > MAX_ROWS_PER_SHEET {
            truncated_sheets.push(sheet.clone());
            section.push_str(&format!(
                "\n\n> 该表共 {rows} 行，仅显示前 {MAX_ROWS_PER_SHEET} 行。"
            ));
        }

        sections.push(section);
    }

    if sections.is_empty() {
        return Ok(ExtractedDoc {
            name: name.to_string(),
            kind: "xlsx".into(),
            text: String::new(),
            truncated: false,
            note: Some("工作簿中没有可提取的数据".into()),
        });
    }

    let note = if truncated_sheets.is_empty() {
        None
    } else {
        Some(format!(
            "以下工作表因行数过多被截断: {}",
            truncated_sheets.join(", ")
        ))
    };

    Ok(ExtractedDoc {
        name: name.to_string(),
        kind: "xlsx".into(),
        text: sections.join("\n\n"),
        truncated: !truncated_sheets.is_empty(),
        note,
    })
}

fn render_range(range: &calamine::Range<Data>) -> String {
    let cols = range.width();
    let rows: Vec<Vec<String>> = range
        .rows()
        .take(MAX_ROWS_PER_SHEET)
        .map(|r| r.iter().map(cell_to_string).collect())
        .collect();

    if rows.is_empty() {
        return String::new();
    }

    if cols > MAX_TABLE_COLS {
        return render_tsv(&rows);
    }

    render_markdown_table(&rows, cols)
}

/// Markdown 表格。首行视作表头——电子表格绝大多数情况确实如此。
fn render_markdown_table(rows: &[Vec<String>], cols: usize) -> String {
    let mut out = String::new();

    let escape = |s: &str| s.replace('|', "\\|").replace('\n', " ");

    let header = &rows[0];
    out.push_str("| ");
    for i in 0..cols {
        let cell = header.get(i).map(String::as_str).unwrap_or("");
        // 空表头会让 Markdown 表格渲染异常，用占位符撑住。
        let cell = if cell.trim().is_empty() {
            format!("列{}", i + 1)
        } else {
            escape(cell)
        };
        out.push_str(&cell);
        out.push_str(" | ");
    }
    out.push('\n');

    out.push('|');
    for _ in 0..cols {
        out.push_str(" --- |");
    }
    out.push('\n');

    for row in rows.iter().skip(1) {
        out.push_str("| ");
        for i in 0..cols {
            let cell = row.get(i).map(String::as_str).unwrap_or("");
            out.push_str(&escape(cell));
            out.push_str(" | ");
        }
        out.push('\n');
    }

    out.trim_end().to_string()
}

/// 列数过多时的退化表示：制表符分隔。
fn render_tsv(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|c| c.replace(['\t', '\n'], " "))
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            // 整数型的浮点不要显示成 "3.0"，读起来更像原始数据。
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{}", *f as i64)
            } else {
                // 避免浮点误差带来的长尾小数
                let s = format!("{f:.6}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) => s.clone(),
        Data::DurationIso(s) => s.clone(),
        Data::Error(e) => format!("#ERROR({e:?})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_cells_by_type() {
        assert_eq!(cell_to_string(&Data::String(" 中文 ".into())), "中文");
        assert_eq!(cell_to_string(&Data::Int(42)), "42");
        assert_eq!(cell_to_string(&Data::Float(3.0)), "3");
        assert_eq!(cell_to_string(&Data::Float(3.5)), "3.5");
        assert_eq!(cell_to_string(&Data::Bool(true)), "TRUE");
        assert_eq!(cell_to_string(&Data::Empty), "");
    }

    #[test]
    fn float_avoids_binary_noise() {
        // 0.1 + 0.2 在浮点下是 0.30000000000000004
        let s = cell_to_string(&Data::Float(0.1 + 0.2));
        assert_eq!(s, "0.3", "不应出现浮点长尾");
    }

    #[test]
    fn renders_markdown_table() {
        let rows = vec![
            vec!["姓名".into(), "年龄".into()],
            vec!["张三".into(), "30".into()],
            vec!["李四".into(), "25".into()],
        ];
        let md = render_markdown_table(&rows, 2);
        assert!(md.contains("| 姓名 | 年龄 |"));
        assert!(md.contains("| --- | --- |"));
        assert!(md.contains("| 张三 | 30 |"));
    }

    #[test]
    fn escapes_pipes_in_cells() {
        let rows = vec![vec!["a|b".into()], vec!["c".into()]];
        let md = render_markdown_table(&rows, 1);
        assert!(md.contains("a\\|b"), "竖线需要转义否则表格会错列");
    }

    #[test]
    fn blank_header_gets_placeholder() {
        let rows = vec![vec!["".into(), "值".into()], vec!["1".into(), "2".into()]];
        let md = render_markdown_table(&rows, 2);
        assert!(md.contains("列1"), "空表头应补占位符");
    }

    #[test]
    fn wide_sheets_fall_back_to_tsv() {
        let rows = vec![(0..20).map(|i| format!("c{i}")).collect::<Vec<_>>()];
        let tsv = render_tsv(&rows);
        assert!(tsv.contains('\t'));
        assert!(!tsv.contains('|'));
    }

    #[test]
    fn tsv_sanitizes_embedded_separators() {
        let rows = vec![vec!["a\tb".into(), "c\nd".into()]];
        let tsv = render_tsv(&rows);
        assert_eq!(tsv, "a b\tc d");
    }
}
