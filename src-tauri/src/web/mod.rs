//! 网络能力：关键词搜索、网页抓取、HTML→Markdown。

pub mod extract;
pub mod search;

pub use search::{search, SearchResult};

use std::time::Duration;

use crate::config::SearchConfig;
use crate::error::{AppError, AppResult};
use crate::tokens;

/// 抓取到的网页。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchedPage {
    pub url: String,
    /// 最终地址（跟随重定向后）。
    pub final_url: String,
    pub title: String,
    /// 已转成 Markdown 的正文。
    pub markdown: String,
    /// 正文是否因超出预算被截断。
    pub truncated: bool,
    pub content_type: String,
}

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// 抓取网页并把正文转成 Markdown。
pub async fn fetch_page(
    http: &reqwest::Client,
    url: &str,
    config: &SearchConfig,
) -> AppResult<FetchedPage> {
    let url = normalize_url(url)?;

    let resp = http
        .get(&url)
        .header("User-Agent", UA)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,text/plain;q=0.8,*/*;q=0.7",
        )
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .timeout(Duration::from_secs(config.timeout_secs.max(5)))
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        return Err(AppError::Network(format!(
            "抓取 {url} 失败：HTTP {}",
            status.as_u16()
        )));
    }

    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    // 先看 Content-Type，避免把二进制当文本读进来。
    if !content_type.is_empty()
        && !content_type.contains("text/")
        && !content_type.contains("json")
        && !content_type.contains("xml")
    {
        return Err(AppError::Parse(format!(
            "不支持的响应类型 {content_type}（只处理文本类页面）"
        )));
    }

    let body = resp.text().await?;

    // 纯文本 / JSON 直接透传，不必走 HTML 解析。
    let (title, markdown) = if content_type.contains("json")
        || content_type.contains("text/plain")
    {
        (String::new(), body.clone())
    } else if config.html_to_markdown {
        let ex = extract::extract(&body, &final_url);
        (ex.title, ex.markdown)
    } else {
        // 关闭 Markdown 转换时退化为纯文本，仍然剥掉 script/style。
        let ex = extract::extract(&body, &final_url);
        (ex.title, strip_markdown_syntax(&ex.markdown))
    };

    let (markdown, truncated) = tokens::truncate_to_budget(&markdown, config.max_page_chars);

    Ok(FetchedPage {
        url: url.clone(),
        final_url,
        title,
        markdown,
        truncated,
        content_type,
    })
}

/// 补全协议头，并做最基本的合法性检查。
fn normalize_url(raw: &str) -> AppResult<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::Config("URL 不能为空".into()));
    }

    let with_scheme = if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else if raw.contains("://") {
        return Err(AppError::Config(format!(
            "只支持 http/https，收到: {raw}"
        )));
    } else {
        format!("https://{raw}")
    };

    // 校验能否解析成合法 URL，避免把垃圾串交给 reqwest。
    reqwest::Url::parse(&with_scheme)
        .map_err(|e| AppError::Config(format!("非法 URL \"{raw}\": {e}")))?;

    Ok(with_scheme)
}

/// 把 Markdown 语法符号去掉，只留文字。
fn strip_markdown_syntax(md: &str) -> String {
    md.lines()
        .map(|line| {
            let t = line.trim_start();
            let t = t.trim_start_matches('#').trim_start();
            let t = t.trim_start_matches(['-', '*', '>']).trim_start();
            t.replace("**", "").replace("__", "").replace('`', "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 把搜索结果整理成给模型看的紧凑文本。
///
/// 只给标题 + 链接 + 摘要，正文由模型按需调用 `fetch_url` 获取，
/// 避免一次性把十几个网页全文塞进上下文。
pub fn render_search_results(query: &str, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("搜索「{query}」没有返回结果。");
    }

    let mut out = format!("搜索「{query}」共 {} 条结果：\n\n", results.len());
    for (i, r) in results.iter().enumerate() {
        out.push_str(&format!("{}. **{}**\n   {}\n", i + 1, r.title, r.url));
        if !r.snippet.is_empty() {
            out.push_str(&format!("   {}\n", r.snippet));
        }
        out.push('\n');
    }
    out.push_str("提示：如需详情，可用 fetch_url 抓取具体链接的正文。");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        assert_eq!(normalize_url("example.com").unwrap(), "https://example.com");
        assert_eq!(
            normalize_url("http://example.com/a").unwrap(),
            "http://example.com/a"
        );
        assert!(normalize_url("").is_err());
        assert!(normalize_url("ftp://example.com").is_err());
    }

    #[test]
    fn renders_search_results_readably() {
        let results = vec![
            SearchResult {
                title: "标题一".into(),
                url: "https://a.com".into(),
                snippet: "摘要一".into(),
                engine: "bing".into(),
            },
            SearchResult {
                title: "标题二".into(),
                url: "https://b.com".into(),
                snippet: String::new(),
                engine: "bing".into(),
            },
        ];
        let text = render_search_results("测试", &results);
        assert!(text.contains("共 2 条结果"));
        assert!(text.contains("1. **标题一**"));
        assert!(text.contains("https://b.com"));
        assert!(text.contains("fetch_url"), "应提示模型可进一步抓取");
    }

    #[test]
    fn empty_results_are_explicit() {
        let text = render_search_results("无结果查询", &[]);
        assert!(text.contains("没有返回结果"));
    }

    #[test]
    fn strips_markdown_syntax() {
        let md = "# 标题\n- 列表项\n**粗体**文字\n> 引用";
        let plain = strip_markdown_syntax(md);
        assert!(!plain.contains('#'));
        assert!(!plain.contains("**"));
        assert!(plain.contains("标题"));
        assert!(plain.contains("列表项"));
    }
}
