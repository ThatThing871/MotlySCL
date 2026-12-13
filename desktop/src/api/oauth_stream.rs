// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Authenticated OAuth gateway streaming helper (`motlysuana.org` or user-selected backup).
//!
//! Resolves direct SoundCloud CDN streams via `x-session-id` without forwarding credentials
//! across third-party CDN redirects and rejects 30-second preview snippets.

use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{CONTENT_TYPE, LOCATION};
use url::Url;

use crate::api::stream::{
    is_preview_url, is_streamable_audio_prefix, stream_hls_from_offset,
    stream_progressive_from_offset, OffsetStreamOutcome, StreamSink,
};
use crate::api::SoundCloudClient;
use crate::models::StreamQuality;

const MIN_FULL_MP3_PREVIEW_THRESHOLD_BYTES: u64 = 550_000;

fn infer_oauth_stream_quality(final_url: &str, default_quality: StreamQuality) -> StreamQuality {
    let lower = final_url.to_ascii_lowercase();
    if lower.contains("aac_256") || (lower.contains("256") && lower.contains("aac")) {
        StreamQuality::Hq256
    } else if lower.contains("aac_160") || (lower.contains("160") && lower.contains("aac")) {
        StreamQuality::Hq160
    } else if lower.contains("mp3") {
        StreamQuality::SqMp3
    } else if lower.contains("opus") {
        StreamQuality::SqOpus
    } else {
        default_quality
    }
}

fn is_mpeg_response(resp: &reqwest::Response, url: &str) -> bool {
    let ct = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    ct.contains("mpeg") || ct.contains("mp3") || url.to_ascii_lowercase().contains(".mp3")
}

async fn stream_existing_response(
    resp: reqwest::Response,
    duration_hint_secs: f64,
    sink: &dyn StreamSink,
) -> Result<(), String> {
    let url_str = resp.url().to_string();
    if is_preview_url(&url_str) {
        return Err("Rejected 30s preview stream URL".to_string());
    }
    let is_mpeg = is_mpeg_response(&resp, &url_str);
    let total = resp.content_length().unwrap_or(0);
    if duration_hint_secs >= 50.0
        && is_mpeg
        && total > 0
        && total < MIN_FULL_MP3_PREVIEW_THRESHOLD_BYTES
    {
        return Err("Rejected 30s preview stream response".to_string());
    }

    sink.on_reset();
    sink.on_stream_origin(0.0, true);
    sink.on_start(total);

    let mut received = 0u64;
    let mut header_checked = false;
    let mut body = resp.bytes_stream();

    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| format!("Stream read error: {e}"))?;
        if chunk.is_empty() {
            continue;
        }
        if !header_checked {
            header_checked = true;
            if !is_streamable_audio_prefix(&chunk) {
                return Err("Stream payload did not start with valid audio bytes".to_string());
            }
        }
        received += chunk.len() as u64;
        sink.on_chunk(&chunk)?;
    }

    if received < 4096 {
        return Err("OAuth stream body too small".to_string());
    }
    if duration_hint_secs >= 50.0 && is_mpeg && received < MIN_FULL_MP3_PREVIEW_THRESHOLD_BYTES {
        return Err("Rejected 30s preview stream body".to_string());
    }
    Ok(())
}

async fn consume_oauth_media_response(
    sc: &SoundCloudClient,
    resp: reqwest::Response,
    detected_quality: StreamQuality,
    start_offset_secs: f64,
    duration_hint_secs: f64,
    sink: &dyn StreamSink,
) -> Option<OffsetStreamOutcome> {
    let final_url = resp.url().to_string();
    if is_preview_url(&final_url) {
        return None;
    }
    let ct = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_hls = ct.contains("mpegurl") || final_url.to_ascii_lowercase().contains(".m3u8");
    if is_hls {
        drop(resp);
        if let Ok((_, complete, hls_dur)) =
            stream_hls_from_offset(sc, &final_url, start_offset_secs, duration_hint_secs, sink)
                .await
        {
            return Some(OffsetStreamOutcome {
                quality: detected_quality,
                is_complete_from_zero: complete,
                resolved_duration_secs: hls_dur,
            });
        }
        return None;
    }
    if stream_existing_response(resp, duration_hint_secs, sink)
        .await
        .is_ok()
    {
        return Some(OffsetStreamOutcome {
            quality: detected_quality,
            is_complete_from_zero: true,
            resolved_duration_secs: None,
        });
    }
    None
}

/// Resolves and streams a track via the active OAuth gateway (`motlysuana.org` or backup)
/// using `x-session-id` without forwarding credentials across third-party CDN redirects.
pub(crate) async fn try_stream_oauth_endpoint(
    sc: &SoundCloudClient,
    track_id: u64,
    prefer_hq: bool,
    start_offset_secs: f64,
    duration_hint_secs: f64,
    sink: &dyn StreamSink,
) -> Option<OffsetStreamOutcome> {
    let sid = sc.current_session_id().await?;
    let urn_encoded = format!("soundcloud%3Atracks%3A{track_id}");
    let tiers: &[(&str, StreamQuality)] = if prefer_hq {
        &[
            ("hq=true&quality=hq", StreamQuality::Hq160),
            ("quality=sq", StreamQuality::Standard),
        ]
    } else {
        &[("quality=sq", StreamQuality::Standard)]
    };

    let host = sc.active_gateway_url().await;
    let Ok(host_tail) = crate::api::strip_https_prefix(&host) else {
        return None;
    };
    for (q_str, default_quality) in tiers {
        if sink.is_aborted() {
            return None;
        }
        let url = format!("https://{host_tail}/tracks/{urn_encoded}/stream?{q_str}");
        let Ok(resp) = sc
            .no_redirect_http_client()
            .get(&url)
            .header("x-session-id", &sid)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        else {
            break;
        };

        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return None;
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            break;
        }
        // 403 on the hq tier (HQ gated for this account) must fall through
        // to the sq tier on this host instead of skipping it everywhere.
        if status == reqwest::StatusCode::FORBIDDEN {
            if *q_str == "quality=sq" {
                break;
            }
            continue;
        }

        if status.is_redirection() {
            let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                continue;
            };
            let target_url = Url::parse(&url)
                .ok()
                .and_then(|base| base.join(loc).ok())
                .map(|u| u.to_string())
                .unwrap_or_else(|| loc.to_string());
            if is_preview_url(&target_url) {
                break;
            }
            let detected_quality = infer_oauth_stream_quality(&target_url, *default_quality);
            if target_url.to_ascii_lowercase().contains(".m3u8") {
                if let Ok((_, complete, hls_dur)) = stream_hls_from_offset(
                    sc,
                    &target_url,
                    start_offset_secs,
                    duration_hint_secs,
                    sink,
                )
                .await
                {
                    return Some(OffsetStreamOutcome {
                        quality: detected_quality,
                        is_complete_from_zero: complete,
                        resolved_duration_secs: hls_dur,
                    });
                }
                continue;
            }
            // A mid-track seek on a progressive (non-HLS) redirect
            // must issue a Range request instead of re-downloading
            // the whole file from byte 0; the helper degrades to a
            // full download when the server ignores Range.
            if start_offset_secs > 0.5 {
                if let Ok((_, complete)) = stream_progressive_from_offset(
                    &sc.http,
                    &target_url,
                    start_offset_secs,
                    duration_hint_secs,
                    sink,
                )
                .await
                {
                    return Some(OffsetStreamOutcome {
                        quality: detected_quality,
                        is_complete_from_zero: complete,
                        resolved_duration_secs: None,
                    });
                }
                continue;
            }
            if let Ok(media_resp) = sc.http.get(&target_url).send().await {
                if media_resp.status().is_success() {
                    if let Some(outcome) = consume_oauth_media_response(
                        sc,
                        media_resp,
                        detected_quality,
                        start_offset_secs,
                        duration_hint_secs,
                        sink,
                    )
                    .await
                    {
                        return Some(outcome);
                    }
                }
            }
            continue;
        }

        if status.is_success() {
            let final_url = resp.url().to_string();
            let detected_quality = infer_oauth_stream_quality(&final_url, *default_quality);
            if let Some(outcome) = consume_oauth_media_response(
                sc,
                resp,
                detected_quality,
                start_offset_secs,
                duration_hint_secs,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_oauth_stream_quality_from_cdn_url() {
        assert_eq!(
            infer_oauth_stream_quality(
                "https://cf-hls-media.sndcdn.com/aac_256.m3u8",
                StreamQuality::Standard
            ),
            StreamQuality::Hq256
        );
        assert_eq!(
            infer_oauth_stream_quality(
                "https://cf-hls-media.sndcdn.com/aac_160.mp4",
                StreamQuality::Standard
            ),
            StreamQuality::Hq160
        );
        assert_eq!(
            infer_oauth_stream_quality(
                "https://cf-media.sndcdn.com/track.128.mp3",
                StreamQuality::Standard
            ),
            StreamQuality::SqMp3
        );
        assert_eq!(
            infer_oauth_stream_quality(
                "https://cf-media.sndcdn.com/track.64.opus",
                StreamQuality::Standard
            ),
            StreamQuality::SqOpus
        );
        assert_eq!(
            infer_oauth_stream_quality("https://cf-media.sndcdn.com/stream", StreamQuality::Hq160),
            StreamQuality::Hq160
        );
    }
}
