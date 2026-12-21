// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Lightweight local library cache (`library_cache.json`) for signed-in accounts.
//!
//! Persists a bounded snapshot of liked tracks and SoundCloud playlists so reopening
//! MotlySCL restores the user's library instantaneously before background refresh
//! finishes (and stays resilient across brief offline/startup hiccups).
//! Always purged on explicit logout or when a different user signs in.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{
    read_file_to_string_bounded, write_atomic_private_opts, MAX_LARGE_JSON_BYTES,
};
use crate::models::{Playlist, Track, User};

pub const MAX_CACHED_LIKES: usize = 200;
pub const MAX_CACHED_PLAYLISTS: usize = 60;
pub const MAX_CACHED_TRACKS_PER_PLAYLIST: usize = 50;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CachedLibrary {
    pub user: Option<User>,
    #[serde(default)]
    pub likes_tracks: Vec<Track>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
}

pub fn library_cache_path(cfg_path: &Path) -> PathBuf {
    cfg_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("library_cache.json")
}

/// Loads the last cached signed-in library snapshot from `cache_path`, falling back
/// transparently to the legacy `<cfg_dir>/library_cache.json` location during upgrades.
pub fn load_library_cache_at(cache_path: &Path, legacy_cfg_path: &Path) -> Option<CachedLibrary> {
    let raw = read_file_to_string_bounded(cache_path, MAX_LARGE_JSON_BYTES)
        .or_else(|_| {
            let legacy = library_cache_path(legacy_cfg_path);
            if legacy != cache_path {
                read_file_to_string_bounded(&legacy, MAX_LARGE_JSON_BYTES)
            } else {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            }
        })
        .ok()?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut cached = serde_json::from_str::<CachedLibrary>(raw).ok()?;
    cached.likes_tracks.truncate(MAX_CACHED_LIKES);
    cached.playlists.truncate(MAX_CACHED_PLAYLISTS);
    for pl in &mut cached.playlists {
        pl.tracks.truncate(MAX_CACHED_TRACKS_PER_PLAYLIST);
    }
    Some(cached)
}

/// Loads the last cached signed-in library snapshot (if present and valid JSON).
#[allow(dead_code)]
pub fn load_library_cache(cfg_path: &Path) -> Option<CachedLibrary> {
    load_library_cache_at(&library_cache_path(cfg_path), cfg_path)
}

/// Atomically persists a bounded library snapshot to `cache_path`.
pub fn save_library_cache_refs_at(
    cache_path: &Path,
    user: Option<&User>,
    likes: &[Track],
    playlists: &[&Playlist],
) -> Result<(), String> {
    let likes_tracks = likes[..likes.len().min(MAX_CACHED_LIKES)].to_vec();
    let playlists = playlists
        .iter()
        .take(MAX_CACHED_PLAYLISTS)
        .map(|pl| {
            let mut copy = (*pl).clone();
            copy.tracks.truncate(MAX_CACHED_TRACKS_PER_PLAYLIST);
            copy
        })
        .collect();
    let payload = CachedLibrary {
        user: user.cloned(),
        likes_tracks,
        playlists,
    };
    let bytes = serde_json::to_vec(&payload)
        .map_err(|e| format!("Failed to serialize library cache: {e}"))?;
    write_atomic_private_opts(cache_path, &bytes, false, false)
}

/// Atomically persists a bounded library snapshot from borrowed playlist references,
/// avoiding redundant intermediate `Vec<Playlist>` clones and UI-blocking `sync_all`.
#[allow(dead_code)]
pub fn save_library_cache_refs(
    cfg_path: &Path,
    user: Option<&User>,
    likes: &[Track],
    playlists: &[&Playlist],
) -> Result<(), String> {
    save_library_cache_refs_at(&library_cache_path(cfg_path), user, likes, playlists)
}

/// Removes both the current and legacy local library cache files from disk (logout / reset).
pub fn clear_library_cache_at(cache_path: &Path, legacy_cfg_path: &Path) {
    let _ = fs::remove_file(cache_path);
    let legacy = library_cache_path(legacy_cfg_path);
    if legacy != cache_path {
        let _ = fs::remove_file(legacy);
    }
}

/// Removes the local library cache from disk (called on logout).
#[allow(dead_code)]
pub fn clear_library_cache(cfg_path: &Path) {
    let _ = fs::remove_file(library_cache_path(cfg_path));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn sample_track(id: u64) -> Track {
        Track {
            id,
            urn: format!("soundcloud:tracks:{id}"),
            title: format!("Song {id}"),
            artist: "Artist".to_string(),
            artist_id: Some(7),
            duration_ms: 180_000,
            artwork_url: Some("https://i1.sndcdn.com/artworks-1-t200x200.jpg".to_string()),
            created_at: Some("2025-01-01T00:00:00Z".to_string()),
            liked: true,
            ..Default::default()
        }
    }

    #[test]
    fn roundtrips_and_enforces_caps_and_clears_on_logout() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("motly_libcache_{}_{}", std::process::id(), seq));
        let cfg_path = dir.join("config.json");

        let user = User {
            id: 42,
            urn: Some("soundcloud:users:42".to_string()),
            username: "Tester".to_string(),
            avatar_url: None,
            permalink_url: None,
            subscription_plan: None,
            is_go_plus: false,
        };
        let likes: Vec<Track> = (1..=250).map(sample_track).collect();
        let playlist = Playlist {
            id: 99,
            title: "My Mix".to_string(),
            creator: "Tester".to_string(),
            creator_id: Some(42),
            is_album: false,
            artwork_url: None,
            track_count: 80,
            tracks: (1..=80).map(sample_track).collect(),
        };

        save_library_cache_refs(&cfg_path, Some(&user), &likes, &[&playlist])
            .expect("save cache");
        let loaded = load_library_cache(&cfg_path).expect("load cache");
        assert_eq!(loaded.user.as_ref().map(|u| u.id), Some(42));
        assert_eq!(loaded.likes_tracks.len(), MAX_CACHED_LIKES);
        assert_eq!(loaded.playlists.len(), 1);
        assert_eq!(loaded.playlists[0].tracks.len(), MAX_CACHED_TRACKS_PER_PLAYLIST);

        clear_library_cache(&cfg_path);
        assert!(load_library_cache(&cfg_path).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
