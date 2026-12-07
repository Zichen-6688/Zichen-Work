//! Word 文档解析。

use std::io::Read;
use std::path::Path;

use super::{ExtractedDoc, legacy};
use crate::error::{AppError, AppResult};

pub fn extract(path: &Path, name: &str, ext: &str) -> AppResult<ExtractedDoc> {
    // .doc 是 OLE 复合文档，不是 zip，只能借外部工具。
    if ext == "doc" {
        let text = legacy::convert_with_textutil(path)?;
        return Ok(ExtractedDoc {
            name: name.to_string(),
            kind: "docx".into(),
            text,
            truncated: false,
            note: Some("旧版 .doc 格式，经系统 textutil 转换".into()),
        });
    }

    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| AppError::Parse(format!("{name} 不是有效的 docx（zip 打开失败）: {e}")))?;

    let mut xml = Vec::new();
    {
        let mut entry = zip
            .by_name("word/document.xml")
            .map_err(|_| AppError::Parse(format!("{name} 缺少 word/document.xml，可能不是 Word 文档")))?;
        entry.read_to_end(&mut xml)?;
    }

    let paragraphs = super::xml::extract_paragraphs(&xml, "p", "t");

    // 表格在 OOXML 里也是 p，抽出来会和大纲混在一起；这里按空行分块，
    // 段落之间用空行分隔可以让 Markdown 正确分段。
    let text = paragraphs.join("\n\n");

    if text.trim().is_empty() {
        return Ok(ExtractedDoc {
            name: name.to_string(),
            kind: "docx".into(),
            text: String::new(),
            truncated: false,
            note: Some("文档中没有可提取的文字（可能是纯图片文档）".into()),
        });
    }

    Ok(ExtractedDoc {
        name: name.to_string(),
        kind: "docx".into(),
        text,
        truncated: false,
        note: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 构造一个最小可用的 docx（zip 里只放 document.xml）。
    fn make_docx(dir: &Path, body_xml: &str) -> std::path::PathBuf {
        let path = dir.join("test.docx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::FileOptions<'_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        zip.start_file("word/document.xml", opts).unwrap();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:body>{body_xml}</w:body>
            </w:document>"#
        );
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }

    #[test]
    fn extracts_paragraphs_from_real_zip() {
        let dir = tempfile::tempdir().unwrap();
        let p = make_docx(
            dir.path(),
            "<w:p><w:r><w:t>季度总结报告</w:t></w:r></w:p>\
             <w:p><w:r><w:t>本季度营收增长显著。</w:t></w:r></w:p>",
        );

        let doc = extract(&p, "test.docx", "docx").unwrap();
        assert_eq!(doc.kind, "docx");
        assert!(doc.text.contains("季度总结报告"));
        assert!(doc.text.contains("本季度营收增长显著。"));
        // 段落之间应有空行，供 Markdown 分段
        assert!(doc.text.contains("\n\n"));
    }

    #[test]
    fn reports_empty_document() {
        let dir = tempfile::tempdir().unwrap();
        let p = make_docx(dir.path(), "<w:p></w:p>");
        let doc = extract(&p, "empty.docx", "docx").unwrap();
        assert!(doc.text.is_empty());
        assert!(doc.note.is_some(), "空文档应给出说明");
    }

    #[test]
    fn rejects_non_docx_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("fake.docx");
        std::fs::write(&p, b"this is not a zip at all").unwrap();

        let err = extract(&p, "fake.docx", "docx").unwrap_err();
        assert!(err.to_string().contains("zip"));
    }

    #[test]
    fn rejects_zip_without_document_xml() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("other.docx");
        let file = std::fs::File::create(&p).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
        zip.start_file("readme.txt", opts).unwrap();
        zip.write_all(b"hello").unwrap();
        zip.finish().unwrap();

        let err = extract(&p, "other.docx", "docx").unwrap_err();
        assert!(err.to_string().contains("document.xml"));
    }
}
