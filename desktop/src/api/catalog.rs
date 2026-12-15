// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::collections::{HashMap, HashSet};

use reqwest::Method;
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use crate::api::users::{map_user_profile, FullUserDto};
use crate::api::{SoundCloudClient, SC_API_V2};
use crate::models::{Playlist, Track, UserProfile};

/// Validated result returned when resolving a pasted SoundCloud URL.
#[derive(Debug, Clone)]
pub enum ResolvedSoundCloudUrl {
    Track(Track),
    Playlist(Playlist),
    User(UserProfile),
}

/// Strictly validates that `raw` is an HTTPS SoundCloud URL safe to pass to `/resolve`.
pub fn is_soundcloud_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    matches!(
        parsed.host_str(),
        Some(
            "soundcloud.com"
                | "www.soundcloud.com"
                | "m.soundcloud.com"
                | "on.soundcloud.com"
        )
    )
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
pub fn compact_artwork_url(url: Option<&str>) -> Option<String> {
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
            return Some(out);
        }
    }
    Some(raw.to_string())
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

    let artist = publisher_artist
        .or(uploader)
        .unwrap_or_else(|| "Unknown Artist".to_string());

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
        compact_artwork_url(raw.user.as_ref().and_then(|u| u.avatar_url.as_deref()));

    let avatar = raw.user.as_ref().and_then(|u| u.avatar_url.as_deref());
    let artwork_url = compact_artwork_url(raw.artwork_url.as_deref().or(avatar));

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
        let artwork_url = compact_artwork_url(raw.artwork_url.as_deref().or(first_art));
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
        if !hydrated.artist.is_empty()
            && (hydrated.artist != "Unknown Artist" || target.artist.is_empty())
        {
            target.artist = hydrated.artist.clone();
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

    /// Resolves any validated HTTPS SoundCloud link (track, playlist/album, or artist profile)
    /// into native domain structs via `api-v2/resolve`.
    pub async fn resolve_soundcloud_url(
        &self,
        raw_url: &str,
    ) -> Result<ResolvedSoundCloudUrl, String> {
        let trimmed = raw_url.trim();
        if !is_soundcloud_url(trimmed) {
            return Err("Not a supported https://soundcloud.com URL".to_string());
        }
        let endpoint = format!(
            "{SC_API_V2}/resolve?url={}",
            urlencoding::encode(trimmed)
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
        assert!(is_soundcloud_url("https://on.soundcloud.com/abc123"));
        assert!(!is_soundcloud_url("http://soundcloud.com/artist/track"));
        assert!(!is_soundcloud_url("https://evil.com/soundcloud.com/a"));
        assert!(!is_soundcloud_url("https://127.0.0.1/tracks/1"));
        assert!(!is_soundcloud_url("not a url"));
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
