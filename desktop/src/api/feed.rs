// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Following Feed fetcher & parser supporting both:
//! - OAuth 2.1 Gateway (`motlysuana.org` -> `api.soundcloud.com/me/feed/tracks` with fallback to `/me/followings/tracks`)
//! - Direct SoundCloud mode (`api-v2.soundcloud.com/stream`)
//!
//! Designed for strict low-RAM operation: fetched strictly on demand (never in background),
//! deduplicated across pages, and hard-capped at `MAX_FEED_ITEMS`.

use std::collections::HashSet;

use reqwest::Method;
use serde::Deserialize;

use crate::api::catalog::{map_raw_track, normalize_nfc, RawTrackDto, RawUserDto};
use crate::api::{SoundCloudClient, SC_API_V2};
use crate::models::{FeedItem, FeedPage, Track};

pub const FEED_PAGE_SIZE: usize = 30;
pub const MAX_FEED_ITEMS: usize = 200;

const FEED_CURSOR_PREFIX: &str = "scnative_feed_page:";
const FOLLOWINGS_CURSOR_PREFIX: &str = "scnative_followings_page:";

#[derive(Debug, Deserialize)]
struct GatewayFeedPageResponse {
    #[serde(default)]
    collection: Vec<serde_json::Value>,
    #[serde(default)]
    page: usize,
    #[serde(default)]
    has_more: bool,
}

#[derive(Debug, Deserialize)]
struct DirectStreamPageResponse {
    #[serde(default)]
    collection: Vec<serde_json::Value>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FeedActivityDto {
    #[serde(rename = "type")]
    kind: Option<String>,
    created_at: Option<String>,
    origin: Option<serde_json::Value>,
    track: Option<RawTrackDto>,
    user: Option<RawUserDto>,
    reposter: Option<serde_json::Value>,
}

fn is_repost_kind(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("track:repost") || kind.eq_ignore_ascii_case("track-repost")
}

fn is_track_activity_kind(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("track") || is_repost_kind(kind)
}

fn clean_reposter_name(
    user: Option<&RawUserDto>,
    reposter: Option<&serde_json::Value>,
    track_artist: &str,
) -> Option<String> {
    if let Some(name) = user
        .and_then(|u| u.username.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let normalized = normalize_nfc(name);
        if !normalized.eq_ignore_ascii_case(track_artist) {
            return Some(normalized);
        }
    }
    if let Some(val) = reposter {
        if let Some(obj) = val.as_object() {
            if let Some(name) = obj
                .get("username")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let normalized = normalize_nfc(name);
                if !normalized.eq_ignore_ascii_case(track_artist) {
                    return Some(normalized);
                }
            }
        }
    }
    None
}

/// Parses heterogeneous SoundCloud feed entries (OAuth `/me/feed/tracks`, OAuth
/// `/me/followings/tracks`, and Direct `api-v2` `/stream`) into compact `FeedItem`s.
/// Playlist activities and malformed stubs are skipped cleanly without failing the page.
pub(crate) fn parse_feed_entries(entries: Vec<serde_json::Value>) -> Vec<FeedItem> {
    let mut out = Vec::with_capacity(entries.len());
    let mut seen_ids = HashSet::with_capacity(entries.len());

    for entry in entries {
        let parsed = parse_single_feed_entry(entry);
        if let Some(item) = parsed {
            if seen_ids.insert(item.track.id) {
                out.push(item);
            }
        }
    }
    out
}

fn parse_single_feed_entry(val: serde_json::Value) -> Option<FeedItem> {
    let has_activity_shape = val.get("type").is_some()
        || val.get("origin").is_some()
        || val.get("track").is_some();

    if has_activity_shape {
        let dto: FeedActivityDto = serde_json::from_value(val).ok()?;
        let kind_str = dto.kind.as_deref().unwrap_or("");
        if !kind_str.is_empty() && !is_track_activity_kind(kind_str) {
            // Skip playlist / playlist-repost / unknown non-track feed items.
            return None;
        }
        let is_repost = is_repost_kind(kind_str);
        let raw_track = if let Some(t) = dto.track {
            t
        } else {
            let origin = dto.origin?;
            if let Some(okind) = origin.get("kind").and_then(|v| v.as_str()) {
                if !okind.eq_ignore_ascii_case("track") {
                    return None;
                }
            }
            serde_json::from_value::<RawTrackDto>(origin).ok()?
        };

        let mut track = map_raw_track(raw_track, false)?;
        let activity_at = dto
            .created_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if activity_at.is_some() {
            track.created_at = activity_at;
        }
        let reposter = if is_repost {
            clean_reposter_name(dto.user.as_ref(), dto.reposter.as_ref(), &track.artist)
        } else {
            None
        };
        return Some(FeedItem {
            track,
            is_repost,
            reposter,
        });
    }

    // Flat Track object (e.g. OAuth `/me/followings/tracks`).
    let raw_track: RawTrackDto = serde_json::from_value(val).ok()?;
    let track = map_raw_track(raw_track, false)?;
    Some(FeedItem {
        track,
        is_repost: false,
        reposter: None,
    })
}

/// Appends new feed items into `target`, skipping duplicate track IDs and enforcing `cap`
/// so pagination can never grow memory without bound. Returns `true` if `cap` was reached.
pub fn append_dedup_capped(
    target: &mut Vec<FeedItem>,
    incoming: Vec<FeedItem>,
    cap: usize,
) -> bool {
    let mut existing: HashSet<u64> = target.iter().map(|it| it.track.id).collect();
    for item in incoming {
        if target.len() >= cap {
            return true;
        }
        if existing.insert(item.track.id) {
            target.push(item);
        }
    }
    target.len() >= cap
}

impl SoundCloudClient {
    /// Fetches one page of the signed-in user's Following Feed (uploads + reposts).
    /// Strictly on-demand; caller must never invoke this from a background timer.
    pub async fn fetch_following_feed(&self, next_href: Option<&str>) -> Result<FeedPage, String> {
        let has_direct = self.has_direct_token().await;
        if !has_direct && self.current_session_id().await.is_some() {
            return self.fetch_following_feed_gateway(next_href).await;
        }
        if !has_direct {
            return Err("Sign in to view your Following feed".to_string());
        }

        let url = match next_href {
            Some(href) => href.to_string(),
            None => format!(
                "{SC_API_V2}/stream?limit={FEED_PAGE_SIZE}&linked_partitioning=1&access=playable,preview,blocked"
            ),
        };
        let resp: DirectStreamPageResponse = self.api_request_json(Method::GET, &url).await?;
        let mut items = parse_feed_entries(resp.collection);
        self.hydrate_feed_tracks(&mut items).await;
        Ok(FeedPage {
            items,
            next_href: resp.next_href,
        })
    }

    async fn fetch_following_feed_gateway(
        &self,
        next_href: Option<&str>,
    ) -> Result<FeedPage, String> {
        let (use_followings_fallback, page) = match next_href {
            Some(href) if href.starts_with(FOLLOWINGS_CURSOR_PREFIX) => (
                true,
                href.trim_start_matches(FOLLOWINGS_CURSOR_PREFIX)
                    .parse::<usize>()
                    .unwrap_or(0),
            ),
            Some(href) if href.starts_with(FEED_CURSOR_PREFIX) => (
                false,
                href.trim_start_matches(FEED_CURSOR_PREFIX)
                    .parse::<usize>()
                    .unwrap_or(0),
            ),
            _ => (false, 0),
        };

        let (resp, used_fallback) = if use_followings_fallback {
            let path = format!("/me/followings/tracks?limit={FEED_PAGE_SIZE}&page={page}");
            let r: GatewayFeedPageResponse =
                self.scnative_request_json(Method::GET, &path, None).await?;
            (r, true)
        } else {
            let path = format!("/me/feed/tracks?limit={FEED_PAGE_SIZE}&page={page}");
            match self
                .scnative_request_json::<GatewayFeedPageResponse>(Method::GET, &path, None)
                .await
            {
                Ok(r) => (r, false),
                Err(err) if page == 0 && err.contains("404") => {
                    let fb_path =
                        format!("/me/followings/tracks?limit={FEED_PAGE_SIZE}&page={page}");
                    let r: GatewayFeedPageResponse = self
                        .scnative_request_json(Method::GET, &fb_path, None)
                        .await?;
                    (r, true)
                }
                Err(err) => return Err(err),
            }
        };

        let mut items = parse_feed_entries(resp.collection);
        self.hydrate_feed_tracks(&mut items).await;
        let next_cursor = if resp.has_more {
            let prefix = if used_fallback {
                FOLLOWINGS_CURSOR_PREFIX
            } else {
                FEED_CURSOR_PREFIX
            };
            Some(format!("{prefix}{}", resp.page + 1))
        } else {
            None
        };
        Ok(FeedPage {
            items,
            next_href: next_cursor,
        })
    }

    async fn hydrate_feed_tracks(&self, items: &mut [FeedItem]) {
        if items.is_empty() {
            return;
        }
        let mut tracks: Vec<Track> = items.iter().map(|it| it.track.clone()).collect();
        self.hydrate_stub_or_preview_tracks(&mut tracks).await;
        for (item, hydrated) in items.iter_mut().zip(tracks) {
            item.track = hydrated;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_oauth_feed_tracks_uploads_and_reposts_skipping_playlists() {
        let entries = vec![
            json!({
                "type": "track",
                "created_at": "2026-12-08T02:00:00Z",
                "origin": {
                    "id": 1001,
                    "kind": "track",
                    "title": "Fresh Upload",
                    "duration": 180000,
                    "user": { "id": 10, "username": "ArtistA" }
                }
            }),
            json!({
                "type": "track:repost",
                "created_at": "2026-12-08T01:30:00Z",
                "reposter": "soundcloud:users:22",
                "origin": {
                    "id": 1002,
                    "kind": "track",
                    "title": "Shared Track",
                    "duration": 210000,
                    "user": { "id": 11, "username": "ArtistB" }
                }
            }),
            json!({
                "type": "playlist:repost",
                "created_at": "2026-12-08T01:00:00Z",
                "origin": {
                    "id": 9999,
                    "kind": "playlist",
                    "title": "Ignored Set"
                }
            }),
        ];

        let parsed = parse_feed_entries(entries);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].track.id, 1001);
        assert!(!parsed[0].is_repost);
        assert_eq!(parsed[0].reposter, None);
        assert_eq!(parsed[0].track.created_at.as_deref(), Some("2026-12-08T02:00:00Z"));

        assert_eq!(parsed[1].track.id, 1002);
        assert!(parsed[1].is_repost);
        assert_eq!(parsed[1].track.artist, "ArtistB");
    }

    #[test]
    fn parses_direct_api_v2_stream_repost_with_reposter_name() {
        let entries = vec![
            json!({
                "type": "track-repost",
                "created_at": "2026-12-08T03:00:00Z",
                "user": { "id": 77, "username": "CuratorDJ" },
                "track": {
                    "id": 2001,
                    "title": "Club Weapon",
                    "duration": 240000,
                    "user": { "id": 88, "username": "ProducerX" }
                }
            }),
            json!({
                "type": "playlist",
                "created_at": "2026-12-08T02:45:00Z",
                "playlist": { "id": 500, "title": "Skip Me" }
            }),
        ];

        let parsed = parse_feed_entries(entries);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].track.id, 2001);
        assert!(parsed[0].is_repost);
        assert_eq!(parsed[0].reposter.as_deref(), Some("CuratorDJ"));
        assert_eq!(parsed[0].track.artist, "ProducerX");
    }

    #[test]
    fn parses_flat_followings_tracks_fallback() {
        let entries = vec![json!({
            "id": 3001,
            "title": "Direct Follow Track",
            "duration": 195000,
            "created_at": "2026-12-07T18:00:00Z",
            "user": { "id": 33, "username": "SoloArtist" }
        })];
        let parsed = parse_feed_entries(entries);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].track.id, 3001);
        assert!(!parsed[0].is_repost);
        assert_eq!(parsed[0].track.created_at.as_deref(), Some("2026-12-07T18:00:00Z"));
    }

    #[test]
    fn append_dedup_capped_enforces_strict_memory_limit_and_deduplicates() {
        let make_item = |id: u64, is_repost: bool| FeedItem {
            track: Track {
                id,
                urn: format!("soundcloud:tracks:{id}"),
                title: format!("Track {id}"),
                artist: "Artist".to_string(),
                artist_id: Some(1),
                artist_urn: None,
                artist_avatar_url: None,
                duration_ms: 120_000,
                artwork_url: None,
                permalink_url: None,
                track_authorization: None,
                created_at: None,
                liked: false,
                is_go_plus: false,
            },
            is_repost,
            reposter: None,
        };

        let mut target = vec![make_item(1, false), make_item(2, true)];
        let capped = append_dedup_capped(
            &mut target,
            vec![make_item(2, false), make_item(3, false), make_item(4, true)],
            3,
        );
        assert!(capped);
        assert_eq!(target.len(), 3);
        assert_eq!(
            target.iter().map(|i| i.track.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }
}
