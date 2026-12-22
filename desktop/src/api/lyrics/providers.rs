// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Individual network lyrics providers:
//! - **LRCLIB v2** (`/api/get` + `/api/v2/search` + `/api/get/{id}` with `lyricsfile` word-sync)
//! - **LyricsPlus (KPOE)** (opt-in `/v2/lyrics/get` syllable-sync + background vocals + duet)
//! - **NetEase Cloud Music** (`YRC` word-sync + `LRC`)
//! - **Lyrist** & **Lyrics.ovh** (plain fallback)
//!
//! Every provider runs over the neutral `no_redirect_http` client (HTTPS-only, zero redirects,
//! zero SoundCloud auth headers), strict `<= 4s` per-request timeout, `<= 512 KiB` response cap,
//! and cancellation-safe RAII Circuit Breaker protection (`record_success` only after full body read).

use reqwest::header::USER_AGENT;
use reqwest::{Client, StatusCode};
use serde::Deserialize;

use super::breaker::{self, LyricsProviderId};
use super::normalize::{
    build_lrclib_search_queries, candidate_passes_identity_gate, score_lyrics_candidate,
};
use super::parsers::{
    detect_word_precision, parse_lrc, parse_lyricsfile, parse_lyricsplus_json, parse_netease_yrc,
};
use super::url_guard::{
    resolve_and_pin_custom_mirror, validate_lyricsplus_mirror_url, DEFAULT_LYRICSPLUS_MIRROR,
};
use super::{SyncPrecision, TrackLyrics, LYRICS_USER_AGENT, MAX_LYRICS_BYTES, SOURCE_TIMEOUT};

/// Maximum duration gap (seconds) for accepting synced timestamps; beyond this a song is
/// likely a different remix/edit whose timestamps would drift badly (keep plain text if any).
const MAX_SYNCED_DURATION_DRIFT_SECS: f64 = 35.0;

#[derive(Debug, Clone)]
pub(crate) struct ScoredLyrics {
    pub lyrics: TrackLyrics,
    pub score: f64,
    pub text_score: f64,
    pub title_sim: f64,
    pub dur_diff: Option<f64>,
}

#[derive(Debug, Default)]
pub(crate) struct LrclibResult {
    pub synced: Option<ScoredLyrics>,
    pub plain: Option<TrackLyrics>,
    pub had_transient_error: bool,
}

#[derive(Debug, Default)]
pub(crate) struct ProviderResult {
    pub synced: Option<ScoredLyrics>,
    pub had_transient_error: bool,
}

#[derive(Debug, Default)]
pub(crate) struct PlainResult {
    pub plain: Option<TrackLyrics>,
    pub had_transient_error: bool,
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
    #[serde(default)]
    synced_lyrics: Option<String>,
    #[serde(default)]
    plain_lyrics: Option<String>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    has_word_sync: bool,
    #[serde(default)]
    lyricsfile: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibV2SearchItem {
    id: u64,
    #[serde(default)]
    track_name: Option<String>,
    #[serde(default)]
    artist_name: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    has_word_sync: bool,
    #[serde(default)]
    has_synced_lyrics: bool,
    #[serde(default)]
    has_plain_lyrics: bool,
    #[serde(default)]
    has_lyricsfile: bool,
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
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    artist: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LyricsOvhResp {
    lyrics: Option<String>,
}

enum BodyReadError {
    TooLarge,
    Transport,
}

async fn read_capped_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, BodyReadError> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(BodyReadError::TooLarge);
        }
    }
    let mut buf = Vec::with_capacity(
        resp.content_length()
            .map(|n| (n as usize).min(max_bytes))
            .unwrap_or(4096),
    );
    loop {
        match tokio::time::timeout(SOURCE_TIMEOUT, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(BodyReadError::TooLarge);
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => return Ok(buf),
            Ok(Err(_)) | Err(_) => return Err(BodyReadError::Transport),
        }
    }
}

enum FetchBytesOutcome {
    Ok(Vec<u8>),
    NotFound,
    Unavailable,
}

/// Sends a single HTTP request and reads its complete bounded body under a cancellation-safe
/// RAII [`breaker::ProbeGuard`]:
/// - Records `success` ONLY after the full response body completes cleanly.
/// - Records `transient_failure` on connect/timeout/body-read errors, `429`, `5xx`, or `3xx`.
/// - Automatically releases a `HalfOpen` probe on future drop/cancellation.
async fn send_and_read_capped(
    req: reqwest::RequestBuilder,
    provider: LyricsProviderId,
    max_bytes: usize,
) -> FetchBytesOutcome {
    let Some(guard) = breaker::try_acquire(provider) else {
        return FetchBytesOutcome::Unavailable;
    };

    match req.timeout(SOURCE_TIMEOUT).send().await {
        Ok(resp) => {
            let status = resp.status();
            if status.is_success() {
                match read_capped_bytes(resp, max_bytes).await {
                    Ok(bytes) => {
                        guard.mark_success();
                        FetchBytesOutcome::Ok(bytes)
                    }
                    Err(BodyReadError::TooLarge) => {
                        guard.mark_neutral();
                        FetchBytesOutcome::NotFound
                    }
                    Err(BodyReadError::Transport) => {
                        guard.mark_transient_failure(None);
                        FetchBytesOutcome::Unavailable
                    }
                }
            } else if status == StatusCode::NOT_FOUND {
                guard.mark_neutral();
                FetchBytesOutcome::NotFound
            } else if status == StatusCode::TOO_MANY_REQUESTS
                || status.is_server_error()
                || status.is_redirection()
            {
                let retry_after = if status == StatusCode::TOO_MANY_REQUESTS {
                    breaker::parse_retry_after(&resp)
                } else {
                    None
                };
                guard.mark_transient_failure(retry_after);
                FetchBytesOutcome::Unavailable
            } else {
                guard.mark_neutral();
                FetchBytesOutcome::NotFound
            }
        }
        Err(_) => {
            guard.mark_transient_failure(None);
            FetchBytesOutcome::Unavailable
        }
    }
}

fn lrclib_item_to_lyrics(track_id: u64, item: LrcLibItem) -> Option<TrackLyrics> {
    // 1. Prefer LRCLIB v2 `lyricsfile` word/syllable sync whenever available & valid.
    if item.has_word_sync {
        if let Some(ref lf_raw) = item.lyricsfile {
            if !lf_raw.trim().is_empty() {
                if let Ok(parsed) = parse_lyricsfile(lf_raw) {
                    if !parsed.lines.is_empty() && parsed.precision >= SyncPrecision::Word {
                        let plain = item
                            .plain_lyrics
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        return Some(TrackLyrics {
                            track_id,
                            synced: parsed.lines,
                            plain,
                            instrumental: item.instrumental || parsed.instrumental,
                            source: Some("LRCLib".to_string()),
                            precision: parsed.precision,
                        });
                    }
                }
            }
        }
    }

    // 2. Fall back to standard / Enhanced LRC `syncedLyrics`, then `lyricsfile` line-sync.
    let mut synced = item
        .synced_lyrics
        .as_deref()
        .map(parse_lrc)
        .unwrap_or_default();
    if synced.is_empty() {
        if let Some(ref lf_raw) = item.lyricsfile {
            if let Ok(parsed) = parse_lyricsfile(lf_raw) {
                synced = parsed.lines;
            }
        }
    }
    let plain = item
        .plain_lyrics
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if synced.is_empty() && plain.is_none() && !item.instrumental {
        return None;
    }
    let precision = if synced.is_empty() {
        SyncPrecision::Plain
    } else {
        detect_word_precision(&synced)
    };
    Some(TrackLyrics {
        track_id,
        synced,
        plain,
        instrumental: item.instrumental,
        source: Some("LRCLib".to_string()),
        precision,
    })
}

fn score_lrclib_item(
    track_id: u64,
    item: LrcLibItem,
    pairs: &[(String, String)],
    target_ver_flags: u16,
    duration_secs: f64,
    exact_bonus: f64,
) -> (Option<ScoredLyrics>, Option<TrackLyrics>) {
    let cand_title = item.track_name.clone().unwrap_or_default();
    let cand_artist = item.artist_name.clone().unwrap_or_default();
    let cand_dur = item.duration;
    let Some(lyrics) = lrclib_item_to_lyrics(track_id, item) else {
        return (None, None);
    };
    let scored = score_lyrics_candidate(
        pairs,
        target_ver_flags,
        duration_secs,
        &cand_title,
        &cand_artist,
        cand_dur,
        lyrics.precision,
    );
    if cand_title.is_empty() || !candidate_passes_identity_gate(&scored) {
        return (None, None);
    }
    if !lyrics.synced.is_empty() || lyrics.instrumental {
        if scored
            .dur_diff
            .is_some_and(|d| d > MAX_SYNCED_DURATION_DRIFT_SECS)
        {
            // Duration drift is too wide for synced playback (e.g. long remix vs studio):
            // degrade cleanly to plain lyrics instead of desynced karaoke.
            let plain_text = lyrics.plain.or_else(|| {
                let joined: String = lyrics
                    .synced
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let trimmed = joined.trim().to_string();
                (!trimmed.is_empty()).then_some(trimmed)
            });
            let plain_only = plain_text.map(|p| TrackLyrics {
                track_id,
                synced: Vec::new(),
                plain: Some(p),
                instrumental: false,
                source: lyrics.source,
                precision: SyncPrecision::Plain,
            });
            return (None, plain_only);
        }
        return (
            Some(ScoredLyrics {
                lyrics,
                score: scored.total + exact_bonus,
                text_score: scored.text_score,
                title_sim: scored.title_sim,
                dur_diff: scored.dur_diff,
            }),
            None,
        );
    }
    (None, Some(lyrics))
}

/// Fetches lyrics from LRCLIB using:
/// 1. Exact `/api/get` (parses `hasWordSync` + `lyricsfile` word/syllable timings)
/// 2. Metadata-only `/api/v2/search` -> ranks candidates -> fetches full payload via `/api/get/{id}`
///    for only the top 2 matches
/// 3. Automatic fallback to `/api/search` only if `/api/v2/search` is unavailable.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_lrclib(
    http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
    raw_title: &str,
    raw_artist: &str,
    target_ver_flags: u16,
    duration_secs: f64,
    duration_param: u64,
) -> LrclibResult {
    if breaker::is_blocked(LyricsProviderId::Lrclib) {
        return LrclibResult {
            had_transient_error: true,
            ..LrclibResult::default()
        };
    }

    let mut out = LrclibResult::default();

    // 1. Exact `/api/get` lookup across normalized `(artist, title)` pairs.
    for (q_artist, q_title) in pairs.iter().take(2) {
        if q_title.is_empty() {
            continue;
        }
        let get_url = format!(
            "https://lrclib.net/api/get?artist_name={}&track_name={}&duration={}",
            urlencoding::encode(q_artist),
            urlencoding::encode(q_title),
            duration_param
        );
        let req = http.get(&get_url).header(USER_AGENT, LYRICS_USER_AGENT);
        match send_and_read_capped(req, LyricsProviderId::Lrclib, MAX_LYRICS_BYTES).await {
            FetchBytesOutcome::Ok(bytes) => {
                if let Ok(item) = serde_json::from_slice::<LrcLibItem>(&bytes) {
                    let (scored, plain) = score_lrclib_item(
                        track_id,
                        item,
                        pairs,
                        target_ver_flags,
                        duration_secs,
                        22.0,
                    );
                    if let Some(s) = scored {
                        let is_word_or_inst = (s.lyrics.precision >= SyncPrecision::Word
                            || s.lyrics.instrumental)
                            && s.title_sim >= 0.65
                            && s.dur_diff.is_none_or(|d| d <= 3.5);
                        if out.synced.as_ref().is_none_or(|cur| s.score > cur.score) {
                            out.synced = Some(s);
                        }
                        if is_word_or_inst {
                            return out;
                        }
                    } else if out.plain.is_none() {
                        out.plain = plain;
                    }
                }
            }
            FetchBytesOutcome::NotFound => {}
            FetchBytesOutcome::Unavailable => {
                out.had_transient_error = true;
                return out;
            }
        }
    }

    // 2. Deduplicated search queries for `/api/v2/search` (metadata-only, tiny JSON),
    //    never emitting artist-only queries for ambiguous dashed titles.
    let queries = build_lrclib_search_queries(pairs, raw_title, raw_artist);

    let mut ranked_v2_ids: Vec<(u64, f64, bool)> = Vec::new();
    let mut plain_candidate_id: Option<u64> = None;
    let mut v2_supported = true;

    for trimmed in queries.iter().take(2) {
        let search_url = format!(
            "https://lrclib.net/api/v2/search?q={}",
            urlencoding::encode(trimmed)
        );
        let req = http.get(&search_url).header(USER_AGENT, LYRICS_USER_AGENT);
        match send_and_read_capped(req, LyricsProviderId::Lrclib, MAX_LYRICS_BYTES).await {
            FetchBytesOutcome::Ok(bytes) => {
                if let Ok(items) = serde_json::from_slice::<Vec<LrcLibV2SearchItem>>(&bytes) {
                    for item in items {
                        let cand_title = item.track_name.as_deref().unwrap_or_default();
                        let cand_artist = item.artist_name.as_deref().unwrap_or_default();
                        if cand_title.is_empty() {
                            continue;
                        }
                        let hint_prec = if item.has_word_sync && item.has_lyricsfile {
                            SyncPrecision::Word
                        } else if item.has_synced_lyrics || item.instrumental {
                            SyncPrecision::Line
                        } else {
                            SyncPrecision::Plain
                        };
                        let scored = score_lyrics_candidate(
                            pairs,
                            target_ver_flags,
                            duration_secs,
                            cand_title,
                            cand_artist,
                            item.duration,
                            hint_prec,
                        );
                        if !candidate_passes_identity_gate(&scored) {
                            continue;
                        }
                        if item.has_synced_lyrics || item.has_word_sync || item.instrumental {
                            if scored
                                .dur_diff
                                .is_some_and(|d| d > MAX_SYNCED_DURATION_DRIFT_SECS)
                            {
                                // Keep identity-matching synced-only or plain entries as plain
                                // candidates so `score_lrclib_item` can fetch & convert to plain
                                // text instead of dropping valid lyrics on long remixes.
                                if (item.has_plain_lyrics
                                    || item.has_synced_lyrics
                                    || item.has_word_sync)
                                    && plain_candidate_id.is_none()
                                {
                                    plain_candidate_id = Some(item.id);
                                }
                                continue;
                            }
                            if !ranked_v2_ids.iter().any(|(id, _, _)| *id == item.id) {
                                ranked_v2_ids.push((item.id, scored.total, item.has_word_sync));
                            }
                        } else if item.has_plain_lyrics && plain_candidate_id.is_none() {
                            plain_candidate_id = Some(item.id);
                        }
                    }
                    if ranked_v2_ids
                        .iter()
                        .any(|&(_, score, ws)| ws && score >= 155.0)
                    {
                        break;
                    }
                }
            }
            FetchBytesOutcome::NotFound => {
                v2_supported = false;
                break;
            }
            FetchBytesOutcome::Unavailable => {
                out.had_transient_error = true;
                return out;
            }
        }
    }

    if v2_supported && !ranked_v2_ids.is_empty() {
        ranked_v2_ids.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (id, est_score, _) in ranked_v2_ids.into_iter().take(2) {
            if out
                .synced
                .as_ref()
                .is_some_and(|b| b.lyrics.precision >= SyncPrecision::Word && b.score >= est_score)
            {
                break;
            }
            let by_id_url = format!("https://lrclib.net/api/get/{id}");
            let req = http.get(&by_id_url).header(USER_AGENT, LYRICS_USER_AGENT);
            match send_and_read_capped(req, LyricsProviderId::Lrclib, MAX_LYRICS_BYTES).await {
                FetchBytesOutcome::Ok(bytes) => {
                    if let Ok(item) = serde_json::from_slice::<LrcLibItem>(&bytes) {
                        let (scored, plain) = score_lrclib_item(
                            track_id,
                            item,
                            pairs,
                            target_ver_flags,
                            duration_secs,
                            0.0,
                        );
                        if let Some(s) = scored {
                            let got_word = s.lyrics.precision >= SyncPrecision::Word
                                && s.dur_diff.is_some_and(|d| d <= 3.5);
                            if out.synced.as_ref().is_none_or(|cur| s.score > cur.score) {
                                out.synced = Some(s);
                            }
                            if got_word {
                                break;
                            }
                        } else if out.plain.is_none() {
                            out.plain = plain;
                        }
                    }
                }
                FetchBytesOutcome::NotFound => {}
                FetchBytesOutcome::Unavailable => {
                    out.had_transient_error = true;
                    break;
                }
            }
        }
    } else if v2_supported && out.synced.is_none() && out.plain.is_none() {
        if let Some(pid) = plain_candidate_id {
            let by_id_url = format!("https://lrclib.net/api/get/{pid}");
            let req = http.get(&by_id_url).header(USER_AGENT, LYRICS_USER_AGENT);
            match send_and_read_capped(req, LyricsProviderId::Lrclib, MAX_LYRICS_BYTES).await {
                FetchBytesOutcome::Ok(bytes) => {
                    if let Ok(item) = serde_json::from_slice::<LrcLibItem>(&bytes) {
                        let (_, plain) = score_lrclib_item(
                            track_id,
                            item,
                            pairs,
                            target_ver_flags,
                            duration_secs,
                            0.0,
                        );
                        out.plain = plain;
                    }
                }
                FetchBytesOutcome::NotFound => {}
                FetchBytesOutcome::Unavailable => out.had_transient_error = true,
            }
        }
    } else if !v2_supported && out.synced.is_none() {
        if let Some(q) = queries.first() {
            let search_url = format!("https://lrclib.net/api/search?q={}", urlencoding::encode(q));
            let req = http.get(&search_url).header(USER_AGENT, LYRICS_USER_AGENT);
            match send_and_read_capped(req, LyricsProviderId::Lrclib, MAX_LYRICS_BYTES).await {
                FetchBytesOutcome::Ok(bytes) => {
                    if let Ok(items) = serde_json::from_slice::<Vec<LrcLibItem>>(&bytes) {
                        for item in items {
                            let (scored, plain) = score_lrclib_item(
                                track_id,
                                item,
                                pairs,
                                target_ver_flags,
                                duration_secs,
                                0.0,
                            );
                            if let Some(s) = scored {
                                if out.synced.as_ref().is_none_or(|cur| s.score > cur.score) {
                                    out.synced = Some(s);
                                }
                            } else if out.plain.is_none() {
                                out.plain = plain;
                            }
                        }
                    }
                }
                FetchBytesOutcome::NotFound => {}
                FetchBytesOutcome::Unavailable => out.had_transient_error = true,
            }
        }
    }

    out
}

/// Optional opt-in LyricsPlus (KPOE) provider: fetches syllable/word-timed JSON with
/// background vocals and duet tags over the neutral `no_redirect_http` client (`<= 4s`, `<= 512 KiB`).
pub(crate) async fn try_lyricsplus(
    no_redirect_http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
    target_ver_flags: u16,
    duration_secs: f64,
    duration_param: u64,
    mirror_override: Option<&str>,
) -> ProviderResult {
    if breaker::is_blocked(LyricsProviderId::LyricsPlus) {
        return ProviderResult {
            synced: None,
            had_transient_error: true,
        };
    }

    let raw_mirror = mirror_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_LYRICSPLUS_MIRROR);
    let Ok(base_url) = validate_lyricsplus_mirror_url(raw_mirror) else {
        return ProviderResult::default();
    };
    let pinned_client = if base_url == DEFAULT_LYRICSPLUS_MIRROR {
        None
    } else {
        match resolve_and_pin_custom_mirror(&base_url).await {
            Ok(client) => Some(client),
            Err(_) => {
                return ProviderResult {
                    synced: None,
                    had_transient_error: true,
                };
            }
        }
    };
    let active_client = pinned_client.as_ref().unwrap_or(no_redirect_http);

    let mut out = ProviderResult::default();
    for (q_artist, q_title) in pairs.iter().take(2) {
        if q_title.is_empty() {
            continue;
        }
        let url = format!(
            "{base_url}/v2/lyrics/get?title={}&artist={}&duration={duration_param}",
            urlencoding::encode(q_title),
            urlencoding::encode(q_artist)
        );
        let req = active_client
            .get(&url)
            .header(USER_AGENT, LYRICS_USER_AGENT);
        match send_and_read_capped(req, LyricsProviderId::LyricsPlus, MAX_LYRICS_BYTES).await {
            FetchBytesOutcome::Ok(bytes) => {
                let Ok(parsed) = parse_lyricsplus_json(&bytes) else {
                    continue;
                };
                // Never synthesize `cand_title = q_title` when the mirror omits title metadata;
                // require real returned title metadata to pass the strict identity gate.
                let Some(cand_title) = parsed
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let cand_artist = parsed.artist.as_deref().unwrap_or_default();
                let scored = score_lyrics_candidate(
                    pairs,
                    target_ver_flags,
                    duration_secs,
                    cand_title,
                    cand_artist,
                    parsed.duration_secs,
                    parsed.precision,
                );
                if !candidate_passes_identity_gate(&scored)
                    || scored.dur_diff.is_some_and(|d| d > 16.0)
                    || scored.total < 60.0
                {
                    continue;
                }
                let candidate = ScoredLyrics {
                    lyrics: TrackLyrics {
                        track_id,
                        synced: parsed.lines,
                        plain: None,
                        instrumental: false,
                        source: Some("LyricsPlus".to_string()),
                        precision: parsed.precision,
                    },
                    score: scored.total + 8.0,
                    text_score: scored.text_score,
                    title_sim: scored.title_sim,
                    dur_diff: scored.dur_diff,
                };
                let is_strong = candidate.lyrics.precision >= SyncPrecision::Word
                    && candidate.title_sim >= 0.65
                    && candidate.dur_diff.is_none_or(|d| d <= 4.0);
                if out
                    .synced
                    .as_ref()
                    .is_none_or(|cur| candidate.score > cur.score)
                {
                    out.synced = Some(candidate);
                }
                if is_strong {
                    return out;
                }
            }
            FetchBytesOutcome::NotFound => {}
            FetchBytesOutcome::Unavailable => {
                out.had_transient_error = true;
                return out;
            }
        }
    }
    out
}

/// Fetches synced LRC & word-by-word YRC karaoke lyrics from NetEase Cloud Music.
pub(crate) async fn try_netease(
    http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
    target_ver_flags: u16,
    duration_secs: f64,
) -> ProviderResult {
    if breaker::is_blocked(LyricsProviderId::NetEase) {
        return ProviderResult {
            synced: None,
            had_transient_error: true,
        };
    }

    let mut out = ProviderResult::default();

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
        let req = http
            .get(&search_url)
            .header(USER_AGENT, LYRICS_USER_AGENT)
            .header("Referer", "https://music.163.com/");
        let bytes =
            match send_and_read_capped(req, LyricsProviderId::NetEase, MAX_LYRICS_BYTES).await {
                FetchBytesOutcome::Ok(b) => b,
                FetchBytesOutcome::NotFound => continue,
                FetchBytesOutcome::Unavailable => {
                    out.had_transient_error = true;
                    return out;
                }
            };
        let Ok(search) = serde_json::from_slice::<NetEaseSearchResp>(&bytes) else {
            continue;
        };
        let Some(songs) = search.result.map(|r| r.songs) else {
            continue;
        };
        if songs.is_empty() {
            continue;
        }

        let mut ranked: Vec<(u64, f64, f64, f64, Option<f64>)> = songs
            .iter()
            .filter_map(|s| {
                let artists_joined = s
                    .artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let cand_dur = (s.duration > 1000).then_some(s.duration as f64 / 1000.0);
                let scored = score_lyrics_candidate(
                    pairs,
                    target_ver_flags,
                    duration_secs,
                    &s.name,
                    &artists_joined,
                    cand_dur,
                    SyncPrecision::Line,
                );
                (candidate_passes_identity_gate(&scored)
                    && scored
                        .dur_diff
                        .is_none_or(|d| d <= MAX_SYNCED_DURATION_DRIFT_SECS))
                .then_some((
                    s.id,
                    scored.total,
                    scored.text_score,
                    scored.title_sim,
                    scored.dur_diff,
                ))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

        for (song_id, base_score, text_score, title_sim, dur_diff) in ranked.into_iter().take(2) {
            if dur_diff.is_some_and(|d| d > 22.0) && out.synced.is_some() {
                continue;
            }
            let lyr_url =
                format!("https://music.163.com/api/song/lyric?id={song_id}&lv=1&yv=1&tv=1");
            let lreq = http
                .get(&lyr_url)
                .header(USER_AGENT, LYRICS_USER_AGENT)
                .header("Referer", "https://music.163.com/");
            let lbytes =
                match send_and_read_capped(lreq, LyricsProviderId::NetEase, MAX_LYRICS_BYTES).await
                {
                    FetchBytesOutcome::Ok(b) => b,
                    FetchBytesOutcome::NotFound => continue,
                    FetchBytesOutcome::Unavailable => {
                        out.had_transient_error = true;
                        return out;
                    }
                };
            let Ok(lbody) = serde_json::from_slice::<NetEaseLyricResp>(&lbytes) else {
                continue;
            };

            if let Some(yrc_raw) = lbody.yrc.and_then(|b| b.lyric) {
                let parsed = parse_netease_yrc(&yrc_raw);
                if parsed.len() >= 3 {
                    let precision = detect_word_precision(&parsed);
                    let candidate = ScoredLyrics {
                        lyrics: TrackLyrics {
                            track_id,
                            synced: parsed,
                            plain: None,
                            instrumental: false,
                            source: Some("NetEase".to_string()),
                            precision,
                        },
                        score: base_score + 16.0,
                        text_score,
                        title_sim,
                        dur_diff,
                    };
                    if out
                        .synced
                        .as_ref()
                        .is_none_or(|cur| candidate.score > cur.score)
                    {
                        out.synced = Some(candidate);
                    }
                    if title_sim >= 0.65 && dur_diff.is_some_and(|d| d <= 3.0) {
                        return out;
                    }
                    continue;
                }
            }
            if let Some(lrc_raw) = lbody.lrc.and_then(|b| b.lyric) {
                let parsed = parse_lrc(&lrc_raw);
                if parsed.len() >= 3 {
                    let precision = detect_word_precision(&parsed);
                    let candidate = ScoredLyrics {
                        lyrics: TrackLyrics {
                            track_id,
                            synced: parsed,
                            plain: None,
                            instrumental: false,
                            source: Some("NetEase".to_string()),
                            precision,
                        },
                        score: base_score,
                        text_score,
                        title_sim,
                        dur_diff,
                    };
                    if out
                        .synced
                        .as_ref()
                        .is_none_or(|cur| candidate.score > cur.score)
                    {
                        out.synced = Some(candidate);
                    }
                    if title_sim >= 0.65 && dur_diff.is_some_and(|d| d <= 3.0) {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// Plain-text lyrics fallback chain (`Lyrist` -> `Lyrics.ovh`), guarded by Circuit Breakers.
pub(crate) async fn try_plain_fallbacks(
    http: &Client,
    track_id: u64,
    pairs: &[(String, String)],
    target_ver_flags: u16,
    duration_secs: f64,
) -> PlainResult {
    let mut out = PlainResult::default();
    for (q_artist, q_title) in pairs.iter().take(2) {
        if q_artist.is_empty() || q_title.is_empty() {
            continue;
        }

        if breaker::is_blocked(LyricsProviderId::Lyrist) {
            out.had_transient_error = true;
        } else {
            let lyrist_url = format!(
                "https://lyrist.vercel.app/api/{}/{}",
                urlencoding::encode(q_title),
                urlencoding::encode(q_artist)
            );
            let req = http.get(&lyrist_url).header(USER_AGENT, LYRICS_USER_AGENT);
            match send_and_read_capped(req, LyricsProviderId::Lyrist, MAX_LYRICS_BYTES).await {
                FetchBytesOutcome::Ok(bytes) => {
                    if let Ok(body) = serde_json::from_slice::<LyristResp>(&bytes) {
                        let meta_ok = match body.title.as_deref().map(str::trim) {
                            Some(ct) if !ct.is_empty() => {
                                let ca = body.artist.as_deref().unwrap_or_default();
                                let scored = score_lyrics_candidate(
                                    pairs,
                                    target_ver_flags,
                                    duration_secs,
                                    ct,
                                    ca,
                                    None,
                                    SyncPrecision::Plain,
                                );
                                candidate_passes_identity_gate(&scored)
                            }
                            _ => false,
                        };
                        if meta_ok {
                            if let Some(txt) = body
                                .lyrics
                                .map(|s| s.trim().to_string())
                                .filter(|s| s.len() > 24)
                            {
                                out.plain = Some(TrackLyrics {
                                    track_id,
                                    synced: Vec::new(),
                                    plain: Some(txt),
                                    instrumental: false,
                                    source: Some("Lyrist".to_string()),
                                    precision: SyncPrecision::Plain,
                                });
                                return out;
                            }
                        }
                    }
                }
                FetchBytesOutcome::NotFound => {}
                FetchBytesOutcome::Unavailable => out.had_transient_error = true,
            }
        }

        if breaker::is_blocked(LyricsProviderId::LyricsOvh) {
            out.had_transient_error = true;
        } else {
            let ovh_url = format!(
                "https://api.lyrics.ovh/v1/{}/{}",
                urlencoding::encode(q_artist),
                urlencoding::encode(q_title)
            );
            let req = http.get(&ovh_url).header(USER_AGENT, LYRICS_USER_AGENT);
            match send_and_read_capped(req, LyricsProviderId::LyricsOvh, MAX_LYRICS_BYTES).await {
                FetchBytesOutcome::Ok(bytes) => {
                    if let Ok(body) = serde_json::from_slice::<LyricsOvhResp>(&bytes) {
                        if let Some(txt) = body
                            .lyrics
                            .map(|s| s.trim().to_string())
                            .filter(|s| s.len() > 24)
                        {
                            out.plain = Some(TrackLyrics {
                                track_id,
                                synced: Vec::new(),
                                plain: Some(txt),
                                instrumental: false,
                                source: Some("Lyrics.ovh".to_string()),
                                precision: SyncPrecision::Plain,
                            });
                            return out;
                        }
                    }
                }
                FetchBytesOutcome::NotFound => {}
                FetchBytesOutcome::Unavailable => out.had_transient_error = true,
            }
        }
    }
    out
}
