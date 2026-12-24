// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust, zero-heap **Punchy Bass Boost** DSP processor with **Low-Band Dynamic Kick Punch**.
//!
//! Architecture:
//! - Splits incoming stereo frames with a phase-aligned 4th-order Linkwitz-Riley (LR4)
//!   crossover (`LP + HP` sums to a flat unity allpass across 20 Hz–20 kHz, default `120–135 Hz`)
//!   so vocals, guitars, and treble pass untouched (`0.0 dB`) with zero comb filtering.
//! - Processes ONLY the low band through:
//!   1. `30 Hz` Butterworth subsonic high-pass (protects desktop 2.1 subwoofer excursion and
//!      removes inaudible mud while preserving deep headphone sub-bass),
//!   2. Restrained sub-bass bell (`50–68 Hz`, `Q = 1.15`, up to `+4.5 dB`) that returns cleanly
//!      to unity before the crossover so sustained notes never boom or smear,
//!   3. **Dual-Envelope Low-Band Kick Transient Shaper** (`8 ms` peak-hold eliminating `60 Hz`
//!      envelope ripple, fast `0.8 ms / 25 ms` vs. slow `70 ms / 220 ms` envelopes, log-domain
//!      onset boost + `80–115 Hz` dynamic chest-thump resonator + fast return & sustain tightening)
//!      so every kick/bass hit snaps loudly ("bup-bup-bup") and immediately pulls back cleanly,
//!   4. Optional parallel low-band harmonic warmth (`300 Hz` LP + DC-blocked) adding punchy weight
//!      without compressing transient peaks or clouding vocals,
//!   5. Optional **Mono Bass** Mid/Side collapse on the low band for centered club-tight imaging,
//!   6. **Zero-Phase Stereo-Linked Low-Band Peak Limiter + Soft-Knee Cap**:
//!      enforces the vocal-priority `low_ceil` strictly without phase-delayed overshoot so
//!      boosted kicks stay clean, stereo image stays locked, and downstream vocals never pump.
//! - Zero heap allocations (`0 B` heap when Off or On), bit-exact bypass when disabled,
//!   64-frame block parameter gliding + per-sample wet crossfade (no zipper/click noise),
//!   and portable anti-denormal + `NaN`/`Inf` protection.

use std::f64::consts::{LN_10, PI, SQRT_2};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::audio::fx_chain::ParamSeqLock;

pub const BASS_FREQ_MIN_HZ: f32 = 50.0;
pub const BASS_FREQ_MAX_HZ: f32 = 180.0;

const BLOCK_FRAMES: u32 = 64;
const PARAM_GLIDE: f32 = 0.10;
const MIX_GLIDE_SECS: f32 = 0.025;
const DENORMAL_GUARD: f64 = 1e-20;
const DB_TO_LN: f64 = LN_10 / 20.0;

/// Built-in Punchy Bass Boost presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BassBoostPreset {
    Off,
    Subtle,
    Punchy,
    Club,
    Basshead,
}

impl BassBoostPreset {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::Subtle,
        Self::Punchy,
        Self::Club,
        Self::Basshead,
    ];

    pub const fn default_config(self) -> BassBoostConfig {
        match self {
            Self::Off => BassBoostConfig {
                enabled: false,
                intensity: 0.0,
                freq_hz: 125.0,
                punch: 0.0,
                warmth: 0.0,
                mono_bass: 0.0,
            },
            Self::Subtle => BassBoostConfig {
                enabled: true,
                intensity: 0.30,
                freq_hz: 120.0,
                punch: 0.35,
                warmth: 0.15,
                mono_bass: 0.50,
            },
            Self::Punchy => BassBoostConfig {
                enabled: true,
                intensity: 0.50,
                freq_hz: 128.0,
                punch: 0.65,
                warmth: 0.25,
                mono_bass: 0.75,
            },
            Self::Club => BassBoostConfig {
                enabled: true,
                intensity: 0.70,
                freq_hz: 132.0,
                punch: 0.80,
                warmth: 0.35,
                mono_bass: 0.90,
            },
            Self::Basshead => BassBoostConfig {
                enabled: true,
                intensity: 0.90,
                freq_hz: 135.0,
                punch: 0.95,
                warmth: 0.45,
                mono_bass: 1.00,
            },
        }
    }
}

/// Persistent user configuration for Punchy Bass Boost.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BassBoostConfig {
    pub enabled: bool,
    /// Sub-bass body & overall bass boost intensity (`0.0..=1.0`).
    pub intensity: f32,
    /// LR4 crossover frequency splitting low vs. untouched vocal/high band (`50..=180 Hz`).
    pub freq_hz: f32,
    /// Dynamic kick transient impact & tail tightness (`0.0..=1.0`).
    pub punch: f32,
    /// Parallel low-band harmonic warmth (`0.0..=1.0`).
    pub warmth: f32,
    /// Low-band stereo collapse toward mono (`0.0..=1.0`).
    pub mono_bass: f32,
}

impl Default for BassBoostConfig {
    fn default() -> Self {
        BassBoostPreset::Off.default_config()
    }
}

impl BassBoostConfig {
    pub fn sanitized(self) -> Self {
        let clamp01 = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let freq = if self.freq_hz.is_finite() {
            self.freq_hz.clamp(BASS_FREQ_MIN_HZ, BASS_FREQ_MAX_HZ)
        } else {
            125.0
        };
        Self {
            enabled: self.enabled,
            intensity: clamp01(self.intensity),
            freq_hz: freq,
            punch: clamp01(self.punch),
            warmth: clamp01(self.warmth),
            mono_bass: clamp01(self.mono_bass),
        }
    }

    pub fn is_effectively_active(&self) -> bool {
        self.enabled
            && (self.intensity > 0.005
                || self.punch > 0.005
                || self.warmth > 0.005
                || self.mono_bass > 0.005)
    }

    pub fn matching_preset(&self) -> Option<BassBoostPreset> {
        if !self.enabled {
            return Some(BassBoostPreset::Off);
        }
        BassBoostPreset::ALL.into_iter().find(|&preset| {
            if preset == BassBoostPreset::Off {
                return false;
            }
            let p = preset.default_config();
            (self.intensity - p.intensity).abs() < 0.02
                && (self.freq_hz - p.freq_hz).abs() < 1.0
                && (self.punch - p.punch).abs() < 0.02
                && (self.warmth - p.warmth).abs() < 0.02
                && (self.mono_bass - p.mono_bass).abs() < 0.02
        })
    }
}

/// Lock-free atomic parameters shared between UI and audio output threads.
///
/// Uses an even/odd seqlock on `version` so preset switches never expose a torn mix of
/// old and new fields to the real-time audio callback.
pub struct BassBoostParams {
    seq: ParamSeqLock,
    enabled: AtomicBool,
    intensity_bits: AtomicU32,
    freq_hz_bits: AtomicU32,
    punch_bits: AtomicU32,
    warmth_bits: AtomicU32,
    mono_bass_bits: AtomicU32,
}

impl Default for BassBoostParams {
    fn default() -> Self {
        let cfg = BassBoostConfig::default();
        Self {
            seq: ParamSeqLock::default(),
            enabled: AtomicBool::new(cfg.enabled),
            intensity_bits: AtomicU32::new(cfg.intensity.to_bits()),
            freq_hz_bits: AtomicU32::new(cfg.freq_hz.to_bits()),
            punch_bits: AtomicU32::new(cfg.punch.to_bits()),
            warmth_bits: AtomicU32::new(cfg.warmth.to_bits()),
            mono_bass_bits: AtomicU32::new(cfg.mono_bass.to_bits()),
        }
    }
}

impl BassBoostParams {
    pub fn set(&self, cfg: &BassBoostConfig) {
        let c = cfg.sanitized();
        self.seq.write(|| {
            self.enabled.store(c.enabled, Ordering::Relaxed);
            self.intensity_bits
                .store(c.intensity.to_bits(), Ordering::Relaxed);
            self.freq_hz_bits
                .store(c.freq_hz.to_bits(), Ordering::Relaxed);
            self.punch_bits.store(c.punch.to_bits(), Ordering::Relaxed);
            self.warmth_bits
                .store(c.warmth.to_bits(), Ordering::Relaxed);
            self.mono_bass_bits
                .store(c.mono_bass.to_bits(), Ordering::Relaxed);
        });
    }

    pub fn set_disabled(&self) {
        self.seq.write(|| {
            self.enabled.store(false, Ordering::Relaxed);
        });
    }

    #[inline]
    pub fn version(&self) -> u32 {
        self.seq.version()
    }

    #[inline]
    fn load_fields_relaxed(&self) -> BassBoostConfig {
        BassBoostConfig {
            enabled: self.enabled.load(Ordering::Relaxed),
            intensity: f32::from_bits(self.intensity_bits.load(Ordering::Relaxed)),
            freq_hz: f32::from_bits(self.freq_hz_bits.load(Ordering::Relaxed)),
            punch: f32::from_bits(self.punch_bits.load(Ordering::Relaxed)),
            warmth: f32::from_bits(self.warmth_bits.load(Ordering::Relaxed)),
            mono_bass: f32::from_bits(self.mono_bass_bits.load(Ordering::Relaxed)),
        }
        .sanitized()
    }

    /// Lock-free wait-free bounded seqlock read for the real-time audio callback.
    #[inline]
    fn try_read_snapshot(&self) -> Option<(u32, BassBoostConfig)> {
        self.seq.try_read(|| self.load_fields_relaxed())
    }

    /// Wait-free RT-safe activity check returning `None` if a UI write is in progress.
    #[inline]
    pub(crate) fn try_is_active(&self) -> Option<bool> {
        self.try_read_snapshot()
            .map(|(_, cfg)| cfg.is_effectively_active())
    }

    pub fn is_active(&self) -> bool {
        self.read_snapshot().1.is_effectively_active()
    }

    fn read_snapshot(&self) -> (u32, BassBoostConfig) {
        self.seq.read_consistent(|| self.load_fields_relaxed())
    }
}

#[derive(Clone, Copy)]
struct BiquadCoefs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

const IDENTITY: BiquadCoefs = BiquadCoefs {
    b0: 1.0,
    b1: 0.0,
    b2: 0.0,
    a1: 0.0,
    a2: 0.0,
};

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    fn process(&mut self, x: f64, c: &BiquadCoefs) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    #[inline]
    fn flush_denormals(&mut self) {
        if self.z1.abs() < DENORMAL_GUARD {
            self.z1 = 0.0;
        }
        if self.z2.abs() < DENORMAL_GUARD {
            self.z2 = 0.0;
        }
    }
}

fn design_lowpass(freq_hz: f64, q: f64, rate: f64) -> BiquadCoefs {
    let fc = freq_hz.clamp(20.0, rate * 0.25);
    let w0 = 2.0 * PI * fc / rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b1 = 1.0 - cos;
    BiquadCoefs {
        b0: (b1 * 0.5) / a0,
        b1: b1 / a0,
        b2: (b1 * 0.5) / a0,
        a1: (-2.0 * cos) / a0,
        a2: (1.0 - alpha) / a0,
    }
}

fn design_highpass(freq_hz: f64, q: f64, rate: f64) -> BiquadCoefs {
    let fc = freq_hz.clamp(15.0, rate * 0.25);
    let w0 = 2.0 * PI * fc / rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b0 = (1.0 + cos) * 0.5;
    BiquadCoefs {
        b0: b0 / a0,
        b1: -(1.0 + cos) / a0,
        b2: b0 / a0,
        a1: (-2.0 * cos) / a0,
        a2: (1.0 - alpha) / a0,
    }
}

fn design_peaking(freq_hz: f64, q: f64, gain_db: f64, rate: f64) -> BiquadCoefs {
    if gain_db.abs() < 0.005 {
        return IDENTITY;
    }
    let fc = freq_hz.clamp(20.0, rate * 0.40);
    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * fc / rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q);
    let a0 = 1.0 + alpha / a;
    BiquadCoefs {
        b0: (1.0 + alpha * a) / a0,
        b1: (-2.0 * cos) / a0,
        b2: (1.0 - alpha * a) / a0,
        a1: (-2.0 * cos) / a0,
        a2: (1.0 - alpha / a) / a0,
    }
}

/// Constant-0-dB-peak 2nd-order bandpass isolating the `72–118 Hz` kick chest-thump zone.
fn design_bandpass_peak(freq_hz: f64, q: f64, rate: f64) -> BiquadCoefs {
    let fc = freq_hz.clamp(35.0, rate * 0.25);
    let w0 = 2.0 * PI * fc / rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q);
    let a0 = 1.0 + alpha;
    BiquadCoefs {
        b0: alpha / a0,
        b1: 0.0,
        b2: -alpha / a0,
        a1: (-2.0 * cos) / a0,
        a2: (1.0 - alpha) / a0,
    }
}

#[inline]
fn one_pole_coeff(time_secs: f64, rate: f64) -> f64 {
    (1.0 - (-1.0 / (time_secs * rate).max(1.0)).exp()).clamp(1e-6, 1.0)
}

#[derive(Clone, Copy, Default)]
struct ChannelState {
    lp1: BiquadState,
    lp2: BiquadState,
    hp1: BiquadState,
    hp2: BiquadState,
    subsonic: BiquadState,
    sub_peak: BiquadState,
    kick_bp: BiquadState,
    warmth_lp: BiquadState,
    warmth_dc_x: f64,
    warmth_dc_y: f64,
}

impl ChannelState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn flush_denormals(&mut self) {
        self.lp1.flush_denormals();
        self.lp2.flush_denormals();
        self.hp1.flush_denormals();
        self.hp2.flush_denormals();
        self.subsonic.flush_denormals();
        self.sub_peak.flush_denormals();
        self.kick_bp.flush_denormals();
        self.warmth_lp.flush_denormals();
        if self.warmth_dc_x.abs() < DENORMAL_GUARD {
            self.warmth_dc_x = 0.0;
        }
        if self.warmth_dc_y.abs() < DENORMAL_GUARD {
            self.warmth_dc_y = 0.0;
        }
    }
}

/// Stereo-linked dual-envelope kick transient detector + vocal-priority headroom tracker.
struct TransientTracker {
    hold_samples: u32,
    hold_counter: u32,
    peak_held: f64,
    fast_env: f64,
    slow_env: f64,
    dyn_gain: f64,
    atk_amt: f64,
    high_env: f64,
    fast_atk_a: f64,
    fast_rel_a: f64,
    slow_atk_a: f64,
    slow_rel_a: f64,
    gain_atk_a: f64,
    gain_rel_a: f64,
    high_atk_a: f64,
    high_rel_a: f64,
}

impl TransientTracker {
    fn new(rate: f64) -> Self {
        Self {
            // 8 ms peak-hold spans half a 62 Hz cycle, eliminating 60–80 Hz envelope ripple.
            hold_samples: (0.008 * rate).round().max(1.0) as u32,
            hold_counter: 0,
            peak_held: 0.0,
            fast_env: 0.0,
            slow_env: 0.0,
            dyn_gain: 1.0,
            atk_amt: 0.0,
            high_env: 0.0,
            fast_atk_a: one_pole_coeff(0.0008, rate),
            fast_rel_a: one_pole_coeff(0.025, rate),
            slow_atk_a: one_pole_coeff(0.070, rate),
            slow_rel_a: one_pole_coeff(0.220, rate),
            gain_atk_a: one_pole_coeff(0.0010, rate),
            gain_rel_a: one_pole_coeff(0.022, rate),
            high_atk_a: one_pole_coeff(0.0008, rate),
            high_rel_a: one_pole_coeff(0.045, rate),
        }
    }

    fn reset(&mut self) {
        self.hold_counter = 0;
        self.peak_held = 0.0;
        self.fast_env = 0.0;
        self.slow_env = 0.0;
        self.dyn_gain = 1.0;
        self.atk_amt = 0.0;
        self.high_env = 0.0;
    }

    fn flush_denormals(&mut self) {
        for v in [
            &mut self.peak_held,
            &mut self.fast_env,
            &mut self.slow_env,
            &mut self.atk_amt,
            &mut self.high_env,
        ] {
            if v.abs() < DENORMAL_GUARD {
                *v = 0.0;
            }
        }
    }

    /// Updates dual envelopes and returns `(low_dyn_gain, kick_thump_mix, low_clip_ceiling)`.
    #[inline]
    fn step(&mut self, low_peak: f64, high_peak: f64, punch_drive: f64) -> (f64, f64, f64) {
        if low_peak >= self.peak_held {
            self.peak_held = low_peak;
            self.hold_counter = self.hold_samples;
        } else if self.hold_counter > 0 {
            self.hold_counter -= 1;
        } else {
            self.peak_held += self.fast_rel_a * (low_peak - self.peak_held);
        }

        let a_fast = if self.peak_held > self.fast_env {
            self.fast_atk_a
        } else {
            self.fast_rel_a
        };
        self.fast_env += a_fast * (self.peak_held - self.fast_env);

        let a_slow = if self.peak_held > self.slow_env {
            self.slow_atk_a
        } else {
            self.slow_rel_a
        };
        self.slow_env += a_slow * (self.peak_held - self.slow_env);

        const FLOOR: f64 = 0.004;
        let (tgt_gain, tgt_atk) = if self.fast_env > FLOOR && punch_drive > 0.003 {
            let ratio = (self.fast_env / (self.slow_env + FLOOR)).max(0.25);
            let delta_db = 20.0 * ratio.log10();

            // Sharp kick onset (> +1 dB above slow low-band background) snaps upward fast.
            let atk_raw = ((delta_db - 1.0) / 5.5).max(0.0);
            let atk_norm = (atk_raw / (0.65 + 0.35 * atk_raw)).min(1.0);
            let atk_db = atk_norm * punch_drive * 10.5;

            // Once fast_env settles back toward slow_env, tighten lingering sub boom cleanly.
            let sus_norm = if self.slow_env > 0.025 {
                ((0.6 - delta_db) / 3.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let sus_db = -sus_norm * punch_drive * 3.0;

            let tgt_db = (atk_db + sus_db).clamp(-3.2, 10.5);
            ((tgt_db * DB_TO_LN).exp(), atk_norm * punch_drive)
        } else {
            (1.0, 0.0)
        };

        let a_g = if tgt_gain > self.dyn_gain {
            self.gain_atk_a
        } else {
            self.gain_rel_a
        };
        self.dyn_gain += a_g * (tgt_gain - self.dyn_gain);

        let a_a = if tgt_atk > self.atk_amt {
            self.gain_atk_a
        } else {
            self.gain_rel_a
        };
        self.atk_amt += a_a * (tgt_atk - self.atk_amt);

        // Smooth vocal/high-band peak envelope for vocal-priority low-band headroom ceiling.
        let a_h = if high_peak > self.high_env {
            self.high_atk_a
        } else {
            self.high_rel_a
        };
        self.high_env += a_h * (high_peak - self.high_env);
        let low_ceil = (0.94 - self.high_env * 0.45).clamp(0.48, 0.92);

        (self.dyn_gain, self.atk_amt, low_ceil)
    }
}

/// Zero-heap real-time stereo Punchy Bass Boost processor.
pub struct PunchyBassProcessor {
    params: Arc<BassBoostParams>,
    rate: f64,
    seen_ver: u32,
    target: BassBoostConfig,
    cur: BassBoostConfig,
    mix_step: f32,
    wet_mix: f32,
    target_mix: f32,
    lp_coef: BiquadCoefs,
    hp_coef: BiquadCoefs,
    subsonic_coef: BiquadCoefs,
    sub_peak_coef: BiquadCoefs,
    kick_bp_coef: BiquadCoefs,
    warmth_lp_coef: BiquadCoefs,
    low_lim_env: f64,
    low_lim_atk_a: f64,
    low_lim_rel_a: f64,
    dc_r: f64,
    ch: [ChannelState; 2],
    tracker: TransientTracker,
    frame: u32,
    anti_denormal_sign: f64,
    active: bool,
}

impl PunchyBassProcessor {
    pub fn new(params: Arc<BassBoostParams>, sample_rate: u32) -> Self {
        let rate = sample_rate.max(8_000) as f64;
        let (ver, cfg) = params.read_snapshot();
        let on = cfg.is_effectively_active();
        let mix_step = (1.0 / (MIX_GLIDE_SECS * rate as f32)).clamp(1e-5, 0.05);
        let dc_r = 1.0 - (2.0 * PI * 14.0 / rate).clamp(1e-5, 0.05);
        let bw_q = 1.0 / SQRT_2;
        let mut proc = Self {
            params,
            rate,
            seen_ver: ver,
            target: cfg,
            cur: cfg,
            mix_step,
            wet_mix: if on { 1.0 } else { 0.0 },
            target_mix: if on { 1.0 } else { 0.0 },
            lp_coef: IDENTITY,
            hp_coef: IDENTITY,
            subsonic_coef: design_highpass(30.0, bw_q, rate),
            sub_peak_coef: IDENTITY,
            kick_bp_coef: IDENTITY,
            warmth_lp_coef: design_lowpass(300.0, bw_q, rate),
            low_lim_env: 0.0,
            low_lim_atk_a: one_pole_coeff(0.0003, rate),
            low_lim_rel_a: one_pole_coeff(0.035, rate),
            dc_r,
            ch: [ChannelState::default(); 2],
            tracker: TransientTracker::new(rate),
            frame: 0,
            anti_denormal_sign: DENORMAL_GUARD,
            active: on,
        };
        proc.recompute_coefs();
        proc
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn reset(&mut self) {
        self.ch[0].reset();
        self.ch[1].reset();
        self.tracker.reset();
        self.low_lim_env = 0.0;
        self.frame = 0;
    }

    fn recompute_coefs(&mut self) {
        let bw_q = 1.0 / SQRT_2;
        let fc = self.cur.freq_hz as f64;
        self.lp_coef = design_lowpass(fc, bw_q, self.rate);
        self.hp_coef = design_highpass(fc, bw_q, self.rate);

        // Restrained sub-bass bell returning to unity before crossover (prevents 2.1 boom).
        let sub_db = self.cur.intensity as f64 * 4.5;
        let sub_fc = (fc * 0.50).clamp(48.0, 68.0);
        self.sub_peak_coef = design_peaking(sub_fc, 1.15, sub_db, self.rate);

        // Dynamic chest-thump resonator centered inside the low band (`72–118 Hz`).
        let kick_fc = (fc * 0.80).clamp(72.0, 118.0);
        self.kick_bp_coef = design_bandpass_peak(kick_fc, 1.15, self.rate);
    }

    fn update_block(&mut self) {
        let ver = self.params.version();
        if ver != self.seen_ver {
            if let Some((new_ver, cfg)) = self.params.try_read_snapshot() {
                self.seen_ver = new_ver;
                self.target = cfg;
                let want_on = cfg.is_effectively_active();
                self.target_mix = if want_on { 1.0 } else { 0.0 };
                if want_on && !self.active {
                    // Snap filter frequency before fade-in starts from 0.0 to avoid chirp.
                    self.cur = cfg;
                    self.recompute_coefs();
                    self.ch[0].reset();
                    self.ch[1].reset();
                    self.tracker.reset();
                    self.low_lim_env = 0.0;
                    self.active = true;
                }
            }
        }

        if !self.active {
            return;
        }

        let mut moved = false;
        let mut glide = |cur: &mut f32, target: f32, eps: f32| {
            let d = target - *cur;
            if d.abs() > eps {
                *cur += d * PARAM_GLIDE;
                moved = true;
            } else if (*cur - target).abs() > 0.0 {
                *cur = target;
                moved = true;
            }
        };

        let prev_i = self.cur.intensity;
        let prev_f = self.cur.freq_hz;
        let prev_p = self.cur.punch;
        glide(&mut self.cur.intensity, self.target.intensity, 0.002);
        glide(&mut self.cur.freq_hz, self.target.freq_hz, 0.15);
        glide(&mut self.cur.punch, self.target.punch, 0.002);
        glide(&mut self.cur.warmth, self.target.warmth, 0.002);
        glide(&mut self.cur.mono_bass, self.target.mono_bass, 0.002);
        if (self.cur.intensity - prev_i).abs() > 1e-5
            || (self.cur.freq_hz - prev_f).abs() > 1e-4
            || (self.cur.punch - prev_p).abs() > 1e-5
        {
            self.recompute_coefs();
        }

        self.ch[0].flush_denormals();
        self.ch[1].flush_denormals();
        self.tracker.flush_denormals();
        if self.low_lim_env < DENORMAL_GUARD {
            self.low_lim_env = 0.0;
        }
        if !moved && self.target_mix <= 0.0 && self.wet_mix <= 0.0 {
            self.active = false;
            self.ch[0].reset();
            self.ch[1].reset();
            self.tracker.reset();
            self.low_lim_env = 0.0;
        }
    }

    /// Parallel low-band harmonic warmth enhancer: preserves transient peak height while adding
    /// band-limited `<= 300 Hz` harmonic body that reads clearly on compact subwoofers.
    #[inline]
    fn shape_warmth(x: f64, warmth: f64, ch: &mut ChannelState, dc_r: f64, lp: &BiquadCoefs) -> f64 {
        if warmth <= 0.002 {
            return x;
        }
        let drive = 1.0 + 1.4 * warmth;
        let asym = 0.14 * warmth;
        let sat = ((x + asym * x * x) * drive).tanh() / drive;
        let harm = sat - x;
        let dc_free = harm - ch.warmth_dc_x + dc_r * ch.warmth_dc_y;
        ch.warmth_dc_x = harm;
        ch.warmth_dc_y = dc_free;
        x + ch.warmth_lp.process(dc_free, lp) * (warmth * 0.55)
    }

    /// Piecewise soft-knee clipper: strictly linear below `0.72 * ceiling`, smooth hyperbolic knee
    /// above, ensuring zero distortion on normal bass while protecting vocal headroom on hot kicks.
    #[inline]
    fn soft_knee_clip(x: f64, ceiling: f64) -> f64 {
        let ax = x.abs();
        let knee = ceiling * 0.72;
        if ax <= knee {
            x
        } else {
            let head = (ceiling - knee).max(0.02);
            let over = ax - knee;
            let y = knee + head * (over / (over + head));
            y.copysign(x)
        }
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        if self.frame.is_multiple_of(BLOCK_FRAMES) {
            self.update_block();
        }
        self.frame = self.frame.wrapping_add(1);

        if !in_l.is_finite() || !in_r.is_finite() {
            self.reset();
            return (0.0, 0.0);
        }
        if !self.active {
            return (in_l, in_r);
        }

        // Smooth wet crossfade per frame for click-free bypass transitions.
        if self.wet_mix < self.target_mix {
            self.wet_mix = (self.wet_mix + self.mix_step).min(self.target_mix);
        } else if self.wet_mix > self.target_mix {
            self.wet_mix = (self.wet_mix - self.mix_step).max(self.target_mix);
        }

        let guard = self.anti_denormal_sign;
        self.anti_denormal_sign = -guard;

        let xl = in_l as f64 + guard;
        let xr = in_r as f64 - guard;

        // 1. LR4 crossover: LP (2x Butterworth) + HP (2x Butterworth) sum to unity allpass.
        let mut low_l = self.ch[0].lp2.process(
            self.ch[0].lp1.process(xl, &self.lp_coef),
            &self.lp_coef,
        );
        let high_l = self.ch[0].hp2.process(
            self.ch[0].hp1.process(xl, &self.hp_coef),
            &self.hp_coef,
        );

        let mut low_r = self.ch[1].lp2.process(
            self.ch[1].lp1.process(xr, &self.lp_coef),
            &self.lp_coef,
        );
        let high_r = self.ch[1].hp2.process(
            self.ch[1].hp1.process(xr, &self.hp_coef),
            &self.hp_coef,
        );

        // 2. Clean 30 Hz subsonic floor before envelope detection.
        low_l = self.ch[0].subsonic.process(low_l, &self.subsonic_coef);
        low_r = self.ch[1].subsonic.process(low_r, &self.subsonic_coef);

        // 3. Stereo-linked dual-envelope kick transient shaper + vocal-priority headroom ceiling.
        let punch_drive =
            self.cur.punch as f64 * (0.55 + 0.45 * self.cur.intensity as f64);
        let (dyn_gain, atk_amt, low_ceil) = self.tracker.step(
            low_l.abs().max(low_r.abs()),
            high_l.abs().max(high_r.abs()),
            punch_drive,
        );

        // 4. Restrained sub-bass body + dynamic transient boost + 80–115 Hz kick-onset thump.
        let kick_l = self.ch[0].kick_bp.process(low_l, &self.kick_bp_coef);
        let kick_r = self.ch[1].kick_bp.process(low_r, &self.kick_bp_coef);
        low_l = self.ch[0].sub_peak.process(low_l, &self.sub_peak_coef) * dyn_gain
            + kick_l * (atk_amt * 1.15);
        low_r = self.ch[1].sub_peak.process(low_r, &self.sub_peak_coef) * dyn_gain
            + kick_r * (atk_amt * 1.15);

        // 5. Optional parallel low-band harmonic warmth.
        let warmth = self.cur.warmth as f64;
        low_l = Self::shape_warmth(low_l, warmth, &mut self.ch[0], self.dc_r, &self.warmth_lp_coef);
        low_r = Self::shape_warmth(low_r, warmth, &mut self.ch[1], self.dc_r, &self.warmth_lp_coef);

        // 6. Optional Mono Bass M/S collapse on low band only (upper stereo field stays wide).
        let mono = self.cur.mono_bass as f64;
        if mono > 0.002 {
            let mid = 0.5 * (low_l + low_r);
            let side = 0.5 * (low_l - low_r) * (1.0 - mono);
            low_l = mid + side;
            low_r = mid - side;
        }

        // 7. Zero-phase stereo-linked low-band peak limiter + direct vocal-priority soft-knee
        //    cap: prevents boosted sub/kick peaks from overshooting `low_ceil` (zero phase-delay
        //    overshoot, zero stereo image drift, and prevents master-limiter vocal pumping).
        let low_peak = low_l.abs().max(low_r.abs());
        let lim_a = if low_peak > self.low_lim_env {
            self.low_lim_atk_a
        } else {
            self.low_lim_rel_a
        };
        self.low_lim_env += lim_a * (low_peak - self.low_lim_env);
        let low_lim_knee = low_ceil * 0.85;
        if self.low_lim_env > low_lim_knee {
            let lim_gain = (low_lim_knee / self.low_lim_env).clamp(0.25, 1.0);
            low_l *= lim_gain;
            low_r *= lim_gain;
        }
        low_l = Self::soft_knee_clip(low_l, low_ceil);
        low_r = Self::soft_knee_clip(low_r, low_ceil);

        let wet_l = (high_l + low_l) as f32;
        let wet_r = (high_r + low_r) as f32;
        if !wet_l.is_finite() || !wet_r.is_finite() {
            self.reset();
            return (0.0, 0.0);
        }

        let m = self.wet_mix;
        if m >= 0.9999 {
            (wet_l, wet_r)
        } else {
            (in_l + (wet_l - in_l) * m, in_r + (wet_r - in_r) * m)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure_tone_gain_db(proc: &mut PunchyBassProcessor, freq_hz: f64, rate: f64) -> f64 {
        let total = rate as usize;
        let mut in_sq = 0.0_f64;
        let mut out_sq = 0.0_f64;
        for k in 0..total {
            let s = (2.0 * PI * freq_hz * k as f64 / rate).sin() as f32 * 0.18;
            let (l, _) = proc.process_stereo(s, s);
            if k > total / 2 {
                in_sq += (s as f64) * (s as f64);
                out_sq += (l as f64) * (l as f64);
            }
        }
        let ratio = (out_sq / in_sq.max(1e-24)).sqrt();
        20.0 * ratio.max(1e-12).log10()
    }

    fn band_rms(buf: &[f64], start: usize, end: usize, coef: &BiquadCoefs) -> f64 {
        let mut b1 = BiquadState::default();
        let mut b2 = BiquadState::default();
        let mut sq = 0.0_f64;
        for (k, &x) in buf.iter().enumerate() {
            let y = b2.process(b1.process(x, coef), coef);
            if k >= start && k < end {
                sq += y * y;
            }
        }
        (sq / (end - start).max(1) as f64).sqrt()
    }

    #[test]
    fn disabled_bypasses_bit_exact_and_sanitizes_nan() {
        let params = Arc::new(BassBoostParams::default());
        let mut proc = PunchyBassProcessor::new(params, 48_000);
        assert!(!proc.is_active());
        let (l, r) = proc.process_stereo(0.375, -0.625);
        assert_eq!(l.to_bits(), 0.375_f32.to_bits());
        assert_eq!(r.to_bits(), (-0.625_f32).to_bits());
        let (nl, nr) = proc.process_stereo(f32::NAN, 0.5);
        assert_eq!(nl.to_bits(), 0.0_f32.to_bits());
        assert_eq!(nr.to_bits(), 0.0_f32.to_bits());
        let (il, ir) = proc.process_stereo(0.25, f32::INFINITY);
        assert_eq!(il.to_bits(), 0.0_f32.to_bits());
        assert_eq!(ir.to_bits(), 0.0_f32.to_bits());
    }

    #[test]
    fn lr4_crossover_sums_flat_across_spectrum_at_44k_and_48k() {
        for &rate in &[44_100.0_f64, 48_000.0_f64] {
            let bw_q = 1.0 / SQRT_2;
            let lp = design_lowpass(128.0, bw_q, rate);
            let hp = design_highpass(128.0, bw_q, rate);
            for &freq in &[40.0, 128.0, 300.0, 1_500.0, 8_000.0] {
                let mut lp1 = BiquadState::default();
                let mut lp2 = BiquadState::default();
                let mut hp1 = BiquadState::default();
                let mut hp2 = BiquadState::default();
                let n = rate as usize;
                let mut in_sq = 0.0_f64;
                let mut out_sq = 0.0_f64;
                for k in 0..n {
                    let x = (2.0 * PI * freq * k as f64 / rate).sin();
                    let l = lp2.process(lp1.process(x, &lp), &lp);
                    let h = hp2.process(hp1.process(x, &hp), &hp);
                    if k > n / 2 {
                        let y = l + h;
                        in_sq += x * x;
                        out_sq += y * y;
                    }
                }
                let rms_gain = (out_sq / in_sq.max(1e-24)).sqrt();
                assert!(
                    (rms_gain - 1.0).abs() < 0.005,
                    "LR4 unity sum drifted at {freq}Hz / {rate}Hz: rms_gain={rms_gain}"
                );
            }
        }
    }

    #[test]
    fn punchy_preset_boosts_bass_cleanly_while_keeping_vocal_range_transparent() {
        let params = Arc::new(BassBoostParams::default());
        params.set(&BassBoostPreset::Punchy.default_config());
        let mut proc = PunchyBassProcessor::new(params, 48_000);

        let bass_db = measure_tone_gain_db(&mut proc, 64.0, 48_000.0);
        proc.reset();
        let vocal_1k = measure_tone_gain_db(&mut proc, 1_000.0, 48_000.0);
        proc.reset();
        let vocal_4k = measure_tone_gain_db(&mut proc, 4_000.0, 48_000.0);

        assert!(
            bass_db > 1.2 && bass_db < 4.5,
            "steady sub-bass must stay tight and non-boomy, got {bass_db:.2} dB"
        );
        assert!(
            vocal_1k.abs() < 0.25,
            "1 kHz vocal band must stay transparent, got {vocal_1k:.2} dB"
        );
        assert!(
            vocal_4k.abs() < 0.25,
            "4 kHz clarity band must stay transparent, got {vocal_4k:.2} dB"
        );
    }

    #[test]
    fn dynamic_kick_transient_punches_hard_and_recovers_fast_without_vocal_pumping() {
        let rate = 48_000.0_f64;
        let n = (rate * 2.0) as usize;
        let mut sig = Vec::with_capacity(n);
        for k in 0..n {
            let t = k as f64 / rate;
            let bt = t % 0.5;
            let kick_env = (-bt / 0.042).exp() * (1.0 - (-bt / 0.0015).exp());
            let kick = 0.36
                * kick_env
                * (2.0 * PI * (55.0 * bt + 75.0 * 0.018 * (1.0 - (-bt / 0.018).exp()))).sin();
            let sub_sus = 0.12 * (2.0 * PI * 55.0 * t).sin();
            let vocal = 0.35 * (2.0 * PI * 1_000.0 * t).sin();
            sig.push(kick + sub_sus + vocal);
        }

        let bw_q = 1.0 / SQRT_2;
        let low_probe = design_lowpass(220.0, bw_q, rate);
        let high_probe = design_highpass(400.0, bw_q, rate);
        let k0 = 48_000usize;
        let k1 = k0 + 1_920; // 0..40 ms kick hit window
        let t0 = k0 + 7_200; // 150..300 ms sustained tail window
        let t1 = k0 + 14_400;

        let dry_kick = band_rms(&sig, k0, k1, &low_probe);
        let dry_tail = band_rms(&sig, t0, t1, &low_probe);
        let dry_vocal = band_rms(&sig, k0, k1, &high_probe);

        for &(preset, min_kick_db, min_contrast_db) in &[
            (BassBoostPreset::Punchy, 3.5_f64, 3.0_f64),
            (BassBoostPreset::Basshead, 6.0_f64, 5.5_f64),
        ] {
            let params = Arc::new(BassBoostParams::default());
            params.set(&preset.default_config());
            let mut proc = PunchyBassProcessor::new(params, 48_000);

            let wet: Vec<f64> = sig
                .iter()
                .map(|&x| proc.process_stereo(x as f32, x as f32).0 as f64)
                .collect();

            let wet_kick = band_rms(&wet, k0, k1, &low_probe);
            let wet_tail = band_rms(&wet, t0, t1, &low_probe);
            let wet_vocal_hit = band_rms(&wet, k0, k1, &high_probe);
            let wet_vocal_tail = band_rms(&wet, t0, t1, &high_probe);

            let kick_db = 20.0 * (wet_kick / dry_kick).log10();
            let tail_db = 20.0 * (wet_tail / dry_tail).log10();
            let contrast_db = kick_db - tail_db;
            let vocal_shift_db = 20.0 * (wet_vocal_hit / dry_vocal).log10();
            let vocal_pump_db = 20.0 * (wet_vocal_hit / wet_vocal_tail).log10();

            assert!(
                kick_db >= min_kick_db,
                "{preset:?} expected strong kick hit >= {min_kick_db} dB, got {kick_db:.2} dB"
            );
            assert!(
                contrast_db >= min_contrast_db,
                "{preset:?} expected fast kick-vs-tail contrast >= {min_contrast_db} dB (anti-boom), got {contrast_db:.2} dB (tail={tail_db:.2} dB)"
            );
            assert!(
                vocal_shift_db.abs() < 0.2 && vocal_pump_db.abs() < 0.2,
                "{preset:?} vocal must remain untouched without pumping: shift={vocal_shift_db:.2} dB, pump={vocal_pump_db:.2} dB"
            );
        }
    }

    #[test]
    fn mono_bass_collapses_low_side_but_preserves_high_stereo_width() {
        let params = Arc::new(BassBoostParams::default());
        params.set(&BassBoostConfig {
            enabled: true,
            intensity: 0.4,
            freq_hz: 120.0,
            punch: 0.2,
            warmth: 0.0,
            mono_bass: 1.0,
        });
        let mut proc = PunchyBassProcessor::new(params, 48_000);

        // Pure anti-phase 50 Hz (Side only) -> should collapse strongly toward 0.
        let mut low_side_peak = 0.0_f32;
        for k in 0..48_000 {
            let s = (2.0 * PI * 50.0 * k as f64 / 48_000.0).sin() as f32 * 0.25;
            let (l, r) = proc.process_stereo(s, -s);
            if k > 24_000 {
                low_side_peak = low_side_peak.max((l - r).abs() * 0.5);
            }
        }
        assert!(
            low_side_peak < 0.05,
            "mono_bass=1.0 should collapse 50 Hz side energy, got {low_side_peak}"
        );

        // Pure anti-phase 2 kHz (Side only) -> must preserve stereo width intact!
        proc.reset();
        let mut high_side_peak = 0.0_f32;
        for k in 0..48_000 {
            let s = (2.0 * PI * 2_000.0 * k as f64 / 48_000.0).sin() as f32 * 0.25;
            let (l, r) = proc.process_stereo(s, -s);
            if k > 24_000 {
                high_side_peak = high_side_peak.max((l - r).abs() * 0.5);
            }
        }
        assert!(
            high_side_peak > 0.22,
            "2 kHz stereo width must remain intact, got {high_side_peak}"
        );
    }

    #[test]
    fn warmth_saturation_stays_finite_dc_free_and_detects_presets() {
        let params = Arc::new(BassBoostParams::default());
        let cfg = BassBoostPreset::Basshead.default_config();
        assert_eq!(cfg.matching_preset(), Some(BassBoostPreset::Basshead));
        assert_eq!(
            BassBoostPreset::Off.default_config().matching_preset(),
            Some(BassBoostPreset::Off)
        );
        params.set(&cfg);
        let mut proc = PunchyBassProcessor::new(params, 48_000);

        let mut sum = 0.0_f64;
        for k in 0..48_000 {
            let s = (2.0 * PI * 60.0 * k as f64 / 48_000.0).sin() as f32 * 0.5;
            let (l, r) = proc.process_stereo(s, s);
            assert!(l.is_finite() && r.is_finite());
            if k > 24_000 {
                sum += l as f64;
            }
        }
        let dc_avg = (sum / 24_000.0).abs();
        assert!(
            dc_avg < 0.01,
            "DC offset after warmth must stay negligible, got {dc_avg}"
        );
    }

    #[test]
    fn disabling_under_continuous_signal_returns_to_bit_exact_bypass() {
        let params = Arc::new(BassBoostParams::default());
        params.set(&BassBoostPreset::Punchy.default_config());
        let mut proc = PunchyBassProcessor::new(params.clone(), 48_000);

        for k in 0..4_800 {
            let s = (2.0 * PI * 75.0 * k as f64 / 48_000.0).sin() as f32 * 0.4;
            let _ = proc.process_stereo(s, s);
        }
        assert!(proc.is_active());

        // Disable while continuous signal keeps flowing: wet ramp finishes in ~25 ms,
        // after which processor must deactivate and return bit-exact bypass.
        params.set_disabled();
        for k in 4_800..12_000 {
            let s = (2.0 * PI * 75.0 * k as f64 / 48_000.0).sin() as f32 * 0.4;
            let _ = proc.process_stereo(s, s);
        }
        assert!(
            !proc.is_active(),
            "bass processor must deactivate after wet fade completes even under continuous input"
        );
        let (l, r) = proc.process_stereo(0.271_828, -0.314_159);
        assert_eq!(l.to_bits(), 0.271_828_f32.to_bits());
        assert_eq!(r.to_bits(), (-0.314_159_f32).to_bits());
    }

    #[test]
    fn all_presets_enforce_low_ceiling_on_hot_mastered_kick_without_overshoot() {
        let rate = 48_000.0_f64;
        let n = rate as usize;
        // Case A: pure hot 60 Hz kick transient (high band silent -> low_ceil == 0.92).
        let mut kick_only = Vec::with_capacity(n);
        // Case B: mastered 0.98-peak SoundCloud-like track (hot kick + sub + 1 kHz vocal).
        let mut hot_mix = Vec::with_capacity(n);
        for k in 0..n {
            let t = k as f64 / rate;
            let bt = t % 0.5;
            let kick_env = (-bt / 0.042).exp() * (1.0 - (-bt / 0.0015).exp());
            let kick = 0.85
                * kick_env
                * (2.0 * PI * (55.0 * bt + 75.0 * 0.018 * (1.0 - (-bt / 0.018).exp()))).sin();
            kick_only.push(kick as f32);

            let sub = 0.28 * (2.0 * PI * 55.0 * t).sin();
            let vocal = 0.42 * (2.0 * PI * 1_000.0 * t).sin();
            let raw = (0.55 * kick_env * (2.0 * PI * 60.0 * bt).sin() + sub + vocal)
                .clamp(-0.98, 0.98);
            hot_mix.push(raw as f32);
        }

        for preset in [
            BassBoostPreset::Subtle,
            BassBoostPreset::Punchy,
            BassBoostPreset::Club,
            BassBoostPreset::Basshead,
        ] {
            let params = Arc::new(BassBoostParams::default());
            params.set(&preset.default_config());
            let mut proc = PunchyBassProcessor::new(params, 48_000);

            let kick_peak = kick_only.iter().fold(0.0_f32, |acc, &x| {
                let (l, r) = proc.process_stereo(x, x);
                assert!(l.is_finite() && r.is_finite());
                acc.max(l.abs()).max(r.abs())
            });
            assert!(
                kick_peak <= 0.93,
                "{preset:?} low-band ceiling overshot on hot kick: peak={kick_peak:.4}"
            );

            proc.reset();
            let mix_peak = hot_mix.iter().fold(0.0_f32, |acc, &x| {
                let (l, r) = proc.process_stereo(x, x);
                assert!(l.is_finite() && r.is_finite());
                acc.max(l.abs()).max(r.abs())
            });
            assert!(
                mix_peak <= 1.12,
                "{preset:?} mastered mix peak overshot due to low-band blowout: peak={mix_peak:.4}"
            );
        }
    }

    #[test]
    fn bass_boost_params_read_snapshot_never_observes_torn_preset() {
        let params = Arc::new(BassBoostParams::default());
        let a = BassBoostPreset::Subtle.default_config().sanitized();
        let b = BassBoostPreset::Basshead.default_config().sanitized();
        params.set(&a);

        let writer_params = Arc::clone(&params);
        let done = Arc::new(AtomicBool::new(false));
        let done_w = Arc::clone(&done);
        let handle = std::thread::spawn(move || {
            for i in 0usize..4_000 {
                writer_params.set(if i.is_multiple_of(2) { &b } else { &a });
            }
            done_w.store(true, Ordering::Release);
        });

        let mut reads = 0usize;
        while !done.load(Ordering::Acquire) || reads < 200 {
            let (_, snap) = params.read_snapshot();
            assert!(
                snap == a || snap == b,
                "observed torn BassBoostConfig snapshot: {snap:?}"
            );
            reads += 1;
        }
        handle.join().expect("writer thread panicked");
    }
}
