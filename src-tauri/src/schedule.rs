//! 极简 cron 表达式解析与下一次触发时间计算。
//!
//! 支持 5 段（分 时 日 月 周）与 6 段（秒 分 时 日 月 周）两种写法，
//! 字段语法支持 `*`、`a`、`a-b`、`a,b,c`、`*/n`、`a-b/n`。
//!
//! 日 / 周字段遵循标准 cron 语义：**两者都受限时取并集**，
//! 只受限其一时按该字段过滤。这一点常被误解，故在测试中固化。

use chrono::{Datelike, Local, TimeZone, Timelike};

use crate::error::{AppError, AppResult};

/// 一个 cron 字段展开后的位集合。最大范围 0–59，用 u64 足够。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    bits: u64,
    /// 该字段是否被显式限制（非 `*`）。用于日 / 周的并集语义判定。
    restricted: bool,
}

impl Field {
    fn contains(&self, v: u32) -> bool {
        v < 64 && (self.bits >> v) & 1 == 1
    }

    fn values(&self) -> impl Iterator<Item = u32> + '_ {
        (0u32..64).filter(move |v| self.contains(*v))
    }

    fn is_empty(&self) -> bool {
        self.bits == 0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CronExpr {
    seconds: Field,
    minutes: Field,
    hours: Field,
    days_of_month: Field,
    months: Field,
    days_of_week: Field,
}

impl CronExpr {
    pub fn parse(expr: &str) -> AppResult<Self> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        let (sec, min, hour, dom, mon, dow) = match parts.len() {
            5 => ("0", parts[0], parts[1], parts[2], parts[3], parts[4]),
            6 => (parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]),
            n => {
                return Err(AppError::Config(format!(
                    "cron 表达式需要 5 或 6 段，当前 {n} 段: \"{expr}\""
                )))
            }
        };

        let e = Self {
            seconds: parse_field(sec, 0, 59)?,
            minutes: parse_field(min, 0, 59)?,
            hours: parse_field(hour, 0, 23)?,
            days_of_month: parse_field(dom, 1, 31)?,
            months: parse_field(mon, 1, 12)?,
            // 允许 7 表示周日（部分实现如此），在 parse_field 里归一到 0。
            days_of_week: parse_field(dow, 0, 6)?,
        };

        if e.seconds.is_empty()
            || e.minutes.is_empty()
            || e.hours.is_empty()
            || e.days_of_month.is_empty()
            || e.months.is_empty()
            || e.days_of_week.is_empty()
        {
            return Err(AppError::Config(format!("cron 表达式存在空字段: \"{expr}\"")));
        }

        Ok(e)
    }

    /// 计算严格晚于 `after_ms` 的下一个触发时刻（毫秒时间戳，本地时区）。
    ///
    /// 最多向前搜索 4 年（覆盖 2 月 29 日这类罕见组合）；
    /// 找不到返回 `None`。
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        let after = Local.timestamp_millis_opt(after_ms).single()?;

        // 从下一秒开始找，保证结果严格大于 after。
        let start = after.with_nanosecond(0)?.with_second(after.second())? + chrono::Duration::seconds(1);

        // 按天推进：先定位匹配的日期，再在当天内用字段集合直接枚举时分秒，
        // 避免逐秒暴力扫描一年（会有三千万次迭代）。
        let mut day = start.date_naive();
        let start_date = day;

        loop {
            let elapsed_days = (day - start_date).num_days();
            if elapsed_days > 366 * 4 {
                return None;
            }

            if self.matches_date(day) {
                let first_day = elapsed_days == 0;
                let lo_h = if first_day { start.hour() } else { 0 };
                let lo_m = if first_day { start.minute() } else { 0 };
                let lo_s = if first_day { start.second() } else { 0 };

                if let Some(hit) = self.first_time_on(day, lo_h, lo_m, lo_s) {
                    return Some(hit);
                }
            }

            day = day.succ_opt()?;
        }
    }

    /// 在指定日期内，找出第一个不早于 (lo_h, lo_m, lo_s) 的时刻。
    fn first_time_on(
        &self,
        day: chrono::NaiveDate,
        lo_h: u32,
        lo_m: u32,
        lo_s: u32,
    ) -> Option<i64> {
        for h in self.hours.values() {
            if h < lo_h {
                continue;
            }
            let m_floor = if h == lo_h { lo_m } else { 0 };
            for m in self.minutes.values() {
                if m < m_floor {
                    continue;
                }
                let s_floor = if h == lo_h && m == lo_m { lo_s } else { 0 };
                for s in self.seconds.values() {
                    if s < s_floor {
                        continue;
                    }
                    let naive = day.and_hms_opt(h, m, s)?;
                    // 本地时区在夏令时切换时可能出现不存在的时刻，此时跳过。
                    if let Some(dt) = Local.from_local_datetime(&naive).single() {
                        return Some(dt.timestamp_millis());
                    }
                }
            }
        }
        None
    }

    /// 日期是否匹配（含日 / 周字段的并集语义）。
    fn matches_date(&self, day: chrono::NaiveDate) -> bool {
        if !self.months.contains(day.month()) {
            return false;
        }

        let dom_ok = self.days_of_month.contains(day.day());
        // chrono 的 weekday: Mon=0..Sun=6；cron 用 Sun=0..Sat=6。
        let cron_dow = day.weekday().num_days_from_sunday();
        let dow_ok = self.days_of_week.contains(cron_dow);

        match (self.days_of_month.restricted, self.days_of_week.restricted) {
            // 两者都受限 → 并集（标准 cron 行为）
            (true, true) => dom_ok || dow_ok,
            (true, false) => dom_ok,
            (false, true) => dow_ok,
            (false, false) => true,
        }
    }

    /// 人类可读的下次触发描述，用于界面展示。
    pub fn describe(&self) -> String {
        let sec = if self.seconds.restricted {
            format!("第 {} 秒", join(&self.seconds))
        } else {
            "每秒".into()
        };
        format!(
            "{} {} {} {} {}",
            sec,
            describe_field(&self.minutes, "分"),
            describe_field(&self.hours, "时"),
            describe_field(&self.days_of_month, "日"),
            describe_field(&self.months, "月"),
        )
    }
}

fn join(f: &Field) -> String {
    f.values()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn describe_field(f: &Field, unit: &str) -> String {
    if !f.restricted {
        format!("每{unit}")
    } else {
        format!("{unit}={}", join(f))
    }
}

/// 解析单个字段。`min`–`max` 为闭区间。
fn parse_field(raw: &str, min: u32, max: u32) -> AppResult<Field> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::Config("cron 字段为空".into()));
    }

    let restricted = raw != "*";
    let mut bits: u64 = 0;

    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(AppError::Config(format!("cron 字段 \"{raw}\" 含空项")));
        }

        // 拆出可选的步长： <range>/<step>
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step: u32 = s
                    .trim()
                    .parse()
                    .map_err(|_| AppError::Config(format!("非法步长 \"{s}\" in \"{raw}\"")))?;
                if step == 0 {
                    return Err(AppError::Config(format!("步长不能为 0: \"{raw}\"")));
                }
                (r.trim(), step)
            }
            None => (part, 1),
        };

        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            let a = parse_num(a, min, max, raw)?;
            let b = parse_num(b, min, max, raw)?;
            if a > b {
                return Err(AppError::Config(format!(
                    "cron 区间起止颠倒: \"{range}\""
                )));
            }
            (a, b)
        } else {
            let v = parse_num(range, min, max, raw)?;
            // 单值带步长时（如 5/10）按 "从 5 到字段最大值" 展开，与常见实现一致。
            if step > 1 {
                (v, max)
            } else {
                (v, v)
            }
        };

        let mut v = lo;
        while v <= hi {
            bits |= 1u64 << v;
            v += step;
        }
    }

    if bits == 0 {
        return Err(AppError::Config(format!("cron 字段 \"{raw}\" 未匹配任何取值")));
    }

    Ok(Field { bits, restricted })
}

fn parse_num(s: &str, min: u32, max: u32, ctx: &str) -> AppResult<u32> {
    let s = s.trim();
    let v: u32 = s
        .parse()
        .map_err(|_| AppError::Config(format!("非法数值 \"{s}\" in \"{ctx}\"")))?;

    // 周日既可写 0 也可写 7，归一到 0。
    let v = if min == 0 && max == 6 && v == 7 { 0 } else { v };

    if v < min || v > max {
        return Err(AppError::Config(format!(
            "数值 {v} 超出范围 {min}-{max} in \"{ctx}\""
        )));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn next(expr: &str, from: i64) -> i64 {
        CronExpr::parse(expr).unwrap().next_after(from).unwrap()
    }

    #[test]
    fn every_minute() {
        let from = at(2026, 3, 10, 8, 30);
        assert_eq!(next("* * * * *", from), from + 60_000);
    }

    #[test]
    fn daily_at_fixed_time() {
        let from = at(2026, 3, 10, 8, 30);
        // 每天 9:00
        assert_eq!(next("0 9 * * *", from), at(2026, 3, 10, 9, 0));
        // 今天 9:00 已过 → 明天
        let from2 = at(2026, 3, 10, 10, 0);
        assert_eq!(next("0 9 * * *", from2), at(2026, 3, 11, 9, 0));
    }

    #[test]
    fn step_syntax() {
        let from = at(2026, 3, 10, 8, 30);
        // 每 15 分钟
        assert_eq!(next("*/15 * * * *", from), at(2026, 3, 10, 8, 45));
    }

    #[test]
    fn range_and_list() {
        let from = at(2026, 3, 10, 8, 30);
        // 9-18 点之间的每小时 0 分
        let e = CronExpr::parse("0 9-18 * * *").unwrap();
        assert_eq!(e.next_after(from).unwrap(), at(2026, 3, 10, 9, 0));

        let e2 = CronExpr::parse("0 10,14,16 * * *").unwrap();
        assert_eq!(e2.next_after(from).unwrap(), at(2026, 3, 10, 10, 0));
    }

    #[test]
    fn six_field_seconds() {
        let from = at(2026, 3, 10, 8, 30);
        // 每 30 秒
        assert_eq!(next("*/30 * * * * *", from), from + 30_000);
    }

    #[test]
    fn dom_and_dow_are_union_not_intersection() {
        // 2026-03-10 是周二。表达式 "0 0 13 * 0" = 每月 13 号 **或** 每周日。
        // 3/13 是周五（非周日）却应当命中 —— 这正是并集语义的判别点：
        // 若误实现为交集，则要等到"既是 13 号又是周日"的日子才会触发。
        let e = CronExpr::parse("0 0 13 * 0").unwrap();
        let got = e.next_after(at(2026, 3, 10, 12, 0)).unwrap();
        assert_eq!(got, at(2026, 3, 13, 0, 0));

        // 对照：3/13 是周五，说明确实不是靠 dow 命中的。
        assert_eq!(
            chrono::NaiveDate::from_ymd_opt(2026, 3, 13).unwrap().weekday(),
            chrono::Weekday::Fri
        );
    }

    #[test]
    fn only_dow_restricted_ignores_dom() {
        // 2026-03-10 周二 → 下一个周一 3/16
        let e = CronExpr::parse("0 0 * * 1").unwrap();
        let got = e.next_after(at(2026, 3, 10, 12, 0)).unwrap();
        assert_eq!(got, at(2026, 3, 16, 0, 0));
    }

    #[test]
    fn sunday_accepts_both_0_and_7() {
        let a = CronExpr::parse("0 0 * * 0").unwrap();
        let b = CronExpr::parse("0 0 * * 7").unwrap();
        let from = at(2026, 3, 10, 12, 0);
        assert_eq!(a.next_after(from), b.next_after(from));
    }

    #[test]
    fn leap_day_found_within_bound() {
        // 2 月 29 日：从 2026 年找，应命中 2028-02-29
        let e = CronExpr::parse("0 0 29 2 *").unwrap();
        let got = e.next_after(at(2026, 3, 1, 0, 0)).unwrap();
        assert_eq!(got, at(2028, 2, 29, 0, 0));
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "* * *",
            "* * * * * * *",
            "60 * * * *",
            "*/0 * * * *",
            "abc * * * *",
            "0 0 32 * *",
            "0 0 * 13 *",
            "5-1 * * * *",
        ] {
            assert!(
                CronExpr::parse(bad).is_err(),
                "应当拒绝非法表达式: {bad:?}"
            );
        }
    }

    #[test]
    fn next_is_strictly_after() {
        // 恰好落在触发点上时，必须返回下一次而非同一时刻，
        // 否则任务会被反复触发。
        let hit = at(2026, 3, 10, 9, 0);
        assert!(next("0 9 * * *", hit) > hit);
    }
}
