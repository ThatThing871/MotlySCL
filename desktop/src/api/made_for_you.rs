// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! SoundCloud Web-style Discover personalized shelves & Made For You mixes.
//!
//! - Hybrid architecture:
//!   1. Discovers native SoundCloud `/mixed-selections` shelves (e.g. *More of what you like*,
//!      *Mixed for you*, *Playback / Replay*) via direct `oauth_token` OR via the authenticated
//!      `motly-auth-api` OAuth 1-click proxy (`/discover/selections`), preserving full shelf
//!      structure (up to 6 shelves × 16 cards) and hydrating clicked `system-playlist` URNs
//!      strictly on demand.
//!   2. Always enriches or falls back seamlessly with rich Hybrid shelves built from the user's
//!      listening history & likes:
//!      - **More of what you like** (up to 12 individual track-seeded personalized mixes matching
//!        SoundCloud's `personalized-tracks::<user>:<track_id>` stations — clicking any card opens
//!        a ~35–40 track playlist with that seed track at #1 via `/tracks/{id}/related`).
//!      - **Made For You** (Daily Mix, Weekly Mix, Matches Your Taste, plus up to 5 Artist Mixes
//!        grouped by the user's top listened/liked artists).
//! - Security: every untrusted URN passes strict allowlist validation (`sanitize_system_playlist_urn`)
//!   and `urlencoding::encode`, every seed ID is a non-zero `u64`, and all HTTP requests flow
//!   exclusively through `SoundCloudClient` (`https_only(true)`).
//! - Low RAM & zero polling: shelf cards carry only lightweight metadata (~20 KB total); tracks
//!   inside a mix are fetched strictly on click, and artwork textures are 2D-viewport-culled.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Method;

use crate::api::catalog::{compact_artwork_url, map_raw_track, normalize_nfc, RawTrackDto};
use crate::api::{SoundCloudClient, WebDiscoverRequestError, SC_API_V2};
use crate::i18n::{tr, Language};
use crate::models::{Playlist, Track};

const SYSTEM_PLAYLIST_URN_PREFIX: &str = "soundcloud:system-playlists:";
const MAX_SYSTEM_URN_LEN: usize = 160;
const MAX_MIX_TRACKS: usize = 40;
const MAX_SEED_TRACKS: usize = 3;
const MAX_NATIVE_SHELVES: usize = 6;
const MAX_CARDS_PER_SHELF: usize = 16;
const MAX_MORE_LIKE_CARDS: usize = 12;
const MAX_ARTIST_MIX_CARDS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MadeForYouKind {
    Daily,
    Weekly,
    ForYourTaste,
    PersonalizedTrack,
    ArtistMix,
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
    /// Numeric SoundCloud playlist ID when `/mixed-selections` returns a curated `kind: "playlist"` card.
    pub playlist_id: Option<u64>,
    /// User seed tracks placed first in personalized mixes (same feel as SoundCloud Web).
    pub seed_tracks: Vec<Track>,
}

/// One horizontal SoundCloud Web-style Discover shelf (title, optional subtitle, and mix cards).
#[derive(Debug, Clone)]
pub struct DiscoverShelf {
    pub title: String,
    pub subtitle: Option<String>,
    /// `true` for account-personalized shelves (Daily, Weekly, More of what you like, Playback);
    /// `false` for generic SoundCloud editorial shelves (*Curated by SoundCloud*, *Artists to watch*).
    pub is_personalized: bool,
    pub items: Vec<MadeForYouMix>,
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

fn app_locale_for_language(lang: Language) -> &'static str {
    match lang {
        Language::Vietnamese => "vi",
        Language::German => "de",
        Language::Russian => "ru",
        Language::Spanish => "es",
        Language::ChineseSimplified => "zh-CN",
        Language::English => "en",
    }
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

/// Reranks a bucket of related tracks so candidates matching the user's seed genre(s)
/// or carrying stronger engagement bubble up while maintaining diversity.
pub fn rank_related_bucket(seeds: &[Track], bucket: Vec<Track>) -> Vec<Track> {
    if bucket.len() <= 1 {
        return bucket;
    }
    let base_score = bucket.len() as i64 * 2;
    let seed_genres: HashSet<String> = seeds
        .iter()
        .filter_map(|t| t.genre.as_deref())
        .map(|g| g.trim().to_ascii_lowercase())
        .filter(|g| !g.is_empty())
        .collect();
    let seed_artists: HashSet<String> = seeds
        .iter()
        .map(|t| t.artist.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty())
        .collect();

    let mut scored: Vec<(i64, usize, Track)> = bucket
        .into_iter()
        .enumerate()
        .map(|(orig_idx, track)| {
            let mut score: i64 = base_score.saturating_sub(orig_idx as i64 * 2);
            if let Some(g) = track.genre.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
                if !g.is_empty() && seed_genres.contains(&g) {
                    score += 40;
                }
            }
            let artist_key = track.artist.trim().to_ascii_lowercase();
            if !artist_key.is_empty() && seed_artists.contains(&artist_key) {
                // Modest boost for same artist without flooding the entire mix.
                score += 12;
            }
            if track.playback_count >= 50_000 {
                score += 10;
            } else if track.playback_count >= 5_000 {
                score += 5;
            }
            if track.likes_count >= 1_000 {
                score += 4;
            }
            (score, orig_idx, track)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, t)| t).collect()
}

fn looks_like_personalized_shelf(shelf: &serde_json::Value, shelf_title: &str) -> bool {
    for key in ["urn", "id", "query_urn"] {
        if let Some(raw) = shelf.get(key).and_then(|v| v.as_str()) {
            let low = raw.to_ascii_lowercase();
            if low.contains("personalized")
                || low.contains("made-for")
                || low.contains("made_for")
                || low.contains("daily")
                || low.contains("weekly")
                || low.contains("playback")
                || low.contains("replay")
                || low.contains("mixed-for")
            {
                return true;
            }
        }
    }
    let low_title = shelf_title.to_ascii_lowercase();
    low_title.contains("for you")
        || low_title.contains("what you like")
        || low_title.contains("daily")
        || low_title.contains("weekly")
        || low_title.contains("playback")
        || low_title.contains("replay")
        || low_title.contains("cho bạn")
        || low_title.contains("bạn thích")
}

/// Parses authentic SoundCloud Discover shelves from `/mixed-selections`, supporting BOTH
/// `system-playlist` URNs AND numeric curated `playlist` items while tagging personalized
/// vs editorial shelves so personal taste always leads.
pub fn parse_shelves_from_mixed_selections(val: &serde_json::Value) -> Vec<DiscoverShelf> {
    let mut shelves_out = Vec::new();
    let mut seen_urns = HashSet::new();
    let mut seen_playlist_ids = HashSet::new();
    let Some(shelves) = val.get("collection").and_then(|v| v.as_array()) else {
        return shelves_out;
    };

    for shelf in shelves {
        let Some(items) = shelf
            .get("items")
            .and_then(|i| i.get("collection"))
            .and_then(|c| c.as_array())
        else {
            continue;
        };

        let shelf_title = shelf
            .get("title")
            .and_then(|v| v.as_str())
            .map(normalize_nfc)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "SoundCloud".to_string());
        let shelf_sub = shelf
            .get("description")
            .and_then(|v| v.as_str())
            .map(normalize_nfc)
            .filter(|d| !d.is_empty());

        let mut is_personalized = looks_like_personalized_shelf(shelf, &shelf_title);
        let mut cards = Vec::new();
        for item in items {
            let raw_urn = item
                .get("urn")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("id").and_then(|v| v.as_str()));
            let system_urn = raw_urn.and_then(sanitize_system_playlist_urn);
            let playlist_id = if system_urn.is_none() {
                item.get("id")
                    .and_then(|v| v.as_u64())
                    .filter(|&id| id > 0)
            } else {
                None
            };

            if let Some(ref urn) = system_urn {
                if !seen_urns.insert(urn.clone()) {
                    continue;
                }
            } else if let Some(pid) = playlist_id {
                if !seen_playlist_ids.insert(pid) {
                    continue;
                }
            } else {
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
            let has_made_for = item.get("made_for").is_some_and(|v| !v.is_null());
            let subtitle = item
                .get("short_description")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("description").and_then(|v| v.as_str()))
                .or_else(|| {
                    item.get("made_for")
                        .and_then(|m| m.get("username"))
                        .and_then(|v| v.as_str())
                })
                .or_else(|| {
                    item.get("user")
                        .and_then(|u| u.get("username"))
                        .and_then(|v| v.as_str())
                })
                .map(normalize_nfc)
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "SoundCloud".to_string());

            let artwork_url = compact_artwork_url(
                item.get("artwork_url")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        item.get("calculated_artwork_url")
                            .and_then(|v| v.as_str())
                    })
                    .or_else(|| {
                        item.get("tracks")
                            .and_then(|t| t.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|first| first.get("artwork_url"))
                            .and_then(|v| v.as_str())
                    }),
            )
            .map(std::borrow::Cow::into_owned);

            let lower_title = title.to_ascii_lowercase();
            let lower_urn = system_urn
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = if lower_title.contains("daily")
                || lower_title.contains("upload")
                || lower_urn.contains("daily")
                || lower_urn.contains("upload")
            {
                MadeForYouKind::Daily
            } else if lower_title.contains("weekly") || lower_urn.contains("weekly") {
                MadeForYouKind::Weekly
            } else if lower_urn.contains("personalized-tracks") {
                MadeForYouKind::PersonalizedTrack
            } else {
                MadeForYouKind::SystemMix
            };

            if has_made_for
                || matches!(
                    kind,
                    MadeForYouKind::Daily
                        | MadeForYouKind::Weekly
                        | MadeForYouKind::PersonalizedTrack
                )
            {
                is_personalized = true;
            }

            cards.push(MadeForYouMix {
                kind,
                title,
                subtitle,
                artwork_url,
                system_urn,
                playlist_id,
                seed_tracks: Vec::new(),
            });
            if cards.len() >= MAX_CARDS_PER_SHELF {
                break;
            }
        }

        if !cards.is_empty() {
            shelves_out.push(DiscoverShelf {
                title: shelf_title,
                subtitle: shelf_sub,
                is_personalized,
                items: cards,
            });
            if shelves_out.len() >= MAX_NATIVE_SHELVES {
                break;
            }
        }
    }
    shelves_out
}

fn build_more_like_cards(user_pool: &[Track]) -> Vec<MadeForYouMix> {
    if user_pool.is_empty() {
        return Vec::new();
    }
    let mut picked: Vec<&Track> = Vec::with_capacity(MAX_MORE_LIKE_CARDS);
    let mut seen_ids = HashSet::with_capacity(MAX_MORE_LIKE_CARDS * 2);
    let mut seen_artists = HashSet::with_capacity(MAX_MORE_LIKE_CARDS);

    // First pass: maximize artist diversity so each station card opens a distinct musical direction.
    for t in user_pool {
        if t.id == 0 || t.title.is_empty() || seen_ids.contains(&t.id) {
            continue;
        }
        let artist_key = t.artist.to_ascii_lowercase();
        if !artist_key.is_empty() && seen_artists.insert(artist_key) {
            seen_ids.insert(t.id);
            picked.push(t);
            if picked.len() >= MAX_MORE_LIKE_CARDS {
                break;
            }
        }
    }
    // Second pass: fill remaining slots up to MAX_MORE_LIKE_CARDS if user listens to few artists.
    if picked.len() < MAX_MORE_LIKE_CARDS {
        for t in user_pool {
            if t.id == 0 || t.title.is_empty() || !seen_ids.insert(t.id) {
                continue;
            }
            picked.push(t);
            if picked.len() >= MAX_MORE_LIKE_CARDS {
                break;
            }
        }
    }

    picked
        .into_iter()
        .map(|t| MadeForYouMix {
            kind: MadeForYouKind::PersonalizedTrack,
            title: t.title.clone(),
            subtitle: t.artist.clone(),
            artwork_url: t
                .artwork_url
                .clone()
                .or_else(|| t.artist_avatar_url.clone()),
            system_urn: None,
            playlist_id: None,
            seed_tracks: vec![t.clone()],
        })
        .collect()
}

fn build_artist_mix_cards(user_pool: &[Track], prefix: &str) -> Vec<MadeForYouMix> {
    if user_pool.is_empty() {
        return Vec::new();
    }
    let mut by_artist: HashMap<String, (String, usize, Vec<Track>)> = HashMap::new();
    let mut order = 0usize;
    for t in user_pool {
        if t.id == 0 || t.artist.trim().is_empty() {
            continue;
        }
        let key = t.artist.trim().to_ascii_lowercase();
        let entry = by_artist
            .entry(key)
            .or_insert_with(|| (t.artist.trim().to_string(), order, Vec::new()));
        order += 1;
        if entry.2.len() < MAX_SEED_TRACKS && !entry.2.iter().any(|x| x.id == t.id) {
            entry.2.push(t.clone());
        }
    }

    let mut ranked: Vec<(String, usize, Vec<Track>)> = by_artist.into_values().collect();
    ranked.sort_by(|a, b| b.2.len().cmp(&a.2.len()).then_with(|| a.1.cmp(&b.1)));

    ranked
        .into_iter()
        .take(MAX_ARTIST_MIX_CARDS)
        .map(|(artist_name, _, seeds)| {
            let cover = seeds
                .iter()
                .find_map(|t| t.artwork_url.clone().or_else(|| t.artist_avatar_url.clone()));
            let first_title = seeds
                .first()
                .map(|t| t.title.as_str())
                .unwrap_or(&artist_name);
            MadeForYouMix {
                kind: MadeForYouKind::ArtistMix,
                title: artist_name.clone(),
                subtitle: format!("{prefix} · {first_title}"),
                artwork_url: cover,
                system_urn: None,
                playlist_id: None,
                seed_tracks: seeds,
            }
        })
        .collect()
}

/// Builds the full SoundCloud Web-style Discover shelves:
/// 1. Native `/mixed-selections` shelves (when returned by SoundCloud), preserving all cards.
/// 2. **"More of what you like"** — up to 12 per-track personalized station mixes (skipped if a
///    native `PersonalizedTrack` shelf is already present or if the user has no listening signals).
/// 3. **"Made For You"** — Daily Mix, Weekly Mix, Matches Your Taste, plus up to 5 Top-Artist Mixes.
pub fn build_discover_shelves(
    lang: Language,
    native_shelves: &[DiscoverShelf],
    recent_history: &[Track],
    likes: &[Track],
    discover_fallback: &[Track],
) -> Vec<DiscoverShelf> {
    let s = tr(lang);
    let mut out: Vec<DiscoverShelf> = Vec::new();

    // Combine user listening signals: recent history first (freshest taste), then likes.
    let mut user_pool: Vec<Track> = Vec::with_capacity(recent_history.len() + likes.len());
    user_pool.extend(recent_history.iter().take(40).cloned());
    user_pool.extend(likes.iter().take(80).cloned());

    let has_native_personalized_tracks = native_shelves.iter().any(|sh| {
        sh.items
            .iter()
            .any(|m| m.kind == MadeForYouKind::PersonalizedTrack)
    });

    let mut personalized_native: Vec<DiscoverShelf> = Vec::new();
    let mut editorial_native: Vec<DiscoverShelf> = Vec::new();
    for shelf in native_shelves {
        if shelf.items.is_empty() {
            continue;
        }
        if shelf.is_personalized {
            personalized_native.push(shelf.clone());
        } else {
            editorial_native.push(shelf.clone());
        }
    }

    // 1. Account-personalized native SoundCloud shelves first (authentic Web shelves).
    out.extend(personalized_native);

    // 2. "More of what you like" (up to 12 single-track station mixes, like personalized-tracks::).
    if !has_native_personalized_tracks {
        let more_cards = build_more_like_cards(&user_pool);
        if !more_cards.is_empty() {
            out.insert(
                0,
                DiscoverShelf {
                    title: s.mfy_more_like_title.to_string(),
                    subtitle: None,
                    is_personalized: true,
                    items: more_cards,
                },
            );
        }
    }

    // 3. "Made For You" (Daily, Weekly, Matches Your Taste + up to 5 Artist Mixes).
    let seed_source: &[Track] = if user_pool.is_empty() {
        discover_fallback
    } else {
        &user_pool
    };
    if !seed_source.is_empty() {
        let days = unix_days_now();
        let iso_week = (days + 3) / 7;

        let daily_seeds = pick_seed_tracks(seed_source, MAX_SEED_TRACKS, days.wrapping_add(1));
        let weekly_seeds = pick_seed_tracks(
            seed_source,
            MAX_SEED_TRACKS,
            iso_week.wrapping_mul(31).wrapping_add(7),
        );
        let taste_seeds = pick_seed_tracks(seed_source, MAX_SEED_TRACKS, 0);

        let all_native: Vec<&MadeForYouMix> = native_shelves
            .iter()
            .flat_map(|sh| sh.items.iter())
            .collect();
        let native_daily = all_native
            .iter()
            .copied()
            .find(|m| m.kind == MadeForYouKind::Daily);
        let native_weekly = all_native
            .iter()
            .copied()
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

        let mut mfy_cards = vec![
            MadeForYouMix {
                kind: MadeForYouKind::Daily,
                title: s.mfy_daily_title.to_string(),
                subtitle: native_daily
                    .map(|m| m.subtitle.clone())
                    .unwrap_or_else(|| seed_hint(&daily_seeds, s.mfy_daily_sub)),
                artwork_url: cover_from(&daily_seeds, native_daily),
                system_urn: native_daily.and_then(|m| m.system_urn.clone()),
                playlist_id: native_daily.and_then(|m| m.playlist_id),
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
                playlist_id: native_weekly.and_then(|m| m.playlist_id),
                seed_tracks: weekly_seeds,
            },
            MadeForYouMix {
                kind: MadeForYouKind::ForYourTaste,
                title: s.mfy_taste_title.to_string(),
                subtitle: seed_hint(&taste_seeds, s.mfy_taste_sub),
                artwork_url: cover_from(&taste_seeds, None),
                system_urn: None,
                playlist_id: None,
                seed_tracks: taste_seeds,
            },
        ];

        mfy_cards.extend(build_artist_mix_cards(&user_pool, s.mfy_artist_mix_prefix));

        out.push(DiscoverShelf {
            title: s.mfy_section_title.to_string(),
            subtitle: None,
            is_personalized: true,
            items: mfy_cards,
        });
    }

    // 4. Generic SoundCloud editorial shelves (*Curated by SoundCloud*, *Artists to watch*)
    //    always appear AFTER personalized shelves so user taste stays front-and-center.
    out.extend(editorial_native);

    out
}

fn build_mix_playlist(mix: &MadeForYouMix, id: u64, mut tracks: Vec<Track>) -> Playlist {
    tracks.truncate(MAX_MIX_TRACKS);
    let cover = mix
        .artwork_url
        .clone()
        .or_else(|| tracks.first().and_then(|t| t.artwork_url.clone()));
    Playlist {
        id,
        title: mix.title.clone(),
        creator: mix.subtitle.clone(),
        creator_id: None,
        is_album: false,
        artwork_url: cover,
        track_count: tracks.len(),
        tracks,
    }
}

impl SoundCloudClient {
    /// Fetches native SoundCloud Discover shelves from `/mixed-selections` via:
    /// 1. Pure direct `oauth_token`, OR
    /// 2. Secondary `web_discover_token` paired with OAuth 1-click ("Web Discover Boost"), OR
    /// 3. Authenticated `motly-auth-api` OAuth 1-click proxy (`/discover/selections`).
    ///
    /// Returns `(shelves, web_discover_token_expired)`. When the secondary `web_discover_token`
    /// returns HTTP 401, gracefully degrades to the gateway/Hybrid fallback and flags expiry
    /// so the UI can drop ONLY the secondary token without disturbing the OAuth primary session.
    pub async fn fetch_discover_system_shelves(&self, lang: Language) -> (Vec<DiscoverShelf>, bool) {
        let locale = app_locale_for_language(lang);
        let mut web_boost_expired = false;

        if self.oauth_token.read().await.is_some() {
            let url = format!("{SC_API_V2}/mixed-selections?limit=12&app_locale={locale}");
            if let Ok(val) = self
                .api_request_json::<serde_json::Value>(Method::GET, &url)
                .await
            {
                return (parse_shelves_from_mixed_selections(&val), false);
            }
            return (Vec::new(), false);
        }

        if self.has_web_discover_token().await {
            let url = format!("{SC_API_V2}/mixed-selections?limit=12&app_locale={locale}");
            match self
                .api_request_web_discover_json::<serde_json::Value>(&url, None)
                .await
            {
                Ok(val) => return (parse_shelves_from_mixed_selections(&val), false),
                Err(WebDiscoverRequestError::Unauthorized) => {
                    web_boost_expired = true;
                }
                Err(WebDiscoverRequestError::Other(_)) => {}
            }
        }

        if self.current_session_id().await.is_some() {
            let path = format!("/discover/selections?limit=12&app_locale={locale}");
            if let Ok(val) = self
                .scnative_request_json::<serde_json::Value>(Method::GET, &path, None)
                .await
            {
                return (parse_shelves_from_mixed_selections(&val), web_boost_expired);
            }
        }
        (Vec::new(), web_boost_expired)
    }

    /// Loads the full playable `Playlist` for a clicked Discover Mix card strictly on demand.
    /// Returns `(Result<Playlist, String>, web_discover_token_expired)`.
    pub async fn load_made_for_you_playlist(
        &self,
        mix: &MadeForYouMix,
    ) -> (Result<Playlist, String>, bool) {
        let mut had_native_source = false;
        let mut last_native_err: Option<String> = None;
        let mut web_boost_expired = false;

        // 1. Prefer native SoundCloud System Playlist when a validated URN is available.
        if let Some(clean_urn) = mix
            .system_urn
            .as_deref()
            .and_then(sanitize_system_playlist_urn)
        {
            had_native_source = true;
            let encoded = urlencoding::encode(&clean_urn);
            let native_res = if self.oauth_token.read().await.is_some() {
                let url = format!("{SC_API_V2}/system-playlists/{encoded}");
                Some(
                    self.api_request_json::<serde_json::Value>(Method::GET, &url)
                        .await,
                )
            } else if self.has_web_discover_token().await {
                let url = format!("{SC_API_V2}/system-playlists/{encoded}");
                match self
                    .api_request_web_discover_json::<serde_json::Value>(&url, None)
                    .await
                {
                    Ok(val) => Some(Ok(val)),
                    Err(WebDiscoverRequestError::Unauthorized) => {
                        web_boost_expired = true;
                        if self.current_session_id().await.is_some() {
                            let path = format!("/discover/system-playlists/{encoded}");
                            Some(
                                self.scnative_request_json::<serde_json::Value>(
                                    Method::GET,
                                    &path,
                                    None,
                                )
                                .await,
                            )
                        } else {
                            Some(Err("HTTP 401".to_string()))
                        }
                    }
                    Err(WebDiscoverRequestError::Other(err)) => Some(Err(err)),
                }
            } else if self.current_session_id().await.is_some() {
                let path = format!("/discover/system-playlists/{encoded}");
                Some(
                    self.scnative_request_json::<serde_json::Value>(Method::GET, &path, None)
                        .await,
                )
            } else {
                None
            };
            match native_res {
                Some(Ok(val)) => {
                    let tracks = self.parse_and_hydrate_system_tracks(&val).await;
                    if !tracks.is_empty() {
                        return (Ok(build_mix_playlist(mix, 0, tracks)), web_boost_expired);
                    }
                }
                Some(Err(err)) => {
                    last_native_err = Some(err);
                }
                None => {}
            }
        }

        // 2. Curated numeric SoundCloud playlist returned inside `/mixed-selections`.
        if let Some(pid) = mix.playlist_id.filter(|&id| id > 0) {
            had_native_source = true;
            match self.fetch_playlist_tracks(pid).await {
                Ok(tracks) if !tracks.is_empty() => {
                    return (Ok(build_mix_playlist(mix, pid, tracks)), web_boost_expired);
                }
                Ok(_) => {}
                Err(err) => {
                    last_native_err = Some(err);
                }
            }
        }

        // 3. Hybrid personalized mix via official SoundCloud `/tracks/{seed_id}/related`
        //    with taste-aware ranking and the user's seed track(s) placed at the top.
        let valid_seeds: Vec<Track> = mix
            .seed_tracks
            .iter()
            .filter(|t| t.id > 0)
            .take(MAX_SEED_TRACKS)
            .cloned()
            .collect();
        if valid_seeds.is_empty() {
            if had_native_source {
                return (
                    Err(last_native_err.unwrap_or_else(|| {
                        "Could not load tracks for this SoundCloud playlist.".to_string()
                    })),
                    web_boost_expired,
                );
            }
            return (
                Err("Play or like a track first to personalize your mix.".to_string()),
                web_boost_expired,
            );
        }

        let per_seed_limit = if valid_seeds.len() == 1 { 38 } else { 18 };
        let mut related_buckets: Vec<Vec<Track>> = Vec::with_capacity(valid_seeds.len());
        for seed in &valid_seeds {
            if let Ok(related) = self.fetch_related_tracks(seed.id, per_seed_limit).await {
                if !related.is_empty() {
                    related_buckets.push(rank_related_bucket(&valid_seeds, related));
                }
            }
        }

        let tracks =
            assemble_personalized_mix_tracks(&valid_seeds, related_buckets, MAX_MIX_TRACKS);
        (Ok(build_mix_playlist(mix, 0, tracks)), web_boost_expired)
    }

    async fn parse_and_hydrate_system_tracks(&self, val: &serde_json::Value) -> Vec<Track> {
        let Some(raw_tracks) = val.get("tracks").and_then(|t| t.as_array()) else {
            return Vec::new();
        };
        let mut tracks: Vec<Track> = Vec::with_capacity(raw_tracks.len().min(MAX_MIX_TRACKS));

        for item in raw_tracks.iter().take(MAX_MIX_TRACKS) {
            if let Some(track) = serde_json::from_value::<RawTrackDto>(item.clone())
                .ok()
                .and_then(|dto| map_raw_track(dto, false))
            {
                if !track.title.is_empty() {
                    tracks.push(track);
                    continue;
                }
            }
            if let Some(id) = item.get("id").and_then(|v| v.as_u64()).filter(|&id| id > 0) {
                // Keep stub tracks in their original slot so seed track #1 stays at the top
                // after batch hydration via `/tracks?ids=...`.
                tracks.push(Track {
                    id,
                    urn: format!("soundcloud:tracks:{id}"),
                    ..Default::default()
                });
            }
        }

        self.hydrate_stub_or_preview_tracks(&mut tracks).await;
        tracks.retain(|t| !t.title.is_empty());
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
            duration_ms: 180_000,
            artwork_url: Some(format!("https://i1.sndcdn.com/artworks-{id}-t200x200.jpg")),
            ..Default::default()
        }
    }

    #[test]
    fn sanitize_system_playlist_urn_blocks_injection_and_traversal() {
        assert_eq!(
            sanitize_system_playlist_urn(
                "soundcloud:system-playlists:personalized-tracks::motlysuana-536756905:2303142611"
            )
            .as_deref(),
            Some(
                "soundcloud:system-playlists:personalized-tracks::motlysuana-536756905:2303142611"
            )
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
        let b1 = vec![
            mk_track(10, "Dup Seed"),
            mk_track(101, "Rel A1"),
            mk_track(102, "Rel A2"),
        ];
        let b2 = vec![
            mk_track(101, "Dup Rel"),
            mk_track(201, "Rel B1"),
            mk_track(202, "Rel B2"),
        ];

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
    fn parses_multiple_shelves_from_mixed_selections_safely() {
        let json = serde_json::json!({
            "collection": [
                {
                    "title": "Thêm mấy thứ bạn thích nè",
                    "items": {
                        "collection": [
                            {
                                "urn": "soundcloud:system-playlists:personalized-tracks::motly:101",
                                "title": "Mix 101",
                                "short_description": "Artist A, Artist B",
                                "artwork_url": "https://i1.sndcdn.com/artworks-1-large.jpg"
                            },
                            {
                                "urn": "soundcloud:system-playlists:../../evil",
                                "title": "Malicious"
                            }
                        ]
                    }
                },
                {
                    "title": "Nghe lại nào",
                    "description": "Ôn lại những bản track đã làm nên 2026",
                    "items": {
                        "collection": [
                            {
                                "urn": "soundcloud:system-playlists:personalized-tracks::motly:daily-drops",
                                "title": "Daily Drops",
                                "artwork_url": "https://i1.sndcdn.com/artworks-2-large.jpg"
                            },
                            {
                                "urn": "soundcloud:system-playlists:personalized-tracks::motly:weekly-1",
                                "title": "SoundCloud Weekly",
                                "artwork_url": "https://i1.sndcdn.com/artworks-3-large.jpg"
                            }
                        ]
                    }
                }
            ]
        });
        let shelves = parse_shelves_from_mixed_selections(&json);
        assert_eq!(shelves.len(), 2);
        assert_eq!(shelves[0].title, "Thêm mấy thứ bạn thích nè");
        assert_eq!(shelves[0].items.len(), 1);
        assert_eq!(shelves[0].items[0].kind, MadeForYouKind::PersonalizedTrack);
        assert_eq!(shelves[1].title, "Nghe lại nào");
        assert_eq!(
            shelves[1].subtitle.as_deref(),
            Some("Ôn lại những bản track đã làm nên 2026")
        );
        assert_eq!(shelves[1].items.len(), 2);
        assert_eq!(shelves[1].items[0].kind, MadeForYouKind::Daily);
        assert_eq!(shelves[1].items[1].kind, MadeForYouKind::Weekly);
    }

    #[test]
    fn build_discover_shelves_creates_rich_hybrid_shelves_and_skips_empty_for_cold_users() {
        let recent: Vec<Track> = (1..=14).map(|i| mk_track(i, &format!("Track {i}"))).collect();
        let shelves = build_discover_shelves(Language::Vietnamese, &[], &recent, &[], &[]);
        assert_eq!(shelves.len(), 2);
        assert_eq!(shelves[0].title, "Thêm mấy thứ bạn thích nè");
        assert_eq!(shelves[0].items.len(), MAX_MORE_LIKE_CARDS);
        assert_eq!(shelves[1].title, "Dành riêng cho bạn");
        assert_eq!(shelves[1].items.len(), 3 + MAX_ARTIST_MIX_CARDS);

        // Cold user with no history/likes/charts produces zero blank shelves.
        let cold = build_discover_shelves(Language::English, &[], &[], &[], &[]);
        assert!(cold.is_empty());
    }

    #[test]
    fn parses_numeric_playlists_and_orders_editorial_shelves_after_personalized() {
        let json = serde_json::json!({
            "collection": [
                {
                    "title": "Curated by SoundCloud",
                    "items": {
                        "collection": [
                            {
                                "kind": "playlist",
                                "id": 123456,
                                "title": "Fresh Finds",
                                "user": { "username": "SoundCloud" }
                            }
                        ]
                    }
                }
            ]
        });
        let native = parse_shelves_from_mixed_selections(&json);
        assert_eq!(native.len(), 1);
        assert!(!native[0].is_personalized);
        assert_eq!(native[0].items[0].playlist_id, Some(123_456));

        let recent: Vec<Track> = (1..=5).map(|i| mk_track(i, &format!("Track {i}"))).collect();
        let shelves = build_discover_shelves(Language::English, &native, &recent, &[], &[]);
        assert_eq!(shelves.len(), 3);
        assert!(shelves[0].is_personalized);
        assert!(shelves[1].is_personalized);
        assert_eq!(shelves[2].title, "Curated by SoundCloud");
        assert!(!shelves[2].is_personalized);
    }

    #[test]
    fn rank_related_bucket_boosts_matching_genre_and_popularity() {
        let mut seed = mk_track(1, "Seed");
        seed.genre = Some("Hip-Hop & Rap".to_string());

        let mut other = mk_track(2, "Pop Song");
        other.genre = Some("Pop".to_string());

        let mut match_track = mk_track(3, "Rap Gem");
        match_track.genre = Some("Hip-Hop & Rap".to_string());
        match_track.playback_count = 80_000;

        let ranked = rank_related_bucket(&[seed], vec![other, match_track]);
        assert_eq!(ranked[0].id, 3);
    }
}
