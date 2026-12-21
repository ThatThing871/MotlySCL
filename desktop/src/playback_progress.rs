// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-leak, SSD-friendly per-track playback progress store (YouTube-style resume).
//!
//! - Strictly capped at `MAX_PROGRESS_ENTRIES` (200) compact 24-byte `Copy` records (~4.8 KB RAM).
//! - Event-driven persistence to `<cfg_dir>/playback_progress.json` (never touches `config.json`).
//! - Coalesced async background writer (`ProgressDiskSaver`) ensures at most one disk write in
//!   flight at a time, never stalls the UI thread, and avoids forced `fsync` on sparse checkpoints.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::write_atomic_private_opts;
use crate::models::Track;

/// Maximum number of per-track progress entries kept in RAM and on disk (~4.8 KB total).
pub const MAX_PROGRESS_ENTRIES: usize = 200;
/// Minimum listened seconds before saving a mid-track resume position.
pub const MIN_SAVE_POSITION_SECS: f64 = 5.0;
/// Minimum track duration (seconds) eligible for mid-track resume saving.
pub const MIN_TRACK_DURATION_SECS: f64 = 15.0;
/// Fraction of track duration at or above which a track is marked `completed`.
pub const COMPLETED_RATIO: f64 = 0.97;
/// Remaining seconds at or below which a track is marked `completed`.
pub const COMPLETED_TAIL_SECS: f64 = 5.0;
/// Minimum change in position (ms) required to mark the store dirty on mid-track updates.
const MIN_POSITION_DELTA_MS: u32 = 2_000;
/// Sparse background checkpoint interval while actively playing (seconds).
pub const PERIODIC_CHECKPOINT_SECS: u64 = 60;
/// Minimum forward delta (seconds) before a sparse periodic checkpoint triggers a disk write.
pub const PERIODIC_CHECKPOINT_MIN_DELTA_SECS: f64 = 15.0;

/// Compact 24-byte `Copy` progress record (zero heap allocations per entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackProgress {
    pub track_id: u64,
    pub position_ms: u32,
    pub duration_ms: u32,
    pub updated_at: u32,
    pub completed: bool,
}

/// Restorable last active track + timestamp for instant startup presentation without audio decode.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LastSession {
    pub track: Track,
    pub position_secs: f64,
}

/// Bounded MRU store of per-track listening timestamps and completion state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackProgressStore {
    entries: Vec<TrackProgress>,
    last_session: Option<LastSession>,
}

pub fn progress_path(cfg_path: &Path) -> PathBuf {
    cfg_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("playback_progress.json")
}

fn now_unix_secs_u32() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
        .unwrap_or(0)
}

fn secs_to_ms_u32(secs: f64) -> u32 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    (secs * 1000.0).round().min(u32::MAX as f64) as u32
}

impl PlaybackProgressStore {
    /// Loads progress records from `<cfg_dir>/playback_progress.json`, enforcing strict bounds.
    pub fn load(cfg_path: &Path) -> Self {
        let path = progress_path(cfg_path);
        let Ok(raw) = crate::config::read_file_to_string_bounded(
            &path,
            crate::config::MAX_SMALL_JSON_BYTES,
        ) else {
            return Self::default();
        };
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let mut store = serde_json::from_str::<Self>(raw).unwrap_or_default();
        store.sanitize();
        store
    }

    fn sanitize(&mut self) {
        self.entries.retain(|e| e.track_id != 0);
        for e in &mut self.entries {
            if e.completed {
                e.position_ms = 0;
            } else if e.duration_ms > 0 && e.position_ms > e.duration_ms {
                e.position_ms = e.duration_ms;
            }
        }
        // Deduplicate preserving first (most-recent) occurrence.
        let mut seen = Vec::with_capacity(self.entries.len().min(MAX_PROGRESS_ENTRIES));
        self.entries.retain(|e| {
            if seen.contains(&e.track_id) {
                false
            } else {
                seen.push(e.track_id);
                true
            }
        });
        if self.entries.len() > MAX_PROGRESS_ENTRIES {
            self.entries.truncate(MAX_PROGRESS_ENTRIES);
        }
        self.entries.shrink_to_fit();

        if let Some(ref mut sess) = self.last_session {
            if sess.track.id == 0 || !sess.position_secs.is_finite() || sess.position_secs < 0.0 {
                sess.position_secs = 0.0;
            } else if sess.track.duration_ms > 0 {
                let dur = sess.track.duration_ms as f64 / 1000.0;
                let done_threshold = (dur - COMPLETED_TAIL_SECS).max(dur * COMPLETED_RATIO);
                if sess.position_secs >= done_threshold
                    || sess.position_secs < MIN_SAVE_POSITION_SECS
                {
                    sess.position_secs = 0.0;
                } else {
                    sess.position_secs = sess.position_secs.min(dur);
                }
            }
        }
    }

    /// Serializes the bounded store into compact JSON bytes (~1–5 KB).
    pub fn serialize_bytes(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|e| format!("Failed to serialize playback progress: {e}"))
    }

    /// Synchronously commits the store with `sync_all()` (for clean app shutdown).
    pub fn save_sync(&self, cfg_path: &Path) -> Result<(), String> {
        let bytes = self.serialize_bytes()?;
        save_bytes_atomic(cfg_path, &bytes, true)
    }

    /// Records a track's listening position; returns `true` only when persisted state changed.
    ///
    /// - Skips 30s Go+ previews and very short tracks (< 15s).
    /// - Marks the track `completed` (`position_ms = 0`) when reaching >= 97% or <= 5s from end.
    /// - Ignores positions < 5s so brief accidental plays don't erase an existing mid-track spot.
    pub fn record_position(
        &mut self,
        track_id: u64,
        position_secs: f64,
        duration_secs: f64,
        is_preview: bool,
    ) -> bool {
        if track_id == 0
            || is_preview
            || !position_secs.is_finite()
            || !duration_secs.is_finite()
            || duration_secs < MIN_TRACK_DURATION_SECS
        {
            return false;
        }
        let pos = position_secs.clamp(0.0, duration_secs);
        let done_threshold =
            (duration_secs - COMPLETED_TAIL_SECS).max(duration_secs * COMPLETED_RATIO);
        if pos >= done_threshold {
            return self.mark_completed(track_id, duration_secs);
        }
        if pos < MIN_SAVE_POSITION_SECS {
            return false;
        }

        let pos_ms = secs_to_ms_u32(pos);
        let dur_ms = secs_to_ms_u32(duration_secs);
        if let Some(idx) = self.entries.iter().position(|e| e.track_id == track_id) {
            let prev = self.entries[idx];
            if !prev.completed && prev.position_ms.abs_diff(pos_ms) < MIN_POSITION_DELTA_MS {
                return false;
            }
            self.entries.remove(idx);
        }

        self.entries.insert(
            0,
            TrackProgress {
                track_id,
                position_ms: pos_ms,
                duration_ms: dur_ms,
                updated_at: now_unix_secs_u32(),
                completed: false,
            },
        );
        self.enforce_cap();
        true
    }

    /// Marks `track_id` as finished (`completed = true, position_ms = 0`) so UI knows it was
    /// watched/listened through, while replaying starts cleanly from `0:00`.
    pub fn mark_completed(&mut self, track_id: u64, duration_secs: f64) -> bool {
        if track_id == 0 {
            return false;
        }
        let mut dur_ms = secs_to_ms_u32(duration_secs);
        if let Some(idx) = self.entries.iter().position(|e| e.track_id == track_id) {
            let prev = self.entries[idx];
            dur_ms = dur_ms.max(prev.duration_ms);
            if idx == 0 && prev.completed && prev.position_ms == 0 && prev.duration_ms == dur_ms {
                return false;
            }
            self.entries.remove(idx);
        }

        self.entries.insert(
            0,
            TrackProgress {
                track_id,
                position_ms: 0,
                duration_ms: dur_ms,
                updated_at: now_unix_secs_u32(),
                completed: true,
            },
        );
        self.enforce_cap();
        true
    }

    /// Clears a track's mid-track resume position when the user explicitly seeks back to `< 5s`
    /// or restarts from `0:00`. Returns `true` if an entry changed.
    pub fn reset_position(&mut self, track_id: u64) -> bool {
        if track_id == 0 {
            return false;
        }
        let Some(idx) = self.entries.iter().position(|e| e.track_id == track_id) else {
            return false;
        };
        if self.entries[idx].position_ms == 0 {
            return false;
        }
        self.entries.remove(idx);
        true
    }

    /// Returns the exact saved resume offset in seconds for `track_id`, or `0.0` if completed
    /// or below `MIN_SAVE_POSITION_SECS`.
    pub fn resume_secs(&self, track_id: u64) -> f64 {
        let Some(entry) = self.entries.iter().find(|e| e.track_id == track_id) else {
            return 0.0;
        };
        if entry.completed || entry.position_ms < (MIN_SAVE_POSITION_SECS * 1000.0) as u32 {
            return 0.0;
        }
        let secs = entry.position_ms as f64 / 1000.0;
        if entry.duration_ms > 0 {
            let dur = entry.duration_ms as f64 / 1000.0;
            let done_threshold = (dur - COMPLETED_TAIL_SECS).max(dur * COMPLETED_RATIO);
            if secs >= done_threshold {
                return 0.0;
            }
            secs.min((dur - 2.0).max(0.0))
        } else {
            secs
        }
    }

    /// Lightweight UI indicator lookup for YouTube-style 2px progress bar:
    /// - `Some((1.0, true))` if completed
    /// - `Some((ratio, false))` if mid-track in progress (`>= 5s`)
    /// - `None` if untouched
    pub fn progress_indicator(&self, track_id: u64) -> Option<(f32, bool)> {
        let entry = self.entries.iter().find(|e| e.track_id == track_id)?;
        if entry.completed {
            return Some((1.0, true));
        }
        if entry.position_ms >= (MIN_SAVE_POSITION_SECS * 1000.0) as u32 && entry.duration_ms > 0 {
            let ratio = (entry.position_ms as f32 / entry.duration_ms as f32).clamp(0.03, 0.98);
            return Some((ratio, false));
        }
        None
    }

    pub fn last_session(&self) -> Option<&LastSession> {
        self.last_session.as_ref()
    }

    /// Updates the startup-restorable last session track & position.
    pub fn set_last_session(&mut self, track: Option<Track>, position_secs: f64) {
        self.last_session = track.map(|t| {
            let clean_pos = if position_secs.is_finite() && position_secs >= MIN_SAVE_POSITION_SECS
            {
                if t.duration_ms > 0 {
                    let dur = t.duration_ms as f64 / 1000.0;
                    let done_threshold = (dur - COMPLETED_TAIL_SECS).max(dur * COMPLETED_RATIO);
                    if position_secs >= done_threshold {
                        0.0
                    } else {
                        position_secs.min(dur)
                    }
                } else {
                    position_secs
                }
            } else {
                0.0
            };
            LastSession {
                track: t,
                position_secs: clean_pos,
            }
        });
    }

    /// Releases all entries and heap capacity immediately (used when feature toggle is turned OFF).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.last_session = None;
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn enforce_cap(&mut self) {
        if self.entries.len() > MAX_PROGRESS_ENTRIES {
            self.entries.truncate(MAX_PROGRESS_ENTRIES);
            self.entries.shrink_to_fit();
        }
    }
}

pub fn save_bytes_atomic(cfg_path: &Path, bytes: &[u8], durable_fsync: bool) -> Result<(), String> {
    let path = progress_path(cfg_path);
    write_atomic_private_opts(&path, bytes, false, durable_fsync)
}

#[derive(Default)]
struct SaverState {
    pending: Option<(PathBuf, Vec<u8>, bool)>,
    in_flight: bool,
    quiesced: bool,
}

/// Coalesced background disk writer: at most one blocking write task runs at any time,
/// newer snapshots overwrite pending unstarted snapshots, and zero idle threads exist.
#[derive(Clone, Default)]
pub struct ProgressDiskSaver {
    inner: Arc<(Mutex<SaverState>, Condvar)>,
}

impl ProgressDiskSaver {
    /// Enters quiesced mode (dropping any new `schedule` calls), discards queued unstarted
    /// snapshots, and waits (bounded to 3s so a stalled volume can never freeze the UI) for any
    /// in-flight write to finish. Returns `true` if no write remained in flight.
    pub fn begin_quiesce_and_drain(&self) -> bool {
        let (lock, cvar) = &*self.inner;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.quiesced = true;
        g.pending = None;
        while g.in_flight {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now())
            else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (guard, timeout) = cvar
                .wait_timeout(g, remaining)
                .unwrap_or_else(|e| e.into_inner());
            g = guard;
            if timeout.timed_out() && g.in_flight {
                return false;
            }
        }
        true
    }

    /// Re-enables background progress persistence after a clean Reset once new playback begins.
    pub fn resume_writes(&self) {
        let (lock, _) = &*self.inner;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.quiesced = false;
    }

    #[cfg(test)]
    fn wait_until_idle(&self) {
        let (lock, cvar) = &*self.inner;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        while g.in_flight || g.pending.is_some() {
            g = cvar.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn schedule(
        &self,
        rt: &tokio::runtime::Handle,
        cfg_path: PathBuf,
        bytes: Vec<u8>,
        durable_fsync: bool,
    ) {
        let should_spawn = {
            let (lock, _) = &*self.inner;
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            if g.quiesced {
                return;
            }
            let merged_fsync = g
                .pending
                .as_ref()
                .map(|(_, _, prev)| *prev || durable_fsync)
                .unwrap_or(durable_fsync);
            g.pending = Some((cfg_path, bytes, merged_fsync));
            if g.in_flight {
                false
            } else {
                g.in_flight = true;
                true
            }
        };

        if !should_spawn {
            return;
        }

        let inner = self.inner.clone();
        rt.spawn_blocking(move || loop {
            let next = {
                let (lock, cvar) = &*inner;
                let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                match g.pending.take() {
                    Some(job) => Some(job),
                    None => {
                        g.in_flight = false;
                        cvar.notify_all();
                        None
                    }
                }
            };
            let Some((cfg_path, bytes, durable_fsync)) = next else {
                break;
            };
            let _ = save_bytes_atomic(&cfg_path, &bytes, durable_fsync);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn dummy_track(id: u64, duration_ms: u64) -> Track {
        Track {
            id,
            urn: format!("soundcloud:tracks:{id}"),
            title: format!("Track {id}"),
            artist: "Artist".to_string(),
            artist_id: Some(1),
            duration_ms,
            ..Default::default()
        }
    }

    #[test]
    fn record_resume_and_completion_behave_like_youtube() {
        let mut store = PlaybackProgressStore::default();

        // Under 5s is ignored.
        assert!(!store.record_position(10, 3.2, 240.0, false));
        assert_eq!(store.resume_secs(10), 0.0);
        assert_eq!(store.progress_indicator(10), None);

        // Mid-track at 3:23 (203s) saves accurately.
        assert!(store.record_position(10, 203.0, 300.0, false));
        assert!((store.resume_secs(10) - 203.0).abs() < 0.01);
        let (ratio, completed) = store.progress_indicator(10).unwrap();
        assert!(!completed);
        assert!((ratio - (203.0 / 300.0)).abs() < 0.01);

        // Tiny delta (<2s) does not mark store dirty.
        assert!(!store.record_position(10, 204.2, 300.0, false));

        // Brief accidental play (<5s) does NOT erase existing 3:23 resume point.
        assert!(!store.record_position(10, 2.0, 300.0, false));
        assert!((store.resume_secs(10) - 203.0).abs() < 0.01);

        // Reaching >= 97% (or <= 5s from end) marks completed and resets resume to 0:00.
        assert!(store.record_position(10, 296.0, 300.0, false));
        assert_eq!(store.resume_secs(10), 0.0);
        assert_eq!(store.progress_indicator(10), Some((1.0, true)));

        // Re-watching a completed track and stopping at 1:10 transitions back to InProgress.
        assert!(store.record_position(10, 70.0, 300.0, false));
        assert!((store.resume_secs(10) - 70.0).abs() < 0.01);
        assert!(!store.progress_indicator(10).unwrap().1);
    }

    #[test]
    fn preview_tracks_and_explicit_reset_are_handled_safely() {
        let mut store = PlaybackProgressStore::default();
        // 30s Go+ preview must never overwrite progress.
        assert!(!store.record_position(99, 15.0, 30.0, true));
        assert_eq!(store.resume_secs(99), 0.0);

        // Explicit seek back to 0:00 clears saved resume point.
        assert!(store.record_position(55, 85.0, 240.0, false));
        assert!(store.reset_position(55));
        assert_eq!(store.resume_secs(55), 0.0);
        assert_eq!(store.progress_indicator(55), None);
    }

    #[test]
    fn mru_enforces_hard_200_entry_cap_and_zero_leak_clear() {
        let mut store = PlaybackProgressStore::default();
        for id in 1..=260 {
            store.record_position(id, 45.0, 200.0, false);
        }
        assert_eq!(store.len(), MAX_PROGRESS_ENTRIES);
        assert_eq!(store.resume_secs(1), 0.0);
        assert!((store.resume_secs(260) - 45.0).abs() < 0.01);

        store.clear();
        assert_eq!(store.len(), 0);
        assert!(store.last_session().is_none());
    }

    #[test]
    fn atomic_save_and_load_roundtrip_preserves_session_and_progress() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_progress_{}_{}", std::process::id(), seq));
        let cfg_path = dir.join("config.json");

        let mut store = PlaybackProgressStore::default();
        store.record_position(42, 203.0, 300.0, false);
        store.mark_completed(77, 180.0);
        store.set_last_session(Some(dummy_track(42, 300_000)), 203.0);
        store.save_sync(&cfg_path).expect("save_sync");

        let loaded = PlaybackProgressStore::load(&cfg_path);
        assert!((loaded.resume_secs(42) - 203.0).abs() < 0.01);
        assert_eq!(loaded.progress_indicator(77), Some((1.0, true)));
        assert_eq!(loaded.resume_secs(77), 0.0);
        let sess = loaded.last_session().expect("last session restored");
        assert_eq!(sess.track.id, 42);
        assert!((sess.position_secs - 203.0).abs() < 0.01);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_disk_saver_quiesce_and_drain_blocks_stale_writes_until_resumed() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_progress_drain_{}_{}",
            std::process::id(),
            seq
        ));
        let cfg_path = dir.join("config.json");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let saver = ProgressDiskSaver::default();
        saver.schedule(rt.handle(), cfg_path.clone(), b"{}".to_vec(), false);
        saver.begin_quiesce_and_drain();
        // After quiescing + purging, any late stale schedule MUST be dropped without recreating files.
        let _ = std::fs::remove_dir_all(&dir);
        saver.schedule(rt.handle(), cfg_path.clone(), b"{}".to_vec(), true);
        std::thread::sleep(std::time::Duration::from_millis(25));
        assert!(!progress_path(&cfg_path).exists());

        // Once explicitly resumed, new writes persist normally again.
        saver.resume_writes();
        saver.schedule(rt.handle(), cfg_path.clone(), b"{}".to_vec(), true);
        saver.wait_until_idle();
        assert!(progress_path(&cfg_path).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
