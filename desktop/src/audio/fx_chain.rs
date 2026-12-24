// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Unified post-pitch stereo-frame DSP stage (`MasterFxSource`) combining:
//! 1. Zero-cost bit-exact bypass (`0 B` heap, `0%` DSP CPU when all stages are Off),
//! 2. Optional Smart Volume Normalization (`LoudnessAgc`),
//! 3. Optional **Punchy Bass Boost** (`PunchyBassProcessor`, zero-heap LR4 + sub/kick/warmth/mono),
//! 4. Optional **Space Reverb** (`SpaceReverbState`, lazy off-thread allocated 8-line Hadamard FDN),
//! 5. Master DC Blocker + **Stereo-Linked Soft Limiter** with Crossfade headroom awareness.

use std::f64::consts::PI;
use std::num::NonZero;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;

use crate::audio::bass_boost::{BassBoostParams, PunchyBassProcessor};
use crate::audio::eq::EqParams;
use crate::audio::loudness::{LoudnessAgc, LoudnessParams};
use crate::audio::pitch::{PitchBufferReclaimer, TimePitchParams};
use crate::audio::space_reverb::{
    ReverbBufferExchange, SpaceReverbConfig, SpaceReverbParams, SpaceReverbState,
};

const BLOCK_FRAMES: u32 = 64;
const SEEK_FADE_MS: f32 = 6.0;
const GAIN_SMOOTH_SECS: f64 = 0.004;
const CEILING_GLIDE_SECS: f64 = 0.012;
const LIMITER_EXIT_FADE_SECS: f32 = 0.015;
const NORMAL_CEILING: f32 = 0.96;
/// Worst-case equal-power crossfade ceiling (`0.68 * sqrt(2) = 0.962 < 1.0`, and with the
/// adaptive soft-clamp cap `0.705 * sqrt(2) = 0.997 < 1.0` even on sample-0 simultaneous spikes).
const CROSSFADE_CEILING: f32 = 0.68;
const HARD_CAP: f32 = 0.995;

/// Even/odd seqlock coordinating off-thread UI/control parameter writes with bounded
/// wait-free reads on the real-time audio callback thread (zero torn snapshots).
pub(crate) struct ParamSeqLock {
    write_lock: Mutex<()>,
    version: AtomicU32,
}

impl Default for ParamSeqLock {
    fn default() -> Self {
        Self {
            write_lock: Mutex::new(()),
            version: AtomicU32::new(0),
        }
    }
}

impl ParamSeqLock {
    #[inline]
    pub(crate) fn version(&self) -> u32 {
        self.version.load(Ordering::Acquire)
    }

    pub(crate) fn write<F: FnOnce()>(&self, f: F) {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let ver = self.version.load(Ordering::Relaxed);
        self.version.store(ver.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        f();
        self.version.store(ver.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    pub(crate) fn try_read<T, F: Fn() -> T>(&self, read_fields: F) -> Option<(u32, T)> {
        for _ in 0..8 {
            let v1 = self.version.load(Ordering::Acquire);
            if v1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let val = read_fields();
            fence(Ordering::Acquire);
            let v2 = self.version.load(Ordering::Relaxed);
            if v1 == v2 {
                return Some((v1, val));
            }
            std::hint::spin_loop();
        }
        None
    }

    pub(crate) fn read_consistent<T, F: Fn() -> T>(&self, read_fields: F) -> (u32, T) {
        loop {
            if let Some(snap) = self.try_read(&read_fields) {
                return snap;
            }
            std::thread::yield_now();
        }
    }
}

/// Per-player lock-free post-limiter gain & resume fade-in control.
///
/// Driving volume, crossfade, and sleep-timer ramps through this per-player handle
/// instead of `rodio::Player::set_volume` eliminates 5 ms / 30 ms / 150 ms stepped
/// `Amplify` zipper noise and clicks on resume while leaving `rodio::Player::is_paused()`,
/// `get_pos()`, Idle Suspend, and SMTC/MPRIS semantics completely untouched.
pub struct PlayerGainControl {
    target_gain_bits: AtomicU32,
    resume_fade_gen: AtomicU32,
}

impl Default for PlayerGainControl {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl PlayerGainControl {
    pub fn new(initial_gain: f32) -> Self {
        let g = if initial_gain.is_finite() {
            initial_gain.clamp(0.0, 1.0)
        } else {
            1.0
        };
        Self {
            target_gain_bits: AtomicU32::new(g.to_bits()),
            resume_fade_gen: AtomicU32::new(0),
        }
    }

    #[inline]
    pub fn set_gain(&self, gain: f32) {
        let g = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.target_gain_bits.store(g.to_bits(), Ordering::Release);
    }

    #[inline]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.target_gain_bits.load(Ordering::Acquire)).clamp(0.0, 1.0)
    }

    /// Triggers a click-free 6 ms micro fade-in on the next frame emitted after `Player::play()`.
    #[inline]
    pub fn trigger_resume_fade(&self) {
        self.resume_fade_gen.fetch_add(1, Ordering::Release);
    }

    #[inline]
    pub(crate) fn resume_gen(&self) -> u32 {
        self.resume_fade_gen.load(Ordering::Acquire)
    }
}

/// Per-source reverb buffer slot shared with `AudioEngine` strictly for off-thread
/// drop ownership and instant memory reclamation when Space Reverb is disabled while paused.
/// Audio threads ONLY touch it via non-blocking `try_lock()`, and only while `reverb_attached`.
type ReverbSlot = Arc<Mutex<Option<Box<SpaceReverbState>>>>;

/// Shared lock-free handles passed from `AudioEngine` into every `MasterFxSource` player.
#[derive(Clone)]
pub struct MasterFxHandles {
    pub eq_params: Arc<EqParams>,
    pub time_pitch: Arc<TimePitchParams>,
    pub loudness: Arc<LoudnessParams>,
    pub bass_boost: Arc<BassBoostParams>,
    pub space_reverb: Arc<SpaceReverbParams>,
    pub reverb_exchange: Arc<ReverbBufferExchange>,
    pub pitch_reclaimer: Arc<PitchBufferReclaimer>,
    pub reverb_needs_supply: Arc<AtomicBool>,
    pub crossfade_active: Arc<AtomicBool>,
    crossfade_ceiling_bits: Arc<AtomicU32>,
    /// Co-owned `(sample_rate, ReverbSlot)` entries for currently alive `<= 2ch` sources.
    /// Touched strictly off the audio thread so `Drop` never calls `free()` on RT threads,
    /// paused players can release reverb buffers immediately, and buffer pre-allocation always
    /// sizes for the highest sample rate among genuinely alive players.
    live_reverb_slots: Arc<Mutex<Vec<(u32, ReverbSlot)>>>,
}

impl Default for MasterFxHandles {
    fn default() -> Self {
        Self {
            eq_params: Arc::new(EqParams::default()),
            time_pitch: Arc::new(TimePitchParams::default()),
            loudness: Arc::new(LoudnessParams::default()),
            bass_boost: Arc::new(BassBoostParams::default()),
            space_reverb: Arc::new(SpaceReverbParams::default()),
            reverb_exchange: Arc::new(ReverbBufferExchange::new()),
            pitch_reclaimer: Arc::new(PitchBufferReclaimer::new()),
            reverb_needs_supply: Arc::new(AtomicBool::new(false)),
            crossfade_active: Arc::new(AtomicBool::new(false)),
            crossfade_ceiling_bits: Arc::new(AtomicU32::new(CROSSFADE_CEILING.to_bits())),
            live_reverb_slots: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl MasterFxHandles {
    pub fn with_params(eq_params: Arc<EqParams>, time_pitch: Arc<TimePitchParams>) -> Self {
        Self {
            eq_params,
            time_pitch,
            ..Self::default()
        }
    }

    /// Dynamically scales crossfade headroom to `NORMAL_CEILING / (out_gain + in_gain)`
    /// clamped to `[CROSSFADE_CEILING, NORMAL_CEILING]`, preventing both mixer sum clipping
    /// around `t = 0.5` and an audible level dip at `t = 0.0` / `t = 1.0`.
    pub fn set_crossfade_ceiling_for_gains(&self, out_gain: f32, in_gain: f32) {
        let sum = (out_gain.max(0.0) + in_gain.max(0.0)).max(1.0);
        let ceiling = if sum.is_finite() {
            (NORMAL_CEILING / sum).clamp(CROSSFADE_CEILING, NORMAL_CEILING)
        } else {
            CROSSFADE_CEILING
        };
        self.crossfade_ceiling_bits
            .store(ceiling.to_bits(), Ordering::Release);
    }

    /// Restores the conservative default `CROSSFADE_CEILING` when a crossfade ends or aborts.
    pub fn reset_crossfade_ceiling(&self) {
        self.crossfade_ceiling_bits
            .store(CROSSFADE_CEILING.to_bits(), Ordering::Release);
    }

    #[inline]
    fn crossfade_ceiling(&self) -> f32 {
        let val = f32::from_bits(self.crossfade_ceiling_bits.load(Ordering::Acquire));
        if val.is_finite() {
            val.clamp(CROSSFADE_CEILING, NORMAL_CEILING)
        } else {
            CROSSFADE_CEILING
        }
    }

    /// Returns the highest sample rate among currently alive `<= 2ch` players so pre-allocated
    /// reverb buffers satisfy every live player (including 44.1 kHz <-> 48 kHz crossfades)
    /// without being clobbered by canceled pre-handoff candidates.
    pub fn max_live_sample_rate(&self) -> u32 {
        if let Ok(mut slots) = self.live_reverb_slots.lock() {
            slots.retain(|(_, s)| Arc::strong_count(s) > 1);
            slots.iter().map(|(sr, _)| *sr).max().unwrap_or(48_000)
        } else {
            48_000
        }
    }

    /// Off-thread: registers a freshly constructed `MasterFxSource`'s reverb slot and
    /// drops any slots whose owning source was already dropped on the audio thread.
    fn register_reverb_slot(&self, sample_rate: u32, slot: ReverbSlot) {
        if let Ok(mut slots) = self.live_reverb_slots.lock() {
            slots.retain(|(_, s)| Arc::strong_count(s) > 1);
            slots.push((sample_rate, slot));
        }
    }

    /// Off-thread: drops reverb buffers belonging to sources already retired on the audio
    /// thread (`Arc::strong_count == 1`). Returns how many dead slots were collected.
    pub fn prune_dead_reverb_slots(&self) -> usize {
        let mut dead_slots: Vec<ReverbSlot> = Vec::new();
        if let Ok(mut slots) = self.live_reverb_slots.lock() {
            let mut i = 0;
            while i < slots.len() {
                if Arc::strong_count(&slots[i].1) <= 1 {
                    dead_slots.push(slots.swap_remove(i).1);
                } else {
                    i += 1;
                }
            }
        }
        let dropped = dead_slots.len();
        drop(dead_slots);
        dropped
    }

    /// Off-thread: immediately frees attached reverb buffers on paused/idle players when
    /// Space Reverb is turned Off (e.g. Ultra-Lite while paused). Uses non-blocking
    /// `try_lock()` so a concurrently resuming audio thread is never stalled and instead
    /// completes its normal smooth wet fade-out. Drops retired `Box<SpaceReverbState>`
    /// and dead slots strictly outside all mutex guards.
    pub fn retire_paused_reverb_buffers(&self) -> usize {
        let mut to_drop: Vec<Box<SpaceReverbState>> = Vec::new();
        let mut dead_slots: Vec<ReverbSlot> = Vec::new();
        if let Ok(mut slots) = self.live_reverb_slots.lock() {
            let mut i = 0;
            while i < slots.len() {
                if Arc::strong_count(&slots[i].1) <= 1 {
                    dead_slots.push(slots.swap_remove(i).1);
                } else {
                    let retired = slots[i]
                        .1
                        .try_lock()
                        .ok()
                        .and_then(|mut guard| guard.take());
                    if let Some(buf) = retired {
                        to_drop.push(buf);
                    }
                    i += 1;
                }
            }
        }
        let freed = to_drop.len();
        drop(to_drop);
        drop(dead_slots);
        freed
    }
}

/// Stereo-linked soft peak limiter + 10 Hz DC blocker preventing clipping/crackle when
/// EQ, Punchy Bass Boost, Space Reverb, Freeze, and Crossfade stack together.
struct StereoSoftLimiter {
    dc_r: f32,
    dc_x: [f32; 2],
    dc_y: [f32; 2],
    env: f32,
    attack_a: f32,
    release_a: f32,
    ceiling_a: f32,
    ceiling: f32,
    target_ceiling: f32,
}

impl StereoSoftLimiter {
    fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f64;
        let dc_r = (1.0 - (2.0 * PI * 10.0 / sr).clamp(1e-5, 0.02)) as f32;
        // 0.5 ms fast attack catches kick transients; 65 ms smooth release avoids pumping.
        let attack_a = (1.0 - (-1.0 / (0.0005 * sr)).exp()) as f32;
        let release_a = (1.0 - (-1.0 / (0.065 * sr)).exp()) as f32;
        let ceiling_a = (1.0 - (-1.0 / (CEILING_GLIDE_SECS * sr)).exp()) as f32;
        Self {
            dc_r,
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            env: 0.0,
            attack_a,
            release_a,
            ceiling_a,
            ceiling: NORMAL_CEILING,
            target_ceiling: NORMAL_CEILING,
        }
    }

    fn reset_filters(&mut self) {
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.env = 0.0;
    }

    fn reset(&mut self) {
        self.reset_filters();
        self.ceiling = self.target_ceiling;
    }

    fn set_crossfade_headroom(&mut self, active: bool, cf_ceiling: f32) {
        self.target_ceiling = if active {
            cf_ceiling.clamp(CROSSFADE_CEILING, NORMAL_CEILING)
        } else {
            NORMAL_CEILING
        };
    }

    /// Returns `true` while ceiling is still gliding back to `NORMAL_CEILING` or gain reduction
    /// has not finished releasing to unity, preventing an audible step jump when entering bypass.
    #[inline]
    fn is_settling(&self) -> bool {
        (self.ceiling - NORMAL_CEILING).abs() > 0.001 || self.env > self.ceiling
    }

    fn flush_denormals(&mut self) {
        for v in self.dc_x.iter_mut().chain(self.dc_y.iter_mut()) {
            if v.abs() < 1e-20 {
                *v = 0.0;
            }
        }
        if self.env < 1e-12 {
            self.env = 0.0;
        }
    }

    #[inline]
    fn soft_clamp(x: f32, knee: f32) -> f32 {
        let ax = x.abs();
        if ax <= knee {
            x
        } else {
            // Scale transient hard cap continuously with `knee` (`0.705` at `CROSSFADE_CEILING`
            // -> `0.995` at `NORMAL_CEILING`) so simultaneous sample-0 spikes at crossfade
            // midpoint (`t = 0.5`) never sum above `1.0` in `rodio::Mixer`.
            let frac = ((knee - CROSSFADE_CEILING) / (NORMAL_CEILING - CROSSFADE_CEILING))
                .clamp(0.0, 1.0);
            let cap = (knee + 0.025 + 0.010 * frac).min(HARD_CAP);
            let head = (cap - knee).max(0.005);
            let over = ax - knee;
            let comp = knee + head * (over / (over + head));
            comp.min(cap).copysign(x)
        }
    }

    #[inline]
    fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        // 1-pole DC blocker keeps asymmetric bass warmth and long FDN tails centered.
        let dl = l - self.dc_x[0] + self.dc_r * self.dc_y[0];
        self.dc_x[0] = l;
        self.dc_y[0] = dl;

        let dr = r - self.dc_x[1] + self.dc_r * self.dc_y[1];
        self.dc_x[1] = r;
        self.dc_y[1] = dr;

        // Smooth sample-rate-independent ceiling glide between normal (0.96) and crossfade (<=0.68).
        self.ceiling += (self.target_ceiling - self.ceiling) * self.ceiling_a;
        if (self.target_ceiling - self.ceiling).abs() < 1e-4 {
            self.ceiling = self.target_ceiling;
        }
        let ceil = self.ceiling;

        let peak = dl.abs().max(dr.abs());
        let a = if peak > self.env {
            self.attack_a
        } else {
            self.release_a
        };
        self.env += a * (peak - self.env);

        // Stereo-linked gain reduction preserves centered vocal/stereo imaging under heavy bass.
        let gain = if self.env > ceil {
            (ceil / self.env).clamp(0.10, 1.0)
        } else {
            1.0
        };

        let out_l = Self::soft_clamp(dl * gain, ceil);
        let out_r = Self::soft_clamp(dr * gain, ceil);
        (
            if out_l.is_finite() { out_l } else { 0.0 },
            if out_r.is_finite() { out_r } else { 0.0 },
        )
    }
}

/// Single post-pitch `rodio::Source` executing Loudness AGC, Punchy Bass Boost, Space Reverb,
/// Stereo-Linked Soft Limiter, and Smoothed Post-Limiter Gain inside one stereo frame loop
/// with zero audio-thread allocations.
pub struct MasterFxSource<S: Source> {
    inner: S,
    channels: usize,
    sample_rate: u32,
    handles: MasterFxHandles,
    loudness_agc: LoudnessAgc,
    bass_enabled_hint: bool,
    crossfade_active_cached: bool,
    eq_unclamped_cached: bool,
    time_pitch_active_cached: bool,
    limiter_active: bool,
    limiter_mix: f32,
    limiter_mix_step: f32,
    bass: PunchyBassProcessor,
    reverb_slot: ReverbSlot,
    reverb_attached: bool,
    pending_reclaim: Option<Box<SpaceReverbState>>,
    reverb_seen_ver: u32,
    reverb_target: SpaceReverbConfig,
    limiter: StereoSoftLimiter,
    gain_ctrl: Arc<PlayerGainControl>,
    cur_gain: f32,
    target_gain: f32,
    gain_alpha: f32,
    pending_right: Option<f32>,
    fade_in_remaining: u32,
    fade_in_total: u32,
    multi_ch_idx: usize,
    multi_frame_ramp: f32,
    block_counter: u32,
}

impl<S: Source> MasterFxSource<S> {
    /// Creates a new `MasterFxSource` with unity gain (`1.0`) for unit tests.
    #[cfg(test)]
    pub fn new(inner: S, handles: MasterFxHandles) -> Self {
        Self::with_gain_control(inner, handles, Arc::new(PlayerGainControl::default()))
    }

    /// Creates a new `MasterFxSource` bound to a per-player `PlayerGainControl` for click-free
    /// smoothed volume/crossfade transitions and 6 ms resume micro fade-ins.
    pub fn with_gain_control(
        inner: S,
        handles: MasterFxHandles,
        gain_ctrl: Arc<PlayerGainControl>,
    ) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let sample_rate = inner.sample_rate().get().max(8_000);
        let supports_stereo_fx = channels <= 2;

        let loudness_enabled = handles.loudness.is_enabled();
        let bass_enabled_hint = handles.bass_boost.is_active();
        let crossfade_active_cached = handles.crossfade_active.load(Ordering::Acquire);
        let eq_unclamped_cached = handles.eq_params.has_unclamped_boost();
        let time_pitch_active_cached = !handles.time_pitch.is_passthrough();
        let bass = PunchyBassProcessor::new(handles.bass_boost.clone(), sample_rate);
        let (reverb_seen_ver, reverb_target) = handles.space_reverb.read_snapshot();
        let initial_reverb = if supports_stereo_fx && reverb_target.is_effectively_active() {
            let mut st = handles
                .reverb_exchange
                .try_take_for_rt(sample_rate)
                .unwrap_or_else(|| Box::new(SpaceReverbState::new(sample_rate)));
            st.apply_config_immediate(&reverb_target);
            Some(st)
        } else {
            None
        };
        let reverb_attached = initial_reverb.is_some();
        let reverb_slot = Arc::new(Mutex::new(initial_reverb));
        if supports_stereo_fx {
            handles.register_reverb_slot(sample_rate, Arc::clone(&reverb_slot));
        }

        let mut limiter = StereoSoftLimiter::new(sample_rate);
        limiter.set_crossfade_headroom(crossfade_active_cached, handles.crossfade_ceiling());
        limiter.reset();
        let limiter_active = loudness_enabled
            || bass_enabled_hint
            || reverb_attached
            || crossfade_active_cached
            || eq_unclamped_cached
            || time_pitch_active_cached;
        let limiter_mix = if limiter_active { 1.0 } else { 0.0 };
        let limiter_mix_step =
            (1.0 / (LIMITER_EXIT_FADE_SECS * sample_rate as f32)).clamp(1e-5, 0.05);

        let initial_gain = gain_ctrl.gain();
        let gain_alpha =
            (1.0 - (-1.0 / (GAIN_SMOOTH_SECS * sample_rate as f64)).exp()).clamp(1e-5, 1.0) as f32;
        let fade_in_total = ((SEEK_FADE_MS * 0.001 * sample_rate as f32).round() as u32).max(16);

        // Mono & stereo both advance `LoudnessAgc` once per audio frame (stereo-linked),
        // while rare >2ch fallback advances once per sample.
        let agc_steps_per_frame = if supports_stereo_fx { 1 } else { channels };

        Self {
            inner,
            channels,
            sample_rate,
            handles,
            loudness_agc: LoudnessAgc::with_initial_enabled(
                sample_rate,
                agc_steps_per_frame,
                loudness_enabled,
            ),
            bass_enabled_hint,
            crossfade_active_cached,
            eq_unclamped_cached,
            time_pitch_active_cached,
            limiter_active,
            limiter_mix,
            limiter_mix_step,
            bass,
            reverb_slot,
            reverb_attached,
            pending_reclaim: None,
            reverb_seen_ver,
            reverb_target,
            limiter,
            gain_ctrl,
            cur_gain: initial_gain,
            target_gain: initial_gain,
            gain_alpha,
            pending_right: None,
            fade_in_remaining: 0,
            fade_in_total,
            multi_ch_idx: 0,
            multi_frame_ramp: 1.0,
            block_counter: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_reverb_buffer(&self) -> bool {
        let slot_has = self
            .reverb_slot
            .try_lock()
            .map(|g| g.is_some())
            .unwrap_or(self.reverb_attached);
        slot_has || self.pending_reclaim.is_some()
    }

    fn flush_pending_reclaim(&mut self) {
        if let Some(old) = self.pending_reclaim.take() {
            if let Err(parked) = self.handles.reverb_exchange.try_reclaim_from_rt(old) {
                // Reclaim queue temporarily full: park locally instead of calling free() on RT thread.
                self.pending_reclaim = Some(parked);
            }
        }
    }

    fn sync_block(&mut self) {
        self.loudness_agc
            .set_enabled(self.handles.loudness.is_enabled());
        self.loudness_agc.flush_denormals();
        if let Some(bass_active) = self.handles.bass_boost.try_is_active() {
            self.bass_enabled_hint = bass_active;
        }
        self.crossfade_active_cached = self.handles.crossfade_active.load(Ordering::Acquire);
        if let Some(unclamped) = self.handles.eq_params.try_has_unclamped_boost() {
            self.eq_unclamped_cached = unclamped;
        }
        self.time_pitch_active_cached = !self.handles.time_pitch.is_passthrough();
        self.limiter.set_crossfade_headroom(
            self.crossfade_active_cached,
            self.handles.crossfade_ceiling(),
        );
        self.limiter.flush_denormals();
        self.target_gain = self.gain_ctrl.gain();

        let rev_ver = self.handles.space_reverb.version();
        if rev_ver != self.reverb_seen_ver {
            if let Some((new_ver, cfg)) = self.handles.space_reverb.try_read_snapshot() {
                self.reverb_seen_ver = new_ver;
                self.reverb_target = cfg;
            }
        }

        let want_reverb = self.reverb_target.is_effectively_active();
        if want_reverb && !self.reverb_attached {
            // Reuse a recently-parked buffer if toggled back on quickly, else pull lock-free
            // from the off-thread supply queue (zero malloc on audio thread).
            let candidate = if let Some(mut recycled) = self.pending_reclaim.take() {
                recycled.clear();
                recycled.prepare_fade_in(&self.reverb_target);
                Some(recycled)
            } else if let Some(mut fresh) = self
                .handles
                .reverb_exchange
                .try_take_for_rt(self.sample_rate)
            {
                fresh.prepare_fade_in(&self.reverb_target);
                Some(fresh)
            } else {
                self.handles
                    .reverb_needs_supply
                    .store(true, Ordering::Release);
                None
            };

            if let Some(buf) = candidate {
                if let Ok(mut guard) = self.reverb_slot.try_lock() {
                    *guard = Some(buf);
                    self.reverb_attached = true;
                } else {
                    self.pending_reclaim = Some(buf);
                }
            }
        }

        self.flush_pending_reclaim();
    }

    #[inline]
    fn process_stereo_frame(&mut self, in_l: f32, in_r: f32, mono_agc: bool) -> (f32, f32) {
        if self.block_counter.is_multiple_of(BLOCK_FRAMES) {
            self.sync_block();
        }
        self.block_counter = self.block_counter.wrapping_add(1);

        if !in_l.is_finite() || !in_r.is_finite() {
            self.bass.reset();
            self.limiter.reset();
            if self.reverb_attached {
                if let Ok(mut guard) = self.reverb_slot.try_lock() {
                    if let Some(ref mut rev) = *guard {
                        rev.clear();
                    } else {
                        self.reverb_attached = false;
                    }
                }
            }
            return (0.0, 0.0);
        }

        let loudness_running = self.loudness_agc.is_active();
        let bass_might_run = self.bass.is_active() || self.bass_enabled_hint;
        let any_stage_fx = loudness_running || bass_might_run || self.reverb_attached;
        let want_limiter = any_stage_fx
            || self.crossfade_active_cached
            || self.eq_unclamped_cached
            || self.time_pitch_active_cached;
        if want_limiter {
            if !self.limiter_active {
                self.limiter.reset_filters();
                self.limiter_active = true;
                self.limiter_mix = 1.0;
            } else if self.limiter_mix < 1.0 {
                self.limiter_mix = (self.limiter_mix + self.limiter_mix_step).min(1.0);
            }
        }
        let gain_active =
            (self.cur_gain - 1.0).abs() > 1e-6 || (self.target_gain - 1.0).abs() > 1e-6;

        if !any_stage_fx && !self.limiter_active && !gain_active && self.fade_in_remaining == 0 {
            // Zero-cost bit-exact passthrough (0 B heap, 0 DSP math).
            return (in_l, in_r);
        }

        let (mut l, mut r) = (in_l, in_r);

        // Stage 1: Smart Volume Normalization AGC with 25 ms click-free toggle ramp & hold gate.
        // Mono advances once per sample; stereo runs stereo-linked once per frame (exact L/R balance).
        if loudness_running {
            if mono_agc {
                let s = self.loudness_agc.process_sample(l);
                l = s;
                r = s;
            } else {
                (l, r) = self.loudness_agc.process_stereo(l, r);
            }
        }

        // Stage 2: Punchy Bass Boost (LR4 split + sub/kick/warmth/mono bass).
        if bass_might_run {
            (l, r) = self.bass.process_stereo(l, r);
        }

        // Stage 3: Space Reverb (8-line Hadamard FDN with lazy off-thread reclaim).
        let want_reverb = self.reverb_target.is_effectively_active();
        if self.reverb_attached {
            if let Ok(mut guard) = self.reverb_slot.try_lock() {
                if let Some(ref mut rev) = *guard {
                    let ((rl, rr), reclaim_now) =
                        rev.process_stereo(l, r, &self.reverb_target, want_reverb);
                    l = rl;
                    r = rr;
                    if reclaim_now {
                        if let Some(old) = guard.take() {
                            if let Err(parked) =
                                self.handles.reverb_exchange.try_reclaim_from_rt(old)
                            {
                                self.pending_reclaim = Some(parked);
                            }
                        }
                        self.reverb_attached = false;
                    }
                } else {
                    // Reverb buffer was retired off-thread while the player was paused.
                    self.reverb_attached = false;
                    let still_want_limiter = loudness_running
                        || bass_might_run
                        || self.crossfade_active_cached
                        || self.eq_unclamped_cached
                        || self.time_pitch_active_cached;
                    if !still_want_limiter
                        && !self.limiter.is_settling()
                        && !gain_active
                        && self.fade_in_remaining == 0
                    {
                        self.limiter.reset();
                        self.limiter_active = false;
                        self.limiter_mix = 0.0;
                        return (in_l, in_r);
                    }
                }
            }
        }

        // Stage 4: Master DC Blocker + Stereo-Linked Soft Limiter (protects EQ + Bass + Reverb
        // and Crossfade headroom). Before re-entering bypass, glides ceiling/GR back to unity
        // AND crossfades the DC-blocked output smoothly into dry audio over 15 ms so even
        // sustained 20 Hz sub-bass never clicks on exit.
        if self.limiter_active {
            let (dry_l, dry_r) = (l, r);
            let (lim_l, lim_r) = self.limiter.process_stereo(dry_l, dry_r);
            if !want_limiter && !self.limiter.is_settling() {
                self.limiter_mix = (self.limiter_mix - self.limiter_mix_step).max(0.0);
            }
            if self.limiter_mix >= 0.9999 {
                l = lim_l;
                r = lim_r;
            } else {
                let m = self.limiter_mix;
                l = (dry_l + (lim_l - dry_l) * m).clamp(-HARD_CAP, HARD_CAP);
                r = (dry_r + (lim_r - dry_r) * m).clamp(-HARD_CAP, HARD_CAP);
                if !want_limiter && m <= 0.0 {
                    self.limiter.reset();
                    self.limiter_active = false;
                }
            }
        }

        // Stage 5: Post-limiter smoothed per-player gain (eliminates volume/crossfade zippering).
        if gain_active {
            self.cur_gain += (self.target_gain - self.cur_gain) * self.gain_alpha;
            if (self.target_gain - self.cur_gain).abs() < 1e-5 {
                self.cur_gain = self.target_gain;
            }
            l *= self.cur_gain;
            r *= self.cur_gain;
        }

        // Stage 6: 6 ms click-free linear micro fade-in after seeks.
        if self.fade_in_remaining > 0 {
            let done = self.fade_in_total.saturating_sub(self.fade_in_remaining);
            let ramp = (done as f32 / self.fade_in_total as f32).clamp(0.0, 1.0);
            l *= ramp;
            r *= ramp;
            self.fade_in_remaining -= 1;
        }

        (l, r)
    }
}

impl<S: Source> Drop for MasterFxSource<S> {
    fn drop(&mut self) {
        // `reverb_slot` is co-owned by `handles.live_reverb_slots` (`strong_count >= 2`),
        // so dropping our Arc handle here only decrements an atomic refcount (0 RT `free()`).
        // `AudioEngine` prunes dead slots off-thread in `service_fx_buffers()`.
        if let Some(parked) = self.pending_reclaim.take() {
            if let Err(still_parked) = self.handles.reverb_exchange.try_reclaim_from_rt(parked) {
                // Park into our co-owned slot if empty so off-thread slot pruning drops it.
                if let Ok(mut guard) = self.reverb_slot.try_lock() {
                    if guard.is_none() {
                        *guard = Some(still_parked);
                    }
                }
            }
        }
    }
}

impl<S: Source> Iterator for MasterFxSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.channels == 2 {
            if let Some(r) = self.pending_right.take() {
                return Some(r);
            }
            let in_l = self.inner.next()?;
            let in_r = self.inner.next().unwrap_or(in_l);
            let (out_l, out_r) = self.process_stereo_frame(in_l, in_r, false);
            self.pending_right = Some(out_r);
            Some(out_l)
        } else if self.channels == 1 {
            let s = self.inner.next()?;
            let (out_l, _) = self.process_stereo_frame(s, s, true);
            Some(out_l)
        } else {
            // Rare >2ch fallback: sanitize + optional loudness AGC + smoothed gain + seek fade-in.
            let mut s = self.inner.next()?;
            if self.multi_ch_idx == 0 {
                if self.block_counter.is_multiple_of(BLOCK_FRAMES) {
                    self.loudness_agc
                        .set_enabled(self.handles.loudness.is_enabled());
                    self.target_gain = self.gain_ctrl.gain();
                }
                self.block_counter = self.block_counter.wrapping_add(1);
                self.multi_frame_ramp = if self.fade_in_remaining > 0 {
                    let done = self.fade_in_total.saturating_sub(self.fade_in_remaining);
                    self.fade_in_remaining -= 1;
                    (done as f32 / self.fade_in_total as f32).clamp(0.0, 1.0)
                } else {
                    1.0
                };
            }
            self.multi_ch_idx += 1;
            if self.multi_ch_idx >= self.channels {
                self.multi_ch_idx = 0;
            }
            if !s.is_finite() {
                return Some(0.0);
            }
            if self.loudness_agc.is_active() {
                s = LoudnessAgc::soft_limit(self.loudness_agc.process_sample(s));
            }
            if (self.cur_gain - 1.0).abs() > 1e-6 || (self.target_gain - 1.0).abs() > 1e-6 {
                self.cur_gain += (self.target_gain - self.cur_gain) * self.gain_alpha;
                if (self.target_gain - self.cur_gain).abs() < 1e-5 {
                    self.cur_gain = self.target_gain;
                }
                s *= self.cur_gain;
            }
            if self.multi_frame_ramp < 1.0 {
                s *= self.multi_frame_ramp;
            }
            Some(s)
        }
    }
}

impl<S: Source> Source for MasterFxSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> NonZero<u16> {
        NonZero::new(self.channels as u16).unwrap_or_else(|| self.inner.channels())
    }

    fn sample_rate(&self) -> NonZero<u32> {
        NonZero::new(self.sample_rate).unwrap_or_else(|| self.inner.sample_rate())
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let res = self.inner.try_seek(pos);
        if res.is_ok() {
            self.pending_right = None;
            self.loudness_agc.reset();
            self.bass.reset();
            if self.reverb_attached {
                if let Ok(mut guard) = self.reverb_slot.try_lock() {
                    if let Some(ref mut rev) = *guard {
                        rev.clear();
                    } else {
                        self.reverb_attached = false;
                    }
                }
            }
            self.limiter.reset();
            let g = self.gain_ctrl.gain();
            self.cur_gain = g;
            self.target_gain = g;
            self.fade_in_remaining = self.fade_in_total;
            self.multi_ch_idx = 0;
            self.multi_frame_ramp = 1.0;
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    use rodio::buffer::SamplesBuffer;
    use rodio::math::nz;

    use crate::audio::bass_boost::BassBoostPreset;
    use crate::audio::eq::{EqParams, EqSource, PRESETS};
    use crate::audio::space_reverb::SpaceReverbPreset;

    #[test]
    fn all_off_bypasses_bit_exact_with_zero_reverb_heap() {
        let handles = MasterFxHandles::default();
        let data = vec![0.125_f32, -0.75, 0.333_333_34, -0.987_654_3, 0.0, 0.5];
        let mut src = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data.clone()),
            handles,
        );
        assert!(!src.has_reverb_buffer());
        let out: Vec<f32> = (&mut src).collect();
        assert_eq!(out.len(), data.len());
        for (a, b) in out.iter().zip(data.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn reverb_lazy_handoff_allocates_on_enable_and_reclaims_to_zero_on_disable() {
        let handles = MasterFxHandles::default();
        let total_samples = 48_000 * 2 * 2; // 2s stereo
        let data: Vec<f32> = (0..total_samples)
            .map(|i| (TAU * 330.0 * (i / 2) as f32 / 48_000.0).sin() * 0.25)
            .collect();
        let mut src = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data),
            handles.clone(),
        );
        assert!(!src.has_reverb_buffer());

        // Process 256 frames while Off -> still 0 B heap.
        for _ in 0..512 {
            assert!(src.next().is_some());
        }
        assert!(!src.has_reverb_buffer());

        // Enable Reverb mid-stream using off-thread pre-allocation (0 RT malloc).
        handles.reverb_exchange.preallocate_for_rate(48_000, 1);
        handles
            .space_reverb
            .set(&SpaceReverbPreset::ConcertHall.default_config());
        for _ in 0..512 {
            assert!(src.next().is_some());
        }
        assert!(src.has_reverb_buffer());

        // Disable Reverb -> after ~35ms wet fade-out, buffer is returned to reclaim_rx!
        handles.space_reverb.set_disabled();
        for _ in 0..(48_000 / 10) * 2 {
            assert!(src.next().is_some());
        }
        assert!(!src.has_reverb_buffer());
        assert_eq!(handles.reverb_exchange.drain_reclaimed(), 1);
    }

    #[test]
    fn stacked_eq_basshead_cathedral_and_crossfade_never_clip_or_emit_nan() {
        let eq_params = Arc::new(EqParams::default());
        eq_params.set(true, &PRESETS[1].1, false); // Hot EQ Bass Boost with auto-headroom OFF

        let handles = MasterFxHandles::default();
        handles.loudness.set_enabled(true);
        handles
            .bass_boost
            .set(&BassBoostPreset::Basshead.default_config());
        handles
            .space_reverb
            .set(&SpaceReverbPreset::Cathedral.default_config());
        handles.crossfade_active.store(true, Ordering::Release);

        // Hot 0.92 multi-tone stereo signal + injected NaN/Inf halfway through.
        let mut data = Vec::with_capacity(48_000 * 2);
        for k in 0..48_000 {
            let t = k as f32 / 48_000.0;
            let s = 0.55 * (TAU * 60.0 * t).sin() + 0.37 * (TAU * 880.0 * t).sin();
            if k == 12_000 {
                data.push(f32::NAN);
                data.push(f32::INFINITY);
            } else {
                data.push(s);
                data.push(s * 0.95);
            }
        }

        let eq_src = EqSource::new(SamplesBuffer::new(nz!(2), nz!(48_000), data), eq_params);
        let fx_src = MasterFxSource::new(eq_src, handles);
        let mut peak = 0.0_f32;
        for sample in fx_src {
            assert!(sample.is_finite(), "stacked FX emitted non-finite sample");
            peak = peak.max(sample.abs());
        }
        assert!(
            peak <= HARD_CAP + 1e-5,
            "master stereo limiter exceeded ceiling: peak={peak}"
        );
    }

    #[test]
    fn try_seek_flushes_reverb_tail_and_applies_click_free_fade_in() {
        let handles = MasterFxHandles::default();
        let mut cfg = SpaceReverbPreset::Cathedral.default_config();
        cfg.mix = 1.0;
        handles.space_reverb.set(&cfg);

        // First 0.25s loud tone, remaining 0.75s pure silence.
        let mut data = vec![0.0_f32; 48_000 * 2];
        for k in 0..12_000 {
            let s = (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.7;
            data[k * 2] = s;
            data[k * 2 + 1] = s;
        }

        let mut src = MasterFxSource::new(SamplesBuffer::new(nz!(2), nz!(48_000), data), handles);
        // Pump the first 0.25s so the reverb tank is loaded with loud energy.
        for _ in 0..24_000 {
            let _ = src.next();
        }
        // Seek into the silent second half -> reverb tank must be flushed clean (0 stale tail!).
        src.try_seek(Duration::from_millis(500)).unwrap();
        let mut max_after_seek = 0.0_f32;
        for _ in 0..4_096 {
            if let Some(s) = src.next() {
                max_after_seek = max_after_seek.max(s.abs());
            }
        }
        assert!(
            max_after_seek < 1e-4,
            "seek must flush stale reverb tail, got max={max_after_seek}"
        );
    }

    #[test]
    fn mono_loudness_agc_advances_once_per_sample_like_single_channel_agc() {
        let handles = MasterFxHandles::default();
        handles.loudness.set_enabled(true);

        // Quiet mono sine wave where AGC ramps gain upward over time.
        let data: Vec<f32> = (0..8_000)
            .map(|k| (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.05)
            .collect();

        let mut expected_agc = LoudnessAgc::new(48_000, 1);
        let mut expected_lim = StereoSoftLimiter::new(48_000);
        let expected: Vec<f32> = data
            .iter()
            .map(|&s| {
                let n = expected_agc.process_sample(s);
                expected_lim.process_stereo(n, n).0
            })
            .collect();

        let src = MasterFxSource::new(SamplesBuffer::new(nz!(1), nz!(48_000), data), handles);
        let actual: Vec<f32> = src.collect();
        assert_eq!(actual.len(), expected.len());
        for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (a - e).abs() < 1e-5,
                "mono AGC diverged at sample {idx}: actual={a}, expected={e}"
            );
        }
    }

    #[test]
    fn paused_retirement_and_drop_reclaim_buffers_off_thread() {
        let handles = MasterFxHandles::default();
        handles
            .space_reverb
            .set(&SpaceReverbPreset::Room.default_config());

        // Crossfade 48 kHz -> 44.1 kHz tracks highest live rate across alive players even if
        // a canceled candidate is dropped or pre-handoff cleanup runs before retiring outgoing.
        let data_48 = vec![0.1_f32; 512];
        let src_48 = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data_48),
            handles.clone(),
        );
        let data_44 = vec![0.1_f32; 512];
        let mut src_44 = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(44_100), data_44),
            handles.clone(),
        );
        assert_eq!(handles.max_live_sample_rate(), 48_000);
        assert!(src_48.has_reverb_buffer());
        assert!(src_44.has_reverb_buffer());

        // A >2ch source must NOT allocate or register an unused reverb buffer.
        let src_6ch = MasterFxSource::new(
            SamplesBuffer::new(nz!(6), nz!(96_000), vec![0.1_f32; 60]),
            handles.clone(),
        );
        assert!(!src_6ch.has_reverb_buffer());
        assert_eq!(handles.max_live_sample_rate(), 48_000);
        drop(src_6ch);

        // Disable while paused (never polling `next()`): off-thread retirement frees both buffers immediately.
        handles.space_reverb.set_disabled();
        assert_eq!(handles.retire_paused_reverb_buffers(), 2);
        assert!(!src_48.has_reverb_buffer());
        assert!(!src_44.has_reverb_buffer());

        // Resuming after paused retirement returns bit-exact passthrough.
        let s = src_44.next().unwrap();
        assert_eq!(s.to_bits(), 0.1_f32.to_bits());

        // Dropping outgoing 48 kHz leaves only 44.1 kHz alive.
        drop(src_48);
        assert_eq!(handles.max_live_sample_rate(), 44_100);
        assert_eq!(handles.prune_dead_reverb_slots(), 0);

        // Dropping the remaining source leaves slot cleanup to off-thread `prune_dead_reverb_slots()`.
        drop(src_44);
        assert_eq!(handles.prune_dead_reverb_slots(), 1);
        assert_eq!(handles.prune_dead_reverb_slots(), 0);
    }

    fn stereo_sine(freq_hz: f32, amp: f32, frames: usize) -> Vec<f32> {
        let mut data = Vec::with_capacity(frames * 2);
        for k in 0..frames {
            let s = (TAU * freq_hz * k as f32 / 48_000.0).sin() * amp;
            data.push(s);
            data.push(s);
        }
        data
    }

    #[test]
    fn crossfade_active_engages_limiter_when_fx_off_and_releases_smoothly() {
        let handles = MasterFxHandles::default();
        handles.crossfade_active.store(true, Ordering::Release);

        // Hot 0.98 stereo sine wave while all 3 FX (Loudness/Bass/Reverb) are OFF.
        let data = stereo_sine(440.0, 0.98, 48_000);
        let mut src = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data),
            handles.clone(),
        );

        // During crossfade, peak must be reduced toward CROSSFADE_CEILING (0.68), not left at 0.98.
        let mut mid_peak = 0.0_f32;
        for k in 0..12_000 {
            let l = src.next().unwrap();
            let _ = src.next().unwrap();
            if k > 2_400 {
                mid_peak = mid_peak.max(l.abs());
            }
        }
        assert!(
            mid_peak <= CROSSFADE_CEILING + 0.03,
            "crossfade_active with FX off must engage limiter ceiling (~0.68): got {mid_peak}"
        );

        // Turn crossfade off mid-stream: ceiling must glide smoothly back to normal without a click.
        handles.crossfade_active.store(false, Ordering::Release);
        let mut prev = src.next().unwrap();
        let _ = src.next().unwrap();
        let mut max_step = 0.0_f32;
        for _ in 0..12_000 {
            let l = src.next().unwrap();
            let _ = src.next().unwrap();
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        let ideal_step = 0.98 * TAU * 440.0 / 48_000.0;
        assert!(
            max_step <= ideal_step * 2.5,
            "crossfade exit produced a step click: max_step={max_step:.4} (ideal={ideal_step:.4})"
        );

        // Activating crossfade on an all-FX-off player must glide ceiling from NORMAL_CEILING
        // instead of snapping straight to CROSSFADE_CEILING (0.68) on frame 0.
        let handles2 = MasterFxHandles::default();
        let mut src2 = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), vec![0.95_f32; 2_048 * 2]),
            handles2.clone(),
        );
        for _ in 0..64 {
            assert!((src2.next().unwrap() - 0.95).abs() < 1e-6);
            let _ = src2.next().unwrap();
        }
        handles2.crossfade_active.store(true, Ordering::Release);
        let first_after_enable = src2.next().unwrap();
        let _ = src2.next().unwrap();
        assert!(
            first_after_enable > 0.94,
            "limiter activation snapped ceiling instead of gliding: first={first_after_enable:.4}"
        );

        // Re-engaging during the 15 ms exit blend with an over-scale (>1.0) dry input must stay
        // bounded by HARD_CAP.
        let handles3 = MasterFxHandles::default();
        handles3.crossfade_active.store(true, Ordering::Release);
        let mut hot = vec![0.5_f32; 3_734 * 2];
        hot.extend(std::iter::repeat_n(1.3_f32, 1_536 * 2));
        let mut src3 = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), hot),
            handles3.clone(),
        );
        for _ in 0..128 {
            let _ = src3.next().unwrap();
            let _ = src3.next().unwrap();
        }
        handles3.crossfade_active.store(false, Ordering::Release);
        // Settle ceiling back to NORMAL_CEILING (~3246 frames) and reach ~50% of the 15 ms blend.
        for _ in 0..3_606 {
            let _ = src3.next().unwrap();
            let _ = src3.next().unwrap();
        }
        assert!(
            src3.limiter_active && src3.limiter_mix > 0.2 && src3.limiter_mix < 0.8,
            "expected mid-exit blend state, got active={} mix={:.3}",
            src3.limiter_active,
            src3.limiter_mix
        );
        handles3.crossfade_active.store(true, Ordering::Release);
        let mut peak = 0.0_f32;
        for _ in 0..1_200 {
            peak = peak.max(src3.next().unwrap().abs());
            peak = peak.max(src3.next().unwrap().abs());
        }
        assert!(
            peak <= HARD_CAP + 1e-6,
            "exit-blend re-activation exceeded HARD_CAP: peak={peak:.4}"
        );
    }

    #[test]
    fn unclamped_eq_boost_engages_limiter_while_flat_or_cut_eq_stays_bit_exact() {
        // Case A: EQ enabled with `no_clip = false` but only cuts (<= 0 dB) => bit-exact bypass.
        let handles_cut = MasterFxHandles::default();
        let mut cut_gains = [0.0_f32; 10];
        cut_gains[0] = -4.0;
        handles_cut.eq_params.set(true, &cut_gains, false);
        assert!(!handles_cut.eq_params.has_unclamped_boost());
        let probe = vec![0.25_f32, -0.5, 0.75, -0.125];
        let out_cut: Vec<f32> = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), probe.clone()),
            handles_cut,
        )
        .collect();
        assert_eq!(out_cut, probe);

        // Case B: EQ enabled with positive boost and `no_clip = false` => limiter protects > 1.0 peaks.
        let handles_hot = MasterFxHandles::default();
        handles_hot.eq_params.set(true, &PRESETS[1].1, false);
        assert!(handles_hot.eq_params.has_unclamped_boost());

        let data = stereo_sine(62.5, 0.85, 24_000);
        let eq_src = EqSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data),
            handles_hot.eq_params.clone(),
        );
        let peak =
            MasterFxSource::new(eq_src, handles_hot).fold(0.0_f32, |acc, x| acc.max(x.abs()));
        assert!(
            peak <= HARD_CAP + 1e-5,
            "unclamped EQ boost exceeded master limiter cap: peak={peak}"
        );
    }

    #[test]
    fn crossfade_exit_blends_dc_blocker_smoothly_on_20hz_sub_bass() {
        let handles = MasterFxHandles::default();
        handles.crossfade_active.store(true, Ordering::Release);

        // Sustained 20 Hz sub-bass below ceiling (0.70): DC blocker introduces ~26.6 deg phase shift.
        let data = stereo_sine(20.0, 0.70, 48_000);
        let mut src = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data.clone()),
            handles.clone(),
        );
        let mut prev = 0.0_f32;
        for _ in 0..12_000 {
            prev = src.next().unwrap();
            let _ = src.next().unwrap();
        }

        // End crossfade: DC blocker must blend smoothly into dry over ~15 ms without a ~0.3 jump.
        handles.crossfade_active.store(false, Ordering::Release);
        let mut max_step = 0.0_f32;
        for _ in 0..8_000 {
            let l = src.next().unwrap();
            let _ = src.next().unwrap();
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        assert!(
            max_step < 0.015,
            "DC blocker exit clicked on 20 Hz sub-bass: max_step={max_step:.4}"
        );
        // After blend completes, output returns to bit-exact dry passthrough.
        let steady = src.next().unwrap();
        assert_eq!(steady.to_bits(), data[20_000 * 2].to_bits());
    }

    #[test]
    fn smoothed_gain_and_multichannel_seek_fade_eliminate_clicks() {
        let handles = MasterFxHandles::default();
        let gain_ctrl = Arc::new(PlayerGainControl::new(0.2));
        let data = vec![0.8_f32; 8_000 * 2];
        let mut src = MasterFxSource::with_gain_control(
            SamplesBuffer::new(nz!(2), nz!(48_000), data),
            handles.clone(),
            gain_ctrl.clone(),
        );

        let mut prev = src.next().unwrap();
        let _ = src.next().unwrap();
        assert!((prev - 0.16).abs() < 1e-4);

        // Abrupt gain jump 0.2 -> 0.9 must glide smoothly per sample (no zipper jump).
        gain_ctrl.set_gain(0.9);
        let mut max_step = 0.0_f32;
        for _ in 0..2_000 {
            let l = src.next().unwrap();
            let _ = src.next().unwrap();
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        assert!(
            max_step < 0.01,
            "gain jump produced zipper click: max_step={max_step:.4}"
        );
        assert!((prev - 0.72).abs() < 0.01);

        // Rare >2ch fallback applies frame-aligned 6 ms fade-in on seek.
        let data4 = vec![0.6_f32; 4_800 * 4];
        let mut src4 = MasterFxSource::new(SamplesBuffer::new(nz!(4), nz!(48_000), data4), handles);
        src4.try_seek(Duration::from_millis(20)).unwrap();
        for ch in 0..4 {
            let s = src4.next().unwrap();
            assert!(
                s.abs() < 1e-5,
                "4ch seek frame 0 ch={ch} must be 0.0, got {s}"
            );
        }
        for _ in 0..(400 * 4) {
            let _ = src4.next().unwrap();
        }
        assert!((src4.next().unwrap() - 0.6).abs() < 1e-5);
    }

    #[test]
    fn loudness_toggle_off_ramps_smoothly_to_bit_exact_bypass() {
        let handles = MasterFxHandles::default();
        handles.loudness.set_enabled(true);

        let data = stereo_sine(440.0, 0.85, 48_000);
        let mut src = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data.clone()),
            handles.clone(),
        );
        // Settle AGC attenuation on hot 440 Hz sine (~0.60 RMS => gain drops toward ~0.45).
        let mut settled_peak = 0.0_f32;
        let mut prev = 0.0_f32;
        for k in 0..20_000 {
            prev = src.next().unwrap();
            let _ = src.next().unwrap();
            if k >= 18_000 {
                settled_peak = settled_peak.max(prev.abs());
            }
        }
        assert!(
            settled_peak < 0.60,
            "expected AGC attenuation, got peak={settled_peak}"
        );

        // Disable Normalize mid-stream: must glide smoothly over ~25 ms without a click step.
        handles.loudness.set_enabled(false);
        let mut max_step = 0.0_f32;
        for _ in 0..8_000 {
            let l = src.next().unwrap();
            let _ = src.next().unwrap();
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        let ideal_step = 0.85 * TAU * 440.0 / 48_000.0;
        assert!(
            max_step <= ideal_step * 2.5,
            "Loudness toggle-off produced click: max_step={max_step:.4} (ideal={ideal_step:.4})"
        );
        // After ramp + limiter release, samples pass bit-exact unmodified.
        let frame_idx = 28_000;
        let steady = src.next().unwrap();
        assert_eq!(steady.to_bits(), data[frame_idx * 2].to_bits());
    }

    #[test]
    fn crossfade_equal_power_sum_stays_under_unity_even_on_hot_transients() {
        let handles = MasterFxHandles::default();
        let half_gain = std::f32::consts::FRAC_1_SQRT_2; // equal-power midpoint t = 0.5
        handles.set_crossfade_ceiling_for_gains(half_gain, half_gain);
        handles.crossfade_active.store(true, Ordering::Release);

        // Two hot brickwalled signals starting with simultaneous full-scale transients
        // followed by in-phase 0.98 sine waves at equal-power midpoint.
        let mut sig = vec![0.0_f32; 256 * 2];
        sig.extend(std::iter::repeat_n(1.0_f32, 64 * 2));
        sig.extend(stereo_sine(220.0, 0.98, 4_800));

        let g_out = Arc::new(PlayerGainControl::new(half_gain));
        let g_in = Arc::new(PlayerGainControl::new(half_gain));
        let src_out = MasterFxSource::with_gain_control(
            SamplesBuffer::new(nz!(2), nz!(48_000), sig.clone()),
            handles.clone(),
            g_out,
        );
        let src_in = MasterFxSource::with_gain_control(
            SamplesBuffer::new(nz!(2), nz!(48_000), sig),
            handles,
            g_in,
        );

        let (mixer, out_mixer) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        mixer.add(src_out);
        mixer.add(src_in);

        let mut peak = 0.0_f32;
        for sample in out_mixer {
            assert!(sample.is_finite());
            peak = peak.max(sample.abs());
        }
        assert!(
            peak <= 1.0,
            "equal-power crossfade midpoint sum exceeded unity: peak={peak:.4}"
        );
        assert!(
            peak > 0.85,
            "crossfade sum was over-attenuated: peak={peak:.4}"
        );
    }

    #[test]
    fn time_pitch_active_engages_master_limiter_and_releases_on_passthrough() {
        let handles = MasterFxHandles::default();
        handles.time_pitch.set_pitch_semitones(5.0);

        // 8,000 frames of over-scale 1.35 sine (e.g. WSOLA/cubic overshoot) followed by
        // 8,000 frames of normal 0.5 sine once TimePitch returns to passthrough.
        let mut data = stereo_sine(440.0, 1.35, 8_000);
        data.extend(stereo_sine(440.0, 0.5, 8_000));
        let mut src = MasterFxSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data.clone()),
            handles.clone(),
        );
        let mut peak = 0.0_f32;
        for _ in 0..8_000 {
            peak = peak.max(src.next().unwrap().abs());
            peak = peak.max(src.next().unwrap().abs());
        }
        assert!(
            peak <= HARD_CAP + 1e-5,
            "active TimePitch must engage MasterFxSource limiter: peak={peak:.4}"
        );

        // Returning TimePitch to passthrough mid-stream must release the limiter cleanly
        // once normal-level audio allows envelope release + 15 ms exit blend to settle.
        handles.time_pitch.set_pitch_semitones(0.0);
        for _ in 0..6_000 {
            let _ = src.next().unwrap();
            let _ = src.next().unwrap();
        }
        assert!(
            !src.limiter_active,
            "limiter must deactivate once TimePitch returns to passthrough"
        );
        let steady = src.next().unwrap();
        assert_eq!(steady.to_bits(), data[14_000 * 2].to_bits());
    }
}
