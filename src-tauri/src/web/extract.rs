//! 从 HTML 中提取正文并转成 Markdown。
//!
//! 直接整页转 Markdown 会把导航、广告、页脚一起塞进上下文，
//! 既浪费 token 又干扰模型。所以先用一套轻量 Readability 打分
//! 定位正文容器，再只对正文做转换。
//!
//! 转换前会把相对链接改写为绝对链接——模型拿到 `/article/123`
//! 这种路径是无法继续访问的。

use ego_tree::NodeRef;
use scraper::node::Node;
use scraper::{ElementRef, Html, Selector};

/// 明显不属于正文的标签，整棵子树都会被丢弃。
const NOISE_TAGS: &[&str] = &[
    "script", "style", "noscript", "iframe", "svg", "canvas", "form", "input", "button",
    "select", "textarea", "nav", "header", "footer", "aside", "template", "object", "embed",
    "map", "dialog",
];

/// 这些标签没有闭合形式，序列化时不能补 `</...>`。
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
    "source", "track", "wbr",
];

/// 需要改写为绝对地址的属性。
const URL_ATTRS: &[&str] = &["href", "src", "poster", "action", "data-src"];

/// 正文候选标签。
const CONTENT_TAGS: &[&str] = &["article", "main", "div", "section", "td"];

/// 容器文本少于这个长度就不认为是正文，转而走打分流程。
const MIN_ARTICLE_LEN: usize = 200;

pub struct Extracted {
    pub title: String,
    pub markdown: String,
}

/// 解析 HTML，返回标题与正文 Markdown。
pub fn extract(html: &str, base_url: &str) -> Extracted {
    let doc = Html::parse_document(html);
    let title = extract_title(&doc);

    let container = select_content(&doc);
    let cleaned = match container {
        Some(el) => render_clean(el, base_url),
        // 没有任何元素（例如空文档），退回整篇渲染。
        None => render_clean(doc.root_element(), base_url),
    };

    let markdown = html_to_markdown(&cleaned);

    Extracted {
        title,
        markdown: collapse_blank_lines(&markdown),
    }
}

fn extract_title(doc: &Html) -> String {
    for sel in ["meta[property=\"og:title\"]", "title"] {
        let Ok(selector) = Selector::parse(sel) else {
            continue;
        };
        if let Some(el) = doc.select(&selector).next() {
            let text = if sel.starts_with("meta") {
                el.value().attr("content").unwrap_or("").to_string()
            } else {
                el.text().collect::<String>()
            };
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

/// 挑选正文容器。返回 `None` 表示没有找到像正文的元素。
fn select_content(doc: &Html) -> Option<ElementRef<'_>> {
    // 语义标签可信度最高，够长就直接采用。
    for tag in ["article", "main"] {
        let sel = Selector::parse(tag).ok()?;
        if let Some(best) = doc
            .select(&sel)
            .max_by_key(|el| visible_text_len(el))
            .filter(|el| visible_text_len(el) >= MIN_ARTICLE_LEN)
        {
            return Some(best);
        }
    }

    let mut best: Option<(f64, ElementRef<'_>)> = None;
    for tag in CONTENT_TAGS {
        let Ok(sel) = Selector::parse(tag) else {
            continue;
        };
        for el in doc.select(&sel) {
            let score = score_container(&el);
            if best.as_ref().is_none_or(|(b, _)| score > *b) {
                best = Some((score, el));
            }
        }
    }

    best.filter(|(score, _)| *score > 0.0).map(|(_, el)| el)
}

/// 可见文本长度：排除 script/style 等噪声子树。
///
/// `ElementRef::text()` 会把 `<script>` 里的代码也算进去，
/// 不排除的话含大段 JS 的页面会被误判为正文。
fn visible_text_len(el: &ElementRef<'_>) -> usize {
    let mut total = 0usize;
    for node in el.descendants() {
        if let Node::Text(t) = node.value() {
            if !has_noise_ancestor(node) {
                total += t.text.trim().len();
            }
        }
    }
    total
}

fn has_noise_ancestor(node: NodeRef<'_, Node>) -> bool {
    node.ancestors()
        .filter_map(|a| a.value().as_element())
        .any(|el| NOISE_TAGS.contains(&el.name()))
}

/// 正文打分：文本越长、段落越多越像正文；链接占比越高越像导航。
fn score_container(el: &ElementRef<'_>) -> f64 {
    let text_len = visible_text_len(el);
    if text_len < 100 {
        return 0.0;
    }

    let paragraphs = Selector::parse("p")
        .map(|sel| el.select(&sel).count())
        .unwrap_or(0);

    let link_len: usize = Selector::parse("a")
        .map(|sel| {
            el.select(&sel)
                .flat_map(|a| a.text())
                .map(|t| t.trim().len())
                .sum()
        })
        .unwrap_or(0);

    let link_ratio = (link_len as f64 / text_len as f64).min(1.0);
    let avg_para = if paragraphs > 0 {
        text_len as f64 / paragraphs as f64
    } else {
        0.0
    };

    let base = (text_len as f64).ln() * 10.0 + paragraphs as f64 * 3.0 + avg_para.min(200.0) * 0.1;

    // 链接占比过半基本可判定为导航区，给重罚。
    let penalty = if link_ratio > 0.5 {
        0.2
    } else {
        1.0 - link_ratio
    };

    base * penalty
}

/// 把子树序列化回 HTML，同时丢弃噪声子树、把链接改写为绝对地址。
///
/// 手写序列化而不用 `ElementRef::html()`，是因为前者需要"边遍历边
/// 过滤 + 改属性"，而 `html()` 只能原样输出整棵子树。
fn render_clean(el: ElementRef<'_>, base_url: &str) -> String {
    let base = reqwest::Url::parse(base_url).ok();
    let mut out = String::with_capacity(el.html().len());
    // ElementRef 解引用即为底层 NodeRef。
    render_node(*el, base.as_ref(), &mut out);
    out
}

fn render_node(node: NodeRef<'_, Node>, base: Option<&reqwest::Url>, out: &mut String) {
    match node.value() {
        Node::Element(el) => {
            let name = el.name();
            if NOISE_TAGS.contains(&name) {
                return;
            }

            out.push('<');
            out.push_str(name);
            for (key, value) in el.attrs() {
                let value = if URL_ATTRS.contains(&key) {
                    absolutize(value, base)
                } else {
                    value.to_string()
                };
                out.push(' ');
                out.push_str(key);
                out.push_str("=\"");
                out.push_str(&escape_attr(&value));
                out.push('"');
            }
            out.push('>');

            if !VOID_TAGS.contains(&name) {
                for child in node.children() {
                    render_node(child, base, out);
                }
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
        }
        Node::Text(t) => out.push_str(&escape_text(&t.text)),
        Node::Document | Node::Fragment => {
            for child in node.children() {
                render_node(child, base, out);
            }
        }
        // 注释、doctype、处理指令都不进 Markdown。
        _ => {}
    }
}

/// 把相对地址补成绝对地址。已经是绝对地址或非 HTTP 协议的保持不变。
fn absolutize(raw: &str, base: Option<&reqwest::Url>) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }

    // 锚点、data URI、mailto/tel/javascript 等不该被改写。
    let lower = raw.to_ascii_lowercase();
    if raw.starts_with('#')
        || lower.starts_with("data:")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
        || lower.starts_with("javascript:")
        || lower.starts_with("blob:")
    {
        return raw.to_string();
    }

    if lower.starts_with("http://") || lower.starts_with("https://") {
        return raw.to_string();
    }

    // 协议相对地址 `//host/path` 补上当前页面的协议。
    if let Some(rest) = raw.strip_prefix("//") {
        let scheme = base.map(|b| b.scheme()).unwrap_or("https");
        return format!("{scheme}://{rest}");
    }

    match base.and_then(|b| b.join(raw).ok()) {
        Some(u) => u.to_string(),
        None => raw.to_string(),
    }
}

fn escape_text(t: &str) -> String {
    t.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attr(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

fn html_to_markdown(html: &str) -> String {
    match htmd::convert(html) {
        Ok(md) => md,
        Err(e) => {
            // 转换失败时退回纯文本，总比什么都不给模型强。
            log::debug!("htmd 转换失败({e})，退回纯文本");
            Html::parse_fragment(html)
                .root_element()
                .text()
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}

/// 压掉连续空行，并清掉行尾空格。
fn collapse_blank_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank_run = 0usize;

    for line in s.lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(trimmed);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
    <html><head><title>测试文章标题</title></head>
    <body>
      <nav><a href="/a">首页</a><a href="/b">关于我们</a><a href="/c">联系方式</a></nav>
      <script>console.log('should be removed')</script>
      <article>
        <h1>正文标题</h1>
        <p>这是第一段正文内容，讲了一些很重要的事情，需要被完整保留下来供模型阅读，长度足够。</p>
        <p>这是第二段正文内容，包含一个<a href="/relative/path">相对链接</a>和一个<a href="https://example.com">绝对链接</a>。</p>
        <ul><li>要点一</li><li>要点二</li></ul>
      </article>
      <footer>版权所有 2026</footer>
    </body></html>"#;

    const BASE: &str = "https://example.com/post/1";

    #[test]
    fn extracts_title_and_body() {
        let r = extract(PAGE, BASE);
        assert_eq!(r.title, "测试文章标题");
        assert!(r.markdown.contains("第一段正文内容"));
        assert!(r.markdown.contains("第二段正文内容"));
    }

    #[test]
    fn strips_script_nav_and_footer() {
        let r = extract(PAGE, BASE);
        assert!(!r.markdown.contains("should be removed"), "script 应被剔除");
        assert!(!r.markdown.contains("版权所有"), "footer 应被剔除");
        assert!(!r.markdown.contains("关于我们"), "nav 应被剔除");
    }

    #[test]
    fn resolves_relative_links_to_absolute() {
        let r = extract(PAGE, BASE);
        assert!(
            r.markdown.contains("https://example.com/relative/path"),
            "相对链接应被补全，实际输出:\n{}",
            r.markdown
        );
    }

    #[test]
    fn keeps_absolute_and_special_links_intact() {
        let r = extract(PAGE, BASE);
        assert!(r.markdown.contains("https://example.com"));
        // 锚点不应被拼成 https://example.com/post/1#x
        // 注意：内容里含 `"#`，必须用 r##"..."## 包裹。
        let html = r##"<article><p>一段足够长的正文内容用来通过长度阈值检查，这里继续补充文字使其超过一百个字符的要求。</p>
                      <p><a href="#section">跳转</a> 和 <a href="mailto:a@b.com">邮件</a></p></article>"##;
        let out = extract(html, BASE).markdown;
        assert!(out.contains("(#section)") || out.contains("#section"));
        assert!(out.contains("mailto:a@b.com"));
    }

    #[test]
    fn sibling_paragraphs_stay_siblings() {
        // 回归测试：早期版本只输出开标签，导致 <p>a</p><p>b</p> 被重新解析成嵌套结构。
        let html = r#"<article><p>甲段落内容足够长以通过阈值检查，继续补充一些文字来满足一百个字符的最低要求。</p>
                      <p>乙段落内容同样足够长，用来验证两个段落是兄弟关系而不是嵌套关系。</p></article>"#;
        let md = extract(html, BASE).markdown;
        assert!(md.contains("甲段落"), "缺少甲段落: {md}");
        assert!(md.contains("乙段落"), "缺少乙段落: {md}");
        // 嵌套时 htmd 会输出引用或缩进，两个段落应各自独立成行
        let paragraphs: Vec<&str> = md.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(paragraphs.len(), 2, "期望两个独立段落，实际: {paragraphs:?}");
    }

    #[test]
    fn renders_lists_as_markdown() {
        let r = extract(PAGE, BASE);
        assert!(r.markdown.contains("要点一"));
        assert!(r.markdown.contains("要点二"));
    }

    #[test]
    fn falls_back_when_no_article_container() {
        let html = "<html><body><div><p>只有一小段话。</p></div></body></html>";
        let r = extract(html, "https://example.com/");
        assert!(r.markdown.contains("只有一小段话"));
    }

    #[test]
    fn handles_empty_and_malformed_html() {
        assert!(extract("", "https://e.com").markdown.is_empty());
        assert!(extract("<html><body><p>未闭合", "https://e.com")
            .markdown
            .contains("未闭合"));
    }

    #[test]
    fn collapses_excess_blank_lines() {
        let html =
            "<html><body><article><p>甲</p><p></p><p></p><p>乙</p></article></body></html>";
        let r = extract(html, "https://e.com");
        assert!(
            !r.markdown.contains("\n\n\n"),
            "不应出现连续空行: {:?}",
            r.markdown
        );
    }

    #[test]
    fn prefers_dense_content_over_navigation() {
        let html = r#"<html><body>
          <div class="nav"><a href="/1">链接一</a><a href="/2">链接二</a><a href="/3">链接三</a></div>
          <div class="content">
            <p>这是一段足够长的正文段落，用来验证打分函数会优先选择内容区而不是导航区。它需要有超过一百个字符的长度才能进入候选。</p>
            <p>这是另一段足够长的正文段落，进一步增加内容区的文本密度，确保它在所有候选容器中得分最高。</p>
          </div>
        </body></html>"#;
        let r = extract(html, "https://e.com");
        assert!(r.markdown.contains("验证打分函数"));
        assert!(!r.markdown.contains("链接一"), "导航不应被选中");
    }

    #[test]
    fn script_text_does_not_inflate_score() {
        // 一段巨大的内联 JS 不应让所在容器击败真正的正文容器
        let big_js = "var x = '填充填充填充填充填充';".repeat(200);
        let html = format!(
            r#"<html><body>
              <div class="wrapper"><script>{big_js}</script></div>
              <div class="real"><p>这才是真正的正文内容，长度足够通过一百个字符的最低门槛检查，继续补充文字。</p></div>
            </body></html>"#
        );
        let r = extract(&html, "https://e.com");
        assert!(r.markdown.contains("真正的正文内容"));
        assert!(!r.markdown.contains("填充填充"), "script 内容不应进入输出");
    }

    #[test]
    fn schema_relative_url_gets_scheme() {
        assert_eq!(
            absolutize("//cdn.example.com/a.js", reqwest::Url::parse(BASE).ok().as_ref()),
            "https://cdn.example.com/a.js"
        );
        assert_eq!(
            absolutize("data:image/png;base64,AA", reqwest::Url::parse(BASE).ok().as_ref()),
            "data:image/png;base64,AA"
        );
    }
}
