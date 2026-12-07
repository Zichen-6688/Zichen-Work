//! 关键词网络搜索。
//!
//! Bing 的官方 Web Search API 已于 2025 年停售，因此这里直接抓取
//! `bing.com/search` 的结果页并解析。为降低被反爬拦截的概率：
//! 使用真实浏览器 UA、带上 Accept-Language、并对失败自动回退到
//! DuckDuckGo 的 HTML 端点。任一引擎可用即可，不依赖单一来源。

use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    /// 结果来自哪个引擎，便于排查。
    #[serde(default)]
    pub engine: String,
}

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// 依次尝试多个引擎，返回第一个成功且非空的结果集。
pub async fn search(
    http: &reqwest::Client,
    query: &str,
    max_results: usize,
) -> AppResult<Vec<SearchResult>> {
    let query = query.trim();
    if query.is_empty() {
        return Err(AppError::Config("搜索关键词不能为空".into()));
    }

    let mut errors: Vec<String> = Vec::new();

    for engine in [Engine::Bing, Engine::DuckDuckGo] {
        match engine.run(http, query, max_results).await {
            Ok(results) if !results.is_empty() => return Ok(results),
            Ok(_) => errors.push(format!("{}: 返回 0 条结果", engine.name())),
            Err(e) => errors.push(format!("{}: {e}", engine.name())),
        }
    }

    Err(AppError::Network(format!(
        "所有搜索引擎均失败 — {}",
        errors.join("; ")
    )))
}

#[derive(Debug, Clone, Copy)]
enum Engine {
    Bing,
    DuckDuckGo,
}

impl Engine {
    fn name(&self) -> &'static str {
        match self {
            Engine::Bing => "Bing",
            Engine::DuckDuckGo => "DuckDuckGo",
        }
    }

    async fn run(
        &self,
        http: &reqwest::Client,
        query: &str,
        max: usize,
    ) -> AppResult<Vec<SearchResult>> {
        let (url, referer) = match self {
            Engine::Bing => (
                format!(
                    "https://www.bing.com/search?q={}&count={}&setlang=zh-CN&ensearch=0",
                    urlencode(query),
                    max.max(10)
                ),
                "https://www.bing.com/",
            ),
            Engine::DuckDuckGo => (
                format!("https://html.duckduckgo.com/html/?q={}", urlencode(query)),
                "https://duckduckgo.com/",
            ),
        };

        let resp = http
            .get(&url)
            .header("User-Agent", UA)
            .header(
                "Accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .header("Referer", referer)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Network(format!("HTTP {}", status.as_u16())));
        }

        let body = resp.text().await?;
        let results = match self {
            Engine::Bing => parse_bing(&body, max),
            Engine::DuckDuckGo => parse_ddg(&body, max),
        };
        Ok(results)
    }
}

/// 解析 Bing 结果页。
fn parse_bing(html: &str, max: usize) -> Vec<SearchResult> {
    let doc = Html::parse_document(html);

    // Bing 的每条自然结果都在 <li class="b_algo"> 里。
    let Ok(item_sel) = Selector::parse("li.b_algo") else {
        return Vec::new();
    };
    let Ok(link_sel) = Selector::parse("h2 a") else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in doc.select(&item_sel) {
        let Some(a) = item.select(&link_sel).next() else {
            continue;
        };
        let title = a.text().collect::<String>().trim().to_string();
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let url = decode_bing_redirect(href);

        if title.is_empty() || url.is_empty() {
            continue;
        }

        out.push(SearchResult {
            title,
            url,
            snippet: snippet_of(&item),
            engine: "bing".into(),
        });

        if out.len() >= max {
            break;
        }
    }
    out
}

/// 取结果块的摘要文字。Bing 的摘要容器类名多变，按优先级逐个试。
fn snippet_of(item: &scraper::ElementRef<'_>) -> String {
    for sel in [
        "p.b_lineclamp4",
        "p.b_lineclamp3",
        "p.b_lineclamp2",
        "div.b_caption p",
        "div.b_caption",
        "p",
    ] {
        let Ok(selector) = Selector::parse(sel) else {
            continue;
        };
        if let Some(el) = item.select(&selector).next() {
            let text = el.text().collect::<String>().trim().to_string();
            if text.len() > 20 {
                return truncate_chars(&text, 400);
            }
        }
    }
    String::new()
}

/// 解析 DuckDuckGo 的 HTML 端点结果。
fn parse_ddg(html: &str, max: usize) -> Vec<SearchResult> {
    let doc = Html::parse_document(html);
    let Ok(item_sel) = Selector::parse("div.result, div.web-result") else {
        return Vec::new();
    };
    let Ok(link_sel) = Selector::parse("a.result__a") else {
        return Vec::new();
    };
    let Ok(snip_sel) = Selector::parse("a.result__snippet, div.result__snippet") else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in doc.select(&item_sel) {
        let Some(a) = item.select(&link_sel).next() else {
            continue;
        };
        let title = a.text().collect::<String>().trim().to_string();
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        if title.is_empty() {
            continue;
        }

        out.push(SearchResult {
            title,
            url: decode_ddg_redirect(href),
            snippet: item
                .select(&snip_sel)
                .next()
                .map(|e| truncate_chars(e.text().collect::<String>().trim(), 400))
                .unwrap_or_default(),
            engine: "duckduckgo".into(),
        });

        if out.len() >= max {
            break;
        }
    }
    out
}

/// Bing 把外链包在 `/ck/a?...&u=a1<base64url>` 里，需要解出真实地址。
fn decode_bing_redirect(href: &str) -> String {
    if href.starts_with("http") && !href.contains("bing.com/ck/") {
        return href.to_string();
    }

    let Some(query) = href.split_once('?').map(|(_, q)| q) else {
        return href.to_string();
    };

    for pair in query.split('&') {
        let Some(value) = pair.strip_prefix("u=") else {
            continue;
        };
        // 形如 a1aHR0cHM6Ly8... —— 前缀 "a1" 之后才是 base64。
        let encoded = value.strip_prefix("a1").unwrap_or(value);
        if let Some(decoded) = base64url_decode(encoded) {
            if decoded.starts_with("http") {
                return decoded;
            }
        }
    }

    href.to_string()
}

/// DuckDuckGo 用 `/l/?uddg=<urlencoded>` 包装外链。
fn decode_ddg_redirect(href: &str) -> String {
    if href.starts_with("http") && !href.contains("duckduckgo.com/l/") {
        return href.to_string();
    }
    if let Some(rest) = href.split("uddg=").nth(1) {
        let raw = rest.split('&').next().unwrap_or(rest);
        return urldecode(raw);
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    href.to_string()
}

/// 无依赖的 base64url 解码（Bing 用 URL-safe 字符集，且常省略 padding）。
fn base64url_decode(input: &str) -> Option<String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    let mut lookup = [255u8; 256];
    for (i, c) in TABLE.iter().enumerate() {
        lookup[*c as usize] = i as u8;
    }

    let mut bytes = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;

    for ch in input.bytes() {
        let v = lookup[ch as usize];
        if v == 255 {
            // 遇到非法字符（如 padding '='）即结束
            break;
        }
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buf >> bits) as u8);
        }
    }

    String::from_utf8(bytes).ok()
}

fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 最小化的 URL 编码：只编码会破坏 query 的字符。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bing_results() {
        let html = r#"
        <html><body><ol id="b_results">
          <li class="b_algo">
            <h2><a href="https://example.com/one">第一个结果标题</a></h2>
            <div class="b_caption"><p class="b_lineclamp2">这是第一个结果的摘要内容，足够长以通过长度阈值检查。</p></div>
          </li>
          <li class="b_algo">
            <h2><a href="https://example.com/two">第二个结果标题</a></h2>
            <div class="b_caption"><p>这是第二个结果的摘要内容，同样足够长以通过检查。</p></div>
          </li>
        </ol></body></html>"#;

        let r = parse_bing(html, 10);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].title, "第一个结果标题");
        assert_eq!(r[0].url, "https://example.com/one");
        assert!(r[0].snippet.contains("第一个结果的摘要"));
        assert_eq!(r[0].engine, "bing");
    }

    #[test]
    fn respects_max_results() {
        let items: String = (0..10)
            .map(|i| {
                format!(
                    r#"<li class="b_algo"><h2><a href="https://e.com/{i}">标题{i}</a></h2>
                       <p>摘要内容{i}，需要足够长才能被采纳为有效摘要文本。</p></li>"#
                )
            })
            .collect();
        let html = format!("<html><body><ol>{items}</ol></body></html>");
        assert_eq!(parse_bing(&html, 3).len(), 3);
    }

    #[test]
    fn decodes_bing_redirect_wrapper() {
        // "https://example.com/x" 的 base64url（a1 前缀）
        let wrapped = "https://www.bing.com/ck/a?!&&p=abc&u=a1aHR0cHM6Ly9leGFtcGxlLmNvbS94&ntb=1";
        assert_eq!(decode_bing_redirect(wrapped), "https://example.com/x");
    }

    #[test]
    fn passes_through_plain_urls() {
        assert_eq!(
            decode_bing_redirect("https://example.com/direct"),
            "https://example.com/direct"
        );
    }

    #[test]
    fn decodes_ddg_redirect() {
        let wrapped = "//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fy&rut=z";
        assert_eq!(decode_ddg_redirect(wrapped), "https://example.com/y");
    }

    #[test]
    fn parses_ddg_results() {
        let html = r#"
        <html><body>
          <div class="result web-result">
            <a class="result__a" href="https://example.com/ddg">DDG 结果标题</a>
            <a class="result__snippet">这是 DDG 的摘要内容。</a>
          </div>
        </body></html>"#;
        let r = parse_ddg(html, 5);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].url, "https://example.com/ddg");
        assert_eq!(r[0].engine, "duckduckgo");
    }

    #[test]
    fn base64url_roundtrip() {
        assert_eq!(
            base64url_decode("aHR0cHM6Ly9leGFtcGxlLmNvbQ").unwrap(),
            "https://example.com"
        );
    }

    #[test]
    fn urlencode_escapes_query_breaks() {
        assert_eq!(urlencode("你好 world&x=1"), "%E4%BD%A0%E5%A5%BD+world%26x%3D1");
    }

    #[test]
    fn urldecode_handles_plus_and_percent() {
        assert_eq!(urldecode("a+b%20c"), "a b c");
        // 不完整的百分号转义不应 panic
        assert_eq!(urldecode("100%"), "100%");
    }

    #[test]
    fn empty_query_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let r = rt.block_on(search(&http, "   ", 5));
        assert!(r.is_err());
    }
}
