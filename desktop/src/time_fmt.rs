// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Lightweight zero-dependency SoundCloud upload timestamp parser and bilingual relative age formatter.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::i18n::Language;

/// Parses a SoundCloud `created_at` or `display_date` string into Unix epoch seconds (UTC).
///
/// Supports both:
/// - ISO-8601 / RFC 3339: `"2024-03-15T14:22:10Z"`, `"2024-03-15T14:22:10.123Z"`,
///   `"2024-03-15T14:22:10+00:00"`, `"2024-03-15T16:22:10+02:00"`
/// - Legacy SoundCloud format: `"2019/05/12 18:30:00 +0000"`, `"2019/05/12 18:30:00 -0500"`
pub fn parse_soundcloud_timestamp_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 10 {
        return None;
    }
    let bytes = s.as_bytes();
    let sep = bytes[4];
    if (sep != b'-' && sep != b'/') || bytes[7] != sep {
        return None;
    }
    let year = parse_i64_digits(&bytes[0..4])?;
    let month = parse_u32_digits(&bytes[5..7])?;
    let day = parse_u32_digits(&bytes[8..10])?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if day > days_in_month(year, month) {
        return None;
    }

    let mut hour = 0u32;
    let mut minute = 0u32;
    let mut second = 0u32;
    let mut tz_offset_secs = 0i64;

    if s.len() >= 19 && matches!(bytes[10], b'T' | b't' | b' ') && bytes[13] == b':' && bytes[16] == b':' {
        hour = parse_u32_digits(&bytes[11..13])?;
        minute = parse_u32_digits(&bytes[14..16])?;
        second = parse_u32_digits(&bytes[17..19])?;
        if hour > 23 || minute > 59 || second > 60 {
            return None;
        }
        let mut tail = s[19..].trim_start();
        if let Some(after_dot) = tail.strip_prefix('.') {
            let frac_len = after_dot
                .bytes()
                .take_while(|b| b.is_ascii_digit())
                .count();
            tail = after_dot[frac_len..].trim_start();
        }
        if let Some(sign) = tail.bytes().next().filter(|&b| b == b'+' || b == b'-') {
            let tz = &tail[1..];
            let (tz_h, tz_m) = if tz.len() >= 5 && tz.as_bytes()[2] == b':' {
                (
                    parse_u32_digits(&tz.as_bytes()[0..2])?,
                    parse_u32_digits(&tz.as_bytes()[3..5])?,
                )
            } else if tz.len() >= 4 {
                (
                    parse_u32_digits(&tz.as_bytes()[0..2])?,
                    parse_u32_digits(&tz.as_bytes()[2..4])?,
                )
            } else {
                return None;
            };
            if tz_h > 23 || tz_m > 59 {
                return None;
            }
            let mag = (tz_h as i64) * 3600 + (tz_m as i64) * 60;
            tz_offset_secs = if sign == b'+' { mag } else { -mag };
        }
    }

    let days = days_from_civil(year, month, day);
    let utc_secs = days * 86_400 + (hour as i64) * 3600 + (minute as i64) * 60 + (second as i64)
        - tz_offset_secs;
    Some(utc_secs)
}

/// Formats a SoundCloud upload timestamp as a compact localized relative age
/// (e.g. `"3d ago"`, `"6mo ago"`, `"2y ago"` or `"3 ngày trước"`, `"6 tháng trước"`).
pub fn format_relative_upload_age(raw: &str, lang: Language) -> Option<String> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    format_relative_upload_age_at(raw, now_secs, lang)
}

pub fn format_relative_upload_age_at(raw: &str, now_secs: i64, lang: Language) -> Option<String> {
    let ts = parse_soundcloud_timestamp_secs(raw)?;
    let diff = now_secs.saturating_sub(ts);
    if diff < 60 {
        return Some(match lang {
            Language::English => "Just now".to_string(),
            Language::Vietnamese => "Vừa xong".to_string(),
            Language::German => "Gerade eben".to_string(),
            Language::Russian => "Только что".to_string(),
            Language::Spanish => "Ahora mismo".to_string(),
            Language::ChineseSimplified => "刚刚".to_string(),
        });
    }
    const MINUTE: i64 = 60;
    const HOUR: i64 = 3_600;
    const DAY: i64 = 86_400;
    const WEEK: i64 = 7 * DAY;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;

    let label = if diff < HOUR {
        let m = diff / MINUTE;
        match lang {
            Language::English => format!("{m}m ago"),
            Language::Vietnamese => format!("{m} phút trước"),
            Language::German => format!("vor {m} Min."),
            Language::Russian => format!("{m} мин. назад"),
            Language::Spanish => format!("hace {m} min"),
            Language::ChineseSimplified => format!("{m} 分钟前"),
        }
    } else if diff < DAY {
        let h = diff / HOUR;
        match lang {
            Language::English => format!("{h}h ago"),
            Language::Vietnamese => format!("{h} giờ trước"),
            Language::German => format!("vor {h} Std."),
            Language::Russian => format!("{h} ч. назад"),
            Language::Spanish => format!("hace {h} h"),
            Language::ChineseSimplified => format!("{h} 小时前"),
        }
    } else if diff < WEEK {
        let d = diff / DAY;
        match lang {
            Language::English => format!("{d}d ago"),
            Language::Vietnamese => format!("{d} ngày trước"),
            Language::German => format!("vor {d} T."),
            Language::Russian => format!("{d} дн. назад"),
            Language::Spanish => format!("hace {d} d"),
            Language::ChineseSimplified => format!("{d} 天前"),
        }
    } else if diff < MONTH {
        let w = diff / WEEK;
        match lang {
            Language::English => format!("{w}w ago"),
            Language::Vietnamese => format!("{w} tuần trước"),
            Language::German => format!("vor {w} Wo."),
            Language::Russian => format!("{w} нед. назад"),
            Language::Spanish => format!("hace {w} sem"),
            Language::ChineseSimplified => format!("{w} 周前"),
        }
    } else if diff < YEAR {
        let mo = (diff / MONTH).max(1);
        match lang {
            Language::English => format!("{mo}mo ago"),
            Language::Vietnamese => format!("{mo} tháng trước"),
            Language::German => format!("vor {mo} Mon."),
            Language::Russian => format!("{mo} мес. назад"),
            Language::Spanish => format!("hace {mo} mes"),
            Language::ChineseSimplified => format!("{mo} 个月前"),
        }
    } else {
        let y = diff / YEAR;
        match lang {
            Language::English => format!("{y}y ago"),
            Language::Vietnamese => format!("{y} năm trước"),
            Language::German => format!("vor {y} J."),
            Language::Russian => format!("{y} г. назад"),
            Language::Spanish => format!("hace {y} a"),
            Language::ChineseSimplified => format!("{y} 年前"),
        }
    };
    Some(label)
}

fn parse_u32_digits(bytes: &[u8]) -> Option<u32> {
    let mut val = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (b - b'0') as u32;
    }
    Some(val)
}

fn parse_i64_digits(bytes: &[u8]) -> Option<i64> {
    let mut val = 0i64;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (b - b'0') as i64;
    }
    Some(val)
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm returning days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Returns `(month, day)` in UTC (`1..=12`, `1..=31`) using zero external dependencies.
pub fn today_month_day() -> (u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    month_day_from_unix_secs(secs)
}

fn month_day_from_unix_secs(secs: i64) -> (u32, u32) {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso8601_and_legacy_soundcloud_timestamps() {
        assert_eq!(parse_soundcloud_timestamp_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_soundcloud_timestamp_secs("2024-03-15T14:22:10Z"),
            Some(1_710_512_530)
        );
        assert_eq!(
            parse_soundcloud_timestamp_secs("2024-03-15T16:22:10+02:00"),
            Some(1_710_512_530)
        );
        assert_eq!(
            parse_soundcloud_timestamp_secs("2024/03/15 14:22:10 +0000"),
            Some(1_710_512_530)
        );
        assert_eq!(
            parse_soundcloud_timestamp_secs("2024-03-15T14:22:10.999Z"),
            Some(1_710_512_530)
        );
        assert_eq!(parse_soundcloud_timestamp_secs("not-a-date"), None);
        assert_eq!(parse_soundcloud_timestamp_secs("2023-02-29T00:00:00Z"), None);
    }

    #[test]
    fn formats_relative_upload_age_in_english_and_vietnamese() {
        let base = parse_soundcloud_timestamp_secs("2024-03-15T12:00:00Z").unwrap();
        assert_eq!(
            format_relative_upload_age_at("2024-03-15T12:00:00Z", base + 30, Language::English)
                .as_deref(),
            Some("Just now")
        );
        assert_eq!(
            format_relative_upload_age_at("2024-03-15T12:00:00Z", base + 30, Language::Vietnamese)
                .as_deref(),
            Some("Vừa xong")
        );
        assert_eq!(
            format_relative_upload_age_at(
                "2024-03-15T12:00:00Z",
                base + 5 * 86_400,
                Language::English
            )
            .as_deref(),
            Some("5d ago")
        );
        assert_eq!(
            format_relative_upload_age_at(
                "2024-03-15T12:00:00Z",
                base + 5 * 86_400,
                Language::Vietnamese
            )
            .as_deref(),
            Some("5 ngày trước")
        );
        assert_eq!(
            format_relative_upload_age_at(
                "2024-03-15T12:00:00Z",
                base + 2 * 365 * 86_400,
                Language::English
            )
            .as_deref(),
            Some("2y ago")
        );
        assert_eq!(
            format_relative_upload_age_at(
                "2024-03-15T12:00:00Z",
                base + 2 * 365 * 86_400,
                Language::Vietnamese
            )
            .as_deref(),
            Some("2 năm trước")
        );
        assert_eq!(month_day_from_unix_secs(base), (3, 15));
    }
}
