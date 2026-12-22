// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-extra-dependency parsers for all supported lyrics formats:
//! - Standard LRC & Enhanced LRC (`<mm:ss.xx>word`, `[offset:+/-ms]`)
//! - NetEase Cloud Music word-timed YRC (`[line_ms,dur](word_ms,dur,0)text`)
//! - LRCLIB `lyricsfile` YAML subset (bounded <= 512 KiB & <= 5,000 lines, UTF-8 safe)
//! - LyricsPlus (KPOE) JSON (`/v2/lyrics/get`, syllable sync + `isBackground` + `singer` duet)

use serde::{Deserialize, Deserializer};

use super::{LyricLine, LyricWord, SyncPrecision, MAX_LYRICS_BYTES};

const MAX_LYRICSFILE_LINES: usize = 5_000;
const MAX_PARSED_LYRIC_LINES: usize = 1_500;
const MAX_WORDS_PER_LINE: usize = 256;

#[derive(Debug, Clone, Default)]
pub struct ParsedLyricsFile {
    pub lines: Vec<LyricLine>,
    pub instrumental: bool,
    pub precision: SyncPrecision,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedLyricsPlus {
    pub lines: Vec<LyricLine>,
    pub precision: SyncPrecision,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration_secs: Option<f64>,
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let mut parts = tag.split(':');
    let first = parts.next()?.trim().parse::<f64>().ok()?;
    let second = parts.next()?.trim().parse::<f64>().ok()?;
    let third = match parts.next() {
        Some(raw) => {
            if parts.next().is_some() {
                return None;
            }
            Some(raw.trim().parse::<f64>().ok()?)
        }
        None => None,
    };
    let (h, m, s) = match third {
        Some(secs) => (first, second, secs),
        None => (0.0, first, second),
    };
    if !h.is_finite() || !m.is_finite() || !s.is_finite() || h < 0.0 || m < 0.0 || s < 0.0 {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + s)
}

/// Parses optional Enhanced LRC word tags (`<mm:ss.xx>word`) within a single line.
fn parse_enhanced_lrc_words(raw: &str) -> (String, Vec<LyricWord>) {
    if !raw.contains('<') || !raw.contains('>') {
        return (raw.trim().to_string(), Vec::new());
    }
    let mut words: Vec<LyricWord> = Vec::new();
    let mut plain = String::with_capacity(raw.len());
    let mut rest = raw;
    let mut current_time: Option<f64> = None;

    while let Some(open) = rest.find('<') {
        let before = &rest[..open];
        if !before.is_empty() {
            if let Some(t) = current_time {
                if words.len() < MAX_WORDS_PER_LINE {
                    words.push(LyricWord {
                        time_secs: t,
                        duration_secs: 0.0,
                        text: before.to_string(),
                    });
                }
            }
            plain.push_str(before);
        }
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('>') else {
            plain.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let tag = &after_open[..close];
        if let Some(t) = parse_lrc_timestamp(tag) {
            current_time = Some(t);
            rest = &after_open[close + 1..];
        } else {
            plain.push_str(&rest[open..open + 1 + close + 1]);
            rest = &after_open[close + 1..];
        }
    }
    if !rest.is_empty() {
        if let Some(t) = current_time {
            if words.len() < MAX_WORDS_PER_LINE {
                words.push(LyricWord {
                    time_secs: t,
                    duration_secs: 0.0,
                    text: rest.to_string(),
                });
            }
        }
        plain.push_str(rest);
    }

    if words.is_empty() {
        return (plain.trim().to_string(), Vec::new());
    }
    for i in 0..words.len() {
        let dur = if i + 1 < words.len() {
            (words[i + 1].time_secs - words[i].time_secs).clamp(0.06, 6.0)
        } else {
            0.45
        };
        words[i].duration_secs = dur;
    }
    (plain.trim().to_string(), words)
}

/// Parses `[mm:ss.xx]` (including multi-tag lines `[00:12.00][01:24.00]Text`, Enhanced LRC
/// word-timed `<mm:ss.xx>word` lines, and standard `[offset:+/-ms]` shift tags) into sorted `LyricLine`s.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut offset_ms = 0.0_f64;
    for line in lrc.lines() {
        if out.len() >= MAX_PARSED_LYRIC_LINES {
            break;
        }
        let mut rest = line.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..end];
            if let Some(t) = parse_lrc_timestamp(tag) {
                timestamps.push(t);
                rest = rest[end + 1..].trim_start();
            } else if timestamps.is_empty() {
                if let Some((k, v)) = tag.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("offset") {
                        if let Ok(ms) = v.trim().parse::<f64>() {
                            if ms.is_finite() {
                                offset_ms = ms.clamp(-60_000.0, 60_000.0);
                            }
                        }
                    }
                }
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        }
        let (text, words) = parse_enhanced_lrc_words(rest.trim());
        if !timestamps.is_empty() && !text.is_empty() {
            for t in timestamps {
                if out.len() >= MAX_PARSED_LYRIC_LINES {
                    break;
                }
                out.push(LyricLine {
                    time_secs: t,
                    end_secs: None,
                    text: text.clone(),
                    words: words.clone(),
                    is_background: false,
                    singer: None,
                });
            }
        }
    }
    if offset_ms.abs() > 0.1 {
        let shift_secs = offset_ms / 1000.0;
        for line in &mut out {
            line.time_secs = (line.time_secs - shift_secs).max(0.0);
            for w in &mut line.words {
                w.time_secs = (w.time_secs - shift_secs).max(0.0);
            }
        }
    }
    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

/// Parses NetEase Cloud Music word-by-word YRC format:
/// `[line_start_ms,line_dur_ms](word_start_ms,word_dur_ms,0)word...`
pub fn parse_netease_yrc(yrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw_line in yrc.lines() {
        if out.len() >= MAX_PARSED_LYRIC_LINES {
            break;
        }
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(end_bracket) = line.find(']') else {
            continue;
        };
        let header = &line[1..end_bracket];
        let Some((start_str, dur_str)) = header.split_once(',') else {
            continue;
        };
        let Ok(line_start_ms) = start_str.trim().parse::<u64>() else {
            continue;
        };
        let line_dur_ms = dur_str.trim().parse::<u64>().ok().filter(|&d| d > 0);
        let mut rest = &line[end_bracket + 1..];
        let mut words = Vec::new();
        let mut full_text = String::new();

        while let Some(open) = rest.find('(') {
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find(')') else {
                break;
            };
            let meta = &after_open[..close];
            let mut parts = meta.split(',');
            let w_start = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
            let w_dur = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
            let after_close = &after_open[close + 1..];
            let next_open = after_close.find('(').unwrap_or(after_close.len());
            let chunk = &after_close[..next_open];
            if let (Some(ws), Some(wd)) = (w_start, w_dur) {
                if !chunk.is_empty() && words.len() < MAX_WORDS_PER_LINE {
                    full_text.push_str(chunk);
                    words.push(LyricWord {
                        time_secs: ws as f64 / 1000.0,
                        duration_secs: (wd as f64 / 1000.0).max(0.05),
                        text: chunk.to_string(),
                    });
                }
            }
            rest = &after_close[next_open..];
        }

        let trimmed = full_text.trim().to_string();
        if !trimmed.is_empty() {
            let time_secs = line_start_ms as f64 / 1000.0;
            let end_secs = line_dur_ms.map(|d| (line_start_ms.saturating_add(d)) as f64 / 1000.0);
            out.push(LyricLine {
                time_secs,
                end_secs,
                text: trimmed,
                words,
                is_background: false,
                singer: None,
            });
        }
    }
    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

/// Decodes a YAML scalar value (double-quoted with standard escapes including `\uXXXX` /
/// `\UXXXXXXXX`, single-quoted with `''` escaping, or unquoted plain scalar).
/// Operates strictly on Unicode `char` iterators so multibyte UTF-8 (Vietnamese, CJK, emoji)
/// is never split across byte boundaries.
fn decode_yaml_scalar(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || s == "~" || s.eq_ignore_ascii_case("null") {
        return Ok(String::new());
    }
    if let Some(after_open) = s.strip_prefix('"') {
        let mut out = String::with_capacity(after_open.len());
        let mut chars = after_open.chars();
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '"' {
                closed = true;
                break;
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(esc) = chars.next() else {
                return Err("Unterminated escape in YAML double-quoted string".to_string());
            };
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '0' => out.push('\0'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                ' ' => out.push(' '),
                'x' | 'u' | 'U' => {
                    let count = match esc {
                        'x' => 2,
                        'u' => 4,
                        _ => 8,
                    };
                    let mut hex = String::with_capacity(count);
                    for _ in 0..count {
                        let Some(h) = chars.next() else {
                            return Err("Truncated Unicode escape in YAML string".to_string());
                        };
                        hex.push(h);
                    }
                    let cp = u32::from_str_radix(&hex, 16)
                        .map_err(|_| "Invalid hex escape in YAML string".to_string())?;
                    if let Some(ch) = char::from_u32(cp) {
                        out.push(ch);
                    } else {
                        out.push('\u{FFFD}');
                    }
                }
                other => out.push(other),
            }
        }
        if !closed {
            return Err("Unterminated YAML double-quoted string".to_string());
        }
        return Ok(out);
    }

    if let Some(after_open) = s.strip_prefix('\'') {
        let mut out = String::with_capacity(after_open.len());
        let mut chars = after_open.chars().peekable();
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    closed = true;
                    break;
                }
            } else {
                out.push(c);
            }
        }
        if !closed {
            return Err("Unterminated YAML single-quoted string".to_string());
        }
        return Ok(out);
    }

    // Plain unquoted scalar: strip `# comment` at start of value or when preceded by whitespace.
    let mut prev_ws = true;
    let mut end_idx = s.len();
    for (idx, ch) in s.char_indices() {
        if ch == '#' && prev_ws {
            end_idx = idx;
            break;
        }
        prev_ws = ch.is_whitespace();
    }
    Ok(s[..end_idx].trim_end().to_string())
}

fn split_yaml_kv(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let next = bytes.get(i + 1).copied();
            if next.is_none() || next.is_some_and(|c| c == b' ' || c == b'\t') {
                let key = text[..i].trim();
                let val = text[i + 1..].trim_start();
                return Some((key, val));
            }
        }
    }
    None
}

fn parse_yaml_u64(raw: &str) -> Option<u64> {
    let cleaned = decode_yaml_scalar(raw).ok()?;
    let trimmed = cleaned.trim();
    if let Ok(v) = trimmed.parse::<u64>() {
        return Some(v);
    }
    let f = trimmed.parse::<f64>().ok()?;
    if f.is_finite() && f >= 0.0 && f <= (u64::MAX as f64) {
        Some(f.round() as u64)
    } else {
        None
    }
}

fn parse_yaml_bool(raw: &str) -> Option<bool> {
    let cleaned = decode_yaml_scalar(raw).ok()?;
    match cleaned.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[derive(Default)]
struct RawLfWord {
    text: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
}

#[derive(Default)]
struct RawLfLine {
    text: Option<String>,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
    words: Vec<RawLfWord>,
}

fn finalize_lf_line(raw: RawLfLine) -> Option<LyricLine> {
    let mut words: Vec<LyricWord> = Vec::with_capacity(raw.words.len());
    let mut raw_starts: Vec<(usize, u64, Option<u64>)> = Vec::with_capacity(raw.words.len());

    for w in raw.words {
        if w.text.is_empty() {
            continue;
        }
        if let Some(ws) = w.start_ms {
            let idx = words.len();
            raw_starts.push((idx, ws, w.end_ms));
            words.push(LyricWord {
                time_secs: ws as f64 / 1000.0,
                duration_secs: 0.35,
                text: w.text,
            });
        }
    }

    for pos in 0..raw_starts.len() {
        let (idx, ws, we) = raw_starts[pos];
        let next_start = raw_starts.get(pos + 1).map(|&(_, ns, _)| ns);
        let dur_ms = we
            .filter(|&e| e > ws)
            .map(|e| e - ws)
            .or_else(|| next_start.filter(|&ns| ns > ws).map(|ns| ns - ws))
            .unwrap_or(350);
        words[idx].duration_secs = (dur_ms as f64 / 1000.0).clamp(0.04, 15.0);
    }

    // Trim leading/trailing empty space on boundary words safely (never splits UTF-8).
    while let Some(first) = words.first_mut() {
        let trimmed = first.text.trim_start();
        if trimmed.is_empty() {
            words.remove(0);
        } else {
            if trimmed.len() != first.text.len() {
                first.text = trimmed.to_string();
            }
            break;
        }
    }
    while let Some(last) = words.last_mut() {
        let trimmed = last.text.trim_end();
        if trimmed.is_empty() {
            words.pop();
        } else {
            if trimmed.len() != last.text.len() {
                last.text = trimmed.to_string();
            }
            break;
        }
    }

    let reconstructed: String = words.iter().map(|w| w.text.as_str()).collect();
    let text = raw
        .text
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| reconstructed.trim().to_string());
    if text.is_empty() {
        return None;
    }

    let start_ms = raw
        .start_ms
        .or_else(|| raw_starts.first().map(|&(_, ws, _)| ws))?;
    let time_secs = start_ms as f64 / 1000.0;
    let end_secs = raw
        .end_ms
        .filter(|&e| e > start_ms)
        .map(|e| e as f64 / 1000.0)
        .or_else(|| {
            words
                .last()
                .map(|w| w.time_secs + w.duration_secs)
                .filter(|&e| e > time_secs + 0.05)
        });

    Some(LyricLine {
        time_secs,
        end_secs,
        text,
        words,
        is_background: false,
        singer: None,
    })
}

/// Detects whether timed word segments represent sub-word syllable splitting (e.g. `"every"` + `"thing "`)
/// or standard word-level sync.
pub(crate) fn detect_word_precision(lines: &[LyricLine]) -> SyncPrecision {
    let mut has_words = false;
    let mut syllable_joins = 0usize;
    for line in lines {
        if line.words.is_empty() {
            continue;
        }
        has_words = true;
        for pair in line.words.windows(2) {
            let a = pair[0].text.as_str();
            let b = pair[1].text.as_str();
            let a_end = a.chars().last();
            let b_start = b.chars().next();
            if let (Some(ac), Some(bc)) = (a_end, b_start) {
                if ac.is_alphabetic() && bc.is_alphabetic() && ac.is_ascii() && bc.is_ascii() {
                    syllable_joins += 1;
                }
            }
        }
    }
    if !has_words {
        SyncPrecision::Line
    } else if syllable_joins >= 2 {
        SyncPrecision::Syllable
    } else {
        SyncPrecision::Word
    }
}

/// Parses LRCLIB's YAML-based `lyricsfile` format without any external YAML crate.
///
/// Enforces hard memory/CPU bounds:
/// - Input size `<= 512 KiB` (`MAX_LYRICS_BYTES`)
/// - Line count `<= 5,000` (`MAX_LYRICSFILE_LINES`)
/// - Safe scalar unquoting/escaping for UTF-8 (Vietnamese diacritics, CJK, emoji)
pub fn parse_lyricsfile(input: &str) -> Result<ParsedLyricsFile, String> {
    if input.len() > MAX_LYRICS_BYTES {
        return Err("Lyricsfile exceeded maximum allowed size (512 KiB)".to_string());
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Root,
        Metadata,
        Lines,
    }

    let mut section = Section::Root;
    let mut instrumental = false;
    let mut lines_out: Vec<LyricLine> = Vec::new();
    let mut cur_line: Option<RawLfLine> = None;
    let mut cur_word: Option<RawLfWord> = None;
    let mut line_item_indent: Option<usize> = None;
    let mut word_item_indent: Option<usize> = None;
    let mut in_words = false;
    let mut saw_lines_key = false;

    let flush_word = |cur_word: &mut Option<RawLfWord>, cur_line: &mut Option<RawLfLine>| {
        if let (Some(w), Some(l)) = (cur_word.take(), cur_line.as_mut()) {
            if l.words.len() < MAX_WORDS_PER_LINE {
                l.words.push(w);
            }
        }
    };
    let flush_line = |cur_word: &mut Option<RawLfWord>,
                      cur_line: &mut Option<RawLfLine>,
                      out: &mut Vec<LyricLine>| {
        flush_word(cur_word, cur_line);
        if let Some(raw) = cur_line.take() {
            if out.len() < MAX_PARSED_LYRIC_LINES {
                if let Some(built) = finalize_lf_line(raw) {
                    out.push(built);
                }
            }
        }
    };

    for (line_idx, raw_line) in input.lines().enumerate() {
        if line_idx >= MAX_LYRICSFILE_LINES {
            return Err("Lyricsfile exceeded maximum allowed line count (5,000)".to_string());
        }
        let no_cr = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = no_cr.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = no_cr.bytes().take_while(|&b| b == b' ').count();

        // Top-level mapping keys at indent 0 (non-list items).
        if indent == 0 && !trimmed.starts_with("- ") && trimmed != "-" {
            flush_line(&mut cur_word, &mut cur_line, &mut lines_out);
            in_words = false;
            line_item_indent = None;
            word_item_indent = None;
            if let Some((k, v)) = split_yaml_kv(trimmed) {
                match k {
                    "metadata" => section = Section::Metadata,
                    "lines" => {
                        section = Section::Lines;
                        saw_lines_key = true;
                        if v.trim() == "[]" {
                            section = Section::Root;
                        }
                    }
                    _ => section = Section::Root,
                }
                continue;
            }
            return Err("Malformed top-level line in lyricsfile".to_string());
        }

        match section {
            Section::Root => {}
            Section::Metadata => {
                if let Some((k, v)) = split_yaml_kv(trimmed) {
                    if k == "instrumental" {
                        if let Some(flag) = parse_yaml_bool(v) {
                            instrumental = flag;
                        }
                    }
                }
            }
            Section::Lines => {
                let is_seq_item = trimmed.starts_with("- ") || trimmed == "-";
                if is_seq_item {
                    let after_dash = trimmed.strip_prefix("- ").unwrap_or("").trim();
                    let is_line_dash = match (line_item_indent, in_words, word_item_indent) {
                        (None, _, _) => true,
                        (Some(li), _, _) if indent <= li => true,
                        (Some(_), true, None) => false,
                        (Some(_), true, Some(wi)) if indent >= wi => false,
                        _ => false,
                    };

                    if is_line_dash {
                        flush_line(&mut cur_word, &mut cur_line, &mut lines_out);
                        line_item_indent = Some(indent);
                        in_words = false;
                        word_item_indent = None;
                        let mut new_line = RawLfLine::default();
                        if let Some((k, v)) = split_yaml_kv(after_dash) {
                            apply_lf_line_kv(&mut new_line, k, v, &mut in_words)?;
                        }
                        cur_line = Some(new_line);
                    } else if in_words {
                        flush_word(&mut cur_word, &mut cur_line);
                        word_item_indent = Some(indent);
                        let mut new_word = RawLfWord::default();
                        if let Some((k, v)) = split_yaml_kv(after_dash) {
                            apply_lf_word_kv(&mut new_word, k, v)?;
                        }
                        cur_word = Some(new_word);
                    }
                    continue;
                }

                // Non-dash key/value inside either the active word or active line.
                let Some((k, v)) = split_yaml_kv(trimmed) else {
                    continue;
                };
                let belongs_to_word = in_words
                    && cur_word.is_some()
                    && word_item_indent.is_some_and(|wi| indent > wi);
                if belongs_to_word {
                    if let Some(ref mut w) = cur_word {
                        apply_lf_word_kv(w, k, v)?;
                    }
                } else {
                    flush_word(&mut cur_word, &mut cur_line);
                    if k != "words" {
                        in_words = false;
                        word_item_indent = None;
                    }
                    if let Some(ref mut l) = cur_line {
                        apply_lf_line_kv(l, k, v, &mut in_words)?;
                    }
                }
            }
        }
    }

    flush_line(&mut cur_word, &mut cur_line, &mut lines_out);
    if !saw_lines_key && !instrumental {
        return Err("Lyricsfile missing lines section".to_string());
    }

    lines_out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    let precision = detect_word_precision(&lines_out);
    Ok(ParsedLyricsFile {
        lines: lines_out,
        instrumental,
        precision,
    })
}

fn apply_lf_line_kv(
    line: &mut RawLfLine,
    key: &str,
    val: &str,
    in_words: &mut bool,
) -> Result<(), String> {
    match key {
        "text" => {
            line.text = Some(decode_yaml_scalar(val)?);
        }
        "start_ms" => {
            line.start_ms = parse_yaml_u64(val);
        }
        "end_ms" => {
            line.end_ms = parse_yaml_u64(val);
        }
        "words" => {
            *in_words = val.trim() != "[]";
        }
        _ => {}
    }
    Ok(())
}

fn apply_lf_word_kv(word: &mut RawLfWord, key: &str, val: &str) -> Result<(), String> {
    match key {
        "text" => {
            word.text = decode_yaml_scalar(val)?;
        }
        "start_ms" => {
            word.start_ms = parse_yaml_u64(val);
        }
        "end_ms" => {
            word.end_ms = parse_yaml_u64(val);
        }
        _ => {}
    }
    Ok(())
}

// ── LyricsPlus (KPOE /v2/lyrics/get) JSON Parser ──────────────────────────────

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusResponse {
    #[serde(deserialize_with = "null_as_default")]
    metadata: LyricsPlusMetadata,
    #[serde(deserialize_with = "null_as_default")]
    lyrics: Vec<LyricsPlusLine>,
    #[serde(deserialize_with = "null_as_default")]
    processing_time: LyricsPlusProcessingTime,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusMetadata {
    title: Option<String>,
    artist: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusProcessingTime {
    selected_song_metadata: Option<LyricsPlusSelectedSong>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusSelectedSong {
    title: Option<String>,
    artist: Option<String>,
    duration: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusLine {
    time: Option<f64>,
    duration: Option<f64>,
    text: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    syllabus: Vec<LyricsPlusSyllable>,
    #[serde(deserialize_with = "null_as_default")]
    element: LyricsPlusElement,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusSyllable {
    time: Option<f64>,
    duration: Option<f64>,
    text: Option<String>,
    #[serde(rename = "isBackground", deserialize_with = "null_as_default")]
    is_background: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LyricsPlusElement {
    singer: Option<String>,
}

fn map_singer_id(raw: Option<&str>) -> Option<u8> {
    let s = raw?.trim().to_ascii_lowercase();
    if s.is_empty() || s == "v1000" || s == "group" || s == "all" {
        return None;
    }
    if s == "v1" || s == "1" {
        Some(1)
    } else if s == "v2" || s == "2" {
        Some(2)
    } else {
        // Any additional duet voice maps to alternating slot 2 so duet stays readable.
        let digits: String = s.chars().filter(char::is_ascii_digit).collect();
        match digits.parse::<u32>().ok() {
            Some(n) if n >= 100 => None,
            Some(n) if n.is_multiple_of(2) => Some(2),
            Some(_) => Some(1),
            None => None,
        }
    }
}

fn build_lyricsplus_segment(
    sylls: &[&LyricsPlusSyllable],
    fallback_start_ms: f64,
    fallback_dur_ms: Option<f64>,
    is_background: bool,
    singer: Option<u8>,
) -> Option<LyricLine> {
    let mut words: Vec<LyricWord> = Vec::with_capacity(sylls.len());
    let mut full_text = String::new();
    let mut min_start = f64::INFINITY;
    let mut max_end = 0.0_f64;

    for s in sylls {
        let Some(ref raw_txt) = s.text else {
            continue;
        };
        if raw_txt.is_empty() {
            continue;
        }
        let Some(start_ms) = s.time.filter(|t| t.is_finite() && *t >= 0.0) else {
            full_text.push_str(raw_txt);
            continue;
        };
        let dur_ms = s
            .duration
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(280.0);
        let t_s = start_ms / 1000.0;
        let d_s = (dur_ms / 1000.0).clamp(0.04, 15.0);
        min_start = min_start.min(t_s);
        max_end = max_end.max(t_s + d_s);
        full_text.push_str(raw_txt);
        if words.len() < MAX_WORDS_PER_LINE {
            words.push(LyricWord {
                time_secs: t_s,
                duration_secs: d_s,
                text: raw_txt.clone(),
            });
        }
    }

    let trimmed = full_text.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }

    // Trim boundary whitespace from boundary words safely without UTF-8 slicing bugs.
    if let Some(first) = words.first_mut() {
        let t = first.text.trim_start();
        if t.len() != first.text.len() {
            first.text = t.to_string();
        }
    }
    if let Some(last) = words.last_mut() {
        let t = last.text.trim_end();
        if t.len() != last.text.len() {
            last.text = t.to_string();
        }
    }
    words.retain(|w| !w.text.is_empty());

    let time_secs = if min_start.is_finite() {
        min_start
    } else {
        (fallback_start_ms / 1000.0).max(0.0)
    };
    let end_secs = if max_end > time_secs + 0.04 {
        Some(max_end)
    } else {
        fallback_dur_ms
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|d| time_secs + d / 1000.0)
    };

    Some(LyricLine {
        time_secs,
        end_secs,
        text: trimmed,
        words,
        is_background,
        singer,
    })
}

/// Parses a LyricsPlus (KPOE `/v2/lyrics/get`) JSON payload into normalized `LyricLine`s
/// with syllable-level karaoke timings, separated background vocals (`is_background`), and
/// duet voice slots (`singer`).
pub fn parse_lyricsplus_json(bytes: &[u8]) -> Result<ParsedLyricsPlus, String> {
    if bytes.len() > MAX_LYRICS_BYTES {
        return Err("LyricsPlus response exceeded maximum allowed size".to_string());
    }
    let resp: LyricsPlusResponse =
        serde_json::from_slice(bytes).map_err(|e| format!("LyricsPlus JSON parse error: {e}"))?;

    let mut out: Vec<LyricLine> = Vec::with_capacity(resp.lyrics.len().min(MAX_PARSED_LYRIC_LINES));
    for item in &resp.lyrics {
        if out.len() >= MAX_PARSED_LYRIC_LINES {
            break;
        }
        let Some(line_start_ms) = item.time.filter(|t| t.is_finite() && *t >= 0.0) else {
            continue;
        };
        let singer = map_singer_id(item.element.singer.as_deref());

        if !item.syllabus.is_empty() {
            let lead: Vec<&LyricsPlusSyllable> =
                item.syllabus.iter().filter(|s| !s.is_background).collect();
            let bg: Vec<&LyricsPlusSyllable> =
                item.syllabus.iter().filter(|s| s.is_background).collect();

            if !lead.is_empty() {
                if let Some(l) =
                    build_lyricsplus_segment(&lead, line_start_ms, item.duration, false, singer)
                {
                    out.push(l);
                }
            }
            if !bg.is_empty() && out.len() < MAX_PARSED_LYRIC_LINES {
                if let Some(b) =
                    build_lyricsplus_segment(&bg, line_start_ms, item.duration, true, singer)
                {
                    out.push(b);
                }
            }
            continue;
        }

        if let Some(txt) = item
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            let time_secs = line_start_ms / 1000.0;
            let end_secs = item
                .duration
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(|d| time_secs + d / 1000.0);
            out.push(LyricLine {
                time_secs,
                end_secs,
                text: txt.to_string(),
                words: Vec::new(),
                is_background: false,
                singer,
            });
        }
    }

    if out.is_empty() {
        return Err("LyricsPlus response contained no lyric lines".to_string());
    }

    out.sort_by(|a, b| {
        a.time_secs
            .total_cmp(&b.time_secs)
            .then_with(|| a.is_background.cmp(&b.is_background))
    });

    let precision = detect_word_precision(&out);
    let selected = resp.processing_time.selected_song_metadata.as_ref();
    let title = selected
        .and_then(|s| s.title.clone())
        .or(resp.metadata.title);
    let artist = selected
        .and_then(|s| s.artist.clone())
        .or(resp.metadata.artist);
    let duration_secs = selected
        .and_then(|s| s.duration)
        .filter(|d| d.is_finite() && *d > 5.0);

    Ok(ParsedLyricsPlus {
        lines: out,
        precision,
        title,
        artist,
        duration_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lrc_supports_multiple_timestamps_and_ignores_metadata() {
        let sample = "[ar:Artist]\n[00:10.50]First line\n[ti:Title][00:25.00][01:05.25]Chorus\n[01:02:03.50]Long track\n";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 4);
        assert!((lines[0].time_secs - 10.5).abs() < 0.01);
        assert_eq!(lines[0].text, "First line");
        assert!((lines[1].time_secs - 25.0).abs() < 0.01);
        assert_eq!(lines[2].text, "Chorus");
        assert!((lines[2].time_secs - 65.25).abs() < 0.01);
        assert!((lines[3].time_secs - 3723.5).abs() < 0.01);
    }

    #[test]
    fn parse_lrc_supports_enhanced_word_timed_karaoke_and_offset() {
        let sample = "[offset:+500]\n[00:10.00]<00:10.00>Hi <00:10.50>there\n";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 1);
        assert!((lines[0].time_secs - 9.5).abs() < 0.01);
        assert_eq!(lines[0].words.len(), 2);
        assert!((lines[0].words[0].time_secs - 9.5).abs() < 0.01);
        assert!((lines[0].words[1].time_secs - 10.0).abs() < 0.01);
    }

    #[test]
    fn parse_netease_yrc_extracts_word_by_word_timing_and_end_secs() {
        let sample = "[12000,3200](12000,500,0)Hello (12500,700,0)world\n";
        let lines = parse_netease_yrc(sample);
        assert_eq!(lines.len(), 1);
        assert!((lines[0].time_secs - 12.0).abs() < 0.01);
        assert!((lines[0].end_secs.unwrap() - 15.2).abs() < 0.01);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].words.len(), 2);
    }

    #[test]
    fn parse_lyricsfile_handles_yaml_escapes_vietnamese_cjk_emoji_and_syllables() {
        let yaml = r#"version: "1.0"
metadata:
  title: "Lạc Trôi"
  artist: "Sơn Tùng M-TP"
  duration_ms: 233000
  instrumental: false
lines:
- text: "Người theo \"hương hoa\" mây mù giăng lối 🌸"
  start_ms: 6047
  end_ms: 10344
  words:
  - text: "Người "
    start_ms: 6047
    end_ms: 7000
  - text: 'theo ''hương'' '
    start_ms: 7000
    end_ms: 8200
  - text: "\u591c\u306b\u99c6\u3051\u308b 🌸"
    start_ms: 8200
    end_ms: 10344
- text: "To go over everything"
  start_ms: 17781
  end_ms: 22595
  words:
  - text: "To "
    start_ms: 17781
    end_ms: 18060
  - text: every
    start_ms: 20868
    end_ms: 21412
  - text: "thing "
    start_ms: 21412
    end_ms: 22595
- text: "Again"
  start_ms: 23000
  end_ms: 24000
  words:
  - text: a
    start_ms: 23000
    end_ms: 23400
  - text: gain
    start_ms: 23400
    end_ms: 24000
"#;
        let parsed = parse_lyricsfile(yaml).expect("parse valid lyricsfile");
        assert!(!parsed.instrumental);
        assert_eq!(parsed.precision, SyncPrecision::Syllable);
        assert_eq!(parsed.lines.len(), 3);
        assert_eq!(
            parsed.lines[0].text,
            "Người theo \"hương hoa\" mây mù giăng lối 🌸"
        );
        assert_eq!(parsed.lines[0].words.len(), 3);
        assert_eq!(parsed.lines[0].words[1].text, "theo 'hương' ");
        assert_eq!(parsed.lines[0].words[2].text, "夜に駆ける 🌸");
        assert!((parsed.lines[0].end_secs.unwrap() - 10.344).abs() < 0.001);
        assert_eq!(parsed.lines[1].words[1].text, "every");
        assert_eq!(parsed.lines[1].words[2].text, "thing");
    }

    #[test]
    fn parse_lyricsfile_enforces_size_and_line_limits() {
        let too_big = "a".repeat(MAX_LYRICS_BYTES + 1);
        assert!(parse_lyricsfile(&too_big).is_err());

        let mut too_many_lines = String::from("version: \"1.0\"\nlines:\n");
        for _ in 0..MAX_LYRICSFILE_LINES {
            too_many_lines.push_str("# pad\n");
        }
        assert!(parse_lyricsfile(&too_many_lines).is_err());
    }

    #[test]
    fn parse_lyricsplus_json_splits_background_vocals_and_preserves_duet() {
        let json = br#"{
            "lyrics": [
                {
                    "time": 255425,
                    "duration": 5486,
                    "text": "Hello from the outside (Outside)",
                    "syllabus": [
                        {"time": 255425, "duration": 893, "text": "Hello "},
                        {"time": 256318, "duration": 274, "text": "from "},
                        {"time": 258488, "duration": 634, "text": "(Out", "isBackground": true},
                        {"time": 259545, "duration": 1366, "text": "side)", "isBackground": true}
                    ],
                    "element": {"singer": "v1"}
                },
                {
                    "time": 261000,
                    "duration": 2000,
                    "text": "Duet reply",
                    "syllabus": [
                        {"time": 261000, "duration": 900, "text": "Duet "},
                        {"time": 261900, "duration": 1100, "text": "reply"}
                    ],
                    "element": {"singer": "v2"}
                }
            ],
            "processingTime": {
                "selectedSongMetadata": {
                    "title": "Hello",
                    "artist": "Adele",
                    "duration": 295.5
                }
            }
        }"#;
        let parsed = parse_lyricsplus_json(json).expect("parse lyricsplus");
        assert_eq!(parsed.title.as_deref(), Some("Hello"));
        assert_eq!(parsed.artist.as_deref(), Some("Adele"));
        assert_eq!(parsed.lines.len(), 3);
        assert!(!parsed.lines[0].is_background);
        assert_eq!(parsed.lines[0].singer, Some(1));
        assert_eq!(parsed.lines[0].text, "Hello from");
        assert!(parsed.lines[1].is_background);
        assert_eq!(parsed.lines[1].text, "(Outside)");
        assert_eq!(parsed.lines[1].words.len(), 2);
        assert_eq!(parsed.lines[2].singer, Some(2));
        assert_eq!(parsed.lines[2].text, "Duet reply");
    }

    #[test]
    fn parse_lyricsplus_json_survives_untimed_syllables_without_dropping_line() {
        let json = br#"{
            "lyrics": [
                {
                    "time": 10000,
                    "duration": 2000,
                    "text": "Hello!",
                    "syllabus": [
                        {"time": 10000, "duration": 900, "text": "Hello"},
                        {"time": null, "duration": null, "text": "!"}
                    ]
                }
            ]
        }"#;
        let parsed = parse_lyricsplus_json(json).expect("line must survive untimed punctuation");
        assert_eq!(parsed.lines.len(), 1);
        assert_eq!(parsed.lines[0].text, "Hello!");
        assert_eq!(parsed.lines[0].words.len(), 1);
    }
}
