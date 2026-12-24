// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender as CbSender;
use rodio::mixer::Mixer;
use rodio::stream::MixerDeviceSink;

use crate::api::play_history::cached_play_report_delay;
use crate::api::SoundCloudClient;
use crate::audio::bass_boost::BassBoostConfig;
use crate::audio::cache::{
    get_live, is_stream_waiting, register_live, AudioCache, DiskStreamSink, GrowingReader,
    LiveDownload, LiveGuard,
};
use crate::audio::decode::{create_player_from_reader, is_ogg_opus, ManagedPlayer};
use crate::audio::eq::{EqParams, Gains};
use crate::audio::fx_chain::MasterFxHandles;
use crate::audio::headless::BgAction;
pub use crate::audio::output::list_output_devices;
use crate::audio::output::{
    default_output_signature, open_device_sink_resilient, reconnect_backoff_ms,
    should_poll_default_output_route,
};
use crate::audio::pitch::TimePitchParams;
use crate::audio::space_reverb::SpaceReverbConfig;
use crate::audio::transition::{
    analyze_head_profile, analyze_tail_profile, equal_power_gains, glide_speed_ratio,
    plan_transition, TransitionPlan, MIN_TRACK_SECS_FOR_TRANSITION,
};
use crate::cast::{CastConnectionState, CastDevice, CastManager};
use crate::config::TransitionMode;
use crate::models::{AppEvent, StreamQuality};
use crate::platform::HiddenTrimFn;

const STREAM_START_BYTES: u64 = 128 * 1024;
const STREAM_SEEK_START_BYTES: u64 = 72 * 1024;
const STREAM_RETRY_STEP_BYTES: u64 = 96 * 1024;
const SEEK_COALESCE_MS: u64 = 25;
const DEVICE_INIT_WAIT_MS: u64 = 2_200;
/// Upper bound for `pending_seek` protection before a stuck seek task expires.
/// Must exceed `DEVICE_INIT_WAIT_MS` (suspended output wake) plus blocking file open/seek
/// overhead so the UI clock and watcher never prematurely snap back while waking audio.
const PENDING_SEEK_STALE_MS: u64 = DEVICE_INIT_WAIT_MS + 3_000;
const WATCHER_INTERVAL_MS: u64 = 450;
const WATCHER_HIDDEN_DEEP_INTERVAL_MS: u64 = 2_000;
const WATCHER_DEEP_MARGIN_SECS: f64 = 15.0;
const WATCHER_IDLE_INTERVAL_MS: u64 = 1_000;
const STREAM_WAIT_FALLBACK_MS: u64 = 150;
const AUDIO_IDLE_SUSPEND_SECS: u64 = 20;
const DEFAULT_ROUTE_POLL_VISIBLE_SECS: u64 = 3;
const DEFAULT_ROUTE_POLL_HIDDEN_SECS: u64 = 30;
const HIDDEN_POST_HTTP_TRIM_SECS: u64 = 22;
const HIDDEN_POST_PREFETCH_TRIM_SECS: u64 = 6;
const HIDDEN_POST_CROSSFADE_TRIM_SECS: u64 = 5;
const MACOS_APP_NAP_GRACE_SECS: u64 = 5;
const STALL_THRESHOLD_MS: u64 = 3_200;

#[derive(Debug, Clone, Copy)]
struct WatcherSleepInput {
    window_hidden: bool,
    has_ab_loop: bool,
    has_sleep_timer: bool,
    has_fading_out: bool,
    duration_secs: f64,
    position_secs: f64,
    speed: f32,
    fade_secs: f32,
}

/// Computes the `audio-watcher` sleep interval during active playback.
///
/// Extends from `450 ms` to `2000 ms` strictly while hidden in System Tray with a known
/// positive duration, no A-B loop, no active sleep timer, no ongoing crossfade, and plenty
/// of track time remaining ahead of the prefetch/crossfade/end-of-track window (`> fade + 15s`
/// in song time and `> 15s` in wall-clock time). Control commands and Tray restore still
/// wake the watcher immediately via `wake_watcher()`.
fn compute_active_watcher_interval(p: WatcherSleepInput) -> Duration {
    if !p.window_hidden
        || p.has_ab_loop
        || p.has_sleep_timer
        || p.has_fading_out
        || !p.duration_secs.is_finite()
        || p.duration_secs <= 0.0
        || !p.position_secs.is_finite()
    {
        return Duration::from_millis(WATCHER_INTERVAL_MS);
    }
    let fade = if p.fade_secs.is_finite() && p.fade_secs > 0.0 {
        f64::from(p.fade_secs)
    } else {
        0.0
    };
    let remaining_song = (p.duration_secs - p.position_secs).max(0.0);
    let rate = if p.speed.is_finite() {
        f64::from(p.speed.clamp(0.5, 2.0))
    } else {
        1.0
    };
    let remaining_wall = remaining_song / rate;
    let required_margin = fade + WATCHER_DEEP_MARGIN_SECS;
    if remaining_song > required_margin && remaining_wall > WATCHER_DEEP_MARGIN_SECS {
        Duration::from_millis(WATCHER_HIDDEN_DEEP_INTERVAL_MS)
    } else {
        Duration::from_millis(WATCHER_INTERVAL_MS)
    }
}

fn default_output_poll_interval(window_hidden: bool) -> Duration {
    if window_hidden {
        Duration::from_secs(DEFAULT_ROUTE_POLL_HIDDEN_SECS)
    } else {
        Duration::from_secs(DEFAULT_ROUTE_POLL_VISIBLE_SECS)
    }
}

#[inline]
fn set_platform_playback_activity(active: bool) {
    #[cfg(target_os = "macos")]
    crate::platform::macos_app::set_playback_activity(active);
    #[cfg(not(target_os = "macos"))]
    let _ = active;
}
const STALL_COOLDOWN_MS: u64 = 8_000;
const ENDED_SUPPRESS_MS: u64 = 1_400;

enum AudioThreadCmd {
    Reconnect,
    SwitchDevice(Option<String>),
    /// Suspends the CPAL/WASAPI output stream to reclaim idle RAM.
    /// `expected_wake_epoch == Some(epoch)` skips the suspend if `play()`/`play_track()`/
    /// `seek_async()` bumped `wake_epoch` after the watcher decided to idle-suspend.
    Suspend { expected_wake_epoch: Option<u64> },
}

#[inline]
fn should_apply_suspend(expected_wake_epoch: Option<u64>, current_wake_epoch: u64) -> bool {
    expected_wake_epoch.is_none_or(|exp| exp == current_wake_epoch)
}

#[inline]
fn is_pending_seek_active(pending: Option<&PendingSeek>, now: Instant) -> bool {
    pending.is_some_and(|p| {
        now.saturating_duration_since(p.started_at) < Duration::from_millis(PENDING_SEEK_STALE_MS)
    })
}

/// Defers early-probe playback when seeking past 14 s into a progressive full-file download
/// starting at byte 0 (`complete_from_zero == true`), preventing `skip_decoded_samples` from
/// clamping at 14 s and starting playback at the wrong offset.
#[inline]
fn should_defer_early_probe_for_seek(
    seeking_mid: bool,
    complete_from_zero: bool,
    origin_secs: f64,
    start_offset_secs: f64,
) -> bool {
    seeking_mid
        && complete_from_zero
        && start_offset_secs.is_finite()
        && origin_secs.is_finite()
        && (start_offset_secs - origin_secs) > 14.0
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn can_recover_unattached_playback(
    has_player: bool,
    has_track: bool,
    ended_notified: bool,
    loading_gen: u64,
    load_gen: u64,
    active_load_gen: u64,
    seek_in_flight: bool,
    seek_to_end_pending: bool,
) -> bool {
    !has_player
        && has_track
        && !ended_notified
        && loading_gen == 0
        && load_gen != 0
        && active_load_gen == load_gen
        && !seek_in_flight
        && !seek_to_end_pending
}

#[inline]
fn should_seek_to_end(allow_seek_to_end: bool, target_secs: f64, duration_secs: f64) -> bool {
    allow_seek_to_end && duration_secs.is_finite() && duration_secs > 0.0 && target_secs >= duration_secs - 0.75
}

#[inline]
fn clamp_recovery_seek_pos(raw_pos: f64, duration_secs: f64) -> f64 {
    if !raw_pos.is_finite() || raw_pos <= 0.0 {
        return 0.0;
    }
    if duration_secs.is_finite() && duration_secs > 0.0 && raw_pos >= duration_secs - 0.75 {
        if duration_secs > 1.5 {
            duration_secs - 1.5
        } else {
            0.0
        }
    } else {
        raw_pos
    }
}

/// Computes the seek offset for post-download/fallback player construction.
/// When a playing stream reset mid-playback (`stream_was_reset == true`) and fell back to a
/// complete file from byte 0, resumes from `reset_resume_pos` (if > 0.5 s) so playback does
/// not rewind backward to an earlier initial `start_offset_secs`.
#[inline]
fn compute_fallback_seek_target(
    complete_from_zero: bool,
    seeking_mid: bool,
    stream_was_reset: bool,
    start_offset_secs: f64,
    reset_resume_pos: f64,
    live_origin: f64,
) -> f64 {
    if complete_from_zero {
        if stream_was_reset && reset_resume_pos.is_finite() && reset_resume_pos > 0.5 {
            reset_resume_pos
        } else if seeking_mid && start_offset_secs.is_finite() && start_offset_secs > 0.0 {
            start_offset_secs
        } else {
            0.0
        }
    } else if seeking_mid && start_offset_secs > live_origin + 0.25 {
        (start_offset_secs - live_origin).min(14.0)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepTimerStatus {
    EndOfTrack,
    RemainingSecs(u64),
}

enum SleepTimerState {
    EndOfTrack,
    Deadline(Instant),
}

struct AutoMixBadge {
    active_until: Instant,
    bpm: Option<u16>,
    beat_matched: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PlaybackSnapshot {
    pub has_track: bool,
    pub is_playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub sleep_timer: Option<SleepTimerStatus>,
    pub ab_loop: Option<(f64, Option<f64>)>,
    pub automix_badge: Option<(Option<u16>, bool)>,
}

pub struct PlayTrackRequest {
    pub track_id: u64,
    pub duration_hint_ms: u64,
    pub prefer_hq: bool,
    pub cache_limit_mb: u64,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    /// Optional start position in seconds (`0.0` for normal start; `> 0.5` for exact resume).
    pub start_offset_secs: f64,
}

#[derive(Clone)]
pub struct PrefetchTrackHint {
    pub queue_index: usize,
    pub track_id: u64,
    pub duration_hint_ms: u64,
    pub prefer_hq: bool,
    pub cache_limit_mb: u64,
    pub client: SoundCloudClient,
}

#[derive(Clone)]
struct OutputMixer {
    mixer: Mixer,
    sample_rate: u32,
}

struct FadingOutPlayer {
    player: ManagedPlayer,
    gain: f32,
    part_path: Option<PathBuf>,
    live: Option<Arc<LiveDownload>>,
    download_cancel: Option<Arc<AtomicBool>>,
    download_abort: Option<tokio::task::AbortHandle>,
}

struct PreparedNext {
    hint: PrefetchTrackHint,
    source: ActiveSource,
    quality: StreamQuality,
    plan: TransitionPlan,
}

enum PrefetchState {
    Idle,
    Loading {
        track_id: u64,
        queue_index: usize,
        cancel: Arc<AtomicBool>,
    },
    Ready(Box<PreparedNext>),
    /// A ready prefetched track has been popped for async crossfade player construction;
    /// prevents Stage A from re-arming a duplicate prefetch for the same `load_gen` before
    /// `trigger_crossfade` swaps the player and resets the position clock, and allows
    /// `clear_prefetch` / `set_next_track_hint` to cancel the pending promotion cleanly.
    Promoting {
        track_id: u64,
        queue_index: usize,
        cancel: Arc<AtomicBool>,
    },
    Failed {
        track_id: u64,
        queue_index: usize,
    },
}

#[derive(Clone)]
struct ActiveSource {
    track_id: u64,
    cached_path: Option<PathBuf>,
    /// Live `.part` file the player is decoding from; removed when this
    /// source is replaced or stopped so incomplete seek downloads never
    /// orphan on disk.
    part_path: Option<PathBuf>,
    duration_secs: f64,
    base_offset_secs: f64,
    prefer_hq: bool,
    cache_limit_mb: u64,
    client: Option<SoundCloudClient>,
    live: Option<Arc<LiveDownload>>,
    /// Snapshot of `LiveDownload::reset_epoch()` captured when this live player opened;
    /// mismatch while `live.is_running()` suppresses premature `AudioEnded` during candidate fallback.
    live_reset_epoch: u64,
    download_cancel: Option<Arc<AtomicBool>>,
    download_abort: Option<tokio::task::AbortHandle>,
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy)]
struct PendingSeek {
    sgen: u64,
    started_at: Instant,
    committed_clock: PositionClock,
}

/// Atomic song/wall playback position anchor shared between `audio-watcher` and live UI snapshots.
#[derive(Clone, Copy, Default)]
struct PositionClock {
    song_secs: f64,
    last_wall_secs: f64,
    last_underflow_secs: f64,
}

impl PositionClock {
    fn reset(&mut self, song_secs: f64) {
        self.song_secs = song_secs.max(0.0);
        self.last_wall_secs = 0.0;
        self.last_underflow_secs = 0.0;
    }

    #[cfg(test)]
    fn peek(&self, wall_secs: f64, dur: f64, speed: f32) -> f64 {
        self.peek_with_underflow(wall_secs, 0.0, dur, speed)
    }

    fn peek_with_underflow(
        &self,
        wall_secs: f64,
        underflow_song_secs: f64,
        dur: f64,
        speed: f32,
    ) -> f64 {
        let base = advance_song_position(self.song_secs, self.last_wall_secs, wall_secs, speed);
        let delta_underflow = (underflow_song_secs - self.last_underflow_secs).max(0.0);
        let next = (base - delta_underflow).max(self.song_secs);
        if dur > 0.0 {
            next.min(dur)
        } else {
            next
        }
    }

    #[cfg(test)]
    fn advance(&mut self, wall_secs: f64, dur: f64, speed: f32) -> f64 {
        self.advance_with_underflow(wall_secs, 0.0, dur, speed)
    }

    fn advance_with_underflow(
        &mut self,
        wall_secs: f64,
        underflow_song_secs: f64,
        dur: f64,
        speed: f32,
    ) -> f64 {
        let delta_wall = (wall_secs - self.last_wall_secs).max(0.0);
        let scaled_wall = delta_wall * f64::from(speed.max(0.01));
        let delta_underflow = (underflow_song_secs - self.last_underflow_secs).max(0.0);
        let consumed_underflow = delta_underflow.min(scaled_wall);
        let next = (self.song_secs + (scaled_wall - consumed_underflow)).max(0.0);
        let clamped = if dur > 0.0 { next.min(dur) } else { next };
        self.song_secs = clamped;
        self.last_wall_secs = wall_secs;
        self.last_underflow_secs += consumed_underflow;
        clamped
    }
}

/// Computes updated song position given wall-clock playback elapsed delta and active playback speed.
pub fn advance_song_position(
    cur_song_secs: f64,
    last_wall_secs: f64,
    new_wall_secs: f64,
    speed: f32,
) -> f64 {
    let delta_wall = (new_wall_secs - last_wall_secs).max(0.0);
    (cur_song_secs + delta_wall * f64::from(speed.max(0.01))).max(0.0)
}

/// Detects cached 30-second preview snippets masquerading as full tracks when the full length is known.
pub fn is_poisoned_preview_cache(
    fallback_duration_secs: f64,
    decoded_duration_secs: Option<f64>,
) -> bool {
    fallback_duration_secs >= 50.0 && decoded_duration_secs.is_some_and(|d| d > 0.0 && d <= 34.0)
}

/// Checks whether the currently attached `Player` was built against a superseded `Mixer`.
pub fn is_player_mixer_stale(
    has_track: bool,
    device_ready: bool,
    device_error: bool,
    device_suspended: bool,
    player_mixer_gen: u64,
    live_mixer_gen: u64,
) -> bool {
    has_track
        && device_ready
        && !device_error
        && !device_suspended
        && live_mixer_gen > 0
        && player_mixer_gen != live_mixer_gen
}

/// Returns `true` only when a loaded track is actively playing (not paused/empty),
/// ensuring idle or paused sessions still suspend audio output after inactivity even if
/// the output device previously errored (preventing endless 4s CPAL/ALSA reconnect polls).
pub fn should_keep_audio_awake(has_track: bool, playing: bool) -> bool {
    has_track && playing
}

/// A–B segment loop bounds in seconds: `(point_a, optional_point_b)`.
pub type AbLoopRange = Option<(f64, Option<f64>)>;

/// Streaming low-RAM audio engine backed by `rodio` + `cpal` + lock-free 10-band EQ.
///
/// Architectural guarantees:
/// - Never calls `rodio::Player::try_seek()` (eliminating the real-time audio callback deadlock);
///   all seeks decode/position synchronously on `spawn_blocking` *before* `Player::append`.
/// - Never holds `self.player` Mutex across blocking I/O or waits.
/// - Drops stale WASAPI sinks asynchronously and auto-recovers output streams with backoff.
#[derive(Clone)]
pub struct AudioEngine {
    rt: tokio::runtime::Handle,
    player: Arc<Mutex<Option<ManagedPlayer>>>,
    mixer: Arc<Mutex<OutputMixer>>,
    mixer_gen: Arc<AtomicU64>,
    player_mixer_gen: Arc<AtomicU64>,
    volume: Arc<Mutex<f32>>,
    speed: Arc<Mutex<f32>>,
    selected_device: Arc<Mutex<Option<String>>>,
    eq_params: Arc<EqParams>,
    time_pitch: Arc<TimePitchParams>,
    fx: MasterFxHandles,
    sleep_timer: Arc<Mutex<Option<SleepTimerState>>>,
    ab_loop: Arc<Mutex<AbLoopRange>>,
    automix_badge: Arc<Mutex<Option<AutoMixBadge>>>,
    active: Arc<Mutex<Option<ActiveSource>>>,
    position_clock: Arc<Mutex<PositionClock>>,
    pending_seek: Arc<Mutex<Option<PendingSeek>>>,
    has_track: Arc<AtomicBool>,
    ended_notified: Arc<AtomicBool>,
    suppress_ended_until_ms: Arc<AtomicU64>,
    device_ready: Arc<AtomicBool>,
    device_error: Arc<AtomicBool>,
    device_suspended: Arc<AtomicBool>,
    device_reconnected: Arc<AtomicBool>,
    /// Monotonic epoch bumped by playback/seek wake commands to invalidate racing idle `Suspend` commands.
    wake_epoch: Arc<AtomicU64>,
    /// Sequence-counted condvar wakeup `(Mutex<wake_seq>, Condvar)` so control commands
    /// and UI restores firing between watcher evaluation and `wait_timeout` are never lost.
    watcher_wake: Arc<(Mutex<u64>, Condvar)>,
    load_gen: Arc<AtomicU64>,
    active_load_gen: Arc<AtomicU64>,
    load_gen_notify: Arc<tokio::sync::Notify>,
    loading_gen: Arc<AtomicU64>,
    seek_gen: Arc<AtomicU64>,
    /// `seek_gen` value when a seek-to-end is waiting out `ENDED_SUPPRESS_MS` before firing
    /// `AudioEnded`; prevents `recover_unattached_playback` from cancelling track completion.
    seek_to_end_gen: Arc<AtomicU64>,
    transition_mode: Arc<AtomicU8>,
    transition_secs_bits: Arc<AtomicU32>,
    transition_gen: Arc<AtomicU64>,
    crossfade_wake: Arc<tokio::sync::Notify>,
    prefetch_part_seq: Arc<AtomicU64>,
    fade_in_gain_bits: Arc<AtomicU32>,
    fade_in_nudge: Arc<Mutex<Option<Arc<AtomicU32>>>>,
    next_track_hint: Arc<Mutex<Option<PrefetchTrackHint>>>,
    prefetch: Arc<Mutex<PrefetchState>>,
    fading_out: Arc<Mutex<Option<FadingOutPlayer>>>,
    audio_tx: Sender<AudioThreadCmd>,
    bg_tx: Arc<Mutex<Option<CbSender<BgAction>>>>,
    hidden_trim_notify: Arc<Mutex<Option<HiddenTrimFn>>>,
    window_hidden: Arc<AtomicBool>,
    event_tx: CbSender<AppEvent>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
    cast: Arc<CastManager>,
    pub cache: AudioCache,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn drop_sink_detached(
    sink: Option<MixerDeviceSink>,
    trim_when_hidden_and_suspended: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
) {
    if let Some(s) = sink {
        let _ = std::thread::Builder::new()
            .name("audio-sink-drop".into())
            .spawn(move || {
                drop(s);
                if let Some((hidden, suspended)) = trim_when_hidden_and_suspended {
                    if hidden.load(Ordering::Acquire) && suspended.load(Ordering::Acquire) {
                        crate::platform::trim_process_memory();
                    }
                }
            });
    }
}

fn notify_watcher_wake(wake: &(Mutex<u64>, Condvar)) {
    let mut seq = lock_unpoisoned(&wake.0);
    *seq = seq.wrapping_add(1);
    wake.1.notify_all();
}

fn make_sink_fatal_callback(
    tx: &Sender<AudioThreadCmd>,
    err_flag: &Arc<AtomicBool>,
    ready_flag: &Arc<AtomicBool>,
    wake_thread: &Arc<(Mutex<u64>, Condvar)>,
) -> impl Fn() + Send + Sync + Clone + 'static {
    let tx = tx.clone();
    let err_flag = err_flag.clone();
    let ready_flag = ready_flag.clone();
    let wake_thread = wake_thread.clone();
    move || {
        err_flag.store(true, Ordering::Release);
        ready_flag.store(false, Ordering::Release);
        let _ = tx.send(AudioThreadCmd::Reconnect);
        notify_watcher_wake(&wake_thread);
    }
}

impl AudioEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rt: tokio::runtime::Handle,
        cache_dir: PathBuf,
        initial_volume: f32,
        initial_speed: f32,
        initial_pitch: f32,
        initial_device: Option<String>,
        eq_params: Arc<EqParams>,
        event_tx: CbSender<AppEvent>,
        window_hidden: Arc<AtomicBool>,
        repaint_notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<AudioThreadCmd>();
        let device_ready = Arc::new(AtomicBool::new(false));
        let device_error = Arc::new(AtomicBool::new(false));
        let device_suspended = Arc::new(AtomicBool::new(false));
        let device_reconnected = Arc::new(AtomicBool::new(false));
        let wake_epoch = Arc::new(AtomicU64::new(0));
        let watcher_wake = Arc::new((Mutex::new(0u64), Condvar::new()));

        let (silent_mixer, _silent_out) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        );
        let shared_mixer = Arc::new(Mutex::new(OutputMixer {
            mixer: silent_mixer,
            sample_rate: 48_000,
        }));
        let mixer_gen = Arc::new(AtomicU64::new(0));
        let player_mixer_gen = Arc::new(AtomicU64::new(0));
        let selected_device = Arc::new(Mutex::new(initial_device.clone()));

        let mixer_thread = shared_mixer.clone();
        let mgen_thread = mixer_gen.clone();
        let ready_thread = device_ready.clone();
        let err_thread = device_error.clone();
        let suspended_thread = device_suspended.clone();
        let reconn_thread = device_reconnected.clone();
        let wake_epoch_thread = wake_epoch.clone();
        let wake_thread = watcher_wake.clone();
        let tx_thread = cmd_tx.clone();
        let dev_thread = selected_device.clone();
        let hidden_thread = window_hidden.clone();
        let ev_out_thread = event_tx.clone();
        let rep_out_thread = repaint_notify.clone();

        let _ = std::thread::Builder::new()
            .name("audio-output".into())
            .spawn(move || {
                crate::audio::priority::promote_audio_worker_thread();
                let mut sink: Option<MixerDeviceSink> = None;
                let mut need_open = true;
                let mut is_reconnect_open = false;
                let mut fail_streak: u32 = 0;
                let mut last_reconnect = Instant::now() - Duration::from_secs(10);
                let mut last_reported_err: Option<String> = None;

                loop {
                    if sink.is_none() && need_open && !suspended_thread.load(Ordering::Acquire) {
                        if is_reconnect_open {
                            std::thread::sleep(Duration::from_millis(80));
                        }
                        let wanted = lock_unpoisoned(&dev_thread).clone();
                        let fatal_cb = make_sink_fatal_callback(
                            &tx_thread,
                            &err_thread,
                            &ready_thread,
                            &wake_thread,
                        );
                        match open_device_sink_resilient(wanted.as_deref(), fatal_cb) {
                            Ok(new_sink) => {
                                let out_sr = new_sink.config().sample_rate().get();
                                {
                                    let mut mg = lock_unpoisoned(&mixer_thread);
                                    *mg = OutputMixer {
                                        mixer: new_sink.mixer().clone(),
                                        sample_rate: out_sr,
                                    };
                                    mgen_thread.fetch_add(1, Ordering::AcqRel);
                                }
                                sink = Some(new_sink);
                                need_open = false;
                                is_reconnect_open = false;
                                fail_streak = 0;
                                last_reported_err = None;
                                suspended_thread.store(false, Ordering::Release);
                                err_thread.store(false, Ordering::Release);
                                ready_thread.store(true, Ordering::Release);
                                reconn_thread.store(true, Ordering::Release);
                                notify_watcher_wake(&wake_thread);
                            }
                            Err(err_msg) => {
                                ready_thread.store(false, Ordering::Release);
                                err_thread.store(true, Ordering::Release);
                                need_open = true;
                                is_reconnect_open = false;
                                fail_streak = fail_streak.saturating_add(1);
                                if last_reported_err.as_deref() != Some(err_msg.as_str()) {
                                    eprintln!("[audio] {err_msg}");
                                    last_reported_err = Some(err_msg.clone());
                                    let _ = ev_out_thread.send(AppEvent::AudioOutputError(err_msg));
                                    if !hidden_thread.load(Ordering::Acquire) {
                                        (rep_out_thread)();
                                    }
                                }
                            }
                        }
                    }

                    let first_cmd =
                        if sink.is_some() || !need_open || suspended_thread.load(Ordering::Acquire)
                        {
                            match cmd_rx.recv() {
                                Ok(c) => Some(c),
                                Err(_) => break,
                            }
                        } else {
                            let wait_ms = reconnect_backoff_ms(fail_streak.saturating_sub(1));
                            match cmd_rx.recv_timeout(Duration::from_millis(wait_ms)) {
                                Ok(c) => Some(c),
                                Err(RecvTimeoutError::Timeout) => continue,
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                        };

                    let mut commands = Vec::with_capacity(4);
                    if let Some(c) = first_cmd {
                        commands.push(c);
                    }
                    while let Ok(more) = cmd_rx.try_recv() {
                        commands.push(more);
                    }

                    for cmd in commands {
                        let was_suspended = suspended_thread.load(Ordering::Acquire);
                        match cmd {
                            AudioThreadCmd::Suspend {
                                expected_wake_epoch,
                            } => {
                                if !should_apply_suspend(
                                    expected_wake_epoch,
                                    wake_epoch_thread.load(Ordering::Acquire),
                                ) {
                                    continue;
                                }
                                // Use SeqCst on the Dekker handshake (`device_suspended` <->
                                // `wake_epoch`) so ARM64/weak-memory CPUs cannot reorder the
                                // store+load pair and miss the 0 ms wake notification.
                                suspended_thread.store(true, Ordering::SeqCst);
                                ready_thread.store(false, Ordering::Release);
                                err_thread.store(false, Ordering::Release);
                                if sink.is_some() {
                                    drop_sink_detached(
                                        sink.take(),
                                        Some((hidden_thread.clone(), suspended_thread.clone())),
                                    );
                                }
                                need_open = false;
                                is_reconnect_open = false;
                                fail_streak = 0;
                                // If `play()` / `play_track()` raced between the epoch check above
                                // and `suspended_thread.store(true)` (seeing `device_suspended ==
                                // false`), immediately wake the watcher so it self-heals in 0 ms.
                                if expected_wake_epoch.is_some_and(|exp| {
                                    wake_epoch_thread.load(Ordering::SeqCst) != exp
                                }) {
                                    notify_watcher_wake(&wake_thread);
                                }
                            }
                            AudioThreadCmd::Reconnect => {
                                if !was_suspended
                                    && last_reconnect.elapsed() < Duration::from_millis(350)
                                    && !err_thread.load(Ordering::Acquire)
                                    && sink.is_some()
                                {
                                    continue;
                                }
                                last_reconnect = Instant::now();
                                let had_sink = sink.is_some();
                                drop_sink_detached(sink.take(), None);
                                ready_thread.store(false, Ordering::Release);
                                suspended_thread.store(false, Ordering::Release);
                                need_open = true;
                                is_reconnect_open = had_sink && !was_suspended;
                                fail_streak = 0;
                            }
                            AudioThreadCmd::SwitchDevice(new_dev) => {
                                *lock_unpoisoned(&dev_thread) = new_dev;
                                drop_sink_detached(sink.take(), None);
                                ready_thread.store(false, Ordering::Release);
                                suspended_thread.store(false, Ordering::Release);
                                err_thread.store(false, Ordering::Release);
                                need_open = true;
                                is_reconnect_open = false;
                                fail_streak = 0;
                            }
                        }
                    }
                }
            });

        let time_pitch = Arc::new(TimePitchParams::default());
        time_pitch.set_speed(initial_speed);
        time_pitch.set_pitch_semitones(initial_pitch);

        let sleep_timer: Arc<Mutex<Option<SleepTimerState>>> = Arc::new(Mutex::new(None));
        let bg_tx: Arc<Mutex<Option<CbSender<BgAction>>>> = Arc::new(Mutex::new(None));
        let load_gen = Arc::new(AtomicU64::new(0));
        let cast_sleep = sleep_timer.clone();
        let cast_hidden = window_hidden.clone();
        let cast_bg = bg_tx.clone();
        let cast_ev = event_tx.clone();
        let cast_rep = repaint_notify.clone();
        let cast = Arc::new(CastManager::new(
            rt.clone(),
            load_gen.clone(),
            event_tx.clone(),
            repaint_notify.clone(),
            Arc::new(move || {
                let end_on_sleep = matches!(
                    *lock_unpoisoned(&cast_sleep),
                    Some(SleepTimerState::EndOfTrack)
                );
                if end_on_sleep {
                    *lock_unpoisoned(&cast_sleep) = None;
                    if cast_hidden.load(Ordering::Acquire) {
                        if let Some(ref tx) = *lock_unpoisoned(&cast_bg) {
                            let _ = tx.send(BgAction::Pause);
                        }
                    } else {
                        let _ = cast_ev.send(AppEvent::SleepTimerTriggered);
                        (cast_rep)();
                    }
                    return;
                }
                if cast_hidden.load(Ordering::Acquire) {
                    if let Some(ref tx) = *lock_unpoisoned(&cast_bg) {
                        let _ = tx.send(BgAction::AudioEnded);
                    }
                } else {
                    let _ = cast_ev.send(AppEvent::AudioEnded);
                    (cast_rep)();
                }
            }),
        ));

        let fx = MasterFxHandles::with_params(eq_params.clone(), time_pitch.clone());
        let engine = Self {
            rt,
            player: Arc::new(Mutex::new(None)),
            mixer: shared_mixer,
            mixer_gen,
            player_mixer_gen,
            volume: Arc::new(Mutex::new(initial_volume.clamp(0.0, 1.0))),
            speed: Arc::new(Mutex::new(initial_speed.clamp(0.5, 2.0))),
            selected_device,
            eq_params,
            time_pitch,
            fx,
            sleep_timer,
            ab_loop: Arc::new(Mutex::new(None)),
            automix_badge: Arc::new(Mutex::new(None)),
            active: Arc::new(Mutex::new(None)),
            position_clock: Arc::new(Mutex::new(PositionClock::default())),
            pending_seek: Arc::new(Mutex::new(None)),
            has_track: Arc::new(AtomicBool::new(false)),
            ended_notified: Arc::new(AtomicBool::new(false)),
            suppress_ended_until_ms: Arc::new(AtomicU64::new(0)),
            device_ready,
            device_error,
            device_suspended,
            device_reconnected,
            wake_epoch,
            watcher_wake,
            load_gen,
            active_load_gen: Arc::new(AtomicU64::new(0)),
            load_gen_notify: Arc::new(tokio::sync::Notify::new()),
            loading_gen: Arc::new(AtomicU64::new(0)),
            seek_gen: Arc::new(AtomicU64::new(0)),
            seek_to_end_gen: Arc::new(AtomicU64::new(0)),
            transition_mode: Arc::new(AtomicU8::new(TransitionMode::AutoMix.as_u8())),
            transition_secs_bits: Arc::new(AtomicU32::new(5.0f32.to_bits())),
            transition_gen: Arc::new(AtomicU64::new(0)),
            crossfade_wake: Arc::new(tokio::sync::Notify::new()),
            prefetch_part_seq: Arc::new(AtomicU64::new(1)),
            fade_in_gain_bits: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            fade_in_nudge: Arc::new(Mutex::new(None)),
            next_track_hint: Arc::new(Mutex::new(None)),
            prefetch: Arc::new(Mutex::new(PrefetchState::Idle)),
            fading_out: Arc::new(Mutex::new(None)),
            audio_tx: cmd_tx,
            bg_tx,
            hidden_trim_notify: Arc::new(Mutex::new(None)),
            window_hidden,
            event_tx,
            repaint_notify,
            cast,
            cache: AudioCache::new(cache_dir),
        };

        engine.spawn_watcher();
        engine
    }

    pub fn attach_headless_tx(&self, tx: CbSender<BgAction>) {
        *lock_unpoisoned(&self.bg_tx) = Some(tx);
    }

    pub fn attach_hidden_trim(&self, cb: HiddenTrimFn) {
        *lock_unpoisoned(&self.hidden_trim_notify) = Some(cb);
    }

    fn notify_hidden_trim(&self, delay: Duration) {
        if !self.window_hidden.load(Ordering::Acquire) {
            return;
        }
        let cb = lock_unpoisoned(&self.hidden_trim_notify).clone();
        if let Some(notify) = cb {
            notify(delay);
        }
    }

    pub fn is_casting(&self) -> bool {
        self.cast.is_active()
    }

    pub fn cast_state(&self) -> CastConnectionState {
        self.cast.connection_state()
    }

    /// Connects a Wi-Fi speaker, suspends local CPAL/WASAPI output to save RAM/CPU,
    /// and optionally hands off the currently loaded track at its playback position.
    pub fn connect_cast(
        &self,
        device: CastDevice,
        client: SoundCloudClient,
        current_req: Option<PlayTrackRequest>,
    ) -> Result<Option<u64>, String> {
        let resume_pos = if current_req.is_some() {
            self.snapshot().position_secs
        } else {
            0.0
        };
        let vol = *lock_unpoisoned(&self.volume);
        self.stop_local_only();
        let _ = self.audio_tx.send(AudioThreadCmd::Suspend {
            expected_wake_epoch: None,
        });
        self.cast.connect(device, vol)?;
        let gen = current_req.map(|req| {
            self.cast
                .load_track(client, self.cache.clone(), req, resume_pos)
        });
        Ok(gen)
    }

    /// Disconnects the active Wi-Fi speaker (dropping sockets & relay server) and optionally
    /// hands playback back to the local output device at the speaker's current position.
    pub fn disconnect_cast(
        &self,
        resume_client: Option<SoundCloudClient>,
        resume_req: Option<PlayTrackRequest>,
    ) -> Option<u64> {
        let handoff = self.cast.active_playback_for_handoff();
        self.cast.disconnect();
        if let (Some((_tid, pos, was_playing)), Some(client), Some(req)) =
            (handoff, resume_client, resume_req)
        {
            if was_playing {
                return Some(self.play_track_from_offset(client, req, pos));
            }
        }
        set_platform_playback_activity(false);
        self.wake_watcher();
        None
    }

    fn wake_watcher(&self) {
        notify_watcher_wake(&self.watcher_wake);
    }

    fn maybe_idle_suspend(&self, idle_since: &mut Option<Instant>, expected_wake_epoch: u64) {
        let started = idle_since.get_or_insert_with(Instant::now);
        if started.elapsed() >= Duration::from_secs(MACOS_APP_NAP_GRACE_SECS) {
            set_platform_playback_activity(false);
        }
        if !self.device_suspended.load(Ordering::Acquire)
            && started.elapsed() >= Duration::from_secs(AUDIO_IDLE_SUSPEND_SECS)
        {
            self.clear_prefetch();
            let _ = self.audio_tx.send(AudioThreadCmd::Suspend {
                expected_wake_epoch: Some(expected_wake_epoch),
            });
            *idle_since = None;
        }
    }

    /// Wakes `audio-watcher` immediately when restoring the window from Tray/Minimize so
    /// adaptive `2000 ms` background pacing drops straight back to `450 ms`.
    pub fn wake_for_ui_restore(&self) {
        self.wake_watcher();
    }

    fn bump_load_gen(&self) -> u64 {
        let generation = self.load_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.load_gen_notify.notify_waiters();
        generation
    }

    fn abort_active_live(&self) {
        if let Some(ref mut act) = *lock_unpoisoned(&self.active) {
            if let Some(cancel) = act.download_cancel.take() {
                cancel.store(true, Ordering::Release);
            }
            if let Some(abort) = act.download_abort.take() {
                abort.abort();
            }
            if let Some(live) = act.live.take() {
                live.abort();
            }
        }
    }

    fn spawn_watcher(&self) {
        let engine = self.clone();
        let _ = std::thread::Builder::new()
            .name("audio-watcher".into())
            .spawn(move || {
                let mut last_pos_ms = 0u64;
                let mut last_progress = Instant::now();
                let mut stall_cooldown = Instant::now();
                let mut default_output_sig = if should_poll_default_output_route() {
                    default_output_signature()
                } else {
                    None
                };
                let poll_default_route = should_poll_default_output_route();
                let mut default_output_check = Instant::now();
                let mut active_playing = false;
                let mut active_sleep_interval = Duration::from_millis(WATCHER_INTERVAL_MS);
                let mut seen_wake_seq = *lock_unpoisoned(&engine.watcher_wake.0);
                let mut idle_since: Option<Instant> = None;
                let mut suspend_heal_cooldown = Instant::now() - Duration::from_secs(10);
                let mut last_ab_seek = Instant::now() - Duration::from_secs(5);

                loop {
                    // Periodically drop reclaimed Space Reverb / TimePitch buffers off the audio
                    // thread and fulfill rare crossfade supply requests cleanly.
                    engine.service_fx_buffers();

                    {
                        let guard = lock_unpoisoned(&engine.watcher_wake.0);
                        // Only enter `wait`/`wait_timeout` if no control command or UI restore
                        // bumped `watcher_wake` while we evaluated state on the prior iteration.
                        if *guard == seen_wake_seq {
                            let guard = if active_playing {
                                engine
                                    .watcher_wake
                                    .1
                                    .wait_timeout(guard, active_sleep_interval)
                                    .unwrap_or_else(|e| e.into_inner())
                                    .0
                            } else if engine.device_suspended.load(Ordering::Acquire)
                                && !engine.device_reconnected.load(Ordering::Acquire)
                                && engine.loading_gen.load(Ordering::Acquire) == 0
                            {
                                // Zero-wakeup deep idle sleep once CPAL/WASAPI stream is suspended.
                                engine
                                    .watcher_wake
                                    .1
                                    .wait(guard)
                                    .unwrap_or_else(|e| e.into_inner())
                            } else {
                                engine
                                    .watcher_wake
                                    .1
                                    .wait_timeout(
                                        guard,
                                        Duration::from_millis(WATCHER_IDLE_INTERVAL_MS),
                                    )
                                    .unwrap_or_else(|e| e.into_inner())
                                    .0
                            };
                            seen_wake_seq = *guard;
                        } else {
                            seen_wake_seq = *guard;
                        }
                    }

                    engine.service_fx_buffers();

                    if engine.loading_gen.load(Ordering::Acquire) != 0 {
                        active_sleep_interval = Duration::from_millis(WATCHER_INTERVAL_MS);
                        set_platform_playback_activity(true);
                        idle_since = None;
                        last_progress = Instant::now();
                        continue;
                    }

                    let seek_in_flight = is_pending_seek_active(
                        lock_unpoisoned(&engine.pending_seek).as_ref(),
                        Instant::now(),
                    );
                    if seek_in_flight {
                        active_sleep_interval = Duration::from_millis(WATCHER_INTERVAL_MS);
                        idle_since = None;
                        last_progress = Instant::now();
                        continue;
                    }

                    let loop_wake_epoch = engine.wake_epoch.load(Ordering::Acquire);

                    let mixer_stale = is_player_mixer_stale(
                        engine.has_track.load(Ordering::Acquire),
                        engine.device_ready.load(Ordering::Acquire),
                        engine.device_error.load(Ordering::Acquire),
                        engine.device_suspended.load(Ordering::Acquire),
                        engine.player_mixer_gen.load(Ordering::Acquire),
                        engine.mixer_gen.load(Ordering::Acquire),
                    );
                    if engine.device_reconnected.swap(false, Ordering::Acquire) || mixer_stale {
                        idle_since = None;
                        engine.reload_on_current_device();
                    }

                    if !engine.has_track.load(Ordering::Relaxed) {
                        active_playing = false;
                        last_pos_ms = 0;
                        last_progress = Instant::now();
                        if !engine.cast.is_active() && lock_unpoisoned(&engine.fading_out).is_none()
                        {
                            engine.maybe_idle_suspend(&mut idle_since, loop_wake_epoch);
                        }
                        continue;
                    }

                    let snapshot = {
                        let guard = lock_unpoisoned(&engine.player);
                        match guard.as_ref() {
                            None => None,
                            Some(p) if p.empty() => Some((true, 0.0, 0.0, !p.is_paused())),
                            Some(p) => Some((
                                false,
                                p.get_pos().as_secs_f64(),
                                p.underflow_song_secs(),
                                !p.is_paused(),
                            )),
                        }
                    };

                    let Some((is_empty, wall_secs, underflow_secs, playing)) = snapshot else {
                        active_playing = false;
                        if !engine.cast.is_active() && lock_unpoisoned(&engine.fading_out).is_none()
                        {
                            engine.maybe_idle_suspend(&mut idle_since, loop_wake_epoch);
                        }
                        continue;
                    };
                    active_playing = !is_empty && playing;
                    // Suppress idle suspension and premature `AudioEnded` while a reset
                    // candidate fallback is downloading OR finalized and decoding into a
                    // replacement player (`act.live` is cleared once `commit_player` installs
                    // Candidate B, or when Candidate B fails/aborts).
                    let live_fallback_in_progress = is_empty
                        && lock_unpoisoned(&engine.active).as_ref().is_some_and(|act| {
                            act.live.as_ref().is_some_and(|live| {
                                live.reset_epoch() != act.live_reset_epoch
                                    && !live.is_aborted()
                                    && !live.is_failed()
                            })
                        });
                    if should_keep_audio_awake(
                        true,
                        playing
                            && (!is_empty
                                || live_fallback_in_progress
                                || engine.device_error.load(Ordering::Acquire)),
                    ) {
                        // Never suspend the audio thread or allow macOS App Nap while playback
                        // is active, falling back after a reset, or recovering from a device glitch.
                        set_platform_playback_activity(true);
                        idle_since = None;
                        if engine.device_suspended.load(Ordering::Acquire)
                            && Instant::now() >= suspend_heal_cooldown
                        {
                            engine.suppress_ended();
                            let _ = engine.audio_tx.send(AudioThreadCmd::Reconnect);
                            suspend_heal_cooldown = Instant::now() + Duration::from_millis(500);
                        }
                    } else if lock_unpoisoned(&engine.fading_out).is_none() {
                        engine.maybe_idle_suspend(&mut idle_since, loop_wake_epoch);
                    }

                    // Poll default route only while actively playing (3s visible, 30s hidden in
                    // Tray/Taskbar since physical unplugs already reconnect immediately via
                    // WASAPI stream invalidation) and skip on Linux PipeWire/PulseAudio.
                    let route_poll_interval =
                        default_output_poll_interval(engine.window_hidden.load(Ordering::Acquire));
                    if active_playing
                        && poll_default_route
                        && default_output_check.elapsed() >= route_poll_interval
                    {
                        default_output_check = Instant::now();
                        let using_system_default = lock_unpoisoned(&engine.selected_device)
                            .as_deref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true);
                        if using_system_default {
                            let current_default = default_output_signature();
                            if current_default != default_output_sig {
                                default_output_sig = current_default;
                                engine.device_error.store(true, Ordering::Release);
                                engine.device_ready.store(false, Ordering::Release);
                                let _ = engine.audio_tx.send(AudioThreadCmd::Reconnect);
                            } else {
                                default_output_sig = current_default;
                            }
                        }
                    }

                    if is_empty {
                        let end_on_sleep = matches!(
                            *lock_unpoisoned(&engine.sleep_timer),
                            Some(SleepTimerState::EndOfTrack)
                        );
                        let suppressed =
                            now_ms() < engine.suppress_ended_until_ms.load(Ordering::Relaxed);
                        if !live_fallback_in_progress
                            && !engine.device_error.load(Ordering::Acquire)
                            && !engine.device_suspended.load(Ordering::Acquire)
                            && !suppressed
                            && !engine.ended_notified.swap(true, Ordering::Relaxed)
                        {
                            if end_on_sleep {
                                *lock_unpoisoned(&engine.sleep_timer) = None;
                                engine.pause();
                                engine.notify_sleep_timer_paused();
                            } else if engine.window_hidden.load(Ordering::Acquire) {
                                if let Some(ref tx) = *lock_unpoisoned(&engine.bg_tx) {
                                    let _ = tx.send(BgAction::AudioEnded);
                                }
                            } else {
                                let _ = engine.event_tx.send(AppEvent::AudioEnded);
                                (engine.repaint_notify)();
                            }
                        }
                        continue;
                    }

                    let speed = *lock_unpoisoned(&engine.speed);
                    let dur = lock_unpoisoned(&engine.active)
                        .as_ref()
                        .map(|a| a.duration_secs)
                        .unwrap_or(0.0);
                    let updated_song_secs = lock_unpoisoned(&engine.position_clock)
                        .advance_with_underflow(wall_secs, underflow_secs, dur, speed);

                    let pos_ms = (updated_song_secs * 1000.0) as u64;
                    if playing {
                        // Enforce A-B loop repeat before crossfade transition checks.
                        let ab_jump = {
                            let guard = lock_unpoisoned(&engine.ab_loop);
                            match *guard {
                                Some((a, Some(b)))
                                    if updated_song_secs >= b
                                        && last_ab_seek.elapsed() >= Duration::from_millis(750) =>
                                {
                                    Some(a)
                                }
                                _ => None,
                            }
                        };
                        if let Some(target_a) = ab_jump {
                            let client_opt = lock_unpoisoned(&engine.active)
                                .as_ref()
                                .and_then(|a| a.client.clone());
                            if let Some(client) = client_opt {
                                last_ab_seek = Instant::now();
                                engine.seek_async(client, target_a);
                                continue;
                            }
                        }

                        // Trigger Sleep Timer smooth 2.4s fade-out once deadline elapses.
                        let deadline_hit = {
                            let mut st = lock_unpoisoned(&engine.sleep_timer);
                            if matches!(*st, Some(SleepTimerState::Deadline(dl)) if Instant::now() >= dl)
                            {
                                *st = None;
                                true
                            } else {
                                false
                            }
                        };
                        if deadline_hit {
                            engine.trigger_sleep_fade_out();
                        }

                        engine.check_transition_watcher(updated_song_secs);

                        let fade_secs = if TransitionMode::from_u8(
                            engine.transition_mode.load(Ordering::Acquire),
                        ) == TransitionMode::Off
                        {
                            0.0
                        } else {
                            f32::from_bits(engine.transition_secs_bits.load(Ordering::Acquire))
                        };
                        active_sleep_interval =
                            compute_active_watcher_interval(WatcherSleepInput {
                                window_hidden: engine.window_hidden.load(Ordering::Acquire),
                                has_ab_loop: lock_unpoisoned(&engine.ab_loop).is_some(),
                                has_sleep_timer: lock_unpoisoned(&engine.sleep_timer).is_some(),
                                has_fading_out: lock_unpoisoned(&engine.fading_out).is_some(),
                                duration_secs: dur,
                                position_secs: updated_song_secs,
                                speed,
                                fade_secs,
                            });
                    } else {
                        active_sleep_interval = Duration::from_millis(WATCHER_INTERVAL_MS);
                    }
                    let now = Instant::now();
                    if !playing || pos_ms > last_pos_ms || pos_ms < last_pos_ms.saturating_sub(500)
                    {
                        last_pos_ms = pos_ms;
                        last_progress = now;
                        continue;
                    }

                    if now < stall_cooldown
                        || is_stream_waiting()
                        || engine.device_error.load(Ordering::Acquire)
                        || engine.device_suspended.load(Ordering::Acquire)
                    {
                        last_progress = now;
                        continue;
                    }

                    if now.duration_since(last_progress).as_millis() as u64 > STALL_THRESHOLD_MS {
                        let _ = engine.audio_tx.send(AudioThreadCmd::Reconnect);
                        stall_cooldown = now + Duration::from_millis(STALL_COOLDOWN_MS);
                        last_progress = now;
                    }
                }
            });
    }

    fn checkout_mixer(&self) -> (Mixer, u32, u64) {
        let guard = lock_unpoisoned(&self.mixer);
        let mgen = self.mixer_gen.load(Ordering::Acquire);
        (guard.mixer.clone(), guard.sample_rate, mgen)
    }

    async fn ensure_output_ready(&self) {
        self.wake_epoch.fetch_add(1, Ordering::SeqCst);
        if !self.device_ready.load(Ordering::Acquire)
            || self.device_error.load(Ordering::Acquire)
            || self.device_suspended.load(Ordering::SeqCst)
        {
            let _ = self.audio_tx.send(AudioThreadCmd::Reconnect);
        }
        let deadline = Instant::now() + Duration::from_millis(DEVICE_INIT_WAIT_MS);
        while (!self.device_ready.load(Ordering::Acquire)
            || self.device_error.load(Ordering::Acquire)
            || self.device_suspended.load(Ordering::Acquire))
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn suppress_ended(&self) {
        self.suppress_ended_until_ms
            .store(now_ms() + ENDED_SUPPRESS_MS, Ordering::Relaxed);
    }

    fn clear_loading_if(&self, generation: u64) {
        let _ =
            self.loading_gen
                .compare_exchange(generation, 0, Ordering::Release, Ordering::Relaxed);
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_player(
        &self,
        generation: u64,
        expected_seek_gen: Option<u64>,
        new_player: ManagedPlayer,
        meta: ActiveSource,
        initial_pos_secs: f64,
        mixer_gen: u64,
    ) -> bool {
        self.commit_player_inner(
            generation,
            expected_seek_gen,
            new_player,
            meta,
            initial_pos_secs,
            mixer_gen,
            None,
        )
    }

    /// Commits a reset-fallback replacement player built paused (`start_paused = true`),
    /// atomically applying the latest pause/play state from the outgoing player (falling back
    /// to `fallback_paused` if no outgoing player remains) and waking output if suspended.
    #[allow(clippy::too_many_arguments)]
    fn commit_replacement_player(
        &self,
        generation: u64,
        expected_seek_gen: Option<u64>,
        new_player: ManagedPlayer,
        meta: ActiveSource,
        initial_pos_secs: f64,
        mixer_gen: u64,
        fallback_paused: bool,
    ) -> bool {
        self.commit_player_inner(
            generation,
            expected_seek_gen,
            new_player,
            meta,
            initial_pos_secs,
            mixer_gen,
            Some(fallback_paused),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_player_inner(
        &self,
        generation: u64,
        expected_seek_gen: Option<u64>,
        new_player: ManagedPlayer,
        mut meta: ActiveSource,
        initial_pos_secs: f64,
        mixer_gen: u64,
        fallback_paused: Option<bool>,
    ) -> bool {
        let (old_player, old_active, stale_part, wake_output) = {
            // Strict global lock order: `active` -> `player`. Re-verify `load_gen`
            // (and optional `seek_gen`) atomically under both locks so a stale load or
            // seek can never resurrect an older track or abort a newer download.
            let mut active = lock_unpoisoned(&self.active);
            let mut player = lock_unpoisoned(&self.player);
            let gen_ok = self.load_gen.load(Ordering::Acquire) == generation;
            let seek_ok = expected_seek_gen.is_none_or(|sg| {
                self.seek_gen.load(Ordering::Acquire) == sg
                    && self.active_load_gen.load(Ordering::Acquire) == generation
            });
            if !gen_ok || !seek_ok {
                if expected_seek_gen.is_none() {
                    self.clear_loading_if(generation);
                }
                // Preserve any `.part` path still referenced by the currently active source
                // so a rejected replacement never deletes an in-use file.
                if active.as_ref().and_then(|a| a.part_path.as_deref()) == meta.part_path.as_deref()
                {
                    meta.part_path = None;
                }
                drop(player);
                drop(active);
                new_player.stop();
                drop(new_player);
                self.discard_active_source(meta);
                return false;
            }
            let mut wake_output = false;
            if let Some(default_paused) = fallback_paused {
                // Re-read current volume + fade-in gain under lock (`volume` is always a leaf
                // lock) so mute/volume changes issued during blocking decode are never lost.
                let base_vol = perceptual_volume_gain(*lock_unpoisoned(&self.volume));
                let in_gain = f32::from_bits(self.fade_in_gain_bits.load(Ordering::Acquire));
                let eff_gain = if in_gain.is_finite() {
                    (base_vol * in_gain).clamp(0.0, 1.0)
                } else {
                    base_vol
                };
                new_player.set_smooth_gain(eff_gain);
                let should_pause = player
                    .as_ref()
                    .map_or(default_paused, |old| old.is_paused());
                if should_pause && !new_player.is_paused() {
                    new_player.pause();
                } else if !should_pause && new_player.is_paused() {
                    new_player.resume_with_fade();
                }
                wake_output = !should_pause;
            }
            self.suppress_ended();
            let old_player = player.replace(new_player);
            self.player_mixer_gen.store(mixer_gen, Ordering::Release);
            let old_active = active.replace(meta);
            self.active_load_gen.store(generation, Ordering::Release);
            let new_part_path = active.as_ref().and_then(|m| m.part_path.as_deref());
            let stale_part = old_active
                .as_ref()
                .and_then(|old| old.part_path.as_ref())
                .filter(|p| new_part_path != Some(p.as_path()))
                .cloned();
            lock_unpoisoned(&self.position_clock).reset(initial_pos_secs);
            self.has_track.store(true, Ordering::Release);
            self.ended_notified.store(false, Ordering::Relaxed);
            self.clear_loading_if(generation);
            (old_player, old_active, stale_part, wake_output)
        };

        // Run live-download aborts, audio teardown, and `.part` deletion strictly
        // outside `active` and `player` locks.
        if let Some(mut old) = old_active {
            if let Some(cancel) = old.download_cancel.take() {
                cancel.store(true, Ordering::Release);
            }
            if let Some(abort) = old.download_abort.take() {
                abort.abort();
            }
            if let Some(live) = old.live.take() {
                live.abort();
            }
        }
        if let Some(old) = old_player {
            old.stop();
            drop(old);
        }
        if let Some(part) = stale_part {
            self.remove_part_file_with_retry(part);
        }
        if wake_output {
            // Ensure an active reset replacement never remains stranded on a suspended
            // output device or sleeping watcher if fallback exceeded idle-suspend grace.
            self.wake_epoch.fetch_add(1, Ordering::SeqCst);
            if self.device_error.load(Ordering::Acquire)
                || self.device_suspended.load(Ordering::SeqCst)
            {
                self.suppress_ended();
                let _ = self.audio_tx.send(AudioThreadCmd::Reconnect);
            }
            self.wake_watcher();
        }
        true
    }

    fn reload_on_current_device(&self) {
        if !self.has_track.load(Ordering::Acquire)
            || self.loading_gen.load(Ordering::Acquire) != 0
            || is_pending_seek_active(
                lock_unpoisoned(&self.pending_seek).as_ref(),
                Instant::now(),
            )
        {
            return;
        }
        self.cancel_transitions(false);
        let Some((expected_load_gen, expected_seek_gen, src_snapshot, resume_pos, was_paused)) = ({
            // Strict global lock order: `active` -> `player`.
            let active_guard = lock_unpoisoned(&self.active);
            let player_guard = lock_unpoisoned(&self.player);
            let lgen = self.load_gen.load(Ordering::Acquire);
            let active_lgen = self.active_load_gen.load(Ordering::Acquire);
            if lgen == 0 || active_lgen != lgen || self.loading_gen.load(Ordering::Acquire) != 0 {
                None
            } else {
                let sgen = self.seek_gen.load(Ordering::Acquire);
                let paused = player_guard.as_ref().is_some_and(|pl| pl.is_paused());
                let pos = lock_unpoisoned(&self.position_clock).song_secs;
                active_guard.clone().map(|src| (lgen, sgen, src, pos, paused))
            }
        }) else {
            return;
        };

        if let Some(ref path) = src_snapshot.cached_path {
            if let Ok((new_player, _, applied_seek, mgen)) =
                self.build_player_from_file_at_offset(path, was_paused, resume_pos)
            {
                let mut updated = src_snapshot.clone();
                updated.base_offset_secs = applied_seek;
                updated.part_path = None;
                updated.live = None;
                updated.live_reset_epoch = 0;
                updated.download_cancel = None;
                updated.download_abort = None;
                // Route through `commit_player` so `load_gen` / `seek_gen` / `active_load_gen`
                // are re-verified under `active -> player` and `old.stop()` runs outside locks.
                let _ = self.commit_player(
                    expected_load_gen,
                    Some(expected_seek_gen),
                    new_player,
                    updated,
                    applied_seek,
                    mgen,
                );
                return;
            }
        }

        // Uncached live-streaming track: atomically advance `load_gen`, `active_load_gen`,
        // and `loading_gen` under `active -> player` and stop the old player outside locks.
        let Some(client) = src_snapshot.client.clone() else {
            return;
        };
        let Some(generation) = self.try_claim_seek_load_gen(expected_seek_gen, expected_load_gen)
        else {
            return;
        };
        let eng = self.clone();
        self.rt.spawn(async move {
            eng.stream_from_offset_pipeline(
                client,
                src_snapshot.track_id,
                resume_pos,
                src_snapshot.duration_secs,
                src_snapshot.prefer_hq,
                src_snapshot.cache_limit_mb,
                was_paused,
                generation,
            )
            .await;
        });
    }

    fn build_player_from_file_with_params(
        &self,
        path: &PathBuf,
        start_paused: bool,
        initial_seek_secs: f64,
        volume: f32,
        rate_nudge_bits: Option<Arc<AtomicU32>>,
    ) -> Result<(ManagedPlayer, Option<f64>, f64, u64), CachedOpenError> {
        let mut file = File::open(path).map_err(|e| map_cached_open_io_err(path, e))?;
        let byte_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut head = [0u8; 64];
        let n = file.read(&mut head).map_err(|e| {
            CachedOpenError::Transient(format!("Failed to read header of {}: {e}", path.display()))
        })?;
        file.seek(SeekFrom::Start(0)).map_err(|e| {
            CachedOpenError::Transient(format!("Failed to seek {}: {e}", path.display()))
        })?;

        let opus = is_ogg_opus(&head[..n]);
        let (mixer, output_sr, mgen) = self.checkout_mixer();
        let (player, dur, applied) = create_player_from_reader(
            file,
            byte_len,
            true,
            opus,
            &mixer,
            output_sr,
            volume,
            rate_nudge_bits,
            initial_seek_secs,
            self.eq_params.clone(),
            self.time_pitch.clone(),
            self.fx.clone(),
            start_paused,
        )
        .map_err(classify_cached_decode_error)?;
        Ok((player, dur, applied, mgen))
    }

    fn build_player_from_file_at_offset(
        &self,
        path: &PathBuf,
        start_paused: bool,
        initial_seek_secs: f64,
    ) -> Result<(ManagedPlayer, Option<f64>, f64, u64), CachedOpenError> {
        let vol = perceptual_volume_gain(*lock_unpoisoned(&self.volume));
        self.build_player_from_file_with_params(path, start_paused, initial_seek_secs, vol, None)
    }

    pub fn has_device_error(&self) -> bool {
        self.device_error.load(Ordering::Acquire)
    }

    pub fn set_output_device(&self, device_name: Option<String>) {
        self.cancel_transitions(false);
        let _ = self
            .audio_tx
            .send(AudioThreadCmd::SwitchDevice(device_name));
        self.wake_watcher();
    }

    pub fn set_speed(&self, speed: f32) {
        let clamped = speed.clamp(0.5, 2.0);
        let dur = lock_unpoisoned(&self.active)
            .as_ref()
            .map(|a| a.duration_secs)
            .unwrap_or(0.0);
        let wall_opt = lock_unpoisoned(&self.player)
            .as_ref()
            .filter(|p| !p.empty())
            .map(|p| (p.get_pos().as_secs_f64(), p.underflow_song_secs()));
        let old_speed = {
            let mut s = lock_unpoisoned(&self.speed);
            let prev = *s;
            *s = clamped;
            prev
        };
        if let Some((wall_secs, underflow_secs)) = wall_opt {
            let seek_or_load = self.loading_gen.load(Ordering::Acquire) != 0
                || is_pending_seek_active(
                    lock_unpoisoned(&self.pending_seek).as_ref(),
                    Instant::now(),
                );
            if !seek_or_load {
                lock_unpoisoned(&self.position_clock).advance_with_underflow(
                    wall_secs,
                    underflow_secs,
                    dur,
                    old_speed,
                );
            }
        }
        self.time_pitch.set_speed(clamped);
        self.wake_watcher();
    }

    pub fn set_pitch_semitones(&self, semitones: f32) {
        self.time_pitch.set_pitch_semitones(semitones);
        self.wake_watcher();
    }

    pub fn set_eq(&self, enabled: bool, gains: &Gains, no_clip: bool) {
        self.eq_params.set(enabled, gains, no_clip);
    }

    pub fn eq_active(&self) -> bool {
        self.eq_params.is_active()
    }

    pub fn set_bass_boost(&self, cfg: &BassBoostConfig) {
        self.fx.bass_boost.set(cfg);
    }

    pub fn disable_bass_boost(&self) {
        self.fx.bass_boost.set_disabled();
    }

    pub fn bass_boost_active(&self) -> bool {
        self.fx.bass_boost.is_active()
    }

    fn any_player_running(&self) -> bool {
        let active_running = lock_unpoisoned(&self.player)
            .as_ref()
            .is_some_and(|p| !p.is_paused() && !p.empty());
        let fading_running = lock_unpoisoned(&self.fading_out)
            .as_ref()
            .is_some_and(|f| !f.player.is_paused() && !f.player.empty());
        active_running || fading_running
    }

    fn finish_disable_space_reverb(&self) {
        self.fx.reverb_needs_supply.store(false, Ordering::Release);
        self.fx.reverb_exchange.drain_unused_supply();
        if !self.any_player_running() {
            self.fx.retire_paused_reverb_buffers();
        }
        self.fx.prune_dead_reverb_slots();
        self.fx.reverb_exchange.drain_reclaimed();
        self.wake_watcher();
    }

    pub fn set_space_reverb(&self, cfg: &SpaceReverbConfig) {
        let clean = cfg.sanitized();
        let was_active = self.fx.space_reverb.is_active();
        let want_active = clean.is_effectively_active();

        if want_active {
            if (!was_active || self.fx.reverb_needs_supply.swap(false, Ordering::AcqRel))
                && self.has_track.load(Ordering::Acquire)
            {
                let is_crossfading = lock_unpoisoned(&self.fading_out).is_some();
                let sr = self.fx.max_live_sample_rate();
                let count = if is_crossfading { 2 } else { 1 };
                self.fx.reverb_exchange.preallocate_for_rate(sr, count);
            }
            self.fx.space_reverb.set(&clean);
            self.fx.prune_dead_reverb_slots();
            self.fx.reverb_exchange.drain_reclaimed();
        } else {
            self.fx.space_reverb.set(&clean);
            self.finish_disable_space_reverb();
        }
    }

    pub fn disable_space_reverb(&self) {
        self.fx.space_reverb.set_disabled();
        self.finish_disable_space_reverb();
    }

    pub fn space_reverb_active(&self) -> bool {
        self.fx.space_reverb.is_active()
    }

    fn service_fx_buffers(&self) {
        self.fx.prune_dead_reverb_slots();
        self.fx.reverb_exchange.drain_reclaimed();
        self.fx.pitch_reclaimer.drain_reclaimed();
        if self.fx.space_reverb.is_active() {
            if self.fx.reverb_needs_supply.swap(false, Ordering::AcqRel)
                && self.has_track.load(Ordering::Acquire)
            {
                let is_crossfading = lock_unpoisoned(&self.fading_out).is_some();
                let sr = self.fx.max_live_sample_rate();
                let count = if is_crossfading { 2 } else { 1 };
                self.fx.reverb_exchange.preallocate_for_rate(sr, count);
            }
        } else {
            self.fx.reverb_needs_supply.store(false, Ordering::Release);
            self.fx.reverb_exchange.drain_unused_supply();
            if !self.any_player_running() {
                self.fx.retire_paused_reverb_buffers();
            }
        }
    }

    /// Stops and drops the active player, flushes FX reverb queues/slots, and cleans up
    /// any active download/part-file state without holding mutex guards across I/O.
    fn teardown_active_player_and_fx(&self) {
        let (old_active, old_player) = {
            let mut active = lock_unpoisoned(&self.active);
            let mut player = lock_unpoisoned(&self.player);
            self.active_load_gen.store(0, Ordering::Release);
            (active.take(), player.take())
        };
        if let Some(old) = old_player {
            old.stop();
            drop(old);
        }
        self.fx.crossfade_active.store(false, Ordering::Release);
        self.fx.reset_crossfade_ceiling();
        self.fx.reverb_needs_supply.store(false, Ordering::Release);
        self.fx.reverb_exchange.drain_unused_supply();
        self.fx.prune_dead_reverb_slots();
        self.fx.reverb_exchange.drain_reclaimed();
        self.fx.pitch_reclaimer.drain_reclaimed();
        if let Some(old) = old_active {
            if let Some(cancel) = old.download_cancel {
                cancel.store(true, Ordering::Release);
            }
            if let Some(abort) = old.download_abort {
                abort.abort();
            }
            if let Some(live) = old.live {
                live.abort();
            }
            if let Some(part) = old.part_path {
                self.remove_part_file_with_retry(part);
            }
        }
    }

    pub fn active_track_id(&self) -> Option<u64> {
        lock_unpoisoned(&self.active).as_ref().map(|a| a.track_id)
    }

    pub fn cache_stats(&self) -> (u64, usize) {
        self.cache.stats()
    }

    pub fn enforce_cache_limit(&self, limit_mb: u64) {
        self.cache.enforce_limit(limit_mb, self.active_track_id());
    }

    pub fn clear_cache(&self) -> Result<usize, String> {
        self.clear_prefetch();
        let (active_id, protected_parts) = {
            // Strict global lock order: `active` -> `fading_out`.
            let active = lock_unpoisoned(&self.active);
            let fading = lock_unpoisoned(&self.fading_out);
            let mut parts = Vec::new();
            if let Some(p) = active.as_ref().and_then(|a| a.part_path.clone()) {
                parts.push(p);
            }
            if let Some(p) = fading.as_ref().and_then(|f| f.part_path.clone()) {
                parts.push(p);
            }
            (active.as_ref().map(|a| a.track_id), parts)
        };
        self.cache.clear(active_id, &protected_parts)
    }

    /// Invalidates cached byte-count estimates after an external allowlisted purge
    /// without enumerating or deleting files via [`AudioCache::clear`].
    pub fn reset_cache_stats(&self) {
        self.cache.reset_estimated_bytes();
    }

    #[allow(dead_code)]
    pub fn selected_device(&self) -> Option<String> {
        lock_unpoisoned(&self.selected_device).clone()
    }

    /// Plays a track by ID cleanly from `req.start_offset_secs` (cached file first, else streaming `.part`).
    pub fn play_track(&self, client: SoundCloudClient, req: PlayTrackRequest) -> u64 {
        let start_secs = if req.start_offset_secs.is_finite() && req.start_offset_secs > 0.5 {
            req.start_offset_secs
        } else {
            0.0
        };
        set_platform_playback_activity(true);
        if self.cast.is_active() {
            self.stop_local_only();
            if !self.device_suspended.load(Ordering::Acquire) {
                let _ = self.audio_tx.send(AudioThreadCmd::Suspend {
                    expected_wake_epoch: None,
                });
            }
            return self
                .cast
                .load_track(client, self.cache.clone(), req, start_secs);
        }
        self.play_track_from_offset(client, req, start_secs)
    }

    fn play_track_from_offset(
        &self,
        client: SoundCloudClient,
        req: PlayTrackRequest,
        start_secs: f64,
    ) -> u64 {
        let clean_start = if start_secs.is_finite() && start_secs > 0.5 {
            start_secs
        } else {
            0.0
        };
        self.cancel_transitions(false);
        *lock_unpoisoned(&self.ab_loop) = None;
        self.wake_epoch.fetch_add(1, Ordering::SeqCst);
        let generation = self.bump_load_gen();
        self.loading_gen.store(generation, Ordering::Release);
        self.seek_gen.fetch_add(1, Ordering::AcqRel);
        self.seek_to_end_gen.store(0, Ordering::Release);
        self.suppress_ended();
        *lock_unpoisoned(&self.pending_seek) = None;
        self.abort_active_live();
        self.wake_watcher();
        // Do not keep emitting the previous track while the newly selected track
        // is resolving and buffering; the UI already presents the new queue item.
        if let Some(player) = lock_unpoisoned(&self.player).as_ref() {
            player.pause();
        }

        // Stop the previous track immediately and clear active metadata so a device
        // reconnect or slow/failed load can NEVER resume the previous track under the new title.
        // Drop each MutexGuard before running stop() or file cleanup so locks are never held
        // across audio-thread teardowns or disk I/O.
        self.teardown_active_player_and_fx();
        lock_unpoisoned(&self.position_clock).reset(clean_start);
        self.has_track.store(false, Ordering::Release);
        self.ended_notified.store(false, Ordering::Relaxed);

        let engine = self.clone();
        let fallback_duration = (req.duration_hint_ms as f64) / 1000.0;

        self.rt.spawn(async move {
            engine.ensure_output_ready().await;

            // 1. Fast cached path (opens File via 64 KB BufReader, zero full-track RAM).
            if let Some(cached) = engine.cache.resolve_valid_cached(req.track_id) {
                let engine_clone = engine.clone();
                let path_clone = cached.clone();
                let res = tokio::task::spawn_blocking(move || {
                    engine_clone.build_player_from_file_at_offset(&path_clone, false, clean_start)
                })
                .await
                .map_err(|e| CachedOpenError::Transient(format!("Audio decode join failed: {e}")))
                .and_then(|r| r);

                if engine.load_gen.load(Ordering::Acquire) != generation {
                    if let Ok((p, _, _, _)) = res {
                        p.stop();
                    }
                    engine.clear_loading_if(generation);
                    return;
                }
                match res {
                    Ok((player, decoded_dur, applied_seek, used_mgen)) => {
                        if is_poisoned_preview_cache(fallback_duration, decoded_dur) {
                            player.stop();
                            let _ = tokio::fs::remove_file(&cached).await;
                            let _ = tokio::fs::remove_file(engine.cache.quality_path(req.track_id))
                                .await;
                        } else {
                            let dur = decoded_dur
                                .unwrap_or(fallback_duration)
                                .max(fallback_duration);
                            let quality = engine.cache.read_quality(req.track_id);
                            let report_client = client.clone();
                            if engine.commit_player(
                                generation,
                                None,
                                player,
                                ActiveSource {
                                    track_id: req.track_id,
                                    cached_path: Some(cached),
                                    part_path: None,
                                    duration_secs: dur,
                                    base_offset_secs: applied_seek,
                                    prefer_hq: req.prefer_hq,
                                    cache_limit_mb: req.cache_limit_mb,
                                    client: Some(client),
                                    live: None,
                                    live_reset_epoch: 0,
                                    download_cancel: None,
                                    download_abort: None,
                                },
                                applied_seek,
                                used_mgen,
                            ) {
                                engine.spawn_cached_play_report(
                                    report_client,
                                    req.track_id,
                                    dur,
                                    generation,
                                );
                                engine.emit_track_load_event(AppEvent::TrackLoadReady {
                                    generation,
                                    quality,
                                });
                            }
                            return;
                        }
                    }
                    Err(err) => {
                        if should_evict_cached_file(&err) {
                            let _ = tokio::fs::remove_file(&cached).await;
                            let _ = tokio::fs::remove_file(engine.cache.quality_path(req.track_id))
                                .await;
                        }
                    }
                }
            }

            // Recheck generation after any async output-init or cache-cleanup `.await`
            // so an obsolete request never enters the streaming pipeline and clobbers a
            // newer request's live registry entry.
            if engine.load_gen.load(Ordering::Acquire) != generation {
                engine.clear_loading_if(generation);
                return;
            }

            // 2. Streaming download from `clean_start` with disk caching.
            engine
                .stream_from_offset_pipeline(
                    client,
                    req.track_id,
                    clean_start,
                    fallback_duration,
                    req.prefer_hq,
                    req.cache_limit_mb,
                    false,
                    generation,
                )
                .await;
        });

        generation
    }

    #[inline]
    fn seek_still_valid(&self, expected_seek_gen: u64, expected_load_gen: u64) -> bool {
        is_seek_still_valid(
            self.seek_gen.load(Ordering::Acquire),
            expected_seek_gen,
            self.load_gen.load(Ordering::Acquire),
            self.active_load_gen.load(Ordering::Acquire),
            expected_load_gen,
            self.loading_gen.load(Ordering::Acquire),
        )
    }

    /// Zero-deadlock asynchronous seek from ANY thread:
    /// seeks on `spawn_blocking` pre-append (cached) or streams from HLS/Range offset (uncached).
    pub fn seek_async(&self, client: SoundCloudClient, target_secs: f64) {
        self.seek_async_inner(client, target_secs, true);
    }

    fn seek_async_inner(
        &self,
        client: SoundCloudClient,
        target_secs: f64,
        allow_seek_to_end: bool,
    ) {
        if !target_secs.is_finite() {
            return;
        }
        if self.cast.is_active() {
            self.cast.seek(target_secs);
            return;
        }
        self.cancel_transitions(true);
        // Snapshot `expected_load_gen` atomically alongside `active` and `player`
        // (strict global lock order `active` -> `player`) and verify `active_load_gen`
        // matches `load_gen` with no track load in flight. This ensures an async seek
        // can NEVER resurrect an older track when racing with `play_track()`, `stop()`,
        // or rapid A-B loops / crossfades.
        let Some((expected_load_gen, src, was_paused)) = ({
            let active_guard = lock_unpoisoned(&self.active);
            let player_guard = lock_unpoisoned(&self.player);
            let lgen = self.load_gen.load(Ordering::Acquire);
            let active_lgen = self.active_load_gen.load(Ordering::Acquire);
            if lgen == 0 || active_lgen != lgen || self.loading_gen.load(Ordering::Acquire) != 0 {
                None
            } else {
                let paused = player_guard.as_ref().is_some_and(|p| p.is_paused());
                active_guard.clone().map(|a| (lgen, a, paused))
            }
        }) else {
            return;
        };

        // Clamp to the real duration: a seek past the end used to open a range
        // request beyond the track and kill playback with TrackLoadFailed.
        let clamped = if src.duration_secs > 0.0 {
            target_secs.min(src.duration_secs)
        } else {
            target_secs.max(0.0)
        };
        // Seeking to (or past) the end finishes the track instead of streaming
        // at an out-of-range offset (skipped during unattached short-track recovery).
        if should_seek_to_end(allow_seek_to_end, target_secs, src.duration_secs) {
            let sgen = self.seek_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let stopped_player = {
                let _active_guard = lock_unpoisoned(&self.active);
                let mut player_guard = lock_unpoisoned(&self.player);
                if !self.seek_still_valid(sgen, expected_load_gen) {
                    return;
                }
                self.seek_to_end_gen.store(sgen, Ordering::Release);
                self.suppress_ended();
                let old = player_guard.take();
                lock_unpoisoned(&self.position_clock).reset(src.duration_secs);
                self.ended_notified.store(false, Ordering::Relaxed);
                old
            };
            if let Some(old) = stopped_player {
                old.stop();
            }
            // Fire the normal ended routing (tray/headless vs UI) after the
            // suppress window so the queue advances exactly like natural end.
            let engine = self.clone();
            self.rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(ENDED_SUPPRESS_MS + 150)).await;
                if !engine.seek_still_valid(sgen, expected_load_gen) {
                    return;
                }
                if !engine.ended_notified.swap(true, Ordering::Relaxed) {
                    let _ = engine.seek_to_end_gen.compare_exchange(
                        sgen,
                        0,
                        Ordering::Release,
                        Ordering::Relaxed,
                    );
                    if engine.window_hidden.load(Ordering::Acquire) {
                        if let Some(ref tx) = *lock_unpoisoned(&engine.bg_tx) {
                            let _ = tx.send(BgAction::AudioEnded);
                        }
                    } else {
                        let _ = engine.event_tx.send(AppEvent::AudioEnded);
                        (engine.repaint_notify)();
                    }
                }
            });
            return;
        }
        let sgen = self.seek_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.wake_epoch.fetch_add(1, Ordering::SeqCst);
        let committed_clock = {
            let _active_guard = lock_unpoisoned(&self.active);
            if !self.seek_still_valid(sgen, expected_load_gen) {
                return;
            }
            self.seek_to_end_gen.store(0, Ordering::Release);
            self.suppress_ended();
            let mut pending = lock_unpoisoned(&self.pending_seek);
            let mut clock = lock_unpoisoned(&self.position_clock);
            let prev = arm_pending_seek(&mut pending, &mut clock, sgen, clamped, Instant::now());
            self.ended_notified.store(false, Ordering::Relaxed);
            prev
        };
        self.wake_watcher();

        let engine = self.clone();
        self.rt.spawn(async move {
            struct PendingSeekGuard {
                engine: AudioEngine,
                sgen: u64,
            }
            impl Drop for PendingSeekGuard {
                fn drop(&mut self) {
                    self.engine.clear_pending_seek(self.sgen);
                }
            }
            let _pending_guard = PendingSeekGuard {
                engine: engine.clone(),
                sgen,
            };

            tokio::time::sleep(Duration::from_millis(SEEK_COALESCE_MS)).await;
            if !engine.seek_still_valid(sgen, expected_load_gen) {
                return;
            }

            engine.ensure_output_ready().await;
            if !engine.seek_still_valid(sgen, expected_load_gen) {
                return;
            }

            // Path A: Full file cached on disk -> seek pre-append on blocking pool (never Player::try_seek!).
            let resolved_cache = src
                .cached_path
                .clone()
                .or_else(|| engine.cache.resolve_valid_cached(src.track_id));
            if let Some(path) = resolved_cache {
                let eng = engine.clone();
                let path_c = path.clone();
                let built = tokio::task::spawn_blocking(move || {
                    eng.build_player_from_file_at_offset(&path_c, was_paused, clamped)
                })
                .await
                .map_err(|e| CachedOpenError::Transient(format!("Cached seek join error: {e}")))
                .and_then(|r| r);

                if !engine.seek_still_valid(sgen, expected_load_gen) {
                    if let Ok((p, _, _, _)) = built {
                        p.stop();
                    }
                    return;
                }

                match built {
                    Ok((new_player, _dur, applied_seek, used_mgen)) => {
                        let committed = engine.commit_player(
                            expected_load_gen,
                            Some(sgen),
                            new_player,
                            ActiveSource {
                                track_id: src.track_id,
                                cached_path: Some(path),
                                part_path: None,
                                duration_secs: src.duration_secs,
                                base_offset_secs: applied_seek,
                                prefer_hq: src.prefer_hq,
                                cache_limit_mb: src.cache_limit_mb,
                                client: Some(client),
                                live: None,
                                live_reset_epoch: 0,
                                download_cancel: None,
                                download_abort: None,
                            },
                            applied_seek,
                            used_mgen,
                        );
                        engine.clear_pending_seek(sgen);
                        if committed && !engine.window_hidden.load(Ordering::Acquire) {
                            (engine.repaint_notify)();
                        }
                        return;
                    }
                    Err(err) => match decide_cached_seek_failure(&err) {
                        CachedSeekFailureAction::PreserveLocal => {
                            // Transient OS/runtime error (e.g., AV lock or thread spawn failure):
                            // keep the cached file and active local player intact and restore the
                            // committed player's position clock instead of tearing down into Path B.
                            {
                                let _active_guard = lock_unpoisoned(&engine.active);
                                if engine.seek_still_valid(sgen, expected_load_gen) {
                                    *lock_unpoisoned(&engine.position_clock) = committed_clock;
                                }
                            }
                            engine.clear_pending_seek(sgen);
                            if !engine.window_hidden.load(Ordering::Acquire) {
                                (engine.repaint_notify)();
                            }
                            return;
                        }
                        CachedSeekFailureAction::FallbackStream { evict_cache } => {
                            // Cache miss (`NotFound`, e.g., LRU eviction) or corrupt file:
                            // clear stale `cached_path` and fall through to streaming Path B.
                            if let Some(ref mut act) = *lock_unpoisoned(&engine.active) {
                                if act.track_id == src.track_id {
                                    act.cached_path = None;
                                }
                            }
                            if evict_cache {
                                let _ = tokio::fs::remove_file(&path).await;
                                let _ =
                                    tokio::fs::remove_file(engine.cache.quality_path(src.track_id))
                                        .await;
                            }
                        }
                    },
                }
            }

            // Path B: Uncached live track -> atomically claim the next `load_gen`
            // strictly from `expected_load_gen` so a concurrent `play_track()` /
            // `stop()` / crossfade can never be clobbered by a stale seek.
            let Some(generation) = engine.try_claim_seek_load_gen(sgen, expected_load_gen) else {
                return;
            };
            // `loading_gen == generation` now guards the UI clock and watcher until
            // `commit_player` or failure clears it; release `pending_seek` immediately
            // so early-probe playback resumes clock updates in 0 ms rather than stalling
            // behind `dl_task.await`.
            engine.clear_pending_seek(sgen);

            engine.emit_track_load_event(AppEvent::TrackBuffering {
                generation,
                buffering: true,
            });

            engine
                .stream_from_offset_pipeline(
                    client,
                    src.track_id,
                    clamped,
                    src.duration_secs,
                    src.prefer_hq,
                    src.cache_limit_mb,
                    was_paused,
                    generation,
                )
                .await;
        });
    }

    /// Atomically claims the next `load_gen` for an uncached live seek while holding
    /// `active` -> `player`, detaching the previous live download and player for
    /// lock-free teardown outside the guards.
    fn try_claim_seek_load_gen(
        &self,
        expected_seek_gen: u64,
        expected_load_gen: u64,
    ) -> Option<u64> {
        let (next_gen, old_player, old_cancel, old_abort, old_live, old_part) = {
            let mut active_guard = lock_unpoisoned(&self.active);
            let mut player_guard = lock_unpoisoned(&self.player);
            let next_gen = try_advance_seek_load_gen(
                &self.seek_gen,
                expected_seek_gen,
                &self.load_gen,
                &self.active_load_gen,
                expected_load_gen,
                &self.loading_gen,
            )?;
            // Preserve retained `ActiveSource` ownership on `next_gen` so if the replacement
            // stream fails before committing a player, clearing `loading_gen` restores seek
            // retry eligibility once connectivity recovers (while `play_track`/`stop` still
            // reset `active_load_gen = 0` via `teardown_active_player_and_fx`).
            self.active_load_gen.store(next_gen, Ordering::Release);
            self.load_gen_notify.notify_waiters();
            let old_player = player_guard.take();
            let (old_cancel, old_abort, old_live, old_part) = match active_guard.as_mut() {
                Some(act) => {
                    act.live_reset_epoch = 0;
                    (
                        act.download_cancel.take(),
                        act.download_abort.take(),
                        act.live.take(),
                        act.part_path.take(),
                    )
                }
                None => (None, None, None, None),
            };
            (next_gen, old_player, old_cancel, old_abort, old_live, old_part)
        };
        if let Some(cancel) = old_cancel {
            cancel.store(true, Ordering::Release);
        }
        if let Some(abort) = old_abort {
            abort.abort();
        }
        if let Some(live) = old_live {
            live.abort();
        }
        if let Some(old) = old_player {
            old.stop();
            drop(old);
        }
        if let Some(part) = old_part {
            self.remove_part_file_with_retry(part);
        }
        Some(next_gen)
    }

    fn clear_pending_seek(&self, sgen: u64) {
        let mut g = lock_unpoisoned(&self.pending_seek);
        if g.is_some_and(|p| p.sgen == sgen) {
            *g = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_from_offset_pipeline(
        &self,
        client: SoundCloudClient,
        track_id: u64,
        start_offset_secs: f64,
        fallback_duration: f64,
        prefer_hq: bool,
        cache_limit_mb: u64,
        start_paused: bool,
        generation: u64,
    ) {
        if self.load_gen.load(Ordering::Acquire) != generation {
            self.clear_loading_if(generation);
            return;
        }
        let seeking_mid = start_offset_secs > 0.5;
        let part_path = if seeking_mid {
            self.cache.seek_part_path(track_id, generation)
        } else {
            self.cache.part_path(track_id, generation)
        };
        let final_path = self.cache.track_path(track_id);

        let live_guard = register_live(track_id, part_path.clone());
        let live_ref = live_guard.live.clone();
        let dl_sink = match DiskStreamSink::create(part_path.clone(), live_ref.clone()) {
            Ok(s) => Arc::new(s),
            Err(err) => {
                drop(live_guard);
                self.remove_part_file_with_retry(part_path);
                self.clear_loading_if(generation);
                self.emit_track_load_event(AppEvent::TrackLoadFailed {
                    generation,
                    error: err,
                });
                return;
            }
        };

        let dl_client = client.clone();
        let dl_cache = self.cache.clone();
        let dl_final = final_path.clone();
        let dl_part = part_path.clone();
        let dl_task = tokio::spawn(async move {
            let res = dl_client
                .stream_track_from_offset(
                    track_id,
                    prefer_hq,
                    start_offset_secs,
                    fallback_duration,
                    dl_sink.as_ref(),
                )
                .await;
            match res {
                Ok(outcome) => {
                    let complete = outcome.is_complete_from_zero;
                    let quality = outcome.quality;
                    let final_for_fin = dl_final.clone();
                    let cache_for_fin = dl_cache.clone();
                    let fin_res = tokio::task::spawn_blocking(move || {
                        finalize_stream_download(
                            dl_sink.as_ref(),
                            live_guard,
                            complete,
                            &final_for_fin,
                            None,
                            Some((&cache_for_fin, track_id, quality)),
                        )
                    })
                    .await
                    .map_err(|e| format!("Audio cache finalize join failed: {e}"))
                    .and_then(|r| r);
                    match fin_res {
                        Ok(true) => Ok(outcome),
                        Ok(false) => {
                            let _ = tokio::fs::remove_file(&dl_part).await;
                            Err("Stream aborted before finalize".to_string())
                        }
                        Err(err) => {
                            let _ = tokio::fs::remove_file(&dl_part).await;
                            Err(err)
                        }
                    }
                }
                Err(e) => {
                    drop(dl_sink);
                    drop(live_guard);
                    let _ = tokio::fs::remove_file(&dl_part).await;
                    Err(e)
                }
            }
        });

        let dl_abort = dl_task.abort_handle();

        let mut next_probe_bytes = if seeking_mid {
            STREAM_SEEK_START_BYTES
        } else {
            STREAM_START_BYTES
        };
        let mut retry_step = STREAM_RETRY_STEP_BYTES;

        let mut stream_started = false;
        let mut started_reset_epoch: Option<u64> = None;
        let mut active_quality = if prefer_hq {
            StreamQuality::Hq256
        } else {
            StreamQuality::Standard
        };

        loop {
            // Register both waiters BEFORE checking byte thresholds, cancellation, or
            // completion so `notify_waiters()` from chunk writes, finish, or track skip
            // can never be missed between check and await.
            let live_notified = live_ref.notified();
            tokio::pin!(live_notified);
            live_notified.as_mut().enable();
            let cancel_notified = self.load_gen_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();

            if self.load_gen.load(Ordering::Acquire) != generation || live_ref.is_aborted() {
                live_ref.abort();
                dl_task.abort();
                self.clear_loading_if(generation);
                self.remove_part_file_with_retry(part_path);
                return;
            }

            if let Some(live) = get_live(track_id) {
                if Arc::ptr_eq(&live, &live_ref) {
                    let written = live.written();
                    let total = live.total();
                    let origin_secs = live.start_offset_secs();
                    let defer_for_seek = should_defer_early_probe_for_seek(
                        seeking_mid,
                        live.complete_from_zero(),
                        origin_secs,
                        start_offset_secs,
                    );
                    let ready = !defer_for_seek
                        && (written >= next_probe_bytes
                            || (!live.is_running() && written > 0)
                            || (total > 0 && written >= total));
                    if ready {
                        let probe_epoch = live.reset_epoch();
                        let sub_offset_secs =
                            if seeking_mid && start_offset_secs > origin_secs + 0.25 {
                                (start_offset_secs - origin_secs).min(14.0)
                            } else {
                                0.0
                            };
                        let live_for_decode = live.clone();
                        let engine_for_decode = self.clone();
                        let built = tokio::task::spawn_blocking(move || {
                            let (reader, head, n) = GrowingReader::open_with_head(live_for_decode.clone())
                                .map_err(|e| format!("Open live stream failed: {e}"))?;
                            let opened_epoch = reader.reset_epoch();
                            let opus = is_ogg_opus(&head[..n]);
                            let total = live_for_decode.total();
                            let (mixer, output_sr, used_mgen) = engine_for_decode.checkout_mixer();
                            let vol =
                                perceptual_volume_gain(*lock_unpoisoned(&engine_for_decode.volume));
                            let (player, dur, applied) = create_player_from_reader(
                                reader,
                                total,
                                false,
                                opus,
                                &mixer,
                                output_sr,
                                vol,
                                None,
                                sub_offset_secs,
                                engine_for_decode.eq_params.clone(),
                                engine_for_decode.time_pitch.clone(),
                                engine_for_decode.fx.clone(),
                                start_paused,
                            )?;
                            Ok((player, dur, applied, used_mgen, opened_epoch))
                        })
                        .await
                        .map_err(|e| format!("Live decode task error: {e}"))
                        .and_then(|r| r);

                        if self.load_gen.load(Ordering::Acquire) != generation
                            || live_ref.is_aborted()
                        {
                            if let Ok((p, _, _, _, _)) = built {
                                p.stop();
                                drop(p);
                            }
                            live_ref.abort();
                            dl_task.abort();
                            self.clear_loading_if(generation);
                            self.remove_part_file_with_retry(part_path);
                            return;
                        }

                        let epoch_stale = match &built {
                            Ok((_, _, _, _, opened_epoch)) => {
                                *opened_epoch != probe_epoch
                                    || live_ref.reset_epoch() != *opened_epoch
                            }
                            Err(_) => live_ref.reset_epoch() != probe_epoch,
                        };
                        if epoch_stale {
                            if let Ok((p, _, _, _, _)) = built {
                                p.stop();
                                drop(p);
                            }
                            next_probe_bytes = if seeking_mid {
                                STREAM_SEEK_START_BYTES
                            } else {
                                STREAM_START_BYTES
                            };
                            retry_step = STREAM_RETRY_STEP_BYTES;
                            continue;
                        }

                        match built {
                            Ok((player, decoded_dur, applied_sub, used_mgen, opened_epoch)) => {
                                let committed_origin = origin_secs + applied_sub;
                                let is_preview = live_ref.is_preview();
                                if is_preview {
                                    active_quality = StreamQuality::Preview;
                                }
                                let live_dur = live_ref.resolved_duration_secs().unwrap_or(0.0);
                                let dur = if is_preview {
                                    decoded_dur
                                        .or_else(|| live_ref.resolved_duration_secs())
                                        .unwrap_or(30.0)
                                } else {
                                    fallback_duration
                                        .max(decoded_dur.unwrap_or(0.0))
                                        .max(live_dur)
                                };
                                if !self.commit_player(
                                    generation,
                                    None,
                                    player,
                                    ActiveSource {
                                        track_id,
                                        cached_path: None,
                                        part_path: Some(part_path.clone()),
                                        duration_secs: dur,
                                        base_offset_secs: committed_origin,
                                        prefer_hq,
                                        cache_limit_mb,
                                        client: Some(client.clone()),
                                        live: Some(live_ref.clone()),
                                        live_reset_epoch: opened_epoch,
                                        download_cancel: None,
                                        download_abort: Some(dl_abort.clone()),
                                    },
                                    committed_origin,
                                    used_mgen,
                                ) {
                                    live_ref.abort();
                                    dl_task.abort();
                                    self.clear_loading_if(generation);
                                    return;
                                }
                                self.spawn_play_report(
                                    client.clone(),
                                    track_id,
                                    dur,
                                    generation,
                                    true,
                                );
                                self.emit_track_load_event(AppEvent::TrackLoadReady {
                                    generation,
                                    quality: active_quality,
                                });
                                stream_started = true;
                                started_reset_epoch = Some(opened_epoch);
                                break;
                            }
                            Err(_) => {
                                // Retry after receiving additional bytes (covers late moov atoms).
                                next_probe_bytes = written.saturating_add(retry_step);
                                retry_step = (retry_step * 2).min(1024 * 1024);
                            }
                        }
                    }
                }
            }

            if dl_task.is_finished() {
                break;
            }
            tokio::select! {
                biased;
                () = &mut cancel_notified => {}
                () = &mut live_notified => {}
                () = tokio::time::sleep(Duration::from_millis(STREAM_WAIT_FALLBACK_MS)) => {}
            }
        }

        match dl_task.await {
            Ok(Ok(outcome)) => {
                if self.load_gen.load(Ordering::Acquire) != generation {
                    self.clear_loading_if(generation);
                    self.remove_part_file_with_retry(part_path);
                    return;
                }
                active_quality = outcome.quality;

                let stream_was_reset =
                    started_reset_epoch.is_some_and(|e| e != live_ref.reset_epoch());
                if stream_started && !stream_was_reset {
                    let resolved_dur = outcome
                        .resolved_duration_secs
                        .unwrap_or(0.0)
                        .max(live_ref.resolved_duration_secs().unwrap_or(0.0));
                    if let Some(ref mut act) = *lock_unpoisoned(&self.active) {
                        if act.track_id == track_id {
                            if outcome.quality.is_preview() {
                                act.duration_secs = if resolved_dur > 1.0 {
                                    resolved_dur
                                } else {
                                    30.0
                                };
                            } else {
                                if outcome.is_complete_from_zero {
                                    act.cached_path = Some(final_path.clone());
                                }
                                if resolved_dur > act.duration_secs {
                                    act.duration_secs = resolved_dur;
                                }
                            }
                            act.live = None;
                            act.live_reset_epoch = 0;
                        }
                    }
                    self.emit_track_load_event(AppEvent::TrackLoadReady {
                        generation,
                        quality: active_quality,
                    });
                    // Incomplete (ranged) downloads: the committed
                    // ActiveSource carries `part_path`, so the seek part
                    // is removed when this source is replaced or stopped.
                } else {
                    let decode_path = if outcome.is_complete_from_zero {
                        final_path.clone()
                    } else {
                        part_path.clone()
                    };
                    let live_origin = live_ref.start_offset_secs();
                    let (expected_reset_sgen, reset_resume_pos, effective_paused) =
                        if stream_was_reset {
                            let sgen = self.seek_gen.load(Ordering::Acquire);
                            let paused = lock_unpoisoned(&self.player)
                                .as_ref()
                                .map_or(start_paused, |p| p.is_paused());
                            let pos = lock_unpoisoned(&self.position_clock).song_secs;
                            (Some(sgen), pos, paused)
                        } else {
                            (None, 0.0, start_paused)
                        };
                    let seek_to = compute_fallback_seek_target(
                        outcome.is_complete_from_zero,
                        seeking_mid,
                        stream_was_reset,
                        start_offset_secs,
                        reset_resume_pos,
                        live_origin,
                    );
                    // Build reset replacements paused so a concurrent `pause()` between
                    // mixer attach and commit cannot emit a brief audible blip;
                    // `commit_replacement_player` applies the latest pause state atomically.
                    let build_paused = if stream_was_reset {
                        true
                    } else {
                        effective_paused
                    };
                    let engine_clone = self.clone();
                    let built = tokio::task::spawn_blocking(move || {
                        engine_clone
                            .build_player_from_file_at_offset(&decode_path, build_paused, seek_to)
                            .map_err(CachedOpenError::into_message)
                    })
                    .await
                    .map_err(|e| format!("Audio decode join failed: {e}"))
                    .and_then(|r| r);

                    if self.load_gen.load(Ordering::Acquire) != generation {
                        if let Ok((p, _, _, _)) = built {
                            p.stop();
                            drop(p);
                        }
                        self.clear_loading_if(generation);
                        if !outcome.is_complete_from_zero {
                            self.remove_part_file_with_retry(part_path);
                        }
                        return;
                    }

                    match built {
                        Ok((player, decoded_dur, applied_seek, used_mgen)) => {
                            let origin = if outcome.is_complete_from_zero {
                                applied_seek
                            } else {
                                live_origin + applied_seek
                            };
                            let dur = if outcome.quality.is_preview() {
                                decoded_dur
                                    .or(outcome.resolved_duration_secs)
                                    .or_else(|| live_ref.resolved_duration_secs())
                                    .unwrap_or(30.0)
                            } else {
                                decoded_dur
                                    .unwrap_or(fallback_duration)
                                    .max(fallback_duration)
                                    .max(outcome.resolved_duration_secs.unwrap_or(0.0))
                                    .max(live_ref.resolved_duration_secs().unwrap_or(0.0))
                            };
                            let meta = ActiveSource {
                                track_id,
                                cached_path: outcome
                                    .is_complete_from_zero
                                    .then_some(final_path),
                                part_path: (!outcome.is_complete_from_zero).then_some(part_path),
                                duration_secs: dur,
                                base_offset_secs: origin,
                                prefer_hq,
                                cache_limit_mb,
                                client: Some(client.clone()),
                                live: None,
                                live_reset_epoch: 0,
                                download_cancel: None,
                                download_abort: None,
                            };
                            let committed = if stream_was_reset {
                                self.commit_replacement_player(
                                    generation,
                                    expected_reset_sgen,
                                    player,
                                    meta,
                                    origin,
                                    used_mgen,
                                    effective_paused,
                                )
                            } else {
                                self.commit_player(
                                    generation, None, player, meta, origin, used_mgen,
                                )
                            };
                            if committed {
                                if !stream_was_reset {
                                    self.spawn_play_report(client, track_id, dur, generation, true);
                                }
                                self.emit_track_load_event(AppEvent::TrackLoadReady {
                                    generation,
                                    quality: active_quality,
                                });
                            }
                        }
                        Err(e) => {
                            if !outcome.is_complete_from_zero {
                                self.remove_part_file_with_retry(part_path);
                            }
                            if stream_was_reset {
                                if let Some(ref mut act) = *lock_unpoisoned(&self.active) {
                                    if act
                                        .live
                                        .as_ref()
                                        .is_some_and(|l| Arc::ptr_eq(l, &live_ref))
                                    {
                                        act.live = None;
                                        act.live_reset_epoch = 0;
                                    }
                                }
                            }
                            self.clear_loading_if(generation);
                            self.emit_track_load_event(AppEvent::TrackLoadFailed {
                                generation,
                                error: e,
                            });
                        }
                    }
                }

                if outcome.is_complete_from_zero {
                    let cache = self.cache.clone();
                    tokio::task::spawn_blocking(move || {
                        cache.enforce_limit(cache_limit_mb, Some(track_id));
                    });
                }
                self.notify_hidden_trim(Duration::from_secs(HIDDEN_POST_HTTP_TRIM_SECS));
            }
            Ok(Err(err)) => {
                let stream_was_reset =
                    started_reset_epoch.is_some_and(|e| e != live_ref.reset_epoch());
                self.clear_loading_if(generation);
                self.remove_part_file_with_retry(part_path);
                if self.load_gen.load(Ordering::Acquire) == generation
                    && (!stream_started || stream_was_reset)
                {
                    self.emit_track_load_event(AppEvent::TrackLoadFailed {
                        generation,
                        error: err,
                    });
                }
            }
            Err(err) => {
                let stream_was_reset =
                    started_reset_epoch.is_some_and(|e| e != live_ref.reset_epoch());
                self.clear_loading_if(generation);
                self.remove_part_file_with_retry(part_path);
                if self.load_gen.load(Ordering::Acquire) == generation
                    && (!stream_started || stream_was_reset)
                {
                    self.emit_track_load_event(AppEvent::TrackLoadFailed {
                        generation,
                        error: format!("Download task failed: {err}"),
                    });
                }
            }
        }
    }

    /// Re-launches playback at the retained position clock when a prior uncached Path B seek
    /// or device reload failed and detached `self.player` while `self.active` remained intact.
    fn recover_unattached_playback(&self) -> bool {
        let recovery = {
            // Strict global lock order: `active` -> `player`.
            let active_guard = lock_unpoisoned(&self.active);
            let player_guard = lock_unpoisoned(&self.player);
            let seek_in_flight = is_pending_seek_active(
                lock_unpoisoned(&self.pending_seek).as_ref(),
                Instant::now(),
            );
            let end_sgen = self.seek_to_end_gen.load(Ordering::Acquire);
            let seek_to_end_pending =
                end_sgen != 0 && end_sgen == self.seek_gen.load(Ordering::Acquire);
            let eligible = can_recover_unattached_playback(
                player_guard.is_some(),
                self.has_track.load(Ordering::Acquire),
                self.ended_notified.load(Ordering::Acquire),
                self.loading_gen.load(Ordering::Acquire),
                self.load_gen.load(Ordering::Acquire),
                self.active_load_gen.load(Ordering::Acquire),
                seek_in_flight,
                seek_to_end_pending,
            );
            if !eligible {
                None
            } else {
                active_guard.as_ref().and_then(|src| {
                    let client = src.client.clone()?;
                    let raw_pos = lock_unpoisoned(&self.position_clock).song_secs;
                    let safe_pos = clamp_recovery_seek_pos(raw_pos, src.duration_secs);
                    Some((client, safe_pos))
                })
            }
        };
        if let Some((client, pos)) = recovery {
            self.seek_async_inner(client, pos, false);
            true
        } else {
            false
        }
    }

    pub fn play(&self) {
        set_platform_playback_activity(true);
        if self.cast.is_active() {
            self.cast.play();
            return;
        }
        self.wake_epoch.fetch_add(1, Ordering::SeqCst);
        if self.device_error.load(Ordering::Acquire)
            || self.device_suspended.load(Ordering::SeqCst)
        {
            self.suppress_ended();
            let _ = self.audio_tx.send(AudioThreadCmd::Reconnect);
        }
        let had_player = {
            let guard = lock_unpoisoned(&self.player);
            if let Some(ref p) = *guard {
                if p.is_paused() {
                    p.resume_with_fade();
                } else {
                    p.play();
                }
                true
            } else {
                false
            }
        };
        if !had_player {
            let _ = self.recover_unattached_playback();
        }
        if let Some(ref f) = *lock_unpoisoned(&self.fading_out) {
            if f.player.is_paused() {
                f.player.resume_with_fade();
            } else {
                f.player.play();
            }
        }
        self.crossfade_wake.notify_waiters();
        self.wake_watcher();
    }

    pub fn pause(&self) {
        if self.cast.is_active() {
            self.cast.pause();
            return;
        }
        if let Some(ref p) = *lock_unpoisoned(&self.player) {
            p.pause();
        }
        if let Some(ref f) = *lock_unpoisoned(&self.fading_out) {
            f.player.pause();
        }
        self.wake_watcher();
    }

    pub fn toggle_pause(&self) -> bool {
        if self.cast.is_active() {
            let now_playing = self.cast.toggle_pause();
            if now_playing {
                set_platform_playback_activity(true);
            }
            return now_playing;
        }
        let toggled = {
            let guard = lock_unpoisoned(&self.player);
            guard.as_ref().map(|p| {
                if p.is_paused() {
                    self.wake_epoch.fetch_add(1, Ordering::SeqCst);
                    if self.device_error.load(Ordering::Acquire)
                        || self.device_suspended.load(Ordering::SeqCst)
                    {
                        self.suppress_ended();
                        let _ = self.audio_tx.send(AudioThreadCmd::Reconnect);
                    }
                    p.resume_with_fade();
                    set_platform_playback_activity(true);
                    true
                } else {
                    p.pause();
                    false
                }
            })
        };
        let now_playing = match toggled {
            Some(playing) => playing,
            None => {
                if self.recover_unattached_playback() {
                    set_platform_playback_activity(true);
                    return true;
                }
                return false;
            }
        };
        if let Some(ref f) = *lock_unpoisoned(&self.fading_out) {
            if now_playing {
                f.player.resume_with_fade();
            } else {
                f.player.pause();
            }
        }
        if now_playing {
            self.crossfade_wake.notify_waiters();
        }
        self.wake_watcher();
        now_playing
    }

    fn stop_local_only(&self) {
        self.cancel_transitions(false);
        *lock_unpoisoned(&self.next_track_hint) = None;
        *lock_unpoisoned(&self.ab_loop) = None;
        *lock_unpoisoned(&self.sleep_timer) = None;
        self.has_track.store(false, Ordering::Relaxed);
        let _ = self.bump_load_gen();
        self.loading_gen.store(0, Ordering::Release);
        self.seek_gen.fetch_add(1, Ordering::AcqRel);
        self.seek_to_end_gen.store(0, Ordering::Release);
        *lock_unpoisoned(&self.pending_seek) = None;
        self.abort_active_live();
        self.teardown_active_player_and_fx();
        lock_unpoisoned(&self.position_clock).reset(0.0);
        self.wake_watcher();
    }

    pub fn stop(&self) {
        if self.cast.is_active() {
            *lock_unpoisoned(&self.sleep_timer) = None;
            self.cast.stop();
        }
        self.stop_local_only();
        set_platform_playback_activity(false);
        let _ = self.audio_tx.send(AudioThreadCmd::Suspend {
            expected_wake_epoch: None,
        });
    }

    pub fn set_volume(&self, vol: f32) {
        let clamped = if vol.is_finite() {
            vol.clamp(0.0, 1.0)
        } else {
            0.0
        };
        *lock_unpoisoned(&self.volume) = clamped;
        if self.cast.is_active() {
            // Cast/DLNA speakers apply their own hardware volume taper.
            self.cast.set_volume(clamped);
            return;
        }
        let gain = perceptual_volume_gain(clamped);
        let in_gain = f32::from_bits(self.fade_in_gain_bits.load(Ordering::Acquire));
        if let Some(ref p) = *lock_unpoisoned(&self.player) {
            p.set_smooth_gain((gain * in_gain).clamp(0.0, 1.0));
        }
        if let Some(ref f) = *lock_unpoisoned(&self.fading_out) {
            f.player.set_smooth_gain((gain * f.gain).clamp(0.0, 1.0));
        }
    }

    pub fn set_normalize_volume(&self, enabled: bool) {
        self.fx.loudness.set_enabled(enabled);
    }

    pub fn set_sleep_timer_mins(&self, mins: u32) {
        if mins == 0 {
            *lock_unpoisoned(&self.sleep_timer) = None;
        } else {
            let dur = Duration::from_secs(u64::from(mins) * 60);
            let dl = Instant::now() + dur;
            *lock_unpoisoned(&self.sleep_timer) = Some(SleepTimerState::Deadline(dl));
            if self.cast.is_active() {
                let eng = self.clone();
                self.rt.spawn(async move {
                    tokio::time::sleep(dur).await;
                    let matched = {
                        let mut st = lock_unpoisoned(&eng.sleep_timer);
                        if matches!(*st, Some(SleepTimerState::Deadline(cur)) if cur == dl) {
                            *st = None;
                            true
                        } else {
                            false
                        }
                    };
                    if matched {
                        eng.pause();
                        eng.notify_sleep_timer_paused();
                    }
                });
            } else {
                self.wake_watcher();
            }
        }
    }

    pub fn set_sleep_timer_end_of_track(&self) {
        *lock_unpoisoned(&self.sleep_timer) = Some(SleepTimerState::EndOfTrack);
        self.clear_prefetch();
        self.wake_watcher();
    }

    pub fn clear_sleep_timer(&self) {
        *lock_unpoisoned(&self.sleep_timer) = None;
    }

    pub fn cycle_ab_loop(&self, pos_secs: f64) {
        if !self.has_track.load(Ordering::Acquire) || !pos_secs.is_finite() {
            *lock_unpoisoned(&self.ab_loop) = None;
            return;
        }
        let clean = pos_secs.max(0.0);
        let mut guard = lock_unpoisoned(&self.ab_loop);
        let next = match *guard {
            None => Some((clean, None)),
            Some((a, None)) => {
                if clean > a + 0.5 {
                    Some((a, Some(clean)))
                } else {
                    Some((clean, None))
                }
            }
            Some((_, Some(_))) => None,
        };
        let completed_loop = matches!(next, Some((_, Some(_))));
        *guard = next;
        drop(guard);
        if completed_loop {
            self.clear_prefetch();
        }
        self.wake_watcher();
    }

    pub fn clear_ab_loop(&self) {
        *lock_unpoisoned(&self.ab_loop) = None;
        self.wake_watcher();
    }

    pub fn set_ab_loop_range(&self, start_secs: f64, end_secs: f64) -> bool {
        if !self.has_track.load(Ordering::Acquire)
            || !start_secs.is_finite()
            || !end_secs.is_finite()
        {
            return false;
        }
        let a = start_secs.min(end_secs).max(0.0);
        let b = start_secs.max(end_secs).max(0.0);
        if b <= a + 0.5 {
            return false;
        }
        *lock_unpoisoned(&self.ab_loop) = Some((a, Some(b)));
        self.clear_prefetch();
        self.wake_watcher();
        true
    }

    fn trigger_sleep_fade_out(&self) {
        let eng = self.clone();
        let start_gen = self.load_gen.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let base_vol = *lock_unpoisoned(&eng.volume);
            let base_gain = perceptual_volume_gain(base_vol);
            for step in 1..=48 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if eng.load_gen.load(Ordering::Acquire) != start_gen
                    || !eng.has_track.load(Ordering::Acquire)
                {
                    return;
                }
                let g = (1.0 - step as f32 / 48.0).clamp(0.0, 1.0);
                if let Some(ref p) = *lock_unpoisoned(&eng.player) {
                    if p.is_paused() {
                        break;
                    }
                    p.set_smooth_gain((base_gain * g).clamp(0.0, 1.0));
                }
            }
            if eng.load_gen.load(Ordering::Acquire) == start_gen {
                eng.pause();
                eng.set_volume(base_vol);
                eng.notify_sleep_timer_paused();
            }
        });
    }

    fn notify_sleep_timer_paused(&self) {
        if self.window_hidden.load(Ordering::Acquire) {
            if let Some(ref tx) = *lock_unpoisoned(&self.bg_tx) {
                let _ = tx.send(BgAction::Pause);
            }
        } else {
            let _ = self.event_tx.send(AppEvent::SleepTimerTriggered);
            (self.repaint_notify)();
        }
    }

    pub fn set_transition_config(&self, mode: TransitionMode, secs: f32) {
        let clean_secs = if secs.is_finite() {
            secs.clamp(1.5, 12.0)
        } else {
            5.0
        };
        let prev_mode = self.transition_mode.swap(mode.as_u8(), Ordering::AcqRel);
        let prev_secs = f32::from_bits(
            self.transition_secs_bits
                .swap(clean_secs.to_bits(), Ordering::AcqRel),
        );
        if mode == TransitionMode::Off {
            *lock_unpoisoned(&self.next_track_hint) = None;
            self.cancel_transitions(true);
        } else if prev_mode != mode.as_u8() || (prev_secs - clean_secs).abs() > 0.2 {
            self.clear_prefetch();
        }
        self.wake_watcher();
    }

    pub fn set_next_track_hint(&self, mut hint: Option<PrefetchTrackHint>) {
        if TransitionMode::from_u8(self.transition_mode.load(Ordering::Acquire))
            == TransitionMode::Off
        {
            hint = None;
        }
        let matches_existing_prefetch = match (&hint, &*lock_unpoisoned(&self.prefetch)) {
            (
                Some(h),
                PrefetchState::Loading {
                    track_id,
                    queue_index,
                    ..
                },
            )
            | (
                Some(h),
                PrefetchState::Promoting {
                    track_id,
                    queue_index,
                    ..
                },
            )
            | (
                Some(h),
                PrefetchState::Failed {
                    track_id,
                    queue_index,
                },
            ) => *track_id == h.track_id && *queue_index == h.queue_index,
            (Some(h), PrefetchState::Ready(prep)) => {
                prep.hint.track_id == h.track_id && prep.hint.queue_index == h.queue_index
            }
            (None, PrefetchState::Idle) => true,
            _ => false,
        };
        *lock_unpoisoned(&self.next_track_hint) = hint;
        if !matches_existing_prefetch {
            self.clear_prefetch();
        }
    }

    fn try_remove_part_once(path: &std::path::Path) -> bool {
        match std::fs::remove_file(path) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        }
    }

    fn remove_part_file_with_retry(&self, path: PathBuf) {
        if Self::try_remove_part_once(&path) {
            return;
        }
        self.rt.spawn(async move {
            for _ in 0..6 {
                tokio::time::sleep(Duration::from_millis(65)).await;
                if Self::try_remove_part_once(&path) {
                    return;
                }
            }
        });
    }

    fn cleanup_fading_out(&self) {
        self.fx.crossfade_active.store(false, Ordering::Release);
        self.fx.reset_crossfade_ceiling();
        // Bind outside `if let` so the `MutexGuard` drops BEFORE `stop()`, `drop()`, and file I/O
        // (Rust 2021 keeps temporaries in `if let` scrutinees alive through the entire block).
        let fading = lock_unpoisoned(&self.fading_out).take();
        if let Some(fading) = fading {
            fading.player.set_smooth_gain(0.0);
            fading.player.set_volume(0.0);
            fading.player.stop();
            drop(fading.player);
            if let Some(cancel) = fading.download_cancel {
                cancel.store(true, Ordering::Release);
            }
            if let Some(abort) = fading.download_abort {
                abort.abort();
            }
            if let Some(live) = fading.live {
                live.abort();
            }
            if let Some(part) = fading.part_path {
                self.remove_part_file_with_retry(part);
            }
        }
        self.fx.prune_dead_reverb_slots();
        self.fx.reverb_exchange.drain_reclaimed();
    }

    fn clear_promoted_reset_on_error(
        &self,
        track_id: u64,
        live_check: &Arc<LiveDownload>,
        removed_part: Option<&Path>,
        error: &str,
    ) {
        let failed_lgen = {
            let mut active_guard = lock_unpoisoned(&self.active);
            if let Some(ref mut act) = *active_guard {
                if act.track_id == track_id
                    && act
                        .live
                        .as_ref()
                        .is_some_and(|l| Arc::ptr_eq(l, live_check))
                    && act.live_reset_epoch != live_check.reset_epoch()
                {
                    act.live = None;
                    act.live_reset_epoch = 0;
                    if removed_part.is_some() && act.part_path.as_deref() == removed_part {
                        act.part_path = None;
                    }
                    let lgen = self.load_gen.load(Ordering::Acquire);
                    let active_lgen = self.active_load_gen.load(Ordering::Acquire);
                    // Only emit `TrackLoadFailed` when this promoted track still owns the
                    // current `load_gen`, never misattributing its failure to a newer track load.
                    (lgen != 0 && active_lgen == lgen).then_some(lgen)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(lgen) = failed_lgen {
            if self.load_gen.load(Ordering::Acquire) == lgen {
                self.emit_track_load_event(AppEvent::TrackLoadFailed {
                    generation: lgen,
                    error: error.to_string(),
                });
            }
        }
    }

    fn clear_prefetch(&self) {
        let prev = std::mem::replace(&mut *lock_unpoisoned(&self.prefetch), PrefetchState::Idle);
        match prev {
            PrefetchState::Loading { cancel, .. } | PrefetchState::Promoting { cancel, .. } => {
                cancel.store(true, Ordering::Release);
                self.load_gen_notify.notify_waiters();
            }
            PrefetchState::Ready(prep) => {
                if let Some(cancel) = prep.source.download_cancel {
                    cancel.store(true, Ordering::Release);
                }
                if let Some(abort) = prep.source.download_abort {
                    abort.abort();
                }
                if let Some(live) = prep.source.live {
                    live.abort();
                }
                if let Some(part) = prep.source.part_path {
                    self.remove_part_file_with_retry(part);
                }
            }
            PrefetchState::Idle | PrefetchState::Failed { .. } => {}
        }
    }

    fn cancel_transitions(&self, restore_active_player: bool) {
        self.transition_gen.fetch_add(1, Ordering::AcqRel);
        self.crossfade_wake.notify_waiters();
        self.fade_in_gain_bits
            .store(1.0f32.to_bits(), Ordering::Release);
        let nudge = lock_unpoisoned(&self.fade_in_nudge).take();
        if let Some(nudge) = nudge {
            nudge.store(1.0f32.to_bits(), Ordering::Release);
        }
        *lock_unpoisoned(&self.automix_badge) = None;
        self.cleanup_fading_out();
        self.clear_prefetch();
        if restore_active_player {
            let vol = perceptual_volume_gain(*lock_unpoisoned(&self.volume));
            if let Some(ref p) = *lock_unpoisoned(&self.player) {
                p.set_smooth_gain(vol);
            }
        }
    }

    fn check_transition_watcher(&self, song_pos_secs: f64) {
        let mode = TransitionMode::from_u8(self.transition_mode.load(Ordering::Acquire));
        if mode == TransitionMode::Off {
            return;
        }
        if matches!(
            *lock_unpoisoned(&self.sleep_timer),
            Some(SleepTimerState::EndOfTrack)
        ) || matches!(*lock_unpoisoned(&self.ab_loop), Some((_, Some(_))))
        {
            return;
        }
        let fade_secs = f32::from_bits(self.transition_secs_bits.load(Ordering::Acquire));
        let Some((active_id, active_dur, active_cached)) = ({
            lock_unpoisoned(&self.active)
                .as_ref()
                .map(|a| (a.track_id, a.duration_secs, a.cached_path.clone()))
        }) else {
            return;
        };
        if !active_dur.is_finite() || active_dur < MIN_TRACK_SECS_FOR_TRANSITION {
            return;
        }
        let remaining = (active_dur - song_pos_secs).max(0.0);

        // Stage B: promote ready prefetched track when hitting planned trigger window.
        let has_fading_out = lock_unpoisoned(&self.fading_out).is_some();
        let loading_gen = self.loading_gen.load(Ordering::Acquire);
        let trigger_ready: Option<(Box<PreparedNext>, Arc<AtomicBool>)> = {
            let mut pf = lock_unpoisoned(&self.prefetch);
            match &*pf {
                PrefetchState::Ready(prep)
                    if can_promote_prefetched_next(
                        remaining,
                        prep.plan.out_trigger_remaining_secs,
                        has_fading_out,
                        loading_gen,
                    ) =>
                {
                    let cancel = Arc::new(AtomicBool::new(false));
                    let track_id = prep.hint.track_id;
                    let queue_index = prep.hint.queue_index;
                    match std::mem::replace(
                        &mut *pf,
                        PrefetchState::Promoting {
                            track_id,
                            queue_index,
                            cancel: cancel.clone(),
                        },
                    ) {
                        PrefetchState::Ready(p) => Some((p, cancel)),
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        if let Some((prep, promote_cancel)) = trigger_ready {
            self.trigger_crossfade(*prep, promote_cancel);
            return;
        }

        // Stage A: arm background prefetch ~12s before the transition starts.
        // Allows `RepeatMode::One` and adjacent duplicate track IDs; `spawn_prefetch_task`
        // independently guards against live in-flight `.part` collisions when uncached.
        if can_arm_prefetch_hint(remaining, fade_secs, has_fading_out, loading_gen) {
            let hint_opt = lock_unpoisoned(&self.next_track_hint).clone();
            let Some(hint) = hint_opt else {
                return;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            {
                let mut pf = lock_unpoisoned(&self.prefetch);
                if !matches!(*pf, PrefetchState::Idle) {
                    return;
                }
                *pf = PrefetchState::Loading {
                    track_id: hint.track_id,
                    queue_index: hint.queue_index,
                    cancel: cancel.clone(),
                };
            }
            let active_cached_path =
                active_cached.or_else(|| self.cache.resolve_valid_cached(active_id));
            self.spawn_prefetch_task(
                hint,
                active_dur,
                active_cached_path,
                mode,
                fade_secs,
                cancel,
            );
        }
    }

    fn clear_promoting_if_matches(&self, promote_cancel: &Arc<AtomicBool>) {
        let mut pf = lock_unpoisoned(&self.prefetch);
        if matches!(
            *pf,
            PrefetchState::Promoting { ref cancel, .. } if Arc::ptr_eq(cancel, promote_cancel)
        ) {
            *pf = PrefetchState::Idle;
        }
    }

    fn clear_prefetch_if_cancelled(&self, cancel: &Arc<AtomicBool>) -> bool {
        if cancel.load(Ordering::Acquire) {
            let mut pf = lock_unpoisoned(&self.prefetch);
            if matches!(
                &*pf,
                PrefetchState::Loading { cancel: cur, .. } if Arc::ptr_eq(cur, cancel)
            ) {
                *pf = PrefetchState::Idle;
            }
            return true;
        }
        false
    }

    fn set_prefetch_failed_if_loading(
        &self,
        cancel: &Arc<AtomicBool>,
        track_id: u64,
        queue_index: usize,
    ) {
        let mut pf = lock_unpoisoned(&self.prefetch);
        if matches!(
            &*pf,
            PrefetchState::Loading { cancel: cur, .. } if Arc::ptr_eq(cur, cancel)
        ) {
            if cancel.load(Ordering::Acquire) {
                *pf = PrefetchState::Idle;
            } else {
                *pf = PrefetchState::Failed {
                    track_id,
                    queue_index,
                };
            }
        }
    }

    fn spawn_prefetch_task(
        &self,
        hint: PrefetchTrackHint,
        out_dur_secs: f64,
        out_cached_path: Option<PathBuf>,
        mode: TransitionMode,
        fade_secs: f32,
        cancel: Arc<AtomicBool>,
    ) {
        let engine = self.clone();
        let expected_load_gen = self.load_gen.load(Ordering::Acquire);
        let fallback_in_dur = (hint.duration_hint_ms as f64 / 1000.0).max(0.0);

        self.rt.spawn(async move {
            if engine.clear_prefetch_if_cancelled(&cancel)
                || engine.load_gen.load(Ordering::Acquire) != expected_load_gen
            {
                return;
            }

            let mut in_cached_path: Option<PathBuf> =
                engine.cache.resolve_valid_cached(hint.track_id);
            let mut in_part_path: Option<PathBuf> = None;
            let mut in_live: Option<Arc<LiveDownload>> = None;
            let mut in_dl_abort: Option<tokio::task::AbortHandle> = None;
            let mut in_quality = if in_cached_path.is_some() {
                engine.cache.read_quality(hint.track_id)
            } else if hint.prefer_hq {
                StreamQuality::Hq256
            } else {
                StreamQuality::Standard
            };
            let mut in_dur_secs = fallback_in_dur;

            if in_cached_path.is_none() {
                if get_live(hint.track_id).is_some() {
                    engine.set_prefetch_failed_if_loading(&cancel, hint.track_id, hint.queue_index);
                    return;
                }
                let seq = engine.prefetch_part_seq.fetch_add(1, Ordering::Relaxed);
                let part_path = engine
                    .cache
                    .part_path(hint.track_id, 1_000_000_000_000 + seq);
                let final_path = engine.cache.track_path(hint.track_id);
                let live_guard = register_live(hint.track_id, part_path.clone());
                let live_ref = live_guard.live.clone();
                let Ok(dl_sink) = DiskStreamSink::create(part_path.clone(), live_ref.clone())
                else {
                    drop(live_guard);
                    engine.remove_part_file_with_retry(part_path);
                    engine.set_prefetch_failed_if_loading(&cancel, hint.track_id, hint.queue_index);
                    return;
                };
                let dl_sink = Arc::new(dl_sink);

                let dl_client = hint.client.clone();
                let dl_final = final_path.clone();
                let dl_part = part_path.clone();
                let dl_engine = engine.clone();
                let dl_cache = engine.cache.clone();
                let dl_active = engine.active.clone();
                let dl_prefetch = engine.prefetch.clone();
                let dl_cancel = cancel.clone();
                let dl_live_check = live_ref.clone();
                let dl_track_id = hint.track_id;
                let dl_prefer_hq = hint.prefer_hq;
                let dl_cache_limit = hint.cache_limit_mb;

                let mut dl_task = tokio::spawn(async move {
                    let res = dl_client
                        .stream_track_from_offset(
                            dl_track_id,
                            dl_prefer_hq,
                            0.0,
                            fallback_in_dur,
                            dl_sink.as_ref(),
                        )
                        .await;
                    match res {
                        Ok(outcome) => {
                            if dl_cancel.load(Ordering::Acquire) {
                                drop(dl_sink);
                                drop(live_guard);
                                let _ = tokio::fs::remove_file(&dl_part).await;
                                return Err("Prefetch cancelled".to_string());
                            }
                            let complete = outcome.is_complete_from_zero;
                            let quality = outcome.quality;
                            let final_for_fin = dl_final.clone();
                            let cache_for_fin = dl_cache.clone();
                            let cancel_for_fin = dl_cancel.clone();
                            let fin_res = tokio::task::spawn_blocking(move || {
                                finalize_stream_download(
                                    dl_sink.as_ref(),
                                    live_guard,
                                    complete,
                                    &final_for_fin,
                                    Some(cancel_for_fin.as_ref()),
                                    Some((&cache_for_fin, dl_track_id, quality)),
                                )
                            })
                            .await
                            .map_err(|e| format!("Prefetch finalize join failed: {e}"))
                            .and_then(|r| r);
                            match fin_res {
                                Ok(false) => {
                                    let _ = tokio::fs::remove_file(&dl_part).await;
                                    return Err("Prefetch cancelled".to_string());
                                }
                                Err(err) => {
                                    let _ = tokio::fs::remove_file(&dl_part).await;
                                    dl_engine.clear_promoted_reset_on_error(
                                        dl_track_id,
                                        &dl_live_check,
                                        Some(dl_part.as_path()),
                                        &err,
                                    );
                                    return Err(err);
                                }
                                Ok(true) => {}
                            }
                            let resolved_dur = outcome
                                .resolved_duration_secs
                                .unwrap_or(0.0)
                                .max(dl_live_check.resolved_duration_secs().unwrap_or(0.0));
                            let live_epoch_now = dl_live_check.reset_epoch();
                            // Inspect promoted `active` under strict `active -> player` order:
                            // if the promoted live prefetch underwent a candidate reset after
                            // promotion, its `GrowingReader` is permanently invalidated; keep
                            // `act.live` intact while spawning a replacement rebuild from the
                            // completed file so watcher does not fire premature `AudioEnded`.
                            let (active_tid, promoted_rebuild) = {
                                let mut active_guard = lock_unpoisoned(&dl_active);
                                let player_guard = lock_unpoisoned(&dl_engine.player);
                                if let Some(ref mut act) = *active_guard {
                                    let matches_live = act.track_id == dl_track_id
                                        && act
                                            .live
                                            .as_ref()
                                            .is_some_and(|l| Arc::ptr_eq(l, &dl_live_check));
                                    let rebuild = if matches_live
                                        && act.live_reset_epoch != live_epoch_now
                                    {
                                        let expected_lgen =
                                            dl_engine.load_gen.load(Ordering::Acquire);
                                        let active_lgen =
                                            dl_engine.active_load_gen.load(Ordering::Acquire);
                                        if expected_lgen != 0 && active_lgen == expected_lgen {
                                            let expected_sgen =
                                                dl_engine.seek_gen.load(Ordering::Acquire);
                                            let was_paused = player_guard
                                                .as_ref()
                                                .is_some_and(|p| p.is_paused());
                                            let resume_pos =
                                                lock_unpoisoned(&dl_engine.position_clock)
                                                    .song_secs;
                                            let mut meta = act.clone();
                                            meta.cached_path = complete.then(|| dl_final.clone());
                                            meta.part_path = (!complete).then(|| dl_part.clone());
                                            meta.live = None;
                                            meta.live_reset_epoch = 0;
                                            meta.download_cancel = None;
                                            meta.download_abort = None;
                                            if resolved_dur > meta.duration_secs {
                                                meta.duration_secs = resolved_dur;
                                            }
                                            Some((
                                                expected_lgen,
                                                expected_sgen,
                                                meta,
                                                resume_pos,
                                                was_paused,
                                            ))
                                        } else {
                                            // Another load already superseded `load_gen`: clear
                                            // `act.live` so watcher cannot stay stuck suppressing
                                            // `AudioEnded` if the concurrent load later fails.
                                            if complete {
                                                act.cached_path = Some(dl_final.clone());
                                                act.part_path = None;
                                            }
                                            act.live = None;
                                            act.live_reset_epoch = 0;
                                            act.download_cancel = None;
                                            act.download_abort = None;
                                            None
                                        }
                                    } else {
                                        if matches_live && complete {
                                            act.cached_path = Some(dl_final.clone());
                                            act.part_path = None;
                                            act.live = None;
                                            act.live_reset_epoch = 0;
                                            act.download_cancel = None;
                                            act.download_abort = None;
                                            if resolved_dur > act.duration_secs {
                                                act.duration_secs = resolved_dur;
                                            }
                                        }
                                        None
                                    };
                                    (Some(act.track_id), rebuild)
                                } else {
                                    (None, None)
                                }
                            };
                            // Update `PrefetchState::Ready` and trigger cache eviction BEFORE
                            // spawning `promoted_rebuild` so `commit_replacement_player` aborting
                            // `old_active.download_abort` can never cancel `enforce_limit_preserving`.
                            if complete {
                                if let PrefetchState::Ready(ref mut prep) =
                                    *lock_unpoisoned(&dl_prefetch)
                                {
                                    if prep.hint.track_id == dl_track_id
                                        && prep
                                            .source
                                            .live
                                            .as_ref()
                                            .is_some_and(|l| Arc::ptr_eq(l, &dl_live_check))
                                    {
                                        prep.source.cached_path = Some(dl_final.clone());
                                        prep.source.part_path = None;
                                        prep.source.live = None;
                                        prep.source.live_reset_epoch = 0;
                                        prep.source.download_abort = None;
                                    }
                                }
                                tokio::task::spawn_blocking(move || {
                                    let mut protected = [dl_track_id, dl_track_id];
                                    let count = if let Some(active_id) =
                                        active_tid.filter(|&id| id != dl_track_id)
                                    {
                                        protected[1] = active_id;
                                        2
                                    } else {
                                        1
                                    };
                                    dl_cache.enforce_limit_preserving(
                                        dl_cache_limit,
                                        &protected[..count],
                                    );
                                });
                            }
                            if let Some((
                                expected_lgen,
                                expected_sgen,
                                mut meta,
                                resume_pos,
                                was_paused,
                            )) = promoted_rebuild
                            {
                                // Spawn outside `dl_task` so `commit_replacement_player` tearing
                                // down `old_active.download_abort` cannot self-abort this task.
                                let rebuild_eng = dl_engine.clone();
                                let decode_path = if complete {
                                    dl_final.clone()
                                } else {
                                    dl_part.clone()
                                };
                                let live_for_err = dl_live_check.clone();
                                let live_origin = dl_live_check.start_offset_secs();
                                let seek_to = compute_fallback_seek_target(
                                    complete,
                                    false,
                                    true,
                                    0.0,
                                    resume_pos,
                                    live_origin,
                                );
                                dl_engine.rt.spawn(async move {
                                    let eng_blocking = rebuild_eng.clone();
                                    let path_blocking = decode_path.clone();
                                    // Match current crossfade fade-in gain on frame 0 to prevent
                                    // any brief volume pop when replacing mid-crossfade.
                                    let base_vol =
                                        perceptual_volume_gain(*lock_unpoisoned(&rebuild_eng.volume));
                                    let in_gain = f32::from_bits(
                                        rebuild_eng.fade_in_gain_bits.load(Ordering::Acquire),
                                    );
                                    let init_vol = if in_gain.is_finite() {
                                        (base_vol * in_gain).clamp(0.0, 1.0)
                                    } else {
                                        base_vol
                                    };
                                    let built = tokio::task::spawn_blocking(move || {
                                        eng_blocking
                                            .build_player_from_file_with_params(
                                                &path_blocking,
                                                true,
                                                seek_to,
                                                init_vol,
                                                None,
                                            )
                                            .map_err(CachedOpenError::into_message)
                                    })
                                    .await
                                    .map_err(|e| format!("Audio decode join failed: {e}"))
                                    .and_then(|r| r);
                                    match built {
                                        Ok((new_player, decoded_dur, applied_seek, used_mgen)) => {
                                            let origin = if complete {
                                                applied_seek
                                            } else {
                                                live_origin + applied_seek
                                            };
                                            meta.base_offset_secs = origin;
                                            if let Some(d) = decoded_dur {
                                                meta.duration_secs = meta.duration_secs.max(d);
                                            }
                                            let _ = rebuild_eng.commit_replacement_player(
                                                expected_lgen,
                                                Some(expected_sgen),
                                                new_player,
                                                meta,
                                                origin,
                                                used_mgen,
                                                was_paused,
                                            );
                                        }
                                        Err(err) => {
                                            let removed_part = if !complete {
                                                let p = decode_path.clone();
                                                rebuild_eng.remove_part_file_with_retry(decode_path);
                                                Some(p)
                                            } else {
                                                None
                                            };
                                            rebuild_eng.clear_promoted_reset_on_error(
                                                dl_track_id,
                                                &live_for_err,
                                                removed_part.as_deref(),
                                                &err,
                                            );
                                        }
                                    }
                                });
                            }
                            Ok(outcome)
                        }
                        Err(e) => {
                            drop(dl_sink);
                            drop(live_guard);
                            let _ = tokio::fs::remove_file(&dl_part).await;
                            dl_engine.clear_promoted_reset_on_error(
                                dl_track_id,
                                &dl_live_check,
                                Some(dl_part.as_path()),
                                &e,
                            );
                            Err(e)
                        }
                    }
                });
                let dl_abort = dl_task.abort_handle();

                // Wait up to ~6s for complete download (fast networks get full file + AutoMix),
                // or promote live streaming `.part` once >= STREAM_START_BYTES is buffered.
                // Event-driven via `select!` on `&mut dl_task` + `Notify` + single deadline timer
                // (zero 40ms timer polling; 0ms wakeup on download finish or cancellation).
                let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
                let mut dl_finished_ok = None;
                let mut dl_failed = false;
                loop {
                    let cancel_notified = engine.load_gen_notify.notified();
                    tokio::pin!(cancel_notified);
                    cancel_notified.as_mut().enable();
                    let live_notified = live_ref.notified();
                    tokio::pin!(live_notified);
                    live_notified.as_mut().enable();

                    if cancel.load(Ordering::Acquire)
                        || engine.load_gen.load(Ordering::Acquire) != expected_load_gen
                        || live_ref.is_aborted()
                    {
                        live_ref.abort();
                        dl_task.abort();
                        engine.remove_part_file_with_retry(part_path);
                        let _ = engine.clear_prefetch_if_cancelled(&cancel);
                        return;
                    }
                    let past_deadline = tokio::time::Instant::now() >= deadline;
                    if past_deadline && live_ref.written() >= STREAM_START_BYTES {
                        break;
                    }
                    tokio::select! {
                        biased;
                        () = &mut cancel_notified => {}
                        res = &mut dl_task => {
                            match res {
                                Ok(Ok(outcome)) => {
                                    dl_finished_ok = Some(outcome);
                                }
                                _ => {
                                    dl_failed = true;
                                }
                            }
                            break;
                        }
                        () = &mut live_notified, if past_deadline => {}
                        () = tokio::time::sleep_until(deadline), if !past_deadline => {}
                    }
                }

                if dl_failed {
                    engine.remove_part_file_with_retry(part_path);
                    engine.set_prefetch_failed_if_loading(&cancel, hint.track_id, hint.queue_index);
                    return;
                }

                if let Some(outcome) = dl_finished_ok {
                    in_quality = outcome.quality;
                    if let Some(d) = outcome
                        .resolved_duration_secs
                        .or_else(|| live_ref.resolved_duration_secs())
                    {
                        in_dur_secs = in_dur_secs.max(d);
                    }
                    if outcome.is_complete_from_zero {
                        in_cached_path = Some(final_path);
                    } else {
                        in_part_path = Some(part_path);
                    }
                } else {
                    if live_ref.is_preview() {
                        in_quality = StreamQuality::Preview;
                    }
                    if let Some(d) = live_ref.resolved_duration_secs() {
                        in_dur_secs = in_dur_secs.max(d);
                    }
                    in_part_path = Some(part_path);
                    in_live = Some(live_ref);
                    in_dl_abort = Some(dl_abort);
                }
            }

            if engine.clear_prefetch_if_cancelled(&cancel)
                || engine.load_gen.load(Ordering::Acquire) != expected_load_gen
            {
                if let Some(abort) = in_dl_abort {
                    abort.abort();
                }
                if let Some(live) = in_live {
                    live.abort();
                }
                if let Some(part) = in_part_path {
                    engine.remove_part_file_with_retry(part);
                }
                return;
            }

            let effective_in_dur = in_dur_secs.max(1.0);
            let out_p = out_cached_path.clone();
            let in_p = in_cached_path.clone();
            let plan = tokio::task::spawn_blocking(move || {
                if mode == TransitionMode::AutoMix {
                    let out_tail = out_p
                        .as_deref()
                        .and_then(|p| analyze_tail_profile(p, out_dur_secs));
                    let in_head = in_p.as_deref().and_then(analyze_head_profile);
                    plan_transition(
                        mode,
                        fade_secs,
                        out_dur_secs,
                        effective_in_dur,
                        out_tail.as_ref(),
                        in_head.as_ref(),
                    )
                } else {
                    plan_transition(mode, fade_secs, out_dur_secs, effective_in_dur, None, None)
                }
            })
            .await
            .unwrap_or_else(|_| {
                plan_transition(
                    TransitionMode::Crossfade,
                    fade_secs,
                    out_dur_secs,
                    effective_in_dur,
                    None,
                    None,
                )
            });

            let mut pf = lock_unpoisoned(&engine.prefetch);
            let still_matching_loading = matches!(
                &*pf,
                PrefetchState::Loading { cancel: cur, .. } if Arc::ptr_eq(cur, &cancel)
            );
            if !still_matching_loading
                || cancel.load(Ordering::Acquire)
                || engine.load_gen.load(Ordering::Acquire) != expected_load_gen
            {
                drop(pf);
                if let Some(abort) = in_dl_abort {
                    abort.abort();
                }
                if let Some(live) = in_live {
                    live.abort();
                }
                if let Some(part) = in_part_path {
                    engine.remove_part_file_with_retry(part);
                }
                return;
            }

            let source = ActiveSource {
                track_id: hint.track_id,
                cached_path: in_cached_path,
                part_path: in_part_path,
                duration_secs: effective_in_dur,
                base_offset_secs: plan.in_start_secs,
                prefer_hq: hint.prefer_hq,
                cache_limit_mb: hint.cache_limit_mb,
                client: Some(hint.client.clone()),
                live_reset_epoch: in_live.as_ref().map_or(0, |l| l.reset_epoch()),
                live: in_live.clone(),
                download_cancel: in_live.as_ref().map(|_| cancel.clone()),
                download_abort: in_dl_abort,
            };
            *pf = PrefetchState::Ready(Box::new(PreparedNext {
                hint,
                source,
                quality: in_quality,
                plan,
            }));
            drop(pf);
            engine.notify_hidden_trim(Duration::from_secs(HIDDEN_POST_PREFETCH_TRIM_SECS));
        });
    }

    /// Schedules one lightweight (~300 byte, 0 audio bytes) SoundCloud play report after
    /// `cached_play_report_delay(duration_secs)`.
    ///
    /// - `direct_token_only = false`: used for local disk-cache hits (reports for both direct
    ///   `oauth_token` and OAuth 1-click).
    /// - `direct_token_only = true`: used for live network streams (reports strictly for manual
    ///   direct `oauth_token` via `POST api-v2/me/play-history`; skips OAuth 1-click since
    ///   Official API `/tracks/{urn}/stream` already logs plays on SoundCloud's backend).
    fn spawn_play_report(
        &self,
        client: SoundCloudClient,
        track_id: u64,
        duration_secs: f64,
        expected_gen: u64,
        direct_token_only: bool,
    ) {
        if track_id == 0 {
            return;
        }
        let engine = self.clone();
        let delay = cached_play_report_delay(duration_secs);
        self.rt.spawn(async move {
            if direct_token_only && !client.has_direct_token().await {
                return;
            }
            tokio::time::sleep(delay).await;
            if engine.load_gen.load(Ordering::Acquire) != expected_gen
                || engine.device_error.load(Ordering::Acquire)
            {
                return;
            }
            let actively_playing = {
                let guard = lock_unpoisoned(&engine.player);
                guard.as_ref().is_some_and(|p| !p.is_paused() && !p.empty())
            };
            if actively_playing {
                if direct_token_only {
                    client.report_direct_token_play(track_id).await;
                } else {
                    client.report_cached_play(track_id).await;
                }
                engine.notify_hidden_trim(Duration::from_secs(HIDDEN_POST_HTTP_TRIM_SECS));
            }
        });
    }

    fn spawn_cached_play_report(
        &self,
        client: SoundCloudClient,
        track_id: u64,
        duration_secs: f64,
        expected_gen: u64,
    ) {
        self.spawn_play_report(client, track_id, duration_secs, expected_gen, false);
    }

    fn discard_active_source(&self, source: ActiveSource) {
        if let Some(cancel) = source.download_cancel {
            cancel.store(true, Ordering::Release);
        }
        if let Some(abort) = source.download_abort {
            abort.abort();
        }
        if let Some(live) = source.live {
            live.abort();
        }
        if let Some(part) = source.part_path {
            self.remove_part_file_with_retry(part);
        }
    }

    fn trigger_crossfade(&self, mut prep: PreparedNext, promote_cancel: Arc<AtomicBool>) {
        let my_tgen = self.transition_gen.load(Ordering::Acquire);
        let expected_lgen = self.load_gen.load(Ordering::Acquire);
        let engine = self.clone();

        self.rt.spawn(async move {
            if promote_cancel.load(Ordering::Acquire) {
                engine.clear_promoting_if_matches(&promote_cancel);
                engine.discard_active_source(prep.source);
                return;
            }
            let cached = prep
                .source
                .cached_path
                .clone()
                .or_else(|| engine.cache.resolve_valid_cached(prep.hint.track_id));
            let live_opt = prep.source.live.clone();
            let from_cache = cached.is_some();
            let prep_in_start_secs = prep.plan.in_start_secs;
            let in_start_secs = if cached.is_some() {
                prep_in_start_secs
            } else {
                0.0
            };
            let initial_nudge = prep.plan.in_speed_ratio;
            let crossfade_nudge = if prep.plan.beat_matched && (initial_nudge - 1.0).abs() > 1e-4 {
                Some(Arc::new(AtomicU32::new(initial_nudge.to_bits())))
            } else {
                None
            };
            let nudge_for_build = crossfade_nudge.clone();
            let eng_build = engine.clone();
            let pref_track_id = prep.hint.track_id;

            let built = tokio::task::spawn_blocking(move || {
                if let Some(ref path) = cached {
                    let (p, d, a, used_mgen) = eng_build
                        .build_player_from_file_with_params(
                            path,
                            false,
                            in_start_secs,
                            0.0,
                            nudge_for_build,
                        )
                        .map_err(CachedOpenError::into_message)?;
                    Ok((p, d, a, used_mgen, None))
                } else if let Some(live) = live_opt {
                    let total = live.total();
                    match GrowingReader::open_with_head(live.clone()) {
                        Ok((reader, head, n)) => {
                            let live_epoch = reader.reset_epoch();
                            let opus = is_ogg_opus(&head[..n]);
                            let (mixer, output_sr, used_mgen) = eng_build.checkout_mixer();
                            let (p, d, a) = create_player_from_reader(
                                reader,
                                total,
                                false,
                                opus,
                                &mixer,
                                output_sr,
                                0.0,
                                nudge_for_build,
                                0.0,
                                eng_build.eq_params.clone(),
                                eng_build.time_pitch.clone(),
                                eng_build.fx.clone(),
                                false,
                            )?;
                            Ok((p, d, a, used_mgen, Some(live_epoch)))
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            // `finalize_stream_download` may have just renamed `part_path`
                            // into `final_path` before `live_guard.complete()` ran.
                            let final_path = eng_build
                                .cache
                                .resolve_valid_cached(pref_track_id)
                                .ok_or_else(|| format!("Open prefetch stream failed: {e}"))?;
                            let (p, d, a, used_mgen) = eng_build
                                .build_player_from_file_with_params(
                                    &final_path,
                                    false,
                                    prep_in_start_secs,
                                    0.0,
                                    nudge_for_build,
                                )
                                .map_err(CachedOpenError::into_message)?;
                            Ok((p, d, a, used_mgen, None))
                        }
                        Err(e) => Err(format!("Open prefetch stream failed: {e}")),
                    }
                } else {
                    Err("No cached or streaming prefetch source".to_string())
                }
            })
            .await
            .map_err(|e| format!("Crossfade player join failed: {e}"))
            .and_then(|r| r);

            let Ok((new_player, decoded_dur, applied_seek, used_mgen, opened_live_epoch)) = built
            else {
                engine.clear_promoting_if_matches(&promote_cancel);
                engine.discard_active_source(prep.source);
                return;
            };
            let live_reset_stale = opened_live_epoch.is_some_and(|ep| {
                prep.source
                    .live
                    .as_ref()
                    .is_some_and(|l| l.reset_epoch() != ep)
            });
            if live_reset_stale {
                engine.clear_promoting_if_matches(&promote_cancel);
                new_player.set_volume(0.0);
                new_player.stop();
                drop(new_player);
                engine.discard_active_source(prep.source);
                return;
            }
            let used_growing_reader = opened_live_epoch.is_some();
            if let Some(ep) = opened_live_epoch {
                prep.source.live_reset_epoch = ep;
            }

            if promote_cancel.load(Ordering::Acquire)
                || engine.transition_gen.load(Ordering::Acquire) != my_tgen
                || engine.load_gen.load(Ordering::Acquire) != expected_lgen
                || engine.device_error.load(Ordering::Acquire)
            {
                engine.clear_promoting_if_matches(&promote_cancel);
                new_player.set_volume(0.0);
                new_player.stop();
                drop(new_player);
                engine.discard_active_source(prep.source);
                return;
            }

            if let Some(d) = decoded_dur {
                prep.source.duration_secs = prep.source.duration_secs.max(d);
            }
            let next_track_id = prep.hint.track_id;
            let next_dur = prep.source.duration_secs;
            let next_report_client = prep.source.client.clone();
            if let Some(resolved_cache) = engine.cache.resolve_valid_cached(prep.hint.track_id) {
                prep.source.cached_path = Some(resolved_cache);
                if !used_growing_reader {
                    if let Some(cancel) = prep.source.download_cancel.take() {
                        cancel.store(true, Ordering::Release);
                    }
                    if let Some(abort) = prep.source.download_abort.take() {
                        abort.abort();
                    }
                    if let Some(live) = prep.source.live.take() {
                        live.abort();
                    }
                    if let Some(part) = prep.source.part_path.take() {
                        engine.remove_part_file_with_retry(part);
                    }
                }
            }
            prep.source.base_offset_secs = applied_seek;

            // Swap incoming player to primary and demote outgoing player to `fading_out`.
            // Enforce strict lock order (`active` -> `player` -> `fading_out`) and re-validate
            // generations atomically under the locks to prevent AB-BA deadlocks & TOCTOU orphans.
            engine.cleanup_fading_out();
            let mut deferred_part_to_remove: Option<PathBuf> = None;
            let new_gen = {
                let mut active_guard = lock_unpoisoned(&engine.active);
                let mut guard = lock_unpoisoned(&engine.player);
                // Revalidate `reset_epoch` strictly under `active_guard` (the exact lock
                // `spawn_prefetch_task` holds before inspecting `active`) to close the
                // `Promoting` reset+completion TOCTOU gap.
                let live_epoch_ok = opened_live_epoch.is_none_or(|ep| {
                    prep.source
                        .live
                        .as_ref()
                        .is_none_or(|l| l.reset_epoch() == ep)
                });
                let still_valid = live_epoch_ok
                    && !promote_cancel.load(Ordering::Acquire)
                    && engine.transition_gen.load(Ordering::Acquire) == my_tgen
                    && !engine.device_error.load(Ordering::Acquire);
                let bumped = if still_valid {
                    engine
                        .load_gen
                        .compare_exchange(
                            expected_lgen,
                            expected_lgen.wrapping_add(1),
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .ok()
                        .map(|prev| prev.wrapping_add(1))
                } else {
                    None
                };
                let Some(next_gen) = bumped else {
                    drop(guard);
                    drop(active_guard);
                    engine.clear_promoting_if_matches(&promote_cancel);
                    new_player.set_volume(0.0);
                    new_player.stop();
                    drop(new_player);
                    engine.discard_active_source(prep.source);
                    return;
                };
                engine.suppress_ended();
                let paused = guard.as_ref().is_some_and(|p| p.is_paused());
                if paused {
                    new_player.pause();
                }
                let old_player = guard.replace(new_player);
                engine.player_mixer_gen.store(used_mgen, Ordering::Release);
                let mut old_active = active_guard.replace(prep.source);
                engine.active_load_gen.store(next_gen, Ordering::Release);
                if let Some(old_pl) = old_player {
                    let (part_path, live, download_cancel, download_abort) = match old_active.take()
                    {
                        Some(a) => (a.part_path, a.live, a.download_cancel, a.download_abort),
                        None => (None, None, None, None),
                    };
                    *lock_unpoisoned(&engine.fading_out) = Some(FadingOutPlayer {
                        player: old_pl,
                        gain: 1.0,
                        part_path,
                        live,
                        download_cancel,
                        download_abort,
                    });
                    engine.fx.set_crossfade_ceiling_for_gains(1.0, 0.0);
                    engine.fx.crossfade_active.store(true, Ordering::Release);
                } else if let Some(a) = old_active {
                    if let Some(c) = a.download_cancel {
                        c.store(true, Ordering::Release);
                    }
                    if let Some(abort) = a.download_abort {
                        abort.abort();
                    }
                    if let Some(l) = a.live {
                        l.abort();
                    }
                    deferred_part_to_remove = a.part_path;
                }
                next_gen
            };
            if let Some(part) = deferred_part_to_remove {
                engine.remove_part_file_with_retry(part);
            }

            lock_unpoisoned(&engine.position_clock).reset(applied_seek);
            engine.clear_promoting_if_matches(&promote_cancel);
            *lock_unpoisoned(&engine.ab_loop) = None;
            engine.has_track.store(true, Ordering::Release);
            engine.ended_notified.store(false, Ordering::Relaxed);
            engine
                .fade_in_gain_bits
                .store(0.0f32.to_bits(), Ordering::Release);
            *lock_unpoisoned(&engine.fade_in_nudge) = crossfade_nudge.clone();
            *lock_unpoisoned(&engine.automix_badge) = Some(AutoMixBadge {
                active_until: Instant::now()
                    + Duration::from_secs_f32(prep.plan.fade_secs.max(1.0) + 1.5),
                bpm: prep.plan.matched_bpm,
                beat_matched: prep.plan.beat_matched,
            });
            if let Some(report_client) = next_report_client {
                engine.spawn_play_report(
                    report_client,
                    next_track_id,
                    next_dur,
                    new_gen,
                    !from_cache,
                );
            }

            // Advance UI / Headless queue index without calling `play_track()`.
            if engine.window_hidden.load(Ordering::Acquire) {
                if let Some(ref tx) = *lock_unpoisoned(&engine.bg_tx) {
                    let _ = tx.send(BgAction::TrackCrossfaded {
                        queue_index: prep.hint.queue_index,
                        track_id: prep.hint.track_id,
                        generation: new_gen,
                        quality: prep.quality,
                    });
                }
            } else {
                let _ = engine.event_tx.send(AppEvent::TrackCrossfaded {
                    queue_index: prep.hint.queue_index,
                    track_id: prep.hint.track_id,
                    generation: new_gen,
                    quality: prep.quality,
                });
                (engine.repaint_notify)();
            }

            let fade_secs = prep.plan.fade_secs.max(1.0);
            let beat_matched = prep.plan.beat_matched;
            let mut fading_old_alive = true;
            let mut elapsed = 0.0f32;
            let mut last_tick = Instant::now();

            loop {
                if engine.transition_gen.load(Ordering::Acquire) != my_tgen {
                    engine.cleanup_fading_out();
                    return;
                }

                let paused = lock_unpoisoned(&engine.player)
                    .as_ref()
                    .is_some_and(|p| p.is_paused());
                if paused {
                    // Arm `Notified` BEFORE re-checking pause/cancel state so a concurrent
                    // `play()`, `toggle_pause()`, or `cancel_transitions()` never loses a wakeup.
                    let wake = engine.crossfade_wake.notified();
                    tokio::pin!(wake);
                    wake.as_mut().enable();
                    let still_paused = lock_unpoisoned(&engine.player)
                        .as_ref()
                        .is_some_and(|p| p.is_paused());
                    if still_paused && engine.transition_gen.load(Ordering::Acquire) == my_tgen {
                        wake.await;
                    }
                    last_tick = Instant::now();
                    continue;
                }

                tokio::time::sleep(Duration::from_millis(30)).await;
                if engine.transition_gen.load(Ordering::Acquire) != my_tgen {
                    engine.cleanup_fading_out();
                    return;
                }

                let paused_after_sleep = lock_unpoisoned(&engine.player)
                    .as_ref()
                    .is_some_and(|p| p.is_paused());
                let now = Instant::now();
                if paused_after_sleep {
                    last_tick = now;
                    continue;
                }
                let dt = now.saturating_duration_since(last_tick).as_secs_f32();
                last_tick = now;
                elapsed += dt;
                let t = (elapsed / fade_secs).clamp(0.0, 1.0);
                let (out_gain, in_gain) = equal_power_gains(t);
                if fading_old_alive {
                    engine.fx.set_crossfade_ceiling_for_gains(out_gain, in_gain);
                }
                let nudge = if beat_matched {
                    glide_speed_ratio(initial_nudge, t)
                } else {
                    1.0
                };

                engine
                    .fade_in_gain_bits
                    .store(in_gain.to_bits(), Ordering::Release);
                if beat_matched {
                    if let Some(ref nb) = crossfade_nudge {
                        nb.store(nudge.to_bits(), Ordering::Release);
                    }
                }

                let base_gain = perceptual_volume_gain(*lock_unpoisoned(&engine.volume));
                if let Some(ref p) = *lock_unpoisoned(&engine.player) {
                    p.set_smooth_gain((base_gain * in_gain).clamp(0.0, 1.0));
                }

                let drop_old_early = {
                    let mut fg = lock_unpoisoned(&engine.fading_out);
                    if let Some(ref mut f) = *fg {
                        if f.player.empty() {
                            true
                        } else {
                            f.gain = out_gain;
                            f.player
                                .set_smooth_gain((base_gain * out_gain).clamp(0.0, 1.0));
                            false
                        }
                    } else {
                        false
                    }
                };
                if drop_old_early {
                    fading_old_alive = false;
                    engine.cleanup_fading_out();
                }

                if t >= 1.0 {
                    break;
                }
            }

            if engine.transition_gen.load(Ordering::Acquire) == my_tgen {
                engine
                    .fade_in_gain_bits
                    .store(1.0f32.to_bits(), Ordering::Release);
                if let Some(ref nb) = crossfade_nudge {
                    nb.store(1.0f32.to_bits(), Ordering::Release);
                }
                *lock_unpoisoned(&engine.fade_in_nudge) = None;
                let base_gain = perceptual_volume_gain(*lock_unpoisoned(&engine.volume));
                if let Some(ref p) = *lock_unpoisoned(&engine.player) {
                    p.set_smooth_gain(base_gain);
                }
                engine.cleanup_fading_out();
                engine.notify_hidden_trim(Duration::from_secs(HIDDEN_POST_CROSSFADE_TRIM_SECS));
            }
        });
    }

    fn emit_track_load_event(&self, ev: AppEvent) {
        let ev = if self.window_hidden.load(Ordering::Acquire) {
            if let Some(ref tx) = *lock_unpoisoned(&self.bg_tx) {
                match ev {
                    AppEvent::TrackBuffering {
                        generation,
                        buffering,
                    } => {
                        let _ = tx.send(BgAction::TrackBuffering {
                            generation,
                            buffering,
                        });
                        return;
                    }
                    AppEvent::TrackLoadReady {
                        generation,
                        quality,
                    } => {
                        let _ = tx.send(BgAction::TrackLoadReady {
                            generation,
                            quality,
                        });
                        return;
                    }
                    AppEvent::TrackLoadFailed { generation, error } => {
                        let _ = tx.send(BgAction::TrackLoadFailed { generation, error });
                        return;
                    }
                    other => other,
                }
            } else {
                ev
            }
        } else {
            ev
        };
        let _ = self.event_tx.send(ev);
        if !self.window_hidden.load(Ordering::Acquire) {
            (self.repaint_notify)();
        }
    }

    /// Returns `true` while audio playback, stream loading, crossfade, or Cast streaming is active.
    pub fn is_background_playback_active(&self) -> bool {
        if self.cast.is_active() || self.loading_gen.load(Ordering::Acquire) != 0 {
            return true;
        }
        let playing = lock_unpoisoned(&self.player)
            .as_ref()
            .is_some_and(|p| !p.is_paused() && !p.empty());
        if playing {
            return true;
        }
        lock_unpoisoned(&self.fading_out).is_some()
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        let sleep_timer = match *lock_unpoisoned(&self.sleep_timer) {
            None => None,
            Some(SleepTimerState::EndOfTrack) => Some(SleepTimerStatus::EndOfTrack),
            Some(SleepTimerState::Deadline(dl)) => Some(SleepTimerStatus::RemainingSecs(
                dl.saturating_duration_since(Instant::now()).as_secs(),
            )),
        };

        if let Some(mut cast_snap) = self.cast.snapshot() {
            cast_snap.sleep_timer = sleep_timer;
            return cast_snap;
        }

        let has_track = self.has_track.load(Ordering::Relaxed);
        if !has_track {
            return PlaybackSnapshot {
                sleep_timer,
                ..PlaybackSnapshot::default()
            };
        }
        let duration_secs = lock_unpoisoned(&self.active)
            .as_ref()
            .map(|a| a.duration_secs)
            .unwrap_or(0.0);
        let (is_playing, live_pos) = match lock_unpoisoned(&self.player).as_ref() {
            Some(p) if !p.empty() => (
                !p.is_paused(),
                Some((p.get_pos().as_secs_f64(), p.underflow_song_secs())),
            ),
            _ => (false, None),
        };
        let seek_or_load = self.loading_gen.load(Ordering::Acquire) != 0
            || is_pending_seek_active(
                lock_unpoisoned(&self.pending_seek).as_ref(),
                Instant::now(),
            );
        let position_secs = if is_playing && !seek_or_load {
            if let Some((wall_secs, underflow_secs)) = live_pos {
                let speed = *lock_unpoisoned(&self.speed);
                lock_unpoisoned(&self.position_clock).peek_with_underflow(
                    wall_secs,
                    underflow_secs,
                    duration_secs,
                    speed,
                )
            } else {
                lock_unpoisoned(&self.position_clock).song_secs
            }
        } else {
            lock_unpoisoned(&self.position_clock).song_secs
        };
        let ab_loop = *lock_unpoisoned(&self.ab_loop);
        let automix_badge = {
            let mut guard = lock_unpoisoned(&self.automix_badge);
            match &*guard {
                Some(b) if Instant::now() < b.active_until => Some((b.bpm, b.beat_matched)),
                Some(_) => {
                    *guard = None;
                    None
                }
                None => None,
            }
        };

        PlaybackSnapshot {
            has_track,
            is_playing,
            position_secs,
            duration_secs,
            sleep_timer,
            ab_loop,
            automix_badge,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedOpenError {
    /// Cached file was evicted or removed before open — treat as a cache miss and
    /// fall back to streaming without deleting anything.
    NotFound(String),
    /// Transient OS/runtime failure (e.g., antivirus file lock, seek I/O failure,
    /// prefetch thread spawn failure, or blocking-pool join error) — MUST NOT
    /// delete valid `.audio`/`.q` cache files.
    Transient(String),
    /// Corrupt or unreadable audio container/codec payload — safe to evict from cache.
    Corrupt(String),
}

impl CachedOpenError {
    fn into_message(self) -> String {
        match self {
            Self::NotFound(msg) | Self::Transient(msg) | Self::Corrupt(msg) => msg,
        }
    }
}

fn map_cached_open_io_err(path: &Path, err: std::io::Error) -> CachedOpenError {
    let msg = format!("Failed to open {}: {err}", path.display());
    if err.kind() == std::io::ErrorKind::NotFound {
        CachedOpenError::NotFound(msg)
    } else {
        CachedOpenError::Transient(msg)
    }
}

fn classify_cached_decode_error(msg: String) -> CachedOpenError {
    if msg.starts_with("Failed to spawn audio-prefetch thread")
        || msg.starts_with("Audio decode join failed")
        || msg.starts_with("Cached seek join error")
        || msg.starts_with("Failed to open ")
        || msg.starts_with("Failed to read header of ")
        || msg.starts_with("Failed to seek ")
    {
        CachedOpenError::Transient(msg)
    } else {
        CachedOpenError::Corrupt(msg)
    }
}

#[inline]
fn should_evict_cached_file(err: &CachedOpenError) -> bool {
    matches!(err, CachedOpenError::Corrupt(_))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CachedSeekFailureAction {
    PreserveLocal,
    FallbackStream { evict_cache: bool },
}

#[inline]
fn decide_cached_seek_failure(err: &CachedOpenError) -> CachedSeekFailureAction {
    match err {
        CachedOpenError::Transient(_) => CachedSeekFailureAction::PreserveLocal,
        CachedOpenError::NotFound(_) => {
            CachedSeekFailureAction::FallbackStream { evict_cache: false }
        }
        CachedOpenError::Corrupt(_) => {
            CachedSeekFailureAction::FallbackStream { evict_cache: true }
        }
    }
}

/// Arms `pending_seek` while preserving the original committed player's `PositionClock`
/// across rapid coalesced seeks so a transient rollback never restores an earlier seek's
/// optimistic target.
fn arm_pending_seek(
    slot: &mut Option<PendingSeek>,
    clock: &mut PositionClock,
    sgen: u64,
    target_secs: f64,
    now: Instant,
) -> PositionClock {
    let committed_clock = slot.map_or(*clock, |prev| prev.committed_clock);
    *slot = Some(PendingSeek {
        sgen,
        started_at: now,
        committed_clock,
    });
    clock.reset(target_secs);
    committed_clock
}

/// Pure guard verifying an asynchronous seek still targets the active track generation
/// with no superseding seek, teardown, or concurrent track load in flight.
#[inline]
fn is_seek_still_valid(
    cur_seek_gen: u64,
    expected_seek_gen: u64,
    cur_load_gen: u64,
    cur_active_load_gen: u64,
    expected_load_gen: u64,
    cur_loading_gen: u64,
) -> bool {
    expected_load_gen != 0
        && cur_seek_gen == expected_seek_gen
        && cur_load_gen == expected_load_gen
        && cur_active_load_gen == expected_load_gen
        && cur_loading_gen == 0
}

/// Atomically advances `load_gen` from `expected_load_gen` -> `expected_load_gen + 1`
/// for an uncached live seek only when no newer seek, teardown, or track load has intervened.
fn try_advance_seek_load_gen(
    seek_gen: &AtomicU64,
    expected_seek_gen: u64,
    load_gen: &AtomicU64,
    active_load_gen: &AtomicU64,
    expected_load_gen: u64,
    loading_gen: &AtomicU64,
) -> Option<u64> {
    try_advance_seek_load_gen_with(
        seek_gen,
        expected_seek_gen,
        load_gen,
        active_load_gen,
        expected_load_gen,
        loading_gen,
        || {},
    )
}

fn try_advance_seek_load_gen_with<F>(
    seek_gen: &AtomicU64,
    expected_seek_gen: u64,
    load_gen: &AtomicU64,
    active_load_gen: &AtomicU64,
    expected_load_gen: u64,
    loading_gen: &AtomicU64,
    after_load_gen_cas: F,
) -> Option<u64>
where
    F: FnOnce(),
{
    if !is_seek_still_valid(
        seek_gen.load(Ordering::Acquire),
        expected_seek_gen,
        load_gen.load(Ordering::Acquire),
        active_load_gen.load(Ordering::Acquire),
        expected_load_gen,
        loading_gen.load(Ordering::Acquire),
    ) {
        return None;
    }
    let next_gen = expected_load_gen.wrapping_add(1);
    load_gen
        .compare_exchange(
            expected_load_gen,
            next_gen,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .ok()?;
    after_load_gen_cas();
    // Claim `loading_gen` via CAS (`0 -> next_gen`) so a concurrent `play_track()` that
    // already bumped `load_gen` and stored its own newer `loading_gen` is never overwritten
    // with the stale `next_gen`.
    if loading_gen
        .compare_exchange(0, next_gen, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    // Re-verify `load_gen` still belongs to `next_gen`: if a concurrent load/stop bumped
    // `load_gen` and already returned `loading_gen` to `0` before our CAS above, roll back
    // our stale `next_gen` mark so `loading_gen` can never remain permanently non-zero.
    if load_gen.load(Ordering::Acquire) != next_gen {
        let _ = loading_gen.compare_exchange(next_gen, 0, Ordering::AcqRel, Ordering::Relaxed);
        return None;
    }
    Some(next_gen)
}

/// Flushes a finished stream download, commits `part_path -> final_path` (and optional
/// `.q` sidecar) BEFORE marking `LiveGuard` complete, and aborts cleanly if cancelled
/// at any point so waiters never observe a false `STATE_DONE` on error or cancellation.
fn finalize_stream_download(
    dl_sink: &DiskStreamSink,
    live_guard: LiveGuard,
    complete: bool,
    final_path: &Path,
    cancel: Option<&AtomicBool>,
    quality_commit: Option<(&AudioCache, u64, StreamQuality)>,
) -> Result<bool, String> {
    let is_cancelled = |live: &LiveDownload| {
        cancel.is_some_and(|c| c.load(Ordering::Acquire)) || live.is_aborted()
    };
    if is_cancelled(&live_guard.live) {
        live_guard.live.abort();
        drop(live_guard);
        return Ok(false);
    }
    dl_sink.flush_remaining()?;
    if complete {
        if is_cancelled(&live_guard.live) {
            live_guard.live.abort();
            drop(live_guard);
            return Ok(false);
        }
        dl_sink.finalize_to(final_path)?;
        if let Some((cache, track_id, quality)) = quality_commit {
            cache.write_quality(track_id, quality);
        }
    }
    if is_cancelled(&live_guard.live) {
        live_guard.live.abort();
        drop(live_guard);
        return Ok(false);
    }
    live_guard.complete();
    Ok(true)
}

/// Pure engine guard for Stage B (promoting a ready prefetched track into crossfade).
///
/// Does not reject matching `track_id`s so cached `RepeatMode::One` and adjacent duplicate
/// queue items transition seamlessly.
#[inline]
fn can_promote_prefetched_next(
    remaining_secs: f64,
    out_trigger_remaining_secs: f64,
    has_fading_out: bool,
    loading_gen: u64,
) -> bool {
    !has_fading_out && loading_gen == 0 && remaining_secs <= out_trigger_remaining_secs
}

/// Pure engine guard for Stage A (arming background prefetch ahead of the fade trigger).
///
/// Does not reject matching `track_id`s; live in-flight downloads for an uncached same-ID track
/// remain protected inside `spawn_prefetch_task` via `get_live(hint.track_id).is_some()`.
#[inline]
fn can_arm_prefetch_hint(
    remaining_secs: f64,
    fade_secs: f32,
    has_fading_out: bool,
    loading_gen: u64,
) -> bool {
    !has_fading_out && loading_gen == 0 && remaining_secs <= f64::from(fade_secs) + 12.0
}

/// Maps a linear `[0.0, 1.0]` UI volume slider position to a perceptual (quadratic taper)
/// local audio amplitude gain. Keeps `0.0` silent and `1.0` full-scale while giving much finer
/// control at quiet listening levels (`0.5` slider -> `0.25` gain ≈ `-12 dB`).
#[inline]
pub fn perceptual_volume_gain(linear_slider: f32) -> f32 {
    if !linear_slider.is_finite() {
        return 0.0;
    }
    let x = linear_slider.clamp(0.0, 1.0);
    x * x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_and_offset_position_math_stays_exact() {
        let pos = advance_song_position(120.0, 0.0, 4.0, 1.5);
        assert!((pos - 126.0).abs() < 1e-6);

        let flat = advance_song_position(45.0, 10.0, 9.8, 1.0);
        assert!((flat - 45.0).abs() < 1e-6);
    }

    #[test]
    fn poisoned_preview_cache_detection_protects_fmp4_and_genuine_short_tracks() {
        assert!(is_poisoned_preview_cache(201.6, Some(30.02)));
        assert!(!is_poisoned_preview_cache(201.6, None));
        assert!(!is_poisoned_preview_cache(28.0, Some(28.0)));
        assert!(!is_poisoned_preview_cache(201.6, Some(201.6)));
    }

    #[test]
    fn player_mixer_staleness_catches_reconnects_after_concurrent_build() {
        assert!(!is_player_mixer_stale(false, true, false, false, 1, 2));
        assert!(!is_player_mixer_stale(true, false, false, false, 1, 2));
        assert!(!is_player_mixer_stale(true, true, true, false, 1, 2));
        assert!(!is_player_mixer_stale(true, true, false, true, 1, 2));
        assert!(!is_player_mixer_stale(true, true, false, false, 2, 2));
        assert!(is_player_mixer_stale(true, true, false, false, 1, 2));
    }

    #[test]
    fn position_clock_peeks_live_progress_monotonically_between_watcher_ticks() {
        let mut clock = PositionClock::default();
        clock.reset(30.0);
        // Live UI peek between 450ms watcher ticks tracks exact hardware wall delta
        let live_1 = clock.peek(0.016, 180.0, 1.0);
        let live_2 = clock.peek(0.032, 180.0, 1.0);
        assert!((live_1 - 30.016).abs() < 1e-6);
        assert!(live_2 > live_1);
        // Watcher advances anchor at 450ms; subsequent peek stays continuous
        let anchored = clock.advance(0.450, 180.0, 1.0);
        assert!((anchored - 30.450).abs() < 1e-6);
        let after_speed = clock.peek(0.550, 180.0, 1.5);
        assert!((after_speed - 30.600).abs() < 1e-6);
        // Never steps backward if a stale wall sample arrives
        assert!((clock.peek(0.400, 180.0, 1.0) - anchored).abs() < 1e-6);
    }

    #[test]
    fn position_clock_excludes_prefetch_underflow_silence_at_any_speed() {
        let mut clock = PositionClock::default();
        clock.reset(10.0);

        // Normal playback for 1.0s at 1.0x -> 11.0s.
        assert!((clock.advance_with_underflow(1.0, 0.0, 180.0, 1.0) - 11.0).abs() < 1e-6);

        // 2.0s stall at 1.0x (upstream counter 0.02s ahead due to pipeline latency):
        // song position must remain frozen at 11.0s and carry the 0.02s credit forward.
        assert!((clock.advance_with_underflow(3.0, 2.02, 180.0, 1.0) - 11.0).abs() < 1e-6);
        // Recovery: 0.50s wall passes (0.02s remaining silence + 0.48s real audio) -> 11.48s.
        assert!((clock.advance_with_underflow(3.5, 2.02, 180.0, 1.0) - 11.48).abs() < 1e-6);

        // 0.5s wall stall at 2.0x speed -> 1.0s of input underflow silence -> stays at 11.48s.
        assert!((clock.advance_with_underflow(4.0, 3.02, 180.0, 2.0) - 11.48).abs() < 1e-6);
        // Next 0.5s wall of real audio at 2.0x -> +1.0s song time = 12.48s.
        assert!((clock.advance_with_underflow(4.5, 3.02, 180.0, 2.0) - 12.48).abs() < 1e-6);
    }

    #[test]
    fn idle_suspend_policy_sleeps_when_stopped_or_paused_and_keeps_active_playback() {
        assert!(!should_keep_audio_awake(false, false));
        assert!(!should_keep_audio_awake(false, true));
        assert!(!should_keep_audio_awake(true, false));
        assert!(should_keep_audio_awake(true, true));
    }

    #[test]
    fn default_output_poll_interval_slows_down_while_window_is_hidden() {
        assert_eq!(default_output_poll_interval(false), Duration::from_secs(3));
        assert_eq!(default_output_poll_interval(true), Duration::from_secs(30));
    }

    #[test]
    fn perceptual_volume_gain_tapers_smoothly_and_sanitizes_inputs() {
        assert_eq!(perceptual_volume_gain(0.0), 0.0);
        assert_eq!(perceptual_volume_gain(1.0), 1.0);
        assert_eq!(perceptual_volume_gain(-0.5), 0.0);
        assert_eq!(perceptual_volume_gain(2.0), 1.0);
        assert_eq!(perceptual_volume_gain(f32::NAN), 0.0);
        assert_eq!(perceptual_volume_gain(f32::INFINITY), 0.0);
        assert!((perceptual_volume_gain(0.5) - 0.25).abs() < 1e-6);
        assert!(perceptual_volume_gain(0.2) < perceptual_volume_gain(0.5));
        assert!(perceptual_volume_gain(0.5) < perceptual_volume_gain(0.8));
    }

    #[test]
    fn transition_engine_guards_allow_same_track_id_repeat_one_and_block_overlap() {
        // Stage A: arms ~12s before fade regardless of whether next track shares active track_id.
        assert!(can_arm_prefetch_hint(15.0, 6.0, false, 0));
        assert!(!can_arm_prefetch_hint(25.0, 6.0, false, 0));
        // Blocked while another crossfade or manual load is active.
        assert!(!can_arm_prefetch_hint(10.0, 6.0, true, 0));
        assert!(!can_arm_prefetch_hint(10.0, 6.0, false, 7));

        // Stage B: promotes ready Repeat-One / duplicate-ID prefetch at trigger window.
        assert!(can_promote_prefetched_next(5.5, 6.0, false, 0));
        assert!(!can_promote_prefetched_next(7.0, 6.0, false, 0));
        // Blocked while a fade-out or manual load is already in progress.
        assert!(!can_promote_prefetched_next(5.5, 6.0, true, 0));
        assert!(!can_promote_prefetched_next(5.5, 6.0, false, 3));
    }

    #[test]
    fn adaptive_watcher_interval_uses_2000ms_only_when_hidden_and_safely_mid_track() {
        let base = WatcherSleepInput {
            window_hidden: true,
            has_ab_loop: false,
            has_sleep_timer: false,
            has_fading_out: false,
            duration_secs: 240.0,
            position_secs: 60.0,
            speed: 1.0,
            fade_secs: 5.0,
        };
        assert_eq!(
            compute_active_watcher_interval(base),
            Duration::from_millis(WATCHER_HIDDEN_DEEP_INTERVAL_MS)
        );

        // Visible window stays at 450ms.
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                window_hidden: false,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        // Active A-B loop, sleep timer, or ongoing fade stays at 450ms.
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                has_ab_loop: true,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                has_sleep_timer: true,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                has_fading_out: true,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        // Unknown/zero duration stays at 450ms.
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                duration_secs: 0.0,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                duration_secs: f64::NAN,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        // Entering fade_secs + 15s margin drops immediately back to 450ms.
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                position_secs: 221.0, // 19s left <= 5s + 15s
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
        // High playback speed (2.0x) checks wall-clock remaining (> 15s) too.
        assert_eq!(
            compute_active_watcher_interval(WatcherSleepInput {
                position_secs: 215.0, // 25s song left, but only 12.5s wall time at 2.0x
                speed: 2.0,
                fade_secs: 0.0,
                ..base
            }),
            Duration::from_millis(WATCHER_INTERVAL_MS)
        );
    }

    #[test]
    fn live_download_notified_enabled_before_check_never_loses_wakeup() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let tmp =
                std::env::temp_dir().join(format!("motly_notify_test_{}.part", std::process::id()));
            let guard = register_live(9_999_991, tmp.clone());
            let live = guard.live.clone();

            let notified = live.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            // Simulate a chunk arriving strictly AFTER `enable()` and BEFORE `.await`.
            live.add_written(16 * 1024);

            let woken = tokio::time::timeout(Duration::from_millis(50), notified).await;
            assert!(
                woken.is_ok(),
                "enabled Notified must resolve immediately without lost wakeup"
            );
            drop(guard);
            let _ = std::fs::remove_file(tmp);
        });
    }

    #[test]
    fn watcher_wake_sequence_prevents_lost_wakeups_before_wait() {
        let wake = (Mutex::new(0u64), Condvar::new());
        let seen = *lock_unpoisoned(&wake.0);
        // Control command fires while watcher is computing interval (before locking to wait).
        notify_watcher_wake(&wake);
        let current = *lock_unpoisoned(&wake.0);
        assert_ne!(
            current, seen,
            "pending wake sequence must advance so watcher skips sleeping on stale interval"
        );
    }

    #[test]
    fn seek_guard_rejects_stale_load_gen_and_in_flight_track_load() {
        // Exact match with active track and idle loader passes.
        assert!(is_seek_still_valid(4, 4, 10, 10, 10, 0));
        // Stale seek_gen, superseded load_gen, torn-down active_load_gen, zero expected_load_gen,
        // or in-flight track load MUST be rejected.
        assert!(!is_seek_still_valid(5, 4, 10, 10, 10, 0));
        assert!(!is_seek_still_valid(4, 4, 11, 10, 10, 0));
        assert!(!is_seek_still_valid(4, 4, 10, 0, 10, 0));
        assert!(!is_seek_still_valid(4, 4, 0, 0, 0, 0));
        assert!(!is_seek_still_valid(4, 4, 10, 10, 10, 10));

        // Atomic Path-B load_gen claim succeeds only for the exact matching track generation.
        let seek_gen = AtomicU64::new(3);
        let load_gen = AtomicU64::new(7);
        let active_load_gen = AtomicU64::new(7);
        let loading_gen = AtomicU64::new(0);

        // Concurrent play_track() bumped load_gen to 8 (even after finishing with loading_gen=0):
        // a stale seek captured at load_gen=7 MUST fail CAS and leave load_gen untouched.
        load_gen.store(8, Ordering::Release);
        active_load_gen.store(8, Ordering::Release);
        assert_eq!(
            try_advance_seek_load_gen(&seek_gen, 3, &load_gen, &active_load_gen, 7, &loading_gen),
            None
        );
        assert_eq!(load_gen.load(Ordering::Acquire), 8);
        assert_eq!(loading_gen.load(Ordering::Acquire), 0);

        // Torn-down active source (active_load_gen == 0) MUST reject even if load_gen matches.
        active_load_gen.store(0, Ordering::Release);
        assert_eq!(
            try_advance_seek_load_gen(&seek_gen, 3, &load_gen, &active_load_gen, 8, &loading_gen),
            None
        );
        assert_eq!(load_gen.load(Ordering::Acquire), 8);
        assert_eq!(loading_gen.load(Ordering::Acquire), 0);

        // A valid seek against the current active load_gen=8 advances atomically to 9.
        active_load_gen.store(8, Ordering::Release);
        assert_eq!(
            try_advance_seek_load_gen(&seek_gen, 3, &load_gen, &active_load_gen, 8, &loading_gen),
            Some(9)
        );
        assert_eq!(load_gen.load(Ordering::Acquire), 9);
        assert_eq!(loading_gen.load(Ordering::Acquire), 9);

        // While loading_gen is non-zero, a second seek cannot claim another generation.
        active_load_gen.store(9, Ordering::Release);
        assert_eq!(
            try_advance_seek_load_gen(&seek_gen, 3, &load_gen, &active_load_gen, 9, &loading_gen),
            None
        );
    }

    #[test]
    fn seek_loading_gen_cas_never_clobbers_or_leaks_on_concurrent_track_load() {
        // Race A: concurrent `play_track()` bumps `load_gen` (9 -> 10) and stores
        // `loading_gen = 10` strictly AFTER our `load_gen` CAS (8 -> 9) and BEFORE our
        // `loading_gen` CAS (`0 -> 9`). Our CAS MUST fail without clobbering `loading_gen = 10`.
        {
            let seek_gen = AtomicU64::new(1);
            let load_gen = AtomicU64::new(8);
            let active_load_gen = AtomicU64::new(8);
            let loading_gen = AtomicU64::new(0);

            let claimed = try_advance_seek_load_gen_with(
                &seek_gen,
                1,
                &load_gen,
                &active_load_gen,
                8,
                &loading_gen,
                || {
                    let newer = load_gen.fetch_add(1, Ordering::AcqRel) + 1;
                    loading_gen.store(newer, Ordering::Release);
                },
            );
            assert_eq!(claimed, None);
            assert_eq!(load_gen.load(Ordering::Acquire), 10);
            assert_eq!(
                loading_gen.load(Ordering::Acquire),
                10,
                "stale seek must never overwrite a newer load's loading_gen"
            );
        }

        // Race B: concurrent `play_track()` bumps `load_gen` (9 -> 10), finishes fast, and
        // clears `loading_gen` back to `0` BEFORE our `loading_gen` CAS (`0 -> 9`). Our CAS
        // must detect `load_gen != 9` and roll `loading_gen` cleanly back to `0`.
        {
            let seek_gen = AtomicU64::new(2);
            let load_gen = AtomicU64::new(8);
            let active_load_gen = AtomicU64::new(8);
            let loading_gen = AtomicU64::new(0);

            let claimed = try_advance_seek_load_gen_with(
                &seek_gen,
                2,
                &load_gen,
                &active_load_gen,
                8,
                &loading_gen,
                || {
                    let newer = load_gen.fetch_add(1, Ordering::AcqRel) + 1;
                    loading_gen.store(newer, Ordering::Release);
                    // Simulate fast cached commit clearing loading_gen back to 0.
                    loading_gen.store(0, Ordering::Release);
                },
            );
            assert_eq!(claimed, None);
            assert_eq!(load_gen.load(Ordering::Acquire), 10);
            assert_eq!(
                loading_gen.load(Ordering::Acquire),
                0,
                "stale seek must roll back loading_gen to 0 instead of leaving it stuck non-zero"
            );
        }
    }

    #[test]
    fn cached_open_error_classifier_preserves_cache_on_transient_os_and_thread_errors() {
        let transient_cases = [
            "Failed to spawn audio-prefetch thread: Resource temporarily unavailable",
            "Audio decode join failed: runtime task panicked",
            "Cached seek join error: worker cancelled",
            "Failed to open /tmp/track_1.audio: sharing violation (os error 32)",
            "Failed to read header of /tmp/track_1.audio: interrupted",
            "Failed to seek /tmp/track_1.audio: io error",
        ];
        for msg in transient_cases {
            let err = classify_cached_decode_error(msg.to_string());
            assert!(
                matches!(err, CachedOpenError::Transient(_)),
                "expected Transient for `{msg}`, got {err:?}"
            );
            assert!(
                !should_evict_cached_file(&err),
                "transient error `{msg}` must NEVER delete cached .audio/.q files"
            );
        }

        let corrupt_cases = [
            "Invalid OpusHead header",
            "Failed to decode stream: unsupported format",
            "OGG read error: unexpected end of file",
            "OpusDecoder init error: InvalidPacket",
        ];
        for msg in corrupt_cases {
            let err = classify_cached_decode_error(msg.to_string());
            assert!(
                matches!(err, CachedOpenError::Corrupt(_)),
                "expected Corrupt for `{msg}`, got {err:?}"
            );
            assert!(
                should_evict_cached_file(&err),
                "corrupt decode error `{msg}` should evict damaged cache file"
            );
            assert_eq!(
                decide_cached_seek_failure(&err),
                CachedSeekFailureAction::FallbackStream { evict_cache: true }
            );
        }

        // Missing cached file (e.g., evicted by prefetch LRU) MUST be treated as a cache miss
        // that falls back to streaming Path B without deleting anything.
        let missing = map_cached_open_io_err(
            Path::new("/tmp/track_missing.audio"),
            std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"),
        );
        assert!(matches!(missing, CachedOpenError::NotFound(_)));
        assert!(!should_evict_cached_file(&missing));
        assert_eq!(
            decide_cached_seek_failure(&missing),
            CachedSeekFailureAction::FallbackStream { evict_cache: false }
        );

        // Non-NotFound OS open errors (e.g., sharing violation / permission denied) MUST stay
        // Transient and preserve the local player & cache file.
        let locked = map_cached_open_io_err(
            Path::new("/tmp/track_locked.audio"),
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "sharing violation"),
        );
        assert!(matches!(locked, CachedOpenError::Transient(_)));
        assert!(!should_evict_cached_file(&locked));
        assert_eq!(
            decide_cached_seek_failure(&locked),
            CachedSeekFailureAction::PreserveLocal
        );
    }

    #[test]
    fn coalesced_seek_rollback_preserves_original_committed_clock() {
        let mut pending: Option<PendingSeek> = None;
        let mut clock = PositionClock::default();
        clock.reset(10.0);
        let t0 = Instant::now();

        // First rapid seek optimistically sets clock to 100s while preserving committed 10s.
        let c1 = arm_pending_seek(&mut pending, &mut clock, 1, 100.0, t0);
        assert!((c1.song_secs - 10.0).abs() < 1e-6);
        assert!((clock.song_secs - 100.0).abs() < 1e-6);

        // Second rapid seek within coalesce window MUST still preserve 10s (not 100s!).
        let c2 = arm_pending_seek(&mut pending, &mut clock, 2, 120.0, t0);
        assert!((c2.song_secs - 10.0).abs() < 1e-6);
        assert!((clock.song_secs - 120.0).abs() < 1e-6);

        // Simulated transient failure rolls back to the committed 10s position.
        clock = c2;
        pending = None;
        assert!((clock.song_secs - 10.0).abs() < 1e-6);

        // After a real seek commits at 65s, the next pending seek captures 65s.
        clock.reset(65.0);
        let c3 = arm_pending_seek(&mut pending, &mut clock, 3, 90.0, t0);
        assert!((c3.song_secs - 65.0).abs() < 1e-6);
    }

    #[test]
    fn finalize_stream_download_commits_final_file_before_marking_live_done_and_aborts_on_cancel() {
        use crate::api::stream::StreamSink;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("motly_fin_order_{pid}"));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = AudioCache::new(dir.clone());

        // Helper valid OggS payload (>= MIN_AUDIO_SIZE = 8192 bytes).
        let mut valid_payload = vec![0u8; 12 * 1024];
        valid_payload[..4].copy_from_slice(b"OggS");

        // Case 1: Success — `final_path` and `.q` MUST exist the instant `live` transitions
        // out of `STATE_RUNNING` into `STATE_DONE`.
        rt.block_on(async {
            let track_id = 88_001_001;
            let part_path = cache.part_path(track_id, 1);
            let final_path = cache.track_path(track_id);
            let guard = register_live(track_id, part_path.clone());
            let live = guard.live.clone();
            let sink = DiskStreamSink::create(part_path, live.clone()).unwrap();
            sink.on_chunk(&valid_payload).unwrap();

            let live_wait = live.clone();
            let final_check = final_path.clone();
            let cache_wait = cache.clone();
            let waiter = tokio::spawn(async move {
                while live_wait.is_running() {
                    let notified = live_wait.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if !live_wait.is_running() {
                        break;
                    }
                    notified.await;
                }
                assert!(live_wait.is_done());
                assert!(
                    final_check.exists(),
                    "final cached file must already be committed before live_guard.complete()"
                );
                assert_eq!(
                    cache_wait.read_quality(track_id),
                    StreamQuality::Hq256,
                    ".q quality sidecar must already be committed before live_guard.complete()"
                );
            });

            let cache_c = cache.clone();
            let final_c = final_path.clone();
            let ok = tokio::task::spawn_blocking(move || {
                finalize_stream_download(
                    &sink,
                    guard,
                    true,
                    &final_c,
                    None,
                    Some((&cache_c, track_id, StreamQuality::Hq256)),
                )
            })
            .await
            .unwrap()
            .unwrap();
            assert!(ok);
            waiter.await.unwrap();
            assert_eq!(cache.read_quality(track_id), StreamQuality::Hq256);
            assert!(get_live(track_id).is_none());
        });

        // Case 2: `finalize_to` failure (invalid audio payload) MUST leave `live.is_done() == false`
        // so waiters never observe a false completion.
        {
            let track_id = 88_001_002;
            let part_path = cache.part_path(track_id, 2);
            let final_path = cache.track_path(track_id);
            let guard = register_live(track_id, part_path.clone());
            let live = guard.live.clone();
            let sink = DiskStreamSink::create(part_path, live.clone()).unwrap();
            sink.on_chunk(b"<html>not audio</html>").unwrap();

            let res = finalize_stream_download(
                &sink,
                guard,
                true,
                &final_path,
                None,
                Some((&cache, track_id, StreamQuality::Standard)),
            );
            assert!(res.is_err());
            assert!(!final_path.exists());
            assert!(
                !live.is_done(),
                "failed finalize_to must never mark LiveDownload as STATE_DONE"
            );
            assert!(get_live(track_id).is_none());
        }

        // Case 3: Cancellation before finalize MUST abort cleanly without committing `final_path`.
        {
            let track_id = 88_001_003;
            let part_path = cache.part_path(track_id, 3);
            let final_path = cache.track_path(track_id);
            let guard = register_live(track_id, part_path.clone());
            let live = guard.live.clone();
            let sink = DiskStreamSink::create(part_path, live.clone()).unwrap();
            sink.on_chunk(&valid_payload).unwrap();
            let cancel = AtomicBool::new(true);

            let res = finalize_stream_download(
                &sink,
                guard,
                true,
                &final_path,
                Some(&cancel),
                Some((&cache, track_id, StreamQuality::Hq256)),
            )
            .unwrap();
            assert!(!res);
            assert!(!final_path.exists());
            assert!(live.is_aborted());
            assert!(!live.is_done());
            assert!(get_live(track_id).is_none());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seek_path_b_failure_restores_retry_eligibility_when_active_load_gen_tracks_next_gen() {
        let seek_gen = AtomicU64::new(5);
        let load_gen = AtomicU64::new(7);
        let active_load_gen = AtomicU64::new(7);
        let loading_gen = AtomicU64::new(0);

        // 1. Path B claims generation 8 and transfers retained `ActiveSource` ownership to 8.
        let claimed =
            try_advance_seek_load_gen(&seek_gen, 5, &load_gen, &active_load_gen, 7, &loading_gen);
        assert_eq!(claimed, Some(8));
        active_load_gen.store(8, Ordering::Release);

        // 2. While the replacement stream is in flight (`loading_gen == 8`), new seeks are blocked.
        assert!(!is_seek_still_valid(
            5,
            5,
            load_gen.load(Ordering::Acquire),
            active_load_gen.load(Ordering::Acquire),
            8,
            loading_gen.load(Ordering::Acquire),
        ));

        // 3. Replacement stream fails before `commit_player` and clears `loading_gen` back to 0:
        //    because `active_load_gen == 8 == load_gen`, the retained track can retry seeking.
        let _ = loading_gen.compare_exchange(8, 0, Ordering::Release, Ordering::Relaxed);
        assert!(is_seek_still_valid(
            5,
            5,
            load_gen.load(Ordering::Acquire),
            active_load_gen.load(Ordering::Acquire),
            8,
            loading_gen.load(Ordering::Acquire),
        ));
        let retry =
            try_advance_seek_load_gen(&seek_gen, 5, &load_gen, &active_load_gen, 8, &loading_gen);
        assert_eq!(retry, Some(9));

        // 4. Conversely, if `stop()`/`play_track()` tears down the track (`active_load_gen = 0`),
        //    seek eligibility MUST remain blocked.
        active_load_gen.store(0, Ordering::Release);
        loading_gen.store(0, Ordering::Release);
        assert_eq!(
            try_advance_seek_load_gen(&seek_gen, 5, &load_gen, &active_load_gen, 9, &loading_gen),
            None
        );
    }

    #[test]
    fn crossfade_wake_notified_resolves_immediately_without_lost_wakeup() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let wake = tokio::sync::Notify::new();
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            wake.notify_waiters();
            assert!(
                tokio::time::timeout(Duration::from_millis(50), notified)
                    .await
                    .is_ok(),
                "armed crossfade_wake Notified must wake immediately without polling"
            );
        });
    }

    #[test]
    fn early_probe_defers_for_progressive_seek_past_fourteen_seconds() {
        // Progressive byte-0 fallback seeking to 90s must wait for seekable full file instead of
        // clamping early-probe skip_decoded_samples at 14s.
        assert!(should_defer_early_probe_for_seek(true, true, 0.0, 90.0));
        assert!(should_defer_early_probe_for_seek(true, true, 0.0, 14.5));
        // Short seeks within 14s or ranged HLS seeks (`complete_from_zero == false`) keep instant early-probe.
        assert!(!should_defer_early_probe_for_seek(true, true, 0.0, 14.0));
        assert!(!should_defer_early_probe_for_seek(true, false, 88.0, 90.0));
        assert!(!should_defer_early_probe_for_seek(true, false, 0.0, 90.0));
        assert!(!should_defer_early_probe_for_seek(false, true, 0.0, 0.0));
    }

    #[test]
    fn pending_seek_window_covers_suspended_output_init_and_expires_after_cap() {
        let base = Instant::now();
        let pending = PendingSeek {
            sgen: 1,
            started_at: base,
            committed_clock: PositionClock::default(),
        };
        assert!(!is_pending_seek_active(None, base));
        // Must remain active well past the legacy 900 ms threshold and past `DEVICE_INIT_WAIT_MS`.
        assert!(is_pending_seek_active(
            Some(&pending),
            base + Duration::from_millis(1_000)
        ));
        assert!(is_pending_seek_active(
            Some(&pending),
            base + Duration::from_millis(DEVICE_INIT_WAIT_MS + 500)
        ));
        // Still bounds safely once `PENDING_SEEK_STALE_MS` elapses.
        assert!(!is_pending_seek_active(
            Some(&pending),
            base + Duration::from_millis(PENDING_SEEK_STALE_MS)
        ));
    }

    #[test]
    fn stale_idle_suspend_is_rejected_after_wake_epoch_bump_while_force_suspend_applies() {
        // Matching epoch: idle suspend applies.
        assert!(should_apply_suspend(Some(4), 4));
        // Bumped epoch (`play()` / `toggle_pause()` / `seek_async()` raced): stale suspend ignored.
        assert!(!should_apply_suspend(Some(4), 5));
        // Force suspend (`stop()` / Cast handoff): always applies regardless of wake epoch.
        assert!(should_apply_suspend(None, 5));
        assert!(should_apply_suspend(None, 99));
    }

    #[test]
    fn unattached_playback_recovery_triggers_only_when_active_track_lost_player() {
        // Detached player after failed Path B seek or uncached device reload -> recover.
        assert!(can_recover_unattached_playback(
            false, true, false, 0, 8, 8, false, false
        ));
        // Normal active player -> do not trigger recovery path.
        assert!(!can_recover_unattached_playback(
            true, true, false, 0, 8, 8, false, false
        ));
        // No track, ended track, load/seek in flight, torn-down active_load_gen, or
        // seek-to-end window -> do not trigger.
        assert!(!can_recover_unattached_playback(
            false, false, false, 0, 8, 8, false, false
        ));
        assert!(!can_recover_unattached_playback(
            false, true, true, 0, 8, 8, false, false
        ));
        assert!(!can_recover_unattached_playback(
            false, true, false, 8, 8, 8, false, false
        ));
        assert!(!can_recover_unattached_playback(
            false, true, false, 0, 8, 0, false, false
        ));
        assert!(!can_recover_unattached_playback(
            false, true, false, 0, 8, 8, true, false
        ));
        assert!(!can_recover_unattached_playback(
            false, true, false, 0, 8, 8, false, true
        ));

        // Clamp recovery seek position safely, including tracks <= 1.5s and <= 0.75s,
        // and verify recovery never triggers the explicit end-seek shortcut.
        assert!((clamp_recovery_seek_pos(42.0, 200.0) - 42.0).abs() < 1e-6);
        assert!((clamp_recovery_seek_pos(199.8, 200.0) - 198.5).abs() < 1e-6);
        assert_eq!(clamp_recovery_seek_pos(0.8, 1.0), 0.0);
        assert_eq!(clamp_recovery_seek_pos(0.4, 0.5), 0.0);
        assert_eq!(clamp_recovery_seek_pos(f64::NAN, 100.0), 0.0);
        assert!(!should_seek_to_end(false, 0.0, 0.5));
        assert!(!should_seek_to_end(false, 0.0, 1.0));
        assert!(should_seek_to_end(true, 0.0, 0.5));
        assert!(should_seek_to_end(true, 199.5, 200.0));
        assert!(!should_seek_to_end(true, 190.0, 200.0));
    }

    #[test]
    fn fallback_seek_target_prefers_resume_pos_after_mid_stream_reset() {
        // Candidate A started at 90s, played to 95s, then fell back to byte-0 Candidate B:
        // must resume at 95s instead of rewinding back to 90s.
        assert!(
            (compute_fallback_seek_target(true, true, true, 90.0, 95.0, 0.0) - 95.0).abs() < 1e-6
        );
        // Deferred byte-0 seek (no reset): seeks directly to requested 90s.
        assert!(
            (compute_fallback_seek_target(true, true, false, 90.0, 0.0, 0.0) - 90.0).abs() < 1e-6
        );
        // Ranged non-complete fallback clamps sub-offset to 14s from live_origin.
        assert!(
            (compute_fallback_seek_target(false, true, false, 90.0, 0.0, 70.0) - 14.0).abs() < 1e-6
        );
    }
}
