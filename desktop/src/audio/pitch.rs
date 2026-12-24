// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust lock-free WSOLA time-stretcher + Cubic Hermite pitch resampler
//! so playback **Speed** (`0.5×..=2.0×`) and **Pitch** (`-12..=+12 st`) are
//! adjusted independently without relying on `rodio::Player::set_speed`.
//!
//! Architecture:
//! - Stage 1 (`WSOLA`): Waveform-Similarity Overlap-Add time-stretches input frames
//!   by `stretch = speed / pitch_ratio`, locking grain phase onto the previous grain's
//!   natural continuation tail via energy-normalized cross-correlation so periodic
//!   waveforms never cancel out or buzz at grain boundaries.
//! - Stage 2 (`PitchResampler`): 4-point Catmull-Rom cubic Hermite interpolation
//!   with a 4th-order Butterworth IIR anti-aliasing prefilter for upward pitch shifts,
//!   consuming `pitch_ratio * player_nudge` Stage-1 frames per output frame at constant rate.
//! - Keeping `rodio::Player` speed fixed at `1.0` ensures pitch shifts work live on
//!   all codecs (including `Ogg/Opus` where `current_span_len()` is `None`) with exact
//!   `Player::get_pos()` timing and zero `rodio::SampleRateConverter` aliasing/overflow.
//! - When both `stretch` and `pitch_ratio * player_nudge` are `~1.0`, runs in
//!   bit-exact, zero-allocation direct passthrough mode.

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;

const PITCH_RECLAIM_CHANNEL_CAP: usize = 16;
const AA_BUTTERWORTH_Q1: f64 = 0.541_196_100_146_197;
const AA_BUTTERWORTH_Q2: f64 = 1.306_562_964_876_376_6;
const AA_DENORMAL_GUARD: f64 = 1e-20;

#[derive(Clone, Copy)]
struct AaBiquadCoefs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Default for AaBiquadCoefs {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

/// Direct Form I biquad state: stores pure input/output samples (`x1, x2, y1, y2`)
/// independent of filter coefficients, so both live pitch-slider cutoff updates and
/// primed activation on non-zero signals remain click-free without DF-II state transients.
#[derive(Clone, Copy, Default)]
pub(crate) struct AaBiquadState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl AaBiquadState {
    #[inline]
    fn prime(&mut self, x: f64) {
        self.x1 = x;
        self.x2 = x;
        self.y1 = x;
        self.y2 = x;
    }

    #[inline]
    fn process(&mut self, x: f64, c: &AaBiquadCoefs) -> f64 {
        let y = c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    #[inline]
    fn flush_denormals(&mut self) {
        for v in [&mut self.x1, &mut self.x2, &mut self.y1, &mut self.y2] {
            if v.abs() < AA_DENORMAL_GUARD {
                *v = 0.0;
            }
        }
    }
}

fn design_aa_lowpass(fc_hz: f64, q: f64, sample_rate: f64) -> AaBiquadCoefs {
    let fc = fc_hz.clamp(200.0, sample_rate * 0.45);
    let w0 = std::f64::consts::TAU * fc / sample_rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q);
    let a0 = 1.0 + alpha;
    let one_minus_cos = 1.0 - cos;
    AaBiquadCoefs {
        b0: (one_minus_cos * 0.5) / a0,
        b1: one_minus_cos / a0,
        b2: (one_minus_cos * 0.5) / a0,
        a1: (-2.0 * cos) / a0,
        a2: (1.0 - alpha) / a0,
    }
}

/// Retired WSOLA or resampler scratch buffers moved off the real-time audio thread
/// via a bounded `std::sync::mpsc::sync_channel(16)` so `free()` never runs inside
/// the CPAL/WASAPI/CoreAudio callback.
pub(crate) enum PitchReclaimPacket {
    Ola {
        window: Vec<f32>,
        overlap: Vec<f32>,
        ref_tail_mono: Vec<f32>,
        in_mono: Vec<f32>,
        pref_sq: Vec<f32>,
        in_buf: VecDeque<f32>,
        out_buf: VecDeque<f32>,
    },
    Resamp {
        frame_scratch: Vec<f32>,
        aa_extra: Vec<[AaBiquadState; 2]>,
        resamp_ring: VecDeque<f32>,
        resamp_out: VecDeque<f32>,
    },
}

/// Lock-free RT-to-background buffer reclaimer for `TimePitchSource`, backed by
/// `std::sync::mpsc::sync_channel(16)` (zero new crate dependencies).
///
/// Each `TimePitchSource` clones its own `SyncSender` off-thread during construction
/// and calls non-blocking `try_send` on the audio thread; `AudioEngine` drains and
/// drops retired allocations off-thread in `service_fx_buffers()`.
pub struct PitchBufferReclaimer {
    tx_factory: Mutex<SyncSender<PitchReclaimPacket>>,
    rx: Mutex<Receiver<PitchReclaimPacket>>,
}

impl Default for PitchBufferReclaimer {
    fn default() -> Self {
        Self::new()
    }
}

impl PitchBufferReclaimer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel(PITCH_RECLAIM_CHANNEL_CAP);
        Self {
            tx_factory: Mutex::new(tx),
            rx: Mutex::new(rx),
        }
    }

    /// Off-thread: clones a dedicated bounded sender for a newly created `TimePitchSource`.
    pub(crate) fn sender(&self) -> SyncSender<PitchReclaimPacket> {
        self.tx_factory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Off-thread: drops all retired WSOLA/resampler buffers returned by audio threads.
    pub fn drain_reclaimed(&self) -> usize {
        let mut dropped = 0usize;
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        while rx.try_recv().is_ok() {
            dropped += 1;
        }
        dropped
    }
}

/// Lock-free atomic speed & pitch parameters shared between UI and audio output threads.
pub struct TimePitchParams {
    speed_bits: AtomicU32,
    pitch_semitones_bits: AtomicU32,
    pitch_ratio_bits: AtomicU32,
    stretch_bits: AtomicU32,
    passthrough: AtomicBool,
    param_gen: AtomicU64,
}

impl Default for TimePitchParams {
    fn default() -> Self {
        Self {
            speed_bits: AtomicU32::new(1.0f32.to_bits()),
            pitch_semitones_bits: AtomicU32::new(0.0f32.to_bits()),
            pitch_ratio_bits: AtomicU32::new(1.0f32.to_bits()),
            stretch_bits: AtomicU32::new(1.0f32.to_bits()),
            passthrough: AtomicBool::new(true),
            param_gen: AtomicU64::new(0),
        }
    }
}

impl TimePitchParams {
    fn recompute_cached(&self) {
        let pitch_ratio = 2.0_f32.powf(self.pitch_semitones() / 12.0).clamp(0.25, 4.0);
        let stretch = (self.speed() / pitch_ratio).clamp(0.25, 4.0);
        self.pitch_ratio_bits
            .store(pitch_ratio.to_bits(), Ordering::Relaxed);
        self.stretch_bits
            .store(stretch.to_bits(), Ordering::Relaxed);
        self.passthrough.store(
            (stretch - 1.0).abs() < 0.005 && (pitch_ratio - 1.0).abs() < 0.0005,
            Ordering::Relaxed,
        );
        self.param_gen.fetch_add(1, Ordering::Release);
    }

    pub fn set_speed(&self, speed: f32) {
        let clamped = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        self.speed_bits.store(clamped.to_bits(), Ordering::Relaxed);
        self.recompute_cached();
    }

    pub fn set_pitch_semitones(&self, semitones: f32) {
        let clamped = if semitones.is_finite() {
            semitones.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        self.pitch_semitones_bits
            .store(clamped.to_bits(), Ordering::Relaxed);
        self.recompute_cached();
    }

    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Ordering::Relaxed)).clamp(0.5, 2.0)
    }

    pub fn pitch_semitones(&self) -> f32 {
        f32::from_bits(self.pitch_semitones_bits.load(Ordering::Relaxed)).clamp(-12.0, 12.0)
    }

    /// Cached frequency multiplier `2^(semitones / 12)`.
    pub fn pitch_ratio(&self) -> f32 {
        f32::from_bits(self.pitch_ratio_bits.load(Ordering::Relaxed)).clamp(0.25, 4.0)
    }

    /// Cached time-stretch factor for the WSOLA stage (`speed / pitch_ratio`).
    pub fn stretch_ratio(&self) -> f32 {
        f32::from_bits(self.stretch_bits.load(Ordering::Relaxed)).clamp(0.25, 4.0)
    }

    pub fn is_passthrough(&self) -> bool {
        self.passthrough.load(Ordering::Relaxed)
    }

    #[inline]
    pub(crate) fn generation(&self) -> u64 {
        self.param_gen.load(Ordering::Acquire)
    }
}

#[inline]
fn sanitize_sample(s: f32) -> f32 {
    if s.is_finite() {
        s
    } else {
        0.0
    }
}

#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

#[inline]
fn frame_mono(slice: &[f32], frame_idx: usize, ch: usize) -> f32 {
    let base = frame_idx * ch;
    let mut sum = 0.0f32;
    for c in 0..ch {
        sum += slice[base + c];
    }
    sum / ch as f32
}

#[inline]
fn cross_corr_step(
    ref_mono: &[f32],
    in_mono: &[f32],
    rel_start: usize,
    cmp_frames: usize,
    stride: usize,
    e_ref: f32,
    e_cand: f32,
) -> f32 {
    if e_cand <= 1e-10 {
        return -1.0;
    }
    let mut dot = 0.0f32;
    let mut f = 0usize;
    while f < cmp_frames {
        dot += ref_mono[f] * in_mono[rel_start + f];
        f += stride;
    }
    let scaled_ref = if stride > 1 {
        e_ref / stride as f32
    } else {
        e_ref
    };
    let scaled_cand = if stride > 1 {
        e_cand / stride as f32
    } else {
        e_cand
    };
    let denom = (scaled_ref * scaled_cand).max(1e-12);
    dot * dot.abs() / denom
}

/// Real-time lock-free WSOLA time-stretcher + Cubic Hermite pitch resampler wrapping any `Source`.
pub struct TimePitchSource<S: Source> {
    inner: S,
    params: Arc<TimePitchParams>,
    nudge_bits: Option<Arc<AtomicU32>>,
    channels: usize,
    sample_rate: u32,
    win_frames: usize,
    hop_out: usize,
    seek_radius: usize,
    window: Vec<f32>,
    in_buf: VecDeque<f32>,
    overlap: Vec<f32>,
    ref_tail_mono: Vec<f32>,
    in_mono: Vec<f32>,
    pref_sq: Vec<f32>,
    has_overlap_tail: bool,
    out_buf: VecDeque<f32>,
    in_eof: bool,
    next_nominal_in: f64,
    // Stage 2 (Cubic Hermite Pitch / AutoMix Resampler) buffers (lazy-allocated)
    frame_scratch: Vec<f32>,
    aa_coefs: [AaBiquadCoefs; 2],
    aa_state: [[AaBiquadState; 2]; 2],
    aa_extra: Vec<[AaBiquadState; 2]>,
    aa_active: bool,
    aa_primed: bool,
    aa_last_ratio: f32,
    resamp_ring: VecDeque<f32>,
    resamp_out: VecDeque<f32>,
    resamp_pos: f64,
    resamp_initialized: bool,
    resamp_eof: bool,
    resamp_tail_frames: usize,
    cached_wsola_bypass: bool,
    cached_resample_ratio: f32,
    last_param_gen: u64,
    check_counter: u8,
    reclaim_tx: Option<SyncSender<PitchReclaimPacket>>,
    ola_reclaim_deferred: bool,
    resamp_reclaim_deferred: bool,
}

impl<S: Source> TimePitchSource<S> {
    /// Standalone constructor without off-thread reclaimer (used by DSP benchmarks and unit tests).
    #[allow(dead_code)]
    pub fn new(inner: S, params: Arc<TimePitchParams>) -> Self {
        Self::with_nudge_and_reclaimer(inner, params, None, None)
    }

    pub(crate) fn with_nudge_and_reclaimer(
        inner: S,
        params: Arc<TimePitchParams>,
        nudge_bits: Option<Arc<AtomicU32>>,
        reclaim_tx: Option<SyncSender<PitchReclaimPacket>>,
    ) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let sample_rate = inner.sample_rate().get();
        // ~40ms periodic Hann window (even length => hop_out = win_frames / 2 sums to exact 1.0).
        // ±12ms WSOLA search radius spans a full cycle down to ~41 Hz bass fundamentals.
        // All buffers allocate lazily on first non-1.0x use and move off-thread for reclamation
        // in passthrough without calling `shrink_to_fit()` / `free()` on the audio callback thread.
        let win_frames = (((sample_rate as usize) * 40 / 1000).clamp(512, 4096)) & !1;
        let hop_out = win_frames / 2;
        let seek_radius = ((sample_rate as usize) * 12 / 1000).clamp(128, 768);
        let resample_ratio = Self::compute_resample_ratio(&params, nudge_bits.as_deref());
        let wsola_bypass = Self::is_wsola_bypass(params.stretch_ratio());
        let last_param_gen = params.generation();

        let mut src = Self {
            inner,
            params,
            nudge_bits,
            channels,
            sample_rate,
            win_frames,
            hop_out,
            seek_radius,
            window: Vec::new(),
            in_buf: VecDeque::new(),
            overlap: Vec::new(),
            ref_tail_mono: Vec::new(),
            in_mono: Vec::new(),
            pref_sq: Vec::new(),
            has_overlap_tail: false,
            out_buf: VecDeque::new(),
            in_eof: false,
            next_nominal_in: 0.0,
            frame_scratch: Vec::new(),
            aa_coefs: [AaBiquadCoefs::default(); 2],
            aa_state: [[AaBiquadState::default(); 2]; 2],
            aa_extra: Vec::new(),
            aa_active: false,
            aa_primed: false,
            aa_last_ratio: 0.0,
            resamp_ring: VecDeque::new(),
            resamp_out: VecDeque::new(),
            resamp_pos: 0.0,
            resamp_initialized: false,
            resamp_eof: false,
            resamp_tail_frames: 0,
            cached_wsola_bypass: wsola_bypass,
            cached_resample_ratio: resample_ratio,
            last_param_gen,
            check_counter: 0,
            reclaim_tx,
            ola_reclaim_deferred: false,
            resamp_reclaim_deferred: false,
        };
        // Pre-allocate DSP scratch buffers off the audio callback thread ONLY when
        // speed/pitch/beat-match is already active at source construction, keeping
        // 0 B heap allocation in default 1.0x / 0 st passthrough.
        if !wsola_bypass {
            src.ensure_ola_buffers();
        }
        if !Self::is_resamp_bypass(resample_ratio) {
            src.ensure_resamp_buffers();
        }
        src
    }

    #[inline]
    fn compute_resample_ratio(params: &TimePitchParams, nudge_bits: Option<&AtomicU32>) -> f32 {
        let nudge = nudge_bits
            .map(|a| f32::from_bits(a.load(Ordering::Relaxed)))
            .filter(|n| n.is_finite())
            .map(|n| n.clamp(0.85, 1.18))
            .unwrap_or(1.0);
        (params.pitch_ratio() * nudge).clamp(0.25, 4.0)
    }

    #[inline]
    fn is_wsola_bypass(stretch: f32) -> bool {
        (stretch - 1.0).abs() < 0.005
    }

    #[inline]
    fn is_resamp_bypass(resample_ratio: f32) -> bool {
        (resample_ratio - 1.0).abs() < 0.0005
    }

    #[inline]
    fn refresh_params(&mut self) {
        self.last_param_gen = self.params.generation();
        if self.nudge_bits.is_none() && self.params.is_passthrough() {
            self.cached_wsola_bypass = true;
            self.cached_resample_ratio = 1.0;
            return;
        }
        let stretch = self.params.stretch_ratio();
        self.cached_wsola_bypass = Self::is_wsola_bypass(stretch);
        self.cached_resample_ratio =
            Self::compute_resample_ratio(&self.params, self.nudge_bits.as_deref());
    }

    fn ensure_ola_buffers(&mut self) {
        self.ola_reclaim_deferred = false;
        if self.window.is_empty() {
            self.window = (0..self.win_frames)
                .map(|i| 0.5 * (1.0 - (TAU * i as f32 / self.win_frames as f32).cos()))
                .collect();
            self.overlap.resize(self.hop_out * self.channels, 0.0);
            self.ref_tail_mono.resize(self.hop_out, 0.0);
            let max_span_frames = self.seek_radius * 2 + self.hop_out;
            self.in_mono.reserve(max_span_frames);
            self.pref_sq.reserve(max_span_frames + 1);
            // +2 frames headroom absorbs fractional `next_nominal_in >= 0.5` rounding to
            // `seek_radius + 1` in `produce_grain` so `fill_input` never reallocates on RT thread.
            self.in_buf
                .reserve((self.win_frames + self.seek_radius * 2 + 2) * self.channels);
            self.out_buf.reserve(self.hop_out * self.channels * 2);
        }
    }

    #[inline]
    fn has_ola_capacity(&self) -> bool {
        self.window.capacity() > 0
            || self.overlap.capacity() > 0
            || self.ref_tail_mono.capacity() > 0
            || self.in_mono.capacity() > 0
            || self.pref_sq.capacity() > 0
            || self.in_buf.capacity() > 0
            || self.out_buf.capacity() > 0
    }

    fn restore_ola_packet(&mut self, packet: PitchReclaimPacket) {
        if let PitchReclaimPacket::Ola {
            window,
            overlap,
            ref_tail_mono,
            in_mono,
            pref_sq,
            in_buf,
            out_buf,
        } = packet
        {
            self.window = window;
            self.overlap = overlap;
            self.ref_tail_mono = ref_tail_mono;
            self.in_mono = in_mono;
            self.pref_sq = pref_sq;
            self.in_buf = in_buf;
            self.out_buf = out_buf;
        }
    }

    fn release_ola_buffers(&mut self) {
        if !self.in_buf.is_empty() || !self.out_buf.is_empty() || !self.has_ola_capacity() {
            return;
        }
        self.has_overlap_tail = false;
        self.next_nominal_in = 0.0;

        let Some(ref tx) = self.reclaim_tx else {
            if !self.window.is_empty() {
                self.window.clear();
                self.overlap.clear();
                self.ref_tail_mono.clear();
                self.in_mono.clear();
                self.pref_sq.clear();
            }
            return;
        };
        if self.ola_reclaim_deferred && self.check_counter != 0 {
            return;
        }

        let packet = PitchReclaimPacket::Ola {
            window: std::mem::take(&mut self.window),
            overlap: std::mem::take(&mut self.overlap),
            ref_tail_mono: std::mem::take(&mut self.ref_tail_mono),
            in_mono: std::mem::take(&mut self.in_mono),
            pref_sq: std::mem::take(&mut self.pref_sq),
            in_buf: std::mem::take(&mut self.in_buf),
            out_buf: std::mem::take(&mut self.out_buf),
        };
        match tx.try_send(packet) {
            Ok(()) => {
                self.ola_reclaim_deferred = false;
            }
            Err(TrySendError::Full(pkt)) => {
                // Reclaim queue temporarily full: park buffers back without dropping/freeing
                // on the RT audio thread and retry periodically once the watcher drains it.
                self.restore_ola_packet(pkt);
                self.ola_reclaim_deferred = true;
            }
            Err(TrySendError::Disconnected(pkt)) => {
                self.restore_ola_packet(pkt);
                self.window.clear();
                self.overlap.clear();
                self.ref_tail_mono.clear();
                self.in_mono.clear();
                self.pref_sq.clear();
                self.reclaim_tx = None;
                self.ola_reclaim_deferred = false;
            }
        }
    }

    fn reset_aa_filter(&mut self) {
        self.aa_state = [[AaBiquadState::default(); 2]; 2];
        for ch_st in &mut self.aa_extra {
            *ch_st = [AaBiquadState::default(); 2];
        }
        self.aa_active = false;
        self.aa_primed = false;
        self.aa_last_ratio = 0.0;
    }

    fn flush_aa_denormals(&mut self) {
        for ch_st in &mut self.aa_state {
            ch_st[0].flush_denormals();
            ch_st[1].flush_denormals();
        }
        for ch_st in &mut self.aa_extra {
            ch_st[0].flush_denormals();
            ch_st[1].flush_denormals();
        }
    }

    /// Configures the 4th-order Butterworth anti-aliasing lowpass whenever pitching upward
    /// (`resample_ratio > 1.02`), returning whether the prefilter is active.
    #[inline]
    fn update_aa_filter(&mut self, resample_ratio: f32) -> bool {
        if resample_ratio <= 1.02 {
            if self.aa_active {
                self.reset_aa_filter();
            }
            return false;
        }
        if !self.aa_active || (resample_ratio - self.aa_last_ratio).abs() > 0.005 {
            if !self.aa_active {
                self.aa_primed = false;
            }
            let sr = f64::from(self.sample_rate.max(8_000));
            let fc = (0.40 * sr / f64::from(resample_ratio)).clamp(0.08 * sr, 0.44 * sr);
            self.aa_coefs = [
                design_aa_lowpass(fc, AA_BUTTERWORTH_Q1, sr),
                design_aa_lowpass(fc, AA_BUTTERWORTH_Q2, sr),
            ];
            self.aa_active = true;
            self.aa_last_ratio = resample_ratio;
        }
        true
    }

    fn ensure_resamp_buffers(&mut self) {
        self.resamp_reclaim_deferred = false;
        let ch = self.channels;
        if self.resamp_ring.capacity() == 0 {
            self.resamp_ring.reserve(4 * ch);
            self.resamp_out.reserve(ch * 4);
        }
        if self.frame_scratch.len() != ch {
            self.frame_scratch.resize(ch, 0.0);
        }
        if ch > 2 && self.aa_extra.len() != ch - 2 {
            self.aa_extra.resize(ch - 2, [AaBiquadState::default(); 2]);
        }
    }

    #[inline]
    fn has_resamp_capacity(&self) -> bool {
        self.frame_scratch.capacity() > 0
            || self.aa_extra.capacity() > 0
            || self.resamp_ring.capacity() > 0
            || self.resamp_out.capacity() > 0
    }

    fn restore_resamp_packet(&mut self, packet: PitchReclaimPacket) {
        if let PitchReclaimPacket::Resamp {
            frame_scratch,
            aa_extra,
            resamp_ring,
            resamp_out,
        } = packet
        {
            self.frame_scratch = frame_scratch;
            self.aa_extra = aa_extra;
            self.resamp_ring = resamp_ring;
            self.resamp_out = resamp_out;
        }
    }

    fn release_resamp_buffers(&mut self) {
        if !self.resamp_out.is_empty()
            || !self.resamp_ring.is_empty()
            || !self.has_resamp_capacity()
        {
            return;
        }
        self.reset_aa_filter();
        self.resamp_pos = 0.0;
        self.resamp_initialized = false;
        self.resamp_eof = false;
        self.resamp_tail_frames = 0;

        let Some(ref tx) = self.reclaim_tx else {
            if !self.frame_scratch.is_empty() || !self.aa_extra.is_empty() {
                self.frame_scratch.clear();
                self.aa_extra.clear();
            }
            return;
        };
        if self.resamp_reclaim_deferred && self.check_counter != 0 {
            return;
        }

        let packet = PitchReclaimPacket::Resamp {
            frame_scratch: std::mem::take(&mut self.frame_scratch),
            aa_extra: std::mem::take(&mut self.aa_extra),
            resamp_ring: std::mem::take(&mut self.resamp_ring),
            resamp_out: std::mem::take(&mut self.resamp_out),
        };
        match tx.try_send(packet) {
            Ok(()) => {
                self.resamp_reclaim_deferred = false;
            }
            Err(TrySendError::Full(pkt)) => {
                self.restore_resamp_packet(pkt);
                self.resamp_reclaim_deferred = true;
            }
            Err(TrySendError::Disconnected(pkt)) => {
                self.restore_resamp_packet(pkt);
                self.frame_scratch.clear();
                self.aa_extra.clear();
                self.reclaim_tx = None;
                self.resamp_reclaim_deferred = false;
            }
        }
    }

    fn fill_input(&mut self, needed_samples: usize) {
        while !self.in_eof && self.in_buf.len() < needed_samples {
            match self.inner.next() {
                Some(s) => self.in_buf.push_back(sanitize_sample(s)),
                None => self.in_eof = true,
            }
        }
    }

    fn advance_input_window(&mut self) {
        let ch = self.channels;
        let keep_from =
            (self.next_nominal_in.floor() as isize - self.seek_radius as isize).max(0) as usize;
        if keep_from == 0 {
            return;
        }
        let avail_frames = self.in_buf.len() / ch;
        let drain_frames = keep_from.min(avail_frames);
        self.in_buf.drain(..drain_frames * ch);
        let mut remaining_skip_samples = (keep_from - drain_frames) * ch;
        while remaining_skip_samples > 0 && !self.in_eof {
            if self.inner.next().is_some() {
                remaining_skip_samples -= 1;
            } else {
                self.in_eof = true;
            }
        }
        self.next_nominal_in = (self.next_nominal_in - keep_from as f64).max(0.0);
    }

    /// Coarse-to-fine energy-normalized cross-correlation locating the frame start in
    /// `[lo..=hi]` that best matches `self.ref_tail_mono` over `cmp_frames`.
    fn find_best_offset(
        &mut self,
        lo: usize,
        hi: usize,
        target: usize,
        cmp_frames: usize,
    ) -> usize {
        if lo >= hi || cmp_frames == 0 {
            return lo;
        }
        let mut e_ref = 0.0f32;
        for &r in &self.ref_tail_mono[..cmp_frames] {
            e_ref += r * r;
        }
        if e_ref <= 1e-8 {
            return target.clamp(lo, hi);
        }

        let ch = self.channels;
        let span_frames = (hi - lo) + cmp_frames;
        let slice = self.in_buf.make_contiguous();
        self.in_mono.clear();
        self.in_mono.reserve(span_frames);
        self.pref_sq.clear();
        self.pref_sq.reserve(span_frames + 1);
        self.pref_sq.push(0.0);
        let mut acc = 0.0f32;
        for f in 0..span_frames {
            let m = frame_mono(slice, lo + f, ch);
            self.in_mono.push(m);
            acc += m * m;
            self.pref_sq.push(acc);
        }

        let radius = self.seek_radius.max(1) as f32;
        let ref_slice = &self.ref_tail_mono[..cmp_frames];
        let in_mono = &self.in_mono;
        let pref_sq = &self.pref_sq;

        let mut best_coarse = target.clamp(lo, hi);
        let mut best_score = f32::NEG_INFINITY;
        let mut cand = lo;
        while cand <= hi {
            let rel = cand - lo;
            let e_cand = pref_sq[rel + cmp_frames] - pref_sq[rel];
            let penalty = 1e-4 * ((cand as isize - target as isize).unsigned_abs() as f32 / radius);
            let score =
                cross_corr_step(ref_slice, in_mono, rel, cmp_frames, 4, e_ref, e_cand) - penalty;
            if score > best_score {
                best_score = score;
                best_coarse = cand;
            }
            cand += 4;
        }

        let fine_lo = best_coarse.saturating_sub(4).max(lo);
        let fine_hi = (best_coarse + 4).min(hi);
        let mut best_f = best_coarse;
        let mut best_fine = f32::NEG_INFINITY;
        for f in fine_lo..=fine_hi {
            let rel = f - lo;
            let e_cand = pref_sq[rel + cmp_frames] - pref_sq[rel];
            let penalty = 1e-4 * ((f as isize - target as isize).unsigned_abs() as f32 / radius);
            let score =
                cross_corr_step(ref_slice, in_mono, rel, cmp_frames, 1, e_ref, e_cand) - penalty;
            if score > best_fine {
                best_fine = score;
                best_f = f;
            }
        }
        best_f
    }

    fn store_tail(&mut self, tail_start: usize, cmp_frames: usize) {
        let ch = self.channels;
        let slice = self.in_buf.make_contiguous();
        for f in 0..self.hop_out {
            let w = self.window[self.hop_out + f];
            let src_f = tail_start + f;
            for c in 0..ch {
                let sample = slice.get(src_f * ch + c).copied().unwrap_or(0.0);
                self.overlap[f * ch + c] = sample * w;
            }
            self.ref_tail_mono[f] = if f < cmp_frames && (src_f + 1) * ch <= slice.len() {
                frame_mono(slice, src_f, ch)
            } else {
                0.0
            };
        }
        self.has_overlap_tail = true;
    }

    fn flush_remaining_tail(&mut self, avail_frames: usize) -> bool {
        let ch = self.channels;
        let overlap_n = avail_frames.min(self.hop_out);
        for f in 0..overlap_n {
            let w = self.window[f];
            for c in 0..ch {
                let s = self.in_buf.pop_front().unwrap_or(0.0);
                self.out_buf.push_back(self.overlap[f * ch + c] + s * w);
            }
        }
        for f in overlap_n..self.hop_out {
            for c in 0..ch {
                self.out_buf.push_back(self.overlap[f * ch + c]);
            }
        }
        self.in_buf.clear();
        self.overlap.fill(0.0);
        self.has_overlap_tail = false;
        self.next_nominal_in = 0.0;
        !self.out_buf.is_empty()
    }

    /// Emits one phase-aligned grain matching `self.overlap`'s tail into `self.out_buf` and
    /// drains `in_buf` right up to `best_f + hop_out`, so passthrough resumes at exact phase.
    fn produce_passthrough_exit_bridge(&mut self) -> bool {
        if !self.has_overlap_tail {
            return false;
        }
        let ch = self.channels;
        let target_f = self.next_nominal_in.round().max(0.0) as isize;
        let search_lo = (target_f - self.seek_radius as isize).max(0) as usize;
        let search_hi = (target_f + self.seek_radius as isize).max(0) as usize;
        self.fill_input((search_hi + self.hop_out) * ch);

        let avail_frames = self.in_buf.len() / ch;
        if avail_frames < self.hop_out {
            return self.flush_remaining_tail(avail_frames);
        }

        let hi = search_hi.min(avail_frames - self.hop_out);
        let lo = search_lo.min(hi);
        let target = (target_f as usize).clamp(lo, hi);
        let best_f = self.find_best_offset(lo, hi, target, self.hop_out);

        {
            let slice = self.in_buf.make_contiguous();
            for f in 0..self.hop_out {
                let w = self.window[f];
                for c in 0..ch {
                    let s = slice[(best_f + f) * ch + c];
                    self.out_buf.push_back(self.overlap[f * ch + c] + s * w);
                }
            }
        }
        self.in_buf.drain(..(best_f + self.hop_out) * ch);
        self.overlap.fill(0.0);
        self.has_overlap_tail = false;
        self.next_nominal_in = 0.0;
        true
    }

    fn produce_grain(&mut self, stretch: f32) -> bool {
        self.ensure_ola_buffers();
        let ch = self.channels;

        // First grain entering WSOLA from passthrough/start: emit `hop_out` at unity gain so
        // amplitude never dips toward 0.0 against an empty overlap buffer.
        if !self.has_overlap_tail {
            self.fill_input(self.win_frames * ch);
            let avail_frames = self.in_buf.len() / ch;
            if avail_frames == 0 {
                return false;
            }
            if avail_frames < self.win_frames && self.in_eof {
                while let Some(s) = self.in_buf.pop_front() {
                    self.out_buf.push_back(s);
                }
                return !self.out_buf.is_empty();
            }

            {
                let slice = self.in_buf.make_contiguous();
                self.out_buf.extend(&slice[..self.hop_out * ch]);
            }
            self.store_tail(self.hop_out, self.hop_out);
            self.next_nominal_in = f64::from(self.hop_out as u32) * f64::from(stretch);
            self.advance_input_window();
            return true;
        }

        let target_f = self.next_nominal_in.round().max(0.0) as isize;
        let search_lo = (target_f - self.seek_radius as isize).max(0) as usize;
        let search_hi = (target_f + self.seek_radius as isize).max(0) as usize;
        self.fill_input((search_hi + self.win_frames) * ch);

        let avail_frames = self.in_buf.len() / ch;
        if avail_frames == 0 {
            for f in 0..self.hop_out {
                for c in 0..ch {
                    self.out_buf.push_back(self.overlap[f * ch + c]);
                }
            }
            self.overlap.fill(0.0);
            self.has_overlap_tail = false;
            self.next_nominal_in = 0.0;
            return !self.out_buf.is_empty();
        }
        if avail_frames < self.hop_out && self.in_eof {
            return self.flush_remaining_tail(avail_frames);
        }
        if avail_frames < self.win_frames && self.in_eof {
            // Final partial grain (< win_frames, >= hop_out): blend 0..hop_out and taper remainder
            // smoothly via the falling half of `window` into `overlap` for clean EOF decay.
            {
                let slice = self.in_buf.make_contiguous();
                for f in 0..self.hop_out {
                    let w = self.window[f];
                    for c in 0..ch {
                        let s = slice[f * ch + c];
                        self.out_buf.push_back(self.overlap[f * ch + c] + s * w);
                    }
                }
            }
            self.store_tail(self.hop_out, self.hop_out);
            self.in_buf.clear();
            self.next_nominal_in = 0.0;
            return true;
        }

        let hi = search_hi.min(avail_frames - self.win_frames);
        let lo = search_lo.min(hi);
        let target = (target_f as usize).clamp(lo, hi);
        let best_f = self.find_best_offset(lo, hi, target, self.hop_out);

        {
            let slice = self.in_buf.make_contiguous();
            for f in 0..self.hop_out {
                let w = self.window[f];
                for c in 0..ch {
                    let s = slice[(best_f + f) * ch + c];
                    self.out_buf.push_back(self.overlap[f * ch + c] + s * w);
                }
            }
        }
        self.store_tail(best_f + self.hop_out, self.hop_out);
        self.next_nominal_in += f64::from(self.hop_out as u32) * f64::from(stretch);
        self.advance_input_window();
        true
    }

    /// Pulls a single sample from Stage 1 (WSOLA or bypassed `in_buf`/`inner`), executing a
    /// phase-aligned exit grain when returning from stretched WSOLA back to 1.0× passthrough.
    fn next_stage1_sample(&mut self) -> Option<f32> {
        if let Some(s) = self.out_buf.pop_front() {
            return Some(s);
        }
        if self.cached_wsola_bypass {
            if self.has_overlap_tail && self.produce_passthrough_exit_bridge() {
                return self.out_buf.pop_front();
            }
            if let Some(s) = self.in_buf.pop_front() {
                return Some(s);
            }
            self.release_ola_buffers();
            if self.in_eof {
                return None;
            }
            match self.inner.next() {
                Some(s) => Some(sanitize_sample(s)),
                None => {
                    self.in_eof = true;
                    None
                }
            }
        } else {
            let stretch = self.params.stretch_ratio();
            if self.produce_grain(stretch) {
                self.out_buf.pop_front()
            } else {
                self.release_ola_buffers();
                None
            }
        }
    }

    fn pull_stage1_into_scratch(&mut self) -> bool {
        let ch = self.channels;
        if self.frame_scratch.len() != ch {
            self.frame_scratch.resize(ch, 0.0);
        }
        for c in 0..ch {
            if let Some(s) = self.next_stage1_sample() {
                self.frame_scratch[c] = s;
            } else {
                return false;
            }
        }
        true
    }

    /// Reads 1 raw Stage-1 frame and appends either the raw frame (`ratio <= 1.02`) or the
    /// 4th-order Butterworth anti-aliasing filtered frame (`ratio > 1.02`) onto `resamp_ring`
    /// with zero heap allocation for mono/stereo streams.
    fn push_filtered_frame_to_ring(&mut self, resample_ratio: f32) -> bool {
        if !self.pull_stage1_into_scratch() {
            return false;
        }
        let use_aa = self.update_aa_filter(resample_ratio);
        let ch = self.channels;
        if !use_aa {
            self.resamp_ring.extend(&self.frame_scratch[..ch]);
            return true;
        }
        let c0 = self.aa_coefs[0];
        let c1 = self.aa_coefs[1];
        let need_prime = !self.aa_primed;
        for (c, &raw) in self.frame_scratch[..ch].iter().enumerate() {
            let x = f64::from(raw);
            let st = if c < 2 {
                &mut self.aa_state[c]
            } else {
                &mut self.aa_extra[c - 2]
            };
            if need_prime {
                st[0].prime(x);
                st[1].prime(x);
            }
            let y1 = st[0].process(x, &c0);
            let y = st[1].process(y1, &c1);
            let filtered = if y.is_finite() { y as f32 } else { 0.0 };
            self.resamp_ring.push_back(filtered);
        }
        self.aa_primed = true;
        true
    }

    fn repeat_last_resamp_frame(&mut self) {
        let len = self.resamp_ring.len();
        let ch = self.channels;
        if len < ch {
            return;
        }
        let start = len - ch;
        for c in 0..ch {
            let v = self.resamp_ring[start + c];
            self.resamp_ring.push_back(v);
        }
    }

    fn init_resampler(&mut self, resample_ratio: f32) -> bool {
        self.ensure_resamp_buffers();
        self.reset_aa_filter();
        self.resamp_ring.clear();
        self.resamp_eof = false;
        self.resamp_pos = 0.0;

        if !self.push_filtered_frame_to_ring(resample_ratio) {
            self.resamp_eof = true;
            return false;
        }
        // Duplicate f0 into slot 1 so Catmull-Rom t=0.0 yields exact f0 on entry.
        self.repeat_last_resamp_frame();
        self.resamp_tail_frames = 1;

        for _ in 0..2 {
            if self.push_filtered_frame_to_ring(resample_ratio) {
                self.resamp_tail_frames += 1;
            } else {
                self.resamp_eof = true;
                self.repeat_last_resamp_frame();
            }
        }
        self.resamp_initialized = true;
        true
    }

    fn step_resampler_frame(&mut self, resample_ratio: f32) -> bool {
        let ch = self.channels;
        if !self.resamp_initialized && !self.init_resampler(resample_ratio) {
            return false;
        }
        if self.resamp_tail_frames == 0 {
            return false;
        }

        {
            let ring = self.resamp_ring.make_contiguous();
            let t = self.resamp_pos.clamp(0.0, 1.0) as f32;
            for c in 0..ch {
                let val = catmull_rom(ring[c], ring[ch + c], ring[2 * ch + c], ring[3 * ch + c], t);
                self.resamp_out.push_back(val);
            }
        }

        self.resamp_pos += f64::from(resample_ratio);
        while self.resamp_pos >= 1.0 {
            self.resamp_pos -= 1.0;
            self.resamp_ring.drain(..ch);
            self.resamp_tail_frames = self.resamp_tail_frames.saturating_sub(1);
            if !self.resamp_eof {
                if self.push_filtered_frame_to_ring(resample_ratio) {
                    self.resamp_tail_frames += 1;
                } else {
                    self.resamp_eof = true;
                    self.repeat_last_resamp_frame();
                }
            } else {
                self.repeat_last_resamp_frame();
            }
        }
        true
    }

    fn flush_resampler_to_bypass(&mut self) {
        if !self.resamp_initialized {
            return;
        }
        let ch = self.channels;
        let ring = self.resamp_ring.make_contiguous();
        let valid = self.resamp_tail_frames.min(3);
        let skip = usize::from(self.resamp_pos >= 0.5 && valid > 1);
        for f in skip..valid {
            let start = (1 + f) * ch;
            self.resamp_out.extend(&ring[start..start + ch]);
        }
        self.resamp_ring.clear();
        self.reset_aa_filter();
        self.resamp_pos = 0.0;
        self.resamp_initialized = false;
        self.resamp_eof = false;
        self.resamp_tail_frames = 0;
    }
}

impl<S: Source> Iterator for TimePitchSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(s) = self.resamp_out.pop_front() {
            return Some(s);
        }

        // Fast-path passthrough: only one atomic generation load per sample unless
        // speed/pitch changed (immediate refresh) or AutoMix/WSOLA is active (every 64 samples).
        let cur_gen = self.params.generation();
        if cur_gen != self.last_param_gen
            || (self.check_counter == 0 && (self.nudge_bits.is_some() || !self.cached_wsola_bypass))
        {
            self.refresh_params();
        }
        if self.check_counter == 0 && self.aa_active {
            self.flush_aa_denormals();
        }
        self.check_counter = self.check_counter.wrapping_add(1) & 63;

        let resamp_bypass = Self::is_resamp_bypass(self.cached_resample_ratio);
        if resamp_bypass {
            if self.resamp_initialized {
                self.flush_resampler_to_bypass();
                if let Some(s) = self.resamp_out.pop_front() {
                    return Some(s);
                }
            }
            self.release_resamp_buffers();
            return self.next_stage1_sample();
        }

        if self.step_resampler_frame(self.cached_resample_ratio) {
            self.resamp_out.pop_front()
        } else {
            self.resamp_ring.clear();
            self.release_resamp_buffers();
            None
        }
    }
}

impl<S: Source> Drop for TimePitchSource<S> {
    fn drop(&mut self) {
        if self.reclaim_tx.is_some() {
            self.in_buf.clear();
            self.out_buf.clear();
            self.ola_reclaim_deferred = false;
            self.release_ola_buffers();
            self.resamp_ring.clear();
            self.resamp_out.clear();
            self.resamp_reclaim_deferred = false;
            self.release_resamp_buffers();
        }
    }
}

impl<S: Source> Source for TimePitchSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> NonZero<u16> {
        self.inner.channels()
    }

    fn sample_rate(&self) -> NonZero<u32> {
        NonZero::new(self.sample_rate).unwrap_or_else(|| self.inner.sample_rate())
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.in_buf.clear();
        self.out_buf.clear();
        self.resamp_out.clear();
        self.resamp_ring.clear();
        self.overlap.fill(0.0);
        self.ref_tail_mono.fill(0.0);
        self.reset_aa_filter();
        self.has_overlap_tail = false;
        self.in_eof = false;
        self.next_nominal_in = 0.0;
        self.resamp_pos = 0.0;
        self.resamp_initialized = false;
        self.resamp_eof = false;
        self.resamp_tail_frames = 0;
        self.refresh_params();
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
    fn stretch_ratio_above_2x_maintains_accurate_total_duration_scale() {
        let params = Arc::new(TimePitchParams::default());
        params.set_speed(2.0);
        params.set_pitch_semitones(-12.0); // pitch_ratio = 0.5 -> WSOLA 4.0 -> Resampler 0.5 => net 2.0x speed
        assert!((params.stretch_ratio() - 4.0).abs() < 0.001);

        let sr = 48_000u32;
        let samples = vec![0.25f32; sr as usize * 2 * 4]; // 4s stereo
        let src = TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), samples), params);
        let out_samples = src.count();
        let out_secs = out_samples as f64 / (sr as f64 * 2.0);
        assert!(
            (out_secs - 2.0).abs() < 0.15,
            "4s input at 2x net speed (-12 st) must emit ~2.0s output, got {out_secs:.3}s"
        );
    }

    #[test]
    fn passthrough_preserves_exact_samples() {
        let params = Arc::new(TimePitchParams::default());
        let data: Vec<f32> = (0..256).map(|i| (i as f32 - 128.0) / 128.0).collect();
        let src =
            TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(44100), data.clone()), params);
        let out: Vec<f32> = src.collect();
        assert_eq!(out, data);
    }

    #[test]
    fn eof_drains_remaining_overlap_tail_cleanly() {
        let params = Arc::new(TimePitchParams::default());
        params.set_speed(1.5);
        // Exact multiple of hop_out so EOF hits with `in_buf.is_empty()` and pending overlap tail
        let sr = 48_000u32;
        let data = vec![0.4f32; sr as usize * 2]; // 1s stereo
        let src = TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), data), params);
        let win_tail_expected = src.hop_out * 2;
        let out: Vec<f32> = src.collect();
        assert!(out.len() > win_tail_expected);
        // Last emitted tail sample should decay smoothly near 0, not stay stuck at 0.4 cut off
        assert!(out.last().copied().unwrap().abs() < 0.1);
    }

    #[test]
    fn params_cache_updates_stretch_ratio_and_passthrough() {
        let p = TimePitchParams::default();
        assert!(p.is_passthrough());
        assert!((p.stretch_ratio() - 1.0).abs() < 1e-6);

        p.set_speed(1.5);
        assert!(!p.is_passthrough());
        assert!((p.stretch_ratio() - 1.5).abs() < 1e-4);

        p.set_pitch_semitones(12.0);
        assert!(!p.is_passthrough());
        assert!((p.stretch_ratio() - 0.75).abs() < 1e-4);

        p.set_speed(1.0);
        p.set_pitch_semitones(0.0);
        assert!(p.is_passthrough());
        assert!((p.stretch_ratio() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn passthrough_mode_keeps_zero_ola_buffer_allocations_and_frees_on_return() {
        let reclaimer = PitchBufferReclaimer::new();
        let params = Arc::new(TimePitchParams::default());
        let sr = 48_000usize;
        let samples = vec![0.15f32; sr * 2 * 2];
        let mut src = TimePitchSource::with_nudge_and_reclaimer(
            SamplesBuffer::new(nz!(2), nz!(48000), samples),
            params.clone(),
            None,
            Some(reclaimer.sender()),
        );

        for _ in 0..128 {
            assert!(src.next().is_some());
        }
        assert_eq!(src.window.capacity(), 0);
        assert_eq!(src.overlap.capacity(), 0);
        assert_eq!(src.in_buf.capacity(), 0);
        assert_eq!(src.out_buf.capacity(), 0);

        params.set_speed(1.5);
        for _ in 0..256 {
            assert!(src.next().is_some());
        }
        assert!(!src.window.is_empty());

        params.set_speed(1.0);
        // Drain beyond the cached 64-sample passthrough check & buffered grain tail.
        for _ in 0..48_000 {
            if src.next().is_none() {
                break;
            }
        }
        assert_eq!(src.window.capacity(), 0);
        assert_eq!(src.overlap.capacity(), 0);
        assert_eq!(src.in_buf.capacity(), 0);
        assert_eq!(src.out_buf.capacity(), 0);
        assert!(
            reclaimer.drain_reclaimed() >= 1,
            "OLA buffers must be transferred off-thread via PitchBufferReclaimer"
        );
    }

    fn stereo_sine(freq_hz: f32, amp: f32, sr: u32, secs: f32) -> Vec<f32> {
        let frames = (sr as f32 * secs) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let v = amp * (std::f32::consts::TAU * freq_hz * f as f32 / sr as f32).sin();
            out.push(v);
            out.push(v);
        }
        out
    }

    #[test]
    fn speed_up_preserves_phase_continuity_without_crackling() {
        for &(freq, speed) in &[(300.0f32, 1.25f32), (250.0, 1.5), (440.0, 2.0)] {
            let params = Arc::new(TimePitchParams::default());
            params.set_speed(speed);
            let sr = 48_000u32;
            let samples = stereo_sine(freq, 0.5, sr, 1.5);
            let src = TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), samples), params);
            let out: Vec<f32> = src.collect();
            let left: Vec<f32> = out.iter().step_by(2).copied().collect();
            let start = (sr as usize) / 10;
            let end = left.len().saturating_sub((sr as usize) / 10);
            assert!(end > start + 2000, "insufficient output frames at {speed}x");

            // Measure 8 ms window RMS stability: fixed-hop unaligned OLA cancels out-of-phase
            // frequencies down near 0 RMS every 20 ms hop (causing harsh 50 Hz buzz/crackling).
            let win = (sr as usize) * 8 / 1000;
            let mut min_rms = f32::MAX;
            let mut max_rms = 0.0f32;
            for chunk in left[start..end].chunks_exact(win) {
                let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / win as f32).sqrt();
                min_rms = min_rms.min(rms);
                max_rms = max_rms.max(rms);
            }
            let ratio = min_rms / max_rms.max(1e-6);
            assert!(
                ratio >= 0.80,
                "Severe OLA cancellation / 50 Hz buzz at {freq}Hz {speed}x: min_rms={min_rms:.4} max_rms={max_rms:.4} (ratio={ratio:.3})"
            );

            let max_step = left[start..end]
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0f32, f32::max);
            let ideal_step = 0.5 * std::f32::consts::TAU * freq / sr as f32;
            assert!(
                max_step <= ideal_step * 2.5,
                "Phase discontinuity click at {freq}Hz {speed}x: max_step={max_step:.4} vs ideal={ideal_step:.4}"
            );
        }
    }

    #[test]
    fn passthrough_roundtrip_transitions_without_step_click() {
        let params = Arc::new(TimePitchParams::default());
        let sr = 48_000u32;
        let samples = stereo_sine(440.0, 0.5, sr, 2.0);
        let mut src = TimePitchSource::new(
            SamplesBuffer::new(nz!(2), nz!(48000), samples),
            params.clone(),
        );

        let mut left = Vec::with_capacity(sr as usize);
        // 0.2s passthrough -> 0.4s stretched 1.5x -> 0.3s passthrough
        for _ in 0..(sr as usize / 5) {
            left.push(src.next().unwrap());
            let _ = src.next().unwrap();
        }
        params.set_speed(1.5);
        for _ in 0..((sr as usize * 2) / 5) {
            left.push(src.next().unwrap());
            let _ = src.next().unwrap();
        }
        params.set_speed(1.0);
        for _ in 0..((sr as usize * 3) / 10) {
            left.push(src.next().unwrap());
            let _ = src.next().unwrap();
        }

        let max_step = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        let ideal_step = 0.5 * std::f32::consts::TAU * 440.0 / sr as f32;
        assert!(
            max_step <= ideal_step * 2.5,
            "Passthrough <-> stretched transition click: max_step={max_step:.4} (ideal={ideal_step:.4})"
        );
    }

    #[test]
    fn eq_boost_headroom_not_hard_clipped_before_loudness_limiter() {
        let params = Arc::new(TimePitchParams::default());
        params.set_speed(1.5);
        let samples = stereo_sine(220.0, 1.4, 48_000, 0.5);
        let src = TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), samples), params);
        let peak = src.map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(
            peak > 1.25,
            "TimePitchSource hard-clipped headroom ({peak:.3}) before downstream soft limiter"
        );
    }

    #[test]
    fn automix_nudge_adjusts_tempo_and_returns_cleanly_to_passthrough() {
        let reclaimer = PitchBufferReclaimer::new();
        let params = Arc::new(TimePitchParams::default());
        let nudge = Arc::new(AtomicU32::new(1.05f32.to_bits()));
        let sr = 48_000u32;
        let samples = stereo_sine(440.0, 0.5, sr, 2.0);
        let mut src = TimePitchSource::with_nudge_and_reclaimer(
            SamplesBuffer::new(nz!(2), nz!(48000), samples),
            params,
            Some(nudge.clone()),
            Some(reclaimer.sender()),
        );

        let mut left = Vec::with_capacity(sr as usize);
        for _ in 0..(sr as usize / 4) {
            left.push(src.next().unwrap());
            let _ = src.next().unwrap();
        }
        nudge.store(1.0f32.to_bits(), Ordering::Relaxed);
        for _ in 0..(sr as usize / 2) {
            left.push(src.next().unwrap());
            let _ = src.next().unwrap();
        }

        let max_step = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        let ideal_step = 0.5 * std::f32::consts::TAU * 440.0 / sr as f32;
        assert!(
            max_step <= ideal_step * 2.5,
            "AutoMix nudge -> 1.0 transition produced step click: max_step={max_step:.4}"
        );
        assert_eq!(src.aa_extra.capacity(), 0);
        assert_eq!(src.frame_scratch.capacity(), 0);
        assert!(
            reclaimer.drain_reclaimed() >= 1,
            "resampler buffers must be transferred off-thread via PitchBufferReclaimer"
        );
    }

    #[test]
    fn pitch_shift_and_speed_combined_keep_waveform_clean() {
        for &(speed, pitch_st) in &[(1.5f32, 5.0f32), (1.25, -4.0), (0.75, 7.0)] {
            let params = Arc::new(TimePitchParams::default());
            params.set_speed(speed);
            params.set_pitch_semitones(pitch_st);
            let sr = 48_000u32;
            let samples = stereo_sine(330.0, 0.5, sr, 1.4);
            let src = TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), samples), params);
            let out: Vec<f32> = src.collect();
            let left: Vec<f32> = out.iter().step_by(2).copied().collect();
            let start = (sr as usize) / 10;
            let end = left.len().saturating_sub((sr as usize) / 10);
            assert!(end > start + 2000);
            let rms =
                (left[start..end].iter().map(|s| s * s).sum::<f32>() / (end - start) as f32).sqrt();
            assert!(
                rms > 0.25 && rms < 0.45,
                "Unexpected RMS={rms:.4} at {speed}x {pitch_st:+.1} st"
            );
            assert!(left.iter().all(|s| s.is_finite() && s.abs() < 0.8));
        }
    }

    #[test]
    fn mono_and_nan_inputs_do_not_panic_or_corrupt_output() {
        let params = Arc::new(TimePitchParams::default());
        params.set_speed(1.35);
        let sr = 44_100u32;
        let mut mono: Vec<f32> = (0..(sr as usize))
            .map(|f| 0.4 * (std::f32::consts::TAU * 220.0 * f as f32 / sr as f32).sin())
            .collect();
        mono[1200] = f32::NAN;
        mono[5000] = f32::INFINITY;
        let src = TimePitchSource::new(SamplesBuffer::new(nz!(1), nz!(44100), mono), params);
        let out: Vec<f32> = src.collect();
        assert!(!out.is_empty());
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn cached_pitch_ratio_and_gen_wakeup_respond_immediately_from_passthrough() {
        let params = Arc::new(TimePitchParams::default());
        assert_eq!(params.generation(), 0);
        assert!((params.pitch_ratio() - 1.0).abs() < 1e-6);

        let sr = 48_000u32;
        let samples = stereo_sine(440.0, 0.5, sr, 0.25);
        let mut src = TimePitchSource::new(
            SamplesBuffer::new(nz!(2), nz!(48000), samples),
            params.clone(),
        );

        // Consume a few samples in 1.0x passthrough so check_counter != 0.
        for _ in 0..17 {
            assert!(src.next().is_some());
        }
        assert!(src.cached_wsola_bypass);
        assert!((src.cached_resample_ratio - 1.0).abs() < 1e-6);

        // Live pitch change must bump generation and refresh on the very next sample.
        params.set_pitch_semitones(12.0);
        assert_eq!(params.generation(), 1);
        assert!((params.pitch_ratio() - 2.0).abs() < 1e-5);
        assert!(src.next().is_some());
        assert_eq!(src.last_param_gen, 1);
        assert!((src.cached_resample_ratio - 2.0).abs() < 1e-5);
        assert!(!src.cached_wsola_bypass);
    }

    #[test]
    fn pitch_buffer_reclaimer_moves_ola_and_resamp_buffers_off_rt_thread() {
        let reclaimer = PitchBufferReclaimer::new();
        let params = Arc::new(TimePitchParams::default());
        params.set_speed(1.35);
        params.set_pitch_semitones(3.0);

        let sr = 48_000u32;
        let samples = stereo_sine(440.0, 0.5, sr, 1.0);
        let mut src = TimePitchSource::with_nudge_and_reclaimer(
            SamplesBuffer::new(nz!(2), nz!(48000), samples),
            params.clone(),
            None,
            Some(reclaimer.sender()),
        );

        // Engage both WSOLA and pitch resampler buffers.
        for _ in 0..4096 {
            assert!(src.next().is_some());
        }
        assert!(src.has_ola_capacity());
        assert!(src.has_resamp_capacity());

        // Return to 1.0x passthrough and drain exit bridge -> both stages hand off buffers.
        params.set_speed(1.0);
        params.set_pitch_semitones(0.0);
        for _ in 0..8192 {
            assert!(src.next().is_some());
        }
        assert!(
            !src.has_ola_capacity(),
            "WSOLA buffers must be moved out to reclaimer once passthrough settles"
        );
        assert!(
            !src.has_resamp_capacity(),
            "Resampler buffers must be moved out to reclaimer once passthrough settles"
        );
        assert_eq!(reclaimer.drain_reclaimed(), 2);
        assert_eq!(reclaimer.drain_reclaimed(), 0);

        // Full-channel backpressure: park buffers safely on RT thread until drained, then retry.
        let filler = reclaimer.sender();
        for _ in 0..PITCH_RECLAIM_CHANNEL_CAP {
            filler
                .try_send(PitchReclaimPacket::Resamp {
                    frame_scratch: Vec::new(),
                    aa_extra: Vec::new(),
                    resamp_ring: VecDeque::new(),
                    resamp_out: VecDeque::new(),
                })
                .unwrap();
        }
        params.set_pitch_semitones(2.0);
        for _ in 0..2048 {
            assert!(src.next().is_some());
        }
        assert!(src.has_resamp_capacity());
        params.set_pitch_semitones(0.0);
        for _ in 0..8192 {
            assert!(src.next().is_some());
        }
        // Channel was full, so buffers stay parked safely on `src` (never dropped on RT).
        assert!(src.has_ola_capacity());
        assert!(src.has_resamp_capacity());
        assert_eq!(reclaimer.drain_reclaimed(), PITCH_RECLAIM_CHANNEL_CAP);
        for _ in 0..128 {
            assert!(src.next().is_some());
        }
        assert!(!src.has_ola_capacity());
        assert!(!src.has_resamp_capacity());
        assert_eq!(reclaimer.drain_reclaimed(), 2);
    }

    #[test]
    fn upward_pitch_prefilter_rejects_foldover_aliasing_while_keeping_passband() {
        let sr = 48_000u32;
        let amp = 0.5_f32;
        let in_rms = amp / std::f32::consts::SQRT_2;

        // +12 st at 2.0x speed (pure Stage-2 ratio = 2.0, WSOLA bypassed): Nyquist foldover
        // starts at 12 kHz, so 18 kHz would alias to 12 kHz without a steep AA prefilter.
        let params = Arc::new(TimePitchParams::default());
        params.set_speed(2.0);
        params.set_pitch_semitones(12.0);

        let stop_samples = stereo_sine(18_000.0, amp, sr, 0.5);
        let stop_left: Vec<f32> =
            TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), stop_samples), params.clone())
                .step_by(2)
                .collect();
        let trim = 1_024.min(stop_left.len() / 4);
        let stop_slice = &stop_left[trim..stop_left.len() - trim];
        let stop_rms = (stop_slice.iter().map(|s| s * s).sum::<f32>() / stop_slice.len() as f32).sqrt();
        let stop_db = 20.0 * (stop_rms / in_rms).max(1e-6).log10();
        assert!(
            stop_db <= -30.0,
            "18 kHz foldover alias at +12 st was insufficiently rejected: {stop_db:+.1} dB"
        );

        // Passband 4 kHz tone shifts cleanly to 8 kHz with virtually zero attenuation.
        let pass_samples = stereo_sine(4_000.0, amp, sr, 0.5);
        let pass_left: Vec<f32> =
            TimePitchSource::new(SamplesBuffer::new(nz!(2), nz!(48000), pass_samples), params)
                .step_by(2)
                .collect();
        let pass_slice = &pass_left[trim..pass_left.len() - trim];
        let pass_rms = (pass_slice.iter().map(|s| s * s).sum::<f32>() / pass_slice.len() as f32).sqrt();
        let pass_db = 20.0 * (pass_rms / in_rms).max(1e-6).log10();
        assert!(
            pass_db.abs() <= 0.5,
            "4 kHz passband tone at +12 st drifted unexpectedly: {pass_db:+.2} dB"
        );
    }

    #[test]
    fn live_pitch_activation_and_step_change_stay_continuous_on_constant_pcm() {
        let params = Arc::new(TimePitchParams::default());
        let data = vec![0.5_f32; 4_096 * 2];
        let mut src = TimePitchSource::new(
            SamplesBuffer::new(nz!(2), nz!(48000), data),
            params.clone(),
        );

        // Start in passthrough (0 st), then jump live to +12 st (2.0x) and then +1 st.
        // Primed Direct Form I state must preserve constant 0.5 with zero cold-start or
        // coefficient-change transient.
        for _ in 0..128 {
            assert!((src.next().unwrap() - 0.5).abs() < 1e-6);
        }
        params.set_speed(2.0);
        params.set_pitch_semitones(12.0);
        for k in 0..256 {
            let s = src.next().unwrap();
            assert!(
                (s - 0.5).abs() < 1e-4,
                "live 0 -> +12 st activation transient at sample {k}: got {s}"
            );
        }
        params.set_speed(1.059_463);
        params.set_pitch_semitones(1.0);
        for k in 0..256 {
            let s = src.next().unwrap();
            assert!(
                (s - 0.5).abs() < 1e-4,
                "live +12 -> +1 st coefficient-change transient at sample {k}: got {s}"
            );
        }
    }

    #[test]
    fn constructor_preallocates_only_when_speed_or_pitch_is_active() {
        // Default 1.0x / 0 st must remain zero-allocation at construction.
        let idle_params = Arc::new(TimePitchParams::default());
        let idle_src = TimePitchSource::new(
            SamplesBuffer::new(nz!(2), nz!(48000), vec![0.0_f32; 64]),
            idle_params,
        );
        assert!(!idle_src.has_ola_capacity());
        assert!(!idle_src.has_resamp_capacity());

        // Active speed + pitch pre-warms both OLA (including correlation scratch) and resampler
        // buffers on the constructor thread so pulling multiple stretched+pitched grains causes
        // zero heap reallocations on the audio callback thread.
        // `speed = 1.07` + `+3.0 st` produces `stretch_ratio ≈ 0.89976`, so each `hop_out = 960`
        // grain advances `next_nominal_in` by `863.7688` (`fract >= 0.5`), exercising the `+2`
        // frame headroom against `target_f = seek_radius + 1` rounding on every grain.
        let active_params = Arc::new(TimePitchParams::default());
        active_params.set_speed(1.07);
        active_params.set_pitch_semitones(3.0);
        let samples = stereo_sine(440.0, 0.4, 48_000, 0.6);
        let mut active_src = TimePitchSource::new(
            SamplesBuffer::new(nz!(2), nz!(48000), samples),
            active_params.clone(),
        );
        let grain_step = f64::from(active_src.hop_out as u32) * f64::from(active_params.stretch_ratio());
        assert!(
            grain_step.fract() >= 0.5,
            "test must exercise fractional next_nominal_in >= 0.5 rounding (got {grain_step})"
        );
        assert!(active_src.has_ola_capacity());
        assert!(active_src.has_resamp_capacity());
        let cap_in_buf = active_src.in_buf.capacity();
        let cap_out_buf = active_src.out_buf.capacity();
        let cap_in_mono = active_src.in_mono.capacity();
        let cap_pref_sq = active_src.pref_sq.capacity();
        let cap_resamp_ring = active_src.resamp_ring.capacity();
        let cap_resamp_out = active_src.resamp_out.capacity();
        assert!(cap_in_mono >= active_src.seek_radius * 2 + active_src.hop_out);
        assert!(cap_pref_sq > active_src.seek_radius * 2 + active_src.hop_out);

        // Pull several WSOLA grains (covering fractional `next_nominal_in` >= 0.5 rounding) and
        // verify no buffer grew on the audio callback path.
        let pulled: Vec<f32> = active_src.by_ref().take(16_384).collect();
        assert_eq!(pulled.len(), 16_384);
        assert_eq!(active_src.in_buf.capacity(), cap_in_buf);
        assert_eq!(active_src.out_buf.capacity(), cap_out_buf);
        assert_eq!(active_src.in_mono.capacity(), cap_in_mono);
        assert_eq!(active_src.pref_sq.capacity(), cap_pref_sq);
        assert_eq!(active_src.resamp_ring.capacity(), cap_resamp_ring);
        assert_eq!(active_src.resamp_out.capacity(), cap_resamp_out);
    }
}
