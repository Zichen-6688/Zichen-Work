//! OOXML 文本抽取的共用逻辑。
//!
//! docx 的 `word/document.xml` 与 pptx 的 `ppt/slides/slideN.xml`
//! 结构不同但抽取方式一致：段落（`p`）内的文本节点（`t`）拼接即可。
//! 命名空间前缀各家写法不一（`w:` / `a:`），因此一律按**本地名**匹配。

use quick_xml::events::Event;
use quick_xml::Reader;

/// 从 XML 中按段落抽取纯文本。
///
/// - `para_local`: 段落标签的本地名，docx 与 pptx 都是 `p`
/// - `text_local`: 文本标签的本地名，两者都是 `t`
pub fn extract_paragraphs(xml: &[u8], para_local: &str, text_local: &str) -> Vec<String> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text(false);

    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut in_text = false;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = e.local_name();
                let name = name.as_ref();
                if name == para_local.as_bytes() {
                    depth += 1;
                    if depth == 1 {
                        current.clear();
                    } else {
                        // 嵌套段落（如表单元格内的段落）用空格分隔，不要断行
                        current.push(' ');
                    }
                } else if name == text_local.as_bytes() {
                    in_text = true;
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name();
                let name = name.as_ref();
                if name == para_local.as_bytes() {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && !current.trim().is_empty() {
                        lines.push(current.trim().to_string());
                    }
                } else if name == text_local.as_bytes() {
                    in_text = false;
                }
            }
            Ok(Event::Empty(e)) => {
                // `<w:br/>` `<w:tab/>` 这类自闭合标签承载排版信息
                let name = e.local_name();
                match name.as_ref() {
                    b"br" => current.push('\n'),
                    b"tab" => current.push('\t'),
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if in_text {
                    if let Ok(s) = t.decode() {
                        current.push_str(&s);
                    }
                }
            }
            // quick-xml 0.38 把 `&amp;` `&#65;` 这类引用拆成独立事件，
            // 不会混在 Text 里。不处理就会把 `a &amp; b` 读成 `a  b`。
            Ok(Event::GeneralRef(r)) => {
                if in_text {
                    match r.resolve_char_ref() {
                        Ok(Some(c)) => current.push(c),
                        _ => match r.decode() {
                            Ok(name) => match quick_xml::escape::resolve_predefined_entity(&name) {
                                Some(s) => current.push_str(s),
                                // 未知实体原样保留，便于排查而不是静默丢失。
                                None => {
                                    current.push('&');
                                    current.push_str(&name);
                                    current.push(';');
                                }
                            },
                            Err(_) => current.push('&'),
                        },
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if in_text {
                    current.push_str(&String::from_utf8_lossy(&t));
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                // 单个格式错误不该让整份文档失败，能抽多少是多少。
                log::debug!("XML 解析中断: {e}");
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    lines
}

/// 按自然顺序给形如 `ppt/slides/slide12.xml` 的路径排序。
///
/// 字典序会把 slide10 排在 slide2 前面，导致幻灯片顺序错乱。
pub fn natural_slide_order(path: &str) -> (u32, String) {
    let num = path
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_start_matches("slide")
        .trim_end_matches(".xml")
        .parse::<u32>()
        .unwrap_or(u32::MAX);
    (num, path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_docx_like_paragraphs() {
        let xml = r#"<?xml version="1.0"?>
        <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
          <w:body>
            <w:p><w:r><w:t>第一段中文</w:t></w:r></w:p>
            <w:p><w:r><w:t>Hello </w:t></w:r><w:r><w:t>World</w:t></w:r></w:p>
            <w:p></w:p>
          </w:body>
        </w:document>"#;

        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        assert_eq!(lines, vec!["第一段中文", "Hello World"]);
    }

    #[test]
    fn handles_tab_and_break() {
        let xml = r#"<w:body xmlns:w="x">
            <w:p><w:r><w:t>A</w:t><w:tab/><w:t>B</w:t><w:br/><w:t>C</w:t></w:r></w:p>
        </w:body>"#;
        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains('\t'));
        assert!(lines[0].contains('\n'));
    }

    #[test]
    fn sibling_paragraphs_in_table_each_become_a_line() {
        // 表格单元格里的多个段落是**兄弟**关系，应各自成行。
        let xml = r#"<w:tbl xmlns:w="x"><w:tr><w:tc>
            <w:p><w:r><w:t>甲</w:t></w:r></w:p>
            <w:p><w:r><w:t>乙</w:t></w:r></w:p>
        </w:tc></w:tr></w:tbl>"#;
        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        assert_eq!(lines, vec!["甲", "乙"]);
    }

    #[test]
    fn truly_nested_paragraph_joins_with_space() {
        // 文本框（txbxContent）里的段落嵌在外层段落内部，
        // 这时不应额外断行，否则正文会被拦腰截断。
        let xml = r#"<w:body xmlns:w="x">
            <w:p>
              <w:r><w:t>外层文字</w:t></w:r>
              <w:r><w:txbxContent>
                <w:p><w:r><w:t>框内文字</w:t></w:r></w:p>
              </w:txbxContent></w:r>
            </w:p>
        </w:body>"#;
        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        assert_eq!(lines, vec!["外层文字 框内文字"]);
    }

    #[test]
    fn unescapes_entities() {
        let xml = r#"<w:p xmlns:w="x"><w:r><w:t>a &amp; b &lt;tag&gt;</w:t></w:r></w:p>"#;
        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        assert_eq!(lines[0], "a & b <tag>");
    }

    #[test]
    fn skips_empty_paragraphs() {
        let xml = r#"<w:body xmlns:w="x"><w:p><w:r><w:t>  </w:t></w:r></w:p><w:p><w:r><w:t>实质内容</w:t></w:r></w:p></w:body>"#;
        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        assert_eq!(lines, vec!["实质内容"]);
    }

    #[test]
    fn does_not_panic_on_truncated_xml() {
        let xml = r#"<w:body xmlns:w="x"><w:p><w:r><w:t>未闭合"#;
        let lines = extract_paragraphs(xml.as_bytes(), "p", "t");
        // 未闭合段落不会产出行，但必须正常返回
        assert!(lines.is_empty() || lines[0].contains("未闭合"));
    }

    #[test]
    fn slide_order_is_numeric_not_lexical() {
        let mut slides = vec![
            "ppt/slides/slide10.xml".to_string(),
            "ppt/slides/slide2.xml".to_string(),
            "ppt/slides/slide1.xml".to_string(),
        ];
        slides.sort_by_key(|s| natural_slide_order(s));
        assert_eq!(
            slides,
            vec![
                "ppt/slides/slide1.xml",
                "ppt/slides/slide2.xml",
                "ppt/slides/slide10.xml"
            ]
        );
    }
}
