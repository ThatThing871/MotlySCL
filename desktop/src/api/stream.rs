// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::collections::HashMap;
use std::time::Duration;

use futures_util::stream::FuturesOrdered;
use futures_util::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use url::Url;

use crate::api::hls_crypto::{
    decrypt_aes128_cbc_pkcs7, parse_ext_x_key, resolve_master_m3u8_variant, segment_iv,
    unwrap_mpeg_ts_audio, HlsKeyDirective,
};
use crate::api::oauth_stream::try_stream_oauth_endpoint;
use crate::api::{append_client_id, SoundCloudClient, SC_API_V2};
use crate::models::StreamQuality;

const HLS_PREFETCH_SEGMENTS: usize = 2;
const SEGMENT_RETRY_DELAY_MS: u64 = 200;
const MIN_FULL_MP3_PREVIEW_THRESHOLD_BYTES: u64 = 560_000;

/// Receives streaming download bytes sequentially so audio can be written directly
/// to disk with zero whole-track RAM buffering.
pub trait StreamSink: Send + Sync {
    fn on_start(&self, total_bytes: u64);
    fn on_stream_origin(&self, _start_secs: f64, _complete_from_zero: bool) {}
    fn on_resolved_duration(&self, _duration_secs: f64) {}
    fn on_preview_mode(&self, _duration_secs: f64) {}
    fn is_aborted(&self) -> bool {
        false
    }
    fn on_reset(&self);
    fn on_chunk(&self, bytes: &[u8]) -> Result<(), String>;
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranscodingFormat {
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Transcoding {
    pub url: String,
    pub preset: Option<String>,
    pub quality: Option<String>,
    pub snipped: Option<bool>,
    pub format: Option<TranscodingFormat>,
}

#[derive(Debug, Deserialize)]
struct TrackMedia {
    transcodings: Option<Vec<Transcoding>>,
}

#[derive(Debug, Deserialize)]
struct ResolvedTrackDto {
    duration: Option<u64>,
    full_duration: Option<u64>,
    policy: Option<String>,
    monetization_model: Option<String>,
    media: Option<TrackMedia>,
    track_authorization: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TranscodingResolveResponse {
    url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsSegment {
    pub url: String,
    pub start_secs: f64,
    pub duration_secs: f64,
    pub key: HlsKeyDirective,
}

#[derive(Debug, Clone)]
pub struct HlsPlaylist {
    pub init_url: Option<String>,
    pub init_key: HlsKeyDirective,
    pub media_sequence: u64,
    pub segments: Vec<HlsSegment>,
}

impl HlsPlaylist {
    pub fn total_duration_secs(&self) -> f64 {
        self.segments.iter().map(|s| s.duration_secs).sum()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct OffsetStreamOutcome {
    pub quality: StreamQuality,
    pub is_complete_from_zero: bool,
    pub resolved_duration_secs: Option<f64>,
}

/// Detects SoundCloud 30-second snippet / preview URLs so they never masquerade as full streams.
pub fn is_preview_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("/preview/")
        || lower.contains("/0/30/")
        || lower.contains("cf-preview-media.sndcdn.com")
        || lower.contains("preview_mp3")
}

pub fn is_progressive_protocol(proto: &str) -> bool {
    matches!(proto, "progressive" | "http")
}

/// Checks whether initial bytes match a supported unencrypted audio container / frame sync
/// (rejecting HTML errors, JSON blobs, and CENC DRM `enca`/`sinf` atoms).
pub fn is_streamable_audio_prefix(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let head = &bytes[..bytes.len().min(2048)];
    // Check MP4 ftyp box before trimming leading 0x00 length bytes; only scan MP4
    // containers for CENC DRM boxes (`enca`/`sinf`/`tenc`) so MP3 ID3 or Ogg Opus
    // metadata tags containing ordinary words (e.g. "encanto", "sinfonia", "sentence")
    // are never falsely rejected as DRM.
    if head.get(4..8) == Some(b"ftyp") {
        let has_cenc_drm = head
            .windows(4)
            .any(|w| matches!(w, b"enca" | b"sinf" | b"tenc"));
        return !has_cenc_drm;
    }
    // Reject obvious HTML/JSON error pages
    let trimmed = head
        .iter()
        .position(|&b| b != 0 && !b.is_ascii_whitespace())
        .map(|i| &head[i..])
        .unwrap_or(head);
    if trimmed.starts_with(b"<") || trimmed.starts_with(b"{") {
        return false;
    }
    if trimmed.len() < 4 {
        return false;
    }
    trimmed.starts_with(b"ID3")
        || (trimmed[0] == 0xff && (trimmed[1] & 0xe0) == 0xe0)
        || trimmed.starts_with(b"OggS")
        || trimmed.starts_with(b"RIFF")
        || trimmed.starts_with(b"fLaC")
        || trimmed.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        || (trimmed[0] == 0x47 && trimmed.get(188) == Some(&0x47))
}

pub fn build_transcoding_target(
    transcoding_url: &str,
    client_id: &str,
    track_authorization: Option<&str>,
) -> String {
    let sep = if transcoding_url.contains('?') {
        '&'
    } else {
        '?'
    };
    let mut target = format!("{transcoding_url}{sep}client_id={client_id}");
    if let Some(auth) = track_authorization.filter(|a| !a.is_empty()) {
        target.push_str("&track_authorization=");
        target.push_str(auth);
    }
    target
}

fn transcoding_priority_with_mode(
    t: &Transcoding,
    prefer_hq: bool,
    prefer_hls_for_seek: bool,
    prefer_mp3_for_dlna: bool,
) -> (u8, u8) {
    let preset = t.preset.as_deref().unwrap_or("");
    let is_hq_flag = t.quality.as_deref() == Some("hq");
    let proto = t
        .format
        .as_ref()
        .and_then(|f| f.protocol.as_deref())
        .unwrap_or("");
    let is_progressive = is_progressive_protocol(proto);
    let is_aes = proto == "encrypted-hls" || t.url.contains("/encrypted-hls");

    let quality_rank = if prefer_mp3_for_dlna {
        // Legacy DLNA/UPnP renderers handle progressive MP3 / AAC reliably but often reject Ogg Opus.
        if preset.starts_with("mp3_") {
            0
        } else if preset == "aac_256k" && prefer_hq {
            1
        } else if preset == "aac_160k" {
            2
        } else if preset == "aac_96k" || preset.starts_with("aac_") {
            3
        } else if preset.starts_with("opus_") {
            5
        } else {
            4
        }
    } else if prefer_hq {
        if preset == "aac_256k" || is_hq_flag {
            0
        } else if preset == "aac_160k" {
            1
        } else if preset.starts_with("mp3_") {
            2
        } else if preset.starts_with("opus_") {
            3
        } else if preset == "aac_96k" || preset.starts_with("aac_") {
            4
        } else {
            5
        }
    } else if preset.starts_with("mp3_") {
        0
    } else if preset == "aac_160k" {
        1
    } else if preset.starts_with("opus_") {
        2
    } else if preset.starts_with("aac_") {
        3
    } else if preset == "aac_256k" || is_hq_flag {
        4
    } else {
        5
    };

    let protocol_rank = if is_aes {
        2
    } else if prefer_hls_for_seek {
        if is_progressive {
            1
        } else {
            0
        }
    } else if is_progressive {
        0
    } else {
        1
    };
    (quality_rank, protocol_rank)
}

fn transcoding_priority(t: &Transcoding, prefer_hq: bool, prefer_hls_for_seek: bool) -> (u8, u8) {
    transcoding_priority_with_mode(t, prefer_hq, prefer_hls_for_seek, false)
}

#[cfg(test)]
/// Filters CENC DRM (`ctr-`/`cbc-`), snipped previews, and `abr_*` master playlists,
/// while allowing AES-128 `encrypted-hls` and sorting by audio quality.
pub fn rank_transcodings(transcodings: &[Transcoding], prefer_hq: bool) -> Vec<&Transcoding> {
    rank_transcodings_inner(transcodings, prefer_hq, false)
}

fn is_hardware_drm_protocol(proto: &str, url: &str) -> bool {
    proto.starts_with("ctr-")
        || proto.starts_with("cbc-")
        || url.contains("/ctr-encrypted-hls")
        || url.contains("/cbc-encrypted-hls")
}

fn rank_transcodings_inner(
    transcodings: &[Transcoding],
    prefer_hq: bool,
    prefer_hls_for_seek: bool,
) -> Vec<&Transcoding> {
    rank_transcodings_with_mode(transcodings, prefer_hq, prefer_hls_for_seek, false)
}

fn rank_transcodings_with_mode(
    transcodings: &[Transcoding],
    prefer_hq: bool,
    prefer_hls_for_seek: bool,
    prefer_mp3_for_dlna: bool,
) -> Vec<&Transcoding> {
    let mut candidates: Vec<&Transcoding> = transcodings
        .iter()
        .filter(|t| {
            let proto = t
                .format
                .as_ref()
                .and_then(|f| f.protocol.as_deref())
                .unwrap_or("");
            let preset = t.preset.as_deref().unwrap_or("");
            !is_hardware_drm_protocol(proto, &t.url)
                && !t.snipped.unwrap_or(false)
                && !t.url.contains("/preview")
                && !preset.starts_with("abr")
        })
        .collect();

    if candidates.is_empty() {
        // Fallback only if SoundCloud literally offered nothing except `abr_*` non-DRM.
        candidates = transcodings
            .iter()
            .filter(|t| {
                let proto = t
                    .format
                    .as_ref()
                    .and_then(|f| f.protocol.as_deref())
                    .unwrap_or("");
                !is_hardware_drm_protocol(proto, &t.url)
                    && !t.snipped.unwrap_or(false)
                    && !t.url.contains("/preview")
            })
            .collect();
    }

    candidates.sort_by_key(|t| {
        if prefer_mp3_for_dlna {
            transcoding_priority_with_mode(t, prefer_hq, prefer_hls_for_seek, true)
        } else {
            transcoding_priority(t, prefer_hq, prefer_hls_for_seek)
        }
    });
    candidates
}

/// Filters non-CENC 30-second preview transcodings (`snipped` or `/preview/`) and puts
/// fast progressive MP3/AAC streams first so previews start immediately.
pub fn rank_preview_transcodings(transcodings: &[Transcoding]) -> Vec<&Transcoding> {
    let mut candidates: Vec<&Transcoding> = transcodings
        .iter()
        .filter(|t| {
            let proto = t
                .format
                .as_ref()
                .and_then(|f| f.protocol.as_deref())
                .unwrap_or("");
            let preset = t.preset.as_deref().unwrap_or("");
            let is_preview =
                t.snipped.unwrap_or(false) || is_preview_url(&t.url) || t.url.contains("/preview");
            !is_hardware_drm_protocol(proto, &t.url) && is_preview && !preset.starts_with("abr")
        })
        .collect();

    if candidates.is_empty() {
        candidates = transcodings
            .iter()
            .filter(|t| {
                let proto = t
                    .format
                    .as_ref()
                    .and_then(|f| f.protocol.as_deref())
                    .unwrap_or("");
                let is_preview = t.snipped.unwrap_or(false)
                    || is_preview_url(&t.url)
                    || t.url.contains("/preview");
                !is_hardware_drm_protocol(proto, &t.url) && is_preview
            })
            .collect();
    }

    candidates.sort_by_key(|t| {
        let proto = t
            .format
            .as_ref()
            .and_then(|f| f.protocol.as_deref())
            .unwrap_or("");
        let is_prog = is_progressive_protocol(proto);
        let is_mp3 = t.preset.as_deref().is_some_and(|p| p.starts_with("mp3_"));
        (!is_prog, !is_mp3)
    });
    candidates
}

fn quality_for_transcoding(t: &Transcoding) -> StreamQuality {
    match t.preset.as_deref() {
        Some("aac_256k") => StreamQuality::Hq256,
        Some("aac_160k") => StreamQuality::Hq160,
        Some(p) if p.starts_with("mp3_") => StreamQuality::SqMp3,
        Some(p) if p.starts_with("opus_") => StreamQuality::SqOpus,
        _ if t.quality.as_deref() == Some("hq") => StreamQuality::Hq256,
        _ => StreamQuality::Standard,
    }
}

/// Parses an HLS `.m3u8` playlist preserving exact `#EXTINF` timestamps, `#EXT-X-MEDIA-SEQUENCE`,
/// and per-segment `#EXT-X-KEY` encryption directives for instant segment seeking and AES-128 decrypt.
pub fn parse_m3u8_timed(content: &str, base_url: &str) -> HlsPlaylist {
    let base = Url::parse(base_url).unwrap_or_else(|_| Url::parse("https://localhost").unwrap());
    let mut init_url = None;
    let mut init_key = HlsKeyDirective::None;
    let mut media_sequence = 0u64;
    let mut current_key = HlsKeyDirective::None;
    let mut segments = Vec::new();
    let mut next_dur: Option<f64> = None;
    let mut elapsed = 0.0f64;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if let Some(seq_str) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(seq) = seq_str.trim().parse::<u64>() {
                media_sequence = seq;
            }
            continue;
        }
        if let Some(dir) = parse_ext_x_key(line, &base) {
            current_key = dir;
            continue;
        }
        if let Some(start) = line.find("#EXT-X-MAP:URI=\"") {
            let rest = &line[start + 16..];
            if let Some(end) = rest.find('"') {
                init_url = Some(resolve_url(&rest[..end], &base));
                init_key = current_key.clone();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let num = rest.split(',').next().unwrap_or("").trim();
            if let Ok(d) = num.parse::<f64>() {
                if d.is_finite() && d > 0.0 {
                    next_dur = Some(d);
                }
            }
            continue;
        }
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let dur = next_dur.take().unwrap_or(10.0);
        segments.push(HlsSegment {
            url: resolve_url(line, &base),
            start_secs: elapsed,
            duration_secs: dur,
            key: current_key.clone(),
        });
        elapsed += dur;
    }

    HlsPlaylist {
        init_url,
        init_key,
        media_sequence,
        segments,
    }
}

#[cfg(test)]
pub fn parse_m3u8(content: &str, base_url: &str) -> (Option<String>, Vec<String>) {
    let parsed = parse_m3u8_timed(content, base_url);
    (
        parsed.init_url,
        parsed.segments.into_iter().map(|s| s.url).collect(),
    )
}

/// Finds the HLS segment index & exact segment start timestamp covering `target_secs`.
pub fn find_hls_segment_index(segments: &[HlsSegment], target_secs: f64) -> (usize, f64) {
    if segments.is_empty() || !target_secs.is_finite() || target_secs <= 0.25 {
        return (0, 0.0);
    }
    let mut chosen = 0usize;
    for (idx, seg) in segments.iter().enumerate() {
        if seg.start_secs <= target_secs + 0.05 {
            chosen = idx;
        } else {
            break;
        }
    }
    (chosen, segments[chosen].start_secs)
}

/// Extracts initial Ogg header pages (`OpusHead` + `OpusTags`, `granule_pos == 0`) from segment 0
/// so jumping straight into segment `N` of an Ogg Opus HLS stream produces a valid Ogg container.
pub fn extract_ogg_header_pages(seg0: &[u8]) -> Option<&[u8]> {
    let mut pos = 0usize;
    let mut end_headers = 0usize;
    while pos + 27 <= seg0.len() && &seg0[pos..pos + 4] == b"OggS" {
        let gp = u64::from_le_bytes(seg0[pos + 6..pos + 14].try_into().ok()?);
        let nsegs = seg0[pos + 26] as usize;
        let table_end = pos + 27 + nsegs;
        if table_end > seg0.len() {
            break;
        }
        let body_len: usize = seg0[pos + 27..table_end].iter().map(|&b| b as usize).sum();
        let page_end = table_end + body_len;
        if page_end > seg0.len() {
            break;
        }
        if gp == 0 {
            end_headers = page_end;
            pos = page_end;
        } else {
            break;
        }
    }
    (end_headers > 0).then(|| &seg0[..end_headers])
}

/// Finds the first likely MPEG audio frame sync header (`0xFF` + `0xE0` mask) in a byte-ranged chunk.
pub fn find_mp3_frame_sync(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 4 {
        return None;
    }
    (0..bytes.len() - 3)
        .find(|&i| bytes[i] == 0xff && (bytes[i + 1] & 0xe0) == 0xe0 && (bytes[i + 2] >> 4) != 0x0f)
}

fn resolve_url(url: &str, base: &Url) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        return url.to_string();
    }
    base.join(url)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| url.to_string())
}

async fn send_media_ok(client: &Client, url: &str) -> Result<reqwest::Response, String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Stream request error: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    Ok(resp)
}

const MAX_HLS_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_HLS_SEGMENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_RANGE_PROBE_BYTES: usize = 512;

async fn fetch_segment_with_retry(
    client: &Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let first = match send_media_ok(client, url).await {
        Ok(resp) => crate::api::read_bounded_bytes(resp, max_bytes)
            .await
            .map_err(|e| format!("Segment body error: {e}")),
        Err(e) => Err(e),
    };
    match first {
        Ok(b) => Ok(b),
        Err(err) => {
            if let Some(code_str) = err.strip_prefix("HTTP ") {
                if let Ok(code) = code_str
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .parse::<u16>()
                {
                    if (400..500).contains(&code) && code != 408 && code != 429 {
                        return Err(err);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(SEGMENT_RETRY_DELAY_MS)).await;
            let resp = send_media_ok(client, url).await?;
            crate::api::read_bounded_bytes(resp, max_bytes)
                .await
                .map_err(|e| format!("Segment body error: {e}"))
        }
    }
}

async fn fetch_hls_aes_key(sc: &SoundCloudClient, key_url: &str) -> Result<[u8; 16], String> {
    let parsed = Url::parse(key_url).ok();
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut target = key_url.to_string();
    if host == "api-v2.soundcloud.com" && !target.contains("client_id=") {
        if let Ok(cid) = sc.get_or_fetch_client_id().await {
            let sep = if target.contains('?') { '&' } else { '?' };
            target.push_str(&format!("{sep}client_id={cid}"));
        }
    }

    // Exact well-known hosts only: a bare `ends_with("soundcloud.com")` also
    // matched attacker-registrable domains like `fakesoundcloud.com`, which
    // then received the OAuth token.
    let is_sc_host = host == "api-v2.soundcloud.com"
        || host == "soundcloud.com"
        || host == "secure.soundcloud.com"
        || host.ends_with(".soundcloud.com")
        || host.ends_with(".soundcloud.cloud");
    let mut req = if is_sc_host {
        sc.sc_api_request(Method::GET, &target)
    } else {
        sc.http.get(&target)
    };
    if is_sc_host && crate::api::is_trusted_soundcloud_auth_url(&target) {
        if let Some(tok) = sc.oauth_token_value().await {
            req = req.header(AUTHORIZATION, format!("OAuth {tok}"));
        }
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("HLS key request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HLS key HTTP {}", resp.status()));
    }
    let bytes = crate::api::read_bounded_bytes(resp, 64)
        .await
        .map_err(|e| format!("HLS key body failed: {e}"))?;
    if bytes.len() != 16 {
        return Err(format!("Invalid AES-128 key length: {}", bytes.len()));
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let slash = header_val.rfind('/')?;
    header_val[slash + 1..].trim().parse::<u64>().ok()
}

pub async fn stream_progressive_from_offset(
    client: &Client,
    url: &str,
    start_offset_secs: f64,
    duration_hint_secs: f64,
    sink: &dyn StreamSink,
) -> Result<(f64, bool), String> {
    stream_progressive_from_offset_inner(
        client,
        url,
        start_offset_secs,
        duration_hint_secs,
        sink,
        false,
    )
    .await
}

async fn stream_progressive_from_offset_inner(
    client: &Client,
    url: &str,
    start_offset_secs: f64,
    duration_hint_secs: f64,
    sink: &dyn StreamSink,
    allow_preview: bool,
) -> Result<(f64, bool), String> {
    if !allow_preview && is_preview_url(url) {
        return Err("Rejected 30s preview stream URL".to_string());
    }
    let mut allow_byte_range = start_offset_secs > 0.5 && duration_hint_secs > 1.0;

    if allow_byte_range {
        // Probe first 512 bytes: MP4 (`ftyp`) & Ogg require their byte-0 headers, whereas
        // MP3/ADTS frames can resync cleanly from an arbitrary HTTP 206 byte offset.
        let probe = client
            .get(url)
            .header(RANGE, "bytes=0-511")
            .send()
            .await
            .map_err(|e| format!("Range probe error: {e}"))?;

        if probe.status() == StatusCode::PARTIAL_CONTENT {
            let total_bytes = probe
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total)
                .unwrap_or(0);
            let ct = probe
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let head = crate::api::read_bounded_bytes(probe, MAX_RANGE_PROBE_BYTES)
                .await
                .unwrap_or_default();
            let is_mp4_or_ogg = ct.contains("mp4")
                || ct.contains("ogg")
                || head.get(4..8) == Some(b"ftyp")
                || head.starts_with(b"OggS")
                || head.starts_with(b"fLaC");

            if !is_mp4_or_ogg && total_bytes >= 64 * 1024 {
                let frac = (start_offset_secs / duration_hint_secs).clamp(0.0, 0.97);
                let byte_offset = (frac * total_bytes as f64) as u64;
                let resp = client
                    .get(url)
                    .header(RANGE, format!("bytes={byte_offset}-"))
                    .send()
                    .await
                    .map_err(|e| format!("Range stream error: {e}"))?;

                if resp.status() == StatusCode::PARTIAL_CONTENT {
                    let remaining = resp.content_length().unwrap_or(0);
                    sink.on_reset();
                    sink.on_stream_origin(start_offset_secs, false);
                    sink.on_start(remaining);

                    let mut synced = false;
                    let mut received = 0u64;
                    let mut body = resp.bytes_stream();
                    while let Some(chunk) = body.next().await {
                        let chunk = chunk.map_err(|e| format!("Progressive read error: {e}"))?;
                        if chunk.is_empty() {
                            continue;
                        }
                        if !synced {
                            if let Some(off) = find_mp3_frame_sync(&chunk) {
                                synced = true;
                                let tail = &chunk[off..];
                                if !tail.is_empty() {
                                    received += tail.len() as u64;
                                    sink.on_chunk(tail)?;
                                }
                            }
                        } else {
                            received += chunk.len() as u64;
                            sink.on_chunk(&chunk)?;
                        }
                    }
                    if received > 0 {
                        return Ok((start_offset_secs, false));
                    }
                }
            }
        }
        // Container needs byte-0 (`Moov`) or range unsupported -> fall back to byte-0 full download.
        allow_byte_range = false;
    }

    if !allow_byte_range {
        let resp = send_media_ok(client, url).await?;
        let final_url = resp.url().to_string();
        if !allow_preview && is_preview_url(&final_url) {
            return Err("Rejected 30s preview redirect URL".to_string());
        }
        let ct = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_mpeg = ct.contains("mpeg") || ct.contains("mp3") || final_url.contains(".mp3");
        let total = resp.content_length().unwrap_or(0);
        if !allow_preview
            && start_offset_secs <= 0.5
            && duration_hint_secs >= 50.0
            && is_mpeg
            && total > 0
            && total < MIN_FULL_MP3_PREVIEW_THRESHOLD_BYTES
        {
            return Err("Rejected 30s preview progressive stream".to_string());
        }
        sink.on_reset();
        sink.on_stream_origin(0.0, true);
        sink.on_start(total);

        let mut received = 0u64;
        let mut header_checked = false;
        let mut body = resp.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| format!("Progressive read error: {e}"))?;
            if chunk.is_empty() {
                continue;
            }
            if !header_checked {
                header_checked = true;
                if !is_streamable_audio_prefix(&chunk) {
                    return Err("Progressive stream did not start with valid audio".to_string());
                }
            }
            received += chunk.len() as u64;
            sink.on_chunk(&chunk)?;
        }

        if received == 0 {
            return Err("Empty progressive stream".to_string());
        }
        if total > 0 && received < total {
            return Err(format!("Truncated progressive stream: {received}/{total}"));
        }
        if !allow_preview
            && start_offset_secs <= 0.5
            && duration_hint_secs >= 50.0
            && is_mpeg
            && received < MIN_FULL_MP3_PREVIEW_THRESHOLD_BYTES
        {
            return Err("Rejected 30s preview progressive body".to_string());
        }
        return Ok((0.0, true));
    }

    unreachable!()
}

pub async fn stream_hls_from_offset(
    sc: &SoundCloudClient,
    m3u8_url: &str,
    start_offset_secs: f64,
    expected_duration_secs: f64,
    sink: &dyn StreamSink,
) -> Result<(f64, bool, Option<f64>), String> {
    stream_hls_from_offset_inner(
        sc,
        m3u8_url,
        start_offset_secs,
        expected_duration_secs,
        sink,
        false,
    )
    .await
}

async fn stream_hls_from_offset_inner(
    sc: &SoundCloudClient,
    m3u8_url: &str,
    start_offset_secs: f64,
    expected_duration_secs: f64,
    sink: &dyn StreamSink,
    allow_preview: bool,
) -> Result<(f64, bool, Option<f64>), String> {
    if !allow_preview && is_preview_url(m3u8_url) {
        return Err("Rejected 30s preview HLS URL".to_string());
    }

    let mut playlist_url = m3u8_url.to_string();
    let m3u8_bytes =
        fetch_segment_with_retry(&sc.http, &playlist_url, MAX_HLS_PLAYLIST_BYTES).await?;
    let mut m3u8_text = String::from_utf8_lossy(&m3u8_bytes).into_owned();

    if let Some(variant_url) = resolve_master_m3u8_variant(&m3u8_text, &playlist_url) {
        if !allow_preview && is_preview_url(&variant_url) {
            return Err("Rejected 30s preview HLS variant".to_string());
        }
        let variant_bytes =
            fetch_segment_with_retry(&sc.http, &variant_url, MAX_HLS_PLAYLIST_BYTES).await?;
        playlist_url = variant_url;
        m3u8_text = String::from_utf8_lossy(&variant_bytes).into_owned();
    }

    let playlist = parse_m3u8_timed(&m3u8_text, &playlist_url);
    if playlist.segments.is_empty() {
        return Err("No HLS segments found in playlist".to_string());
    }

    let total_dur = playlist.total_duration_secs();
    if !allow_preview && expected_duration_secs >= 50.0 && total_dur > 0.0 && total_dur <= 34.0 {
        return Err("Rejected 30s preview HLS playlist".to_string());
    }

    let (start_idx, actual_start_secs) =
        find_hls_segment_index(&playlist.segments, start_offset_secs);
    let is_complete = start_idx == 0;

    // Validate encryption method up front so Widevine/FairPlay CENC falls back immediately.
    const MAX_HLS_DISTINCT_KEYS: usize = 32;
    let mut key_cache: HashMap<String, [u8; 16]> = HashMap::new();
    match &playlist.init_key {
        HlsKeyDirective::UnsupportedDrm(m) => {
            return Err(format!("Unsupported HLS init DRM method: {m}"));
        }
        HlsKeyDirective::Aes128 { uri, .. } if !key_cache.contains_key(uri) => {
            let key = fetch_hls_aes_key(sc, uri).await?;
            key_cache.insert(uri.clone(), key);
        }
        _ => {}
    }
    for seg in &playlist.segments[start_idx..] {
        match &seg.key {
            HlsKeyDirective::UnsupportedDrm(m) => {
                return Err(format!("Unsupported HLS DRM method: {m}"));
            }
            HlsKeyDirective::Aes128 { uri, .. } if !key_cache.contains_key(uri) => {
                if key_cache.len() >= MAX_HLS_DISTINCT_KEYS {
                    return Err("HLS playlist exceeded distinct AES-128 key limit".to_string());
                }
                let key = fetch_hls_aes_key(sc, uri).await?;
                key_cache.insert(uri.clone(), key);
            }
            _ => {}
        }
    }

    sink.on_reset();
    if total_dur > 1.0 {
        sink.on_resolved_duration(total_dur);
    }
    sink.on_stream_origin(actual_start_secs, is_complete);
    sink.on_start(0);

    let mut emitted_audio_header = false;
    if let Some(ref init) = playlist.init_url {
        let mut init_data = fetch_segment_with_retry(&sc.http, init, MAX_HLS_SEGMENT_BYTES).await?;
        if let HlsKeyDirective::Aes128 { uri, iv } = &playlist.init_key {
            let key = key_cache
                .get(uri)
                .ok_or_else(|| "Missing AES-128 init key".to_string())?;
            let computed_iv = segment_iv(*iv, playlist.media_sequence, 0);
            init_data = decrypt_aes128_cbc_pkcs7(&init_data, key, &computed_iv)?;
        }
        if !is_streamable_audio_prefix(&init_data) {
            return Err("HLS init segment is encrypted or invalid".to_string());
        }
        emitted_audio_header = true;
        sink.on_chunk(&init_data)?;
    } else if !is_complete {
        // Check whether segment 0 contains Ogg Opus headers needed when jumping mid-stream.
        let mut seg0 =
            fetch_segment_with_retry(&sc.http, &playlist.segments[0].url, MAX_HLS_SEGMENT_BYTES)
                .await?;
        if let HlsKeyDirective::Aes128 { uri, iv } = &playlist.segments[0].key {
            let key = if let Some(k) = key_cache.get(uri) {
                *k
            } else {
                let k = fetch_hls_aes_key(sc, uri).await?;
                key_cache.insert(uri.clone(), k);
                k
            };
            seg0 = decrypt_aes128_cbc_pkcs7(
                &seg0,
                &key,
                &segment_iv(*iv, playlist.media_sequence, 0),
            )?;
        }
        if seg0.starts_with(b"OggS") {
            if let Some(hdr) = extract_ogg_header_pages(&seg0) {
                emitted_audio_header = true;
                sink.on_chunk(hdr)?;
            } else {
                return Err("Ogg stream missing Opus header pages for mid-track seek".to_string());
            }
        }
    }

    let mut inflight = FuturesOrdered::new();
    let mut next_idx = start_idx;
    let total_segs = playlist.segments.len();

    loop {
        while next_idx < total_segs && inflight.len() < HLS_PREFETCH_SEGMENTS {
            let c = sc.http.clone();
            let u = playlist.segments[next_idx].url.clone();
            let idx = next_idx;
            inflight.push_back(async move {
                (
                    idx,
                    fetch_segment_with_retry(&c, &u, MAX_HLS_SEGMENT_BYTES).await,
                )
            });
            next_idx += 1;
        }

        let Some((orig_idx, seg_res)) = inflight.next().await else {
            break;
        };

        let mut segment = seg_res.map_err(|e| format!("HLS segment failed: {e}"))?;
        if let HlsKeyDirective::Aes128 { uri, iv } = &playlist.segments[orig_idx].key {
            let key = key_cache
                .get(uri)
                .ok_or_else(|| "Missing cached AES-128 key".to_string())?;
            let computed_iv = segment_iv(*iv, playlist.media_sequence, orig_idx);
            segment = decrypt_aes128_cbc_pkcs7(&segment, key, &computed_iv)?;
        }
        if let Some(stripped) = unwrap_mpeg_ts_audio(&segment) {
            segment = stripped;
        }
        if !emitted_audio_header {
            if !is_streamable_audio_prefix(&segment) {
                return Err("HLS segment is not decodable audio".to_string());
            }
            emitted_audio_header = true;
        }
        sink.on_chunk(&segment)?;
    }

    let resolved_dur = (total_dur > 1.0).then_some(total_dur);
    Ok((actual_start_secs, is_complete, resolved_dur))
}

struct PreviewFallbackCtx<'a> {
    track_id: u64,
    initial_transcodings: &'a [Transcoding],
    initial_auth: Option<&'a str>,
    initial_doc_dur_ms: Option<u64>,
    prefetched_anon: Option<ResolvedTrackDto>,
}

impl SoundCloudClient {
    async fn resolve_transcoding_media_url_inner(
        &self,
        transcoding_url: &str,
        track_auth: Option<&str>,
        send_auth: bool,
    ) -> Result<String, String> {
        let cid = self.get_or_fetch_client_id().await?;
        let target = build_transcoding_target(transcoding_url, &cid, track_auth);
        let mut req = self.sc_api_request(Method::GET, &target);
        if send_auth && crate::api::is_trusted_soundcloud_auth_url(&target) {
            if let Some(tok) = self.oauth_token.read().await.as_deref() {
                req = req.header(AUTHORIZATION, format!("OAuth {tok}"));
            }
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("Transcoding resolve error: {e}"))?;
        if resp.status().is_success() {
            let body = super::read_bounded_json_bytes(resp).await?;
            let resolved: TranscodingResolveResponse = serde_json::from_slice(&body)
                .map_err(|e| format!("Transcoding JSON decode: {e}"))?;
            return Ok(resolved.url);
        }

        let first_status = resp.status();
        if matches!(
            first_status,
            reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
        ) {
            if let Ok(new_cid) = self.coalesced_refresh_client_id(Some(&cid)).await {
                if new_cid != cid {
                    let retry_url = build_transcoding_target(transcoding_url, &new_cid, track_auth);
                    let mut retry_req = self.sc_api_request(Method::GET, &retry_url);
                    if send_auth && crate::api::is_trusted_soundcloud_auth_url(&retry_url) {
                        if let Some(tok) = self.oauth_token.read().await.as_deref() {
                            retry_req = retry_req.header(AUTHORIZATION, format!("OAuth {tok}"));
                        }
                    }
                    let retry_resp = retry_req
                        .send()
                        .await
                        .map_err(|e| format!("Transcoding retry error: {e}"))?;
                    if retry_resp.status().is_success() {
                        let body = super::read_bounded_json_bytes(retry_resp).await?;
                        let resolved: TranscodingResolveResponse = serde_json::from_slice(&body)
                            .map_err(|e| format!("Transcoding JSON decode: {e}"))?;
                        return Ok(resolved.url);
                    }
                }
            }
        }

        Err(format!("HTTP {first_status}"))
    }

    async fn fetch_anonymous_track_dto(&self, track_id: u64) -> Result<ResolvedTrackDto, String> {
        let base_url = format!("{SC_API_V2}/tracks/{track_id}?access=playable,preview,blocked");
        let cid = self.get_or_fetch_client_id().await?;
        let resp = self
            .sc_api_request(Method::GET, &append_client_id(&base_url, &cid))
            .send()
            .await
            .map_err(|e| format!("Anonymous track lookup error: {e}"))?;
        if resp.status().is_success() {
            let body = super::read_bounded_json_bytes(resp).await?;
            return serde_json::from_slice::<ResolvedTrackDto>(&body)
                .map_err(|e| format!("Anonymous track JSON decode: {e}"));
        }
        let status = resp.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            if let Ok(new_cid) = self.coalesced_refresh_client_id(Some(&cid)).await {
                if new_cid != cid {
                    let retry = self
                        .sc_api_request(Method::GET, &append_client_id(&base_url, &new_cid))
                        .send()
                        .await
                        .map_err(|e| format!("Anonymous track retry error: {e}"))?;
                    if retry.status().is_success() {
                        let body = super::read_bounded_json_bytes(retry).await?;
                        return serde_json::from_slice::<ResolvedTrackDto>(&body)
                            .map_err(|e| format!("Anonymous track JSON decode: {e}"));
                    }
                }
            }
        }
        Err(format!("HTTP {status}"))
    }

    async fn try_stream_preview_candidates(
        &self,
        candidates: &[&Transcoding],
        track_auth: Option<&str>,
        send_auth: bool,
        preview_dur_secs: f64,
        start_offset_secs: f64,
        sink: &dyn StreamSink,
    ) -> Option<OffsetStreamOutcome> {
        let preview_offset =
            if start_offset_secs > 0.5 && start_offset_secs < preview_dur_secs - 0.5 {
                start_offset_secs
            } else {
                0.0
            };
        for t in candidates {
            let Ok(media_url) = self
                .resolve_transcoding_media_url_inner(&t.url, track_auth, send_auth)
                .await
            else {
                continue;
            };
            let proto = t
                .format
                .as_ref()
                .and_then(|f| f.protocol.as_deref())
                .unwrap_or("");
            sink.on_preview_mode(preview_dur_secs);
            let res = if is_progressive_protocol(proto) {
                stream_progressive_from_offset_inner(
                    &self.http,
                    &media_url,
                    preview_offset,
                    preview_dur_secs,
                    sink,
                    true,
                )
                .await
                .map(|(s, _)| (s, None))
            } else {
                stream_hls_from_offset_inner(
                    self,
                    &media_url,
                    preview_offset,
                    preview_dur_secs,
                    sink,
                    true,
                )
                .await
                .map(|(s, _, dur)| (s, dur))
            };
            if let Ok((_actual_start, hls_dur)) = res {
                return Some(OffsetStreamOutcome {
                    quality: StreamQuality::Preview,
                    // Previews must never finalize into permanent full-track cache.
                    is_complete_from_zero: false,
                    resolved_duration_secs: Some(hls_dur.unwrap_or(preview_dur_secs)),
                });
            }
        }
        None
    }

    async fn try_stream_preview_fallback(
        &self,
        ctx: PreviewFallbackCtx<'_>,
        start_offset_secs: f64,
        sink: &dyn StreamSink,
    ) -> Option<OffsetStreamOutcome> {
        let PreviewFallbackCtx {
            track_id,
            initial_transcodings,
            initial_auth,
            initial_doc_dur_ms,
            prefetched_anon,
        } = ctx;
        let hint_secs = initial_doc_dur_ms
            .filter(|&ms| (5_000..=45_000).contains(&ms))
            .map(|ms| ms as f64 / 1000.0)
            .unwrap_or(30.0);

        let initial_previews = rank_preview_transcodings(initial_transcodings);
        if !initial_previews.is_empty() {
            if let Some(outcome) = self
                .try_stream_preview_candidates(
                    &initial_previews,
                    initial_auth,
                    true,
                    hint_secs,
                    start_offset_secs,
                    sink,
                )
                .await
            {
                return Some(outcome);
            }
        }

        // Paid Go+ OAuth tokens receive only CENC transcodings on authenticated `/tracks/{id}`.
        // Reuse the already-fetched anonymous track DTO when present, otherwise fetch once.
        let anon_opt = if prefetched_anon.is_some() {
            prefetched_anon
        } else if self.has_direct_token().await || initial_transcodings.is_empty() {
            self.fetch_anonymous_track_dto(track_id).await.ok()
        } else {
            None
        };
        if let Some(anon_track) = anon_opt {
            let anon_dur = anon_track
                .duration
                .filter(|&ms| (5_000..=45_000).contains(&ms))
                .map(|ms| ms as f64 / 1000.0)
                .unwrap_or(hint_secs);
            let anon_list = anon_track
                .media
                .and_then(|m| m.transcodings)
                .unwrap_or_default();
            let mut anon_previews = rank_preview_transcodings(&anon_list);
            if anon_previews.is_empty() && anon_track.duration.unwrap_or(0) <= 45_000 {
                anon_previews = rank_transcodings_inner(&anon_list, false, false);
            }
            if !anon_previews.is_empty() {
                if let Some(outcome) = self
                    .try_stream_preview_candidates(
                        &anon_previews,
                        anon_track.track_authorization.as_deref(),
                        false,
                        anon_dur,
                        start_offset_secs,
                        sink,
                    )
                    .await
                {
                    return Some(outcome);
                }
            }
        }

        None
    }

    /// Resolves a track's highest-quality available stream from `start_offset_secs`
    /// (`0.0` for full download, or mid-track HLS segment / HTTP byte-range for instant seek),
    /// using direct SoundCloud `api-v2` transcodings and the user's OAuth gateway session.
    pub async fn stream_track_from_offset(
        &self,
        track_id: u64,
        prefer_hq: bool,
        start_offset_secs: f64,
        duration_hint_secs: f64,
        sink: &dyn StreamSink,
    ) -> Result<OffsetStreamOutcome, String> {
        self.stream_track_from_offset_impl(
            track_id,
            prefer_hq,
            start_offset_secs,
            duration_hint_secs,
            false,
            sink,
        )
        .await
    }

    /// Streams a track from `0.0s` for Wi-Fi speakers, preferring MP3/AAC over Ogg Opus when
    /// `prefer_mp3_for_dlna` is enabled for legacy DLNA renderers.
    pub async fn stream_track_for_cast(
        &self,
        track_id: u64,
        prefer_hq: bool,
        prefer_mp3_for_dlna: bool,
        duration_hint_secs: f64,
        sink: &dyn StreamSink,
    ) -> Result<OffsetStreamOutcome, String> {
        self.stream_track_from_offset_impl(
            track_id,
            prefer_hq,
            0.0,
            duration_hint_secs,
            prefer_mp3_for_dlna,
            sink,
        )
        .await
    }

    async fn stream_track_from_offset_impl(
        &self,
        track_id: u64,
        prefer_hq: bool,
        start_offset_secs: f64,
        duration_hint_secs: f64,
        prefer_mp3_for_dlna: bool,
        sink: &dyn StreamSink,
    ) -> Result<OffsetStreamOutcome, String> {
        let has_oauth_session =
            !self.has_direct_token().await && self.current_session_id().await.is_some();
        let mut tried_oauth = false;

        // When signed in solely via OAuth gateway (`motlysuana.org` or backup) and the track duration
        // is already known full-length (> 34s), try the authenticated gateway first before anonymous api-v2.
        // If duration is <= 34s (could be an unhydrated 30s Go+ stub), inspect api-v2 first to recover full_duration.
        if !prefer_mp3_for_dlna && has_oauth_session && duration_hint_secs > 34.0 {
            tried_oauth = true;
            if let Some(outcome) = try_stream_oauth_endpoint(
                self,
                track_id,
                prefer_hq,
                start_offset_secs,
                duration_hint_secs,
                sink,
            )
            .await
            {
                return Ok(outcome);
            }
        }

        let track_url = format!(
            "{SC_API_V2}/tracks/{}?access=playable,preview,blocked",
            track_id
        );
        let track_res: Result<ResolvedTrackDto, String> =
            self.api_request_json(Method::GET, &track_url).await;

        let mut last_err = "All transcodings failed".to_string();
        let mut effective_duration_secs = duration_hint_secs;
        let mut track_is_snipped_or_go_plus = false;
        let mut initial_transcodings: Vec<Transcoding> = Vec::new();
        let mut initial_auth: Option<String> = None;
        let mut initial_dur_ms: Option<u64> = None;

        if let Ok(track) = track_res {
            initial_dur_ms = track.duration;
            if let Some(fd) = track.full_duration.filter(|&d| d > 0) {
                let full_secs = fd as f64 / 1000.0;
                effective_duration_secs = full_secs.max(duration_hint_secs);
                sink.on_resolved_duration(effective_duration_secs);
            } else if effective_duration_secs <= 1.0 {
                if let Some(d) = track.duration.filter(|&d| d > 0) {
                    effective_duration_secs = d as f64 / 1000.0;
                }
            }

            let transcodings = track.media.and_then(|m| m.transcodings).unwrap_or_default();
            initial_auth = track.track_authorization.clone();

            let all_locked_or_snipped = !transcodings.is_empty()
                && transcodings.iter().all(|t| {
                    let proto = t
                        .format
                        .as_ref()
                        .and_then(|f| f.protocol.as_deref())
                        .unwrap_or("");
                    t.snipped.unwrap_or(false)
                        || t.url.contains("/preview")
                        || is_hardware_drm_protocol(proto, &t.url)
                });
            track_is_snipped_or_go_plus = matches!(track.policy.as_deref(), Some("SNIP"))
                || matches!(
                    track.monetization_model.as_deref(),
                    Some("SUB_HIGH_TIER" | "SUB_MID_TIER")
                )
                || all_locked_or_snipped;

            let seeking_mid = start_offset_secs > 0.5;
            let ranked = rank_transcodings_with_mode(
                &transcodings,
                prefer_hq,
                seeking_mid,
                prefer_mp3_for_dlna,
            );
            let auth = track.track_authorization.as_deref();

            for t in ranked {
                let media_url = match self
                    .resolve_transcoding_media_url_inner(&t.url, auth, true)
                    .await
                {
                    Ok(u) => u,
                    Err(e) => {
                        // Retry resolving this transcoding without OAuth header (some public tracks
                        // fail authenticated resolve when token scopes or CDN signing differ).
                        match self
                            .resolve_transcoding_media_url_inner(&t.url, auth, false)
                            .await
                        {
                            Ok(u) => u,
                            Err(_) => {
                                last_err = e;
                                continue;
                            }
                        }
                    }
                };
                if is_preview_url(&media_url) {
                    last_err = "Skipped 30s preview transcoding".to_string();
                    continue;
                }
                let proto = t
                    .format
                    .as_ref()
                    .and_then(|f| f.protocol.as_deref())
                    .unwrap_or("");
                let is_progressive = is_progressive_protocol(proto);
                let res = if is_progressive {
                    stream_progressive_from_offset(
                        &self.http,
                        &media_url,
                        start_offset_secs,
                        effective_duration_secs,
                        sink,
                    )
                    .await
                    .map(|(s, c)| (s, c, None))
                } else {
                    stream_hls_from_offset(
                        self,
                        &media_url,
                        start_offset_secs,
                        effective_duration_secs,
                        sink,
                    )
                    .await
                };
                match res {
                    Ok((_actual_start_secs, is_complete_from_zero, hls_dur)) => {
                        let resolved_duration_secs = hls_dur.or_else(|| {
                            (effective_duration_secs > 1.0).then_some(effective_duration_secs)
                        });
                        return Ok(OffsetStreamOutcome {
                            quality: quality_for_transcoding(t),
                            is_complete_from_zero,
                            resolved_duration_secs,
                        });
                    }
                    Err(e) => {
                        if sink.is_aborted() {
                            return Err("Stream aborted".to_string());
                        }
                        last_err = e;
                    }
                }
            }
            initial_transcodings = transcodings;
        } else if let Err(e) = track_res {
            last_err = e;
        }

        if sink.is_aborted() {
            return Err("Stream aborted".to_string());
        }

        if !tried_oauth {
            if let Some(mut outcome) = try_stream_oauth_endpoint(
                self,
                track_id,
                prefer_hq,
                start_offset_secs,
                effective_duration_secs,
                sink,
            )
            .await
            {
                if outcome.resolved_duration_secs.is_none() && effective_duration_secs > 1.0 {
                    outcome.resolved_duration_secs = Some(effective_duration_secs);
                }
                return Ok(outcome);
            }
            if sink.is_aborted() {
                return Err("Stream aborted".to_string());
            }
        }

        // Anonymous full-track fallback: some tracks playable on soundcloud.com return
        // non-playable or restricted transcodings when queried with an OAuth header,
        // but succeed cleanly via anonymous api-v2 lookup with a fresh client_id.
        let mut prefetched_anon: Option<ResolvedTrackDto> = None;
        if self.has_direct_token().await || initial_transcodings.is_empty() {
            if let Ok(anon_track) = self.fetch_anonymous_track_dto(track_id).await {
                if let Some(fd) = anon_track.full_duration.filter(|&d| d > 0) {
                    effective_duration_secs = effective_duration_secs.max(fd as f64 / 1000.0);
                }
                let anon_list = anon_track
                    .media
                    .as_ref()
                    .and_then(|m| m.transcodings.as_deref())
                    .unwrap_or(&[]);
                let seeking_mid = start_offset_secs > 0.5;
                let anon_ranked = rank_transcodings_with_mode(
                    anon_list,
                    prefer_hq,
                    seeking_mid,
                    prefer_mp3_for_dlna,
                );
                let anon_auth = anon_track.track_authorization.as_deref();
                for t in anon_ranked {
                    if sink.is_aborted() {
                        return Err("Stream aborted".to_string());
                    }
                    let Ok(media_url) = self
                        .resolve_transcoding_media_url_inner(&t.url, anon_auth, false)
                        .await
                    else {
                        continue;
                    };
                    if is_preview_url(&media_url) {
                        continue;
                    }
                    let proto = t
                        .format
                        .as_ref()
                        .and_then(|f| f.protocol.as_deref())
                        .unwrap_or("");
                    let res = if is_progressive_protocol(proto) {
                        stream_progressive_from_offset(
                            &self.http,
                            &media_url,
                            start_offset_secs,
                            effective_duration_secs,
                            sink,
                        )
                        .await
                        .map(|(s, c)| (s, c, None))
                    } else {
                        stream_hls_from_offset(
                            self,
                            &media_url,
                            start_offset_secs,
                            effective_duration_secs,
                            sink,
                        )
                        .await
                    };
                    if let Ok((_actual_start, is_complete_from_zero, hls_dur)) = res {
                        let resolved_duration_secs = hls_dur.or_else(|| {
                            (effective_duration_secs > 1.0).then_some(effective_duration_secs)
                        });
                        return Ok(OffsetStreamOutcome {
                            quality: quality_for_transcoding(t),
                            is_complete_from_zero,
                            resolved_duration_secs,
                        });
                    }
                    if sink.is_aborted() {
                        return Err("Stream aborted".to_string());
                    }
                }
                prefetched_anon = Some(anon_track);
            }
        }

        if sink.is_aborted() {
            return Err("Stream aborted".to_string());
        }

        if let Some(preview_outcome) = self
            .try_stream_preview_fallback(
                PreviewFallbackCtx {
                    track_id,
                    initial_transcodings: &initial_transcodings,
                    initial_auth: initial_auth.as_deref(),
                    initial_doc_dur_ms: initial_dur_ms,
                    prefetched_anon,
                },
                start_offset_secs,
                sink,
            )
            .await
        {
            return Ok(preview_outcome);
        }

        if track_is_snipped_or_go_plus {
            Err(format!(
                "{last_err} (Full track requires Go+ or uses Widevine/PlayReady DRM and no playable preview was available)"
            ))
        } else {
            Err(last_err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_transcoding(
        preset: &str,
        protocol: &str,
        quality: Option<&str>,
        snipped: bool,
    ) -> Transcoding {
        Transcoding {
            url: format!("https://api-v2.soundcloud.com/media/{preset}"),
            preset: Some(preset.to_string()),
            quality: quality.map(str::to_string),
            snipped: Some(snipped),
            format: Some(TranscodingFormat {
                protocol: Some(protocol.to_string()),
            }),
        }
    }

    #[test]
    fn rank_transcodings_allows_aes_hls_and_filters_cenc_abr_snipped() {
        let items = vec![
            mk_transcoding("mp3_1_0", "progressive", Some("sq"), false),
            mk_transcoding("aac_256k", "encrypted-hls", Some("hq"), false),
            mk_transcoding("aac_256k", "hls", Some("hq"), false),
            mk_transcoding("aac_160k", "hls", Some("sq"), false),
            mk_transcoding("opus_0_0", "hls", Some("sq"), false),
            mk_transcoding("abr_sq", "hls", Some("sq"), false),
            mk_transcoding("aac_256k", "cbc-encrypted-hls", Some("hq"), false),
            mk_transcoding("aac_256k", "ctr-encrypted-hls", Some("hq"), false),
            mk_transcoding("mp3_1_0", "progressive", Some("sq"), true),
        ];

        let ranked = rank_transcodings(&items, true);
        let presets: Vec<(&str, &str)> = ranked
            .iter()
            .map(|t| {
                (
                    t.preset.as_deref().unwrap_or(""),
                    t.format
                        .as_ref()
                        .and_then(|f| f.protocol.as_deref())
                        .unwrap_or(""),
                )
            })
            .collect();

        assert_eq!(
            presets,
            vec![
                ("aac_256k", "hls"),
                ("aac_256k", "encrypted-hls"),
                ("aac_160k", "hls"),
                ("mp3_1_0", "progressive"),
                ("opus_0_0", "hls"),
            ]
        );
    }

    #[test]
    fn parse_m3u8_timed_and_segment_lookup_resolve_exact_offsets() {
        let m3u8 = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MAP:URI=\"https://cf-hls-media.sndcdn.com/init.mp4\"
#EXTINF:9.5,
https://cf-hls-media.sndcdn.com/seg0.m4s
#EXTINF:10.0,
seg1.m4s
#EXTINF:10.0,
seg2.m4s
";
        let pl = parse_m3u8_timed(m3u8, "https://cf-hls-media.sndcdn.com/playlist.m3u8");
        assert_eq!(
            pl.init_url.as_deref(),
            Some("https://cf-hls-media.sndcdn.com/init.mp4")
        );
        assert_eq!(pl.segments.len(), 3);
        assert!((pl.segments[0].start_secs - 0.0).abs() < 1e-6);
        assert!((pl.segments[1].start_secs - 9.5).abs() < 1e-6);
        assert!((pl.segments[2].start_secs - 19.5).abs() < 1e-6);

        assert_eq!(find_hls_segment_index(&pl.segments, 0.0), (0, 0.0));
        assert_eq!(find_hls_segment_index(&pl.segments, 14.0), (1, 9.5));
        assert_eq!(find_hls_segment_index(&pl.segments, 999.0), (2, 19.5));

        let (init, urls) = parse_m3u8(m3u8, "https://cf-hls-media.sndcdn.com/playlist.m3u8");
        assert_eq!(
            init.as_deref(),
            Some("https://cf-hls-media.sndcdn.com/init.mp4")
        );
        assert_eq!(urls[1], "https://cf-hls-media.sndcdn.com/seg1.m4s");
    }

    #[test]
    fn extract_ogg_header_pages_isolates_zero_granule_headers() {
        let mut ogg = Vec::new();
        ogg.extend_from_slice(b"OggS");
        ogg.extend_from_slice(&[0u8; 2]);
        ogg.extend_from_slice(&0u64.to_le_bytes());
        ogg.extend_from_slice(&[0u8; 12]);
        ogg.push(1);
        ogg.push(4);
        ogg.extend_from_slice(b"HEAD");
        let header_end = ogg.len();
        ogg.extend_from_slice(b"OggS");
        ogg.extend_from_slice(&[0u8; 2]);
        ogg.extend_from_slice(&960u64.to_le_bytes());
        ogg.extend_from_slice(&[0u8; 12]);
        ogg.push(1);
        ogg.push(4);
        ogg.extend_from_slice(b"DATA");

        let extracted = extract_ogg_header_pages(&ogg).expect("header present");
        assert_eq!(extracted.len(), header_end);
        assert!(extracted.ends_with(b"HEAD"));
    }

    #[test]
    fn is_streamable_audio_prefix_rejects_cenc_and_html() {
        assert!(!is_streamable_audio_prefix(
            b"<html><body>403</body></html>"
        ));
        let mut enca = Vec::new();
        enca.extend_from_slice(&28u32.to_be_bytes());
        enca.extend_from_slice(b"ftypiso5");
        enca.extend_from_slice(b"enca");
        assert!(!is_streamable_audio_prefix(&enca));

        let mut clean = Vec::new();
        clean.extend_from_slice(&28u32.to_be_bytes());
        clean.extend_from_slice(b"ftypiso5mp41isom");
        assert!(is_streamable_audio_prefix(&clean));
    }

    #[test]
    fn build_transcoding_target_formats_query_params() {
        assert_eq!(
            build_transcoding_target("https://api-v2.soundcloud.com/media/1", "cid", Some("ta")),
            "https://api-v2.soundcloud.com/media/1?client_id=cid&track_authorization=ta"
        );
        assert_eq!(
            build_transcoding_target("https://api-v2.soundcloud.com/media/1?foo=1", "cid", None),
            "https://api-v2.soundcloud.com/media/1?foo=1&client_id=cid"
        );
    }

    #[test]
    fn detects_preview_urls_and_encrypted_init_key() {
        assert!(is_preview_url(
            "https://cf-preview-media.sndcdn.com/preview/0/30/abc.128.mp3"
        ));
        assert!(is_preview_url(
            "https://cf-hls-media.sndcdn.com/playlist/0/30/abc/playlist.m3u8"
        ));
        assert!(!is_preview_url(
            "https://playback.media-streaming.soundcloud.cloud/xyz/aac_160k/playlist.m3u8"
        ));
        assert!(is_progressive_protocol("progressive"));
        assert!(is_progressive_protocol("http"));
        assert!(!is_progressive_protocol("hls"));

        let m3u8 = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-KEY:METHOD=AES-128,URI=\"https://api-v2.soundcloud.com/key/1\",IV=0x01
#EXT-X-MAP:URI=\"https://cf-hls-media.sndcdn.com/init.mp4\"
#EXTINF:10.0,
seg0.m4s
#EXTINF:12.5,
seg1.m4s
";
        let pl = parse_m3u8_timed(m3u8, "https://cf-hls-media.sndcdn.com/playlist.m3u8");
        assert!(matches!(pl.init_key, HlsKeyDirective::Aes128 { .. }));
        assert!((pl.total_duration_secs() - 22.5).abs() < 1e-6);
    }

    #[test]
    fn rank_preview_transcodings_excludes_cenc_and_prefers_progressive_mp3() {
        let mut items = vec![
            mk_transcoding("aac_256k", "ctr-encrypted-hls", Some("hq"), false),
            mk_transcoding("aac_160k", "hls", Some("hq"), true),
            mk_transcoding("mp3_0_0", "progressive", Some("sq"), true),
        ];
        items[1].url = "https://api-v2.soundcloud.com/preview/hls".to_string();
        items[2].url = "https://api-v2.soundcloud.com/preview/prog".to_string();
        let ranked = rank_preview_transcodings(&items);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].preset.as_deref(), Some("mp3_0_0"));
        assert_eq!(ranked[1].preset.as_deref(), Some("aac_160k"));
    }

    #[test]
    fn streamable_audio_prefix_checks_cenc_atoms_only_on_mp4_containers() {
        let mut mp3_with_tags = b"ID3\x03\x00\x00\x00\x00\x00\x20".to_vec();
        mp3_with_tags.extend_from_slice(b"TIT2\x00\x00\x00\x1c\x00\x00Encanto Sinfonia Sentence");
        assert!(is_streamable_audio_prefix(&mp3_with_tags));

        let mut ogg_with_tags = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
        ogg_with_tags.extend_from_slice(b"OpusTags existence encanto sinfonia");
        assert!(is_streamable_audio_prefix(&ogg_with_tags));

        let mut mp4_plain = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp41".to_vec();
        mp4_plain.extend_from_slice(b"\x00\x00\x00\x08moov");
        assert!(is_streamable_audio_prefix(&mp4_plain));

        let mut mp4_drm = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp41".to_vec();
        mp4_drm.extend_from_slice(b"\x00\x00\x00\x10sinf\x00\x00\x00\x08tenc");
        assert!(!is_streamable_audio_prefix(&mp4_drm));
    }
}
