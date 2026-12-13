// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! SoundCloud artist / user search, public profile metadata, uploads, playlists, likes, and follow actions.

use reqwest::Method;
use serde::Deserialize;

use crate::api::catalog::{
    map_playlists_from_dtos, map_raw_track, normalize_nfc, PlaylistsResponse, RawPlaylistDto,
    RawTrackDto,
};
use crate::api::{SoundCloudClient, SC_API_V2};
use crate::models::{Playlist, Track, UserProfile};

#[derive(Debug, Deserialize)]
struct VisualEntryDto {
    visual_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VisualsWrapperDto {
    #[serde(default)]
    visuals: Vec<VisualEntryDto>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FullUserDto {
    pub id: u64,
    pub urn: Option<String>,
    pub username: Option<String>,
    pub full_name: Option<String>,
    pub description: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    pub avatar_url: Option<String>,
    pub permalink_url: Option<String>,
    pub followers_count: Option<u64>,
    pub followings_count: Option<u64>,
    pub track_count: Option<u64>,
    pub playlist_count: Option<u64>,
    pub likes_count: Option<u64>,
    pub public_favorites_count: Option<u64>,
    #[serde(default)]
    pub verified: bool,
    visuals: Option<VisualsWrapperDto>,
}

#[derive(Debug, Deserialize)]
struct SearchUsersResponse {
    #[serde(default)]
    collection: Vec<FullUserDto>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserTracksResponse {
    #[serde(default)]
    collection: Vec<RawTrackDto>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserLikeItemDto {
    track: Option<RawTrackDto>,
}

#[derive(Debug, Deserialize)]
struct UserLikesResponse {
    #[serde(default)]
    collection: Vec<UserLikeItemDto>,
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserRepostItemDto {
    #[serde(rename = "type")]
    item_type: Option<String>,
    track: Option<RawTrackDto>,
}

#[derive(Debug, Deserialize)]
struct UserRepostsResponse {
    #[serde(default)]
    collection: Vec<UserRepostItemDto>,
    next_href: Option<String>,
}

fn parse_user_reposts_collection(items: Vec<UserRepostItemDto>) -> Vec<Track> {
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    let mut tracks = Vec::with_capacity(items.len());
    for item in items {
        if item
            .item_type
            .as_deref()
            .is_some_and(|kind| kind.contains("playlist"))
        {
            continue;
        }
        if let Some(track) = item.track.and_then(|t| map_raw_track(t, false)) {
            if seen.insert(track.id) {
                tracks.push(track);
            }
        }
    }
    tracks
}

fn highres_avatar_url(url: Option<&str>) -> Option<String> {
    let raw = url?.trim();
    if raw.is_empty() || raw.contains("default_avatar") {
        return None;
    }
    for size in ["-large.", "-t500x500.", "-crop.", "-t200x200."] {
        if let Some(pos) = raw.find(size) {
            let mut out = String::with_capacity(raw.len() + 8);
            out.push_str(&raw[..pos]);
            out.push_str("-t300x300.");
            out.push_str(&raw[pos + size.len()..]);
            return Some(out);
        }
    }
    Some(raw.to_string())
}

pub(crate) fn map_user_profile(dto: FullUserDto, is_following: bool) -> UserProfile {
    let username = dto
        .username
        .as_deref()
        .map(normalize_nfc)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("User {}", dto.id));
    let full_name = dto
        .full_name
        .as_deref()
        .map(normalize_nfc)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| username.clone());
    let banner_url = dto
        .visuals
        .as_ref()
        .and_then(|v| v.visuals.first())
        .and_then(|entry| entry.visual_url.clone())
        .filter(|s| !s.trim().is_empty());

    UserProfile {
        id: dto.id,
        urn: dto
            .urn
            .unwrap_or_else(|| format!("soundcloud:users:{}", dto.id)),
        username,
        full_name,
        description: dto
            .description
            .as_deref()
            .map(normalize_nfc)
            .filter(|s| !s.is_empty()),
        city: dto
            .city
            .as_deref()
            .map(normalize_nfc)
            .filter(|s| !s.is_empty()),
        country_code: dto
            .country_code
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty()),
        avatar_url: highres_avatar_url(dto.avatar_url.as_deref()),
        banner_url,
        permalink_url: dto.permalink_url,
        followers_count: dto.followers_count.unwrap_or(0),
        followings_count: dto.followings_count.unwrap_or(0),
        track_count: dto.track_count.unwrap_or(0),
        playlist_count: dto.playlist_count.unwrap_or(0),
        likes_count: dto.likes_count.or(dto.public_favorites_count).unwrap_or(0),
        verified: dto.verified,
        is_following,
    }
}

impl SoundCloudClient {
    pub async fn search_users(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<UserProfile>, bool), String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok((Vec::new(), false));
        }
        let encoded_q = urlencoding::encode(trimmed);
        let url = format!(
            "{SC_API_V2}/search/users?q={encoded_q}&limit={limit}&offset={offset}&linked_partitioning=1"
        );
        let resp: SearchUsersResponse = self.api_request_json(Method::GET, &url).await?;
        let has_more = resp.next_href.is_some();
        let users = resp
            .collection
            .into_iter()
            .map(|dto| map_user_profile(dto, false))
            .collect();
        Ok((users, has_more))
    }

    pub async fn fetch_user_profile(&self, user_id: u64) -> Result<UserProfile, String> {
        let url = format!("{SC_API_V2}/users/{user_id}");
        let dto: FullUserDto = self.api_request_json(Method::GET, &url).await?;
        let my_id = *self.user_id.read().await;
        let is_following = if let Some(my_id) = my_id {
            if my_id == user_id {
                false
            } else if self.has_direct_token().await {
                let f_url = format!("{SC_API_V2}/users/{my_id}/followings/{user_id}");
                self.api_send_empty(Method::GET, &f_url).await.is_ok()
            } else if self.current_session_id().await.is_some() {
                let f_path = format!(
                    "/users/soundcloud%3Ausers%3A{my_id}/followings/soundcloud%3Ausers%3A{user_id}"
                );
                self.scnative_request_json::<bool>(Method::GET, &f_path, None)
                    .await
                    .unwrap_or(false)
            } else {
                false
            }
        } else {
            false
        };
        Ok(map_user_profile(dto, is_following))
    }

    pub async fn fetch_user_top_tracks(&self, user_id: u64) -> Result<Vec<Track>, String> {
        let url = format!(
            "{SC_API_V2}/users/{user_id}/toptracks?limit=30&access=playable,preview,blocked"
        );
        let resp: UserTracksResponse = self.api_request_json(Method::GET, &url).await?;
        Ok(resp
            .collection
            .into_iter()
            .filter_map(|raw| map_raw_track(raw, false))
            .collect())
    }

    pub async fn fetch_user_tracks(
        &self,
        user_id: u64,
        next_href: Option<&str>,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        let url = match next_href {
            Some(next) if !next.is_empty() => next.to_string(),
            _ => format!(
                "{SC_API_V2}/users/{user_id}/tracks?limit=40&access=playable,preview,blocked&linked_partitioning=1"
            ),
        };
        let resp: UserTracksResponse = self.api_request_json(Method::GET, &url).await?;
        let tracks = resp
            .collection
            .into_iter()
            .filter_map(|raw| map_raw_track(raw, false))
            .collect();
        Ok((tracks, resp.next_href))
    }

    pub async fn fetch_user_playlists(&self, user_id: u64) -> Result<Vec<Playlist>, String> {
        let pl_url = format!(
            "{SC_API_V2}/users/{user_id}/playlists_without_albums?limit=30&linked_partitioning=1"
        );
        let alb_url = format!("{SC_API_V2}/users/{user_id}/albums?limit=20&linked_partitioning=1");

        let (pl_res, alb_res) = tokio::join!(
            self.api_request_json::<PlaylistsResponse>(Method::GET, &pl_url),
            self.api_request_json::<PlaylistsResponse>(Method::GET, &alb_url),
        );

        let mut combined: Vec<(RawPlaylistDto, bool)> = Vec::new();
        if let Ok(r) = pl_res {
            combined.extend(r.collection.into_iter().map(|p| (p, false)));
        }
        if let Ok(r) = alb_res {
            combined.extend(r.collection.into_iter().map(|p| (p, true)));
        }
        Ok(map_playlists_from_dtos(combined))
    }

    pub async fn fetch_user_likes(
        &self,
        user_id: u64,
        next_href: Option<&str>,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        let url = match next_href {
            Some(next) if !next.is_empty() => next.to_string(),
            _ => format!("{SC_API_V2}/users/{user_id}/track_likes?limit=40&access=playable,preview,blocked&linked_partitioning=1"),
        };
        let resp: UserLikesResponse = self.api_request_json(Method::GET, &url).await?;
        let tracks = resp
            .collection
            .into_iter()
            .filter_map(|item| item.track.and_then(|t| map_raw_track(t, false)))
            .collect();
        Ok((tracks, resp.next_href))
    }

    pub async fn fetch_user_reposts(
        &self,
        user_id: u64,
        next_href: Option<&str>,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        let url = match next_href {
            Some(next) if !next.is_empty() => next.to_string(),
            _ => format!(
                "{SC_API_V2}/stream/users/{user_id}/reposts?limit=40&access=playable,preview,blocked&linked_partitioning=1"
            ),
        };
        let resp: UserRepostsResponse = self.api_request_json(Method::GET, &url).await?;
        let tracks = parse_user_reposts_collection(resp.collection);
        Ok((tracks, resp.next_href))
    }

    pub async fn set_user_followed(
        &self,
        my_user_id: u64,
        target_user_id: u64,
        follow: bool,
    ) -> Result<(), String> {
        let method = if follow { Method::PUT } else { Method::DELETE };
        if self.has_direct_token().await {
            let url = format!("{SC_API_V2}/users/{my_user_id}/followings/{target_user_id}");
            return self.api_send_empty(method, &url).await;
        }
        if self.current_session_id().await.is_some() {
            let path = format!("/me/followings/soundcloud%3Ausers%3A{target_user_id}");
            return self.scnative_send_empty(method, &path).await;
        }
        Err("Sign in required to follow creators".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highres_avatar_upgrades_large_variant_to_300px() {
        assert_eq!(
            highres_avatar_url(Some("https://i1.sndcdn.com/avatars-001-large.jpg")).as_deref(),
            Some("https://i1.sndcdn.com/avatars-001-t300x300.jpg")
        );
        assert_eq!(
            highres_avatar_url(Some(
                "https://a1.sndcdn.com/images/default_avatar_large.png"
            )),
            None
        );
    }

    #[test]
    fn parses_user_reposts_filtering_playlists_and_deduplicating_tracks() {
        let raw = r#"{
            "collection": [
                {
                    "type": "track-repost",
                    "track": {
                        "id": 101,
                        "title": "Kixa",
                        "duration": 180000,
                        "user": { "id": 55, "username": "slikback" }
                    }
                },
                {
                    "type": "playlist-repost",
                    "playlist": { "id": 999, "title": "Some Set" }
                },
                {
                    "type": "track-repost",
                    "track": {
                        "id": 101,
                        "title": "Kixa Duplicate",
                        "duration": 180000,
                        "user": { "id": 55, "username": "slikback" }
                    }
                },
                {
                    "type": "track-repost",
                    "track": {
                        "id": 202,
                        "title": "Second Repost",
                        "duration": 210000,
                        "user": { "id": 77, "username": "other_artist" }
                    }
                }
            ],
            "next_href": "https://api-v2.soundcloud.com/stream/users/856062/reposts?offset=2"
        }"#;
        let parsed: UserRepostsResponse = serde_json::from_str(raw).expect("valid reposts JSON");
        let tracks = parse_user_reposts_collection(parsed.collection);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].id, 101);
        assert_eq!(tracks[0].artist, "slikback");
        assert_eq!(tracks[1].id, 202);
        assert!(parsed.next_href.is_some());
    }
}
