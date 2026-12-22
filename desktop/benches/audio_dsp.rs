// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Throughput of the real-time audio DSP chain that every played sample goes through
//! (`decode.rs::attach_source_to_player`): EQ -> TimePitch -> MasterFx -> SincResampler.
//!
//! `motly-scl` is a binary crate, so the self-contained DSP modules are compiled into this
//! bench with `#[path]`, mirroring the `crate::audio::*` layout they reference.
//!
//! Each benchmark drains 1 second of 44.1 kHz stereo audio. Building the source (and its
//! one-off buffers) happens in `with_inputs`, outside the measured section.
//!
//! Run with `cargo codspeed build && cargo codspeed run` (see CONTRIBUTING.md).

// Only the DSP subset of the app is compiled here, so app-facing items and test-only imports
// are unused. Clippy already lints these files through the `motly-scl` binary target.
#[path = "../src/audio"]
#[allow(dead_code, unused_imports, clippy::all)]
mod audio {
    pub mod bass_boost;
    pub mod eq;
    pub mod fx_chain;
    pub mod loudness;
    pub mod pitch;
    pub mod resampler;
    pub mod space_reverb;
}

use std::f32::consts::TAU;
use std::hint::black_box;
use std::num::NonZero;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use divan::Bencher;
use rodio::buffer::SamplesBuffer;
use rodio::Source;

use audio::bass_boost::BassBoostPreset;
use audio::eq::{EqParams, EqSource, PRESETS};
use audio::fx_chain::{MasterFxHandles, MasterFxSource, PlayerGainControl};
use audio::pitch::{TimePitchParams, TimePitchSource};
use audio::resampler::SincResamplerSource;
use audio::space_reverb::SpaceReverbPreset;

const SRC_RATE: u32 = 44_100;
const OUT_RATE: u32 = 48_000;
const FRAMES: usize = SRC_RATE as usize; // 1 s

fn main() {
    divan::main();
}

/// Deterministic music-like stereo signal: bass + mid + treble tones with slow amplitude motion.
fn test_signal() -> &'static [f32] {
    static SIGNAL: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    SIGNAL.get_or_init(|| {
        let mut out = Vec::with_capacity(FRAMES * 2);
        for k in 0..FRAMES {
            let t = k as f32 / SRC_RATE as f32;
            let env = 0.6 + 0.4 * (TAU * 2.0 * t).sin();
            let bass = 0.45 * (TAU * 55.0 * t).sin();
            let mid = 0.25 * (TAU * 440.0 * t).sin();
            let high = 0.08 * (TAU * 6_000.0 * t).sin();
            out.push(env * (bass + mid + high));
            out.push(env * (bass - mid + 0.5 * high));
        }
        out
    })
}

fn input() -> SamplesBuffer {
    SamplesBuffer::new(
        NonZero::new(2).unwrap(),
        NonZero::new(SRC_RATE).unwrap(),
        test_signal().to_vec(),
    )
}

fn drain<S: Source<Item = f32>>(src: S) -> f32 {
    src.fold(0.0f32, |acc, s| acc + s)
}

fn eq_params(enabled: bool) -> Arc<EqParams> {
    let p = Arc::new(EqParams::default());
    // "Electronic": boosts both ends of the spectrum, so every band is active.
    p.set(enabled, &PRESETS[3].1, true);
    p
}

fn fx_handles(stacked: bool) -> MasterFxHandles {
    let handles = MasterFxHandles::default();
    if stacked {
        handles.loudness.set_enabled(true);
        handles
            .bass_boost
            .set(&BassBoostPreset::Punchy.default_config());
        handles
            .space_reverb
            .set(&SpaceReverbPreset::ConcertHall.default_config());
        handles.crossfade_active.store(false, Ordering::Release);
    }
    handles
}

fn time_pitch(speed: f32, semitones: f32) -> Arc<TimePitchParams> {
    let p = Arc::new(TimePitchParams::default());
    p.set_speed(speed);
    p.set_pitch_semitones(semitones);
    p
}

/// Builds the process-cached 44.1 -> 48 kHz sinc table once, so it is not measured.
fn warm_sinc_table() {
    let src = SincResamplerSource::with_resume_control(input(), OUT_RATE, None);
    drop(src);
}

/// 10-band graphic EQ (`EqSource`).
#[divan::bench]
fn eq_10_band(bencher: Bencher) {
    bencher
        .with_inputs(|| EqSource::new(input(), eq_params(true)))
        .bench_local_values(|src| black_box(drain(src)));
}

/// WSOLA time-stretch + pitch shift (`TimePitchSource`), as used by the speed/pitch controls.
#[divan::bench(args = [(1.25, 0.0), (1.0, 3.0)])]
fn time_pitch_wsola(bencher: Bencher, (speed, semitones): (f32, f32)) {
    bencher
        .with_inputs(|| TimePitchSource::new(input(), time_pitch(speed, semitones)))
        .bench_local_values(|src| black_box(drain(src)));
}

mod master_fx {
    use super::*;

    fn run(bencher: Bencher, stacked: bool) {
        bencher
            .with_inputs(|| {
                MasterFxSource::with_gain_control(
                    input(),
                    fx_handles(stacked),
                    Arc::new(PlayerGainControl::new(0.8)),
                )
            })
            .bench_local_values(|src| black_box(drain(src)));
    }

    /// Default settings: no effect enabled, only the gain smoothing runs.
    #[divan::bench]
    fn effects_off(bencher: Bencher) {
        run(bencher, false);
    }

    /// Loudness AGC + Punchy Bass Boost + Concert Hall reverb + soft limiter.
    #[divan::bench]
    fn effects_stacked(bencher: Bencher) {
        run(bencher, true);
    }
}

/// Kaiser-windowed sinc resampler, 44.1 kHz -> 48 kHz output device.
#[divan::bench]
fn sinc_resample_44k1_to_48k(bencher: Bencher) {
    warm_sinc_table();
    bencher
        .with_inputs(|| SincResamplerSource::with_resume_control(input(), OUT_RATE, None))
        .bench_local_values(|src| black_box(drain(src)));
}

mod full_chain {
    use super::*;

    /// Same wiring as `decode.rs::attach_source_to_player`.
    fn run(bencher: Bencher, stacked: bool) {
        warm_sinc_table();
        bencher
            .with_inputs(|| {
                let gain = Arc::new(PlayerGainControl::new(0.8));
                let eq_src = EqSource::new(input(), eq_params(stacked));
                let pitch = if stacked {
                    time_pitch(1.25, 0.0)
                } else {
                    time_pitch(1.0, 0.0)
                };
                let pitch_src = TimePitchSource::new(eq_src, pitch);
                let fx_src =
                    MasterFxSource::with_gain_control(pitch_src, fx_handles(stacked), gain.clone());
                SincResamplerSource::with_resume_control(fx_src, OUT_RATE, Some(gain))
            })
            .bench_local_values(|src| black_box(drain(src)));
    }

    /// Default playback: every effect off, resampling to a 48 kHz device.
    #[divan::bench]
    fn default_settings(bencher: Bencher) {
        run(bencher, false);
    }

    /// EQ + 1.25x speed + loudness + bass boost + reverb + resampling.
    #[divan::bench]
    fn all_effects(bencher: Bencher) {
        run(bencher, true);
    }
}
