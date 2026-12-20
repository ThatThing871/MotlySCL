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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;

use crate::audio::bass_boost::{BassBoostParams, PunchyBassProcessor};
use crate::audio::loudness::{LoudnessAgc, LoudnessParams};
use crate::audio::space_reverb::{
    ReverbBufferExchange, SpaceReverbConfig, SpaceReverbParams, SpaceReverbState,
};

const BLOCK_FRAMES: u32 = 64;
const SEEK_FADE_MS: f32 = 6.0;
const NORMAL_CEILING: f32 = 0.96;
const CROSSFADE_CEILING: f32 = 0.84;
const HARD_CAP: f32 = 0.995;

/// Per-source reverb buffer slot shared with `AudioEngine` strictly for off-thread
/// drop ownership and instant memory reclamation when Space Reverb is disabled while paused.
/// Audio threads ONLY touch it via non-blocking `try_lock()`, and only while `reverb_attached`.
type ReverbSlot = Arc<Mutex<Option<Box<SpaceReverbState>>>>;

/// Shared lock-free handles passed from `AudioEngine` into every `MasterFxSource` player.
#[derive(Clone)]
pub struct MasterFxHandles {
    pub loudness: Arc<LoudnessParams>,
    pub bass_boost: Arc<BassBoostParams>,
    pub space_reverb: Arc<SpaceReverbParams>,
    pub reverb_exchange: Arc<ReverbBufferExchange>,
    pub reverb_needs_supply: Arc<AtomicBool>,
    pub crossfade_active: Arc<AtomicBool>,
    /// Co-owned `(sample_rate, ReverbSlot)` entries for currently alive `<= 2ch` sources.
    /// Touched strictly off the audio thread so `Drop` never calls `free()` on RT threads,
    /// paused players can release reverb buffers immediately, and buffer pre-allocation always
    /// sizes for the highest sample rate among genuinely alive players.
    live_reverb_slots: Arc<Mutex<Vec<(u32, ReverbSlot)>>>,
}

impl Default for MasterFxHandles {
    fn default() -> Self {
        Self {
            loudness: Arc::new(LoudnessParams::default()),
            bass_boost: Arc::new(BassBoostParams::default()),
            space_reverb: Arc::new(SpaceReverbParams::default()),
            reverb_exchange: Arc::new(ReverbBufferExchange::new()),
            reverb_needs_supply: Arc::new(AtomicBool::new(false)),
            crossfade_active: Arc::new(AtomicBool::new(false)),
            live_reverb_slots: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl MasterFxHandles {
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
        let mut dropped = 0usize;
        if let Ok(mut slots) = self.live_reverb_slots.lock() {
            let before = slots.len();
            slots.retain(|(_, s)| Arc::strong_count(s) > 1);
            dropped = before.saturating_sub(slots.len());
        }
        dropped
    }

    /// Off-thread: immediately frees attached reverb buffers on paused/idle players when
    /// Space Reverb is turned Off (e.g. Ultra-Lite while paused). Uses non-blocking
    /// `try_lock()` so a concurrently resuming audio thread is never stalled and instead
    /// completes its normal smooth wet fade-out.
    pub fn retire_paused_reverb_buffers(&self) -> usize {
        let mut freed = 0usize;
        if let Ok(mut slots) = self.live_reverb_slots.lock() {
            slots.retain(|(_, s)| Arc::strong_count(s) > 1);
            for (_, slot) in slots.iter() {
                if let Ok(mut guard) = slot.try_lock() {
                    if guard.take().is_some() {
                        freed += 1;
                    }
                }
            }
        }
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
        Self {
            dc_r,
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            env: 0.0,
            attack_a,
            release_a,
            ceiling: NORMAL_CEILING,
            target_ceiling: NORMAL_CEILING,
        }
    }

    fn reset(&mut self) {
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.env = 0.0;
        self.ceiling = self.target_ceiling;
    }

    fn set_crossfade_headroom(&mut self, active: bool) {
        self.target_ceiling = if active {
            CROSSFADE_CEILING
        } else {
            NORMAL_CEILING
        };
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
            let head = (HARD_CAP - knee).max(0.005);
            let over = ax - knee;
            let comp = knee + head * (over / (over + head));
            comp.min(HARD_CAP).copysign(x)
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

        // Smooth ceiling glide between normal (0.96) and crossfade (-1.5 dB => 0.84).
        self.ceiling += (self.target_ceiling - self.ceiling) * 0.002;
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

/// Single post-pitch `rodio::Source` executing Loudness AGC + Punchy Bass Boost + Space Reverb
/// + Stereo-Linked Soft Limiter inside one stereo frame loop with zero audio-thread allocations.
pub struct MasterFxSource<S: Source> {
    inner: S,
    channels: usize,
    sample_rate: u32,
    handles: MasterFxHandles,
    loudness_agc: LoudnessAgc,
    loudness_enabled: bool,
    bass_enabled_hint: bool,
    bass: PunchyBassProcessor,
    reverb_slot: ReverbSlot,
    reverb_attached: bool,
    pending_reclaim: Option<Box<SpaceReverbState>>,
    reverb_seen_ver: u32,
    reverb_target: SpaceReverbConfig,
    limiter: StereoSoftLimiter,
    pending_right: Option<f32>,
    fade_in_remaining: u32,
    fade_in_total: u32,
    block_counter: u32,
}

impl<S: Source> MasterFxSource<S> {
    /// Creates a new `MasterFxSource`. Must be called off the real-time audio thread (e.g. on
    /// `spawn_blocking`): if Space Reverb is already enabled, its ~300 KiB buffer is allocated
    /// here immediately; if Off, `reverb` stays `None` (`0 B` heap).
    pub fn new(inner: S, handles: MasterFxHandles) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let sample_rate = inner.sample_rate().get().max(8_000);
        let supports_stereo_fx = channels <= 2;

        let loudness_enabled = handles.loudness.is_enabled();
        let bass_enabled_hint = handles.bass_boost.is_active();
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
        limiter.set_crossfade_headroom(handles.crossfade_active.load(Ordering::Acquire));
        let fade_in_total = ((SEEK_FADE_MS * 0.001 * sample_rate as f32).round() as u32).max(16);

        Self {
            inner,
            channels,
            sample_rate,
            handles,
            loudness_agc: LoudnessAgc::new(sample_rate, channels),
            loudness_enabled,
            bass_enabled_hint,
            bass,
            reverb_slot,
            reverb_attached,
            pending_reclaim: None,
            reverb_seen_ver,
            reverb_target,
            limiter,
            pending_right: None,
            fade_in_remaining: 0,
            fade_in_total,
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
        self.loudness_enabled = self.handles.loudness.is_enabled();
        self.bass_enabled_hint = self.handles.bass_boost.is_active();
        self.limiter
            .set_crossfade_headroom(self.handles.crossfade_active.load(Ordering::Relaxed));
        self.limiter.flush_denormals();

        let rev_ver = self.handles.space_reverb.version();
        if rev_ver != self.reverb_seen_ver {
            let (new_ver, cfg) = self.handles.space_reverb.read_snapshot();
            self.reverb_seen_ver = new_ver;
            self.reverb_target = cfg;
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

        let bass_might_run = self.bass.is_active() || self.bass_enabled_hint;
        let any_fx = self.loudness_enabled || bass_might_run || self.reverb_attached;

        if !any_fx && self.fade_in_remaining == 0 {
            // Zero-cost bit-exact passthrough (0 B heap, 0 DSP math).
            return (in_l, in_r);
        }

        let (mut l, mut r) = (in_l, in_r);

        // Stage 1: Smart Volume Normalization AGC (keeps Bass warmth & Reverb Duck consistent).
        // For mono sources, advance AGC strictly once per input sample to match its 1-ch time constants.
        if self.loudness_enabled {
            if mono_agc {
                let s = self.loudness_agc.process_sample(l);
                l = s;
                r = s;
            } else {
                l = self.loudness_agc.process_sample(l);
                r = self.loudness_agc.process_sample(r);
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
                    if !self.loudness_enabled && !bass_might_run && self.fade_in_remaining == 0 {
                        return (in_l, in_r);
                    }
                }
            }
        }

        // Stage 4: Master DC Blocker + Stereo-Linked Soft Limiter (protects EQ + Bass + Reverb).
        if any_fx {
            (l, r) = self.limiter.process_stereo(l, r);
        }

        // Stage 5: 6 ms click-free linear micro fade-in after seeks.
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
            // Rare >2ch fallback: sanitize + optional loudness AGC without stereo assumptions.
            let s = self.inner.next()?;
            if self.block_counter.is_multiple_of(BLOCK_FRAMES) {
                self.loudness_enabled = self.handles.loudness.is_enabled();
            }
            self.block_counter = self.block_counter.wrapping_add(1);
            if !s.is_finite() {
                return Some(0.0);
            }
            if !self.loudness_enabled {
                return Some(s);
            }
            Some(LoudnessAgc::soft_limit(self.loudness_agc.process_sample(s)))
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
            self.fade_in_remaining = self.fade_in_total;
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
}
