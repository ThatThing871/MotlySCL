// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-CPU background playback controller for when the window is hidden to System Tray.
//!
//! On Windows, `eframe 0.33` / `winit` must not receive `request_repaint()` while the HWND
//! is hidden (`SW_HIDE`), because Windows drops `WM_PAINT` on hidden windows and leaves
//! `eframe` trapped in `ControlFlow::Poll` (spinning 1 CPU core at 100%).
//!
//! Instead, whenever the window is hidden, `AudioEnded`, global media keys, and tray menu
//! commands route to this sleeping thread (`bg_rx.recv()` = 0.0% CPU idle), which drives
//! `AudioEngine` + `MediaController` directly and marks state dirty for instant UI sync
//! when the window is restored.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender};

use crate::api::SoundCloudClient;
use crate::audio::engine::{AudioEngine, PlayTrackRequest, PrefetchTrackHint};
use crate::audio::media_keys::{MediaAction, MediaController};
use crate::models::{AppEvent, RepeatMode, StreamQuality, Track};
use crate::playback_progress::{PlaybackProgressStore, ProgressDiskSaver, MIN_SAVE_POSITION_SECS};
use crate::platform::TraySyncFn;
use crate::presence::PresenceController;

#[derive(Debug, Clone)]
pub enum BgAction {
    AudioEnded,
    TrackCrossfaded {
        queue_index: usize,
        track_id: u64,
        generation: u64,
        quality: StreamQuality,
    },
    TrackBuffering {
        generation: u64,
        buffering: bool,
    },
    TrackLoadReady {
        generation: u64,
        quality: StreamQuality,
    },
    TrackLoadFailed {
        generation: u64,
        error: String,
    },
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    SeekTo(f64),
    SeekRelative(f64),
    /// Sent FIFO when the window wakes from Tray/Minimize so the mirrored queue buffer
    /// is released after all in-flight background actions drain (zero duplicate queue RAM while open).
    ReleaseQueue,
    /// FIFO quiesce barrier used during Factory Reset: clears mirrored queue/progress state and
    /// replies on `ack` once all prior headless actions have finished.
    Quiesce(Sender<()>),
}

impl From<MediaAction> for BgAction {
    fn from(a: MediaAction) -> Self {
        match a {
            MediaAction::Play => Self::Play,
            MediaAction::Pause => Self::Pause,
            MediaAction::Toggle => Self::Toggle,
            MediaAction::Next => Self::Next,
            MediaAction::Previous => Self::Previous,
            MediaAction::SeekTo(s) => Self::SeekTo(s),
            MediaAction::SeekRelative(d) => Self::SeekRelative(d),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HeadlessSnapshot {
    pub queue_index: Option<usize>,
    pub manual_queue_count: usize,
    pub active_load_gen: u64,
    pub is_buffering: bool,
    pub quality: Option<StreamQuality>,
    pub load_error: Option<String>,
}

#[derive(Default)]
struct SharedInner {
    queue: Vec<Track>,
    queue_index: Option<usize>,
    manual_queue_count: usize,
    repeat: RepeatMode,
    shuffle: bool,
    auto_skip_unplayable: bool,
    consecutive_unplayable_skips: usize,
    prefer_hq: bool,
    cache_limit_mb: u64,
    transitions_enabled: bool,
    active_load_gen: u64,
    is_buffering: bool,
    quality: Option<StreamQuality>,
    load_error: Option<String>,
    is_preview: bool,
    artwork_off: bool,
    progress_enabled: bool,
    dirty: bool,
}

/// Computes the next track hint for AudioEngine prefetch/crossfade.
///
/// Allows `RepeatMode::One` and adjacent duplicate track IDs because `PrefetchState` tracks
/// `(track_id, queue_index)` and `spawn_prefetch_task` already skips live in-flight downloads
/// for the same `track_id` (`get_live(hint.track_id).is_some()`), so cached tracks crossfade cleanly.
pub fn compute_next_track_hint(
    queue: &[Track],
    queue_index: Option<usize>,
    repeat: RepeatMode,
    prefer_hq: bool,
    cache_limit_mb: u64,
    client: &SoundCloudClient,
) -> Option<PrefetchTrackHint> {
    if queue.is_empty() {
        return None;
    }
    let next_idx = match queue_index {
        Some(i) if repeat == RepeatMode::One && i < queue.len() => Some(i),
        Some(i) if i + 1 < queue.len() => Some(i + 1),
        Some(_) if repeat == RepeatMode::All => Some(0),
        _ => None,
    }?;
    let next_track = queue.get(next_idx)?;
    Some(PrefetchTrackHint {
        queue_index: next_idx,
        track_id: next_track.id,
        duration_hint_ms: next_track.duration_ms,
        prefer_hq,
        cache_limit_mb,
        client: client.clone(),
    })
}

#[derive(Clone)]
pub struct HeadlessController {
    inner: Arc<Mutex<SharedInner>>,
    pub tx: Sender<BgAction>,
}

impl HeadlessController {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        rt: tokio::runtime::Handle,
        client: SoundCloudClient,
        audio: AudioEngine,
        media: MediaController,
        presence: PresenceController,
        event_tx: Sender<AppEvent>,
        window_hidden: Arc<AtomicBool>,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
        sync_tray: TraySyncFn,
        progress: Arc<Mutex<PlaybackProgressStore>>,
        progress_saver: ProgressDiskSaver,
        cfg_path: PathBuf,
    ) -> Self {
        let (tx, rx): (Sender<BgAction>, Receiver<BgAction>) = crossbeam_channel::unbounded();
        let inner = Arc::new(Mutex::new(SharedInner::default()));
        let state = inner.clone();

        let _ = std::thread::Builder::new()
            .name("bg-playback".into())
            .spawn(move || {
                while let Ok(action) = rx.recv() {
                    handle_bg_action(
                        action,
                        &state,
                        &rt,
                        &client,
                        &audio,
                        &media,
                        &presence,
                        &event_tx,
                        &window_hidden,
                        &wake_ui,
                        &sync_tray,
                        &progress,
                        &progress_saver,
                        &cfg_path,
                    );
                }
            });

        Self { inner, tx }
    }

    /// Mirrors UI queue/settings into shared state so headless tray playback stays in sync.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_from_ui(
        &self,
        queue: &[Track],
        queue_index: Option<usize>,
        manual_queue_count: usize,
        repeat: RepeatMode,
        shuffle: bool,
        auto_skip_unplayable: bool,
        consecutive_unplayable_skips: usize,
        prefer_hq: bool,
        cache_limit_mb: u64,
        transitions_enabled: bool,
        active_load_gen: u64,
        is_buffering: bool,
        is_preview: bool,
        artwork_off: bool,
        progress_enabled: bool,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.queue.clear();
        g.queue.extend_from_slice(queue);
        if g.queue.is_empty() || (g.queue.capacity() > 64 && g.queue.capacity() > g.queue.len() * 2)
        {
            g.queue.shrink_to_fit();
        }
        g.queue_index = queue_index;
        g.manual_queue_count =
            crate::queue::clamp_manual_count(g.queue.len(), queue_index, manual_queue_count);
        g.repeat = repeat;
        g.shuffle = shuffle;
        g.auto_skip_unplayable = auto_skip_unplayable;
        g.consecutive_unplayable_skips = consecutive_unplayable_skips;
        g.prefer_hq = prefer_hq;
        g.cache_limit_mb = cache_limit_mb;
        g.transitions_enabled = transitions_enabled;
        g.active_load_gen = active_load_gen;
        g.is_buffering = is_buffering;
        g.quality = None;
        g.load_error = None;
        g.is_preview = is_preview;
        g.artwork_off = artwork_off;
        g.progress_enabled = progress_enabled;
        g.dirty = false;
    }

    /// Schedules FIFO release of the mirrored queue buffer once the UI window wakes up,
    /// ensuring all queued background actions finish before reclaiming memory.
    pub fn release_queue_if_visible(&self) {
        let _ = self.tx.send(BgAction::ReleaseQueue);
    }

    /// Synchronously fences the headless background playback thread so every already-queued
    /// background action finishes and mirrored queue/progress state is cleared before a Reset purge.
    /// Immediately disables `progress_enabled` and clears mirrored state under the shared lock
    /// BEFORE waiting so even a busy worker that exceeds the 2s barrier cannot write stale
    /// progress after Reset; returns `true` when the worker acknowledged the barrier in time.
    pub fn quiesce_and_wait(&self) -> bool {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.queue.clear();
            g.queue.shrink_to_fit();
            g.queue_index = None;
            g.manual_queue_count = 0;
            g.active_load_gen = g.active_load_gen.wrapping_add(1);
            g.is_buffering = false;
            g.quality = None;
            g.load_error = None;
            g.progress_enabled = false;
            g.dirty = false;
        }
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        if self.tx.send(BgAction::Quiesce(ack_tx)).is_ok() {
            ack_rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok()
        } else {
            true
        }
    }

    /// Pulls any track changes performed while hidden in System Tray back into the UI.
    pub fn take_ui_sync(&self) -> Option<HeadlessSnapshot> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !g.dirty {
            return None;
        }
        g.dirty = false;
        Some(HeadlessSnapshot {
            queue_index: g.queue_index,
            manual_queue_count: g.manual_queue_count,
            active_load_gen: g.active_load_gen,
            is_buffering: g.is_buffering,
            quality: g.quality.take(),
            load_error: g.load_error.take(),
        })
    }
}

fn current_tray_meta(state: &Arc<Mutex<SharedInner>>) -> Option<(String, String)> {
    let g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.queue_index
        .and_then(|i| g.queue.get(i))
        .map(|t| (t.title.clone(), t.artist.clone()))
}

fn current_presence_state(state: &Arc<Mutex<SharedInner>>) -> (Option<Track>, bool, bool) {
    let g = state.lock().unwrap_or_else(|e| e.into_inner());
    let track = g.queue_index.and_then(|i| g.queue.get(i)).cloned();
    (track, g.is_preview, g.artwork_off)
}

fn flush_bg_progress(
    rt: &tokio::runtime::Handle,
    progress: &Arc<Mutex<PlaybackProgressStore>>,
    progress_saver: &ProgressDiskSaver,
    cfg_path: &Path,
    durable_fsync: bool,
) {
    let bytes = {
        let g = progress.lock().unwrap_or_else(|e| e.into_inner());
        g.serialize_bytes().ok()
    };
    if let Some(bytes) = bytes {
        progress_saver.schedule(rt, cfg_path.to_path_buf(), bytes, durable_fsync);
    }
}

#[allow(clippy::too_many_arguments)]
fn record_bg_track_position(
    state: &Arc<Mutex<SharedInner>>,
    rt: &tokio::runtime::Handle,
    progress: &Arc<Mutex<PlaybackProgressStore>>,
    progress_saver: &ProgressDiskSaver,
    cfg_path: &Path,
    pos_secs: f64,
    dur_secs: f64,
    mark_done: bool,
    explicit_reset_if_zero: bool,
) {
    let (enabled, track_opt, is_preview) = {
        let g = state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = g.queue_index.and_then(|i| g.queue.get(i)).cloned();
        (g.progress_enabled, tr, g.is_preview)
    };
    if !enabled {
        return;
    }
    let Some(track) = track_opt else {
        return;
    };
    let effective_dur = if dur_secs > 1.0 {
        dur_secs
    } else {
        track.duration_ms as f64 / 1000.0
    };
    let changed = {
        let mut store = progress.lock().unwrap_or_else(|e| e.into_inner());
        let c = if mark_done {
            store.mark_completed(track.id, effective_dur)
        } else if explicit_reset_if_zero && pos_secs < MIN_SAVE_POSITION_SECS {
            store.reset_position(track.id)
        } else {
            store.record_position(track.id, pos_secs, effective_dur, is_preview)
        };
        store.set_last_session(Some(track), if mark_done { 0.0 } else { pos_secs });
        c
    };
    if changed || mark_done {
        flush_bg_progress(rt, progress, progress_saver, cfg_path, true);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_bg_action(
    action: BgAction,
    state: &Arc<Mutex<SharedInner>>,
    rt: &tokio::runtime::Handle,
    client: &SoundCloudClient,
    audio: &AudioEngine,
    media: &MediaController,
    presence: &PresenceController,
    _event_tx: &Sender<AppEvent>,
    window_hidden: &Arc<AtomicBool>,
    _wake_ui: &Arc<dyn Fn() + Send + Sync>,
    sync_tray: &TraySyncFn,
    progress: &Arc<Mutex<PlaybackProgressStore>>,
    progress_saver: &ProgressDiskSaver,
    cfg_path: &Path,
) {
    match action {
        BgAction::Play => {
            audio.play();
            let snap = audio.snapshot();
            media.set_playback(true, snap.position_secs);
            sync_tray(current_tray_meta(state), true);
            let (track, is_preview, artwork_off) = current_presence_state(state);
            presence.update_playback(track.as_ref(), true, snap.position_secs, is_preview, artwork_off);
        }
        BgAction::Pause => {
            audio.pause();
            let snap = audio.snapshot();
            media.set_playback(false, snap.position_secs);
            sync_tray(current_tray_meta(state), false);
            let (track, is_preview, artwork_off) = current_presence_state(state);
            presence.update_playback(track.as_ref(), false, snap.position_secs, is_preview, artwork_off);
            record_bg_track_position(
                state,
                rt,
                progress,
                progress_saver,
                cfg_path,
                snap.position_secs,
                snap.duration_secs,
                false,
                false,
            );
        }
        BgAction::Toggle => {
            let snap = audio.snapshot();
            if snap.has_track {
                let now_playing = audio.toggle_pause();
                media.set_playback(now_playing, snap.position_secs);
                sync_tray(current_tray_meta(state), now_playing);
                let (track, is_preview, artwork_off) = current_presence_state(state);
                presence.update_playback(
                    track.as_ref(),
                    now_playing,
                    snap.position_secs,
                    is_preview,
                    artwork_off,
                );
                if !now_playing {
                    record_bg_track_position(
                        state,
                        rt,
                        progress,
                        progress_saver,
                        cfg_path,
                        snap.position_secs,
                        snap.duration_secs,
                        false,
                        false,
                    );
                }
            } else {
                play_index_locked(state, 0, client, audio, media, presence, sync_tray);
            }
        }
        BgAction::SeekTo(secs) => {
            audio.seek_async(client.clone(), secs);
            let snap = audio.snapshot();
            media.set_playback(snap.is_playing, secs);
            let (track, is_preview, artwork_off) = current_presence_state(state);
            presence.update_playback(track.as_ref(), snap.is_playing, secs, is_preview, artwork_off);
            record_bg_track_position(
                state,
                rt,
                progress,
                progress_saver,
                cfg_path,
                secs,
                snap.duration_secs,
                false,
                true,
            );
        }
        BgAction::SeekRelative(delta) => {
            let snap = audio.snapshot();
            let target = (snap.position_secs + delta).max(0.0);
            audio.seek_async(client.clone(), target);
            media.set_playback(snap.is_playing, target);
            let (track, is_preview, artwork_off) = current_presence_state(state);
            presence.update_playback(track.as_ref(), snap.is_playing, target, is_preview, artwork_off);
            record_bg_track_position(
                state,
                rt,
                progress,
                progress_saver,
                cfg_path,
                target,
                snap.duration_secs,
                false,
                true,
            );
        }
        BgAction::Next => {
            let snap = audio.snapshot();
            if snap.has_track {
                record_bg_track_position(
                    state,
                    rt,
                    progress,
                    progress_saver,
                    cfg_path,
                    snap.position_secs,
                    snap.duration_secs,
                    false,
                    false,
                );
            }
            let next_idx = {
                let g = state.lock().unwrap_or_else(|e| e.into_inner());
                if g.queue.is_empty() {
                    None
                } else {
                    match g.queue_index {
                        Some(i) if i + 1 < g.queue.len() => Some(i + 1),
                        _ => Some(0),
                    }
                }
            };
            if let Some(idx) = next_idx {
                play_index_locked(state, idx, client, audio, media, presence, sync_tray);
            } else {
                let snap = audio.snapshot();
                if !snap.is_playing {
                    media.set_playback(false, snap.position_secs);
                    sync_tray(current_tray_meta(state), false);
                    let artwork_off = state.lock().unwrap_or_else(|e| e.into_inner()).artwork_off;
                    presence.update_playback(None, false, 0.0, false, artwork_off);
                }
            }
        }
        BgAction::AudioEnded => {
            let snap = audio.snapshot();
            record_bg_track_position(
                state,
                rt,
                progress,
                progress_saver,
                cfg_path,
                snap.duration_secs,
                snap.duration_secs,
                true,
                false,
            );
            let next_idx = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.auto_skip_unplayable = true;
                if g.queue.is_empty() {
                    None
                } else if g.repeat == RepeatMode::One {
                    g.queue_index
                } else {
                    match g.queue_index {
                        Some(i) if i + 1 < g.queue.len() => Some(i + 1),
                        _ if g.repeat == RepeatMode::All => Some(0),
                        _ => None,
                    }
                }
            };
            if let Some(idx) = next_idx {
                play_index_locked(state, idx, client, audio, media, presence, sync_tray);
            } else {
                let snap = audio.snapshot();
                if !snap.is_playing {
                    media.set_playback(false, snap.position_secs);
                    sync_tray(current_tray_meta(state), false);
                    let artwork_off = state.lock().unwrap_or_else(|e| e.into_inner()).artwork_off;
                    presence.update_playback(None, false, 0.0, false, artwork_off);
                }
            }
        }
        BgAction::TrackBuffering {
            generation,
            buffering,
        } => {
            let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
            if generation >= g.active_load_gen {
                g.active_load_gen = generation;
                g.is_buffering = buffering;
                if buffering {
                    g.load_error = None;
                }
                g.dirty = true;
            }
        }
        BgAction::TrackLoadReady {
            generation,
            quality,
        } => {
            let update = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                if generation < g.active_load_gen {
                    None
                } else {
                    let entered_preview = quality.is_preview() && !g.is_preview;
                    g.active_load_gen = generation;
                    g.is_buffering = false;
                    g.quality = Some(quality);
                    g.load_error = None;
                    g.consecutive_unplayable_skips = 0;
                    g.is_preview = quality.is_preview();
                    g.dirty = true;
                    let track = g.queue_index.and_then(|i| g.queue.get(i)).cloned();
                    Some((track, entered_preview, g.is_preview, g.artwork_off))
                }
            };
            if let Some((Some(track), entered_preview, is_preview, artwork_off)) = update {
                let snap = audio.snapshot();
                if entered_preview {
                    media.set_metadata(
                        &track.title,
                        &track.artist,
                        snap.duration_secs,
                        track.artwork_url.as_deref(),
                    );
                    media.set_playback(snap.is_playing, snap.position_secs);
                }
                presence.update_playback(
                    Some(&track),
                    snap.is_playing,
                    snap.position_secs,
                    is_preview,
                    artwork_off,
                );
            }
        }
        BgAction::TrackLoadFailed { generation, error } => {
            enum FailOutcome {
                Stale,
                SkipTo(usize),
                Failed,
            }
            let outcome = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                if generation < g.active_load_gen {
                    FailOutcome::Stale
                } else {
                    g.active_load_gen = generation;
                    g.is_buffering = false;
                    let cur_track = g.queue_index.and_then(|i| g.queue.get(i));
                    let can_skip = g.auto_skip_unplayable
                        && crate::audio::skip::is_unplayable_track_error(cur_track, &error);
                    if can_skip {
                        if let Some(next_idx) = crate::audio::skip::next_skip_index(
                            g.queue.len(),
                            g.queue_index,
                            g.repeat,
                            g.shuffle,
                            g.consecutive_unplayable_skips,
                        ) {
                            g.consecutive_unplayable_skips += 1;
                            g.load_error = None;
                            g.dirty = true;
                            FailOutcome::SkipTo(next_idx)
                        } else {
                            g.consecutive_unplayable_skips = 0;
                            g.auto_skip_unplayable = false;
                            g.load_error = Some(error);
                            g.dirty = true;
                            FailOutcome::Failed
                        }
                    } else {
                        g.consecutive_unplayable_skips = 0;
                        g.load_error = Some(error);
                        g.dirty = true;
                        FailOutcome::Failed
                    }
                }
            };
            match outcome {
                FailOutcome::Stale => {}
                FailOutcome::SkipTo(next_idx) => {
                    play_index_locked(state, next_idx, client, audio, media, presence, sync_tray);
                }
                FailOutcome::Failed => {
                    let snap = audio.snapshot();
                    if !snap.is_playing {
                        media.set_playback(false, snap.position_secs);
                        sync_tray(current_tray_meta(state), false);
                        let (track, is_preview, artwork_off) = current_presence_state(state);
                        presence.update_playback(
                            track.as_ref(),
                            false,
                            snap.position_secs,
                            is_preview,
                            artwork_off,
                        );
                    }
                }
            }
        }
        BgAction::TrackCrossfaded {
            queue_index,
            track_id,
            generation,
            quality,
        } => {
            let (meta_opt, next_hint, presence_track, artwork_off, finished_old, progress_enabled) = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                if generation < g.active_load_gen {
                    return;
                }
                let prev_track = g.queue_index.and_then(|i| g.queue.get(i)).cloned();
                let resolved_idx = if g.queue.get(queue_index).is_some_and(|t| t.id == track_id) {
                    Some(queue_index)
                } else {
                    g.queue.iter().position(|t| t.id == track_id)
                };
                if let Some(idx) = resolved_idx {
                    let prev_idx = g.queue_index;
                    g.queue_index = Some(idx);
                    g.manual_queue_count = crate::queue::adjust_manual_on_index_change(
                        prev_idx,
                        Some(idx),
                        g.queue.len(),
                        g.manual_queue_count,
                    );
                    g.active_load_gen = generation;
                    g.is_buffering = false;
                    g.quality = Some(quality);
                    g.load_error = None;
                    g.consecutive_unplayable_skips = 0;
                    g.is_preview = quality.is_preview();
                    g.dirty = true;
                    let tr_opt = g.queue.get(idx).cloned();
                    let meta = tr_opt.as_ref().map(|t| {
                        (
                            t.title.clone(),
                            t.artist.clone(),
                            t.duration_ms as f64 / 1000.0,
                            t.artwork_url.clone(),
                        )
                    });
                    let hint = if g.transitions_enabled {
                        compute_next_track_hint(
                            &g.queue,
                            g.queue_index,
                            g.repeat,
                            g.prefer_hq,
                            g.cache_limit_mb,
                            client,
                        )
                    } else {
                        None
                    };
                    (
                        meta,
                        hint,
                        tr_opt,
                        g.artwork_off,
                        prev_track.filter(|p| p.id != track_id),
                        g.progress_enabled,
                    )
                } else {
                    (None, None, None, g.artwork_off, None, g.progress_enabled)
                }
            };
            if progress_enabled {
                let mut flush = false;
                {
                    let mut store = progress.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(old) = finished_old {
                        let dur = old.duration_ms as f64 / 1000.0;
                        flush |= store.mark_completed(old.id, dur);
                    }
                    if let Some(ref cur) = presence_track {
                        store.set_last_session(Some(cur.clone()), 0.0);
                        flush = true;
                    }
                }
                if flush {
                    flush_bg_progress(rt, progress, progress_saver, cfg_path, false);
                }
            }
            if let Some((title, artist, dur_secs, cover_url)) = meta_opt {
                media.set_metadata(&title, &artist, dur_secs, cover_url.as_deref());
                media.set_playback(true, 0.0);
                sync_tray(Some((title, artist)), true);
            }
            if let Some(tr) = presence_track {
                presence.update_playback(Some(&tr), true, 0.0, quality.is_preview(), artwork_off);
            }
            audio.set_next_track_hint(next_hint);
        }
        BgAction::Previous => {
            let snap = audio.snapshot();
            if snap.position_secs > 3.0 {
                audio.seek_async(client.clone(), 0.0);
                media.set_playback(snap.is_playing, 0.0);
                let (track, is_preview, artwork_off) = current_presence_state(state);
                presence.update_playback(
                    track.as_ref(),
                    snap.is_playing,
                    0.0,
                    is_preview,
                    artwork_off,
                );
                record_bg_track_position(
                    state,
                    rt,
                    progress,
                    progress_saver,
                    cfg_path,
                    0.0,
                    snap.duration_secs,
                    false,
                    true,
                );
                return;
            }
            if snap.has_track {
                record_bg_track_position(
                    state,
                    rt,
                    progress,
                    progress_saver,
                    cfg_path,
                    snap.position_secs,
                    snap.duration_secs,
                    false,
                    false,
                );
            }
            let prev_idx = {
                let g = state.lock().unwrap_or_else(|e| e.into_inner());
                if g.queue.is_empty() {
                    None
                } else {
                    match g.queue_index {
                        Some(i) if i > 0 => Some(i - 1),
                        _ => Some(g.queue.len() - 1),
                    }
                }
            };
            if let Some(idx) = prev_idx {
                play_index_locked(state, idx, client, audio, media, presence, sync_tray);
            }
        }
        BgAction::ReleaseQueue => {
            release_queue_when_visible(state, window_hidden);
        }
        BgAction::Quiesce(ack) => {
            quiesce_shared_state(state, ack);
        }
    }
}

fn quiesce_shared_state(state: &Arc<Mutex<SharedInner>>, ack: Sender<()>) {
    {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        g.queue.clear();
        g.queue.shrink_to_fit();
        g.queue_index = None;
        g.manual_queue_count = 0;
        g.active_load_gen = g.active_load_gen.wrapping_add(1);
        g.is_buffering = false;
        g.quality = None;
        g.load_error = None;
        g.progress_enabled = false;
        g.dirty = false;
    }
    let _ = ack.send(());
}

fn release_queue_when_visible(state: &Arc<Mutex<SharedInner>>, window_hidden: &AtomicBool) {
    if !window_hidden.load(Ordering::Acquire) {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        g.queue.clear();
        g.queue.shrink_to_fit();
    }
}

fn play_index_locked(
    state: &Arc<Mutex<SharedInner>>,
    idx: usize,
    client: &SoundCloudClient,
    audio: &AudioEngine,
    media: &MediaController,
    presence: &PresenceController,
    sync_tray: &TraySyncFn,
) {
    let (track, prefer_hq, cache_limit_mb, next_hint, artwork_off) = {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(track) = g.queue.get(idx).cloned() else {
            return;
        };
        let prev_idx = g.queue_index;
        g.queue_index = Some(idx);
        g.manual_queue_count = crate::queue::adjust_manual_on_index_change(
            prev_idx,
            Some(idx),
            g.queue.len(),
            g.manual_queue_count,
        );
        g.is_buffering = true;
        g.quality = None;
        g.load_error = None;
        g.is_preview = false;
        g.dirty = true;
        let hint = if g.transitions_enabled {
            compute_next_track_hint(
                &g.queue,
                Some(idx),
                g.repeat,
                g.prefer_hq,
                g.cache_limit_mb,
                client,
            )
        } else {
            None
        };
        (track, g.prefer_hq, g.cache_limit_mb, hint, g.artwork_off)
    };

    media.set_metadata(
        &track.title,
        &track.artist,
        track.duration_ms as f64 / 1000.0,
        track.artwork_url.as_deref(),
    );
    media.set_playback(true, 0.0);
    sync_tray(Some((track.title.clone(), track.artist.clone())), true);
    // While the window is hidden in tray, MotlyApp is not draining TrackLoadReady, so update presence eagerly here.
    presence.update_playback(Some(&track), true, 0.0, false, artwork_off);

    let gen = audio.play_track(
        client.clone(),
        PlayTrackRequest {
            track_id: track.id,
            duration_hint_ms: track.duration_ms,
            prefer_hq,
            cache_limit_mb,
            title: track.title.clone(),
            artist: track.artist.clone(),
            artwork_url: track.artwork_url.clone(),
            start_offset_secs: 0.0,
        },
    );
    audio.set_next_track_hint(next_hint);

    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.active_load_gen = gen;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_queue_when_visible_drops_buffer_only_while_shown() {
        let state = Arc::new(Mutex::new(SharedInner::default()));
        {
            let mut g = state.lock().unwrap();
            g.queue.push(Track {
                id: 1,
                title: "Track A".into(),
                ..Default::default()
            });
            g.queue.push(Track {
                id: 2,
                title: "Track B".into(),
                ..Default::default()
            });
        }

        let hidden = AtomicBool::new(true);
        release_queue_when_visible(&state, &hidden);
        assert_eq!(state.lock().unwrap().queue.len(), 2);

        hidden.store(false, Ordering::Release);
        release_queue_when_visible(&state, &hidden);
        let g = state.lock().unwrap();
        assert!(g.queue.is_empty());
        assert_eq!(g.queue.capacity(), 0);
    }

    #[test]
    fn quiesce_clears_mirrored_state_and_disables_progress_writes() {
        let state = Arc::new(Mutex::new(SharedInner {
            queue: vec![Track {
                id: 7,
                title: "Active".into(),
                ..Default::default()
            }],
            queue_index: Some(0),
            progress_enabled: true,
            dirty: true,
            ..Default::default()
        }));
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        quiesce_shared_state(&state, ack_tx);
        assert!(ack_rx.recv_timeout(std::time::Duration::from_millis(50)).is_ok());
        let g = state.lock().unwrap();
        assert!(g.queue.is_empty());
        assert!(g.queue_index.is_none());
        assert!(!g.progress_enabled);
        assert!(!g.dirty);
    }

    #[test]
    fn compute_next_track_hint_allows_repeat_one_and_duplicate_adjacent_ids() {
        let client = SoundCloudClient::new(None, None).expect("client");
        let queue = vec![
            Track {
                id: 42,
                duration_ms: 180_000,
                ..Default::default()
            },
            Track {
                id: 42,
                duration_ms: 180_000,
                ..Default::default()
            },
        ];
        // Repeat One hints the current track itself.
        let repeat_one =
            compute_next_track_hint(&queue, Some(0), RepeatMode::One, false, 128, &client)
                .expect("repeat one hint");
        assert_eq!(repeat_one.queue_index, 0);
        assert_eq!(repeat_one.track_id, 42);

        // Adjacent duplicate track IDs hint the next queue index.
        let dup = compute_next_track_hint(&queue, Some(0), RepeatMode::Off, false, 128, &client)
            .expect("duplicate adjacent hint");
        assert_eq!(dup.queue_index, 1);
        assert_eq!(dup.track_id, 42);

        // End of queue with Repeat Off returns None.
        assert!(
            compute_next_track_hint(&queue, Some(1), RepeatMode::Off, false, 128, &client)
                .is_none()
        );
    }
}
