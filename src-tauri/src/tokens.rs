//! Token 估算。
//!
//! 记忆层有 3000 token 的硬上限，超限就必须淘汰，所以这里宁可**高估**——
//! 高估只会让记忆层保守一点，低估则会让上下文超出模型窗口。
//!
//! 不引入 `tiktoken-rs`：它需要联网下载 BPE 词表，桌面应用离线首次启动会失败；
//! 而这里只需要一个稳定、单调、偏差方向已知的估计值。

/// 估算一段文本的 token 数。
///
/// 按字符类别分档累加，系数取自各主流 BPE 词表在对应语料上的典型值，
/// 并统一向上取整。
pub fn estimate(text: &str) -> usize {
    let mut cjk: f64 = 0.0;
    let mut ascii_word: f64 = 0.0;
    let mut other: f64 = 0.0;

    for ch in text.chars() {
        if is_cjk(ch) {
            cjk += 1.0;
        } else if ch.is_ascii_alphanumeric() {
            ascii_word += 1.0;
        } else if ch.is_ascii_whitespace() {
            // 空白通常和前后的词合并，不单独计费
        } else {
            other += 1.0;
        }
    }

    // CJK：常见字 1 token，生僻字与词组切分后可达 2–3，取 1.6 作保守值。
    // ASCII：约 4 字符 / token，取 3.6 作保守值。
    // 标点与符号：约 2 字符 / token。
    let est = cjk * 1.6 + ascii_word / 3.6 + other / 2.0;

    // 每条独立文本至少有 1 个 token 的开销（角色标记、分隔符等）。
    (est.ceil() as usize).max(1)
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32,
        0x3040..=0x30FF      // 日文假名
        | 0x3400..=0x4DBF    // 扩展 A
        | 0x4E00..=0x9FFF    // 基本汉字
        | 0xF900..=0xFAFF    // 兼容汉字
        | 0xAC00..=0xD7AF    // 韩文音节
        | 0x20000..=0x2FA1F  // 扩展 B~
    )
}

/// 按预算裁剪文本，返回不超过 `budget` token 的前缀。
///
/// 用于把网页正文、附件内容塞进上下文前先限流。
pub fn truncate_to_budget(text: &str, budget: usize) -> (String, bool) {
    if estimate(text) <= budget {
        return (text.to_string(), false);
    }

    // 逐段累加，段落边界断开比字符截断更可读。
    let mut out = String::new();
    let mut used = 0usize;
    for para in text.split_inclusive('\n') {
        let cost = estimate(para);
        if used + cost > budget {
            break;
        }
        out.push_str(para);
        used += cost;
    }

    // 单段就超预算时，退化为按比例截断字符数。
    if out.is_empty() {
        let ratio = budget as f64 / estimate(text).max(1) as f64;
        let take = ((text.chars().count() as f64) * ratio * 0.95).floor() as usize;
        out = text.chars().take(take.max(1)).collect();
    }

    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_still_costs_one() {
        assert_eq!(estimate(""), 1);
    }

    #[test]
    fn chinese_costs_more_than_english_per_char() {
        let zh = estimate("这是一段中文文本");
        let en = estimate("this is english text");
        assert!(zh > en, "中文 {zh} 应高于同等长度英文 {en}");
    }

    #[test]
    fn estimate_is_monotonic() {
        let short = estimate("hello");
        let long = estimate("hello world, this is a longer sentence");
        assert!(long > short);
    }

    #[test]
    fn truncate_respects_budget() {
        let text = "第一段内容\n第二段内容\n第三段内容\n".repeat(50);
        let (out, truncated) = truncate_to_budget(&text, 100);
        assert!(truncated);
        assert!(estimate(&out) <= 100);
    }

    #[test]
    fn truncate_noop_within_budget() {
        let (out, truncated) = truncate_to_budget("短文本", 1000);
        assert!(!truncated);
        assert_eq!(out, "短文本");
    }

    #[test]
    fn truncate_handles_single_oversized_paragraph() {
        // 没有任何换行可切时，仍必须落在预算内
        let text = "啊".repeat(5000);
        let (out, truncated) = truncate_to_budget(&text, 50);
        assert!(truncated);
        assert!(!out.is_empty());
        assert!(estimate(&out) <= 50);
    }
}
