// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust, zero-RT-allocation Polyphase Kaiser-Windowed Sinc Resampler.
//!
//! Replaces `rodio 0.22`'s built-in linear-interpolation / unfiltered `SampleRateConverter`
//! whenever a decoded track's sample rate (typically `44.1 kHz` MP3/AAC on SoundCloud)
//! differs from the OS output sink's sample rate (typically `48 kHz` / `96 kHz` on
//! Windows WASAPI, PipeWire, and macOS CoreAudio):
//! - **Bit-exact zero-cost bypass (`0 B` heap)** for all normal audio (`<= 0.97` / `-0.26 dBFS`)
//!   when `src_rate == dst_rate`, while still applying `soft_isp_cap` so hot decoded peaks
//!   (`> 1.0`) and non-finite samples never wrap integer converters (`I24`) or clip OS mixers.
//! - **Bounded shared LUT (`16.1 KiB` per band via `OnceLock`, never owned per source)**:
//!   zero `malloc`/`free`/locks on the real-time CPAL audio callback thread, even on drop.
//! - **Exact rational frame stepping** (`pos = out_frame * src_rate / dst_rate`) with zero
//!   floating-point drift over multi-hour playback so `Player::get_pos()` & Karaoke Lyrics
//!   stay locked to wall-clock song time.
//! - **Inter-Sample Peak (ISP) soft safety cap** strictly above `0.97` (`-0.26 dBFS`),
//!   leaving normal audio bit-untouched while preventing sinc Gibbs overshoot on brickwalled
//!   masters from hard-clipping in integer OS mixers/DACs.

use std::f64::consts::PI;
use std::num::NonZero;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;

use crate::audio::fx_chain::PlayerGainControl;

const TAPS: usize = 32;
const HALF_TAPS: usize = TAPS / 2;
const RING_MASK: usize = TAPS - 1;
const PHASES: usize = 128;
const KAISER_BETA: f64 = 7.2;

const CUTOFF_UPSAMPLE: f64 = 0.455;
const MIN_DOWNSAMPLE_CUTOFF: f64 = 0.002;
const MAX_DOWN_KEY: usize = 91;

const RESUME_FADE_MS: f32 = 6.0;
const ISP_KNEE: f32 = 0.97;
const ISP_HARD_CAP: f32 = 0.995;

struct SincTable {
    /// `(PHASES + 1)` rows of `TAPS` normalized Kaiser-windowed sinc coefficients (`16,512 B`).
    rows: [[f32; TAPS]; PHASES + 1],
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0_f64;
    let mut term = 1.0_f64;
    let y = 0.25 * x * x;
    for k in 1..25 {
        let kf = k as f64;
        term *= y / (kf * kf);
        sum += term;
        if term < 1e-15 * sum {
            break;
        }
    }
    sum
}

fn build_sinc_table(cutoff: f64) -> SincTable {
    let inv_i0 = 1.0 / bessel_i0(KAISER_BETA);
    let half_f = HALF_TAPS as f64;
    let mut rows = [[0.0_f32; TAPS]; PHASES + 1];

    for (p, row) in rows.iter_mut().enumerate() {
        let frac = p as f64 / PHASES as f64;
        let mut raw = [0.0_f64; TAPS];
        let mut dc_sum = 0.0_f64;
        for (i, slot) in raw.iter_mut().enumerate() {
            let x = (i as f64 - (HALF_TAPS - 1) as f64) - frac;
            let u = x / half_f;
            let win = if u.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(KAISER_BETA * (1.0 - u * u).max(0.0).sqrt()) * inv_i0
            };
            let xc = 2.0 * cutoff * x;
            let sinc = if xc.abs() < 1e-12 {
                1.0
            } else {
                let px = PI * xc;
                px.sin() / px
            };
            let v = 2.0 * cutoff * sinc * win;
            *slot = v;
            dc_sum += v;
        }
        let norm = if dc_sum.abs() > 1e-12 {
            1.0 / dc_sum
        } else {
            1.0
        };
        for (dst, &src) in row.iter_mut().zip(raw.iter()) {
            *dst = (src * norm) as f32;
        }
    }

    SincTable { rows }
}

/// Computes the ratio-appropriate normalized lowpass cutoff (in `src_rate` cycles/sample)
/// placing the Kaiser `beta = 7.2`, 32-tap transition band cleanly below destination Nyquist,
/// including at extreme downsampling ratios (`dst_rate / src_rate < 0.10`).
fn cutoff_for_rates(src_rate: u32, dst_rate: u32) -> f64 {
    if dst_rate >= src_rate {
        CUTOFF_UPSAMPLE
    } else {
        let nyq = 0.5 * (dst_rate as f64 / src_rate.max(1) as f64);
        (nyq - 0.045)
            .max(nyq * 0.55)
            .min(nyq * 0.92)
            .min(CUTOFF_UPSAMPLE)
    }
}

/// Returns a shared off-thread-cached `Arc<SincTable>` for `(src_rate, dst_rate)`.
///
/// Every returned `Arc` remains co-owned by the process-static quantized table slots
/// (`strong_count >= 2` permanently, lock-free `OnceLock` per quantized cutoff bucket),
/// so dropping `SincResamplerSource` on the CPAL real-time audio callback thread only
/// decrements an atomic refcount (`0` RT `free()`) and prior playback ratios can never
/// substitute a mismatched cutoff.
fn table_for_rates(src_rate: u32, dst_rate: u32) -> Arc<SincTable> {
    static UP_TBL: OnceLock<Arc<SincTable>> = OnceLock::new();
    static DOWN_TABLES: [OnceLock<Arc<SincTable>>; MAX_DOWN_KEY + 1] =
        [const { OnceLock::new() }; MAX_DOWN_KEY + 1];

    if dst_rate >= src_rate {
        return Arc::clone(UP_TBL.get_or_init(|| Arc::new(build_sinc_table(CUTOFF_UPSAMPLE))));
    }

    let cutoff = cutoff_for_rates(src_rate, dst_rate);
    let nyq = 0.5 * (dst_rate as f64 / src_rate.max(1) as f64);
    let max_safe_key = (nyq * 0.92 * 200.0).floor() as usize;
    // Quantize in 0.005 steps across the finite `0..=91` key space while keeping the
    // selected bucket strictly below destination Nyquist (`<= 0.92 * nyq`).
    let key = ((cutoff * 200.0).round() as usize)
        .min(max_safe_key)
        .min(MAX_DOWN_KEY);
    let bucket_cutoff = if key == 0 {
        MIN_DOWNSAMPLE_CUTOFF
    } else {
        key as f64 / 200.0
    };
    Arc::clone(DOWN_TABLES[key].get_or_init(|| Arc::new(build_sinc_table(bucket_cutoff))))
}

#[inline]
fn sanitize(s: f32) -> f32 {
    if s.is_finite() {
        s
    } else {
        0.0
    }
}

/// Memoryless soft peak cap strictly above `ISP_KNEE` (`0.97`): bit-exact identity for
/// all normal audio (`<= -0.26 dBFS`) while rounding sinc Gibbs inter-sample overshoots
/// smoothly below `0.995` so OS mixers/integer DACs never hard-clip.
#[inline]
fn soft_isp_cap(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= ISP_KNEE {
        x
    } else {
        let head = ISP_HARD_CAP - ISP_KNEE;
        let over = ax - ISP_KNEE;
        let comp = ISP_KNEE + head * (over / (over + head));
        comp.min(ISP_HARD_CAP).copysign(x)
    }
}

/// Streaming Kaiser-windowed sinc resampler wrapping any `rodio::Source`.
///
/// Uses a 256-byte inline circular frame buffer and a process-cached `Arc<SincTable>`
/// (`strong_count >= 2`), so dropping on a real-time audio callback thread never calls
/// `free()`. Also applies the per-player 6 ms resume micro fade-in at the final post-resampler
/// output boundary so retained buffered frames (and `>2ch` streams) fade cleanly from `0.0`.
pub struct SincResamplerSource<S: Source> {
    inner: S,
    channels: usize,
    src_rate: u32,
    dst_rate: u32,
    bypass: bool,
    table: Option<Arc<SincTable>>,
    ring: [[f32; 2]; TAPS],
    next_read_idx: u64,
    total_in_frames: Option<u64>,
    out_frame: u64,
    pending_right: Option<f32>,
    resume_ctrl: Option<Arc<PlayerGainControl>>,
    seen_resume_gen: u32,
    resume_fade_remaining: u32,
    resume_fade_total: u32,
    bypass_ch_idx: usize,
    bypass_frame_ramp: f32,
}

impl<S: Source> SincResamplerSource<S> {
    /// Creates a resampler targeting `target_sample_rate` without resume-fade tracking.
    #[cfg(test)]
    pub fn new(inner: S, target_sample_rate: u32) -> Self {
        Self::with_resume_control(inner, target_sample_rate, None)
    }

    /// Creates a resampler targeting `target_sample_rate`, optionally observing `resume_ctrl`
    /// to apply a click-free 6 ms micro fade-in on resumed output frames (including retained
    /// resampler ring samples and `>2ch` passthrough streams).
    ///
    /// Must be constructed off the real-time audio thread so first-time LUT initialization
    /// happens on `spawn_blocking`.
    pub fn with_resume_control(
        inner: S,
        target_sample_rate: u32,
        resume_ctrl: Option<Arc<PlayerGainControl>>,
    ) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let src_rate = inner.sample_rate().get().max(8_000);
        let dst_rate = if target_sample_rate >= 8_000 {
            target_sample_rate
        } else {
            src_rate
        };
        let bypass = src_rate == dst_rate || channels > 2;
        let table = if bypass {
            None
        } else {
            Some(table_for_rates(src_rate, dst_rate))
        };
        let effective_out_rate = if bypass { src_rate } else { dst_rate };
        let resume_fade_total =
            ((RESUME_FADE_MS * 0.001 * effective_out_rate as f32).round() as u32).max(16);
        let seen_resume_gen = resume_ctrl.as_ref().map_or(0, |c| c.resume_gen());

        Self {
            inner,
            channels,
            src_rate,
            dst_rate,
            bypass,
            table,
            ring: [[0.0; 2]; TAPS],
            next_read_idx: 0,
            total_in_frames: None,
            out_frame: 0,
            pending_right: None,
            resume_ctrl,
            seen_resume_gen,
            resume_fade_remaining: 0,
            resume_fade_total,
            bypass_ch_idx: 0,
            bypass_frame_ramp: 1.0,
        }
    }

    #[inline]
    fn check_resume_trigger(&mut self) -> bool {
        if let Some(ref ctrl) = self.resume_ctrl {
            let rgen = ctrl.resume_gen();
            if rgen != self.seen_resume_gen {
                self.seen_resume_gen = rgen;
                self.resume_fade_remaining = self.resume_fade_total;
                return true;
            }
        }
        false
    }

    #[inline]
    fn poll_resume_ramp(&mut self) -> Option<f32> {
        self.check_resume_trigger();
        if self.resume_fade_remaining > 0 {
            let done = self
                .resume_fade_total
                .saturating_sub(self.resume_fade_remaining);
            let ramp = (done as f32 / self.resume_fade_total as f32).clamp(0.0, 1.0);
            self.resume_fade_remaining -= 1;
            Some(ramp)
        } else {
            None
        }
    }

    #[inline]
    fn reset_history(&mut self) {
        self.ring = [[0.0; 2]; TAPS];
        self.next_read_idx = 0;
        self.total_in_frames = None;
        self.out_frame = 0;
        self.pending_right = None;
        self.bypass_ch_idx = 0;
        self.bypass_frame_ramp = 1.0;
    }

    #[inline]
    fn pull_input_frame(&mut self) {
        let slot = (self.next_read_idx as usize) & RING_MASK;
        if self.total_in_frames.is_some() {
            self.ring[slot] = [0.0, 0.0];
            self.next_read_idx += 1;
            return;
        }
        match self.inner.next() {
            Some(l) => {
                let sl = sanitize(l);
                let sr = if self.channels == 2 {
                    sanitize(self.inner.next().unwrap_or(sl))
                } else {
                    0.0
                };
                self.ring[slot] = [sl, sr];
                self.next_read_idx += 1;
            }
            None => {
                self.total_in_frames = Some(self.next_read_idx);
                self.ring[slot] = [0.0, 0.0];
                self.next_read_idx += 1;
            }
        }
    }

    #[inline]
    fn next_resampled_frame(&mut self) -> Option<(f32, f32)> {
        let pos = (self.out_frame as f64) * (self.src_rate as f64) / (self.dst_rate as f64);
        if let Some(total) = self.total_in_frames {
            if pos >= total as f64 {
                return None;
            }
        }

        let i0 = pos.floor() as u64;
        let need_end = i0 + HALF_TAPS as u64;
        while self.next_read_idx <= need_end {
            self.pull_input_frame();
        }
        if let Some(total) = self.total_in_frames {
            if pos >= total as f64 {
                return None;
            }
        }

        let frac = pos - i0 as f64;
        let pf = frac * PHASES as f64;
        let pi = (pf.floor() as usize).min(PHASES - 1);
        let alpha = (pf - pi as f64) as f32;

        let base_slot = (i0.wrapping_sub((HALF_TAPS - 1) as u64) as usize) & RING_MASK;
        let mut acc_l = 0.0_f32;
        let mut acc_r = 0.0_f32;
        {
            let table = self.table.as_deref()?;
            let r0 = &table.rows[pi];
            let r1 = &table.rows[pi + 1];
            if self.channels == 2 {
                for (k, (&c0, &c1)) in r0.iter().zip(r1.iter()).enumerate() {
                    let c = c0 + (c1 - c0) * alpha;
                    let frame = self.ring[(base_slot + k) & RING_MASK];
                    acc_l += frame[0] * c;
                    acc_r += frame[1] * c;
                }
            } else {
                for (k, (&c0, &c1)) in r0.iter().zip(r1.iter()).enumerate() {
                    let c = c0 + (c1 - c0) * alpha;
                    acc_l += self.ring[(base_slot + k) & RING_MASK][0] * c;
                }
            }
        }

        self.out_frame += 1;
        let mut out_l = soft_isp_cap(acc_l);
        let mut out_r = if self.channels == 2 {
            soft_isp_cap(acc_r)
        } else {
            0.0
        };
        if let Some(ramp) = self.poll_resume_ramp() {
            out_l *= ramp;
            out_r *= ramp;
        }
        Some((out_l, out_r))
    }
}

impl<S: Source> Iterator for SincResamplerSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.bypass {
            let s = soft_isp_cap(self.inner.next()?);
            if self.bypass_ch_idx == 0 {
                self.bypass_frame_ramp = self.poll_resume_ramp().unwrap_or(1.0);
            } else if self.check_resume_trigger() {
                self.bypass_frame_ramp = 0.0;
            }
            self.bypass_ch_idx += 1;
            if self.bypass_ch_idx >= self.channels {
                self.bypass_ch_idx = 0;
            }
            return if self.bypass_frame_ramp < 1.0 {
                Some(s * self.bypass_frame_ramp)
            } else {
                Some(s)
            };
        }
        if self.channels == 2 {
            if let Some(r) = self.pending_right.take() {
                if self.check_resume_trigger() {
                    return Some(0.0);
                }
                return Some(r);
            }
            let (l, r) = self.next_resampled_frame()?;
            self.pending_right = Some(r);
            Some(l)
        } else {
            let (m, _) = self.next_resampled_frame()?;
            Some(m)
        }
    }
}

impl<S: Source> Source for SincResamplerSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        if self.bypass {
            self.inner.current_span_len()
        } else {
            None
        }
    }

    fn channels(&self) -> NonZero<u16> {
        self.inner.channels()
    }

    fn sample_rate(&self) -> NonZero<u32> {
        if self.bypass {
            self.inner.sample_rate()
        } else {
            NonZero::new(self.dst_rate).unwrap_or_else(|| self.inner.sample_rate())
        }
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let res = self.inner.try_seek(pos);
        if res.is_ok() {
            self.reset_history();
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    use rodio::buffer::SamplesBuffer;
    use rodio::math::nz;
    use rodio::Player;

    fn dft_amplitude(samples: &[f32], sample_rate: f64, freq_hz: f64) -> f64 {
        let trim = 128.min(samples.len() / 4);
        let slice = &samples[trim..samples.len() - trim];
        let n = slice.len() as f64;
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        let mut w_sum = 0.0_f64;
        for (k, &v) in slice.iter().enumerate() {
            let w = 0.5 * (1.0 - (TAU * k as f64 / n).cos());
            let ang = TAU * freq_hz * k as f64 / sample_rate;
            re += v as f64 * w * ang.cos();
            im -= v as f64 * w * ang.sin();
            w_sum += w;
        }
        2.0 * re.hypot(im) / w_sum.max(1e-12)
    }

    fn stereo_tone(freq_hz: f64, amp: f32, sr: u32, frames: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * 2);
        for k in 0..frames {
            let s = (TAU * freq_hz * k as f64 / sr as f64).sin() as f32 * amp;
            out.push(s);
            out.push(s);
        }
        out
    }

    #[test]
    fn same_rate_bypasses_bit_exact() {
        let data = vec![0.125_f32, -0.965, 0.333_333_34, -0.75, 0.0, 0.968];
        let src = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data.clone()),
            48_000,
        );
        assert!(src.bypass);
        assert!(src.table.is_none());
        let out: Vec<f32> = src.collect();
        assert_eq!(out.len(), data.len());
        for (a, b) in out.iter().zip(data.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn same_rate_bypass_soft_caps_overshoot_and_sanitizes_non_finite() {
        let data = vec![
            0.5_f32,
            -0.97,
            1.0,
            1.35,
            -1.25,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        let src = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), data),
            48_000,
        );
        assert!(src.bypass);
        let out: Vec<f32> = src.collect();
        assert_eq!(out.len(), 8);
        // Samples within [-ISP_KNEE, ISP_KNEE] stay bit-exact.
        assert_eq!(out[0].to_bits(), 0.5_f32.to_bits());
        assert_eq!(out[1].to_bits(), (-0.97_f32).to_bits());
        // Hot decoded peaks >= 1.0 stay finite and strictly below unity (<= ISP_HARD_CAP).
        for &s in &out[2..5] {
            assert!(s.is_finite() && s.abs() < 1.0 && s.abs() <= ISP_HARD_CAP + 1e-6);
        }
        assert!(out[2] > ISP_KNEE && out[3] > out[2]);
        assert!(out[4] < -ISP_KNEE);
        // Non-finite samples sanitize to 0.0.
        assert_eq!(out[5].to_bits(), 0.0_f32.to_bits());
        assert_eq!(out[6].to_bits(), 0.0_f32.to_bits());
        assert_eq!(out[7].to_bits(), 0.0_f32.to_bits());
    }

    #[test]
    fn upsample_44k1_to_48k_preserves_treble_and_rejects_imaging() {
        let amp = 0.5_f32;
        for &(freq, max_rolloff_db, min_img_reject_db) in &[
            (1_000.0_f64, 0.05_f64, 80.0_f64),
            (14_000.0, 0.05, 75.0),
            (16_000.0, 0.05, 75.0),
            (18_000.0, 0.50, 70.0),
        ] {
            let data = stereo_tone(freq, amp, 44_100, 4_410);
            let src = SincResamplerSource::new(
                SamplesBuffer::new(nz!(2), nz!(44_100), data),
                48_000,
            );
            assert_eq!(src.sample_rate().get(), 48_000);
            let left: Vec<f32> = src.step_by(2).collect();
            assert_eq!(left.len(), 4_800);

            let sig_amp = dft_amplitude(&left, 48_000.0, freq);
            let gain_db = 20.0 * (sig_amp / amp as f64).max(1e-12).log10();
            assert!(
                gain_db.abs() <= max_rolloff_db,
                "44.1->48k rolloff at {freq} Hz too large: {gain_db:+.3} dB"
            );

            // Spectral imaging mirror of `44100 - freq` folded around 24 kHz = `freq + 3900`.
            let img_freq = (48_000.0 - (44_100.0 - freq)).abs();
            let img_amp = dft_amplitude(&left, 48_000.0, img_freq);
            let img_db = 20.0 * (img_amp / sig_amp.max(1e-12)).max(1e-12).log10();
            assert!(
                img_db <= -min_img_reject_db,
                "44.1->48k imaging mirror at {img_freq} Hz (from {freq} Hz) too hot: {img_db:+.1} dB"
            );
        }
    }

    #[test]
    fn downsample_48k_to_44k1_preserves_passband_and_rejects_aliasing() {
        let amp = 0.5_f32;
        // Passband check at 16 kHz
        let pass_data = stereo_tone(16_000.0, amp, 48_000, 4_800);
        let pass_left: Vec<f32> = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), pass_data),
            44_100,
        )
        .step_by(2)
        .collect();
        assert_eq!(pass_left.len(), 4_410);
        let pass_db = 20.0 * (dft_amplitude(&pass_left, 44_100.0, 16_000.0) / amp as f64).log10();
        assert!(
            pass_db.abs() <= 0.15,
            "48->44.1k passband at 16 kHz drifted: {pass_db:+.3} dB"
        );

        // Stopband check: 23.5 kHz (> 22.05 kHz Nyquist) aliases to 20.6 kHz if unfiltered.
        let stop_data = stereo_tone(23_500.0, amp, 48_000, 4_800);
        let stop_left: Vec<f32> = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), stop_data),
            44_100,
        )
        .step_by(2)
        .collect();
        let alias_amp = dft_amplitude(&stop_left, 44_100.0, 20_600.0);
        let alias_db = 20.0 * (alias_amp / amp as f64).max(1e-12).log10();
        assert!(
            alias_db <= -70.0,
            "48->44.1k stopband alias from 23.5 kHz too hot: {alias_db:+.1} dB"
        );
    }

    #[test]
    fn isp_soft_cap_prevents_intersample_clipping_on_brickwalled_signal() {
        // Brickwalled ±1.0 signal with sharp transitions triggers sinc Gibbs overshoot (> 1.0).
        let mut data = Vec::with_capacity(4_410 * 2);
        for k in 0..4_410 {
            let s = if (k / 2) % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
            data.push(s);
            data.push(s);
        }
        let peak = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(44_100), data),
            48_000,
        )
        .fold(0.0_f32, |acc, x| {
            assert!(x.is_finite());
            acc.max(x.abs())
        });
        assert!(
            peak <= ISP_HARD_CAP + 1e-6,
            "ISP soft cap failed: peak={peak}"
        );
        assert!(peak > 0.95, "Signal over-attenuated: peak={peak}");
    }

    #[test]
    fn rodio_player_get_pos_stays_time_accurate_across_44k1_to_48k() {
        let (mixer, mut out_mixer) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let player = Player::connect_new(&mixer);
        // 2.000 seconds of 44.1 kHz stereo audio.
        let data = stereo_tone(440.0, 0.25, 44_100, 44_100 * 2);
        player.append(SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(44_100), data),
            48_000,
        ));

        // Pull exactly 1.000 second of 48 kHz stereo output (48,000 frames = 96,000 samples).
        for _ in 0..(48_000 * 2) {
            let _ = out_mixer.next();
        }
        let pos_secs = player.get_pos().as_secs_f64();
        player.stop();
        assert!(
            (pos_secs - 1.0).abs() < 0.02,
            "Player::get_pos drifted during 44.1->48k resample: got {pos_secs:.4}s"
        );
    }

    #[test]
    fn mono_nan_and_try_seek_reset_cleanly() {
        // 100 ms of 0.4 + injected NaN, followed by 100 ms of silence (200 ms total @ 44.1 kHz).
        let mut data = vec![0.4_f32; 4_410];
        data[100] = f32::NAN;
        data.extend(std::iter::repeat_n(0.0_f32, 4_410));

        let mut src = SincResamplerSource::new(
            SamplesBuffer::new(nz!(1), nz!(44_100), data),
            48_000,
        );
        for _ in 0..2_400 {
            let s = src.next().unwrap();
            assert!(s.is_finite());
        }
        // Seek into the silent 100..200 ms region (120 ms) and prove post-seek samples are
        // actually produced with zero stale pre-seek ring bleed.
        src.try_seek(Duration::from_millis(120)).unwrap();
        let mut pulled = 0usize;
        let mut max_after_seek = 0.0_f32;
        for _ in 0..1_024 {
            if let Some(s) = src.next() {
                pulled += 1;
                max_after_seek = max_after_seek.max(s.abs());
            }
        }
        assert_eq!(pulled, 1_024, "post-seek loop must actually read silent samples");
        assert!(
            max_after_seek < 1e-6,
            "try_seek must flush resampler ring cleanly: max={max_after_seek}"
        );
    }

    #[test]
    fn downsample_32k_and_16k_match_actual_rate_ratio() {
        let amp = 0.5_f32;
        // 48 -> 32 kHz (Nyquist 16 kHz): 13 kHz passband retained; 17.5 kHz stopband rejected.
        let p32: Vec<f32> = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), stereo_tone(13_000.0, amp, 48_000, 4_800)),
            32_000,
        )
        .step_by(2)
        .collect();
        let p32_db = 20.0 * (dft_amplitude(&p32, 32_000.0, 13_000.0) / amp as f64).log10();
        assert!(
            p32_db > -3.5,
            "48->32k over-attenuated 13 kHz passband: {p32_db:+.2} dB"
        );

        let s32: Vec<f32> = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), stereo_tone(17_500.0, amp, 48_000, 4_800)),
            32_000,
        )
        .step_by(2)
        .collect();
        let s32_db = 20.0 * (dft_amplitude(&s32, 32_000.0, 14_500.0) / amp as f64).max(1e-12).log10();
        assert!(
            s32_db < -65.0,
            "48->32k leaked 17.5 kHz alias at 14.5 kHz: {s32_db:+.1} dB"
        );

        // 48 -> 16 kHz (Nyquist 8 kHz): 9 kHz aliases to 7 kHz unless ratio-matched cutoff runs.
        let s16: Vec<f32> = SincResamplerSource::new(
            SamplesBuffer::new(nz!(2), nz!(48_000), stereo_tone(9_000.0, amp, 48_000, 4_800)),
            16_000,
        )
        .step_by(2)
        .collect();
        let s16_db = 20.0 * (dft_amplitude(&s16, 16_000.0, 7_000.0) / amp as f64).max(1e-12).log10();
        assert!(
            s16_db < -45.0,
            "48->16k leaked 9 kHz alias at 7 kHz: {s16_db:+.1} dB"
        );

        // Extreme ratios (< 1/10) must stay strictly below destination Nyquist (`0.5 * ratio`),
        // and populating >12 distinct ratios must never evict/substitute a different cutoff table.
        assert!(cutoff_for_rates(192_000, 16_000) < 0.5 * (16_000.0 / 192_000.0));
        assert!(cutoff_for_rates(192_000, 8_000) < 0.5 * (8_000.0 / 192_000.0));
        for dst in (10_000..=38_000).step_by(2_000) {
            let _ = table_for_rates(48_000, dst);
        }
        assert!(!Arc::ptr_eq(
            &table_for_rates(48_000, 38_000),
            &table_for_rates(48_000, 41_000),
        ));
    }

    #[test]
    fn post_resampler_resume_fade_covers_retained_ring_frames_and_multichannel() {
        // Case A: 44.1 -> 48 kHz active resampling with 16 full-amplitude frames already in ring.
        let ctrl = Arc::new(PlayerGainControl::new(1.0));
        let data = vec![0.8_f32; 4_410 * 2];
        let mut src = SincResamplerSource::with_resume_control(
            SamplesBuffer::new(nz!(2), nz!(44_100), data),
            48_000,
            Some(ctrl.clone()),
        );
        for _ in 0..160 {
            let _ = src.next().unwrap();
            let _ = src.next().unwrap();
        }
        ctrl.trigger_resume_fade();
        let first_l = src.next().unwrap();
        let first_r = src.next().unwrap();
        assert!(
            first_l.abs() < 1e-5 && first_r.abs() < 1e-5,
            "first resumed 44.1->48k frame must start at 0.0 despite retained ring frames: ({first_l}, {first_r})"
        );
        let mut prev = first_l;
        let mut max_step = 0.0_f32;
        for _ in 0..400 {
            let l = src.next().unwrap();
            let _ = src.next().unwrap();
            max_step = max_step.max((l - prev).abs());
            prev = l;
        }
        assert!(max_step < 0.01, "resumed ramp clicked: max_step={max_step:.4}");
        assert!((prev - 0.8).abs() < 0.02);

        // Case B: 4-channel (>2ch bypass) stream also gets frame-aligned 6 ms resume fade.
        let ctrl4 = Arc::new(PlayerGainControl::new(1.0));
        let data4 = vec![0.75_f32; 2_000 * 4];
        let mut src4 = SincResamplerSource::with_resume_control(
            SamplesBuffer::new(nz!(4), nz!(48_000), data4),
            48_000,
            Some(ctrl4.clone()),
        );
        for _ in 0..16 {
            assert!((src4.next().unwrap() - 0.75).abs() < 1e-6);
        }
        ctrl4.trigger_resume_fade();
        for ch in 0..4 {
            let s = src4.next().unwrap();
            assert!(s.abs() < 1e-5, "4ch resumed frame 0 ch={ch} must be 0.0, got {s}");
        }
        for _ in 0..(400 * 4) {
            let _ = src4.next().unwrap();
        }
        assert!((src4.next().unwrap() - 0.75).abs() < 1e-5);

        // Case C: pause split between L and R samples must also start the resumed R sample at 0.0
        // on both the resampled path (`pending_right`) and the same-rate bypass path.
        let ctrl_split = Arc::new(PlayerGainControl::new(1.0));
        let mut src_rs = SincResamplerSource::with_resume_control(
            SamplesBuffer::new(nz!(2), nz!(44_100), vec![0.8_f32; 512 * 2]),
            48_000,
            Some(ctrl_split.clone()),
        );
        for _ in 0..32 {
            let _ = src_rs.next().unwrap();
            let _ = src_rs.next().unwrap();
        }
        let _left_before_pause = src_rs.next().unwrap();
        ctrl_split.trigger_resume_fade();
        assert!(
            src_rs.next().unwrap().abs() < 1e-5,
            "split-frame pending_right after resume must be muted to 0.0"
        );

        let ctrl_bp = Arc::new(PlayerGainControl::new(1.0));
        let mut src_bp = SincResamplerSource::with_resume_control(
            SamplesBuffer::new(nz!(2), nz!(48_000), vec![0.8_f32; 512 * 2]),
            48_000,
            Some(ctrl_bp.clone()),
        );
        let _left_bp = src_bp.next().unwrap();
        ctrl_bp.trigger_resume_fade();
        assert!(
            src_bp.next().unwrap().abs() < 1e-5,
            "split-frame bypass ch 1 after resume must be muted to 0.0"
        );
    }
}
