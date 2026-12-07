//! 联网冒烟测试：真实执行一次「搜索 → 抓取 → HTML 转 Markdown」。
//!
//! 运行：cargo run --example web_probe -- "查询关键词"
//!
//! 单元测试用固定 HTML 验证解析逻辑，这个例子则验证真实网络下的
//! 端到端链路是否通（选择器是否仍匹配、内容是否被正确提取）。

use zichen_work_lib::config::SearchConfig;
use zichen_work_lib::web;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let query = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Rust 异步编程".to_string());

    let http = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()?;

    println!("=== 1. 搜索「{query}」===");
    let results = web::search(&http, &query, 5).await?;
    println!("命中 {} 条结果", results.len());
    for (i, r) in results.iter().enumerate() {
        println!("\n[{}] [{}] {}", i + 1, r.engine, r.title);
        println!("    {}", r.url);
        if !r.snippet.is_empty() {
            println!("    {}", r.snippet.chars().take(120).collect::<String>());
        }
    }

    if results.is_empty() {
        println!("\n搜索没有结果，跳过抓取阶段。");
        return Ok(());
    }

    println!("\n=== 2. 渲染成注入上下文的文本 ===");
    let rendered = web::render_search_results(&query, &results);
    println!("{}", rendered.chars().take(600).collect::<String>());
    println!("...（共 {} 字符）", rendered.chars().count());

    println!("\n=== 3. 抓取首条结果的正文并转 Markdown ===");
    let target = &results[0].url;
    println!("目标: {target}");

    let cfg = SearchConfig::default();
    match web::fetch_page(&http, target, &cfg).await {
        Ok(page) => {
            println!("标题: {}", page.title);
            println!("最终地址: {}", page.final_url);
            println!("Content-Type: {}", page.content_type);
            println!("正文 {} 字符，截断={}", page.markdown.chars().count(), page.truncated);
            println!("\n--- Markdown 正文前 800 字符 ---");
            println!("{}", page.markdown.chars().take(800).collect::<String>());

            let has_md = page.markdown.contains("# ")
                || page.markdown.contains("- ")
                || page.markdown.contains('[');
            println!("\n包含 Markdown 语法标记: {has_md}");
        }
        Err(e) => println!("抓取失败: {e}"),
    }

    Ok(())
}
