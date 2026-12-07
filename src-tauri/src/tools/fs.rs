//! 文件工具：读、写、改、查。
//!
//! 所有路径都经过 `sandbox` 模块的越界检查——无论工作目录模式还是
//! 沙箱模式，模型都不能碰到允许范围之外的文件。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::tokens;

/// 单次读取超过这个大小就拒绝，避免把二进制大文件读进内存。
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// 判定为二进制文件时拒绝按文本读取。
const BINARY_SNIFF_BYTES: usize = 8192;

/// 遍历目录时跳过的重目录（版本控制、依赖、构建产物）。
const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".next", ".venv", "venv",
    "__pycache__", ".idea", ".vscode", "vendor", "Pods", ".cache",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadResult {
    pub path: String,
    pub content: String,
    pub lines: usize,
    pub bytes: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

// ==========================================================================
// 读
// ==========================================================================

/// 读取文本文件。`offset` / `limit` 以行为单位，便于分段读取大文件。
pub fn read_file(
    path: &Path,
    offset: Option<usize>,
    limit: Option<usize>,
    max_tokens: usize,
) -> AppResult<ReadResult> {
    let meta = std::fs::metadata(path)
        .map_err(|e| AppError::Io(format!("无法访问 {}: {e}", path.display())))?;

    if meta.is_dir() {
        return Err(AppError::Io(format!(
            "{} 是目录，请用 list_dir",
            path.display()
        )));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(AppError::Io(format!(
            "文件过大（{:.1} MB），超过 {} MB 上限",
            meta.len() as f64 / 1_048_576.0,
            MAX_FILE_BYTES / 1_048_576
        )));
    }

    let bytes = std::fs::read(path)?;

    if looks_binary(&bytes) {
        return Err(AppError::Parse(format!(
            "{} 是二进制文件，无法按文本读取",
            path.display()
        )));
    }

    let text = crate::office::decode_text(&bytes);
    let all_lines: Vec<&str> = text.lines().collect();
    let total = all_lines.len();

    let start = offset.unwrap_or(0).min(total);
    let take = limit.unwrap_or(total - start);
    let slice = &all_lines[start..(start + take).min(total)];

    let raw = slice.join("\n");
    let (content, truncated) = tokens::truncate_to_budget(&raw, max_tokens);

    Ok(ReadResult {
        path: path.display().to_string(),
        content,
        lines: total,
        bytes: bytes.len(),
        truncated: truncated || (start + take) < total,
    })
}

/// 粗略判断是否为二进制：出现 NUL 字节或大量不可打印字符。
fn looks_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    if sample.contains(&0) {
        return true;
    }
    let non_text = sample
        .iter()
        .filter(|b| !matches!(**b, 0x09 | 0x0A | 0x0D | 0x20..=0x7E) && **b < 0x80)
        .count();
    // 控制字符占比超过 5% 基本可判定为二进制
    !sample.is_empty() && non_text * 20 > sample.len()
}

// ==========================================================================
// 写
// ==========================================================================

/// 写入文件，自动创建父目录。返回写入的字节数。
///
/// 命中已存在的文件时**不**静默覆盖——调用方需先确认，
/// 这是防止模型误删用户数据的关键防线（由上层权限流程负责）。
pub fn write_file(path: &Path, content: &str) -> AppResult<usize> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError::Io(format!("无法创建目录 {}: {e}", parent.display())))?;
    }

    // 先写临时文件再 rename，避免写到一半崩溃留下损坏文件。
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    std::fs::write(&tmp, content)
        .map_err(|e| AppError::Io(format!("写入失败 {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AppError::Io(format!("保存失败 {}: {e}", path.display()))
    })?;

    Ok(content.len())
}

/// 精确替换文件中的一段文本。
///
/// 与"整文件重写"相比，这个操作更安全：模型只需给出要改的片段，
/// 不会因为抄错其余部分而破坏文件。
pub fn edit_file(
    path: &Path,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> AppResult<String> {
    if old_string.is_empty() {
        return Err(AppError::Config("待替换内容不能为空".into()));
    }
    if old_string == new_string {
        return Err(AppError::Config("替换前后内容相同，无需修改".into()));
    }

    let bytes = std::fs::read(path)
        .map_err(|e| AppError::Io(format!("无法读取 {}: {e}", path.display())))?;
    let text = crate::office::decode_text(&bytes);

    let count = text.matches(old_string).count();
    match count {
        0 => {
            return Err(AppError::NotFound(format!(
                "在 {} 中找不到要替换的内容。请先用 read_file 确认原文（注意缩进与换行需完全一致）",
                path.display()
            )))
        }
        1 => {}
        _ if replace_all => {}
        n => {
            return Err(AppError::Config(format!(
                "待替换内容在 {} 中出现了 {n} 次，不唯一。请提供更长的上下文，或设置 replace_all",
                path.display()
            )))
        }
    }

    let updated = if replace_all {
        text.replace(old_string, new_string)
    } else {
        text.replacen(old_string, new_string, 1)
    };

    write_file(path, &updated)?;

    Ok(format!(
        "已修改 {}（替换 {count} 处，{} 行 → {} 行）",
        path.display(),
        text.lines().count(),
        updated.lines().count()
    ))
}

// ==========================================================================
// 查
// ==========================================================================

/// 列出目录内容。`recursive` 时按深度优先展开，但会跳过重目录。
pub fn list_dir(path: &Path, recursive: bool, max_entries: usize) -> AppResult<Vec<DirEntry>> {
    let mut out = Vec::new();
    walk(path, recursive, max_entries, 0, &mut out)?;
    Ok(out)
}

fn walk(
    dir: &Path,
    recursive: bool,
    max: usize,
    depth: usize,
    out: &mut Vec<DirEntry>,
) -> AppResult<()> {
    if out.len() >= max || depth > 8 {
        return Ok(());
    }

    let entries = std::fs::read_dir(dir)
        .map_err(|e| AppError::Io(format!("无法读取目录 {}: {e}", dir.display())))?;

    // 目录在前、文件在后，各自按名称排序，读起来更符合直觉。
    let mut items: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    items.sort_by_key(|e| {
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        (!is_dir, e.file_name())
    });

    for entry in items {
        if out.len() >= max {
            break;
        }

        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(ft) = entry.file_type() else { continue };

        if ft.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            out.push(DirEntry {
                name: name.clone(),
                path: path.display().to_string(),
                is_dir: true,
                size: 0,
            });
            if recursive {
                walk(&path, true, max, depth + 1, out)?;
            }
        } else {
            out.push(DirEntry {
                name,
                path: path.display().to_string(),
                is_dir: false,
                size: entry.metadata().map(|m| m.len()).unwrap_or(0),
            });
        }
    }

    Ok(())
}

/// 按正则搜索文件内容。
pub fn search_content(
    roots: &[PathBuf],
    pattern: &str,
    glob_filter: Option<&str>,
    max_hits: usize,
    case_sensitive: bool,
) -> AppResult<Vec<MatchHit>> {
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| AppError::Config(format!("正则表达式无效: {e}")))?;

    let glob = glob_filter.map(glob_to_regex).transpose()?;

    let mut hits = Vec::new();
    for root in roots {
        search_in(root, root, &re, glob.as_ref(), max_hits, &mut hits, 0)?;
        if hits.len() >= max_hits {
            break;
        }
    }
    Ok(hits)
}

fn search_in(
    root: &Path,
    dir: &Path,
    re: &regex::Regex,
    glob: Option<&regex::Regex>,
    max: usize,
    hits: &mut Vec<MatchHit>,
    depth: usize,
) -> AppResult<()> {
    if hits.len() >= max || depth > 10 {
        return Ok(());
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };

    for entry in entries.filter_map(|e| e.ok()) {
        if hits.len() >= max {
            return Ok(());
        }

        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(ft) = entry.file_type() else { continue };

        if ft.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            search_in(root, &path, re, glob, max, hits, depth + 1)?;
            continue;
        }

        // 单文件超过 2MB 的内容搜索意义不大，且会拖慢整体。
        if entry.metadata().map(|m| m.len()).unwrap_or(0) > 2 * 1024 * 1024 {
            continue;
        }

        // glob 按「相对搜索根」的路径匹配：绝对路径会让 `*.rs` 永远无法命中，
        // 因为 `[^/]*` 跨不过路径里的分隔符。
        if let Some(g) = glob {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            if !g.is_match(&rel.to_string_lossy()) {
                continue;
            }
        }

        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if looks_binary(&bytes[..bytes.len().min(512)]) {
            continue;
        }

        let text = crate::office::decode_text(&bytes);
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                hits.push(MatchHit {
                    path: path.display().to_string(),
                    line: i + 1,
                    text: line.trim().chars().take(300).collect(),
                });
                if hits.len() >= max {
                    return Ok(());
                }
            }
        }
    }

    Ok(())
}

/// 把 `*.rs` / `src/**/*.ts` 这类通配符转成正则。
///
/// 必须整体锚定（`^...$`）：`is_match` 是子串匹配，不锚定的话
/// `*.md` 会命中 `docs/README.md` 里的 `README.md` 片段，
/// 导致"单星号不跨目录"的语义失效。
fn glob_to_regex(glob: &str) -> AppResult<regex::Regex> {
    let mut pattern = String::from("(?i)^");
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        match chars[i] {
            '*' => {
                // `**` 跨目录，`*` 只在本层
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    pattern.push_str(".*");
                    i += 1;
                } else {
                    pattern.push_str("[^/]*");
                }
            }
            '?' => pattern.push('.'),
            c => pattern.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }

    pattern.push('$');
    regex::Regex::new(&pattern).map_err(|e| AppError::Config(format!("glob 无效: {e}")))
}

/// 删除文件或空目录。非空目录需要 `recursive` 明确授权。
pub fn delete_path(path: &Path, recursive: bool) -> AppResult<String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| AppError::Io(format!("无法访问 {}: {e}", path.display())))?;

    if meta.is_dir() {
        if recursive {
            std::fs::remove_dir_all(path)?;
            Ok(format!("已删除目录及其内容: {}", path.display()))
        } else {
            std::fs::remove_dir(path).map_err(|e| {
                AppError::Io(format!(
                    "无法删除目录 {}（可能非空，需设置 recursive）: {e}",
                    path.display()
                ))
            })?;
            Ok(format!("已删除空目录: {}", path.display()))
        }
    } else {
        std::fs::remove_file(path)?;
        Ok(format!("已删除文件: {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn writes_then_reads_back() {
        let dir = tmp();
        let p = dir.path().join("sub/dir/note.txt");
        write_file(&p, "第一行\n第二行\n第三行").unwrap();

        let r = read_file(&p, None, None, 10_000).unwrap();
        assert_eq!(r.lines, 3);
        assert!(r.content.contains("第二行"));
        assert!(!r.truncated);
    }

    #[test]
    fn reads_with_offset_and_limit() {
        let dir = tmp();
        let p = dir.path().join("a.txt");
        write_file(&p, "l1\nl2\nl3\nl4\nl5").unwrap();

        let r = read_file(&p, Some(1), Some(2), 10_000).unwrap();
        assert_eq!(r.content, "l2\nl3");
        assert!(r.truncated, "未读完全文应标记为截断");
        assert_eq!(r.lines, 5, "lines 始终报告总行数");
    }

    #[test]
    fn rejects_binary_read() {
        let dir = tmp();
        let p = dir.path().join("bin.dat");
        std::fs::write(&p, [0u8, 1, 2, 3, 0, 255, 254]).unwrap();
        assert!(read_file(&p, None, None, 1000).is_err());
    }

    #[test]
    fn read_dir_suggests_list_dir() {
        let dir = tmp();
        let err = read_file(dir.path(), None, None, 1000).unwrap_err();
        assert!(err.to_string().contains("list_dir"));
    }

    #[test]
    fn edit_replaces_unique_occurrence() {
        let dir = tmp();
        let p = dir.path().join("code.rs");
        write_file(&p, "fn main() {\n    let x = 1;\n}\n").unwrap();

        edit_file(&p, "let x = 1;", "let x = 42;", false).unwrap();
        let after = read_file(&p, None, None, 1000).unwrap();
        assert!(after.content.contains("let x = 42;"));
        assert!(after.content.contains("fn main()"));
    }

    #[test]
    fn edit_rejects_ambiguous_match() {
        let dir = tmp();
        let p = dir.path().join("dup.txt");
        write_file(&p, "相同\n相同\n").unwrap();

        let err = edit_file(&p, "相同", "不同", false).unwrap_err();
        assert!(err.to_string().contains("不唯一"), "应提示不唯一: {err}");
    }

    #[test]
    fn edit_replace_all_handles_multiple() {
        let dir = tmp();
        let p = dir.path().join("dup.txt");
        write_file(&p, "相同\n相同\n相同\n").unwrap();

        edit_file(&p, "相同", "不同", true).unwrap();
        let after = read_file(&p, None, None, 1000).unwrap();
        assert_eq!(after.content.matches("不同").count(), 3);
    }

    #[test]
    fn edit_reports_missing_anchor() {
        let dir = tmp();
        let p = dir.path().join("x.txt");
        write_file(&p, "内容").unwrap();

        let err = edit_file(&p, "不存在的内容", "新内容", false).unwrap_err();
        assert!(err.to_string().contains("找不到"));
    }

    #[test]
    fn list_dir_sorts_dirs_first_and_skips_noise() {
        let dir = tmp();
        let root = dir.path();
        std::fs::create_dir(root.join("zdir")).unwrap();
        std::fs::create_dir(root.join("node_modules")).unwrap();
        write_file(&root.join("a.txt"), "x").unwrap();

        let entries = list_dir(root, false, 100).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();

        assert!(names.contains(&"zdir"));
        assert!(names.contains(&"a.txt"));
        assert!(!names.contains(&"node_modules"), "应跳过 node_modules");
        assert!(entries[0].is_dir, "目录应排在前面");
    }

    #[test]
    fn list_dir_recursive_respects_max() {
        let dir = tmp();
        for i in 0..20 {
            write_file(&dir.path().join(format!("f{i}.txt")), "x").unwrap();
        }
        let entries = list_dir(dir.path(), true, 5).unwrap();
        assert!(entries.len() <= 5);
    }

    #[test]
    fn search_finds_matching_lines() {
        let dir = tmp();
        let root = dir.path();
        write_file(&root.join("a.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
        write_file(&root.join("b.rs"), "// alpha 说明\n").unwrap();

        let hits = search_content(&[root.to_path_buf()], r"alpha", None, 10, true).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.text.contains("alpha")));
        // 行号正确
        let a_hit = hits.iter().find(|h| h.path.ends_with("a.rs")).unwrap();
        assert_eq!(a_hit.line, 1);
    }

    #[test]
    fn search_respects_glob_filter() {
        let dir = tmp();
        let root = dir.path();
        write_file(&root.join("a.rs"), "target\n").unwrap();
        write_file(&root.join("b.txt"), "target\n").unwrap();

        let hits = search_content(&[root.to_path_buf()], "target", Some("*.rs"), 10, true).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].path.ends_with("a.rs"));
    }

    #[test]
    fn search_is_case_insensitive_by_default() {
        let dir = tmp();
        let root = dir.path();
        write_file(&root.join("a.txt"), "Hello World\n").unwrap();

        let hits = search_content(&[root.to_path_buf()], "hello", None, 10, false).unwrap();
        assert_eq!(hits.len(), 1);

        let hits2 = search_content(&[root.to_path_buf()], "hello", None, 10, true).unwrap();
        assert!(hits2.is_empty(), "区分大小写时不应命中");
    }

    #[test]
    fn search_rejects_bad_regex() {
        let dir = tmp();
        let r = search_content(&[dir.path().to_path_buf()], "[unclosed", None, 10, false);
        assert!(r.is_err());
    }

    #[test]
    fn glob_matches_nested_paths() {
        let re = glob_to_regex("**/*.rs").unwrap();
        assert!(re.is_match("src/a/b.rs"));
        assert!(!re.is_match("src/a/b.ts"));

        let re2 = glob_to_regex("*.md").unwrap();
        assert!(re2.is_match("README.md"));
        assert!(!re2.is_match("docs/README.md"), "单星号不应跨目录");
    }

    #[test]
    fn delete_file_and_empty_dir() {
        let dir = tmp();
        let root = dir.path();
        let f = root.join("gone.txt");
        write_file(&f, "x").unwrap();

        delete_path(&f, false).unwrap();
        assert!(!f.exists());

        let sub = root.join("emptydir");
        std::fs::create_dir(&sub).unwrap();
        delete_path(&sub, false).unwrap();
        assert!(!sub.exists());
    }

    #[test]
    fn delete_nonempty_dir_requires_recursive() {
        let dir = tmp();
        let sub = dir.path().join("full");
        write_file(&sub.join("inner.txt"), "x").unwrap();

        assert!(delete_path(&sub, false).is_err(), "非空目录需显式 recursive");
        delete_path(&sub, true).unwrap();
        assert!(!sub.exists());
    }

    #[test]
    fn read_truncates_to_token_budget() {
        let dir = tmp();
        let p = dir.path().join("big.txt");
        write_file(&p, &"内容内容内容内容\n".repeat(500)).unwrap();

        let r = read_file(&p, None, None, 100).unwrap();
        assert!(r.truncated);
        assert!(tokens::estimate(&r.content) <= 100);
    }
}
