// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Made For You personalized mixes (Daily, Weekly, For Your Taste, and SoundCloud System Mixes).
//!
//! - Hybrid architecture:
//!   1. When signed in with a direct `oauth_token`, discovers native SoundCloud personalized
//!      `system-playlist` URNs from `api-v2.soundcloud.com/mixed-selections` and hydrates them
//!      strictly on-demand via `/system-playlists/{encoded_urn}` + `/tracks?ids=...`.
//!   2. For OAuth 1-click (`motlysuana.org`), Guest users with listening history, or fallback,
//!      builds deterministic daily/weekly/taste mixes via `/tracks/{seed_id}/related`, placing
//!      the user's own seed tracks at the top just like SoundCloud Web mixes.
//! - Security: every untrusted URN passes strict allowlist validation (`sanitize_system_playlist_urn`)
//!   and `urlencoding::encode`, every seed ID is a non-zero `u64`, and all HTTP requests flow
//!   exclusively through `SoundCloudClient` (`https_only(true)`).
//! - Zero background polling: fetched strictly on demand when Discover / a Mix card is opened.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Method;

use crate::api::catalog::{compact_artwork_url, map_raw_track, normalize_nfc, RawTrackDto};
use crate::api::{SoundCloudClient, SC_API_V2};
use crate::i18n::{tr, Language};
use crate::models::{Playlist, Track};

const SYSTEM_PLAYLIST_URN_PREFIX: &str = "soundcloud:system-playlists:";
const MAX_SYSTEM_URN_LEN: usize = 160;
const MAX_MIX_TRACKS: usize = 40;
const MAX_SEED_TRACKS: usize = 3;
const MAX_EXTRA_SYSTEM_MIXES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MadeForYouKind {
    Daily,
    Weekly,
    ForYourTaste,
    SystemMix,
}

#[derive(Debug, Clone)]
pub struct MadeForYouMix {
    pub kind: MadeForYouKind,
    pub title: String,
    pub subtitle: String,
    pub artwork_url: Option<String>,
    /// Validated SoundCloud `soundcloud:system-playlists:...` URN when provided by `/mixed-selections`.
    pub system_urn: Option<String>,
    /// User seed tracks placed first in personalized mixes (same feel as SoundCloud Web).
    pub seed_tracks: Vec<Track>,
}

/// Strictly validates a SoundCloud system-playlist URN before it can ever touch a URL path.
///
/// Rejects path separators, query/fragment delimiters, percent-encoding, dots, whitespace,
/// control characters, and oversized strings so URL construction stays 100% SSRF/traversal-safe.
pub fn sanitize_system_playlist_urn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() <= SYSTEM_PLAYLIST_URN_PREFIX.len() || trimmed.len() > MAX_SYSTEM_URN_LEN {
        return None;
    }
    if !trimmed.starts_with(SYSTEM_PLAYLIST_URN_PREFIX) {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn unix_days_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Deterministically selects up to `max_seeds` distinct valid tracks (`id > 0`) for a given
/// `rotation_epoch` (day or ISO week). Preserves natural order when `rotation_epoch == 0`
/// (For Your Taste).
pub fn pick_seed_tracks(pool: &[Track], max_seeds: usize, rotation_epoch: u64) -> Vec<Track> {
    if pool.is_empty() || max_seeds == 0 {
        return Vec::new();
    }
    let mut seen = HashSet::with_capacity(pool.len().min(64));
    let mut unique: Vec<&Track> = Vec::new();
    for t in pool {
        if t.id > 0 && seen.insert(t.id) {
            unique.push(t);
        }
    }
    if rotation_epoch != 0 {
        unique.sort_by_key(|t| splitmix64(t.id ^ splitmix64(rotation_epoch)));
    }
    unique.into_iter().take(max_seeds).cloned().collect()
}

/// Combines user seed tracks (placed first, like SoundCloud Web) with round-robin interleaved
/// related tracks, deduplicating by `track.id` and capping at `max_tracks`.
pub fn assemble_personalized_mix_tracks(
    seeds: &[Track],
    related_buckets: Vec<Vec<Track>>,
    max_tracks: usize,
) -> Vec<Track> {
    let cap = max_tracks.max(1);
    let mut seen = HashSet::with_capacity(cap);
    let mut out = Vec::with_capacity(cap);

    // 1. Place the user's familiar seed tracks at the very top (matching SoundCloud Web mixes).
    for seed in seeds {
        if seed.id > 0 && seen.insert(seed.id) {
            out.push(seed.clone());
            if out.len() >= cap {
                return out;
            }
        }
    }

    // 2. Round-robin interleave related tracks across all seeds for musical variety.
    let mut cursors = vec![0usize; related_buckets.len()];
    loop {
        let mut progressed = false;
        for (bucket_idx, bucket) in related_buckets.iter().enumerate() {
            while cursors[bucket_idx] < bucket.len() {
                let candidate = &bucket[cursors[bucket_idx]];
                cursors[bucket_idx] += 1;
                if candidate.id > 0 && seen.insert(candidate.id) {
                    out.push(candidate.clone());
                    progressed = true;
                    if out.len() >= cap {
                        return out;
                    }
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }

    out
}

/// Extracts validated SoundCloud personalized `system-playlist` cards from `/mixed-selections`.
pub fn parse_system_playlists_from_mixed_selections(val: &serde_json::Value) -> Vec<MadeForYouMix> {
    let mut out = Vec::new();
    let mut seen_urns = HashSet::new();
    let Some(shelves) = val.get("collection").and_then(|v| v.as_array()) else {
        return out;
    };

    for shelf in shelves {
        let Some(items) = shelf
            .get("items")
            .and_then(|i| i.get("collection"))
            .and_then(|c| c.as_array())
        else {
            continue;
        };
        for item in items {
            let Some(raw_urn) = item
                .get("urn")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("id").and_then(|v| v.as_str()))
            else {
                continue;
            };
            let Some(urn) = sanitize_system_playlist_urn(raw_urn) else {
                continue;
            };
            if !seen_urns.insert(urn.clone()) {
                continue;
            }
            let title_raw = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("SoundCloud Mix");
            let title = normalize_nfc(title_raw);
            if title.is_empty() {
                continue;
            }
            let subtitle = item
                .get("short_description")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("description").and_then(|v| v.as_str()))
                .map(normalize_nfc)
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "SoundCloud".to_string());

            let artwork_url = compact_artwork_url(
                item.get("artwork_url")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        item.get("tracks")
                            .and_then(|t| t.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|first| first.get("artwork_url"))
                            .and_then(|v| v.as_str())
                    }),
            );

            let lower_title = title.to_ascii_lowercase();
            let lower_urn = urn.to_ascii_lowercase();
            let kind = if lower_title.contains("daily")
                || lower_title.contains("upload")
                || lower_urn.contains("daily")
                || lower_urn.contains("upload")
            {
                MadeForYouKind::Daily
            } else if lower_title.contains("weekly") || lower_urn.contains("weekly") {
                MadeForYouKind::Weekly
            } else {
                MadeForYouKind::SystemMix
            };

            out.push(MadeForYouMix {
                kind,
                title,
                subtitle,
                artwork_url,
                system_urn: Some(urn),
                seed_tracks: Vec::new(),
            });
            if out.len() >= 6 {
                return out;
            }
        }
    }
    out
}

/// Builds the localized Made For You cards shown at the top of the Discover tab.
///
/// Always provides Daily, Weekly, and For Your Taste cards (backing them with native SoundCloud
/// System Playlist URNs when available, and deterministic user seeds otherwise), plus up to 2
/// extra native SoundCloud system mixes.
pub fn build_made_for_you_cards(
    lang: Language,
    system_mixes: &[MadeForYouMix],
    recent_history: &[Track],
    likes: &[Track],
    discover_fallback: &[Track],
) -> Vec<MadeForYouMix> {
    let s = tr(lang);

    // Combine user listening signals: recent history first (freshest taste), then likes.
    let mut user_pool: Vec<Track> = Vec::with_capacity(recent_history.len() + likes.len());
    user_pool.extend(recent_history.iter().take(40).cloned());
    user_pool.extend(likes.iter().take(80).cloned());
    let seed_source: &[Track] = if user_pool.is_empty() {
        discover_fallback
    } else {
        &user_pool
    };

    let days = unix_days_now();
    let iso_week = (days + 3) / 7;

    let daily_seeds = pick_seed_tracks(seed_source, MAX_SEED_TRACKS, days.wrapping_add(1));
    let weekly_seeds = pick_seed_tracks(
        seed_source,
        MAX_SEED_TRACKS,
        iso_week.wrapping_mul(31).wrapping_add(7),
    );
    let taste_seeds = pick_seed_tracks(seed_source, MAX_SEED_TRACKS, 0);

    let native_daily = system_mixes.iter().find(|m| m.kind == MadeForYouKind::Daily);
    let native_weekly = system_mixes
        .iter()
        .find(|m| m.kind == MadeForYouKind::Weekly);

    let cover_from = |seeds: &[Track], native: Option<&MadeForYouMix>| {
        native
            .and_then(|m| m.artwork_url.clone())
            .or_else(|| seeds.iter().find_map(|t| t.artwork_url.clone()))
            .or_else(|| seeds.iter().find_map(|t| t.artist_avatar_url.clone()))
    };
    let seed_hint = |seeds: &[Track], fallback: &str| -> String {
        if let Some(first) = seeds.first() {
            format!("{} · {}", first.artist, first.title)
        } else {
            fallback.to_string()
        }
    };

    let mut cards = vec![
        MadeForYouMix {
            kind: MadeForYouKind::Daily,
            title: s.mfy_daily_title.to_string(),
            subtitle: native_daily
                .map(|m| m.subtitle.clone())
                .unwrap_or_else(|| seed_hint(&daily_seeds, s.mfy_daily_sub)),
            artwork_url: cover_from(&daily_seeds, native_daily),
            system_urn: native_daily.and_then(|m| m.system_urn.clone()),
            seed_tracks: daily_seeds,
        },
        MadeForYouMix {
            kind: MadeForYouKind::Weekly,
            title: s.mfy_weekly_title.to_string(),
            subtitle: native_weekly
                .map(|m| m.subtitle.clone())
                .unwrap_or_else(|| seed_hint(&weekly_seeds, s.mfy_weekly_sub)),
            artwork_url: cover_from(&weekly_seeds, native_weekly),
            system_urn: native_weekly.and_then(|m| m.system_urn.clone()),
            seed_tracks: weekly_seeds,
        },
        MadeForYouMix {
            kind: MadeForYouKind::ForYourTaste,
            title: s.mfy_taste_title.to_string(),
            subtitle: seed_hint(&taste_seeds, s.mfy_taste_sub),
            artwork_url: cover_from(&taste_seeds, None),
            system_urn: None,
            seed_tracks: taste_seeds,
        },
    ];

    for extra in system_mixes
        .iter()
        .filter(|m| m.kind == MadeForYouKind::SystemMix)
        .take(MAX_EXTRA_SYSTEM_MIXES)
    {
        cards.push(extra.clone());
    }

    cards
}

impl SoundCloudClient {
    /// Fetches native SoundCloud personalized `system-playlist` cards from `/mixed-selections`
    /// when a direct `oauth_token` is present (returns empty immediately for OAuth 1-click/Guest).
    pub async fn fetch_made_for_you_system_mixes(&self) -> Vec<MadeForYouMix> {
        let has_direct_token = self.oauth_token.read().await.is_some();
        if !has_direct_token {
            return Vec::new();
        }
        let url = format!("{SC_API_V2}/mixed-selections?limit=12");
        match self
            .api_request_json::<serde_json::Value>(Method::GET, &url)
            .await
        {
            Ok(val) => parse_system_playlists_from_mixed_selections(&val),
            Err(_) => Vec::new(),
        }
    }

    /// Loads the full playable `Playlist` for a clicked Made For You card strictly on demand.
    pub async fn load_made_for_you_playlist(
        &self,
        mix: &MadeForYouMix,
    ) -> Result<Playlist, String> {
        // 1. Prefer native SoundCloud System Playlist when a validated URN is available.
        if let Some(clean_urn) = mix
            .system_urn
            .as_deref()
            .and_then(sanitize_system_playlist_urn)
        {
            let encoded = urlencoding::encode(&clean_urn);
            let url = format!("{SC_API_V2}/system-playlists/{encoded}");
            if let Ok(val) = self
                .api_request_json::<serde_json::Value>(Method::GET, &url)
                .await
            {
                let mut tracks = self.parse_and_hydrate_system_tracks(&val).await;
                if !tracks.is_empty() {
                    tracks.truncate(MAX_MIX_TRACKS);
                    let cover = mix
                        .artwork_url
                        .clone()
                        .or_else(|| tracks.first().and_then(|t| t.artwork_url.clone()));
                    return Ok(Playlist {
                        id: 0,
                        title: mix.title.clone(),
                        creator: mix.subtitle.clone(),
                        creator_id: None,
                        is_album: false,
                        artwork_url: cover,
                        track_count: tracks.len(),
                        tracks,
                    });
                }
            }
        }

        // 2. Hybrid personalized mix via official SoundCloud `/tracks/{seed_id}/related`
        //    with the user's seed tracks placed at the top (works for OAuth 1-click & Guest!).
        let valid_seeds: Vec<Track> = mix
            .seed_tracks
            .iter()
            .filter(|t| t.id > 0)
            .take(MAX_SEED_TRACKS)
            .cloned()
            .collect();
        if valid_seeds.is_empty() {
            return Err("Play or like a track first to personalize your mix.".to_string());
        }

        let mut related_buckets: Vec<Vec<Track>> = Vec::with_capacity(valid_seeds.len());
        for seed in &valid_seeds {
            if let Ok(related) = self.fetch_related_tracks(seed.id, 18).await {
                if !related.is_empty() {
                    related_buckets.push(related);
                }
            }
        }

        let tracks =
            assemble_personalized_mix_tracks(&valid_seeds, related_buckets, MAX_MIX_TRACKS);
        let cover = mix
            .artwork_url
            .clone()
            .or_else(|| tracks.first().and_then(|t| t.artwork_url.clone()));
        Ok(Playlist {
            id: 0,
            title: mix.title.clone(),
            creator: mix.subtitle.clone(),
            creator_id: None,
            is_album: false,
            artwork_url: cover,
            track_count: tracks.len(),
            tracks,
        })
    }

    async fn parse_and_hydrate_system_tracks(&self, val: &serde_json::Value) -> Vec<Track> {
        let Some(raw_tracks) = val.get("tracks").and_then(|t| t.as_array()) else {
            return Vec::new();
        };
        let mut tracks: Vec<Track> = Vec::with_capacity(raw_tracks.len().min(MAX_MIX_TRACKS));
        let mut stub_ids: Vec<u64> = Vec::new();

        for item in raw_tracks.iter().take(MAX_MIX_TRACKS) {
            if let Some(track) = serde_json::from_value::<RawTrackDto>(item.clone())
                .ok()
                .and_then(|dto| map_raw_track(dto, false))
            {
                tracks.push(track);
                continue;
            }
            if let Some(id) = item.get("id").and_then(|v| v.as_u64()).filter(|&id| id > 0) {
                stub_ids.push(id);
            }
        }

        if !stub_ids.is_empty() {
            let mut stub_tracks: Vec<Track> = stub_ids
                .into_iter()
                .map(|id| Track {
                    id,
                    urn: format!("soundcloud:tracks:{id}"),
                    title: String::new(),
                    artist: String::new(),
                    artist_id: None,
                    artist_urn: None,
                    artist_avatar_url: None,
                    duration_ms: 0,
                    artwork_url: None,
                    permalink_url: None,
                    track_authorization: None,
                    created_at: None,
                    is_go_plus: false,
                    liked: false,
                })
                .collect();
            self.hydrate_stub_or_preview_tracks(&mut stub_tracks).await;
            tracks.extend(stub_tracks.into_iter().filter(|t| !t.title.is_empty()));
        }

        self.hydrate_stub_or_preview_tracks(&mut tracks).await;
        tracks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(id: u64, title: &str) -> Track {
        Track {
            id,
            urn: format!("soundcloud:tracks:{id}"),
            title: title.to_string(),
            artist: format!("Artist {id}"),
            artist_id: Some(id * 10),
            artist_urn: None,
            artist_avatar_url: None,
            duration_ms: 180_000,
            artwork_url: Some(format!("https://i1.sndcdn.com/artworks-{id}-t200x200.jpg")),
            permalink_url: None,
            track_authorization: None,
            created_at: None,
            is_go_plus: false,
            liked: false,
        }
    }

    #[test]
    fn sanitize_system_playlist_urn_blocks_injection_and_traversal() {
        assert_eq!(
            sanitize_system_playlist_urn(
                "soundcloud:system-playlists:personalized-tracks::12345:daily-1"
            )
            .as_deref(),
            Some("soundcloud:system-playlists:personalized-tracks::12345:daily-1")
        );
        assert!(sanitize_system_playlist_urn("soundcloud:system-playlists:").is_none());
        assert!(sanitize_system_playlist_urn("https://evil.com/x").is_none());
        assert!(sanitize_system_playlist_urn("soundcloud:system-playlists:../users").is_none());
        assert!(sanitize_system_playlist_urn("soundcloud:system-playlists:a?x=1").is_none());
        assert!(sanitize_system_playlist_urn("soundcloud:system-playlists:a/b").is_none());
        assert!(sanitize_system_playlist_urn("soundcloud:system-playlists:a%2Fb").is_none());
        assert!(
            sanitize_system_playlist_urn(&format!(
                "soundcloud:system-playlists:{}",
                "a".repeat(200)
            ))
            .is_none()
        );
    }

    #[test]
    fn assemble_personalized_mix_puts_user_seeds_first_and_deduplicates() {
        let s1 = mk_track(10, "My Favorite 1");
        let s2 = mk_track(20, "My Favorite 2");
        let b1 = vec![mk_track(10, "Dup Seed"), mk_track(101, "Rel A1"), mk_track(102, "Rel A2")];
        let b2 = vec![mk_track(101, "Dup Rel"), mk_track(201, "Rel B1"), mk_track(202, "Rel B2")];

        let out = assemble_personalized_mix_tracks(&[s1, s2], vec![b1, b2], 10);
        let ids: Vec<u64> = out.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![10, 20, 101, 201, 102, 202]);
    }

    #[test]
    fn pick_seed_tracks_is_deterministic_and_rotates_by_epoch() {
        let pool: Vec<Track> = (1..=15).map(|i| mk_track(i, &format!("T{i}"))).collect();
        let taste = pick_seed_tracks(&pool, 3, 0);
        assert_eq!(
            taste.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "ForYourTaste keeps most recent tracks first"
        );
        let day_a1 = pick_seed_tracks(&pool, 3, 20_500);
        let day_a2 = pick_seed_tracks(&pool, 3, 20_500);
        let day_b = pick_seed_tracks(&pool, 3, 20_501);
        assert_eq!(
            day_a1.iter().map(|t| t.id).collect::<Vec<_>>(),
            day_a2.iter().map(|t| t.id).collect::<Vec<_>>()
        );
        assert_ne!(
            day_a1.iter().map(|t| t.id).collect::<Vec<_>>(),
            day_b.iter().map(|t| t.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn parses_system_playlists_from_mixed_selections_safely() {
        let json = serde_json::json!({
            "collection": [
                {
                    "items": {
                        "collection": [
                            {
                                "urn": "soundcloud:system-playlists:personalized-tracks::99:daily-drops",
                                "title": "Daily Drops",
                                "short_description": "Fresh picks for you",
                                "artwork_url": "https://i1.sndcdn.com/artworks-1-large.jpg"
                            },
                            {
                                "urn": "soundcloud:system-playlists:../../evil",
                                "title": "Malicious"
                            },
                            {
                                "urn": "soundcloud:system-playlists:personalized-tracks::99:weekly-1",
                                "title": "SoundCloud Weekly",
                                "artwork_url": "https://i1.sndcdn.com/artworks-2-large.jpg"
                            }
                        ]
                    }
                }
            ]
        });
        let parsed = parse_system_playlists_from_mixed_selections(&json);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].kind, MadeForYouKind::Daily);
        assert_eq!(parsed[1].kind, MadeForYouKind::Weekly);
    }
}
