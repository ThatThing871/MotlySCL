// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Multi-source synced, word-timed (karaoke), and plain lyrics fetcher:
//! 1. **LRCLib** (`https://lrclib.net`) — open zero-key synced LRC / Enhanced LRC database
//! 2. **NetEase Cloud Music** (`https://music.163.com`) — rich synced LRC + word-by-word YRC
//!    coverage across V-Pop, C-Pop, J-Pop, K-Pop, EDM, and global catalogs
//! 3. **Lyrist** (`https://lyrist.vercel.app`) — fast plain-lyrics fallback
//! 4. **Lyrics.ovh** (`https://api.lyrics.ovh`) — secondary plain-lyrics fallback
//!
//! All requests use HTTPS only, strict 5s per-request timeout, 512 KiB response cap,
//! and the neutral HTTP client (zero SoundCloud auth headers ever sent).

use std::time::Duration;

use reqwest::header::USER_AGENT;
use reqwest::Client;
use serde::Deserialize;

const MAX_LYRICS_BYTES: usize = 512 * 1024;
const SOURCE_TIMEOUT: Duration = Duration::from_secs(5);
/// Aggregate wall-clock budget across all sequential lyrics providers so a slow or
/// unreachable upstream cannot hold a background lookup task open for ~85s.
pub const TOTAL_LYRICS_TIMEOUT: Duration = Duration::from_secs(12);
const LYRICS_USER_AGENT: &str = concat!(
    "MotlySCL/",
    env!("CARGO_PKG_VERSION"),
    " (https://motlysuana.org)"
);

#[derive(Debug, Clone, PartialEq)]
pub struct LyricWord {
    pub time_secs: f64,
    pub duration_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone)]
pub struct TrackLyrics {
    pub track_id: u64,
    pub synced: Vec<LyricLine>,
    pub plain: Option<String>,
    pub instrumental: bool,
    pub source: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibItem {
    #[serde(default)]
    track_name: Option<String>,
    #[serde(default)]
    artist_name: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
    #[serde(default)]
    instrumental: bool,
}

#[derive(Debug, Deserialize)]
struct NetEaseSearchResp {
    result: Option<NetEaseSearchResult>,
}

#[derive(Debug, Deserialize)]
struct NetEaseSearchResult {
    #[serde(default)]
    songs: Vec<NetEaseSong>,
}

#[derive(Debug, Deserialize)]
struct NetEaseArtist {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct NetEaseSong {
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    artists: Vec<NetEaseArtist>,
    #[serde(default)]
    duration: u64,
}

#[derive(Debug, Deserialize)]
struct NetEaseLyricResp {
    lrc: Option<NetEaseLyricBlock>,
    yrc: Option<NetEaseLyricBlock>,
}

#[derive(Debug, Deserialize)]
struct NetEaseLyricBlock {
    lyric: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LyristResp {
    lyrics: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LyricsOvhResp {
    lyrics: Option<String>,
}

const VER_REMIX: u16 = 1 << 0;
const VER_LIVE: u16 = 1 << 1;
const VER_ACOUSTIC: u16 = 1 << 2;
const VER_SPED_UP: u16 = 1 << 3;
const VER_SLOWED: u16 = 1 << 4;
const VER_INSTRUMENTAL: u16 = 1 << 5;
const VER_COVER: u16 = 1 << 6;

/// Detects musical edition/version markers from raw track titles BEFORE bracket stripping
/// so candidate scoring penalizes mismatches (e.g. Live/Remix/Sped-Up vs Studio) without
/// ever penalizing a user legitimately playing a Live or Remix track.
fn detect_version_flags(raw: &str) -> u16 {
    let lower = raw.to_lowercase();
    let mut flags = 0u16;
    if ["remix", "bootleg", "mashup", "vip mix", "club mix", "flip"]
        .iter()
        .any(|k| lower.contains(k))
    {
        flags |= VER_REMIX;
    }
    if ["live", "concert", "unplugged", "tiny desk", "in session"]
        .iter()
        .any(|k| lower.contains(k))
    {
        flags |= VER_LIVE;
    }
    if ["acoustic", "stripped", "piano ver"]
        .iter()
        .any(|k| lower.contains(k))
    {
        flags |= VER_ACOUSTIC;
    }
    if ["sped up", "speed up", "nightcore", "fast ver"]
        .iter()
        .any(|k| lower.contains(k))
    {
        flags |= VER_SPED_UP;
    }
    if ["slowed", "reverb", "chopped", "screwed"]
        .iter()
        .any(|k| lower.contains(k))
    {
        flags |= VER_SLOWED;
    }
    if ["instrumental", "karaoke", "off vocal"]
        .iter()
        .any(|k| lower.contains(k))
    {
        flags |= VER_INSTRUMENTAL;
    }
    if ["cover", "tribute"].iter().any(|k| lower.contains(k)) {
        flags |= VER_COVER;
    }
    flags
}

fn decode_basic_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn strip_brackets(raw: &str) -> String {
    let mut s = decode_basic_entities(raw);
    // Always advance past `close.len_utf8()` so multi-byte closing delimiters never panic.
    for (open, close) in [('(', ')'), ('[', ']'), ('【', '】'), ('「', '」')] {
        while let Some(i) = s.find(open) {
            if let Some(j) = s[i..].find(close) {
                s.replace_range(i..(i + j + close.len_utf8()), " ");
            } else {
                break;
            }
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_ascii_marker_ci(s: &str, marker_lower: &str) -> Option<usize> {
    let m = marker_lower.as_bytes();
    for (idx, _) in s.char_indices() {
        let Some(slice) = s.as_bytes().get(idx..idx + m.len()) else {
            break;
        };
        if slice.eq_ignore_ascii_case(m) {
            return Some(idx);
        }
    }
    None
}

/// Strips trailing SoundCloud uploader noise (`prod. X`, `ft. Y`, `| Official Audio`, `@handle`,
/// `free dl`, `hq/hd/4k`) so `/api/get` exact matching succeeds far more often.
fn strip_soundcloud_noise(raw: &str) -> String {
    let mut s = strip_brackets(raw);
    if let Some((before_pipe, _)) = s.split_once('|') {
        if !before_pipe.trim().is_empty() {
            s = before_pipe.trim().to_string();
        }
    }
    for marker in [
        " prod.",
        " prod by ",
        " feat.",
        " feat ",
        " ft.",
        " ft ",
        " official audio",
        " official music video",
        " official video",
        " official lyric",
        " lyric video",
        " free dl",
        " free download",
    ] {
        if let Some(idx) = find_ascii_marker_ci(&s, marker) {
            if idx > 1 {
                s.truncate(idx);
                break;
            }
        }
    }
    let cleaned = s
        .split_whitespace()
        .filter(|tok| {
            let tl = tok.to_ascii_lowercase();
            !tok.starts_with('@')
                && !matches!(
                    tl.as_str(),
                    "hq" | "hd" | "4k" | "mv" | "lyrics" | "lyric" | "audio"
                )
        })
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        cleaned
    }
}

/// Cleans SoundCloud-style noise from track titles (brackets, "(Official Audio)", "prod. ...", etc.).
fn clean_title(raw: &str) -> String {
    let mut s = strip_soundcloud_noise(raw);
    if let Some((_, right)) = s.split_once(" - ") {
        if !right.trim().is_empty() {
            s = right.to_string();
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts ordered `(artist, title)` lookup candidates for SoundCloud tracks, where the
/// real artist is often embedded in the title (`"Artist - Song (Official Audio)"`) while
/// `track.artist` is a re-uploader channel name.
fn extract_artist_title_pairs(raw_title: &str, raw_artist: &str) -> Vec<(String, String)> {
    let stripped = strip_soundcloud_noise(raw_title);
    let cleaned = clean_title(raw_title);
    let artist_clean = strip_soundcloud_noise(raw_artist);
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(3);

    if let Some((left, right)) = stripped.split_once(" - ") {
        let emb_artist = left.trim();
        let emb_title = right.trim();
        if !emb_artist.is_empty() && !emb_title.is_empty() {
            pairs.push((emb_artist.to_string(), emb_title.to_string()));
        }
    }

    let q_title = if cleaned.is_empty() {
        raw_title.trim().to_string()
    } else {
        cleaned
    };
    let q_artist = if artist_clean.is_empty() {
        raw_artist.trim().to_string()
    } else {
        artist_clean
    };
    if !q_title.is_empty()
        && !pairs
            .iter()
            .any(|(a, t)| a.eq_ignore_ascii_case(&q_artist) && t.eq_ignore_ascii_case(&q_title))
    {
        pairs.push((q_artist, q_title));
    }
    pairs
}

fn normalized_tokens(raw: &str) -> Vec<String> {
    let mut toks: Vec<String> = raw
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    toks.sort();
    toks.dedup();
    toks
}

fn token_jaccard(a: &str, b: &str) -> f64 {
    let ta = normalized_tokens(a);
    let tb = normalized_tokens(b);
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.iter().filter(|w| tb.binary_search(w).is_ok()).count();
    let union = ta.len() + tb.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// Scores a lyrics search candidate against the playing track by duration closeness,
/// normalized title/artist overlap, version-keyword affinity, and word-level karaoke presence.
#[allow(clippy::too_many_arguments)]
fn score_lyrics_candidate(
    pairs: &[(String, String)],
    target_ver_flags: u16,
    target_dur_secs: f64,
    cand_title: &str,
    cand_artist: &str,
    cand_dur_secs: Option<f64>,
    has_word_timings: bool,
) -> (f64, Option<f64>) {
    let mut best_text_score = 0.0_f64;
    let cand_title_clean = strip_soundcloud_noise(cand_title);
    let cand_artist_clean = strip_soundcloud_noise(cand_artist);
    for (q_artist, q_title) in pairs {
        let t_sim = token_jaccard(q_title, &cand_title_clean);
        let a_sim = token_jaccard(q_artist, &cand_artist_clean);
        let s = t_sim * 75.0 + a_sim * 35.0;
        if s > best_text_score {
            best_text_score = s;
        }
    }

    let dur_diff = cand_dur_secs
        .filter(|&d| d.is_finite() && d > 5.0 && target_dur_secs.is_finite() && target_dur_secs > 5.0)
        .map(|d| (d - target_dur_secs).abs());

    let dur_score = match dur_diff {
        Some(diff) if diff <= 2.0 => 130.0 - diff * 5.0,
        Some(diff) if diff <= 5.0 => 105.0 - (diff - 2.0) * 10.0,
        Some(diff) if diff <= 10.0 => 70.0 - (diff - 5.0) * 11.0,
        Some(diff) => (15.0 - (diff - 10.0) * 6.5).max(-160.0),
        None => 20.0,
    };

    let cand_ver_flags = detect_version_flags(cand_title);
    let extra_ver = (cand_ver_flags & !target_ver_flags).count_ones() as f64;
    let missing_ver = (target_ver_flags & !cand_ver_flags).count_ones() as f64;
    let ver_penalty = extra_ver * 48.0 + missing_ver * 24.0;

    let word_bonus = if has_word_timings { 12.0 } else { 0.0 };
    (best_text_score + dur_score - ver_penalty + word_bonus, dur_diff)
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (m_str, s_str) = tag.split_once(':')?;
    let mins = m_str.trim().parse::<f64>().ok()?;
    let secs = s_str.trim().parse::<f64>().ok()?;
    if !mins.is_finite() || !secs.is_finite() || mins < 0.0 || secs < 0.0 {
        return None;
    }
    Some(mins * 60.0 + secs)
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
                words.push(LyricWord {
                    time_secs: t,
                    duration_secs: 0.0,
                    text: before.to_string(),
                });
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
            words.push(LyricWord {
                time_secs: t,
                duration_secs: 0.0,
                text: rest.to_string(),
            });
        }
        plain.push_str(rest);
    }

    if words.is_empty() {
        return (plain.trim().to_string(), Vec::new());
    }
    for i in 0..words.len() {
        let dur = if i + 1 < words.len() {
            (words[i + 1].time_secs - words[i].time_secs).clamp(0.08, 6.0)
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
                // Parse standard `[offset:+/-ms]` tag (positive = shift lyrics earlier)
                if let Some((k, v)) = tag.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("offset") {
                        if let Ok(ms) = v.trim().parse::<f64>() {
                            if ms.is_finite() {
                                offset_ms = ms.clamp(-60_000.0, 60_000.0);
                            }
                        }
                    }
                }
                // Skip non-timestamp metadata lines like [ar:Artist] or [ti:Title]
                rest = "";
                break;
            } else {
                break;
            }
        }
        let (text, words) = parse_enhanced_lrc_words(rest.trim());
        if !timestamps.is_empty() && !text.is_empty() {
            for t in timestamps {
                out.push(LyricLine {
                    time_secs: t,
                    text: text.clone(),
                    words: words.clone(),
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
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(end_bracket) = line.find(']') else {
            continue;
        };
        let header = &line[1..end_bracket];
        let Some((start_str, _dur_str)) = header.split_once(',') else {
            continue;
        };
        let Ok(line_start_ms) = start_str.trim().parse::<u64>() else {
            continue;
        };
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
                if !chunk.is_empty() {
                    full_text.push_str(chunk);
                    words.push(LyricWord {
                        time_secs: ws as f64 / 1000.0,
                        duration_secs: (wd as f64 / 1000.0).max(0.06),
                        text: chunk.to_string(),
                    });
                }
            }
            rest = &after_close[next_open..];
        }

        let trimmed = full_text.trim().to_string();
        if !trimmed.is_empty() {
            out.push(LyricLine {
                time_secs: line_start_ms as f64 / 1000.0,
                text: trimmed,
                words,
            });
        }
    }
    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

fn item_to_lyrics(track_id: u64, item: LrcLibItem, source: &str) -> Option<TrackLyrics> {
    let synced = item
        .synced_lyrics
        .as_deref()
        .map(parse_lrc)
        .unwrap_or_default();
    let plain = item
        .plain_lyrics
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if synced.is_empty() && plain.is_none() && !item.instrumental {
        return None;
    }
    Some(TrackLyrics {
        track_id,
        synced,
        plain,
        instrumental: item.instrumental,
        source: Some(source.to_string()),
    })
}

async fn read_capped_json<T: serde::de::DeserializeOwned>(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<T, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err("Lyrics response exceeded maximum allowed size".to_string());
        }
    }
    let mut buf = Vec::with_capacity(
        resp.content_length()
            .map(|n| (n as usize).min(max_bytes))
            .unwrap_or(4096),
    );
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Lyrics read error: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("Lyrics response exceeded maximum allowed size".to_string());
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf).map_err(|e| format!("Lyrics JSON parse error: {e}"))
}

struct ScoredLyrics {
    lyrics: TrackLyrics,
    score: f64,
    dur_diff: Option<f64>,
}

async fn try_lrclib(
    http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
    raw_title: &str,
    target_ver_flags: u16,
    duration_secs: f64,
    duration_param: u64,
) -> (Option<ScoredLyrics>, Option<TrackLyrics>) {
    let mut best_synced: Option<ScoredLyrics> = None;
    let mut plain_fallback: Option<TrackLyrics> = None;

    // 1. Exact lookup across normalized (artist, title) pairs with duration hint
    for (q_artist, q_title) in pairs {
        let get_url = format!(
            "https://lrclib.net/api/get?artist_name={}&track_name={}&duration={}",
            urlencoding::encode(q_artist),
            urlencoding::encode(q_title),
            duration_param
        );
        if let Ok(resp) = http
            .get(&get_url)
            .timeout(SOURCE_TIMEOUT)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(item) = read_capped_json::<LrcLibItem>(resp, MAX_LYRICS_BYTES).await {
                    let cand_title = item.track_name.clone().unwrap_or_default();
                    let cand_artist = item.artist_name.clone().unwrap_or_default();
                    let cand_dur = item.duration;
                    if let Some(lyrics) = item_to_lyrics(track_id, item, "LRCLib") {
                        if !lyrics.synced.is_empty() || lyrics.instrumental {
                            let has_words = lyrics.synced.iter().any(|l| !l.words.is_empty());
                            let (score, dur_diff) = score_lyrics_candidate(
                                pairs,
                                target_ver_flags,
                                duration_secs,
                                &cand_title,
                                &cand_artist,
                                cand_dur,
                                has_words,
                            );
                            let exact_match = ScoredLyrics {
                                lyrics,
                                score: score + 25.0,
                                dur_diff,
                            };
                            return (Some(exact_match), plain_fallback);
                        }
                        if plain_fallback.is_none() {
                            plain_fallback = Some(lyrics);
                        }
                    }
                }
            }
        }
    }

    // 2. Fuzzy search across deduplicated normalized queries — rank ALL synced items by
    // duration closeness + title/artist similarity + version-flag affinity instead of picking #0.
    let mut queries: Vec<String> = Vec::with_capacity(4);
    for (a, t) in pairs {
        let combined = format!("{a} {t}");
        for cand in [combined.as_str(), t.as_str()] {
            let trimmed = cand.trim();
            if !trimmed.is_empty() && !queries.iter().any(|e| e.eq_ignore_ascii_case(trimmed)) {
                queries.push(trimmed.to_string());
            }
        }
    }
    let raw_t = strip_soundcloud_noise(raw_title);
    if !raw_t.is_empty() && !queries.iter().any(|e| e.eq_ignore_ascii_case(&raw_t)) {
        queries.push(raw_t);
    }

    for trimmed in queries.into_iter().take(3) {
        let search_url = format!(
            "https://lrclib.net/api/search?q={}",
            urlencoding::encode(&trimmed)
        );
        if let Ok(resp) = http
            .get(&search_url)
            .timeout(SOURCE_TIMEOUT)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(items) =
                    read_capped_json::<Vec<LrcLibItem>>(resp, MAX_LYRICS_BYTES).await
                {
                    for item in items {
                        let cand_title = item.track_name.clone().unwrap_or_default();
                        let cand_artist = item.artist_name.clone().unwrap_or_default();
                        let cand_dur = item.duration;
                        let Some(lyrics) = item_to_lyrics(track_id, item, "LRCLib") else {
                            continue;
                        };
                        if !lyrics.synced.is_empty() || lyrics.instrumental {
                            let has_words = lyrics.synced.iter().any(|l| !l.words.is_empty());
                            let (score, dur_diff) = score_lyrics_candidate(
                                pairs,
                                target_ver_flags,
                                duration_secs,
                                &cand_title,
                                &cand_artist,
                                cand_dur,
                                has_words,
                            );
                            if best_synced
                                .as_ref()
                                .is_none_or(|cur| score > cur.score)
                            {
                                best_synced = Some(ScoredLyrics {
                                    lyrics,
                                    score,
                                    dur_diff,
                                });
                            }
                        } else if plain_fallback.is_none() {
                            plain_fallback = Some(lyrics);
                        }
                    }
                    // Early exit once we already have a tight studio-duration match
                    if best_synced
                        .as_ref()
                        .is_some_and(|b| b.dur_diff.is_some_and(|d| d <= 3.0) && b.score >= 145.0)
                    {
                        break;
                    }
                }
            }
        }
    }

    (best_synced, plain_fallback)
}

async fn try_netease(
    http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
    target_ver_flags: u16,
    duration_secs: f64,
) -> Option<ScoredLyrics> {
    let mut best_match: Option<ScoredLyrics> = None;

    for (q_artist, q_title) in pairs.iter().take(2) {
        let query = if q_artist.is_empty() {
            q_title.clone()
        } else {
            format!("{q_title} {q_artist}")
        };
        let search_url = format!(
            "https://music.163.com/api/search/get/web?s={}&type=1&limit=8&offset=0",
            urlencoding::encode(query.trim())
        );
        let Ok(resp) = http
            .get(&search_url)
            .timeout(SOURCE_TIMEOUT)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .header("Referer", "https://music.163.com/")
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(search) = read_capped_json::<NetEaseSearchResp>(resp, MAX_LYRICS_BYTES).await else {
            continue;
        };
        let Some(songs) = search.result.map(|r| r.songs) else {
            continue;
        };
        if songs.is_empty() {
            continue;
        }

        // Rank candidates by duration closeness + title/artist similarity + version-flag affinity
        let mut ranked: Vec<(u64, f64, Option<f64>)> = songs
            .iter()
            .map(|s| {
                let artists_joined = s
                    .artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let cand_dur = (s.duration > 1000).then_some(s.duration as f64 / 1000.0);
                let (score, dur_diff) = score_lyrics_candidate(
                    pairs,
                    target_ver_flags,
                    duration_secs,
                    &s.name,
                    &artists_joined,
                    cand_dur,
                    false,
                );
                (s.id, score, dur_diff)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

        for (song_id, base_score, dur_diff) in ranked.into_iter().take(3) {
            if dur_diff.is_some_and(|d| d > 22.0) && best_match.is_some() {
                continue;
            }
            let lyr_url = format!(
                "https://music.163.com/api/song/lyric?id={song_id}&lv=1&yv=1&tv=1"
            );
            let Ok(lresp) = http
                .get(&lyr_url)
                .timeout(SOURCE_TIMEOUT)
                .header(USER_AGENT, LYRICS_USER_AGENT)
                .header("Referer", "https://music.163.com/")
                .send()
                .await
            else {
                continue;
            };
            if !lresp.status().is_success() {
                continue;
            }
            let Ok(lbody) = read_capped_json::<NetEaseLyricResp>(lresp, MAX_LYRICS_BYTES).await
            else {
                continue;
            };

            // Prefer true word-by-word YRC karaoke lyrics when present!
            if let Some(yrc_raw) = lbody.yrc.and_then(|b| b.lyric) {
                let parsed = parse_netease_yrc(&yrc_raw);
                if parsed.len() >= 3 {
                    let candidate = ScoredLyrics {
                        lyrics: TrackLyrics {
                            track_id,
                            synced: parsed,
                            plain: None,
                            instrumental: false,
                            source: Some("NetEase Karaoke".to_string()),
                        },
                        score: base_score + 14.0,
                        dur_diff,
                    };
                    if best_match.as_ref().is_none_or(|cur| candidate.score > cur.score) {
                        best_match = Some(candidate);
                    }
                    if dur_diff.is_some_and(|d| d <= 3.0) {
                        return best_match;
                    }
                    continue;
                }
            }
            if let Some(lrc_raw) = lbody.lrc.and_then(|b| b.lyric) {
                let parsed = parse_lrc(&lrc_raw);
                if parsed.len() >= 3 {
                    let candidate = ScoredLyrics {
                        lyrics: TrackLyrics {
                            track_id,
                            synced: parsed,
                            plain: None,
                            instrumental: false,
                            source: Some("NetEase".to_string()),
                        },
                        score: base_score,
                        dur_diff,
                    };
                    if best_match.as_ref().is_none_or(|cur| candidate.score > cur.score) {
                        best_match = Some(candidate);
                    }
                    if dur_diff.is_some_and(|d| d <= 3.0) {
                        return best_match;
                    }
                }
            }
        }
    }
    best_match
}

async fn try_plain_fallbacks(
    http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
) -> Option<TrackLyrics> {
    for (q_artist, q_title) in pairs.iter().take(2) {
        if q_artist.is_empty() || q_title.is_empty() {
            continue;
        }
        // Tier 3: Lyrist public API
        let lyrist_url = format!(
            "https://lyrist.vercel.app/api/{}/{}",
            urlencoding::encode(q_title),
            urlencoding::encode(q_artist)
        );
        if let Ok(resp) = http
            .get(&lyrist_url)
            .timeout(SOURCE_TIMEOUT)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(body) = read_capped_json::<LyristResp>(resp, MAX_LYRICS_BYTES).await {
                    if let Some(txt) = body.lyrics.map(|s| s.trim().to_string()).filter(|s| s.len() > 24) {
                        return Some(TrackLyrics {
                            track_id,
                            synced: Vec::new(),
                            plain: Some(txt),
                            instrumental: false,
                            source: Some("Lyrist".to_string()),
                        });
                    }
                }
            }
        }

        // Tier 4: Lyrics.ovh public API
        let ovh_url = format!(
            "https://api.lyrics.ovh/v1/{}/{}",
            urlencoding::encode(q_artist),
            urlencoding::encode(q_title)
        );
        if let Ok(resp) = http
            .get(&ovh_url)
            .timeout(SOURCE_TIMEOUT)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(body) = read_capped_json::<LyricsOvhResp>(resp, MAX_LYRICS_BYTES).await {
                    if let Some(txt) = body.lyrics.map(|s| s.trim().to_string()).filter(|s| s.len() > 24) {
                        return Some(TrackLyrics {
                            track_id,
                            synced: Vec::new(),
                            plain: Some(txt),
                            instrumental: false,
                            source: Some("Lyrics.ovh".to_string()),
                        });
                    }
                }
            }
        }
    }
    None
}

/// Fetches synced, word-timed karaoke, or plain lyrics across LRCLib -> NetEase -> Lyrist -> Lyrics.ovh.
pub async fn fetch_lyrics_for_track(
    http: &Client,
    track_id: u64,
    title: &str,
    artist: &str,
    duration_secs: f64,
) -> Result<TrackLyrics, String> {
    let pairs = extract_artist_title_pairs(title, artist);
    let target_ver_flags = detect_version_flags(title);
    let duration_param = if duration_secs.is_finite() && duration_secs > 1.0 {
        duration_secs.round().clamp(1.0, 86_400.0) as u64
    } else {
        180
    };

    // Tier 1: LRCLib (fastest synced LRC with duration & version ranking)
    let (lrclib_synced, lrclib_plain) = try_lrclib(
        http,
        track_id,
        &pairs,
        title,
        target_ver_flags,
        duration_secs,
        duration_param,
    )
    .await;
    if let Some(ref best) = lrclib_synced {
        let tight_match = best.dur_diff.is_some_and(|d| d <= 3.5) && best.score >= 130.0;
        if tight_match || best.lyrics.instrumental {
            return Ok(best.lyrics.clone());
        }
    }

    // Tier 2: NetEase Cloud Music (synced LRC + word-by-word YRC karaoke);
    // cross-compare against any loose LRCLib hit so the closer duration/version always wins!
    let netease_synced =
        try_netease(http, track_id, &pairs, target_ver_flags, duration_secs).await;
    match (lrclib_synced, netease_synced) {
        (Some(lrc), Some(ne)) => {
            if ne.score > lrc.score {
                return Ok(ne.lyrics);
            }
            return Ok(lrc.lyrics);
        }
        (Some(lrc), None) => return Ok(lrc.lyrics),
        (None, Some(ne)) => return Ok(ne.lyrics),
        (None, None) => {}
    }

    // If LRCLib had plain lyrics, prefer it over extra network calls
    if let Some(plain_lrc) = lrclib_plain {
        return Ok(plain_lrc);
    }

    // Tier 3 & 4: Lyrist & Lyrics.ovh plain-lyrics fallbacks
    if let Some(plain_fb) = try_plain_fallbacks(http, track_id, &pairs).await {
        return Ok(plain_fb);
    }

    Err("No lyrics found for this track".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_title_handles_multibyte_cjk_brackets_without_panic() {
        assert_eq!(
            clean_title("YOASOBI - 夜に駆ける 【Official Music Video】 (2020)"),
            "夜に駆ける"
        );
        assert_eq!(clean_title("Track [Remix] 【HQ】"), "Track");
    }

    #[test]
    fn extract_artist_title_pairs_prefers_embedded_artist_on_soundcloud_uploads() {
        let pairs = extract_artist_title_pairs(
            "Sơn Tùng M-TP - Lạc Trôi (Official Audio)",
            "Chill Music Channel",
        );
        assert_eq!(pairs[0], ("Sơn Tùng M-TP".to_string(), "Lạc Trôi".to_string()));
        assert_eq!(
            pairs[1],
            ("Chill Music Channel".to_string(), "Lạc Trôi".to_string())
        );
    }

    #[test]
    fn parse_lrc_supports_multiple_timestamps_and_ignores_metadata() {
        let sample = "[ar:Artist]\n[00:10.50]First line\n[00:25.00][01:05.25]Chorus\n";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 3);
        assert!((lines[0].time_secs - 10.5).abs() < 0.01);
        assert_eq!(lines[0].text, "First line");
        assert!((lines[1].time_secs - 25.0).abs() < 0.01);
        assert_eq!(lines[1].text, "Chorus");
        assert!((lines[2].time_secs - 65.25).abs() < 0.01);
        assert_eq!(lines[2].text, "Chorus");
    }

    #[test]
    fn parse_lrc_supports_enhanced_word_timed_karaoke_tags() {
        let sample = "[00:12.00]<00:12.00>Good <00:12.40>things <00:12.90>fall apart\n";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Good things fall apart");
        assert_eq!(lines[0].words.len(), 3);
        assert_eq!(lines[0].words[0].text, "Good ");
        assert!((lines[0].words[1].time_secs - 12.4).abs() < 0.01);
    }

    #[test]
    fn parse_netease_yrc_extracts_word_by_word_timing() {
        let sample = "[12000,3200](12000,500,0)Hello (12500,700,0)world\n";
        let lines = parse_netease_yrc(sample);
        assert_eq!(lines.len(), 1);
        assert!((lines[0].time_secs - 12.0).abs() < 0.01);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].text, "Hello ");
        assert!((lines[0].words[0].duration_secs - 0.5).abs() < 0.01);
        assert_eq!(lines[0].words[1].text, "world");
    }

    #[test]
    fn parse_lrc_applies_offset_tag_to_lines_and_words() {
        let sample = "[offset:+500]\n[00:10.00]<00:10.00>Hi <00:10.50>there\n";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 1);
        assert!((lines[0].time_secs - 9.5).abs() < 0.01);
        assert!((lines[0].words[0].time_secs - 9.5).abs() < 0.01);
        assert!((lines[0].words[1].time_secs - 10.0).abs() < 0.01);
    }

    #[test]
    fn candidate_scoring_prefers_matching_duration_and_version_over_wrong_edit() {
        let pairs = extract_artist_title_pairs(
            "Sơn Tùng M-TP - Lạc Trôi (Official Audio) prod. Triple D | HQ",
            "Reupload Channel",
        );
        assert_eq!(pairs[0], ("Sơn Tùng M-TP".to_string(), "Lạc Trôi".to_string()));
        let ver = detect_version_flags("Sơn Tùng M-TP - Lạc Trôi (Official Audio)");
        let (studio_score, _) = score_lyrics_candidate(
            &pairs,
            ver,
            233.0,
            "Lạc Trôi",
            "Sơn Tùng M-TP",
            Some(233.5),
            false,
        );
        let (wrong_live_score, _) = score_lyrics_candidate(
            &pairs,
            ver,
            233.0,
            "Lạc Trôi (Live Concert)",
            "Sơn Tùng M-TP",
            Some(260.0),
            false,
        );
        assert!(studio_score > wrong_live_score + 100.0);
    }
}
