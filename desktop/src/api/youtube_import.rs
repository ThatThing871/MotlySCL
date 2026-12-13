// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Public YouTube & YouTube Music playlist metadata extraction.
//!
//! Fetches track titles and artist/channel metadata strictly from public playlist
//! endpoints (`music.youtube.com` / `www.youtube.com` `youtubei/v1/browse`) under
//! the importer's `15s` timeout and `2 MiB` size cap, with zero SoundCloud auth
//! headers and zero YouTube media downloading. Extracted seeds are matched
//! locally against SoundCloud search by `importer::match_seeds_on_soundcloud`.

use std::collections::HashSet;
use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::Client;
use serde_json::{json, Value};
use url::Url;

use crate::api::importer::{ExtractedPlaylist, ImportedSeed};

const YT_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const YT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const YT_MAX_EXTRACTED_SEEDS: usize = 100;

const YTM_BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const YT_WEB_BROWSE_URL: &str = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";

fn is_youtube_noise_tag(inner: &str) -> bool {
    let low = inner.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    matches!(
        low.as_str(),
        "mv" | "m/v"
            | "music video"
            | "video"
            | "audio"
            | "audio only"
            | "lyrics"
            | "lyric"
            | "lyric video"
            | "lyrics video"
            | "visualizer"
            | "hq"
            | "hd"
            | "4k"
            | "uhd"
            | "explicit"
            | "clean"
            | "clean version"
            | "full song"
    ) || low.starts_with("official ")
        || low.starts_with("prod.")
        || low.starts_with("prod ")
}

fn strip_bracketed_noise_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open_idx) = rest.find(['(', '[']) {
        let open_ch = rest.as_bytes()[open_idx] as char;
        let close_ch = if open_ch == '(' { ')' } else { ']' };
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 1..];
        if let Some(close_idx) = after_open.find(close_ch) {
            let inner = &after_open[..close_idx];
            if is_youtube_noise_tag(inner) {
                out.push(' ');
            } else {
                out.push(open_ch);
                out.push_str(inner);
                out.push(close_ch);
            }
            rest = &after_open[close_idx + 1..];
        } else {
            out.push_str(&rest[open_idx..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Validates and extracts a YouTube / YouTube Music playlist ID from the `list`
/// query parameter (`/playlist?list=...` or `/watch?v=...&list=...`).
pub fn extract_youtube_playlist_id(url: &Url) -> Result<String, String> {
    let raw = url
        .query_pairs()
        .find(|(k, _)| k == "list")
        .map(|(_, v)| v.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Could not find a YouTube playlist ID (?list=...) in that URL.".to_string()
        })?;

    if raw.eq_ignore_ascii_case("WL") || raw.eq_ignore_ascii_case("LL") {
        return Err(
            "YouTube Watch Later / Liked Videos playlists are private and cannot be imported."
                .to_string(),
        );
    }

    if raw.len() < 8
        || raw.len() > 128
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid YouTube playlist ID format.".to_string());
    }

    Ok(raw)
}

async fn post_browse_json(
    no_redirect_http: &Client,
    endpoint: &str,
    body: &Value,
    platform: &str,
) -> Result<Value, String> {
    tokio::time::timeout(YT_FETCH_TIMEOUT, async {
        let mut resp = no_redirect_http
            .post(endpoint)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| format!("{platform} request failed: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("{platform} returned HTTP {}", resp.status()));
        }
        if let Some(len) = resp.content_length() {
            if len > YT_MAX_RESPONSE_BYTES as u64 {
                return Err(format!("{platform} response exceeded 2 MiB size limit."));
            }
        }
        let mut buf = Vec::with_capacity(
            resp.content_length()
                .map(|n| (n as usize).min(YT_MAX_RESPONSE_BYTES))
                .unwrap_or(64 * 1024),
        );
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("{platform} read error: {e}"))?
        {
            if buf.len().saturating_add(chunk.len()) > YT_MAX_RESPONSE_BYTES {
                return Err(format!("{platform} response exceeded 2 MiB size limit."));
            }
            buf.extend_from_slice(&chunk);
        }
        serde_json::from_slice::<Value>(&buf)
            .map_err(|e| format!("{platform} JSON parse error: {e}"))
    })
    .await
    .map_err(|_| {
        format!(
            "{platform} request timed out after {}s.",
            YT_FETCH_TIMEOUT.as_secs()
        )
    })?
}

/// Fetches public playlist tracks from YouTube / YouTube Music.
///
/// Tries YouTube Music (`WEB_REMIX`) first because it returns clean canonical
/// `(title, artist)` pairs (~1 MB JSON for 100 tracks), then falls back to
/// standard YouTube (`WEB`) for non-music or general user playlists.
pub async fn extract_youtube_playlist(
    no_redirect_http: &Client,
    url: &Url,
    platform: &str,
) -> Result<ExtractedPlaylist, String> {
    let list_id = extract_youtube_playlist_id(url)?;
    let browse_id = if list_id.starts_with("VL") {
        list_id
    } else {
        format!("VL{list_id}")
    };

    let ytm_body = json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20260601.01.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "browseId": browse_id
    });

    if let Ok(val) = post_browse_json(no_redirect_http, YTM_BROWSE_URL, &ytm_body, platform).await {
        let parsed = parse_ytm_browse_json(&val, platform);
        if !parsed.seeds.is_empty() {
            return Ok(parsed);
        }
    }

    let web_body = json!({
        "context": {
            "client": {
                "clientName": "WEB",
                "clientVersion": "2.20260601.00.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "browseId": browse_id
    });

    let val = post_browse_json(no_redirect_http, YT_WEB_BROWSE_URL, &web_body, platform).await?;
    Ok(parse_yt_web_browse_json(&val, platform))
}

fn joined_runs(v: &Value) -> String {
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.trim().to_string();
    }
    if let Some(s) = v.get("content").and_then(Value::as_str) {
        return s.trim().to_string();
    }
    v.get("runs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| r.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn clean_artist_channel(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(stripped) = s.strip_suffix(" - Topic") {
        s = stripped.trim();
    }
    if let Some((before_bullet, _)) = s.split_once(" • ") {
        s = before_bullet.trim();
    }
    // Skip duration / view-count strings if a secondary column had no artist name.
    if s.chars().all(|c| c.is_ascii_digit() || c == ':')
        || s.to_ascii_lowercase().ends_with(" views")
        || s.to_ascii_lowercase().ends_with(" plays")
    {
        return String::new();
    }
    s.to_string()
}

/// Cleans common YouTube noise tags (`(Official Video)`, `[MV]`, `(Lyrics)`, etc.)
/// and splits `"Artist - Title"` when embedded in a raw video title.
pub fn clean_youtube_title_and_artist(raw_title: &str, raw_channel: &str) -> Option<ImportedSeed> {
    let mut cleaned = strip_bracketed_noise_tags(raw_title);
    // Drop trailing pipe metadata (e.g. "Song - Artist | Director | Label") when present.
    if let Some((head, _)) = cleaned.split_once(" | ") {
        if head.trim().len() >= 3 {
            cleaned = head.trim().to_string();
        }
    }
    // Collapse consecutive whitespace and trim stray trailing separators.
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_matches(|c: char| matches!(c, '-' | '–' | '—' | '|' | ' '))
        .trim();

    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("[Deleted video]")
        || trimmed.eq_ignore_ascii_case("[Private video]")
    {
        return None;
    }

    let channel = clean_artist_channel(raw_channel);

    // If the video title itself is formatted as "Artist - Track", prefer that split
    // when the channel looks like a label/uploader or matches nothing.
    for sep in [" - ", " – ", " — "] {
        if let Some((left, right)) = trimmed.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if l.len() >= 2 && r.len() >= 2 && l.len() <= 60 {
                return Some(ImportedSeed {
                    artist: l.to_string(),
                    title: r.to_string(),
                });
            }
        }
    }

    Some(ImportedSeed {
        title: trimmed.to_string(),
        artist: channel,
    })
}

fn push_unique_seed(out: &mut Vec<ImportedSeed>, seen: &mut HashSet<String>, seed: ImportedSeed) {
    if out.len() >= YT_MAX_EXTRACTED_SEEDS || seed.title.is_empty() {
        return;
    }
    let key = format!(
        "{}\0{}",
        seed.artist.to_ascii_lowercase(),
        seed.title.to_ascii_lowercase()
    );
    if seen.insert(key) {
        out.push(seed);
    }
}

/// Parses YouTube Music (`WEB_REMIX`) `browse` JSON into an `ExtractedPlaylist`.
pub fn parse_ytm_browse_json(val: &Value, platform: &str) -> ExtractedPlaylist {
    let mut title = format!("{platform} Playlist");
    let mut seeds = Vec::new();
    let mut seen = HashSet::new();
    walk_ytm_json(val, &mut title, &mut seeds, &mut seen);
    ExtractedPlaylist {
        title,
        source_name: platform.to_string(),
        seeds,
    }
}

fn walk_ytm_json(
    val: &Value,
    playlist_title: &mut String,
    out: &mut Vec<ImportedSeed>,
    seen: &mut HashSet<String>,
) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                walk_ytm_json(item, playlist_title, out, seen);
            }
        }
        Value::Object(map) => {
            if let Some(hdr) = map.get("musicResponsiveHeaderRenderer") {
                let t = joined_runs(&hdr["title"]);
                if !t.is_empty() {
                    *playlist_title = t;
                }
            }
            if let Some(mf) = map.get("microformatDataRenderer") {
                if let Some(t) = mf.get("title").and_then(Value::as_str) {
                    let t = t.trim();
                    if !t.is_empty() && playlist_title.ends_with(" Playlist") {
                        *playlist_title = t.to_string();
                    }
                }
            }
            if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                if let Some(cols) = item.get("flexColumns").and_then(Value::as_array) {
                    let raw_title = cols
                        .first()
                        .map(|c| joined_runs(&c["musicResponsiveListItemFlexColumnRenderer"]["text"]))
                        .unwrap_or_default();
                    let raw_artist = cols
                        .get(1)
                        .map(|c| joined_runs(&c["musicResponsiveListItemFlexColumnRenderer"]["text"]))
                        .unwrap_or_default();
                    let artist = clean_artist_channel(&raw_artist);
                    let title = raw_title.trim().to_string();
                    if !title.is_empty()
                        && !title.eq_ignore_ascii_case("[Deleted video]")
                        && !title.eq_ignore_ascii_case("[Private video]")
                    {
                        push_unique_seed(out, seen, ImportedSeed { title, artist });
                    }
                }
                return;
            }
            for v in map.values() {
                if v.is_object() || v.is_array() {
                    walk_ytm_json(v, playlist_title, out, seen);
                }
            }
        }
        _ => {}
    }
}

/// Parses standard YouTube (`WEB`) `browse` JSON (`playlistVideoRenderer` &
/// `lockupMetadataViewModel`) into an `ExtractedPlaylist`.
pub fn parse_yt_web_browse_json(val: &Value, platform: &str) -> ExtractedPlaylist {
    let mut title = val
        .pointer("/metadata/playlistMetadataRenderer/title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{platform} Playlist"));
    let mut seeds = Vec::new();
    let mut seen = HashSet::new();
    walk_yt_web_json(val, &mut title, &mut seeds, &mut seen);
    ExtractedPlaylist {
        title,
        source_name: platform.to_string(),
        seeds,
    }
}

fn walk_yt_web_json(
    val: &Value,
    playlist_title: &mut String,
    out: &mut Vec<ImportedSeed>,
    seen: &mut HashSet<String>,
) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                walk_yt_web_json(item, playlist_title, out, seen);
            }
        }
        Value::Object(map) => {
            if let Some(meta) = map.get("playlistMetadataRenderer") {
                if let Some(t) = meta.get("title").and_then(Value::as_str) {
                    let t = t.trim();
                    if !t.is_empty() {
                        *playlist_title = t.to_string();
                    }
                }
            }
            if let Some(pvr) = map.get("playlistVideoRenderer") {
                let raw_title = joined_runs(&pvr["title"]);
                let raw_channel = joined_runs(&pvr["shortBylineText"]);
                if let Some(seed) = clean_youtube_title_and_artist(&raw_title, &raw_channel) {
                    push_unique_seed(out, seen, seed);
                }
                return;
            }
            if let Some(lm) = map.get("lockupMetadataViewModel") {
                let raw_title = joined_runs(&lm["title"]);
                let raw_channel = lm
                    .pointer("/metadata/contentMetadataViewModel/metadataRows/0/metadataParts/0/text")
                    .map(joined_runs)
                    .unwrap_or_default();
                if let Some(seed) = clean_youtube_title_and_artist(&raw_title, &raw_channel) {
                    push_unique_seed(out, seen, seed);
                }
                return;
            }
            for v in map.values() {
                if v.is_object() || v.is_array() {
                    walk_yt_web_json(v, playlist_title, out, seen);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_validates_youtube_playlist_ids() {
        let u1 = Url::parse("https://www.youtube.com/playlist?list=PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i").unwrap();
        assert_eq!(
            extract_youtube_playlist_id(&u1).unwrap(),
            "PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i"
        );

        let u2 = Url::parse("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=OLAK5uy_k1234567890").unwrap();
        assert_eq!(
            extract_youtube_playlist_id(&u2).unwrap(),
            "OLAK5uy_k1234567890"
        );

        let private_wl = Url::parse("https://www.youtube.com/playlist?list=WL").unwrap();
        assert!(extract_youtube_playlist_id(&private_wl).is_err());

        let missing = Url::parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        assert!(extract_youtube_playlist_id(&missing).is_err());

        let bad_chars = Url::parse("https://www.youtube.com/playlist?list=PL12345678/../../evil").unwrap();
        assert!(extract_youtube_playlist_id(&bad_chars).is_err());
    }

    #[test]
    fn cleans_youtube_titles_and_topic_channels() {
        let s1 = clean_youtube_title_and_artist(
            "Daft Punk - One More Time (Official Music Video) [HD]",
            "Daft Punk",
        )
        .unwrap();
        assert_eq!(s1.artist, "Daft Punk");
        assert_eq!(s1.title, "One More Time");

        let s2 = clean_youtube_title_and_artist("Instant Crush (Official Audio)", "Daft Punk - Topic")
            .unwrap();
        assert_eq!(s2.artist, "Daft Punk");
        assert_eq!(s2.title, "Instant Crush");

        assert!(clean_youtube_title_and_artist("[Deleted video]", "").is_none());
        assert!(clean_youtube_title_and_artist("[Private video]", "").is_none());
    }

    #[test]
    fn parses_ytm_and_web_browse_payloads() {
        let ytm = json!({
            "header": {
                "musicResponsiveHeaderRenderer": {
                    "title": { "runs": [{ "text": "Late Night Synth" }] }
                }
            },
            "contents": [{
                "musicResponsiveListItemRenderer": {
                    "flexColumns": [
                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Nightcall" }] } } },
                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Kavinsky • OutRun • 2013" }] } } }
                    ]
                }
            }]
        });
        let extracted = parse_ytm_browse_json(&ytm, "YouTube Music");
        assert_eq!(extracted.title, "Late Night Synth");
        assert_eq!(extracted.seeds.len(), 1);
        assert_eq!(extracted.seeds[0].title, "Nightcall");
        assert_eq!(extracted.seeds[0].artist, "Kavinsky");

        let web = json!({
            "metadata": { "playlistMetadataRenderer": { "title": "Chill Mix" } },
            "contents": [
                {
                    "playlistVideoRenderer": {
                        "title": { "runs": [{ "text": "Porter Robinson - Shelter (Official Video)" }] },
                        "shortBylineText": { "runs": [{ "text": "Porter Robinson" }] }
                    }
                },
                {
                    "lockupMetadataViewModel": {
                        "title": { "content": "Midnight City [MV]" },
                        "metadata": {
                            "contentMetadataViewModel": {
                                "metadataRows": [{
                                    "metadataParts": [{ "text": { "content": "M83 - Topic" } }]
                                }]
                            }
                        }
                    }
                }
            ]
        });
        let extracted_web = parse_yt_web_browse_json(&web, "YouTube");
        assert_eq!(extracted_web.title, "Chill Mix");
        assert_eq!(extracted_web.seeds.len(), 2);
        assert_eq!(extracted_web.seeds[0].artist, "Porter Robinson");
        assert_eq!(extracted_web.seeds[0].title, "Shelter");
        assert_eq!(extracted_web.seeds[1].artist, "M83");
        assert_eq!(extracted_web.seeds[1].title, "Midnight City");
    }
}
