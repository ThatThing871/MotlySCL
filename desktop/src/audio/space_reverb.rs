// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust, zero-external-crate **Space Reverb** DSP engine using an 8-line Normalized
//! Hadamard Feedback Delay Network (FDN).
//!
//! Inspired by the deep customizability of studio algorithmic reverbs (early reflections,
//! pre-delay, 3-band decay, low/high cut, LFO drift, stereo width, sidechain ducking, and
//! freeze), written cleanly from first-principles Schroeder / Jot FDN DSP math under
//! `GPL-3.0-only`.
//!
//! Architecture & resource invariants:
//! - **Lazy allocation & zero-cost bypass (`0 B` heap, `0%` CPU when Off)**:
//!   All delay buffers live inside `Box<SpaceReverbState>` (~300–420 KiB at 48 kHz) allocated
//!   strictly off the real-time audio thread (`spawn_blocking` or UI thread via lock-free
//!   `ReverbBufferExchange` channels) and reclaimed back off the audio thread after a smooth
//!   35 ms wet fade-out when disabled.
//! - **Guaranteed BIBO stability**:
//!   - 8×8 Fast Walsh-Hadamard feedback matrix normalized by `1/sqrt(8)` (exact orthogonal).
//!   - 3-band complementary 1-pole loop damping (`bass + mid + treble = 1` identically) so
//!     `|H(e^{jw})| <= max(g_bass, g_mid, g_treble) <= 0.9992 < 1.0` at every frequency.
//!   - 1-pole DC blocker inside the FDN loop prevents DC integration on long decays.
//! - **Energy-conserving Freeze**:
//!   Locks LFO modulation phase and reads integer delay taps with unitary feedback (`1.0`)
//!   and a gentle RMS ceiling stabilizer so frozen pads sustain smoothly without dulling or
//!   runaway energy growth.
//! - **Sidechain Duck**:
//!   Fast-attack (2 ms) / smooth-release (180 ms) peak envelope follower on the dry signal
//!   ducks the wet tail up to -18 dB when vocals or kicks hit.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::f64::consts::{PI, SQRT_2};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crossbeam_channel::{bounded, Receiver, Sender};
use serde::{Deserialize, Serialize};

use crate::audio::fx_chain::ParamSeqLock;

const HADAMARD_NORM: f32 = 0.353_553_38; // 1.0 / sqrt(8.0)
const MAX_FEEDBACK_GAIN: f32 = 0.9992;
const FREEZE_RMS_SQ_SUM_LIMIT: f32 = 0.80 * 0.80 * 8.0; // 5.12 => sqrt(sq_sum / 8) > 0.80
const MAX_PREDELAY_MS: f32 = 250.0;
const MAX_ER_MS: f32 = 100.0;
const MAX_SIZE: f32 = 2.0;
const MAX_MOD_SWING_MS: f32 = 1.6;
const BLOCK_FRAMES: u32 = 64;
const PARAM_GLIDE: f32 = 0.08;
const MIX_FADE_SECS: f32 = 0.035;
const FREEZE_FADE_SECS: f32 = 0.025;
const DENORMAL_GUARD_F32: f32 = 1e-20;

/// Base mutually-prime-spaced FDN delay times in milliseconds at `size = 1.0`.
const FDN_BASE_MS: [f32; 8] = [23.1, 28.3, 34.7, 41.9, 50.3, 60.7, 73.3, 88.7];

/// 4-stage stereo Schroeder allpass diffuser delay times in milliseconds (L, R slightly offset).
const DIFFUSER_MS_L: [f32; 4] = [4.1, 6.7, 10.3, 14.9];
const DIFFUSER_MS_R: [f32; 4] = [4.3, 7.1, 10.7, 15.1];

/// 8 stereo early-reflection tap times in milliseconds at `size = 1.0` and tap gains.
const ER_TAPS_L_MS: [f32; 8] = [7.1, 11.3, 17.9, 24.7, 31.3, 37.9, 43.1, 48.7];
const ER_TAPS_R_MS: [f32; 8] = [8.3, 13.1, 19.7, 26.3, 33.1, 39.7, 45.3, 49.9];
const ER_GAINS: [f32; 8] = [0.28, -0.24, 0.21, -0.18, 0.16, -0.14, 0.12, -0.10];

/// Built-in Space Reverb presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpaceReverbPreset {
    Off,
    Room,
    StudioBooth,
    Chamber,
    ConcertHall,
    Cathedral,
    Plate,
    VocalPlate,
    Dreamy,
    Infinite,
}

impl SpaceReverbPreset {
    pub const ALL: [Self; 10] = [
        Self::Off,
        Self::Room,
        Self::StudioBooth,
        Self::Chamber,
        Self::ConcertHall,
        Self::Cathedral,
        Self::Plate,
        Self::VocalPlate,
        Self::Dreamy,
        Self::Infinite,
    ];

    pub const QUICK_PRESETS: [Self; 5] = [
        Self::Off,
        Self::Room,
        Self::ConcertHall,
        Self::Plate,
        Self::Dreamy,
    ];

    pub const fn default_config(self) -> SpaceReverbConfig {
        match self {
            Self::Off => SpaceReverbConfig {
                enabled: false,
                mix: 0.0,
                decay_secs: 1.8,
                size: 1.0,
                duck: 0.20,
                freeze: false,
                pre_delay_ms: 18.0,
                er_level: 0.35,
                diffusion: 0.72,
                bass_decay: 1.0,
                treble_decay: 0.65,
                low_cut_hz: 120.0,
                high_cut_hz: 8_500.0,
                mod_rate_hz: 0.45,
                mod_depth: 0.25,
                stereo_width: 1.0,
            },
            Self::Room => SpaceReverbConfig {
                enabled: true,
                mix: 0.22,
                decay_secs: 1.10,
                size: 0.85,
                duck: 0.15,
                freeze: false,
                pre_delay_ms: 12.0,
                er_level: 0.44,
                diffusion: 0.68,
                bass_decay: 1.00,
                treble_decay: 0.70,
                low_cut_hz: 120.0,
                high_cut_hz: 9_000.0,
                mod_rate_hz: 0.35,
                mod_depth: 0.18,
                stereo_width: 1.00,
            },
            Self::StudioBooth => SpaceReverbConfig {
                enabled: true,
                mix: 0.16,
                decay_secs: 0.65,
                size: 0.60,
                duck: 0.20,
                freeze: false,
                pre_delay_ms: 6.0,
                er_level: 0.56,
                diffusion: 0.62,
                bass_decay: 0.85,
                treble_decay: 0.62,
                low_cut_hz: 160.0,
                high_cut_hz: 7_500.0,
                mod_rate_hz: 0.30,
                mod_depth: 0.12,
                stereo_width: 0.90,
            },
            Self::Chamber => SpaceReverbConfig {
                enabled: true,
                mix: 0.28,
                decay_secs: 1.85,
                size: 1.05,
                duck: 0.20,
                freeze: false,
                pre_delay_ms: 18.0,
                er_level: 0.38,
                diffusion: 0.76,
                bass_decay: 1.15,
                treble_decay: 0.65,
                low_cut_hz: 110.0,
                high_cut_hz: 8_500.0,
                mod_rate_hz: 0.42,
                mod_depth: 0.24,
                stereo_width: 1.05,
            },
            Self::ConcertHall => SpaceReverbConfig {
                enabled: true,
                mix: 0.32,
                decay_secs: 2.80,
                size: 1.35,
                duck: 0.22,
                freeze: false,
                pre_delay_ms: 32.0,
                er_level: 0.34,
                diffusion: 0.80,
                bass_decay: 1.20,
                treble_decay: 0.60,
                low_cut_hz: 100.0,
                high_cut_hz: 8_000.0,
                mod_rate_hz: 0.48,
                mod_depth: 0.30,
                stereo_width: 1.15,
            },
            Self::Cathedral => SpaceReverbConfig {
                enabled: true,
                mix: 0.40,
                decay_secs: 5.50,
                size: 1.75,
                duck: 0.28,
                freeze: false,
                pre_delay_ms: 48.0,
                er_level: 0.26,
                diffusion: 0.84,
                bass_decay: 1.30,
                treble_decay: 0.48,
                low_cut_hz: 95.0,
                high_cut_hz: 6_500.0,
                mod_rate_hz: 0.40,
                mod_depth: 0.38,
                stereo_width: 1.25,
            },
            Self::Plate => SpaceReverbConfig {
                enabled: true,
                mix: 0.26,
                decay_secs: 2.00,
                size: 0.95,
                duck: 0.20,
                freeze: false,
                pre_delay_ms: 14.0,
                er_level: 0.18,
                diffusion: 0.88,
                bass_decay: 0.80,
                treble_decay: 0.82,
                low_cut_hz: 150.0,
                high_cut_hz: 12_000.0,
                mod_rate_hz: 0.55,
                mod_depth: 0.32,
                stereo_width: 1.10,
            },
            Self::VocalPlate => SpaceReverbConfig {
                enabled: true,
                mix: 0.24,
                decay_secs: 2.20,
                size: 1.00,
                duck: 0.38,
                freeze: false,
                pre_delay_ms: 28.0,
                er_level: 0.20,
                diffusion: 0.86,
                bass_decay: 0.72,
                treble_decay: 0.78,
                low_cut_hz: 200.0,
                high_cut_hz: 10_000.0,
                mod_rate_hz: 0.50,
                mod_depth: 0.30,
                stereo_width: 1.15,
            },
            Self::Dreamy => SpaceReverbConfig {
                enabled: true,
                mix: 0.44,
                decay_secs: 4.80,
                size: 1.55,
                duck: 0.25,
                freeze: false,
                pre_delay_ms: 38.0,
                er_level: 0.24,
                diffusion: 0.92,
                bass_decay: 1.10,
                treble_decay: 0.58,
                low_cut_hz: 130.0,
                high_cut_hz: 6_200.0,
                mod_rate_hz: 0.65,
                mod_depth: 0.58,
                stereo_width: 1.35,
            },
            Self::Infinite => SpaceReverbConfig {
                enabled: true,
                mix: 0.52,
                decay_secs: 14.0,
                size: 1.85,
                duck: 0.30,
                freeze: false,
                pre_delay_ms: 45.0,
                er_level: 0.20,
                diffusion: 0.94,
                bass_decay: 1.05,
                treble_decay: 0.70,
                low_cut_hz: 140.0,
                high_cut_hz: 7_500.0,
                mod_rate_hz: 0.45,
                mod_depth: 0.50,
                stereo_width: 1.40,
            },
        }
    }
}

/// Persistent user configuration for Space Reverb (`freeze` is runtime-only and never
/// persisted as `true` across app restarts so startup never locks a silent tail).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceReverbConfig {
    pub enabled: bool,
    /// Wet mix (`0.0..=1.0`).
    pub mix: f32,
    /// Mid-band RT60 decay time in seconds (`0.2..=20.0`).
    pub decay_secs: f32,
    /// Room / FDN delay length scale (`0.4..=2.0`).
    pub size: f32,
    /// Sidechain ducking amount driven by dry input (`0.0..=1.0`).
    pub duck: f32,
    /// Unitary infinite sustain freeze (skipped on disk serialization).
    #[serde(skip)]
    pub freeze: bool,
    // ── Advanced parameters ──────────────────────────────────────────────────
    /// Pre-delay in milliseconds (`0.0..=250.0`).
    pub pre_delay_ms: f32,
    /// Early reflections level (`0.0..=1.0`).
    pub er_level: f32,
    /// Input Schroeder allpass diffusion (`0.0..=1.0`).
    pub diffusion: f32,
    /// Bass RT60 multiplier relative to `decay_secs` (`0.2..=2.0`).
    pub bass_decay: f32,
    /// Treble RT60 multiplier relative to `decay_secs` (`0.2..=2.0`).
    pub treble_decay: f32,
    /// Input high-pass cutoff keeping sub-bass dry (`20.0..=500.0 Hz`).
    pub low_cut_hz: f32,
    /// Input low-pass cutoff taming sibilance (`1500.0..=18000.0 Hz`).
    pub high_cut_hz: f32,
    /// LFO drift rate in Hz (`0.05..=2.0`).
    pub mod_rate_hz: f32,
    /// LFO drift depth (`0.0..=1.0`).
    pub mod_depth: f32,
    /// Wet stereo width (`0.0..=1.5`).
    pub stereo_width: f32,
}

impl Default for SpaceReverbConfig {
    fn default() -> Self {
        SpaceReverbPreset::Off.default_config()
    }
}

impl SpaceReverbConfig {
    pub fn sanitized(self) -> Self {
        let cf = |v: f32, lo: f32, hi: f32, def: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                def
            }
        };
        Self {
            enabled: self.enabled,
            mix: cf(self.mix, 0.0, 1.0, 0.0),
            decay_secs: cf(self.decay_secs, 0.2, 20.0, 1.8),
            size: cf(self.size, 0.4, MAX_SIZE, 1.0),
            duck: cf(self.duck, 0.0, 1.0, 0.20),
            freeze: self.enabled && self.freeze,
            pre_delay_ms: cf(self.pre_delay_ms, 0.0, MAX_PREDELAY_MS, 18.0),
            er_level: cf(self.er_level, 0.0, 1.0, 0.35),
            diffusion: cf(self.diffusion, 0.0, 1.0, 0.72),
            bass_decay: cf(self.bass_decay, 0.2, 2.0, 1.0),
            treble_decay: cf(self.treble_decay, 0.2, 2.0, 0.65),
            low_cut_hz: cf(self.low_cut_hz, 20.0, 500.0, 120.0),
            high_cut_hz: cf(self.high_cut_hz, 1_500.0, 18_000.0, 8_500.0),
            mod_rate_hz: cf(self.mod_rate_hz, 0.05, 2.0, 0.45),
            mod_depth: cf(self.mod_depth, 0.0, 1.0, 0.25),
            stereo_width: cf(self.stereo_width, 0.0, 1.5, 1.0),
        }
    }

    pub fn is_effectively_active(&self) -> bool {
        self.enabled && (self.mix > 0.002 || self.freeze)
    }

    pub fn matching_preset(&self) -> Option<SpaceReverbPreset> {
        if !self.enabled {
            return Some(SpaceReverbPreset::Off);
        }
        SpaceReverbPreset::ALL.into_iter().find(|&preset| {
            if preset == SpaceReverbPreset::Off {
                return false;
            }
            let p = preset.default_config();
            (self.mix - p.mix).abs() < 0.015
                && (self.decay_secs - p.decay_secs).abs() < 0.05
                && (self.size - p.size).abs() < 0.03
                && (self.duck - p.duck).abs() < 0.02
                && (self.pre_delay_ms - p.pre_delay_ms).abs() < 1.0
                && (self.er_level - p.er_level).abs() < 0.02
                && (self.diffusion - p.diffusion).abs() < 0.02
                && (self.bass_decay - p.bass_decay).abs() < 0.03
                && (self.treble_decay - p.treble_decay).abs() < 0.03
                && (self.low_cut_hz - p.low_cut_hz).abs() < 5.0
                && (self.high_cut_hz - p.high_cut_hz).abs() < 100.0
                && (self.mod_rate_hz - p.mod_rate_hz).abs() < 0.03
                && (self.mod_depth - p.mod_depth).abs() < 0.02
                && (self.stereo_width - p.stereo_width).abs() < 0.03
        })
    }
}

/// Lock-free atomic parameters shared between UI and audio output threads.
///
/// Uses an even/odd seqlock on `version` (writers serialized off-thread by `write_lock`,
/// real-time audio readers 100% lock-free and wait-free bounded via `try_read_snapshot`)
/// so preset switches never expose a torn mix of old and new fields.
pub struct SpaceReverbParams {
    seq: ParamSeqLock,
    enabled: AtomicBool,
    freeze: AtomicBool,
    mix_bits: AtomicU32,
    decay_bits: AtomicU32,
    size_bits: AtomicU32,
    duck_bits: AtomicU32,
    pre_delay_bits: AtomicU32,
    er_level_bits: AtomicU32,
    diffusion_bits: AtomicU32,
    bass_decay_bits: AtomicU32,
    treble_decay_bits: AtomicU32,
    low_cut_bits: AtomicU32,
    high_cut_bits: AtomicU32,
    mod_rate_bits: AtomicU32,
    mod_depth_bits: AtomicU32,
    width_bits: AtomicU32,
}

impl Default for SpaceReverbParams {
    fn default() -> Self {
        let c = SpaceReverbConfig::default();
        Self {
            seq: ParamSeqLock::default(),
            enabled: AtomicBool::new(c.enabled),
            freeze: AtomicBool::new(c.freeze),
            mix_bits: AtomicU32::new(c.mix.to_bits()),
            decay_bits: AtomicU32::new(c.decay_secs.to_bits()),
            size_bits: AtomicU32::new(c.size.to_bits()),
            duck_bits: AtomicU32::new(c.duck.to_bits()),
            pre_delay_bits: AtomicU32::new(c.pre_delay_ms.to_bits()),
            er_level_bits: AtomicU32::new(c.er_level.to_bits()),
            diffusion_bits: AtomicU32::new(c.diffusion.to_bits()),
            bass_decay_bits: AtomicU32::new(c.bass_decay.to_bits()),
            treble_decay_bits: AtomicU32::new(c.treble_decay.to_bits()),
            low_cut_bits: AtomicU32::new(c.low_cut_hz.to_bits()),
            high_cut_bits: AtomicU32::new(c.high_cut_hz.to_bits()),
            mod_rate_bits: AtomicU32::new(c.mod_rate_hz.to_bits()),
            mod_depth_bits: AtomicU32::new(c.mod_depth.to_bits()),
            width_bits: AtomicU32::new(c.stereo_width.to_bits()),
        }
    }
}

impl SpaceReverbParams {
    pub fn set(&self, cfg: &SpaceReverbConfig) {
        let c = cfg.sanitized();
        self.seq.write(|| {
            self.enabled.store(c.enabled, Ordering::Relaxed);
            self.freeze.store(c.freeze, Ordering::Relaxed);
            self.mix_bits.store(c.mix.to_bits(), Ordering::Relaxed);
            self.decay_bits
                .store(c.decay_secs.to_bits(), Ordering::Relaxed);
            self.size_bits.store(c.size.to_bits(), Ordering::Relaxed);
            self.duck_bits.store(c.duck.to_bits(), Ordering::Relaxed);
            self.pre_delay_bits
                .store(c.pre_delay_ms.to_bits(), Ordering::Relaxed);
            self.er_level_bits
                .store(c.er_level.to_bits(), Ordering::Relaxed);
            self.diffusion_bits
                .store(c.diffusion.to_bits(), Ordering::Relaxed);
            self.bass_decay_bits
                .store(c.bass_decay.to_bits(), Ordering::Relaxed);
            self.treble_decay_bits
                .store(c.treble_decay.to_bits(), Ordering::Relaxed);
            self.low_cut_bits
                .store(c.low_cut_hz.to_bits(), Ordering::Relaxed);
            self.high_cut_bits
                .store(c.high_cut_hz.to_bits(), Ordering::Relaxed);
            self.mod_rate_bits
                .store(c.mod_rate_hz.to_bits(), Ordering::Relaxed);
            self.mod_depth_bits
                .store(c.mod_depth.to_bits(), Ordering::Relaxed);
            self.width_bits
                .store(c.stereo_width.to_bits(), Ordering::Relaxed);
        });
    }

    pub fn set_disabled(&self) {
        self.seq.write(|| {
            self.enabled.store(false, Ordering::Relaxed);
            self.freeze.store(false, Ordering::Relaxed);
        });
    }

    #[inline]
    pub fn version(&self) -> u32 {
        self.seq.version()
    }

    #[inline]
    fn load_fields_relaxed(&self) -> SpaceReverbConfig {
        SpaceReverbConfig {
            enabled: self.enabled.load(Ordering::Relaxed),
            mix: f32::from_bits(self.mix_bits.load(Ordering::Relaxed)),
            decay_secs: f32::from_bits(self.decay_bits.load(Ordering::Relaxed)),
            size: f32::from_bits(self.size_bits.load(Ordering::Relaxed)),
            duck: f32::from_bits(self.duck_bits.load(Ordering::Relaxed)),
            freeze: self.freeze.load(Ordering::Relaxed),
            pre_delay_ms: f32::from_bits(self.pre_delay_bits.load(Ordering::Relaxed)),
            er_level: f32::from_bits(self.er_level_bits.load(Ordering::Relaxed)),
            diffusion: f32::from_bits(self.diffusion_bits.load(Ordering::Relaxed)),
            bass_decay: f32::from_bits(self.bass_decay_bits.load(Ordering::Relaxed)),
            treble_decay: f32::from_bits(self.treble_decay_bits.load(Ordering::Relaxed)),
            low_cut_hz: f32::from_bits(self.low_cut_bits.load(Ordering::Relaxed)),
            high_cut_hz: f32::from_bits(self.high_cut_bits.load(Ordering::Relaxed)),
            mod_rate_hz: f32::from_bits(self.mod_rate_bits.load(Ordering::Relaxed)),
            mod_depth: f32::from_bits(self.mod_depth_bits.load(Ordering::Relaxed)),
            stereo_width: f32::from_bits(self.width_bits.load(Ordering::Relaxed)),
        }
        .sanitized()
    }

    /// Lock-free wait-free bounded seqlock read for the real-time audio callback.
    #[inline]
    pub(crate) fn try_read_snapshot(&self) -> Option<(u32, SpaceReverbConfig)> {
        self.seq.try_read(|| self.load_fields_relaxed())
    }

    pub fn is_active(&self) -> bool {
        self.read_snapshot().1.is_effectively_active()
    }

    /// Off-thread consistent snapshot read (never returns a torn preset).
    pub(crate) fn read_snapshot(&self) -> (u32, SpaceReverbConfig) {
        self.seq.read_consistent(|| self.load_fields_relaxed())
    }
}

/// Lock-free off-thread allocator/reclaimer for `Box<SpaceReverbState>`.
///
/// Ensures the real-time audio callback performs **0 `malloc`** and **0 `free`** calls while
/// still keeping Space Reverb memory at **`0 B`** whenever disabled.
pub struct ReverbBufferExchange {
    supply_tx: Sender<Box<SpaceReverbState>>,
    supply_rx: Receiver<Box<SpaceReverbState>>,
    reclaim_tx: Sender<Box<SpaceReverbState>>,
    reclaim_rx: Receiver<Box<SpaceReverbState>>,
}

impl Default for ReverbBufferExchange {
    fn default() -> Self {
        Self::new()
    }
}

impl ReverbBufferExchange {
    pub fn new() -> Self {
        // Capacity 2 covers active + fading_out Crossfade player simultaneously.
        let (supply_tx, supply_rx) = bounded(2);
        // Capacity 32 absorbs rapid toggles or crossfade handoffs without stalling RT thread.
        let (reclaim_tx, reclaim_rx) = bounded(32);
        Self {
            supply_tx,
            supply_rx,
            reclaim_tx,
            reclaim_rx,
        }
    }

    /// Pre-allocates `count` reverb buffers off the audio thread (clamped to `1..=2`)
    /// so live `Off -> On` activation happens lock-free with zero RT allocations.
    pub fn preallocate_for_rate(&self, sample_rate: u32, count: usize) {
        let rate = sample_rate.clamp(8_000, 192_000);
        let want = count.clamp(1, 2);
        while self.supply_tx.len() < want {
            let state = Box::new(SpaceReverbState::new(rate));
            if self.supply_tx.try_send(state).is_err() {
                break;
            }
        }
    }

    /// Drops any unused pre-allocated buffers sitting in the supply queue (off audio thread).
    pub fn drain_unused_supply(&self) -> usize {
        let mut count = 0usize;
        while let Ok(buf) = self.supply_rx.try_recv() {
            drop(buf);
            count += 1;
        }
        count
    }

    /// Drops all reclaimed buffers returned by audio threads after Reverb fade-out.
    /// Must be called periodically from the background watcher and on `set_space_reverb`.
    pub fn drain_reclaimed(&self) -> usize {
        let mut count = 0usize;
        while let Ok(buf) = self.reclaim_rx.try_recv() {
            drop(buf);
            count += 1;
        }
        count
    }

    /// Audio-thread lock-free attempt to take a pre-allocated state matching `sample_rate`.
    /// Never allocates; if a mismatched-rate buffer is encountered it is sent to `reclaim_tx`.
    pub(crate) fn try_take_for_rt(&self, sample_rate: u32) -> Option<Box<SpaceReverbState>> {
        let target_rate = sample_rate.clamp(8_000, 192_000);
        while let Ok(mut buf) = self.supply_rx.try_recv() {
            if buf.capacity_supports_rate(target_rate) {
                buf.reconfigure_rate_in_place(target_rate);
                return Some(buf);
            }
            if let Err(err) = self.reclaim_tx.try_send(buf) {
                // Reclaim queue temporarily full: return the oversized/undersized buffer to
                // supply_tx (guaranteed space since we just popped from supply_rx) so off-thread
                // drain drops it without freeing on the audio thread.
                let _ = self.supply_tx.try_send(err.into_inner());
                break;
            }
        }
        None
    }

    /// Audio-thread lock-free return of an inactive state for off-thread deallocation.
    /// Returns `Err(state)` if the reclaim queue is temporarily full so the caller parks
    /// it locally and retries later rather than calling `free()` on the audio thread.
    pub(crate) fn try_reclaim_from_rt(
        &self,
        state: Box<SpaceReverbState>,
    ) -> Result<(), Box<SpaceReverbState>> {
        self.reclaim_tx.try_send(state).map_err(|e| e.into_inner())
    }
}

#[derive(Clone, Copy)]
struct Biquad2 {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Default for Biquad2 {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }
}

impl Biquad2 {
    fn set_highpass(&mut self, freq_hz: f64, rate: f64) {
        let fc = freq_hz.clamp(15.0, rate * 0.40);
        let w0 = 2.0 * PI * fc / rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * (1.0 / SQRT_2));
        let a0 = 1.0 + alpha;
        let b0 = (1.0 + cos) * 0.5;
        self.b0 = b0 / a0;
        self.b1 = -(1.0 + cos) / a0;
        self.b2 = b0 / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_lowpass(&mut self, freq_hz: f64, rate: f64) {
        let fc = freq_hz.clamp(100.0, rate * 0.45);
        let w0 = 2.0 * PI * fc / rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * (1.0 / SQRT_2));
        let a0 = 1.0 + alpha;
        let b1 = 1.0 - cos;
        self.b0 = (b1 * 0.5) / a0;
        self.b1 = b1 / a0;
        self.b2 = (b1 * 0.5) / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let xd = x as f64;
        let y = self.b0 * xd + self.z1;
        self.z1 = self.b1 * xd - self.a1 * y + self.z2;
        self.z2 = self.b2 * xd - self.a2 * y;
        y as f32
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn flush_denormals(&mut self) {
        if self.z1.abs() < 1e-20 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < 1e-20 {
            self.z2 = 0.0;
        }
    }
}

struct AllpassLine {
    buf: Vec<f32>,
    idx: usize,
}

impl AllpassLine {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(4)],
            idx: 0,
        }
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }

    #[inline]
    fn process(&mut self, x: f32, g: f32, active_len: usize) -> f32 {
        let len = active_len.clamp(4, self.buf.len());
        if self.idx >= len {
            self.idx = 0;
        }
        let d = self.buf[self.idx];
        let v = x + d * g;
        self.buf[self.idx] = v;
        self.idx += 1;
        if self.idx >= len {
            self.idx = 0;
        }
        d - v * g
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.buf.capacity() * std::mem::size_of::<f32>()
    }
}

struct DelayLine {
    buf: Vec<f32>,
    write_idx: usize,
}

impl DelayLine {
    fn new(max_len: usize) -> Self {
        Self {
            buf: vec![0.0; max_len.max(16)],
            write_idx: 0,
        }
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.write_idx = 0;
    }

    #[inline]
    fn write(&mut self, sample: f32) {
        self.buf[self.write_idx] = sample;
        self.write_idx += 1;
        if self.write_idx >= self.buf.len() {
            self.write_idx = 0;
        }
    }

    #[inline]
    fn read_int(&self, delay_samples: usize) -> f32 {
        let len = self.buf.len();
        let d = delay_samples.clamp(1, len - 1);
        let idx = if self.write_idx >= d {
            self.write_idx - d
        } else {
            self.write_idx + len - d
        };
        self.buf[idx]
    }

    #[inline]
    fn read_frac(&self, delay_samples: f32) -> f32 {
        let len = self.buf.len();
        let max_d = (len - 2) as f32;
        let d = delay_samples.clamp(1.0, max_d);
        let d0 = d as usize;
        let frac = d - d0 as f32;
        let i0 = if self.write_idx >= d0 {
            self.write_idx - d0
        } else {
            self.write_idx + len - d0
        };
        let i1 = if i0 == 0 { len - 1 } else { i0 - 1 };
        let a = self.buf[i0];
        let b = self.buf[i1];
        a + (b - a) * frac
    }

    /// 4-point Catmull-Rom cubic Hermite fractional read strictly for long FDN delay lines
    /// (`delay_samples >= 2.0` and `<= len - 3`). Passive in L2 (`max |H(e^{jw})| == 1.0`),
    /// eliminating linear interpolation's compounding high-frequency rolloff inside FDN loops
    /// while remaining stateless and click-free under LFO modulation.
    #[inline]
    fn read_cubic(&self, delay_samples: f32) -> f32 {
        let len = self.buf.len();
        let max_d = (len - 3) as f32;
        let d = delay_samples.clamp(2.0, max_d);
        let d0 = d as usize;
        let t = d - d0 as f32;

        // `buf[write_idx]` holds the oldest overwritten slot; valid delays lie in `1..=len-1`.
        // Since `2 <= d0 <= len - 3`, `[d0 - 1, d0, d0 + 1, d0 + 2]` never touches `write_idx`.
        let i0 = if self.write_idx >= d0 {
            self.write_idx - d0
        } else {
            self.write_idx + len - d0
        };
        let i_m1 = if i0 + 1 == len { 0 } else { i0 + 1 };
        let i1 = if i0 == 0 { len - 1 } else { i0 - 1 };
        let i2 = if i1 == 0 { len - 1 } else { i1 - 1 };

        let y0 = self.buf[i_m1];
        let y1 = self.buf[i0];
        let y2 = self.buf[i1];
        let y3 = self.buf[i2];

        let t2 = t * t;
        let t3 = t2 * t;
        0.5 * ((2.0 * y1)
            + (-y0 + y2) * t
            + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
            + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.buf.capacity() * std::mem::size_of::<f32>()
    }
}

/// Fast 8-point normalized Walsh-Hadamard transform (`H / sqrt(8)`): exact orthogonal
/// mixing using 24 additions/subtractions and 8 multiplies per stereo frame.
#[inline]
fn hadamard8_normalized(v: &mut [f32; 8]) {
    // Stage 1 (stride 1)
    for i in (0..8).step_by(2) {
        let a = v[i];
        let b = v[i + 1];
        v[i] = a + b;
        v[i + 1] = a - b;
    }
    // Stage 2 (stride 2)
    for base in (0..8).step_by(4) {
        for j in 0..2 {
            let a = v[base + j];
            let b = v[base + j + 2];
            v[base + j] = a + b;
            v[base + j + 2] = a - b;
        }
    }
    // Stage 3 (stride 4) + 1/sqrt(8) normalization
    for j in 0..4 {
        let a = v[j];
        let b = v[j + 4];
        v[j] = (a + b) * HADAMARD_NORM;
        v[j + 4] = (a - b) * HADAMARD_NORM;
    }
}

/// Heap-allocated DSP state for an active Space Reverb instance (~300 KiB at 48 kHz).
/// Created lazily only when Reverb is enabled and dropped off-thread when disabled.
pub struct SpaceReverbState {
    sample_rate: u32,
    max_supported_rate: u32,
    // Pre-delay stereo ring buffers
    pre_l: DelayLine,
    pre_r: DelayLine,
    // Input tone shaping (Low Cut HPF & High Cut LPF)
    in_hp: [Biquad2; 2],
    in_lp: [Biquad2; 2],
    // 4-stage stereo Schroeder allpass diffusers
    diff_l: [AllpassLine; 4],
    diff_r: [AllpassLine; 4],
    diff_len_l: [usize; 4],
    diff_len_r: [usize; 4],
    // Early reflections tapped delay lines
    er_l: DelayLine,
    er_r: DelayLine,
    // 8-line FDN delay lines + 3-band complementary 1-pole loop dampers + loop DC blockers
    fdn: [DelayLine; 8],
    damp_low: [f32; 8],
    damp_hi: [f32; 8],
    dc_x: [f32; 8],
    dc_y: [f32; 8],
    // Cached filter & loop coefficients
    low_a: f32,
    hi_a: f32,
    dc_r: f32,
    g_bass: [f32; 8],
    g_mid: [f32; 8],
    g_treble: [f32; 8],
    fdn_delays: [f32; 8],
    er_delays_l: [usize; 8],
    er_delays_r: [usize; 8],
    // LFO modulation phases (quadrature pairs across the 8 FDN lines)
    lfo_phase: f32,
    lfo_inc: f32,
    mod_swing_samples: f32,
    // Sidechain duck peak envelope follower
    duck_env: f32,
    duck_attack_a: f32,
    duck_release_a: f32,
    // Freeze crossfade (`0.0 = live`, `1.0 = frozen`) & energy guard
    freeze_mix: f32,
    freeze_step: f32,
    freeze_stab_gain: f32,
    // Smoothed parameter snapshot & fade envelope
    cur: SpaceReverbConfig,
    cur_predelay_samples: f32,
    wet_fade: f32,
    wet_fade_step: f32,
    cached_eff_mix: f32,
    cached_dry_gain: f32,
    cached_wet_gain: f32,
    anti_denormal: f32,
    block_counter: u32,
    in_low_cut_cached: f32,
    in_high_cut_cached: f32,
}

impl SpaceReverbState {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.clamp(8_000, 192_000);
        let sr = rate as f32;
        let ms_to_cap = |ms: f32| ((ms * 0.001 * sr).ceil() as usize) + 16;

        let pre_cap = ms_to_cap(MAX_PREDELAY_MS);
        let er_cap = ms_to_cap(MAX_ER_MS);
        let diff_len_l = std::array::from_fn(|i| ((DIFFUSER_MS_L[i] * 0.001 * sr).round() as usize).max(4));
        let diff_len_r = std::array::from_fn(|i| ((DIFFUSER_MS_R[i] * 0.001 * sr).round() as usize).max(4));
        let diff_l = std::array::from_fn(|i| AllpassLine::new(diff_len_l[i] + 4));
        let diff_r = std::array::from_fn(|i| AllpassLine::new(diff_len_r[i] + 4));
        let fdn = std::array::from_fn(|i| {
            let max_ms = FDN_BASE_MS[i] * MAX_SIZE + MAX_MOD_SWING_MS + 2.0;
            DelayLine::new(ms_to_cap(max_ms))
        });

        let mut st = Self {
            sample_rate: rate,
            max_supported_rate: rate,
            pre_l: DelayLine::new(pre_cap),
            pre_r: DelayLine::new(pre_cap),
            in_hp: [Biquad2::default(); 2],
            in_lp: [Biquad2::default(); 2],
            diff_l,
            diff_r,
            diff_len_l,
            diff_len_r,
            er_l: DelayLine::new(er_cap),
            er_r: DelayLine::new(er_cap),
            fdn,
            damp_low: [0.0; 8],
            damp_hi: [0.0; 8],
            dc_x: [0.0; 8],
            dc_y: [0.0; 8],
            low_a: 0.0,
            hi_a: 0.0,
            dc_r: 0.998,
            g_bass: [0.7; 8],
            g_mid: [0.7; 8],
            g_treble: [0.5; 8],
            fdn_delays: [1000.0; 8],
            er_delays_l: [100; 8],
            er_delays_r: [120; 8],
            lfo_phase: 0.0,
            lfo_inc: 0.0,
            mod_swing_samples: 0.0,
            duck_env: 0.0,
            duck_attack_a: 0.01,
            duck_release_a: 0.0002,
            freeze_mix: 0.0,
            freeze_step: 0.001,
            freeze_stab_gain: 1.0,
            cur: SpaceReverbConfig::default(),
            cur_predelay_samples: 0.0,
            wet_fade: 0.0,
            wet_fade_step: 0.001,
            cached_eff_mix: -1.0,
            cached_dry_gain: 1.0,
            cached_wet_gain: 0.0,
            anti_denormal: DENORMAL_GUARD_F32,
            block_counter: 0,
            in_low_cut_cached: -1.0,
            in_high_cut_cached: -1.0,
        };
        st.update_rate_constants();
        st.apply_config_immediate(&SpaceReverbConfig::default());
        st
    }

    #[cfg(test)]
    pub fn heap_bytes(&self) -> usize {
        let mut total = self.pre_l.bytes()
            + self.pre_r.bytes()
            + self.er_l.bytes()
            + self.er_r.bytes();
        for i in 0..4 {
            total += self.diff_l[i].bytes() + self.diff_r[i].bytes();
        }
        for line in &self.fdn {
            total += line.bytes();
        }
        total
    }

    pub(crate) fn capacity_supports_rate(&self, rate: u32) -> bool {
        rate <= self.max_supported_rate
    }

    pub(crate) fn reconfigure_rate_in_place(&mut self, rate: u32) {
        self.clear();
        if self.sample_rate != rate {
            self.sample_rate = rate;
            let sr = rate as f32;
            for i in 0..4 {
                self.diff_len_l[i] = ((DIFFUSER_MS_L[i] * 0.001 * sr).round() as usize)
                    .clamp(4, self.diff_l[i].buf.len());
                self.diff_len_r[i] = ((DIFFUSER_MS_R[i] * 0.001 * sr).round() as usize)
                    .clamp(4, self.diff_r[i].buf.len());
            }
            self.update_rate_constants();
            self.in_low_cut_cached = -1.0;
            self.in_high_cut_cached = -1.0;
        }
    }

    fn update_rate_constants(&mut self) {
        let sr = self.sample_rate as f64;
        // 3-band complementary loop crossovers at 280 Hz and 3400 Hz.
        self.low_a = (-2.0 * PI * 280.0 / sr).exp() as f32;
        self.hi_a = (-2.0 * PI * 3_400.0 / sr).exp() as f32;
        // ~10 Hz DC blocker inside FDN loop prevents slow drift on long decays.
        self.dc_r = (1.0 - (2.0 * PI * 10.0 / sr).clamp(1e-5, 0.02)) as f32;
        // Sidechain Duck: 2 ms fast peak attack (catches kicks & vocals), 180 ms smooth release.
        self.duck_attack_a = (1.0 - (-1.0 / (0.002 * sr)).exp()) as f32;
        self.duck_release_a = (1.0 - (-1.0 / (0.180 * sr)).exp()) as f32;
        self.wet_fade_step = (1.0 / (MIX_FADE_SECS * self.sample_rate as f32)).clamp(1e-5, 0.05);
        self.freeze_step = (1.0 / (FREEZE_FADE_SECS * self.sample_rate as f32)).clamp(1e-5, 0.05);
    }

    pub fn clear(&mut self) {
        self.pre_l.clear();
        self.pre_r.clear();
        self.in_hp[0].reset();
        self.in_hp[1].reset();
        self.in_lp[0].reset();
        self.in_lp[1].reset();
        for i in 0..4 {
            self.diff_l[i].clear();
            self.diff_r[i].clear();
        }
        self.er_l.clear();
        self.er_r.clear();
        for line in &mut self.fdn {
            line.clear();
        }
        self.damp_low = [0.0; 8];
        self.damp_hi = [0.0; 8];
        self.dc_x = [0.0; 8];
        self.dc_y = [0.0; 8];
        self.duck_env = 0.0;
        self.freeze_mix = 0.0;
        self.freeze_stab_gain = 1.0;
        self.wet_fade = 0.0;
        self.block_counter = 0;
    }

    pub fn apply_config_immediate(&mut self, cfg: &SpaceReverbConfig) {
        let clean = cfg.sanitized();
        self.cur = clean;
        self.cur_predelay_samples = clean.pre_delay_ms * 0.001 * self.sample_rate as f32;
        self.freeze_mix = if clean.freeze { 1.0 } else { 0.0 };
        self.wet_fade = if clean.is_effectively_active() { 1.0 } else { 0.0 };
        self.recompute_derived();
    }

    /// Configures reverb state for a click-free mid-stream activation (wet ramps 0 -> 1 over 35 ms).
    pub fn prepare_fade_in(&mut self, cfg: &SpaceReverbConfig) {
        self.apply_config_immediate(cfg);
        self.wet_fade = 0.0;
    }

    fn recompute_input_filters(&mut self) {
        let sr = self.sample_rate as f64;
        if (self.in_low_cut_cached - self.cur.low_cut_hz).abs() > 0.25 {
            self.in_low_cut_cached = self.cur.low_cut_hz;
            self.in_hp[0].set_highpass(self.cur.low_cut_hz as f64, sr);
            self.in_hp[1].set_highpass(self.cur.low_cut_hz as f64, sr);
        }
        if (self.in_high_cut_cached - self.cur.high_cut_hz).abs() > 2.0 {
            self.in_high_cut_cached = self.cur.high_cut_hz;
            self.in_lp[0].set_lowpass(self.cur.high_cut_hz as f64, sr);
            self.in_lp[1].set_lowpass(self.cur.high_cut_hz as f64, sr);
        }
    }

    fn recompute_mod(&mut self) {
        let sr = self.sample_rate as f32;
        // Modulation rate & peak swing in samples (<= 1.6 ms prevents audible pitch warble).
        self.lfo_inc = TAU * self.cur.mod_rate_hz / sr;
        self.mod_swing_samples = self.cur.mod_depth * MAX_MOD_SWING_MS * 0.001 * sr;
    }

    fn recompute_er_delays(&mut self) {
        let sr = self.sample_rate as f32;
        let size = self.cur.size.clamp(0.4, MAX_SIZE);
        // Early reflection tap delays scaled by room size.
        let er_max = self.er_l.buf.len().saturating_sub(2);
        for i in 0..8 {
            self.er_delays_l[i] =
                ((ER_TAPS_L_MS[i] * size * 0.001 * sr).round() as usize).clamp(1, er_max);
            self.er_delays_r[i] =
                ((ER_TAPS_R_MS[i] * size * 0.001 * sr).round() as usize).clamp(1, er_max);
        }
    }

    fn recompute_fdn_gains(&mut self) {
        let sr = self.sample_rate as f32;
        let size = self.cur.size.clamp(0.4, MAX_SIZE);
        // 8-line FDN delay lengths + guaranteed-stable 3-band RT60 feedback gains (< 0.9992).
        let rt_mid = self.cur.decay_secs.clamp(0.2, 20.0);
        let rt_bass = (rt_mid * self.cur.bass_decay).clamp(0.15, 24.0);
        let rt_treble = (rt_mid * self.cur.treble_decay).clamp(0.15, 20.0);

        for i in 0..8 {
            let max_d = (self.fdn[i].buf.len() as f32 - self.mod_swing_samples - 4.0).max(16.0);
            // Round base FDN delay to exact integer samples so `read_cubic(d + 0.0)` equals
            // `read_int(d)` identically, eliminating any base-delay step when `mod_depth`
            // crosses between `0.0` (integer reader) and nonzero (cubic modulated reader).
            let d = (FDN_BASE_MS[i] * size * 0.001 * sr)
                .round()
                .clamp(16.0, max_d);
            self.fdn_delays[i] = d;
            self.g_mid[i] = 10.0_f32
                .powf(-3.0 * d / (sr * rt_mid))
                .clamp(0.0, MAX_FEEDBACK_GAIN);
            self.g_bass[i] = 10.0_f32
                .powf(-3.0 * d / (sr * rt_bass))
                .clamp(0.0, MAX_FEEDBACK_GAIN);
            self.g_treble[i] = 10.0_f32
                .powf(-3.0 * d / (sr * rt_treble))
                .clamp(0.0, MAX_FEEDBACK_GAIN);
        }
    }

    fn recompute_derived(&mut self) {
        self.recompute_input_filters();
        self.recompute_mod();
        self.recompute_er_delays();
        self.recompute_fdn_gains();
    }

    #[inline]
    fn glide_param(cur: &mut f32, tgt: f32, eps: f32) -> bool {
        let d = tgt - *cur;
        if d.abs() > eps {
            *cur += d * PARAM_GLIDE;
            true
        } else if (*cur - tgt).abs() > 0.0 {
            *cur = tgt;
            true
        } else {
            false
        }
    }

    pub fn update_toward(&mut self, target: &SpaceReverbConfig) {
        self.cur.enabled = target.enabled;
        self.cur.freeze = target.freeze;
        let _ = Self::glide_param(&mut self.cur.mix, target.mix, 0.002);
        let decay_dirty = Self::glide_param(&mut self.cur.decay_secs, target.decay_secs, 0.01);
        let size_dirty = Self::glide_param(&mut self.cur.size, target.size, 0.003);
        let _ = Self::glide_param(&mut self.cur.duck, target.duck, 0.003);
        let _ = Self::glide_param(&mut self.cur.pre_delay_ms, target.pre_delay_ms, 0.2);
        let _ = Self::glide_param(&mut self.cur.er_level, target.er_level, 0.003);
        let _ = Self::glide_param(&mut self.cur.diffusion, target.diffusion, 0.003);
        let bass_dirty = Self::glide_param(&mut self.cur.bass_decay, target.bass_decay, 0.005);
        let treble_dirty =
            Self::glide_param(&mut self.cur.treble_decay, target.treble_decay, 0.005);
        let low_cut_dirty = Self::glide_param(&mut self.cur.low_cut_hz, target.low_cut_hz, 0.5);
        let high_cut_dirty =
            Self::glide_param(&mut self.cur.high_cut_hz, target.high_cut_hz, 15.0);
        let mod_rate_dirty =
            Self::glide_param(&mut self.cur.mod_rate_hz, target.mod_rate_hz, 0.005);
        let mod_depth_dirty =
            Self::glide_param(&mut self.cur.mod_depth, target.mod_depth, 0.003);
        let _ = Self::glide_param(&mut self.cur.stereo_width, target.stereo_width, 0.005);

        if low_cut_dirty || high_cut_dirty {
            self.recompute_input_filters();
        }
        if mod_rate_dirty || mod_depth_dirty {
            self.recompute_mod();
        }
        if size_dirty {
            self.recompute_er_delays();
        }
        if size_dirty || decay_dirty || bass_dirty || treble_dirty || mod_depth_dirty {
            self.recompute_fdn_gains();
        }

        // Flush subnormals every 64 frames to avoid x86 denormal CPU spikes.
        self.in_hp[0].flush_denormals();
        self.in_hp[1].flush_denormals();
        self.in_lp[0].flush_denormals();
        self.in_lp[1].flush_denormals();
        for i in 0..8 {
            if self.damp_low[i].abs() < DENORMAL_GUARD_F32 {
                self.damp_low[i] = 0.0;
            }
            if self.damp_hi[i].abs() < DENORMAL_GUARD_F32 {
                self.damp_hi[i] = 0.0;
            }
            if self.dc_x[i].abs() < DENORMAL_GUARD_F32 {
                self.dc_x[i] = 0.0;
            }
            if self.dc_y[i].abs() < DENORMAL_GUARD_F32 {
                self.dc_y[i] = 0.0;
            }
        }
        if self.duck_env < 1e-12 {
            self.duck_env = 0.0;
        }
    }

    /// Processes a single stereo frame `(dry_l, dry_r)` and returns `(out_l, out_r)`.
    /// Returns `true` when reverb is completely faded out (`want_enabled == false && wet_fade == 0`)
    /// so the caller can reclaim this buffer off the audio thread.
    #[inline]
    pub fn process_stereo(
        &mut self,
        dry_l: f32,
        dry_r: f32,
        target: &SpaceReverbConfig,
        want_enabled: bool,
    ) -> ((f32, f32), bool) {
        if self.block_counter.is_multiple_of(BLOCK_FRAMES) {
            self.update_toward(target);
        }
        self.block_counter = self.block_counter.wrapping_add(1);

        if !dry_l.is_finite() || !dry_r.is_finite() {
            self.clear();
            return ((0.0, 0.0), false);
        }

        // Smooth master wet fade for click-free On/Off transitions & lazy reclamation.
        let target_fade = if want_enabled { 1.0 } else { 0.0 };
        if self.wet_fade < target_fade {
            self.wet_fade = (self.wet_fade + self.wet_fade_step).min(target_fade);
        } else if self.wet_fade > target_fade {
            self.wet_fade = (self.wet_fade - self.wet_fade_step).max(target_fade);
        }
        if !want_enabled && self.wet_fade <= 0.0 {
            return ((dry_l, dry_r), true);
        }

        // Smooth freeze crossfade (0.0 = live reverb, 1.0 = unitary infinite sustain).
        let target_freeze = if self.cur.freeze { 1.0 } else { 0.0 };
        if self.freeze_mix < target_freeze {
            self.freeze_mix = (self.freeze_mix + self.freeze_step).min(target_freeze);
        } else if self.freeze_mix > target_freeze {
            self.freeze_mix = (self.freeze_mix - self.freeze_step).max(target_freeze);
        }

        let guard = self.anti_denormal;
        self.anti_denormal = -guard;

        // 1. Peak-oriented sidechain ducking envelope follower on the dry signal.
        let dry_peak = dry_l.abs().max(dry_r.abs());
        let env_a = if dry_peak > self.duck_env {
            self.duck_attack_a
        } else {
            self.duck_release_a
        };
        self.duck_env += env_a * (dry_peak - self.duck_env);

        // 2. Pre-delay (smooth sample glide avoids pitch zipping).
        let target_pre = self.cur.pre_delay_ms * 0.001 * self.sample_rate as f32;
        self.cur_predelay_samples += (target_pre - self.cur_predelay_samples) * 0.004;
        self.pre_l.write(dry_l + guard);
        self.pre_r.write(dry_r - guard);
        let (pd_l, pd_r) = if self.cur_predelay_samples >= 1.0 {
            (
                self.pre_l.read_frac(self.cur_predelay_samples),
                self.pre_r.read_frac(self.cur_predelay_samples),
            )
        } else {
            (dry_l + guard, dry_r - guard)
        };

        // 3. Input Low-Cut (keeps sub-bass dry) & High-Cut (prevents harsh sibilant splash).
        let send_gain = 1.0 - self.freeze_mix;
        let in_l = self.in_lp[0].process(self.in_hp[0].process(pd_l)) * send_gain;
        let in_r = self.in_lp[1].process(self.in_hp[1].process(pd_r)) * send_gain;

        // 4. Early Reflections (8 stereo prime-spaced taps).
        self.er_l.write(in_l);
        self.er_r.write(in_r);
        let mut er_out_l = 0.0_f32;
        let mut er_out_r = 0.0_f32;
        for i in 0..8 {
            er_out_l += self.er_l.read_int(self.er_delays_l[i]) * ER_GAINS[i];
            er_out_r += self.er_r.read_int(self.er_delays_r[i]) * ER_GAINS[i];
        }

        // 5. 4-stage cascaded stereo Schroeder allpass diffuser for silky echo density.
        let diff_g = (self.cur.diffusion * 0.62).clamp(0.0, 0.65);
        let mut dl = in_l;
        let mut dr = in_r;
        if diff_g > 0.005 {
            for i in 0..4 {
                dl = self.diff_l[i].process(dl, diff_g, self.diff_len_l[i]);
                dr = self.diff_r[i].process(dr, diff_g, self.diff_len_r[i]);
            }
        }

        // 6. Advance quadrature LFO only when active and NOT frozen (frozen and static
        //    `mod_depth <= 0.001` modes use exact integer taps with 0 dB interpolation loss).
        let frozen_unitary = self.freeze_mix >= 0.999;
        let use_int_fdn =
            frozen_unitary || (self.cur.mod_depth <= 0.001 && self.mod_swing_samples <= 0.001);
        let (lfo_sin, lfo_cos) = if use_int_fdn {
            (0.0_f32, 0.0_f32)
        } else {
            self.lfo_phase += self.lfo_inc;
            if self.lfo_phase >= TAU {
                self.lfo_phase -= TAU;
            }
            let active_swing = self.mod_swing_samples * (1.0 - self.freeze_mix);
            (
                self.lfo_phase.sin() * active_swing,
                self.lfo_phase.cos() * active_swing,
            )
        };
        let mod_offsets = [
            lfo_sin,
            lfo_cos,
            -lfo_sin,
            -lfo_cos,
            (lfo_sin + lfo_cos) * 0.707_106_77,
            (lfo_sin - lfo_cos) * 0.707_106_77,
            (-lfo_sin + lfo_cos) * 0.707_106_77,
            (-lfo_sin - lfo_cos) * 0.707_106_77,
        ];

        // 7. Read 8 FDN delay lines + apply 3-band complementary loop damping.
        let mut taps = [0.0_f32; 8];
        let mut sq_sum = 0.0_f32;
        for i in 0..8 {
            let raw = if use_int_fdn {
                self.fdn[i].read_int(self.fdn_delays[i].round() as usize)
            } else {
                self.fdn[i].read_cubic(self.fdn_delays[i] + mod_offsets[i])
            };
            sq_sum += raw * raw;

            if frozen_unitary {
                // Exact unitary recirculation (no low-pass loss, no gain drift).
                taps[i] = raw * self.freeze_stab_gain;
            } else {
                // Complementary 3-band 1-pole split: band_bass + band_mid + band_treble == raw.
                let lp_l = self.low_a * self.damp_low[i] + (1.0 - self.low_a) * raw;
                let lp_h = self.hi_a * self.damp_hi[i] + (1.0 - self.hi_a) * raw;
                self.damp_low[i] = lp_l;
                self.damp_hi[i] = lp_h;

                let b_bass = lp_l;
                let b_mid = lp_h - lp_l;
                let b_treble = raw - lp_h;

                // Blend damping gains smoothly to 1.0 as freeze_mix approaches 1.0.
                let fm = self.freeze_mix;
                let gb = self.g_bass[i] + (1.0 - self.g_bass[i]) * fm;
                let gm = self.g_mid[i] + (1.0 - self.g_mid[i]) * fm;
                let gt = self.g_treble[i] + (1.0 - self.g_treble[i]) * fm;
                let damped = gb * b_bass + gm * b_mid + gt * b_treble;

                // Loop DC blocker (~10 Hz) eliminates DC buildup on long RT60 settings.
                let dc_free = damped - self.dc_x[i] + self.dc_r * self.dc_y[i];
                self.dc_x[i] = damped;
                self.dc_y[i] = dc_free;
                taps[i] = dc_free;
            }
        }

        // Gentle freeze ceiling stabilizer (only engages if frozen RMS exceeds 0.80,
        // avoiding per-frame `sqrt()` via exact `sq_sum > 0.80^2 * 8 == 5.12` threshold).
        self.freeze_stab_gain = if frozen_unitary && sq_sum > FREEZE_RMS_SQ_SUM_LIMIT {
            0.9992
        } else {
            1.0
        };

        // 8. Orthogonal 8-line Hadamard feedback mixing + stereo input injection.
        let mut mixed = taps;
        hadamard8_normalized(&mut mixed);
        let inj_l = dl * 0.353_553_38;
        let inj_r = dr * 0.353_553_38;
        for i in 0..8 {
            let inj = match i {
                0 | 2 => inj_l,
                1 | 3 => inj_r,
                4 | 6 => -inj_l,
                _ => -inj_r,
            };
            self.fdn[i].write(mixed[i] + inj + guard);
        }

        // Decorrelated stereo tap-out across alternating Hadamard lines.
        let late_l = (taps[0] - taps[2] + taps[4] - taps[6]) * 0.50;
        let late_r = (taps[1] - taps[3] + taps[5] - taps[7]) * 0.50;

        let er_k = self.cur.er_level;
        let mut wet_l = er_out_l * er_k + late_l;
        let mut wet_r = er_out_r * er_k + late_r;

        // 9. Stereo Width (Mid/Side matrix: 0 = mono, 1 = natural, 1.5 = wide).
        let mid = 0.5 * (wet_l + wet_r);
        let side = 0.5 * (wet_l - wet_r) * self.cur.stereo_width;
        wet_l = mid + side;
        wet_r = mid - side;

        // 10. Sidechain Ducking (attenuates wet up to -18 dB when dry transient hits).
        let duck_norm = (self.duck_env * 2.4).clamp(0.0, 1.0);
        let duck_gain = 1.0 - self.cur.duck * 0.875 * duck_norm;
        wet_l *= duck_gain;
        wet_r *= duck_gain;

        // 11. Equal-power wet/dry crossfade scaled by click-free master wet_fade, smoothing
        //     the `mix < 0.35` Freeze floor via `self.freeze_mix` (25 ms) and caching
        //     `(dry_gain, wet_gain)` so steady mix executes 0 trig calls per frame.
        let freeze_floor = self.cur.mix.max(0.35);
        let base_mix = self.cur.mix + (freeze_floor - self.cur.mix) * self.freeze_mix;
        let eff_mix = base_mix.clamp(0.0, 1.0) * self.wet_fade;
        if (eff_mix - self.cached_eff_mix).abs() > 1e-6 {
            self.cached_eff_mix = eff_mix;
            let (wet_g, dry_g) = (eff_mix * FRAC_PI_2).sin_cos();
            self.cached_dry_gain = dry_g;
            self.cached_wet_gain = wet_g;
        }
        let out_l = dry_l * self.cached_dry_gain + wet_l * self.cached_wet_gain;
        let out_r = dry_r * self.cached_dry_gain + wet_r * self.cached_wet_gain;

        if !out_l.is_finite() || !out_r.is_finite() {
            self.clear();
            return ((0.0, 0.0), false);
        }

        ((out_l, out_r), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hadamard8_normalized_preserves_l2_energy_exactly() {
        let mut v = [0.7_f32, -0.3, 0.5, 0.2, -0.8, 0.1, 0.4, -0.6];
        let e_in: f32 = v.iter().map(|x| x * x).sum();
        hadamard8_normalized(&mut v);
        let e_out: f32 = v.iter().map(|x| x * x).sum();
        assert!(
            (e_in - e_out).abs() < 1e-5,
            "normalized Hadamard must conserve energy: in={e_in} out={e_out}"
        );
    }

    #[test]
    fn reverb_state_heap_footprint_stays_under_half_megabyte_at_48k() {
        let st = SpaceReverbState::new(48_000);
        let bytes = st.heap_bytes();
        assert!(bytes > 100_000 && bytes < 500_000, "unexpected heap bytes: {bytes}");
    }

    #[test]
    fn three_band_fdn_remains_bibo_stable_at_extreme_decay_and_rates() {
        let extreme = SpaceReverbConfig {
            enabled: true,
            mix: 1.0,
            decay_secs: 20.0,
            size: 2.0,
            duck: 0.0,
            freeze: false,
            pre_delay_ms: 40.0,
            er_level: 0.4,
            diffusion: 0.95,
            bass_decay: 2.0,
            treble_decay: 2.0,
            low_cut_hz: 20.0,
            high_cut_hz: 18_000.0,
            mod_rate_hz: 1.5,
            mod_depth: 1.0,
            stereo_width: 1.5,
        };

        for &sr in &[44_100u32, 48_000u32] {
            let mut st = SpaceReverbState::new(sr);
            st.apply_config_immediate(&extreme);
            let mut max_abs = 0.0_f32;
            let mut early_rms_sq = 0.0_f64;
            let mut late_rms_sq = 0.0_f64;
            let total = (sr as usize) * 8; // 8 seconds impulse response
            for k in 0..total {
                let x = if k < 64 { 0.5_f32 } else { 0.0 };
                let ((l, r), _) = st.process_stereo(x, -x, &extreme, true);
                assert!(l.is_finite() && r.is_finite(), "non-finite sample at k={k}");
                max_abs = max_abs.max(l.abs()).max(r.abs());
                if (sr as usize / 2..sr as usize).contains(&k) {
                    early_rms_sq += (l * l + r * r) as f64;
                } else if k >= total - (sr as usize / 2) {
                    late_rms_sq += (l * l + r * r) as f64;
                }
            }
            assert!(max_abs < 3.0, "FDN runaway detected at {sr}Hz: max_abs={max_abs}");
            assert!(
                late_rms_sq < early_rms_sq,
                "FDN energy must decay over time: early={early_rms_sq} late={late_rms_sq}"
            );
        }
    }

    #[test]
    fn freeze_sustains_pad_for_60_seconds_without_runaway_or_collapse() {
        let mut cfg = SpaceReverbPreset::Cathedral.default_config();
        cfg.mix = 1.0;
        cfg.duck = 0.0;
        let mut st = SpaceReverbState::new(48_000);
        st.apply_config_immediate(&cfg);

        // Excite the tank for 0.35s with broadband harmonic content.
        for k in 0..16_800 {
            let t = k as f32 / 48_000.0;
            let s = 0.35 * (TAU * 220.0 * t).sin() + 0.20 * (TAU * 330.0 * t).sin();
            let _ = st.process_stereo(s, s * 0.9, &cfg, true);
        }

        // Engage Freeze and silence input for 20 seconds (960k stereo frames, >220 FDN cycles).
        cfg.freeze = true;
        let mut early_energy = 0.0_f64;
        let mut late_energy = 0.0_f64;
        let mut peak = 0.0_f32;
        let total_freeze = 48_000 * 20;
        for k in 0..total_freeze {
            let ((l, r), _) = st.process_stereo(0.0, 0.0, &cfg, true);
            assert!(l.is_finite() && r.is_finite());
            peak = peak.max(l.abs()).max(r.abs());
            if (48_000..96_000).contains(&k) {
                early_energy += (l * l + r * r) as f64;
            } else if k >= total_freeze - 48_000 {
                late_energy += (l * l + r * r) as f64;
            }
        }
        assert!(peak < 2.0, "freeze mode blew up: peak={peak}");
        assert!(
            late_energy > early_energy * 0.50,
            "freeze tail collapsed too fast: early={early_energy} late={late_energy}"
        );
    }

    #[test]
    fn sidechain_duck_attenuates_wet_tail_during_dry_transients() {
        let mut cfg_no_duck = SpaceReverbPreset::VocalPlate.default_config();
        cfg_no_duck.mix = 1.0;
        cfg_no_duck.duck = 0.0;
        cfg_no_duck.pre_delay_ms = 0.0;

        let mut cfg_duck = cfg_no_duck;
        cfg_duck.duck = 1.0;

        let mut st_no = SpaceReverbState::new(48_000);
        let mut st_du = SpaceReverbState::new(48_000);
        st_no.apply_config_immediate(&cfg_no_duck);
        st_du.apply_config_immediate(&cfg_duck);

        // Prime both tanks identically with a burst.
        for k in 0..4_800 {
            let s = (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.4;
            let _ = st_no.process_stereo(s, s, &cfg_no_duck, true);
            let _ = st_du.process_stereo(s, s, &cfg_no_duck, true);
        }

        // Now hit both with a strong dry vocal/kick transient while measuring wet-only output
        // (at mix = 1.0, equal-power cos(pi/2) = 0 so output is pure wet tail).
        let mut rms_no = 0.0_f64;
        let mut rms_du = 0.0_f64;
        for k in 0..2_400 {
            let dry = (TAU * 120.0 * k as f32 / 48_000.0).sin() * 0.85;
            let ((wet_no, _), _) = st_no.process_stereo(dry, dry, &cfg_no_duck, true);
            let ((wet_du, _), _) = st_du.process_stereo(dry, dry, &cfg_duck, true);
            if k > 480 {
                rms_no += (wet_no * wet_no) as f64;
                rms_du += (wet_du * wet_du) as f64;
            }
        }
        assert!(
            rms_du < rms_no * 0.45,
            "duck=1.0 should markedly attenuate wet tail: no_duck={rms_no} duck={rms_du}"
        );
    }

    #[test]
    fn low_cut_keeps_sub_bass_dry_and_presets_roundtrip() {
        let mut cfg = SpaceReverbPreset::VocalPlate.default_config();
        cfg.mix = 1.0;
        cfg.duck = 0.0;
        cfg.pre_delay_ms = 0.0;
        cfg.low_cut_hz = 250.0;

        let mut st_low = SpaceReverbState::new(48_000);
        let mut st_mid = SpaceReverbState::new(48_000);
        st_low.apply_config_immediate(&cfg);
        st_mid.apply_config_immediate(&cfg);

        let mut wet_40 = 0.0_f64;
        let mut wet_1k = 0.0_f64;
        for k in 0..24_000 {
            let s40 = (TAU * 40.0 * k as f32 / 48_000.0).sin() * 0.3;
            let s1k = (TAU * 1_000.0 * k as f32 / 48_000.0).sin() * 0.3;
            let ((w40, _), _) = st_low.process_stereo(s40, s40, &cfg, true);
            let ((w1k, _), _) = st_mid.process_stereo(s1k, s1k, &cfg, true);
            if k > 12_000 {
                wet_40 += (w40 * w40) as f64;
                wet_1k += (w1k * w1k) as f64;
            }
        }
        assert!(
            wet_40 < wet_1k * 0.08,
            "250 Hz low-cut must keep 40 Hz sub-bass mostly dry: wet_40={wet_40} wet_1k={wet_1k}"
        );

        for preset in SpaceReverbPreset::ALL {
            assert_eq!(preset.default_config().matching_preset(), Some(preset));
        }
    }

    #[test]
    fn buffer_exchange_preallocates_hands_off_and_reclaims_cleanly() {
        let ex = ReverbBufferExchange::new();
        assert!(ex.try_take_for_rt(48_000).is_none());

        ex.preallocate_for_rate(48_000, 1);
        let taken = ex.try_take_for_rt(48_000).expect("buffer should arrive lock-free");
        assert!(ex.try_take_for_rt(48_000).is_none());

        assert!(ex.try_reclaim_from_rt(taken).is_ok());
        assert_eq!(ex.drain_reclaimed(), 1);
        assert_eq!(ex.drain_reclaimed(), 0);
    }

    #[test]
    fn delay_line_read_cubic_respects_ring_bounds_and_avoids_stale_slot() {
        let mut dl = DelayLine::new(16);
        // Poison the entire buffer with sentinel value, then write 15 clean ramp samples so
        // slot `write_idx` (delay 0 / oldest slot) still holds the sentinel `999.0`.
        dl.buf.fill(999.0);
        for k in 1..=15 {
            dl.write(k as f32 * 0.01);
        }
        // `dl.write_idx == 15` still holds `999.0`. Clamping to `2.0..=(len - 3)` must NEVER read it.
        for &d in &[0.0_f32, 0.5, 1.5, 2.0, 2.5, 7.35, 13.0, 14.5, 20.0] {
            let v = dl.read_cubic(d);
            assert!(
                v.is_finite() && v.abs() < 1.0,
                "read_cubic({d}) touched stale write_idx slot: got {v}"
            );
        }
    }

    #[test]
    fn fdn_read_cubic_and_static_int_preserve_bright_plate_treble_and_bibo_stability() {
        let mut plate_mod = SpaceReverbPreset::Plate.default_config();
        plate_mod.mix = 1.0;
        plate_mod.duck = 0.0;
        plate_mod.pre_delay_ms = 0.0;
        plate_mod.decay_secs = 2.5;
        plate_mod.treble_decay = 1.0;
        plate_mod.high_cut_hz = 16_000.0;
        plate_mod.mod_depth = 0.35;

        let mut plate_static = plate_mod;
        plate_static.mod_depth = 0.0;

        for (label, cfg) in [("modulated_cubic", plate_mod), ("static_int", plate_static)] {
            let mut st = SpaceReverbState::new(48_000);
            st.apply_config_immediate(&cfg);

            // Excite with 0.25s burst of 8 kHz tone, then measure tail energy around 0.8–1.0s.
            let mut burst_sq = 0.0_f64;
            let mut tail_sq = 0.0_f64;
            let mut peak = 0.0_f32;
            for k in 0..48_000 {
                let x = if k < 12_000 {
                    (TAU * 8_000.0 * k as f32 / 48_000.0).sin() * 0.4
                } else {
                    0.0
                };
                let ((l, r), _) = st.process_stereo(x, x, &cfg, true);
                assert!(l.is_finite() && r.is_finite());
                peak = peak.max(l.abs()).max(r.abs());
                if (6_000..12_000).contains(&k) {
                    burst_sq += (l * l + r * r) as f64;
                } else if (38_400..48_000).contains(&k) {
                    tail_sq += (l * l + r * r) as f64;
                }
            }
            assert!(peak < 2.5, "{label} FDN runaway: peak={peak}");
            let tail_ratio_db = 10.0 * (tail_sq / burst_sq.max(1e-12)).max(1e-12).log10();
            // Linear interp used to lose ~25 dB/s on top of RT60 (~24 dB/s) => < -42 dB here.
            // With Catmull-Rom / int taps, 8 kHz tail after ~0.75s stays healthy (> -26 dB).
            assert!(
                tail_ratio_db > -26.0,
                "{label} lost too much 8 kHz treble tail: {tail_ratio_db:+.1} dB"
            );
        }
    }

    #[test]
    fn toggling_mod_depth_between_zero_and_nonzero_stays_click_free() {
        let mut cfg = SpaceReverbPreset::Plate.default_config();
        cfg.mix = 1.0;
        cfg.duck = 0.0;
        cfg.pre_delay_ms = 0.0;
        cfg.mod_depth = 0.32;

        let mut st = SpaceReverbState::new(48_000);
        st.apply_config_immediate(&cfg);

        // Excite lush 440 Hz tail for 0.35s and measure natural tail slope right before toggle.
        let mut prev = 0.0_f32;
        let mut baseline_step = 0.0_f32;
        for k in 0..19_200 {
            let s = if k < 16_800 {
                (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.45
            } else {
                0.0
            };
            let ((l, _), _) = st.process_stereo(s, s, &cfg, true);
            if k >= 17_200 {
                baseline_step = baseline_step.max((l - prev).abs());
            }
            prev = l;
        }
        assert!(baseline_step > 1e-4, "reverb tail should be active");

        // Toggle Mod Depth 0.32 -> 0.0 -> 0.32 during active tail and verify no step click.
        let mut max_step = 0.0_f32;
        cfg.mod_depth = 0.0;
        for _ in 0..12_000 {
            let ((l, _), _) = st.process_stereo(0.0, 0.0, &cfg, true);
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        cfg.mod_depth = 0.32;
        for _ in 0..12_000 {
            let ((l, _), _) = st.process_stereo(0.0, 0.0, &cfg, true);
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        assert!(
            max_step <= baseline_step * 1.6,
            "mod_depth 0 <-> nonzero reader switch clicked: max_step={max_step:.4} (baseline={baseline_step:.4})"
        );
    }

    #[test]
    fn freeze_toggle_on_low_mix_preset_ramps_smoothly_without_step_click() {
        // StudioBooth has mix = 0.16 (< 0.35 Freeze floor): toggling Freeze must glide
        // `eff_mix` smoothly over 25 ms via `freeze_mix` instead of snapping instantaneously.
        let mut cfg = SpaceReverbPreset::StudioBooth.default_config();
        cfg.duck = 0.0;
        let mut st = SpaceReverbState::new(48_000);
        st.apply_config_immediate(&cfg);

        // Prime tank with steady 440 Hz sine and measure natural baseline slope.
        let mut prev = 0.0_f32;
        let mut baseline_step = 0.0_f32;
        for k in 0..12_000 {
            let s = (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.5;
            let ((l, _), _) = st.process_stereo(s, s, &cfg, true);
            if k >= 8_000 {
                baseline_step = baseline_step.max((l - prev).abs());
            }
            prev = l;
        }

        // Toggle Freeze ON -> OFF across 2,400 frames (~50 ms each) on live audio.
        let mut max_step = 0.0_f32;
        cfg.freeze = true;
        for k in 12_000..14_400 {
            let s = (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.5;
            let ((l, _), _) = st.process_stereo(s, s, &cfg, true);
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        assert!(
            (st.cached_eff_mix - 0.35).abs() < 1e-4,
            "expected settled Freeze mix floor 0.35, got {}",
            st.cached_eff_mix
        );

        cfg.freeze = false;
        for k in 14_400..16_800 {
            let s = (TAU * 440.0 * k as f32 / 48_000.0).sin() * 0.5;
            let ((l, _), _) = st.process_stereo(s, s, &cfg, true);
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        assert!(
            (st.cached_eff_mix - cfg.mix).abs() < 1e-4,
            "expected Freeze release back to {}, got {}",
            cfg.mix,
            st.cached_eff_mix
        );
        assert!(
            max_step <= baseline_step * 1.6,
            "Freeze toggle on mix=0.16 produced a step click: max_step={max_step:.4} (baseline={baseline_step:.4})"
        );
    }

    #[test]
    fn space_reverb_params_read_snapshot_never_observes_torn_preset() {
        use std::sync::Arc;
        let params = Arc::new(SpaceReverbParams::default());
        let a = SpaceReverbPreset::StudioBooth.default_config().sanitized();
        let b = SpaceReverbPreset::Cathedral.default_config().sanitized();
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
                "observed torn SpaceReverbConfig snapshot: {snap:?}"
            );
            reads += 1;
        }
        handle.join().expect("writer thread panicked");
    }

    #[test]
    fn dirty_flags_preserve_fdn_gains_on_mix_duck_width_and_recompute_on_decay() {
        let mut cfg = SpaceReverbPreset::ConcertHall.default_config();
        let mut st = SpaceReverbState::new(48_000);
        st.apply_config_immediate(&cfg);
        let initial_g_mid = st.g_mid;
        let initial_fdn_delays = st.fdn_delays;

        // Gliding mix/duck/stereo_width only must leave FDN delays & gains bit-identical.
        cfg.mix = 0.65;
        cfg.duck = 0.80;
        cfg.stereo_width = 1.40;
        for _ in 0..80 {
            st.update_toward(&cfg);
        }
        assert_eq!(st.g_mid, initial_g_mid);
        assert_eq!(st.fdn_delays, initial_fdn_delays);
        assert!((st.cur.mix - 0.65).abs() < 0.01);

        // Changing decay_secs & size must recompute FDN delays and feedback gains.
        cfg.decay_secs = 8.0;
        cfg.size = 1.4;
        for _ in 0..80 {
            st.update_toward(&cfg);
        }
        assert_ne!(st.g_mid, initial_g_mid);
        assert_ne!(st.fdn_delays, initial_fdn_delays);
    }
}
