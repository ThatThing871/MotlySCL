// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use reqwest::header::{LOCATION, RANGE};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use crate::api::users::{map_user_profile, FullUserDto};
use crate::api::{SoundCloudClient, SC_API_V2};
use crate::models::{Playlist, Track, UserProfile};

const MAX_SOUNDCLOUD_URL_LEN: usize = 512;
const MAX_EXTRACT_INPUT_LEN: usize = 4096;
const MAX_SHORT_URL_LOCATION_LEN: usize = 1024;
const MAX_SHORT_URL_HOPS: usize = 4;
const SHORT_URL_EXPAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Validated result returned when resolving a pasted SoundCloud URL.
#[derive(Debug, Clone)]
pub enum ResolvedSoundCloudUrl {
    Track(Track),
    Playlist(Playlist),
    User(UserProfile),
}

fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &[u8]) -> bool {
    find_ascii_case_insensitive(haystack, needle_lower).is_some()
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return None;
    }
    haystack
        .as_bytes()
        .windows(needle_lower.len())
        .position(|w| {
            w.iter()
                .zip(needle_lower.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        })
}

/// Rejects literal and percent-encoded parent-directory traversal (`..`) strictly within
/// the raw URL authority+path (before `?` or `#`) BEFORE `url::Url::parse`, so legitimate
/// tracking query values or fragments containing `..` (e.g. `?utm_campaign=release..2026`)
/// are not falsely blocked prior to canonicalization.
fn has_raw_path_traversal(raw: &str) -> bool {
    let before_query_or_frag = raw.split(['?', '#']).next().unwrap_or(raw);
    before_query_or_frag.contains("..")
        || contains_ascii_case_insensitive(before_query_or_frag, b"%2e%2e")
        || contains_ascii_case_insensitive(before_query_or_frag, b".%2e")
        || contains_ascii_case_insensitive(before_query_or_frag, b"%2e.")
}

fn is_allowed_soundcloud_host(host: Option<&str>) -> bool {
    matches!(
        host,
        Some(
            "soundcloud.com"
                | "www.soundcloud.com"
                | "m.soundcloud.com"
                | "on.soundcloud.com"
        )
    )
}

fn parse_validated_soundcloud_url(raw: &str, max_len: usize) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > max_len
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || has_raw_path_traversal(trimmed)
    {
        return Err("Not a supported https://soundcloud.com URL".to_string());
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|_| "Not a supported https://soundcloud.com URL".to_string())?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || !is_allowed_soundcloud_host(parsed.host_str())
    {
        return Err("Not a supported https://soundcloud.com URL".to_string());
    }
    Ok(parsed)
}

/// Strictly validates that `raw` is an HTTPS SoundCloud URL safe to pass to `/resolve`
/// (or to expand via allowlisted `on.soundcloud.com` redirects).
pub fn is_soundcloud_url(raw: &str) -> bool {
    parse_validated_soundcloud_url(raw, MAX_SOUNDCLOUD_URL_LEN).is_ok()
}

/// Extracts the first validated HTTPS SoundCloud URL from either a bare URL or a mobile share
/// snippet (e.g., `"Listen to ... on #SoundCloud https://on.soundcloud.com/..."`).
/// Performs zero heap allocations when the input does not mention `soundcloud.com`.
pub fn extract_soundcloud_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_EXTRACT_INPUT_LEN {
        return None;
    }
    if !contains_ascii_case_insensitive(trimmed, b"soundcloud.com") {
        return None;
    }
    for token in trimmed.split_whitespace() {
        let Some(start) = find_ascii_case_insensitive(token, b"https://") else {
            continue;
        };
        if start > 0 {
            let Some(prev) = token[..start].chars().next_back() else {
                continue;
            };
            if !matches!(
                prev,
                '(' | '[' | '{' | '<' | '"' | '\'' | ':' | '«' | '“' | '‘'
            ) {
                continue;
            }
        }
        let candidate = token[start..].trim_end_matches([
            '.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\'', '»', '”', '’',
        ]);
        // Reject tokens that concatenate multiple URLs without whitespace (e.g. `a,https://evil.com`).
        if candidate.len() > 8
            && (contains_ascii_case_insensitive(&candidate[8..], b"https://")
                || contains_ascii_case_insensitive(&candidate[8..], b"http://"))
        {
            continue;
        }
        if is_soundcloud_url(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Validates and resolves a single `Location` redirect hop from `on.soundcloud.com` without
/// allowing SSRF, downgrade to HTTP, userinfo, custom ports, path traversal, or external hosts.
fn resolve_short_link_hop(current: &url::Url, raw_location: &str) -> Result<url::Url, String> {
    let loc = raw_location.trim();
    if loc.is_empty()
        || loc.len() > MAX_SHORT_URL_LOCATION_LEN
        || loc.chars().any(|c| c.is_whitespace() || c.is_control())
        || has_raw_path_traversal(loc)
    {
        return Err("Short SoundCloud link redirected to an invalid location".to_string());
    }
    let candidate = if find_ascii_case_insensitive(loc, b"://").is_some() {
        loc.to_string()
    } else {
        let joined = current
            .join(loc)
            .map_err(|_| "Short SoundCloud link redirected to an invalid location".to_string())?;
        joined.to_string()
    };
    parse_validated_soundcloud_url(&candidate, MAX_SHORT_URL_LOCATION_LEN)
        .map_err(|_| "Short SoundCloud link redirected outside SoundCloud".to_string())
}

/// Normalizes a validated SoundCloud URL (`soundcloud.com`, `www.soundcloud.com`,
/// `m.soundcloud.com`) to canonical `https://soundcloud.com/...` form, keeping functional
/// parameters (`secret_token`, `in`) and stripping tracking noise (`utm_*`, `ref`, `si`, etc.).
fn normalize_canonical_soundcloud_url(url: &url::Url) -> Result<String, String> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err("Not a supported https://soundcloud.com URL".to_string());
    }
    match url.host_str() {
        Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com") => {}
        _ => return Err("SoundCloud short link must be expanded before resolving".to_string()),
    }
    let mut canonical = url.clone();
    canonical
        .set_host(Some("soundcloud.com"))
        .map_err(|_| "Not a supported https://soundcloud.com URL".to_string())?;
    canonical.set_fragment(None);

    let kept_pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, v)| !v.is_empty() && matches!(k.as_ref(), "secret_token" | "in"))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept_pairs.is_empty() {
        canonical.set_query(None);
    } else {
        let mut qp = canonical.query_pairs_mut();
        qp.clear();
        for (k, v) in kept_pairs {
            qp.append_pair(&k, &v);
        }
    }
    Ok(canonical.to_string())
}

enum ShortHopResponse {
    Redirect(Option<String>),
    FinalStatus(StatusCode),
}

#[inline]
fn should_fallback_short_link_to_get(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    )
}

async fn expand_short_soundcloud_url_with<F, Fut>(
    initial: url::Url,
    mut fetch_hop: F,
) -> Result<url::Url, String>
where
    F: FnMut(url::Url) -> Fut,
    Fut: std::future::Future<Output = Result<ShortHopResponse, String>>,
{
    let mut current = initial;
    for _ in 0..MAX_SHORT_URL_HOPS {
        if current.host_str() != Some("on.soundcloud.com") {
            return Ok(current);
        }
        match fetch_hop(current.clone()).await? {
            ShortHopResponse::Redirect(Some(location)) => {
                current = resolve_short_link_hop(&current, &location)?;
                if current.host_str() != Some("on.soundcloud.com") {
                    return Ok(current);
                }
            }
            ShortHopResponse::Redirect(None) => {
                return Err(
                    "Short SoundCloud link returned a redirect without a target".to_string(),
                );
            }
            ShortHopResponse::FinalStatus(status) => {
                return Err(format!(
                    "Short SoundCloud link could not be expanded (HTTP {})",
                    status.as_u16()
                ));
            }
        }
    }
    Err("Short SoundCloud link exceeded maximum redirect hops".to_string())
}

/// Normalizes text to Unicode NFC so Vietnamese combining diacritics render
/// cleanly on precomposed glyphs in `egui` without drifting off base letters.
pub fn normalize_nfc(raw: &str) -> String {
    raw.trim().nfc().collect()
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawUserDto {
    pub id: Option<u64>,
    pub urn: Option<String>,
    pub username: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawPublisherMetaDto {
    pub artist: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawTrackDto {
    pub id: u64,
    pub urn: Option<String>,
    pub title: Option<String>,
    pub duration: Option<u64>,
    pub full_duration: Option<u64>,
    pub artwork_url: Option<String>,
    pub permalink_url: Option<String>,
    pub track_authorization: Option<String>,
    pub created_at: Option<String>,
    pub display_date: Option<String>,
    pub genre: Option<String>,
    pub waveform_url: Option<String>,
    pub playback_count: Option<u64>,
    pub likes_count: Option<u64>,
    pub favoritings_count: Option<u64>,
    pub reposts_count: Option<u64>,
    pub comment_count: Option<u64>,
    pub policy: Option<String>,
    pub monetization_model: Option<String>,
    pub access: Option<String>,
    #[serde(default)]
    pub user_favorite: bool,
    pub publisher_metadata: Option<RawPublisherMetaDto>,
    pub user: Option<RawUserDto>,
}

#[derive(Debug, Deserialize)]
struct SearchTracksResponse {
    #[serde(default)]
    collection: Vec<RawTrackDto>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LikeItemDto {
    track: Option<RawTrackDto>,
}

#[derive(Debug, Deserialize)]
struct TrackLikesResponse {
    #[serde(default)]
    collection: Vec<LikeItemDto>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PagedTrackEntryDto {
    Wrapped { track: RawTrackDto },
    Direct(RawTrackDto),
}

impl PagedTrackEntryDto {
    fn into_raw(self) -> RawTrackDto {
        match self {
            Self::Wrapped { track } | Self::Direct(track) => track,
        }
    }
}

#[derive(Debug, Deserialize)]
struct PagedTrackPageResponse {
    #[serde(default)]
    collection: Vec<PagedTrackEntryDto>,
    #[serde(default)]
    page: usize,
    #[serde(default)]
    has_more: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PagedPlaylistEntryDto {
    Wrapped { playlist: RawPlaylistDto },
    Direct(RawPlaylistDto),
}

impl PagedPlaylistEntryDto {
    fn into_raw(self) -> RawPlaylistDto {
        match self {
            Self::Wrapped { playlist } | Self::Direct(playlist) => playlist,
        }
    }
}

#[derive(Debug, Deserialize)]
struct PagedPlaylistPageResponse {
    #[serde(default)]
    collection: Vec<PagedPlaylistEntryDto>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawPlaylistDto {
    pub id: u64,
    pub title: Option<String>,
    pub artwork_url: Option<String>,
    pub track_count: Option<usize>,
    #[serde(default)]
    pub is_album: bool,
    pub user: Option<RawUserDto>,
    #[serde(default)]
    pub tracks: Vec<RawTrackDto>,
}

/// Returns `true` when a playlist or album still needs full track hydration via
/// `fetch_playlist_tracks` (SoundCloud list endpoints only inline full metadata
/// for the first ~5 tracks while reporting the true total in `track_count`).
pub fn playlist_needs_full_fetch(pl: &Playlist) -> bool {
    pl.tracks.is_empty() || pl.tracks.len() < pl.track_count
}

fn collect_playlist_hydration_plan(
    raw_tracks: Vec<RawTrackDto>,
) -> (Vec<u64>, HashMap<u64, Track>, Vec<u64>) {
    let ordered_ids: Vec<u64> = raw_tracks.iter().map(|t| t.id).collect();
    let mut by_id: HashMap<u64, Track> = HashMap::with_capacity(ordered_ids.len());
    let mut missing_seen: HashSet<u64> = HashSet::new();
    let mut missing_ids = Vec::new();

    for entry in raw_tracks {
        let id = entry.id;
        if let Some(track) = map_raw_track(entry, false) {
            by_id.insert(id, track);
        } else if missing_seen.insert(id) {
            missing_ids.push(id);
        }
    }

    (ordered_ids, by_id, missing_ids)
}

fn assemble_ordered_playlist_tracks(
    ordered_ids: Vec<u64>,
    by_id: &HashMap<u64, Track>,
) -> Vec<Track> {
    ordered_ids
        .into_iter()
        .filter_map(|id| by_id.get(&id).cloned())
        .collect()
}

#[derive(Debug, Deserialize)]
pub(crate) struct PlaylistsResponse {
    #[serde(default)]
    pub collection: Vec<RawPlaylistDto>,
}

/// Rewrites SoundCloud artwork URLs to `-t200x200.jpg` so thumbnails stay tiny (~10 KB).
/// Returns `Cow::Borrowed` when the URL is already compact (zero allocation on hot UI paths).
pub fn compact_artwork_url(url: Option<&str>) -> Option<Cow<'_, str>> {
    let raw = url?.trim();
    if raw.is_empty() {
        return None;
    }
    for size in [
        "-original.",
        "-t500x500.",
        "-crop.",
        "-large.",
        "-t300x300.",
    ] {
        if let Some(pos) = raw.find(size) {
            let mut out = String::with_capacity(raw.len() + 8);
            out.push_str(&raw[..pos]);
            out.push_str("-t200x200.");
            out.push_str(&raw[pos + size.len()..]);
            return Some(Cow::Owned(out));
        }
    }
    Some(Cow::Borrowed(raw))
}

pub(crate) fn map_raw_track(raw: RawTrackDto, force_liked: bool) -> Option<Track> {
    let title = normalize_nfc(raw.title.as_deref()?);
    if title.is_empty() {
        return None;
    }

    let publisher_artist = raw
        .publisher_metadata
        .as_ref()
        .and_then(|p| p.artist.as_deref())
        .map(normalize_nfc)
        .filter(|s| !s.is_empty());

    let uploader = raw
        .user
        .as_ref()
        .and_then(|u| u.username.as_deref())
        .map(normalize_nfc)
        .filter(|s| !s.is_empty());

    // Keep `uploader_name` ONLY when `publisher_metadata.artist` overrides `user.username`
    // with a different display name (multi-artist collabs / label uploads) OR when a single
    // uploader's own account name contains an explicit separator (e.g. `"Earth, Wind & Fire"`),
    // so ~99.9% of single-artist tracks incur 0 bytes of extra heap/JSON overhead.
    let (artist, uploader_name) = match (publisher_artist, uploader) {
        (Some(pub_art), Some(up)) => {
            let keep_up = (!crate::artist_names::artist_names_match(&pub_art, &up)
                || crate::artist_names::has_explicit_multi_artist_separator(&pub_art))
            .then_some(up);
            (pub_art, keep_up)
        }
        (Some(pub_art), None) => (pub_art, None),
        (None, Some(up)) => {
            let keep_up = crate::artist_names::has_explicit_multi_artist_separator(&up)
                .then(|| up.clone());
            (up, keep_up)
        }
        (None, None) => ("Unknown Artist".to_string(), None),
    };

    let artist_id = raw.user.as_ref().and_then(|u| u.id).or_else(|| {
        raw.user
            .as_ref()
            .and_then(|u| u.urn.as_deref())
            .and_then(|urn| urn.rsplit(':').next())
            .and_then(|s| s.parse::<u64>().ok())
    });
    let artist_urn = raw
        .user
        .as_ref()
        .and_then(|u| u.urn.clone())
        .or_else(|| artist_id.map(|id| format!("soundcloud:users:{id}")));
    let artist_avatar_url =
        compact_artwork_url(raw.user.as_ref().and_then(|u| u.avatar_url.as_deref()))
            .map(Cow::into_owned);

    let avatar = raw.user.as_ref().and_then(|u| u.avatar_url.as_deref());
    let artwork_url =
        compact_artwork_url(raw.artwork_url.as_deref().or(avatar)).map(Cow::into_owned);

    let duration_ms = raw
        .full_duration
        .filter(|&d| d > 0)
        .or(raw.duration)
        .unwrap_or(0);

    let is_go_plus = matches!(raw.policy.as_deref(), Some("SNIP"))
        || matches!(
            raw.monetization_model.as_deref(),
            Some("SUB_HIGH_TIER" | "SUB_MID_TIER")
        )
        || matches!(raw.access.as_deref(), Some("preview" | "blocked"));

    let created_at = raw
        .display_date
        .or(raw.created_at)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let genre = raw
        .genre
        .as_deref()
        .map(normalize_nfc)
        .filter(|s| !s.is_empty());

    let waveform_url = raw
        .waveform_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Some(Track {
        id: raw.id,
        urn: raw
            .urn
            .unwrap_or_else(|| format!("soundcloud:tracks:{}", raw.id)),
        title,
        artist,
        uploader_name,
        artist_id,
        artist_urn,
        artist_avatar_url,
        duration_ms,
        artwork_url,
        permalink_url: raw.permalink_url,
        track_authorization: raw.track_authorization,
        created_at,
        genre,
        waveform_url,
        playback_count: raw.playback_count.unwrap_or(0),
        likes_count: raw.likes_count.or(raw.favoritings_count).unwrap_or(0),
        reposts_count: raw.reposts_count.unwrap_or(0),
        comment_count: raw.comment_count.unwrap_or(0),
        is_go_plus,
        liked: force_liked || raw.user_favorite,
    })
}

pub(crate) fn map_playlists_from_dtos(items: Vec<(RawPlaylistDto, bool)>) -> Vec<Playlist> {
    let mut seen = HashSet::new();
    let mut playlists = Vec::new();
    for (raw, is_album) in items {
        if !seen.insert(raw.id) {
            continue;
        }
        let creator_id = raw.user.as_ref().and_then(|u| u.id);
        let creator = raw
            .user
            .as_ref()
            .and_then(|u| u.username.as_deref())
            .map(normalize_nfc)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Unknown".to_string());
        let first_art = raw
            .tracks
            .first()
            .and_then(|t| t.artwork_url.as_deref())
            .or_else(|| raw.user.as_ref().and_then(|u| u.avatar_url.as_deref()));
        let artwork_url =
            compact_artwork_url(raw.artwork_url.as_deref().or(first_art)).map(Cow::into_owned);
        let track_count = raw.track_count.unwrap_or(raw.tracks.len());
        let tracks: Vec<Track> = raw
            .tracks
            .into_iter()
            .filter_map(|t| map_raw_track(t, false))
            .collect();

        let pl_title = raw
            .title
            .as_deref()
            .map(normalize_nfc)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Untitled Playlist".to_string());

        playlists.push(Playlist {
            id: raw.id,
            title: pl_title,
            creator,
            creator_id,
            is_album: is_album || raw.is_album,
            artwork_url,
            track_count,
            tracks,
        });
    }
    playlists
}

pub const DIRECT_TOKEN_LIKE_BLOCKED_ERR: &str = "DIRECT_TOKEN_LIKE_BLOCKED";

impl SoundCloudClient {
    fn needs_hydration(track: &Track) -> bool {
        track.title.is_empty()
            || track.duration_ms == 0
            || (track.is_go_plus && track.duration_ms <= 30_500)
            || (29_500..=30_500).contains(&track.duration_ms)
    }

    fn apply_hydrated_track(target: &mut Track, hydrated: &Track) {
        if target.title.is_empty() && !hydrated.title.is_empty() {
            target.title = hydrated.title.clone();
        }
        if hydrated.duration_ms > target.duration_ms {
            target.duration_ms = hydrated.duration_ms;
        }
        let same_uploader = target.artist_id.is_none() || target.artist_id == hydrated.artist_id;
        if same_uploader
            && !hydrated.artist.is_empty()
            && (hydrated.artist != "Unknown Artist" || target.artist.is_empty())
        {
            target.artist = hydrated.artist.clone();
            if hydrated.uploader_name.is_some() || hydrated.artist_id.is_some() {
                target.uploader_name = hydrated.uploader_name.clone();
            }
        } else if same_uploader && target.uploader_name.is_none() && hydrated.uploader_name.is_some()
        {
            target.uploader_name = hydrated.uploader_name.clone();
        }
        if target.artist_id.is_none() {
            target.artist_id = hydrated.artist_id;
            target.artist_urn = hydrated.artist_urn.clone();
        }
        if target.artist_avatar_url.is_none() {
            target.artist_avatar_url = hydrated.artist_avatar_url.clone();
        }
        if target.artwork_url.is_none() {
            target.artwork_url = hydrated.artwork_url.clone();
        }
        if target.permalink_url.is_none() {
            target.permalink_url = hydrated.permalink_url.clone();
        }
        if target.track_authorization.is_none() {
            target.track_authorization = hydrated.track_authorization.clone();
        }
        if target.created_at.is_none() {
            target.created_at = hydrated.created_at.clone();
        }
        if target.genre.is_none() {
            target.genre = hydrated.genre.clone();
        }
        if target.waveform_url.is_none() {
            target.waveform_url = hydrated.waveform_url.clone();
        }
        target.playback_count = target.playback_count.max(hydrated.playback_count);
        target.likes_count = target.likes_count.max(hydrated.likes_count);
        target.reposts_count = target.reposts_count.max(hydrated.reposts_count);
        target.comment_count = target.comment_count.max(hydrated.comment_count);
        target.is_go_plus |= hydrated.is_go_plus;
        target.liked |= hydrated.liked;
    }

    async fn fetch_tracks_by_ids(&self, ids: &[u64]) -> HashMap<u64, Track> {
        let mut by_id: HashMap<u64, Track> = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(50) {
            let ids_csv = chunk
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let batch_url =
                format!("{SC_API_V2}/tracks?ids={ids_csv}&access=playable,preview,blocked");
            let hydrated_res = match self
                .api_request_json::<Vec<RawTrackDto>>(Method::GET, &batch_url)
                .await
            {
                Ok(items) => Ok(items),
                Err(_) => {
                    let fallback = format!("{SC_API_V2}/tracks?ids={ids_csv}");
                    self.api_request_json::<Vec<RawTrackDto>>(Method::GET, &fallback)
                        .await
                }
            };
            if let Ok(items) = hydrated_res {
                for raw in items {
                    let id = raw.id;
                    if let Some(track) = map_raw_track(raw, false) {
                        by_id.insert(id, track);
                    }
                }
            }
        }
        by_id
    }

    /// Enriches unhydrated OAuth catalog entries (which often report a 30s preview duration
    /// without `full_duration` or `publisher_metadata`) and stub playlist entries via
    /// SoundCloud `api-v2/tracks?ids=`.
    pub(crate) async fn hydrate_stub_or_preview_tracks(&self, tracks: &mut [Track]) {
        let mut seen = HashSet::new();
        let ids: Vec<u64> = tracks
            .iter()
            .filter(|t| Self::needs_hydration(t) && seen.insert(t.id))
            .map(|t| t.id)
            .collect();
        if ids.is_empty() {
            return;
        }

        let hydrated_map = self.fetch_tracks_by_ids(&ids).await;
        for t in tracks.iter_mut() {
            if let Some(h) = hydrated_map.get(&t.id) {
                Self::apply_hydrated_track(t, h);
            }
        }
    }

    pub async fn search_tracks(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<Track>, bool), String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok((Vec::new(), false));
        }
        let encoded_q = urlencoding::encode(trimmed);
        let url = format!(
            "{SC_API_V2}/search/tracks?q={encoded_q}&limit={limit}&offset={offset}&access=playable,preview,blocked&linked_partitioning=1"
        );
        let resp: SearchTracksResponse = self.api_request_json(Method::GET, &url).await?;
        let has_more = resp.next_href.is_some();
        let tracks = resp
            .collection
            .into_iter()
            .filter_map(|raw| map_raw_track(raw, false))
            .collect();
        Ok((tracks, has_more))
    }

    pub async fn fetch_likes(
        &self,
        user_id: u64,
        next_href: Option<&str>,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        if !self.has_direct_token().await && self.current_session_id().await.is_some() {
            let page = next_href
                .and_then(|h| h.strip_prefix("scnative_page:"))
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let path = format!("/me/likes/tracks?limit=50&page={page}");
            let resp: PagedTrackPageResponse =
                self.scnative_request_json(Method::GET, &path, None).await?;
            let mut tracks: Vec<Track> = resp
                .collection
                .into_iter()
                .filter_map(|item| map_raw_track(item.into_raw(), true))
                .collect();
            self.hydrate_stub_or_preview_tracks(&mut tracks).await;
            let next = resp
                .has_more
                .then(|| format!("scnative_page:{}", resp.page + 1));
            return Ok((tracks, next));
        }

        let url = match next_href {
            Some(next) if !next.is_empty() => next.to_string(),
            _ => format!(
                "{SC_API_V2}/users/{user_id}/track_likes?limit=50&access=playable,preview,blocked&linked_partitioning=1"
            ),
        };
        let resp: TrackLikesResponse = self.api_request_json(Method::GET, &url).await?;
        let tracks = resp
            .collection
            .into_iter()
            .filter_map(|item| item.track.and_then(|t| map_raw_track(t, true)))
            .collect();
        Ok((tracks, resp.next_href))
    }

    pub async fn set_track_liked(
        &self,
        user_id: u64,
        track_id: u64,
        liked: bool,
    ) -> Result<(), String> {
        if let Some(tok) = self.oauth_token_value().await {
            let url = format!("{SC_API_V2}/users/{user_id}/track_likes/{track_id}");
            let method = if liked { Method::PUT } else { Method::DELETE };
            match self.api_send_empty(method, &url).await {
                Ok(()) => return Ok(()),
                Err(v2_err) => {
                    // SoundCloud's api-v2 write routes can return 403 DataDome challenges for
                    // non-browser clients; fall back once to the documented Official API v1
                    // likes endpoint (which does not sit behind DataDome) before rolling back.
                    let official_url = format!(
                        "https://api.soundcloud.com/likes/tracks/soundcloud%3Atracks%3A{track_id}"
                    );
                    let official_method = if liked { Method::POST } else { Method::DELETE };
                    let mut req = self
                        .http
                        .request(official_method, &official_url)
                        .header(reqwest::header::ACCEPT, "application/json; charset=utf-8")
                        .body(Vec::new())
                        .timeout(std::time::Duration::from_secs(10));
                    if crate::api::is_trusted_soundcloud_auth_url(&official_url) {
                        req = req.header(reqwest::header::AUTHORIZATION, format!("OAuth {tok}"));
                    }
                    let official_ok = req.send().await.is_ok_and(|r| r.status().is_success());
                    if official_ok {
                        return Ok(());
                    }
                    if v2_err.contains("403") || v2_err.contains("401") {
                        return Err(DIRECT_TOKEN_LIKE_BLOCKED_ERR.to_string());
                    }
                    return Err(v2_err);
                }
            }
        }
        if self.current_session_id().await.is_some() {
            let path = format!("/likes/tracks/soundcloud%3Atracks%3A{track_id}");
            let method = if liked { Method::POST } else { Method::DELETE };
            return self.scnative_send_empty(method, &path).await;
        }
        Err("Sign in to like tracks".to_string())
    }

    pub async fn fetch_playlists(&self, user_id: u64) -> Result<Vec<Playlist>, String> {
        if !self.has_direct_token().await && self.current_session_id().await.is_some() {
            let (own, liked) = tokio::join!(
                self.scnative_request_json::<PagedPlaylistPageResponse>(
                    Method::GET,
                    "/me/playlists?limit=50&page=0",
                    None,
                ),
                self.scnative_request_json::<PagedPlaylistPageResponse>(
                    Method::GET,
                    "/me/likes/playlists?limit=50&page=0",
                    None,
                ),
            );
            match resolve_oauth_playlists_outcome(own, liked) {
                OAuthPlaylistsOutcome::Loaded(items) => {
                    let mut pls = map_playlists_from_dtos(items);
                    for pl in &mut pls {
                        if !pl.tracks.is_empty() && pl.tracks.len() <= 50 {
                            self.hydrate_stub_or_preview_tracks(&mut pl.tracks).await;
                        }
                    }
                    return Ok(pls);
                }
                OAuthPlaylistsOutcome::Unauthorized(err) => return Err(err),
                OAuthPlaylistsOutcome::FallbackPublic => {}
            }
        }

        let url = format!(
            "{SC_API_V2}/users/{user_id}/playlists/liked_and_owned?limit=50&linked_partitioning=1"
        );
        let resp = match self
            .api_request_json::<PlaylistsResponse>(Method::GET, &url)
            .await
        {
            Ok(r) => r,
            Err(_) => {
                let fallback = format!(
                    "{SC_API_V2}/users/{user_id}/playlists_without_albums?limit=50&linked_partitioning=1"
                );
                self.api_request_json(Method::GET, &fallback).await?
            }
        };

        Ok(map_playlists_from_dtos(
            resp.collection.into_iter().map(|p| (p, false)).collect(),
        ))
    }

    /// Loads a playlist/album and batch-hydrates SoundCloud stub tracks (`/tracks?ids=...`)
    /// because api-v2 only includes full metadata for the first ~5 tracks.
    pub async fn fetch_playlist_tracks(&self, playlist_id: u64) -> Result<Vec<Track>, String> {
        let url = format!(
            "{SC_API_V2}/playlists/{playlist_id}?representation=full&access=playable,preview,blocked"
        );
        let raw: RawPlaylistDto = match self.api_request_json(Method::GET, &url).await {
            Ok(dto) => dto,
            Err(_) => {
                let fallback = format!("{SC_API_V2}/playlists/{playlist_id}?representation=full");
                self.api_request_json(Method::GET, &fallback).await?
            }
        };

        let (ordered_ids, mut by_id, missing_ids) = collect_playlist_hydration_plan(raw.tracks);
        if !missing_ids.is_empty() {
            by_id.extend(self.fetch_tracks_by_ids(&missing_ids).await);
        }

        let mut tracks = assemble_ordered_playlist_tracks(ordered_ids, &by_id);
        if !tracks.is_empty() && tracks.len() <= 50 {
            self.hydrate_stub_or_preview_tracks(&mut tracks).await;
        }
        Ok(tracks)
    }

    /// Fetches SoundCloud Discover charts (`kind`: `"trending"` or `"top"`, `genre`: e.g. `"all-music"`, `"electronic"`, `"pop"`).
    /// Falls back to genre search if `/charts` is unavailable or returns empty.
    pub async fn fetch_discover_charts(
        &self,
        kind: &str,
        genre: &str,
        limit: usize,
    ) -> Result<Vec<Track>, String> {
        #[derive(Debug, Deserialize)]
        struct ChartEntryDto {
            track: Option<RawTrackDto>,
        }
        #[derive(Debug, Deserialize)]
        struct ChartsResponseDto {
            #[serde(default)]
            collection: Vec<ChartEntryDto>,
        }

        let genre_urn = format!("soundcloud:genres:{genre}");
        let url = format!(
            "{SC_API_V2}/charts?kind={}&genre={}&limit={}&linked_partitioning=1",
            urlencoding::encode(kind),
            urlencoding::encode(&genre_urn),
            limit.clamp(10, 50)
        );
        if let Ok(resp) = self.api_request_json::<ChartsResponseDto>(Method::GET, &url).await {
            let tracks: Vec<Track> = resp
                .collection
                .into_iter()
                .filter_map(|entry| entry.track.and_then(|t| map_raw_track(t, false)))
                .collect();
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }

        // Clean fallback via search if charts endpoint is region-restricted
        let fallback_query = match genre {
            "all-music" => "trending hits 2026",
            "hiphoprap" => "hip hop rap",
            "rbsoul" => "r&b soul",
            "danceedm" => "edm dance",
            "jazzblues" => "jazz lofi",
            other => other,
        };
        let (tracks, _) = self.search_tracks(fallback_query, limit, 0).await?;
        Ok(tracks)
    }

    /// Fetches curated/recommended SoundCloud playlists for the Discover tab
    /// (uses `/mixed-selections` for "all-music" and `/search/playlists` for genres/fallback).
    pub async fn fetch_discover_playlists(
        &self,
        genre: &str,
        limit: usize,
    ) -> Result<Vec<Playlist>, String> {
        let mut collected: Vec<(RawPlaylistDto, bool)> = Vec::new();

        if genre == "all-music" {
            let url = format!("{SC_API_V2}/mixed-selections?limit=10");
            if let Ok(val) = self.api_request_json::<serde_json::Value>(Method::GET, &url).await {
                if let Some(shelves) = val.get("collection").and_then(|v| v.as_array()) {
                    for shelf in shelves {
                        if let Some(items) = shelf
                            .get("items")
                            .and_then(|i| i.get("collection"))
                            .and_then(|c| c.as_array())
                        {
                            for item in items {
                                // Only standard numeric playlists can be hydrated via /playlists/{id}
                                if item.get("id").and_then(|v| v.as_u64()).is_some() {
                                    if let Ok(dto) = serde_json::from_value::<RawPlaylistDto>(item.clone()) {
                                        if dto.track_count.unwrap_or(dto.tracks.len()) >= 3 {
                                            collected.push((dto, false));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if collected.len() < 6 {
            let q = match genre {
                "all-music" => "chill mix discover hits",
                "hiphoprap" => "hip hop rap mix",
                "rbsoul" => "r&b soul chill",
                "danceedm" => "edm dance festival mix",
                "jazzblues" => "jazz lofi chill",
                "ambient" => "lofi ambient study chill",
                other => other,
            };
            let search_url = format!(
                "{SC_API_V2}/search/playlists?q={}&limit={}&linked_partitioning=1",
                urlencoding::encode(q),
                limit.clamp(6, 20)
            );
            if let Ok(resp) = self.api_request_json::<PlaylistsResponse>(Method::GET, &search_url).await {
                for dto in resp.collection {
                    if dto.track_count.unwrap_or(dto.tracks.len()) >= 3 {
                        collected.push((dto, false));
                    }
                }
            }
        }

        let mut playlists = map_playlists_from_dtos(collected);
        playlists.truncate(limit.clamp(6, 16));
        Ok(playlists)
    }

    /// Fetches SoundCloud Related Tracks ("Track Radio" / "Up Next" suggestions) for a track.
    pub async fn fetch_related_tracks(
        &self,
        track_id: u64,
        limit: usize,
    ) -> Result<Vec<Track>, String> {
        let url = format!(
            "{SC_API_V2}/tracks/{track_id}/related?limit={}&access=playable,preview,blocked",
            limit.clamp(10, 40)
        );
        let resp: SearchTracksResponse = self.api_request_json(Method::GET, &url).await?;
        let tracks: Vec<Track> = resp
            .collection
            .into_iter()
            .filter_map(|t| map_raw_track(t, false))
            .filter(|t| t.id != track_id)
            .collect();
        Ok(tracks)
    }

    /// Expands an `https://on.soundcloud.com/...` short link using the shared neutral
    /// `no_redirect_http` client (zero `Authorization` header, zero response body reads,
    /// strict host allowlist, max 4 hops, 10s total deadline).
    async fn expand_short_soundcloud_url(&self, initial: url::Url) -> Result<url::Url, String> {
        let client = self.no_redirect_http_ref();
        tokio::time::timeout(
            SHORT_URL_EXPAND_TIMEOUT,
            expand_short_soundcloud_url_with(initial, |hop_url| async move {
                let mut resp = client
                    .request(Method::HEAD, hop_url.as_str())
                    .send()
                    .await
                    .map_err(|e| format!("Failed to expand short SoundCloud link: {e}"))?;
                if should_fallback_short_link_to_get(resp.status()) {
                    drop(resp);
                    resp = client
                        .request(Method::GET, hop_url.as_str())
                        .header(RANGE, "bytes=0-0")
                        .send()
                        .await
                        .map_err(|e| format!("Failed to expand short SoundCloud link: {e}"))?;
                }
                let status = resp.status();
                if status.is_redirection() {
                    let loc = resp
                        .headers()
                        .get(LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    drop(resp);
                    Ok(ShortHopResponse::Redirect(loc))
                } else {
                    drop(resp);
                    Ok(ShortHopResponse::FinalStatus(status))
                }
            }),
        )
        .await
        .map_err(|_| "Timed out expanding short SoundCloud link".to_string())?
    }

    /// Resolves any validated HTTPS SoundCloud link (including `on.soundcloud.com` short links,
    /// `m.soundcloud.com` mobile links, tracks, playlists/albums, or artist profiles) into native
    /// domain structs via `api-v2/resolve`.
    pub async fn resolve_soundcloud_url(
        &self,
        raw_url: &str,
    ) -> Result<ResolvedSoundCloudUrl, String> {
        let extracted = extract_soundcloud_url(raw_url)
            .ok_or_else(|| "Not a supported https://soundcloud.com URL".to_string())?;
        let parsed = parse_validated_soundcloud_url(&extracted, MAX_SOUNDCLOUD_URL_LEN)?;
        let resolved_url = if parsed.host_str() == Some("on.soundcloud.com") {
            self.expand_short_soundcloud_url(parsed).await?
        } else {
            parsed
        };
        let canonical = normalize_canonical_soundcloud_url(&resolved_url)?;
        let endpoint = format!(
            "{SC_API_V2}/resolve?url={}",
            urlencoding::encode(&canonical)
        );
        let val: serde_json::Value = self.api_request_json(Method::GET, &endpoint).await?;
        let kind = val.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "track" => {
                let dto: RawTrackDto = serde_json::from_value(val)
                    .map_err(|e| format!("Failed to parse resolved track: {e}"))?;
                map_raw_track(dto, false)
                    .map(ResolvedSoundCloudUrl::Track)
                    .ok_or_else(|| "Resolved track is unavailable".to_string())
            }
            "playlist" => {
                let dto: RawPlaylistDto = serde_json::from_value(val)
                    .map_err(|e| format!("Failed to parse resolved playlist: {e}"))?;
                let is_album = dto.is_album;
                let mut pls = map_playlists_from_dtos(vec![(dto, is_album)]);
                let Some(mut pl) = pls.pop() else {
                    return Err("Resolved playlist is empty".to_string());
                };
                if playlist_needs_full_fetch(&pl) {
                    if let Ok(full_tracks) = self.fetch_playlist_tracks(pl.id).await {
                        if !full_tracks.is_empty() {
                            pl.track_count = full_tracks.len();
                            pl.tracks = full_tracks;
                        }
                    }
                }
                Ok(ResolvedSoundCloudUrl::Playlist(pl))
            }
            "user" => {
                let dto: FullUserDto = serde_json::from_value(val)
                    .map_err(|e| format!("Failed to parse resolved artist profile: {e}"))?;
                Ok(ResolvedSoundCloudUrl::User(map_user_profile(dto, false)))
            }
            other => Err(format!("Unsupported SoundCloud link type: {other}")),
        }
    }
}

#[derive(Debug)]
enum OAuthPlaylistsOutcome {
    Loaded(Vec<(RawPlaylistDto, bool)>),
    Unauthorized(String),
    FallbackPublic,
}

fn resolve_oauth_playlists_outcome(
    own: Result<PagedPlaylistPageResponse, String>,
    liked: Result<PagedPlaylistPageResponse, String>,
) -> OAuthPlaylistsOutcome {
    if own.is_ok() || liked.is_ok() {
        let mut items = Vec::new();
        if let Ok(r) = own {
            items.extend(r.collection.into_iter().map(|p| (p.into_raw(), false)));
        }
        if let Ok(r) = liked {
            items.extend(r.collection.into_iter().map(|p| (p.into_raw(), false)));
        }
        return OAuthPlaylistsOutcome::Loaded(items);
    }
    for err in [own.err(), liked.err()].into_iter().flatten() {
        if crate::api::auth::is_unauthorized_auth_error(&err) {
            return OAuthPlaylistsOutcome::Unauthorized(err);
        }
    }
    OAuthPlaylistsOutcome::FallbackPublic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_artwork_url_rewrites_large_variants_to_200px() {
        assert_eq!(
            compact_artwork_url(Some("https://i1.sndcdn.com/artworks-0001-t500x500.jpg"))
                .as_deref(),
            Some("https://i1.sndcdn.com/artworks-0001-t200x200.jpg")
        );
        assert_eq!(
            compact_artwork_url(Some("https://i1.sndcdn.com/avatars-0001-large.png")).as_deref(),
            Some("https://i1.sndcdn.com/avatars-0001-t200x200.png")
        );
        // Already-compact URLs borrow without allocating.
        assert!(matches!(
            compact_artwork_url(Some("https://i1.sndcdn.com/artworks-0001-t200x200.jpg")),
            Some(Cow::Borrowed("https://i1.sndcdn.com/artworks-0001-t200x200.jpg"))
        ));
        assert_eq!(compact_artwork_url(Some("")), None);
    }

    #[test]
    fn normalize_nfc_composes_vietnamese_diacritics() {
        let nfd = "  Gỡ choa\u{0301}ng ca\u{0301} đâ\u{0300}u - NGHE\u{0300}O THÌ  ";
        assert_eq!(normalize_nfc(nfd), "Gỡ choáng cá đầu - NGHÈO THÌ");
    }

    #[test]
    fn paged_oauth_dtos_deserialize_direct_and_wrapped_entries() {
        let tracks_json = r#"{
            "collection": [
                {"id": 1, "title": "Direct Track"},
                {"created_at": "2026-01-01", "track": {"id": 2, "title": "Wrapped Track"}}
            ],
            "page": 0,
            "has_more": true
        }"#;
        let parsed_tracks: PagedTrackPageResponse =
            serde_json::from_str(tracks_json).expect("paged tracks");
        assert_eq!(parsed_tracks.collection.len(), 2);
        let mut items = parsed_tracks.collection.into_iter();
        assert_eq!(items.next().unwrap().into_raw().id, 1);
        assert_eq!(items.next().unwrap().into_raw().id, 2);

        let pls_json = r#"{
            "collection": [
                {"id": 10, "title": "Direct Playlist"},
                {"created_at": "2026-01-01", "playlist": {"id": 20, "title": "Wrapped Playlist"}}
            ]
        }"#;
        let parsed_pls: PagedPlaylistPageResponse =
            serde_json::from_str(pls_json).expect("paged playlists");
        assert_eq!(parsed_pls.collection.len(), 2);
    }

    #[test]
    fn oauth_preview_and_blocked_access_flags_mark_track_as_go_plus() {
        let preview_dto: RawTrackDto = serde_json::from_str(
            r#"{"id": 91, "title": "Go+ Song", "duration": 30000, "access": "preview"}"#,
        )
        .expect("preview track");
        let blocked_dto: RawTrackDto = serde_json::from_str(
            r#"{"id": 92, "title": "Blocked Song", "duration": 30000, "access": "blocked"}"#,
        )
        .expect("blocked track");

        assert!(map_raw_track(preview_dto, false).unwrap().is_go_plus);
        assert!(map_raw_track(blocked_dto, false).unwrap().is_go_plus);
    }

    #[test]
    fn maps_display_date_or_created_at_onto_track() {
        let with_display: RawTrackDto = serde_json::from_str(
            r#"{"id": 101, "title": "Dated", "created_at": "2020-01-01T00:00:00Z", "display_date": "2023-06-15T12:00:00Z"}"#,
        )
        .expect("track dto");
        assert_eq!(
            map_raw_track(with_display, false)
                .unwrap()
                .created_at
                .as_deref(),
            Some("2023-06-15T12:00:00Z")
        );

        let with_created: RawTrackDto = serde_json::from_str(
            r#"{"id": 102, "title": "Legacy", "created_at": "2019/05/12 18:30:00 +0000"}"#,
        )
        .expect("legacy dto");
        assert_eq!(
            map_raw_track(with_created, false)
                .unwrap()
                .created_at
                .as_deref(),
            Some("2019/05/12 18:30:00 +0000")
        );
    }

    #[test]
    fn soundcloud_url_validator_allows_https_sc_and_blocks_ssrf_targets() {
        assert!(is_soundcloud_url("https://soundcloud.com/artist/track-name"));
        assert!(is_soundcloud_url("https://www.soundcloud.com/artist/sets/mix"));
        assert!(is_soundcloud_url("https://m.soundcloud.com/artist/track-name"));
        assert!(is_soundcloud_url("https://on.soundcloud.com/4StF4uUVwjwwJevg7E"));
        assert!(!is_soundcloud_url("http://soundcloud.com/artist/track"));
        assert!(!is_soundcloud_url("https://evil.com/soundcloud.com/a"));
        assert!(!is_soundcloud_url("https://127.0.0.1/tracks/1"));
        assert!(!is_soundcloud_url("https://soundcloud.com:8443/artist/track"));
        assert!(!is_soundcloud_url("https://user@soundcloud.com/artist/track"));
        assert!(!is_soundcloud_url("https://soundcloud.com/artist/../secret"));
        assert!(!is_soundcloud_url("https://soundcloud.com/artist/%2e%2e/secret"));
        assert!(!is_soundcloud_url("not a url"));
        // Tracking queries or fragments containing `..` must not be falsely rejected.
        assert!(is_soundcloud_url(
            "https://soundcloud.com/artist/track?utm_campaign=release..2026#part..2"
        ));
        assert!(is_soundcloud_url(
            "https://on.soundcloud.com/4StF4uUVwjwwJevg7E?si=a..b"
        ));
    }

    #[test]
    fn extract_soundcloud_url_handles_mobile_share_text_and_blocks_spoofs() {
        let share = "Listen to Give It To Me - MeHawak remix by Nguyễn Phúc on #SoundCloud\nhttps://on.soundcloud.com/4StF4uUVwjwwJevg7E";
        assert_eq!(
            extract_soundcloud_url(share).as_deref(),
            Some("https://on.soundcloud.com/4StF4uUVwjwwJevg7E")
        );
        assert_eq!(
            extract_soundcloud_url("Check this out (https://m.soundcloud.com/artist/song?si=abc).").as_deref(),
            Some("https://m.soundcloud.com/artist/song?si=abc")
        );
        assert_eq!(
            extract_soundcloud_url("Nghe thử:https://soundcloud.com/artist/song!").as_deref(),
            Some("https://soundcloud.com/artist/song")
        );
        assert_eq!(
            extract_soundcloud_url("  HTTPS://ON.SOUNDCLOUD.COM/4StF4uUVwjwwJevg7E  ").as_deref(),
            Some("HTTPS://ON.SOUNDCLOUD.COM/4StF4uUVwjwwJevg7E")
        );
        // Ordinary searches and unsafe / spoofed links must return None.
        assert_eq!(extract_soundcloud_url("soundcloud top 50 remix"), None);
        assert_eq!(extract_soundcloud_url("http://on.soundcloud.com/abc123"), None);
        assert_eq!(
            extract_soundcloud_url("https://evil.com/?next=https://soundcloud.com/artist/track"),
            None
        );
        assert_eq!(
            extract_soundcloud_url("prefix=https://soundcloud.com/artist/track"),
            None
        );
        assert_eq!(
            extract_soundcloud_url("https://soundcloud.com/artist/track,https://evil.com/x"),
            None
        );
        let huge = format!("{} https://on.soundcloud.com/abc", "a".repeat(MAX_EXTRACT_INPUT_LEN));
        assert_eq!(extract_soundcloud_url(&huge), None);
    }

    #[test]
    fn canonical_soundcloud_url_strips_tracking_and_preserves_secret_token() {
        let mobile = parse_validated_soundcloud_url(
            "https://m.soundcloud.com/artist/private-track?ref=clipboard&p=i&c=0&si=xyz&utm_source=ios&secret_token=s-AbC12&in=artist/sets/mix#t=0:30",
            MAX_SOUNDCLOUD_URL_LEN,
        )
        .unwrap();
        let canonical = normalize_canonical_soundcloud_url(&mobile).unwrap();
        assert_eq!(
            canonical,
            "https://soundcloud.com/artist/private-track?secret_token=s-AbC12&in=artist%2Fsets%2Fmix"
        );

        let www = parse_validated_soundcloud_url(
            "https://www.soundcloud.com/artist/track/s-PathToken?utm_medium=text&si=123",
            MAX_SOUNDCLOUD_URL_LEN,
        )
        .unwrap();
        assert_eq!(
            normalize_canonical_soundcloud_url(&www).unwrap(),
            "https://soundcloud.com/artist/track/s-PathToken"
        );

        let short = parse_validated_soundcloud_url(
            "https://on.soundcloud.com/4StF4uUVwjwwJevg7E",
            MAX_SOUNDCLOUD_URL_LEN,
        )
        .unwrap();
        assert!(normalize_canonical_soundcloud_url(&short).is_err());
    }

    #[test]
    fn resolve_short_link_hop_enforces_strict_ssrf_and_traversal_guards() {
        let base = url::Url::parse("https://on.soundcloud.com/4StF4uUVwjwwJevg7E").unwrap();
        let ok_abs = resolve_short_link_hop(
            &base,
            "https://soundcloud.com/artist/track?utm_source=clipboard&si=abc",
        )
        .unwrap();
        assert_eq!(ok_abs.host_str(), Some("soundcloud.com"));

        let ok_rel = resolve_short_link_hop(&base, "/nextHop123").unwrap();
        assert_eq!(ok_rel.as_str(), "https://on.soundcloud.com/nextHop123");

        let ok_scheme_rel = resolve_short_link_hop(&base, "//m.soundcloud.com/artist/track").unwrap();
        assert_eq!(ok_scheme_rel.as_str(), "https://m.soundcloud.com/artist/track");

        let ok_query_dots = resolve_short_link_hop(
            &base,
            "https://soundcloud.com/artist/track?utm_campaign=release..2026#ref..1",
        )
        .unwrap();
        assert_eq!(
            normalize_canonical_soundcloud_url(&ok_query_dots).unwrap(),
            "https://soundcloud.com/artist/track"
        );

        for blocked in [
            "https://evil.com/artist/track",
            "//evil.com/artist/track",
            "http://soundcloud.com/artist/track",
            "https://127.0.0.1/artist/track",
            "https://soundcloud.com:8443/artist/track",
            "https://user:pass@soundcloud.com/artist/track",
            "https://soundcloud.com/artist/../admin",
            "https://soundcloud.com/artist/%2E%2e/admin",
            "javascript:alert(1)",
            "",
        ] {
            assert!(
                resolve_short_link_hop(&base, blocked).is_err(),
                "expected redirect target to be blocked: {blocked}"
            );
        }
    }

    #[tokio::test]
    async fn expand_short_soundcloud_url_handles_hops_limits_and_ssrf_blocks() {
        let start = url::Url::parse("https://on.soundcloud.com/4StF4uUVwjwwJevg7E").unwrap();

        // 2-hop chain ending on mobile host canonicalizes cleanly.
        let mut hops = 0usize;
        let expanded = expand_short_soundcloud_url_with(start.clone(), |u| {
            hops += 1;
            let step = hops;
            async move {
                match step {
                    1 => {
                        assert_eq!(u.as_str(), "https://on.soundcloud.com/4StF4uUVwjwwJevg7E");
                        Ok(ShortHopResponse::Redirect(Some("/hop2".to_string())))
                    }
                    2 => {
                        assert_eq!(u.as_str(), "https://on.soundcloud.com/hop2");
                        Ok(ShortHopResponse::Redirect(Some(
                            "https://m.soundcloud.com/artist/song?si=deadbeef&secret_token=s-999"
                                .to_string(),
                        )))
                    }
                    _ => unreachable!("should stop once off on.soundcloud.com"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(hops, 2);
        assert_eq!(
            normalize_canonical_soundcloud_url(&expanded).unwrap(),
            "https://soundcloud.com/artist/song?secret_token=s-999"
        );

        // Redirect loop exceeding MAX_SHORT_URL_HOPS must fail cleanly.
        let mut loop_calls = 0usize;
        let err = expand_short_soundcloud_url_with(start.clone(), |_| {
            loop_calls += 1;
            async move {
                Ok(ShortHopResponse::Redirect(Some(
                    "https://on.soundcloud.com/loop".to_string(),
                )))
            }
        })
        .await
        .unwrap_err();
        assert_eq!(loop_calls, MAX_SHORT_URL_HOPS);
        assert!(err.contains("maximum redirect hops"));

        // Redirect outside SoundCloud aborts immediately on hop 1 without following.
        let mut evil_calls = 0usize;
        let evil_err = expand_short_soundcloud_url_with(start.clone(), |_| {
            evil_calls += 1;
            async move {
                Ok(ShortHopResponse::Redirect(Some(
                    "https://169.254.169.254/latest/meta-data/".to_string(),
                )))
            }
        })
        .await
        .unwrap_err();
        assert_eq!(evil_calls, 1);
        assert!(evil_err.contains("outside SoundCloud"));

        // Non-redirect status or missing Location fails cleanly.
        let missing_loc = expand_short_soundcloud_url_with(start.clone(), |_| async {
            Ok(ShortHopResponse::Redirect(None))
        })
        .await
        .unwrap_err();
        assert!(missing_loc.contains("without a target"));

        let not_found = expand_short_soundcloud_url_with(start, |_| async {
            Ok(ShortHopResponse::FinalStatus(StatusCode::NOT_FOUND))
        })
        .await
        .unwrap_err();
        assert!(not_found.contains("HTTP 404"));

        assert!(should_fallback_short_link_to_get(StatusCode::METHOD_NOT_ALLOWED));
        assert!(should_fallback_short_link_to_get(StatusCode::NOT_IMPLEMENTED));
        assert!(!should_fallback_short_link_to_get(StatusCode::FOUND));
        assert!(!should_fallback_short_link_to_get(StatusCode::NOT_FOUND));
    }

    #[test]
    fn oauth_empty_playlists_do_not_fall_back_to_anonymous_api() {
        let empty = || PagedPlaylistPageResponse {
            collection: Vec::new(),
        };
        match resolve_oauth_playlists_outcome(Ok(empty()), Ok(empty())) {
            OAuthPlaylistsOutcome::Loaded(items) => assert!(items.is_empty()),
            _ => panic!("expected Loaded(empty)"),
        }

        match resolve_oauth_playlists_outcome(
            Err("HTTP 401 Unauthorized".to_string()),
            Err("HTTP 401 Unauthorized".to_string()),
        ) {
            OAuthPlaylistsOutcome::Unauthorized(e) => assert!(e.contains("401")),
            _ => panic!("expected Unauthorized"),
        }

        match resolve_oauth_playlists_outcome(
            Err("Network error: timeout".to_string()),
            Err("HTTP 502 Bad Gateway".to_string()),
        ) {
            OAuthPlaylistsOutcome::FallbackPublic => {}
            _ => panic!("expected FallbackPublic"),
        }
    }

    #[test]
    fn album_with_five_inline_tracks_and_stubs_requires_full_fetch_and_preserves_order() {
        let json = r#"{
            "id": 999,
            "title": "Full Studio Album",
            "is_album": true,
            "track_count": 8,
            "tracks": [
                {"id": 1, "title": "Intro", "duration": 90000},
                {"id": 2, "title": "Track 2", "duration": 180000},
                {"id": 3, "title": "Track 3", "duration": 200000},
                {"id": 4, "title": "Track 4", "duration": 210000},
                {"id": 5, "title": "Track 5", "duration": 195000},
                {"id": 6},
                {"id": 7},
                {"id": 8},
                {"id": 6}
            ]
        }"#;
        let dto: RawPlaylistDto = serde_json::from_str(json).expect("album dto");
        let pls = map_playlists_from_dtos(vec![(dto, false)]);
        assert_eq!(pls.len(), 1);
        let album = &pls[0];
        assert!(album.is_album, "is_album flag from DTO must be preserved");
        assert_eq!(album.track_count, 8);
        assert_eq!(album.tracks.len(), 5, "only 5 inline tracks have titles");
        assert!(
            playlist_needs_full_fetch(album),
            "5 inline preview tracks out of 8 must trigger full album hydration"
        );

        let dto2: RawPlaylistDto = serde_json::from_str(json).expect("album dto 2");
        let (ordered_ids, mut by_id, missing_ids) = collect_playlist_hydration_plan(dto2.tracks);
        assert_eq!(missing_ids, vec![6, 7, 8], "duplicate stub IDs deduplicated");
        for id in [6u64, 7, 8] {
            let hydrated: RawTrackDto = serde_json::from_str(&format!(
                r#"{{"id": {id}, "title": "Track {id}", "duration": 180000}}"#
            ))
            .unwrap();
            by_id.insert(id, map_raw_track(hydrated, false).unwrap());
        }
        let assembled = assemble_ordered_playlist_tracks(ordered_ids, &by_id);
        let ids: Vec<u64> = assembled.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7, 8, 6]);

        let mut complete = album.clone();
        complete.tracks = assembled;
        complete.track_count = complete.tracks.len();
        assert!(!playlist_needs_full_fetch(&complete));
    }

    #[test]
    fn apply_hydrated_track_populates_stub_title_and_wave_metadata() {
        let mut stub = Track {
            id: 2450704560,
            urn: "soundcloud:tracks:2450704560".to_string(),
            ..Default::default()
        };
        assert!(SoundCloudClient::needs_hydration(&stub));

        let hydrated = Track {
            id: 2450704560,
            urn: "soundcloud:tracks:2450704560".to_string(),
            title: "Hydrated System Track".to_string(),
            artist: "Producer X".to_string(),
            artist_id: Some(77),
            artist_urn: Some("soundcloud:users:77".to_string()),
            duration_ms: 192_000,
            artwork_url: Some("https://i1.sndcdn.com/artworks-x-t200x200.jpg".to_string()),
            genre: Some("Electronic".to_string()),
            waveform_url: Some("https://wave.sndcdn.com/abc_m.json".to_string()),
            playback_count: 12_345,
            likes_count: 456,
            reposts_count: 78,
            comment_count: 9,
            ..Default::default()
        };
        SoundCloudClient::apply_hydrated_track(&mut stub, &hydrated);

        assert_eq!(stub.title, "Hydrated System Track");
        assert_eq!(stub.artist, "Producer X");
        assert_eq!(stub.duration_ms, 192_000);
        assert_eq!(stub.genre.as_deref(), Some("Electronic"));
        assert_eq!(
            stub.waveform_url.as_deref(),
            Some("https://wave.sndcdn.com/abc_m.json")
        );
        assert_eq!(stub.playback_count, 12_345);
        assert_eq!(stub.likes_count, 456);
        assert!(!SoundCloudClient::needs_hydration(&stub));
    }

    #[test]
    fn map_raw_track_reads_favoritings_count_and_prefers_likes_count() {
        let official_raw: RawTrackDto = serde_json::from_str(
            r#"{"id": 101, "title": "Official Track", "duration": 120000, "favoritings_count": 321}"#,
        )
        .unwrap();
        let official_track = map_raw_track(official_raw, false).unwrap();
        assert_eq!(official_track.likes_count, 321);

        let hybrid_raw: RawTrackDto = serde_json::from_str(
            r#"{"id": 102, "title": "Hybrid Track", "duration": 120000, "likes_count": 456, "favoritings_count": 321}"#,
        )
        .unwrap();
        let hybrid_track = map_raw_track(hybrid_raw, false).unwrap();
        assert_eq!(hybrid_track.likes_count, 456);
    }
}
