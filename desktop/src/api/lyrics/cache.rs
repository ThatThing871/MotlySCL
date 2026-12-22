// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-RAM-at-rest disk cache for fetched lyrics (`<cache_dir>/lyrics_cache/`).
//!
//! - Stores compact JSON envelopes under `track_<id>_<16hex>.json` with Unix `0o600`
//!   non-blocking atomic writes (`write_atomic_private_opts(..., false, false)`).
//! - Hard disk budget: <= 128 entries and <= 4 MiB total (evicts oldest `mtime`).
//! - 24-hour negative cache for tracks without lyrics (bypassed on explicit Retry).
//! - Refuses symlinked directories/files and fences concurrent writers via
//!   `quiesce_and_drain_lyrics_cache_writes` before Factory Reset / Clear Cache.

use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{SyncPrecision, TrackLyrics, MAX_LYRICS_BYTES};
use crate::config::write_atomic_private_opts;
use crate::paths::is_motly_lyrics_cache_file;

const MAX_LYRICS_CACHE_FILES: usize = 128;
const MAX_LYRICS_CACHE_BYTES: u64 = 4 * 1024 * 1024;
const NEGATIVE_CACHE_TTL_SECS: u64 = 24 * 60 * 60;
// Bumped to v2 to automatically invalidate legacy v1 cache files that could store
// artist-only mismatched lyrics before strict title-identity gating was enforced.
const CACHE_SCHEMA_VERSION: u8 = 2;

static LYRICS_CACHE_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn lyrics_cache_io_lock() -> &'static Mutex<()> {
    LYRICS_CACHE_IO_LOCK.get_or_init(|| Mutex::new(()))
}

/// Fences all asynchronous lyrics cache writers before Factory Reset or Clear Lyrics Cache.
/// Any in-flight writer finishes before this returns, and any queued writer sees the bumped
/// epoch and aborts without touching disk.
pub fn quiesce_and_drain_lyrics_cache_writes(epoch: &AtomicU64) {
    let _guard = lyrics_cache_io_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    epoch.fetch_add(1, Ordering::SeqCst);
}

#[derive(Debug, Clone, Deserialize)]
struct LyricsCacheEnvelope {
    v: u8,
    cached_at_secs: u64,
    used_lyricsplus: bool,
    #[serde(default)]
    lyricsplus_mirror: Option<String>,
    #[serde(default)]
    lyrics: Option<TrackLyrics>,
}

#[derive(Serialize)]
struct LyricsCacheEnvelopeRef<'a> {
    v: u8,
    cached_at_secs: u64,
    used_lyricsplus: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    lyricsplus_mirror: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lyrics: Option<&'a TrackLyrics>,
}

#[derive(Debug, Clone)]
pub enum CacheLookup {
    Hit(TrackLyrics),
    NegativeHit,
    Miss,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn cache_file_path(
    cache_dir: &Path,
    track_id: u64,
    title: &str,
    artist: &str,
    duration_secs: f64,
) -> PathBuf {
    let dur_bucket = if duration_secs.is_finite() && duration_secs > 0.0 {
        (duration_secs / 2.0).round() as u64
    } else {
        0
    };
    let key = format!(
        "{}|{}|{}",
        title.trim().to_lowercase(),
        artist.trim().to_lowercase(),
        dur_bucket
    );
    let sig = fnv1a_64(key.as_bytes());
    cache_dir.join(format!("track_{track_id}_{sig:016x}.json"))
}

/// Verifies that neither `dir` nor its immediate parent (`cache/`) is a symbolic link
/// so no cache read, write, or deletion can traverse through a replaced symlinked parent.
fn parent_is_symlink(dir: &Path) -> bool {
    dir.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()))
}

fn is_real_non_symlink_dir(dir: &Path) -> bool {
    if parent_is_symlink(dir) {
        return false;
    }
    match fs::symlink_metadata(dir) {
        Ok(m) => !m.file_type().is_symlink() && m.is_dir(),
        Err(_) => false,
    }
}

fn read_regular_file_bounded(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

/// Reads a cached lyrics entry from disk (0 B resident RAM cache).
///
/// Upgrades automatically when:
/// - the user newly enables LyricsPlus and the cached entry was fetched without LyricsPlus
///   at lower than word-level precision (or was a negative miss), OR
/// - the user changed their configured LyricsPlus mirror (`active_mirror`) so results/misses
///   from an old mirror do not shadow the newly configured replacement mirror.
#[allow(clippy::too_many_arguments)]
pub fn lookup_cached_lyrics(
    cache_dir: &Path,
    track_id: u64,
    title: &str,
    artist: &str,
    duration_secs: f64,
    enable_lyricsplus: bool,
    active_mirror: Option<&str>,
    bypass_negative_cache: bool,
) -> CacheLookup {
    if !is_real_non_symlink_dir(cache_dir) {
        return CacheLookup::Miss;
    }
    let path = cache_file_path(cache_dir, track_id, title, artist, duration_secs);
    let Some(bytes) = read_regular_file_bounded(&path, MAX_LYRICS_BYTES) else {
        return CacheLookup::Miss;
    };
    let Ok(env) = serde_json::from_slice::<LyricsCacheEnvelope>(&bytes) else {
        return CacheLookup::Miss;
    };
    if env.v != CACHE_SCHEMA_VERSION {
        return CacheLookup::Miss;
    }

    let mirror_changed = enable_lyricsplus && env.lyricsplus_mirror.as_deref() != active_mirror;

    match env.lyrics {
        Some(mut lyrics) => {
            if lyrics.track_id != track_id {
                return CacheLookup::Miss;
            }
            if lyrics.precision == SyncPrecision::Plain && !lyrics.synced.is_empty() {
                lyrics.precision = super::parsers::detect_word_precision(&lyrics.synced);
            }
            // If user opted into LyricsPlus after a line/plain cache hit from default sources,
            // or switched to a different LyricsPlus mirror, allow a fresh lookup once.
            if enable_lyricsplus && !lyrics.instrumental {
                let needs_upgrade = !env.used_lyricsplus && lyrics.precision < SyncPrecision::Word;
                let from_old_mirror = mirror_changed
                    && (lyrics.source.as_deref() == Some("LyricsPlus")
                        || lyrics.precision < SyncPrecision::Word);
                if needs_upgrade || from_old_mirror {
                    return CacheLookup::Miss;
                }
            }
            CacheLookup::Hit(lyrics)
        }
        None => {
            if bypass_negative_cache {
                return CacheLookup::Miss;
            }
            if enable_lyricsplus && (!env.used_lyricsplus || mirror_changed) {
                return CacheLookup::Miss;
            }
            let age = now_epoch_secs().saturating_sub(env.cached_at_secs);
            if age <= NEGATIVE_CACHE_TTL_SECS {
                CacheLookup::NegativeHit
            } else {
                CacheLookup::Miss
            }
        }
    }
}

/// Persists a fetched lyrics result (or confirmed negative miss) to disk with non-blocking
/// `0o600` atomic write and LRU eviction, fenced by `write_epoch`.
#[allow(clippy::too_many_arguments)]
pub fn save_cached_lyrics(
    cache_dir: &Path,
    track_id: u64,
    title: &str,
    artist: &str,
    duration_secs: f64,
    used_lyricsplus: bool,
    lyricsplus_mirror: Option<&str>,
    lyrics: Option<&TrackLyrics>,
    write_epoch: Option<(&AtomicU64, u64)>,
) {
    let _guard = lyrics_cache_io_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    if let Some((epoch_ref, expected)) = write_epoch {
        if epoch_ref.load(Ordering::SeqCst) != expected {
            return;
        }
    }

    // Refuse symlinked parent (`cache/`) or symlinked leaf (`lyrics_cache/`).
    if parent_is_symlink(cache_dir) {
        return;
    }
    match fs::symlink_metadata(cache_dir) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => return,
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if fs::create_dir_all(cache_dir).is_err() {
                return;
            }
        }
        Err(_) => return,
    }

    let env = LyricsCacheEnvelopeRef {
        v: CACHE_SCHEMA_VERSION,
        cached_at_secs: now_epoch_secs(),
        used_lyricsplus,
        lyricsplus_mirror,
        lyrics,
    };
    let Ok(bytes) = serde_json::to_vec(&env) else {
        return;
    };
    if bytes.len() > MAX_LYRICS_BYTES {
        return;
    }

    let path = cache_file_path(cache_dir, track_id, title, artist, duration_secs);
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return;
    }
    // Non-blocking rebuildable cache write (`durable_fsync = false`, `keep_backup = false`, `0o600`).
    if write_atomic_private_opts(&path, &bytes, false, false).is_ok() {
        enforce_disk_budget_locked(cache_dir);
    }
}

fn enforce_disk_budget_locked(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut items: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_motly_lyrics_cache_file(name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(len);
        items.push((path, len, mtime));
    }

    if items.len() <= MAX_LYRICS_CACHE_FILES && total_bytes <= MAX_LYRICS_CACHE_BYTES {
        return;
    }

    // Oldest mtime first.
    items.sort_by_key(|(_, _, mtime)| *mtime);
    let mut remaining_files = items.len();
    for (path, len, _) in items {
        if remaining_files <= MAX_LYRICS_CACHE_FILES && total_bytes <= MAX_LYRICS_CACHE_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            remaining_files = remaining_files.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

/// Returns `(total_bytes, cached_track_files)` for allowlisted lyrics cache files on disk.
pub fn lyrics_cache_stats(cache_dir: &Path) -> (u64, usize) {
    if !is_real_non_symlink_dir(cache_dir) {
        return (0, 0);
    }
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return (0, 0);
    };
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_motly_lyrics_cache_file(name) || !name.ends_with(".json") {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_symlink() && meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                count += 1;
            }
        }
    }
    (total_bytes, count)
}

/// Clears only allowlisted MotlySCL lyrics cache files inside `cache_dir` (refuses symlinks
/// on both `cache_dir` and its parent, and reports incomplete deletion honestly).
pub fn clear_lyrics_cache_dir(cache_dir: &Path, epoch: &AtomicU64) -> Result<usize, String> {
    let _guard = lyrics_cache_io_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    epoch.fetch_add(1, Ordering::SeqCst);

    if parent_is_symlink(cache_dir) {
        return Err(format!(
            "Refusing to clear lyrics cache beneath symlinked parent '{}'",
            cache_dir.display()
        ));
    }

    match fs::symlink_metadata(cache_dir) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "Refusing to clear symlinked lyrics cache '{}'",
                cache_dir.display()
            ));
        }
        Ok(m) if !m.is_dir() => return Ok(0),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Failed to inspect lyrics cache: {e}")),
    }

    let entries =
        fs::read_dir(cache_dir).map_err(|e| format!("Failed to read lyrics cache: {e}"))?;
    let mut removed = 0usize;
    let mut first_err: Option<String> = None;

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                first_err.get_or_insert_with(|| format!("Failed to enumerate lyrics cache: {e}"));
                continue;
            }
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_motly_lyrics_cache_file(name) {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {}
            Ok(_) => match fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => {
                    first_err.get_or_insert_with(|| {
                        format!("Failed to remove lyrics cache file '{name}': {e}")
                    });
                }
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                first_err.get_or_insert_with(|| {
                    format!("Failed to inspect lyrics cache file '{name}': {e}")
                });
            }
        }
    }
    let _ = fs::remove_dir(cache_dir);
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::lyrics::LyricLine;

    fn temp_cache_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_lyrics_cache_{tag}_{}_{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp cache");
        dir
    }

    #[test]
    fn round_trips_found_and_negative_cache_and_upgrades_on_lyricsplus_opt_in() {
        let dir = temp_cache_dir("roundtrip");
        let epoch = AtomicU64::new(1);
        let sample = TrackLyrics {
            track_id: 99,
            synced: vec![LyricLine {
                time_secs: 5.0,
                end_secs: Some(9.0),
                text: "Xin chào".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            }],
            plain: None,
            instrumental: false,
            source: Some("LRCLib".to_string()),
            precision: SyncPrecision::Line,
        };

        save_cached_lyrics(
            &dir,
            99,
            "Xin chào",
            "Ca sĩ",
            180.0,
            false,
            None,
            Some(&sample),
            Some((&epoch, 1)),
        );

        // Default mode hits immediately
        match lookup_cached_lyrics(&dir, 99, "Xin chào", "Ca sĩ", 180.0, false, None, false) {
            CacheLookup::Hit(got) => {
                assert_eq!(got.track_id, 99);
                assert_eq!(got.synced.len(), 1);
            }
            other => panic!("expected Hit, got {other:?}"),
        }

        // Turning ON LyricsPlus allows upgrading a Line-only default cache hit
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                99,
                "Xin chào",
                "Ca sĩ",
                180.0,
                true,
                Some("https://lyricsplus.binimum.org"),
                false
            ),
            CacheLookup::Miss
        ));

        // Switching LyricsPlus mirror A -> B invalidates both positive LyricsPlus hits and negative misses
        let mut lp_sample = sample.clone();
        lp_sample.source = Some("LyricsPlus".to_string());
        lp_sample.precision = SyncPrecision::Syllable;
        save_cached_lyrics(
            &dir,
            99,
            "Xin chào",
            "Ca sĩ",
            180.0,
            true,
            Some("https://mirror-a.example"),
            Some(&lp_sample),
            Some((&epoch, 1)),
        );
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                99,
                "Xin chào",
                "Ca sĩ",
                180.0,
                true,
                Some("https://mirror-a.example"),
                false
            ),
            CacheLookup::Hit(_)
        ));
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                99,
                "Xin chào",
                "Ca sĩ",
                180.0,
                true,
                Some("https://mirror-b.example"),
                false
            ),
            CacheLookup::Miss
        ));

        // Negative cache hit is honored unless bypassed by explicit Retry or mirror switch
        save_cached_lyrics(
            &dir,
            100,
            "Beat Instrumental",
            "Producer",
            150.0,
            true,
            Some("https://mirror-a.example"),
            None,
            Some((&epoch, 1)),
        );
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                100,
                "Beat Instrumental",
                "Producer",
                150.0,
                true,
                Some("https://mirror-a.example"),
                false
            ),
            CacheLookup::NegativeHit
        ));
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                100,
                "Beat Instrumental",
                "Producer",
                150.0,
                true,
                Some("https://mirror-b.example"),
                false
            ),
            CacheLookup::Miss
        ));
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                100,
                "Beat Instrumental",
                "Producer",
                150.0,
                true,
                Some("https://mirror-a.example"),
                true
            ),
            CacheLookup::Miss
        ));

        // Epoch mismatch prevents stale writer from writing after Reset
        quiesce_and_drain_lyrics_cache_writes(&epoch);
        save_cached_lyrics(
            &dir,
            101,
            "Stale",
            "Artist",
            200.0,
            false,
            None,
            Some(&sample),
            Some((&epoch, 1)),
        );
        assert!(matches!(
            lookup_cached_lyrics(&dir, 101, "Stale", "Artist", 200.0, false, None, false),
            CacheLookup::Miss
        ));

        // Legacy v1 cache files (created before strict title-identity gating) must miss so
        // previously mismatched lyrics are refreshed automatically without manual clearing.
        let v1_path = cache_file_path(&dir, 777, "Trăng Hoa Mây Mưa", "Bình Gold", 194.0);
        let v1_json = serde_json::json!({
            "v": 1,
            "cached_at_secs": now_epoch_secs(),
            "used_lyricsplus": false,
            "lyrics": {
                "track_id": 777,
                "synced": [],
                "plain": "Wrong cached song",
                "instrumental": false,
                "source": "LRCLib",
                "precision": "plain"
            }
        });
        let v1_bytes = serde_json::to_vec(&v1_json).unwrap();
        assert!(
            serde_json::from_slice::<LyricsCacheEnvelope>(&v1_bytes).is_ok(),
            "v1 fixture must deserialize cleanly so the schema version check is exercised"
        );
        fs::write(&v1_path, &v1_bytes).expect("write v1");
        assert!(matches!(
            lookup_cached_lyrics(
                &dir,
                777,
                "Trăng Hoa Mây Mưa",
                "Bình Gold",
                194.0,
                false,
                None,
                false
            ),
            CacheLookup::Miss
        ));
        let _ = fs::remove_file(&v1_path);

        let (bytes, files) = lyrics_cache_stats(&dir);
        assert!(bytes > 0 && files == 2);
        let removed = clear_lyrics_cache_dir(&dir, &epoch).expect("clear cache");
        assert_eq!(removed, 2);
        assert_eq!(lyrics_cache_stats(&dir), (0, 0));

        #[cfg(unix)]
        {
            let real_parent = temp_cache_dir("parent_real");
            let real_leaf = real_parent.join("lyrics_cache");
            fs::create_dir_all(&real_leaf).expect("mkdir real leaf");
            let victim = real_leaf.join("track_77_0000000000000000.json");
            fs::write(&victim, b"{}").expect("victim");

            let holder = temp_cache_dir("parent_sym_holder");
            let sym_parent = holder.join("cache_link");
            std::os::unix::fs::symlink(&real_parent, &sym_parent).expect("symlink parent");
            let through_sym = sym_parent.join("lyrics_cache");

            assert!(clear_lyrics_cache_dir(&through_sym, &epoch).is_err());
            assert!(victim.exists(), "must not delete through symlinked parent");
            let _ = fs::remove_dir_all(&holder);
            let _ = fs::remove_dir_all(&real_parent);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_budget_evicts_excess_entries() {
        let dir = temp_cache_dir("evict");
        let epoch = AtomicU64::new(1);
        for id in 0..(MAX_LYRICS_CACHE_FILES as u64 + 6) {
            save_cached_lyrics(
                &dir,
                id,
                &format!("Track {id}"),
                "Artist",
                180.0,
                false,
                None,
                None,
                Some((&epoch, 1)),
            );
        }
        let (_, count) = lyrics_cache_stats(&dir);
        assert!(count <= MAX_LYRICS_CACHE_FILES);
        let _ = fs::remove_dir_all(&dir);
    }
}
