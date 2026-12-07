//! 记忆沉淀：回合结束后，用一次独立的小模型调用提炼值得长期保留的信息。
//!
//! 为什么不在主对话里让模型顺手记？因为那会把"完成任务"和"维护记忆"
//! 两件事混在同一个上下文里——模型正沉浸在任务细节中，很难判断什么
//! 才是跨会话有价值的信息。换一个干净的提示词、只看对话结果，判断更准。
//!
//! 这一步是**尽力而为**：失败只记日志，绝不能让已完成的主任务失败。

use crate::config::ModelProfile;
use crate::error::AppResult;
use crate::llm::types::{ChatMessage, ChatRequest};
use crate::llm;
use crate::storage::memory::MemoryCandidate;

/// 交给反思步骤的最大对话长度（字符）。信息量集中在后半段，
/// 太长只会拖慢速度并稀释判断力。
const MAX_TRANSCRIPT_CHARS: usize = 12_000;

/// 从本轮对话中提炼值得长期记住的信息。
///
/// 返回空 Vec 表示没有值得沉淀的内容——这是常见情况，
/// 因为记忆层容量有限，必须克制。
pub async fn reflect_for_memory(
    http: &reqwest::Client,
    profile: &ModelProfile,
    existing: &[String],
    transcript: &str,
) -> AppResult<Vec<MemoryCandidate>> {
    let system = "\
你负责维护一份**容量极小**（总计约 3000 token）的长期记忆。请从本轮对话中\
提炼真正值得跨会话保留的信息。

**应当记录**：
- 用户稳定的偏好（语言、风格、技术栈、工作习惯）
- 关于用户或其项目的持久事实（角色、项目背景、长期目标）
- 可复用的流程或约定
- 从失败中学到的、以后会再用到的经验

**不要记录**：
- 一次性的任务细节（「用户让我读 a.txt」）
- 从对话中显而易见、下次重新问一遍就知道的内容
- 已经存在于下方「已有记忆」中的内容
- 临时状态、寒暄、你的自我描述

严格标准：宁可少记。若无值得记录的内容，返回空数组。

只输出 JSON 数组，不要任何其他文字：
[{\"content\": \"一句话事实\", \"kind\": \"preference|fact|procedure|lesson\", \"importance\": 1-5}]

importance 参考：5=核心偏好或身份，4=重要且长期有效，3=一般有用，2=边缘，1=几乎无用（不如不记）。";

    let existing_block = if existing.is_empty() {
        "（记忆层目前为空）".to_string()
    } else {
        existing
            .iter()
            .map(|m| format!("- {m}"))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let user = format!(
        "## 已有记忆\n\n{}\n\n## 本轮对话\n\n{}",
        truncate(&existing_block, 3000),
        truncate(transcript, MAX_TRANSCRIPT_CHARS),
    );

    let request = ChatRequest {
        model: profile.model.clone(),
        messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
        stream: false,
        temperature: Some(0.0),
        max_tokens: Some(800),
        tools: None,
        tool_choice: None,
        stream_options: None,
    };

    let message = llm::complete(http, profile, &request).await?;
    let raw = message.content.unwrap_or_default();

    Ok(parse_candidates(&raw))
}

/// 解析候选记忆。格式不对时返回空列表——不记录总比记错好。
pub fn parse_candidates(raw: &str) -> Vec<MemoryCandidate> {
    let Some(json_str) = extract_json_array(raw) else {
        return Vec::new();
    };

    let Ok(items) = serde_json::from_str::<Vec<MemoryCandidate>>(&json_str) else {
        return Vec::new();
    };

    items
        .into_iter()
        .filter(|c| !c.content.trim().is_empty())
        .filter(|c| c.importance >= 2) // 1 分等于噪音，不如不存
        .collect()
}

/// 从可能夹带 Markdown 围栏或解释文字的文本中抠出第一个 JSON 数组。
fn extract_json_array(raw: &str) -> Option<String> {
    extract_balanced(raw, '[', ']')
}

/// 按括号配对扫描出第一个完整的 JSON 结构。
///
/// 直接找 `[...]` 会在字符串值里含方括号时截断（例如记忆内容里写了
/// 代码或路径），所以必须跟踪是否处于字符串字面量内部。
fn extract_balanced(raw: &str, open: char, close: char) -> Option<String> {
    let chars: Vec<char> = raw.chars().collect();
    let start = chars.iter().position(|c| *c == open)?;

    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (i, c) in chars.iter().enumerate().skip(start) {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            _ if in_string => {}
            c if *c == open => depth += 1,
            c if *c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(chars[start..=i].iter().collect());
                }
            }
            _ => {}
        }
    }

    None
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n…（已截断）");
    out
}

/// 校验模型是否可用，提前检查避免白跑一轮。
pub fn ensure_profile(profile: Option<&ModelProfile>) -> AppResult<&ModelProfile> {
    profile.ok_or_else(|| {
        crate::error::AppError::Config(
            "尚未配置模型服务，请先在「设置」中添加一个 OpenAI 兼容的模型端点".into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_memory_candidates() {
        let raw = r#"[{"content": "用户偏好中文", "kind": "preference", "importance": 5},
                      {"content": "项目用 Rust", "kind": "fact", "importance": 4}]"#;
        let c = parse_candidates(raw);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].content, "用户偏好中文");
    }

    #[test]
    fn candidates_wrapped_in_markdown_fence() {
        let raw = "分析完毕：\n```json\n[{\"content\":\"用户是后端工程师\",\"kind\":\"fact\",\"importance\":4}]\n```";
        let c = parse_candidates(raw);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn drops_low_importance_and_empty_candidates() {
        let raw = r#"[{"content": "无关紧要的琐事", "importance": 1},
                      {"content": "   ", "importance": 5},
                      {"content": "值得留下", "importance": 3}]"#;
        let c = parse_candidates(raw);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].content, "值得留下");
    }

    #[test]
    fn empty_array_yields_no_candidates() {
        assert!(parse_candidates("[]").is_empty());
        assert!(parse_candidates("没有值得记录的内容").is_empty());
    }

    #[test]
    fn malformed_candidates_are_dropped_not_fatal() {
        // 缺 kind 字段时应使用默认值而不是整体失败
        let raw = r#"[{"content": "只有内容字段", "importance": 3}]"#;
        let c = parse_candidates(raw);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, "fact", "缺省类别应为 fact");
    }

    #[test]
    fn ensure_profile_reports_missing_model() {
        let err = ensure_profile(None).unwrap_err();
        assert!(err.to_string().contains("尚未配置模型"));
    }

    #[test]
    fn balanced_extraction_ignores_brackets_in_escaped_strings() {
        let raw = r#"prefix ["he said \"]\" ok"] suffix"#;
        let got = extract_json_array(raw).unwrap();
        assert_eq!(got, r#"["he said \"]\" ok"]"#);
    }

    #[test]
    fn tracks_string_state_across_nested_arrays() {
        // 内容里含方括号时不能提前截断
        let raw = r#"[{"content": "数组是 [1,2,3] 这种", "importance": 3}]"#;
        let c = parse_candidates(raw);
        assert_eq!(c.len(), 1);
        assert!(c[0].content.contains("[1,2,3]"));
    }
}
