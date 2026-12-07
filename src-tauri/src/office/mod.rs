//! Word / Excel / PPT / 纯文本的解析。
//!
//! .docx / .xlsx / .pptx 本质上都是 zip + XML，因此不需要重量级依赖：
//! 解压出对应 XML，抽取文本节点即可。.xlsx 用 `calamine` 处理，
//! 因为表格还要还原行列结构。
//!
//! 旧的二进制格式（.doc / .xls / .ppt）Rust 生态没有成熟方案，
//! 在 macOS 上回退到系统自带的 `textutil`。

pub mod docx;
pub mod legacy;
pub mod pptx;
pub mod sheet;
pub mod xml;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::tokens;

/// 单个附件解析后允许占用的最大 token 数。
/// 超出部分会被截断，避免一个大 Excel 直接撑爆上下文。
pub const MAX_ATTACHMENT_TOKENS: usize = 12_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedDoc {
    /// 文件展示名。
    pub name: String,
    /// 归一化后的类型标识：docx / xlsx / pptx / text / image / unknown。
    pub kind: String,
    /// 抽取出的正文（Markdown 或类表格文本）。
    pub text: String,
    /// 是否因超长被截断。
    pub truncated: bool,
    /// 附加说明（如页数、工作表名、截断提示）。
    pub note: Option<String>,
}

/// 支持解析的文件扩展名（小写）。
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "docx", "xlsx", "xlsm", "pptx", "txt", "md", "markdown", "csv", "tsv", "json", "log",
    "yaml", "yml", "toml", "xml", "html", "htm", "rs", "ts", "tsx", "js", "jsx", "py", "go",
    "java", "c", "cpp", "h", "sh", "sql", "toml",
];

/// 图片扩展名——不解析成文本，而是作为视觉输入。
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

pub fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_image(path: &Path) -> bool {
    IMAGE_EXTENSIONS.contains(&extension_of(path).as_str())
}

pub fn is_supported(path: &Path) -> bool {
    let ext = extension_of(path);
    SUPPORTED_EXTENSIONS.contains(&ext.as_str()) || IMAGE_EXTENSIONS.contains(&ext.as_str())
}

/// 按扩展名分派到对应解析器。
pub fn extract(path: &Path, display_name: Option<&str>) -> AppResult<ExtractedDoc> {
    let name = display_name
        .map(str::to_string)
        .unwrap_or_else(|| file_name_of(path));

    if !path.exists() {
        return Err(AppError::NotFound(format!("文件不存在: {}", path.display())));
    }

    let ext = extension_of(path);

    let mut doc = match ext.as_str() {
        "docx" | "doc" => docx::extract(path, &name, &ext)?,
        "xlsx" | "xlsm" | "xls" => sheet::extract(path, &name, &ext)?,
        "pptx" | "ppt" => pptx::extract(path, &name, &ext)?,
        e if IMAGE_EXTENSIONS.contains(&e) => ExtractedDoc {
            name,
            kind: "image".into(),
            text: String::new(),
            truncated: false,
            note: Some("图片文件，将作为视觉输入提供给模型".into()),
        },
        e if SUPPORTED_EXTENSIONS.contains(&e) => read_text_file(path, &name)?,
        other => {
            return Err(AppError::Parse(format!(
                "不支持的文件类型 .{other}（支持: {}）",
                SUPPORTED_EXTENSIONS.join(", ")
            )))
        }
    };

    // 统一在出口处限流，各解析器不必各自处理。
    let (text, truncated) = tokens::truncate_to_budget(&doc.text, MAX_ATTACHMENT_TOKENS);
    if truncated && !doc.truncated {
        doc.truncated = true;
        let extra = format!(
            "内容超过 {} token，已截断",
            MAX_ATTACHMENT_TOKENS
        );
        doc.note = Some(match doc.note.take() {
            Some(n) => format!("{n}；{extra}"),
            None => extra,
        });
    }
    doc.text = text;

    Ok(doc)
}

fn read_text_file(path: &Path, name: &str) -> AppResult<ExtractedDoc> {
    let bytes = std::fs::read(path)?;
    let text = decode_text(&bytes);

    let kind = match extension_of(path).as_str() {
        "md" | "markdown" => "markdown",
        "csv" | "tsv" => "csv",
        "json" => "json",
        _ => "text",
    };

    Ok(ExtractedDoc {
        name: name.to_string(),
        kind: kind.into(),
        text,
        truncated: false,
        note: None,
    })
}

/// 把字节解码成字符串。
///
/// 顺序：UTF-8（含 BOM）→ UTF-16 BOM → GB18030 → 有损 UTF-8。
/// 最后一步保证**永远**能返回结果——中文环境里的 txt/csv 常是 GBK，
/// 而用户不该因为编码问题连文件都打不开。
pub fn decode_text(bytes: &[u8]) -> String {
    // UTF-8 BOM
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    // UTF-16 LE / BE BOM
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (text, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return text.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (text, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return text.into_owned();
    }

    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }

    // 非 UTF-8：按 GB18030 解（它是 GBK 的超集，覆盖 GB2312/GBK 全部码位）。
    let (text, _, had_errors) = encoding_rs::GB18030.decode(bytes);
    if !had_errors {
        return text.into_owned();
    }

    // 仍有错，说明既不是 UTF-8 也不是中文编码，做有损转换兜底。
    String::from_utf8_lossy(bytes).into_owned()
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("附件")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_extensions() {
        assert_eq!(extension_of(Path::new("/a/b/Report.DOCX")), "docx");
        assert!(is_image(Path::new("x.png")));
        assert!(is_supported(Path::new("x.xlsx")));
        assert!(!is_supported(Path::new("x.exe")));
    }

    #[test]
    fn reads_utf8_text() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("note.txt");
        std::fs::write(&p, "你好，世界\n第二行").unwrap();

        let doc = extract(&p, None).unwrap();
        assert_eq!(doc.kind, "text");
        assert!(doc.text.contains("你好，世界"));
        assert!(!doc.truncated);
    }

    #[test]
    fn reads_gbk_text() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("gbk.txt");
        // "中文" 的 GBK 编码
        std::fs::write(&p, [0xD6u8, 0xD0, 0xCE, 0xC4]).unwrap();

        let doc = extract(&p, Some("gbk.txt")).unwrap();
        assert_eq!(doc.text, "中文");
    }

    #[test]
    fn rejects_unsupported_type() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("binary.exe");
        std::fs::write(&p, b"MZ\x90\x00").unwrap();
        assert!(extract(&p, None).is_err());
    }

    #[test]
    fn reports_missing_file() {
        let r = extract(Path::new("/definitely/not/here.txt"), None);
        assert!(r.is_err());
    }

    #[test]
    fn image_is_recognized_without_text() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pic.png");
        std::fs::write(&p, b"\x89PNG\r\n\x1a\n").unwrap();

        let doc = extract(&p, None).unwrap();
        assert_eq!(doc.kind, "image");
        assert!(doc.text.is_empty());
    }

    #[test]
    fn gbk_decodes_ascii_and_chinese_mixed() {
        // "A中B" —— ASCII 与 GBK 混排
        let bytes = [0x41u8, 0xD6, 0xD0, 0x42];
        assert_eq!(decode_text(&bytes), "A中B");
    }

    #[test]
    fn decodes_utf8_bom() {
        let bytes = [0xEFu8, 0xBB, 0xBF, b'h', b'i'];
        assert_eq!(decode_text(&bytes), "hi");
    }

    #[test]
    fn decodes_utf16le_bom() {
        // "hi" 的 UTF-16LE
        let bytes = [0xFFu8, 0xFE, b'h', 0x00, b'i', 0x00];
        assert_eq!(decode_text(&bytes), "hi");
    }

    #[test]
    fn never_fails_on_arbitrary_bytes() {
        // 兜底路径必须保证不 panic、不返回 Err
        let garbage: Vec<u8> = (0..=255u8).collect();
        let out = decode_text(&garbage);
        assert!(!out.is_empty());
    }
}
