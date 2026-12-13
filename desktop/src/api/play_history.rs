// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! SoundCloud Play History sync & lightweight cached-track play reporting.
//!
//! - **Pull (`GET api-v2.soundcloud.com/me/play-history/tracks`):**
//!   Only runs on demand for direct `oauth_token` accounts (returns empty immediately for
//!   OAuth 1-click / Guest with 0 extra requests). Merges web/mobile listening history into
//!   local `recent_history` (strictly capped at 50 tracks) so Made For You mixes match the
//!   user's full cross-device taste.
//! - **Cached Play Report (~300 bytes after 30s of playback, 0 audio bytes downloaded):**
//!   When a track plays from local disk cache, reports one lightweight play event so repeated
//!   cached listens still count toward SoundCloud Listening History & Playback:
//!   - OAuth 1-click (`oauth_session_id`): `GET https://{host}/tracks/soundcloud%3Atracks%3A{id}/stream?quality=sq`
//!     using `no_redirect_http_client()`, stopping immediately at `302 Redirect` (0 audio bytes).
//!   - Direct `oauth_token`: `POST https://api-v2.soundcloud.com/me/play-history` with
//!     `{"track_urn": "soundcloud:tracks:<id>"}`.

use std::collections::HashSet;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::Method;

use crate::api::catalog::{map_raw_track, RawTrackDto};
use crate::api::{
    append_client_id, is_trusted_soundcloud_auth_url, strip_https_prefix, SoundCloudClient,
    WebDiscoverRequestError, SC_API_V2,
};
use crate::history::MAX_RECENT_TRACKS;
use crate::models::Track;

const PLAY_HISTORY_LIMIT: usize = MAX_RECENT_TRACKS;
const CACHED_PLAY_REPORT_SECS: f64 = 30.0;
const CACHED_PLAY_SHORT_RATIO: f64 = 0.50;
const CACHED_PLAY_MIN_SECS: f64 = 5.0;

/// Computes how long a cached track must actively play before sending a single lightweight
/// play report (`30s` standard threshold, or `50%` of duration clamped to `5..=30s` for short tracks).
pub fn cached_play_report_delay(duration_secs: f64) -> Duration {
    let secs = if duration_secs.is_finite() && duration_secs > 0.0 && duration_secs < 60.0 {
        (duration_secs * CACHED_PLAY_SHORT_RATIO).clamp(CACHED_PLAY_MIN_SECS, CACHED_PLAY_REPORT_SECS)
    } else {
        CACHED_PLAY_REPORT_SECS
    };
    Duration::from_secs_f64(secs)
}

/// Parses `api-v2.soundcloud.com/me/play-history/tracks` responses (`collection: [{ track }]`),
/// deduplicating by `track.id > 0` and capping at `MAX_RECENT_TRACKS` (50).
pub fn parse_play_history_tracks(val: &serde_json::Value) -> Vec<Track> {
    let Some(items) = val.get("collection").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut seen = HashSet::with_capacity(items.len().min(PLAY_HISTORY_LIMIT));
    let mut out = Vec::with_capacity(items.len().min(PLAY_HISTORY_LIMIT));

    for item in items {
        let track_val = item.get("track").unwrap_or(item);
        if let Some(track) = serde_json::from_value::<RawTrackDto>(track_val.clone())
            .ok()
            .and_then(|dto| map_raw_track(dto, false))
        {
            if track.id > 0 && seen.insert(track.id) {
                out.push(track);
                if out.len() >= PLAY_HISTORY_LIMIT {
                    break;
                }
            }
        }
    }
    out
}

impl SoundCloudClient {
    /// Pulls recent SoundCloud web/mobile play history via:
    /// 1. Pure direct `oauth_token`, OR
    /// 2. Secondary `web_discover_token` paired with OAuth 1-click ("Web Discover Boost"), OR
    /// 3. Best-effort `motly-auth-api` proxy (`/discover/play-history`) for OAuth 1-click.
    ///
    /// Returns `(Result<Vec<Track>, String>, web_discover_token_expired)`.
    pub async fn fetch_play_history(&self) -> (Result<Vec<Track>, String>, bool) {
        let mut web_boost_expired = false;

        if self.has_direct_token().await {
            let url = format!(
                "{SC_API_V2}/me/play-history/tracks?limit={PLAY_HISTORY_LIMIT}&linked_partitioning=1"
            );
            return (
                self.api_request_json::<serde_json::Value>(Method::GET, &url)
                    .await
                    .map(|val| parse_play_history_tracks(&val)),
                false,
            );
        }

        if self.has_web_discover_token().await {
            let url = format!(
                "{SC_API_V2}/me/play-history/tracks?limit={PLAY_HISTORY_LIMIT}&linked_partitioning=1"
            );
            match self
                .api_request_web_discover_json::<serde_json::Value>(&url, None)
                .await
            {
                Ok(val) => return (Ok(parse_play_history_tracks(&val)), false),
                Err(WebDiscoverRequestError::Unauthorized) => {
                    web_boost_expired = true;
                }
                Err(WebDiscoverRequestError::Other(_)) => {}
            }
        }

        if self.current_session_id().await.is_some() {
            let path = format!("/discover/play-history?limit={PLAY_HISTORY_LIMIT}");
            if let Ok(val) = self
                .scnative_request_json::<serde_json::Value>(Method::GET, &path, None)
                .await
            {
                return (Ok(parse_play_history_tracks(&val)), web_boost_expired);
            }
        }
        (Ok(Vec::new()), web_boost_expired)
    }

    /// Posts one lightweight (~300 byte, 0 audio bytes) `POST api-v2.soundcloud.com/me/play-history`
    /// signal strictly for direct manual `oauth_token` sessions (because api-v2 CDN streams do not
    /// auto-record SoundCloud Listening History the way Official OAuth API streams do).
    pub async fn report_direct_token_play(&self, track_id: u64) {
        if track_id == 0 {
            return;
        }
        let Some(tok) = self.oauth_token_value().await else {
            return;
        };
        let Ok(cid) = self.get_or_fetch_client_id().await else {
            return;
        };
        let base = format!("{SC_API_V2}/me/play-history");
        if !is_trusted_soundcloud_auth_url(&base) {
            return;
        }
        let full = append_client_id(&base, &cid);
        let Ok(tail) = strip_https_prefix(&full) else {
            return;
        };
        let https_url = format!("https://{tail}");
        let payload = format!(r#"{{"track_urn":"soundcloud:tracks:{track_id}"}}"#);
        let _ = self
            .sc_api_request(Method::POST, &https_url)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .header(CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(6))
            .body(payload)
            .send()
            .await;
    }

    /// Sends one ultra-lightweight (~300 byte, 0 audio bytes) play signal for a track played
    /// from local disk cache so repeated listens still sync to SoundCloud Listening History.
    pub async fn report_cached_play(&self, track_id: u64) {
        if track_id == 0 {
            return;
        }

        // 1. Direct `oauth_token`: POST `api-v2.soundcloud.com/me/play-history`.
        if self.has_direct_token().await {
            self.report_direct_token_play(track_id).await;
            return;
        }

        // 2. OAuth 1-click (`oauth_session_id`): hit gateway `/tracks/{urn}/stream?quality=sq`
        //    with `no_redirect_http_client()`, stopping cleanly at 302 Redirect (0 audio bytes).
        if let Some(sid) = self.current_session_id().await {
            let host = self.active_gateway_url().await;
            let Ok(host_tail) = strip_https_prefix(&host) else {
                return;
            };
            let url = format!(
                "https://{host_tail}/tracks/soundcloud%3Atracks%3A{track_id}/stream?quality=sq"
            );
            let _ = self
                .no_redirect_http_client()
                .get(&url)
                .header("x-session-id", &sid)
                .timeout(Duration::from_secs(6))
                .send()
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_play_report_delay_uses_30s_standard_and_scales_short_tracks() {
        assert_eq!(cached_play_report_delay(240.0), Duration::from_secs(30));
        assert_eq!(cached_play_report_delay(60.0), Duration::from_secs(30));
        assert_eq!(cached_play_report_delay(40.0), Duration::from_secs(20));
        assert_eq!(cached_play_report_delay(6.0), Duration::from_secs(5));
        assert_eq!(cached_play_report_delay(0.0), Duration::from_secs(30));
        assert_eq!(cached_play_report_delay(f64::NAN), Duration::from_secs(30));
    }

    #[test]
    fn parses_play_history_collection_and_deduplicates() {
        let json = serde_json::json!({
            "collection": [
                {
                    "played_at": 1733900000000u64,
                    "track": {
                        "id": 101,
                        "title": "First Song",
                        "duration": 180000,
                        "user": { "id": 1, "username": "Artist A" }
                    }
                },
                {
                    "played_at": 1733800000000u64,
                    "track": {
                        "id": 101,
                        "title": "Duplicate First Song",
                        "duration": 180000,
                        "user": { "id": 1, "username": "Artist A" }
                    }
                },
                {
                    "played_at": 1733700000000u64,
                    "track": {
                        "id": 202,
                        "title": "Second Song",
                        "duration": 210000,
                        "user": { "id": 2, "username": "Artist B" }
                    }
                }
            ]
        });
        let parsed = parse_play_history_tracks(&json);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, 101);
        assert_eq!(parsed[1].id, 202);
    }
}
