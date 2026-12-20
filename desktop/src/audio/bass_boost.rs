// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust, zero-heap **Punchy Bass Boost** DSP processor.
//!
//! Architecture:
//! - Splits incoming stereo frames with a phase-aligned 4th-order Linkwitz-Riley (LR4)
//!   crossover (`LP + HP` sums to a flat unity allpass across 20 Hz–20 kHz) so vocals,
//!   guitars, and treble pass untouched with zero comb filtering.
//! - Processes ONLY the low band through:
//!   1. 24 Hz Butterworth subsonic high-pass (removes inaudible rumble that wastes headroom),
//!   2. Sub-bass shelf/peak boost (`0.65 × freq_hz`, up to `+10 dB`),
//!   3. Kick punch resonant bell (`1.18 × freq_hz`, tight `Q = 1.45` transient impact),
//!   4. Optional harmonic warmth soft-saturation followed by a 360 Hz low-pass filter so
//!      even/odd harmonics add perceived weight on small speakers without spilling buzz
//!      into the vocal midrange,
//!   5. Optional **Mono Bass** Mid/Side collapse on the low band for club-tight imaging.
//! - Zero heap allocations (`0 B` heap when Off or On), bit-exact bypass when disabled,
//!   64-frame block parameter gliding + per-sample wet crossfade (no zipper/click noise),
//!   and portable anti-denormal + `NaN`/`Inf` protection.

use std::f64::consts::{PI, SQRT_2};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub const BASS_FREQ_MIN_HZ: f32 = 50.0;
pub const BASS_FREQ_MAX_HZ: f32 = 160.0;

const BLOCK_FRAMES: u32 = 64;
const PARAM_GLIDE: f32 = 0.10;
const MIX_GLIDE_SECS: f32 = 0.025;
const DENORMAL_GUARD: f64 = 1e-20;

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
                freq_hz: 95.0,
                punch: 0.0,
                warmth: 0.0,
                mono_bass: 0.0,
            },
            Self::Subtle => BassBoostConfig {
                enabled: true,
                intensity: 0.30,
                freq_hz: 90.0,
                punch: 0.25,
                warmth: 0.15,
                mono_bass: 0.50,
            },
            Self::Punchy => BassBoostConfig {
                enabled: true,
                intensity: 0.55,
                freq_hz: 100.0,
                punch: 0.60,
                warmth: 0.30,
                mono_bass: 0.75,
            },
            Self::Club => BassBoostConfig {
                enabled: true,
                intensity: 0.75,
                freq_hz: 85.0,
                punch: 0.70,
                warmth: 0.45,
                mono_bass: 0.90,
            },
            Self::Basshead => BassBoostConfig {
                enabled: true,
                intensity: 0.95,
                freq_hz: 80.0,
                punch: 0.80,
                warmth: 0.60,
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
    /// Sub-bass & overall bass boost intensity (`0.0..=1.0`).
    pub intensity: f32,
    /// LR4 crossover frequency splitting low vs. untouched vocal/high band (`50..=160 Hz`).
    pub freq_hz: f32,
    /// Tight kick-drum punch resonance around `1.18 × freq_hz` (`0.0..=1.0`).
    pub punch: f32,
    /// Soft harmonic saturation warmth strictly on the low band (`0.0..=1.0`).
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
            95.0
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
pub struct BassBoostParams {
    enabled: AtomicBool,
    intensity_bits: AtomicU32,
    freq_hz_bits: AtomicU32,
    punch_bits: AtomicU32,
    warmth_bits: AtomicU32,
    mono_bass_bits: AtomicU32,
    version: AtomicU32,
}

impl Default for BassBoostParams {
    fn default() -> Self {
        let cfg = BassBoostConfig::default();
        Self {
            enabled: AtomicBool::new(cfg.enabled),
            intensity_bits: AtomicU32::new(cfg.intensity.to_bits()),
            freq_hz_bits: AtomicU32::new(cfg.freq_hz.to_bits()),
            punch_bits: AtomicU32::new(cfg.punch.to_bits()),
            warmth_bits: AtomicU32::new(cfg.warmth.to_bits()),
            mono_bass_bits: AtomicU32::new(cfg.mono_bass.to_bits()),
            version: AtomicU32::new(0),
        }
    }
}

impl BassBoostParams {
    pub fn set(&self, cfg: &BassBoostConfig) {
        let c = cfg.sanitized();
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
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn set_disabled(&self) {
        self.enabled.store(false, Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Release);
    }

    #[inline]
    pub fn version(&self) -> u32 {
        self.version.load(Ordering::Acquire)
    }

    pub fn is_active(&self) -> bool {
        if !self.enabled.load(Ordering::Relaxed) {
            return false;
        }
        let intensity = f32::from_bits(self.intensity_bits.load(Ordering::Relaxed));
        let punch = f32::from_bits(self.punch_bits.load(Ordering::Relaxed));
        let warmth = f32::from_bits(self.warmth_bits.load(Ordering::Relaxed));
        let mono_bass = f32::from_bits(self.mono_bass_bits.load(Ordering::Relaxed));
        intensity > 0.005 || punch > 0.005 || warmth > 0.005 || mono_bass > 0.005
    }

    fn read_snapshot(&self) -> (u32, BassBoostConfig) {
        let ver = self.version.load(Ordering::Acquire);
        let cfg = BassBoostConfig {
            enabled: self.enabled.load(Ordering::Relaxed),
            intensity: f32::from_bits(self.intensity_bits.load(Ordering::Relaxed)),
            freq_hz: f32::from_bits(self.freq_hz_bits.load(Ordering::Relaxed)),
            punch: f32::from_bits(self.punch_bits.load(Ordering::Relaxed)),
            warmth: f32::from_bits(self.warmth_bits.load(Ordering::Relaxed)),
            mono_bass: f32::from_bits(self.mono_bass_bits.load(Ordering::Relaxed)),
        }
        .sanitized();
        (ver, cfg)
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

#[derive(Clone, Copy, Default)]
struct ChannelState {
    lp1: BiquadState,
    lp2: BiquadState,
    hp1: BiquadState,
    hp2: BiquadState,
    subsonic: BiquadState,
    sub_peak: BiquadState,
    kick_peak: BiquadState,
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
        self.kick_peak.flush_denormals();
        self.warmth_lp.flush_denormals();
        if self.warmth_dc_x.abs() < DENORMAL_GUARD {
            self.warmth_dc_x = 0.0;
        }
        if self.warmth_dc_y.abs() < DENORMAL_GUARD {
            self.warmth_dc_y = 0.0;
        }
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
    kick_peak_coef: BiquadCoefs,
    warmth_lp_coef: BiquadCoefs,
    dc_r: f64,
    ch: [ChannelState; 2],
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
            subsonic_coef: design_highpass(24.0, 1.0 / SQRT_2, rate),
            sub_peak_coef: IDENTITY,
            kick_peak_coef: IDENTITY,
            warmth_lp_coef: design_lowpass(360.0, 1.0 / SQRT_2, rate),
            dc_r,
            ch: [ChannelState::default(); 2],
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
        self.frame = 0;
    }

    fn recompute_coefs(&mut self) {
        let bw_q = 1.0 / SQRT_2;
        let fc = self.cur.freq_hz as f64;
        self.lp_coef = design_lowpass(fc, bw_q, self.rate);
        self.hp_coef = design_highpass(fc, bw_q, self.rate);

        // Sub-bass body centered below crossover (~0.65 * fc, up to +9.5 dB).
        let sub_db = self.cur.intensity as f64 * 9.5;
        let sub_fc = (fc * 0.65).clamp(32.0, 110.0);
        self.sub_peak_coef = design_peaking(sub_fc, 0.85, sub_db, self.rate);

        // Tight kick-drum punch centered at crossover (`fc`, Q = 1.45, up to +5.5 dB).
        let kick_db = self.cur.punch as f64 * (0.45 + 0.55 * self.cur.intensity as f64) * 5.5;
        let kick_fc = fc.clamp(50.0, 160.0);
        self.kick_peak_coef = design_peaking(kick_fc, 1.45, kick_db, self.rate);
    }

    fn update_block(&mut self) {
        let ver = self.params.version();
        if ver != self.seen_ver {
            let (new_ver, cfg) = self.params.read_snapshot();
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
                self.active = true;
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
        if !moved && self.target_mix <= 0.0 && self.wet_mix <= 0.0 {
            self.active = false;
            self.ch[0].reset();
            self.ch[1].reset();
        }
    }

    #[inline]
    fn shape_warmth(x: f64, warmth: f64, ch: &mut ChannelState, dc_r: f64, lp: &BiquadCoefs) -> f64 {
        if warmth <= 0.002 {
            return x;
        }
        // Subtle 2nd + 3rd harmonic warmth strictly on the low band, then DC-blocked and
        // low-passed at 360 Hz so overtones never cloud vocals or upper mids.
        let drive = 1.0 + warmth * 2.4;
        let asym = 0.08 * warmth;
        let driven = (x + asym * x * x) * drive;
        let norm = drive.tanh().max(1e-6);
        let sat = driven.tanh() / norm;
        let dc_free = sat - ch.warmth_dc_x + dc_r * ch.warmth_dc_y;
        ch.warmth_dc_x = sat;
        ch.warmth_dc_y = dc_free;
        let filtered = ch.warmth_lp.process(dc_free, lp);
        // Blend shaped harmonic body cleanly with fundamental low band.
        x + (filtered - x) * (warmth * 0.72)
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

        // LR4 crossover: LP (2x Butterworth) + HP (2x Butterworth) sum to unity allpass.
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

        // Clean subsonic floor + sub-bass boost + tight kick punch strictly on low band.
        low_l = self.ch[0].subsonic.process(low_l, &self.subsonic_coef);
        low_l = self.ch[0].sub_peak.process(low_l, &self.sub_peak_coef);
        low_l = self.ch[0].kick_peak.process(low_l, &self.kick_peak_coef);

        low_r = self.ch[1].subsonic.process(low_r, &self.subsonic_coef);
        low_r = self.ch[1].sub_peak.process(low_r, &self.sub_peak_coef);
        low_r = self.ch[1].kick_peak.process(low_r, &self.kick_peak_coef);

        let warmth = self.cur.warmth as f64;
        low_l = Self::shape_warmth(low_l, warmth, &mut self.ch[0], self.dc_r, &self.warmth_lp_coef);
        low_r = Self::shape_warmth(low_r, warmth, &mut self.ch[1], self.dc_r, &self.warmth_lp_coef);

        // Optional Mono Bass M/S collapse on low band only (upper stereo field stays wide).
        let mono = self.cur.mono_bass as f64;
        if mono > 0.002 {
            let mid = 0.5 * (low_l + low_r);
            let side = 0.5 * (low_l - low_r) * (1.0 - mono);
            low_l = mid + side;
            low_r = mid - side;
        }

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
            let s = (2.0 * PI * freq_hz * k as f64 / rate).sin() as f32 * 0.20;
            let (l, _) = proc.process_stereo(s, s);
            if k > total / 2 {
                in_sq += (s as f64) * (s as f64);
                out_sq += (l as f64) * (l as f64);
            }
        }
        let ratio = (out_sq / in_sq.max(1e-24)).sqrt();
        20.0 * ratio.max(1e-12).log10()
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
            let lp = design_lowpass(100.0, bw_q, rate);
            let hp = design_highpass(100.0, bw_q, rate);
            for &freq in &[40.0, 100.0, 300.0, 1_500.0, 8_000.0] {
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
    fn punchy_preset_boosts_bass_while_keeping_vocal_range_transparent() {
        let params = Arc::new(BassBoostParams::default());
        params.set(&BassBoostPreset::Punchy.default_config());
        let mut proc = PunchyBassProcessor::new(params, 48_000);

        let bass_db = measure_tone_gain_db(&mut proc, 68.0, 48_000.0);
        proc.reset();
        let vocal_1k = measure_tone_gain_db(&mut proc, 1_000.0, 48_000.0);
        proc.reset();
        let vocal_4k = measure_tone_gain_db(&mut proc, 4_000.0, 48_000.0);

        assert!(bass_db > 3.5, "expected clear sub-bass boost, got {bass_db:.2} dB");
        assert!(
            vocal_1k.abs() < 0.5,
            "1 kHz vocal band must stay transparent, got {vocal_1k:.2} dB"
        );
        assert!(
            vocal_4k.abs() < 0.5,
            "4 kHz clarity band must stay transparent, got {vocal_4k:.2} dB"
        );
    }

    #[test]
    fn mono_bass_collapses_low_side_but_preserves_high_stereo_width() {
        let params = Arc::new(BassBoostParams::default());
        params.set(&BassBoostConfig {
            enabled: true,
            intensity: 0.4,
            freq_hz: 100.0,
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
        assert!(dc_avg < 0.01, "DC offset after warmth must stay negligible, got {dc_avg}");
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

        // Disable while continuous signal keeps flowing: wet ramp finishes in ~15 ms,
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
}
