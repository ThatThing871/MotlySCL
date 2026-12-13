// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Synced & plain lyrics fetcher powered by the open, zero-key LRCLib API (`https://lrclib.net`).

use reqwest::header::USER_AGENT;
use reqwest::Client;
use serde::Deserialize;

const MAX_LYRICS_BYTES: usize = 512 * 1024;
const LYRICS_USER_AGENT: &str = concat!("MotlySCL/", env!("CARGO_PKG_VERSION"), " (https://motlysuana.org)");

#[derive(Debug, Clone)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct TrackLyrics {
    pub track_id: u64,
    pub synced: Vec<LyricLine>,
    pub plain: Option<String>,
    pub instrumental: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibItem {
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
    #[serde(default)]
    instrumental: bool,
}

/// Cleans SoundCloud-style noise from track titles (brackets, "(Official Audio)", "prod. ...", etc.).
fn clean_title(raw: &str) -> String {
    let mut s = raw.to_string();
    // Strip (...) and [...] and 【...】 suffixes that often confuse lyrics lookup.
    // Always advance past `close.len_utf8()` so multi-byte closing delimiters never panic.
    for (open, close) in [('(', ')'), ('[', ']'), ('【', '】')] {
        while let Some(i) = s.find(open) {
            if let Some(j) = s[i..].find(close) {
                s.replace_range(i..(i + j + close.len_utf8()), " ");
            } else {
                break;
            }
        }
    }
    // If title is "Artist - Song", take the song part
    if let Some((_, right)) = s.split_once(" - ") {
        if !right.trim().is_empty() {
            s = right.to_string();
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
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

/// Parses `[mm:ss.xx]` (including multi-tag lines `[00:12.00][01:24.00]Text`) LRC lyrics into sorted `LyricLine`s.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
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
                // Skip non-timestamp metadata lines like [ar:Artist] or [ti:Title]
                rest = "";
                break;
            } else {
                break;
            }
        }
        let text = rest.trim();
        if !timestamps.is_empty() && !text.is_empty() {
            for t in timestamps {
                out.push(LyricLine {
                    time_secs: t,
                    text: text.to_string(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

fn item_to_lyrics(track_id: u64, item: LrcLibItem) -> Option<TrackLyrics> {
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
    })
}

async fn read_capped_json<T: serde::de::DeserializeOwned>(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<T, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err("LRCLib response exceeded maximum allowed size".to_string());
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
        .map_err(|e| format!("LRCLib read error: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("LRCLib response exceeded maximum allowed size".to_string());
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf).map_err(|e| format!("LRCLib JSON parse error: {e}"))
}

/// Fetches synced or plain lyrics from LRCLib for a SoundCloud track.
pub async fn fetch_lyrics_for_track(
    http: &Client,
    track_id: u64,
    title: &str,
    artist: &str,
    duration_secs: f64,
) -> Result<TrackLyrics, String> {
    let cleaned_title = clean_title(title);
    let q_title = if cleaned_title.is_empty() {
        title.trim().to_string()
    } else {
        cleaned_title
    };
    let q_artist = artist.trim();
    let duration_param = if duration_secs.is_finite() && duration_secs > 1.0 {
        duration_secs.round().clamp(1.0, 86_400.0) as u64
    } else {
        180
    };

    // 1. Try exact match first
    let get_url = format!(
        "https://lrclib.net/api/get?artist_name={}&track_name={}&duration={}",
        urlencoding::encode(q_artist),
        urlencoding::encode(&q_title),
        duration_param
    );
    if let Ok(resp) = http
        .get(&get_url)
        .header(USER_AGENT, LYRICS_USER_AGENT)
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(item) = read_capped_json::<LrcLibItem>(resp, MAX_LYRICS_BYTES).await {
                if let Some(lyrics) = item_to_lyrics(track_id, item) {
                    return Ok(lyrics);
                }
            }
        }
    }

    // 2. Fallback to fuzzy search with "artist title", "cleaned title", then raw title (deduplicated)
    let mut queries: Vec<String> = Vec::with_capacity(3);
    for candidate in [
        format!("{q_artist} {q_title}"),
        q_title.clone(),
        title.trim().to_string(),
    ] {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() && !queries.iter().any(|existing| existing == trimmed) {
            queries.push(trimmed.to_string());
        }
    }
    for trimmed in queries {
        let search_url = format!(
            "https://lrclib.net/api/search?q={}",
            urlencoding::encode(&trimmed)
        );
        if let Ok(resp) = http
            .get(&search_url)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(items) =
                    read_capped_json::<Vec<LrcLibItem>>(resp, MAX_LYRICS_BYTES).await
                {
                    // Prefer synced lyrics first
                    if let Some(found) = items.iter().find(|it| {
                        it.synced_lyrics
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                    }) {
                        if let Some(lyrics) = item_to_lyrics(
                            track_id,
                            LrcLibItem {
                                synced_lyrics: found.synced_lyrics.clone(),
                                plain_lyrics: found.plain_lyrics.clone(),
                                instrumental: found.instrumental,
                            },
                        ) {
                            return Ok(lyrics);
                        }
                    }
                    for item in items {
                        if let Some(lyrics) = item_to_lyrics(track_id, item) {
                            return Ok(lyrics);
                        }
                    }
                }
            }
        }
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
}
