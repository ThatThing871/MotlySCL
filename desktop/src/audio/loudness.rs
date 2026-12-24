// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-allocation real-time Smart Volume Normalization (gentle AGC + soft limiter).
//!
//! Keeps tracks on SoundCloud at consistent perceived loudness (-14 dBFS RMS target)
//! without modifying samples when disabled (`enabled == false` = bit-exact passthrough, 0% overhead).

#[cfg(test)]
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
use rodio::source::SeekError;
#[cfg(test)]
use rodio::Source;

const TARGET_RMS: f32 = 0.20;
const MIN_SIGNAL_RMS: f32 = 0.008;
const HOLD_GATE_RMS: f32 = 0.022;
const MIN_SIGNAL_RMS_SQ: f32 = MIN_SIGNAL_RMS * MIN_SIGNAL_RMS;
const HOLD_GATE_RMS_SQ: f32 = HOLD_GATE_RMS * HOLD_GATE_RMS;
const MIN_GAIN: f32 = 0.45;
const MAX_GAIN: f32 = 1.85;
const TOGGLE_RAMP_SECS: f32 = 0.025;
const CEILING: f32 = 0.98;
const DENORMAL_GUARD: f32 = 1e-20;

#[derive(Default)]
pub struct LoudnessParams {
    enabled: AtomicBool,
}

impl LoudnessParams {
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

/// Shared per-sample RMS automatic gain controller core reused by both `LoudnessSource`
/// and the unified `MasterFxSource` pipeline.
pub(crate) struct LoudnessAgc {
    rms_sq: f32,
    fast_rms_sq: f32,
    gain: f32,
    env_alpha: f32,
    fast_env_alpha: f32,
    attack_alpha: f32,
    release_alpha: f32,
    mix: f32,
    target_mix: f32,
    mix_step: f32,
}

impl LoudnessAgc {
    #[cfg(test)]
    pub(crate) fn new(sample_rate: u32, channels: usize) -> Self {
        Self::with_initial_enabled(sample_rate, channels, true)
    }

    pub(crate) fn with_initial_enabled(sample_rate: u32, channels: usize, enabled: bool) -> Self {
        let rate_samples = (sample_rate.max(8_000) as usize * channels.max(1)) as f32;
        // ~300 ms loudness RMS window, ~25 ms fast gate detector (catches loud->quiet drops
        // before the slow RMS tail decays), ~40 ms attack (duck fast), ~1200 ms release.
        let env_alpha = (1.0 / (0.30 * rate_samples)).clamp(1e-5, 0.01);
        let fast_env_alpha = (1.0 / (0.025 * rate_samples)).clamp(1e-5, 0.05);
        let attack_alpha = (1.0 / (0.04 * rate_samples)).clamp(1e-5, 0.02);
        let release_alpha = (1.0 / (1.20 * rate_samples)).clamp(1e-6, 0.005);
        let mix_step = (1.0 / (TOGGLE_RAMP_SECS * rate_samples)).clamp(1e-6, 0.05);
        let init_mix = if enabled { 1.0 } else { 0.0 };
        Self {
            rms_sq: TARGET_RMS * TARGET_RMS,
            fast_rms_sq: TARGET_RMS * TARGET_RMS,
            gain: 1.0,
            env_alpha,
            fast_env_alpha,
            attack_alpha,
            release_alpha,
            mix: init_mix,
            target_mix: init_mix,
            mix_step,
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.target_mix = if enabled { 1.0 } else { 0.0 };
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.target_mix > 0.0 || self.mix > 0.0
    }

    pub(crate) fn reset(&mut self) {
        self.rms_sq = TARGET_RMS * TARGET_RMS;
        self.fast_rms_sq = TARGET_RMS * TARGET_RMS;
        self.gain = 1.0;
    }

    pub(crate) fn flush_denormals(&mut self) {
        if self.rms_sq < DENORMAL_GUARD {
            self.rms_sq = 0.0;
        }
        if self.fast_rms_sq < DENORMAL_GUARD {
            self.fast_rms_sq = 0.0;
        }
    }

    #[inline]
    fn advance_gain(&mut self, power: f32) -> Option<f32> {
        if self.mix < self.target_mix {
            self.mix = (self.mix + self.mix_step).min(self.target_mix);
        } else if self.mix > self.target_mix {
            self.mix = (self.mix - self.mix_step).max(self.target_mix);
        }

        self.rms_sq += self.env_alpha * (power - self.rms_sq);
        self.fast_rms_sq += self.fast_env_alpha * (power - self.fast_rms_sq);

        let target_gain =
            if self.fast_rms_sq >= HOLD_GATE_RMS_SQ && self.rms_sq >= HOLD_GATE_RMS_SQ {
                let rms = self.rms_sq.max(0.0).sqrt();
                (TARGET_RMS / rms).clamp(MIN_GAIN, MAX_GAIN)
            } else if self.fast_rms_sq >= MIN_SIGNAL_RMS_SQ || self.rms_sq >= MIN_SIGNAL_RMS_SQ {
                // Quiet intro/outro hold gate: freeze current gain immediately via fast RMS
                // detector so sudden loud->quiet drops never pump noise floor toward MAX_GAIN,
                // and flush fast_rms_sq before it can decay into subnormals while slow rms_sq lingers.
                self.flush_denormals();
                self.gain
            } else {
                // Silence floor: flush near-zero envelopes before they decay into x86 subnormals,
                // never boost silence, and gently drift any residual boost back toward 1.0.
                self.flush_denormals();
                self.gain.min(1.0)
            };

        let alpha = if target_gain < self.gain {
            self.attack_alpha
        } else {
            self.release_alpha
        };
        self.gain += alpha * (target_gain - self.gain);

        if self.target_mix <= 0.0 && self.mix <= 0.0 {
            self.reset();
            return None;
        }
        let eff_gain = if self.mix >= 0.9999 {
            self.gain
        } else {
            1.0 + (self.gain - 1.0) * self.mix
        };
        Some(eff_gain)
    }

    #[inline]
    pub(crate) fn process_sample(&mut self, s: f32) -> f32 {
        match self.advance_gain(s * s) {
            Some(eff_gain) => s * eff_gain,
            None => s,
        }
    }

    /// Stereo-linked frame processing: measures combined L/R mean-square power once per frame
    /// and applies the exact same gain to both channels, eliminating `fs/2` envelope ripple
    /// and L/R stereo image drift on hard-panned mixes.
    #[inline]
    pub(crate) fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let power = 0.5 * (l * l + r * r);
        match self.advance_gain(power) {
            Some(eff_gain) => (l * eff_gain, r * eff_gain),
            None => (l, r),
        }
    }

    #[inline]
    pub(crate) fn soft_limit(x: f32) -> f32 {
        let ax = x.abs();
        if ax <= CEILING {
            x
        } else {
            // Asymptotic knee between CEILING (0.98) and 1.0 — avoids harsh digital clip.
            let over = ax - CEILING;
            let compressed = CEILING + (1.0 - CEILING) * (over / (over + (1.0 - CEILING)));
            compressed.copysign(x)
        }
    }
}

/// Real-time RMS automatic gain control + soft peak ceiling wrapping any `rodio::Source`.
#[cfg(test)]
pub struct LoudnessSource<S: Source> {
    inner: S,
    params: Arc<LoudnessParams>,
    channels: usize,
    sample_rate: u32,
    agc: LoudnessAgc,
    cached_enabled: bool,
    check_counter: u8,
}

#[cfg(test)]
impl<S: Source> LoudnessSource<S> {
    pub fn new(inner: S, params: Arc<LoudnessParams>) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let sample_rate = inner.sample_rate().get().max(8_000);
        let cached_enabled = params.is_enabled();

        Self {
            inner,
            params,
            channels,
            sample_rate,
            agc: LoudnessAgc::new(sample_rate, channels),
            cached_enabled,
            check_counter: 0,
        }
    }
}

#[cfg(test)]
impl<S: Source> Iterator for LoudnessSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        let s = self.inner.next()?;

        if self.check_counter == 0 {
            self.cached_enabled = self.params.is_enabled();
        }
        self.check_counter = self.check_counter.wrapping_add(1) & 63;

        if !s.is_finite() {
            return Some(0.0);
        }

        if !self.cached_enabled {
            return Some(s);
        }

        Some(LoudnessAgc::soft_limit(self.agc.process_sample(s)))
    }
}

#[cfg(test)]
impl<S: Source> Source for LoudnessSource<S> {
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
        self.agc.reset();
        self.check_counter = 0;
        self.inner.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use rodio::math::nz;

    #[test]
    fn disabled_bypasses_bit_exact() {
        let params = Arc::new(LoudnessParams::default());
        let data = vec![0.02f32, -0.75, 0.33, 0.99];
        let out: Vec<f32> = LoudnessSource::new(
            SamplesBuffer::new(nz!(2), nz!(48000), data.clone()),
            params,
        )
        .collect();
        assert_eq!(out, data);
    }

    #[test]
    fn normalizer_boosts_quiet_track_and_attenuates_loud_track_without_clipping() {
        let params = Arc::new(LoudnessParams::default());
        params.set_enabled(true);

        // Quiet 0.05 amplitude signal (~1.5s @ 48 kHz stereo) -> should rise meaningfully
        let quiet = vec![0.05f32; 48_000 * 2 * 2];
        let quiet_out: Vec<f32> =
            LoudnessSource::new(SamplesBuffer::new(nz!(2), nz!(48000), quiet), params.clone())
                .collect();
        let tail_quiet = quiet_out.last().copied().unwrap().abs();
        assert!(tail_quiet > 0.065, "quiet signal must be boosted, got {tail_quiet}");

        // Hot 0.95 amplitude signal (~0.5s @ 48 kHz stereo) -> must attenuate & never exceed 1.0
        let loud = vec![0.95f32; 48_000 * 2];
        let loud_out: Vec<f32> =
            LoudnessSource::new(SamplesBuffer::new(nz!(2), nz!(48000), loud), params).collect();
        let peak_loud = loud_out.iter().copied().fold(0.0f32, |a, x| a.max(x.abs()));
        let tail_loud = loud_out.last().copied().unwrap().abs();
        assert!(peak_loud <= 1.0, "soft limiter exceeded 1.0: {peak_loud}");
        assert!(tail_loud < 0.70, "loud signal must attenuate toward target, got {tail_loud}");
    }

    #[test]
    fn normalizer_does_not_amplify_silence_floor() {
        let params = Arc::new(LoudnessParams::default());
        params.set_enabled(true);
        let floor = vec![0.001f32; 48_000 * 2];
        let out: Vec<f32> =
            LoudnessSource::new(SamplesBuffer::new(nz!(2), nz!(48000), floor), params).collect();
        assert!(out.last().copied().unwrap().abs() <= 0.002);
    }

    #[test]
    fn hold_gate_prevents_noise_floor_pumping_during_quiet_outro() {
        let mut agc = LoudnessAgc::new(48_000, 2);
        // Prime with loud chorus (0.45 RMS -> gain settles down around ~0.45).
        for _ in 0..(48_000 * 2) {
            let _ = agc.process_sample(0.45);
        }
        let chorus_gain = agc.gain;
        assert!(chorus_gain < 0.65, "expected attenuation on loud chorus, got {chorus_gain}");

        // Drop into a quiet outro (0.014, between MIN_SIGNAL_RMS=0.008 and HOLD_GATE_RMS=0.022).
        for _ in 0..(48_000 * 4) {
            let _ = agc.process_sample(0.014);
        }
        assert!(
            agc.gain < 0.80,
            "hold gate must prevent quiet outro from pumping toward MAX_GAIN: got {}",
            agc.gain
        );
    }

    #[test]
    fn toggle_off_ramps_smoothly_without_step_click() {
        let mut agc = LoudnessAgc::with_initial_enabled(48_000, 1, true);
        // Settle gain down on a hot 0.90 signal (~0.45 gain).
        let mut prev = 0.0_f32;
        for _ in 0..48_000 {
            prev = agc.process_sample(0.90);
        }
        assert!(prev < 0.55);

        // Disable mid-signal: must ramp smoothly over ~25 ms (1200 samples) without a large step.
        agc.set_enabled(false);
        let mut max_step = 0.0_f32;
        for _ in 0..2_000 {
            let y = agc.process_sample(0.90);
            max_step = max_step.max((y - prev).abs());
            prev = y;
        }
        assert!(
            max_step < 0.01,
            "toggle-off ramp produced a click step: max_step={max_step:.4}"
        );
        assert!(!agc.is_active());
        assert!((prev - 0.90).abs() < 1e-6);
    }

    #[test]
    fn stereo_linked_agc_preserves_exact_lr_balance_without_half_rate_ripple() {
        let mut agc = LoudnessAgc::with_initial_enabled(48_000, 1, true);

        // Hard-panned stereo (L = 0.75, R = 0.0): right channel must stay strictly 0.0 and
        // gain must converge monotonically without alternating L/R fs/2 ripple.
        let mut prev_l = 0.0_f32;
        for k in 0..24_000 {
            let (ol, or) = agc.process_stereo(0.75, 0.0);
            assert_eq!(or.to_bits(), 0.0_f32.to_bits());
            if k > 2_000 {
                assert!(
                    (ol - prev_l).abs() < 1e-4,
                    "hard-panned stereo AGC rippled at frame {k}: {prev_l} -> {ol}"
                );
            }
            prev_l = ol;
        }

        // Asymmetric stereo (L = 0.60, R = 0.20, exact 3:1 ratio): stereo-linked gain must
        // preserve the exact L/R ratio on every single frame (0 stereo image drift).
        for k in 0..12_000 {
            let (ol, or) = agc.process_stereo(0.60, 0.20);
            let ratio = ol / or;
            assert!(
                (ratio - 3.0).abs() < 1e-5,
                "stereo L/R balance drifted at frame {k}: ratio={ratio}"
            );
        }
    }

    #[test]
    fn prolonged_silence_flushes_rms_envelopes_to_zero_without_subnormals() {
        let mut agc = LoudnessAgc::with_initial_enabled(48_000, 1, true);
        // Prime envelopes with loud audio.
        for _ in 0..4_800 {
            let _ = agc.process_stereo(0.6, 0.6);
        }
        assert!(agc.rms_sq > 0.01 && agc.fast_rms_sq > 0.01);

        // Feed 15 seconds of pure digital silence (~50 slow time constants so slow rms_sq
        // crosses DENORMAL_GUARD=1e-20 around 13.5s): neither envelope may ever enter
        // IEEE-754 subnormal range (< f32::MIN_POSITIVE) and both must settle at exact 0.0.
        for _ in 0..(48_000 * 15) {
            let (ol, or) = agc.process_stereo(0.0, 0.0);
            assert_eq!(ol, 0.0);
            assert_eq!(or, 0.0);
            assert!(
                agc.rms_sq == 0.0 || agc.rms_sq >= f32::MIN_POSITIVE,
                "rms_sq entered subnormal range: {:e}",
                agc.rms_sq
            );
            assert!(
                agc.fast_rms_sq == 0.0 || agc.fast_rms_sq >= f32::MIN_POSITIVE,
                "fast_rms_sq entered subnormal range: {:e}",
                agc.fast_rms_sq
            );
        }
        assert_eq!(agc.rms_sq, 0.0);
        assert_eq!(agc.fast_rms_sq, 0.0);
    }
}
