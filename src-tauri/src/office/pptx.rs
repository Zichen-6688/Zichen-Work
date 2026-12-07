//! PowerPoint 演示文稿解析。
//!
//! 每张幻灯片输出为一个小节，保留页码顺序。备注页（notesSlide）
//! 里的文字也一并提取——演讲要点常在那里。

use std::io::Read;
use std::path::Path;

use super::{ExtractedDoc, legacy};
use crate::error::{AppError, AppResult};

pub fn extract(path: &Path, name: &str, ext: &str) -> AppResult<ExtractedDoc> {
    if ext == "ppt" {
        let text = legacy::convert_with_textutil(path)?;
        return Ok(ExtractedDoc {
            name: name.to_string(),
            kind: "pptx".into(),
            text,
            truncated: false,
            note: Some("旧版 .ppt 格式，经系统 textutil 转换".into()),
        });
    }

    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| AppError::Parse(format!("{name} 不是有效的 pptx（zip 打开失败）: {e}")))?;

    // 先收集条目名，再逐个读取——ZipArchive 同时只能持有一个可变的 entry。
    let slide_names: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|e| e.name().to_string()))
        .filter(|n| is_slide(n) || is_notes(n))
        .collect();

    if slide_names.is_empty() {
        return Err(AppError::Parse(format!(
            "{name} 中找不到幻灯片内容，可能不是有效的 PowerPoint 文件"
        )));
    }

    // 幻灯片按页号排序；备注紧跟在对应幻灯片之后。
    let mut ordered: Vec<(u32, u8, String)> = slide_names
        .into_iter()
        .map(|n| {
            let (num, _) = super::xml::natural_slide_order(&n);
            let rank = if is_notes(&n) { 1u8 } else { 0u8 };
            (num, rank, n)
        })
        .collect();
    ordered.sort();

    let mut sections: Vec<String> = Vec::new();
    for (num, rank, entry_name) in ordered {
        let mut xml = Vec::new();
        {
            let Ok(mut entry) = zip.by_name(&entry_name) else {
                continue;
            };
            if entry.read_to_end(&mut xml).is_err() {
                continue;
            }
        }

        let paragraphs = super::xml::extract_paragraphs(&xml, "p", "t");
        let body = paragraphs.join("\n");
        if body.trim().is_empty() {
            continue;
        }

        if rank == 1 {
            sections.push(format!("**第 {num} 页 · 备注**\n\n{body}"));
        } else {
            sections.push(format!("## 第 {num} 页\n\n{body}"));
        }
    }

    let text = sections.join("\n\n");

    if text.trim().is_empty() {
        return Ok(ExtractedDoc {
            name: name.to_string(),
            kind: "pptx".into(),
            text: String::new(),
            truncated: false,
            note: Some("演示文稿中没有可提取的文字".into()),
        });
    }

    Ok(ExtractedDoc {
        name: name.to_string(),
        kind: "pptx".into(),
        text,
        truncated: false,
        note: None,
    })
}

fn is_slide(name: &str) -> bool {
    name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
}

fn is_notes(name: &str) -> bool {
    name.starts_with("ppt/notesSlides/notesSlide") && name.ends_with(".xml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_pptx(dir: &Path, slides: &[(u32, &str)]) -> std::path::PathBuf {
        let path = dir.join("deck.pptx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();

        for (num, text) in slides {
            zip.start_file(format!("ppt/slides/slide{num}.xml"), opts)
                .unwrap();
            let xml = format!(
                r#"<?xml version="1.0"?>
                <p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree>
                  <p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>
                </p:spTree></p:cSld></p:sld>"#
            );
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn extracts_slides_in_numeric_order() {
        let dir = tempfile::tempdir().unwrap();
        // 故意以字典序会错乱的顺序写入
        let p = make_pptx(
            dir.path(),
            &[(10, "第十页内容"), (2, "第二页内容"), (1, "第一页内容")],
        );

        let doc = extract(&p, "deck.pptx", "pptx").unwrap();
        let first = doc.text.find("第一页内容").unwrap();
        let second = doc.text.find("第二页内容").unwrap();
        let tenth = doc.text.find("第十页内容").unwrap();

        assert!(first < second, "第 1 页应排在第 2 页之前");
        assert!(second < tenth, "第 2 页应排在第 10 页之前（自然序而非字典序）");
        assert!(doc.text.contains("## 第 1 页"));
    }

    #[test]
    fn rejects_zip_without_slides() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("fake.pptx");
        let file = std::fs::File::create(&p).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
        zip.start_file("readme.txt", opts).unwrap();
        zip.write_all(b"nothing").unwrap();
        zip.finish().unwrap();

        assert!(extract(&p, "fake.pptx", "pptx").is_err());
    }

    #[test]
    fn skips_blank_slides() {
        let dir = tempfile::tempdir().unwrap();
        let p = make_pptx(dir.path(), &[(1, ""), (2, "有内容")]);
        let doc = extract(&p, "deck.pptx", "pptx").unwrap();
        assert!(!doc.text.contains("第 1 页"), "空白页应被跳过");
        assert!(doc.text.contains("有内容"));
    }
}
