// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::num::NonZero;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opus_decoder::OpusDecoder;
use rodio::mixer::Mixer;
use rodio::source::SeekError;
use rodio::{Decoder, Player, Source};

use crate::audio::eq::{EqParams, EqSource};
use crate::audio::fx_chain::{MasterFxHandles, MasterFxSource, PlayerGainControl};
use crate::audio::pitch::{TimePitchParams, TimePitchSource};
use crate::audio::prefetch::PcmPrefetchSource;
use crate::audio::resampler::SincResamplerSource;

/// Bundles a `rodio::Player` with its dedicated lock-free post-limiter `PlayerGainControl`
/// so volume/crossfade/sleep-fade changes smooth per-sample without stepped `Amplify` zippering
/// and resumes apply a click-free 6 ms micro fade-in while keeping `Player::is_paused()` untouched.
pub struct ManagedPlayer {
    pub player: Player,
    pub gain: Arc<PlayerGainControl>,
    underflow_tracker: Option<(Arc<AtomicU64>, u32)>,
}

impl std::ops::Deref for ManagedPlayer {
    type Target = Player;

    fn deref(&self) -> &Self::Target {
        &self.player
    }
}

impl ManagedPlayer {
    #[inline]
    pub fn set_smooth_gain(&self, gain: f32) {
        self.gain.set_gain(gain);
    }

    #[inline]
    pub fn resume_with_fade(&self) {
        self.gain.trigger_resume_fade();
        self.player.play();
    }

    /// Cumulative input-stream seconds of synthetic silence emitted during upstream
    /// prefetch stalls (zero for cached direct-read streams).
    #[inline]
    pub fn underflow_song_secs(&self) -> f64 {
        match self.underflow_tracker {
            Some((ref frames, sr)) if sr > 0 => {
                frames.load(Ordering::Relaxed) as f64 / f64::from(sr)
            }
            _ => 0.0,
        }
    }
}

const READ_BUF_CAPACITY: usize = 32 * 1024;
const OPUS_SAMPLE_RATE: u32 = 48_000;
const OPUS_MAX_FRAME_SAMPLES: usize = 5760;

pub fn is_ogg_opus(bytes: &[u8]) -> bool {
    bytes.len() >= 36
        && &bytes[0..4] == b"OggS"
        && bytes[..bytes.len().min(64)]
            .windows(8)
            .any(|w| w == b"OpusHead")
}

/// Counts samples at 48 kHz in an Opus packet from its RFC 6716 TOC byte.
fn opus_packet_samples_48k(pkt: &[u8]) -> u64 {
    let Some(&toc) = pkt.first() else {
        return 960;
    };
    let config = toc >> 3;
    let frame_samples: u64 = match config {
        0..=11 => match config % 4 {
            0 => 480,
            1 => 960,
            2 => 1920,
            _ => 2880,
        },
        12..=15 => {
            if config % 2 == 0 {
                480
            } else {
                960
            }
        }
        16..=31 => match config % 4 {
            0 => 120,
            1 => 240,
            2 => 480,
            _ => 960,
        },
        _ => 960,
    };
    let frame_count: u64 = match toc & 0x03 {
        0 => 1,
        1 | 2 => 2,
        _ => pkt.get(1).map(|b| (b & 0x3F) as u64).unwrap_or(1).max(1),
    };
    frame_samples * frame_count
}

const PANIC_SAFE_BLOCK_CAP: usize = 512;

/// Computes the number of samples `PanicSafeSource` should pull in a single `catch_unwind`
/// block, aligned to whole multi-channel frames and bounded by `current_span_len()` so it
/// never crosses a format-changing span boundary.
///
/// Guards against degenerate `channels == 0 || channels > PANIC_SAFE_BLOCK_CAP` by falling
/// back to single-sample pulls (`1`).
#[inline]
fn panic_safe_block_len(channels: usize, span_len: Option<usize>) -> usize {
    if channels == 0 || channels > PANIC_SAFE_BLOCK_CAP {
        return 1;
    }
    let max_aligned = (PANIC_SAFE_BLOCK_CAP / channels) * channels;
    match span_len {
        None => max_aligned,
        Some(0) => 1,
        Some(rem) => {
            let clamped = rem.min(max_aligned);
            if clamped >= channels {
                (clamped / channels) * channels
            } else {
                clamped
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InnerSpanState {
    /// Positioned at the start of a span (initial state, after exhausting a finite span,
    /// or after `try_seek`). On the next refill, pull sample 0 first so lazy-decoding
    /// sources like rodio 0.22 `SymphoniaDecoder` decode the new packet and update
    /// `channels()`, `sample_rate()`, and total `current_span_len()` before sizing the block.
    StartOfSpan,
    /// Mid-span inside a finite packet with `rem > 0` samples still unpulled from `inner`.
    Remaining(usize),
    /// Inner source reported `current_span_len() == None` (uniform format for entire stream).
    Infinite,
}

/// Wraps any `rodio::Source` so panics inside third-party demuxers or codecs
/// (`symphonia-format-isomp4`, `opus-decoder`, etc.) cleanly end the track
/// instead of unwinding into the CPAL WASAPI audio output callback.
///
/// Pulls frame-aligned blocks up to `PANIC_SAFE_BLOCK_CAP` (512 samples inline,
/// zero heap allocation) per `catch_unwind` instead of per-sample to cut RT overhead.
pub struct PanicSafeSource<S: Source> {
    inner: Option<S>,
    channels: NonZero<u16>,
    sample_rate: NonZero<u32>,
    total_duration: Option<Duration>,
    buf: [f32; PANIC_SAFE_BLOCK_CAP],
    buf_pos: usize,
    buf_len: usize,
    /// Single boundary sample parked when a mid-packet seek crosses into a packet whose
    /// `(channels, sample_rate)` differs from the current block, keeping spans unmixed.
    pending_sample: Option<(f32, NonZero<u16>, NonZero<u32>)>,
    span_state: InnerSpanState,
    inner_ended: bool,
}

impl<S: Source> PanicSafeSource<S> {
    pub fn try_new(source: S) -> Result<Self, String> {
        let (channels, sample_rate, total_duration) = catch_unwind(AssertUnwindSafe(|| {
            (
                source.channels(),
                source.sample_rate(),
                source.total_duration(),
            )
        }))
        .map_err(|_| "Audio source metadata probe panicked".to_string())?;

        Ok(Self {
            inner: Some(source),
            channels,
            sample_rate,
            total_duration,
            buf: [0.0; PANIC_SAFE_BLOCK_CAP],
            buf_pos: 0,
            buf_len: 0,
            pending_sample: None,
            span_state: InnerSpanState::StartOfSpan,
            inner_ended: false,
        })
    }

    fn refill_block(&mut self) -> bool {
        let Some(inner) = self.inner.as_mut() else {
            return false;
        };
        let buf = &mut self.buf;
        let mut written = 0usize;
        let mut ended = false;
        let mut span_channels = self.channels;
        let mut span_rate = self.sample_rate;
        let mut next_span_state = self.span_state;
        let mut new_pending: Option<(f32, NonZero<u16>, NonZero<u32>)> = None;
        let parked = self.pending_sample.take();

        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let span_remaining_cap = if let Some((sample, ch, sr)) = parked {
                buf[0] = sample;
                written = 1;
                span_channels = ch;
                span_rate = sr;
                match inner.current_span_len() {
                    None => {
                        next_span_state = InnerSpanState::Infinite;
                        None
                    }
                    Some(total) => Some(total),
                }
            } else {
                match next_span_state {
                    InnerSpanState::StartOfSpan => {
                        // Pull sample 0 first so lazy-decoding sources (e.g. SymphoniaDecoder)
                        // advance onto the new packet before querying format & total span length.
                        match inner.next() {
                            Some(sample) => {
                                buf[0] = sample;
                                written = 1;
                            }
                            None => {
                                ended = true;
                                return;
                            }
                        }
                        span_channels = inner.channels();
                        span_rate = inner.sample_rate();
                        match inner.current_span_len() {
                            None => {
                                next_span_state = InnerSpanState::Infinite;
                                None
                            }
                            Some(total) => Some(total),
                        }
                    }
                    InnerSpanState::Remaining(rem) => {
                        span_channels = inner.channels();
                        span_rate = inner.sample_rate();
                        Some(rem)
                    }
                    InnerSpanState::Infinite => {
                        span_channels = inner.channels();
                        span_rate = inner.sample_rate();
                        None
                    }
                }
            };

            let target = panic_safe_block_len(span_channels.get() as usize, span_remaining_cap);
            let mut hit_format_boundary = false;
            while written < target {
                match inner.next() {
                    Some(sample) => {
                        if span_remaining_cap.is_some() {
                            let ch = inner.channels();
                            let sr = inner.sample_rate();
                            if ch != span_channels || sr != span_rate {
                                new_pending = Some((sample, ch, sr));
                                hit_format_boundary = true;
                                break;
                            }
                        }
                        buf[written] = sample;
                        written += 1;
                    }
                    None => {
                        ended = true;
                        break;
                    }
                }
            }

            if hit_format_boundary {
                next_span_state = InnerSpanState::StartOfSpan;
            } else if let Some(cap) = span_remaining_cap {
                let rem = cap.saturating_sub(written);
                next_span_state = if rem == 0 {
                    InnerSpanState::StartOfSpan
                } else {
                    InnerSpanState::Remaining(rem)
                };
            }
        }))
        .is_err();

        self.buf_pos = 0;
        self.buf_len = written;
        self.channels = span_channels;
        self.sample_rate = span_rate;
        if ended || panicked {
            self.inner = None;
            self.inner_ended = true;
            self.pending_sample = None;
            self.span_state = InnerSpanState::StartOfSpan;
        } else {
            self.pending_sample = new_pending;
            self.span_state = next_span_state;
        }
        written > 0
    }
}

impl<S: Source> Iterator for PanicSafeSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.buf_pos < self.buf_len {
            let sample = self.buf[self.buf_pos];
            self.buf_pos += 1;
            return Some(sample);
        }
        if self.refill_block() {
            let sample = self.buf[0];
            self.buf_pos = 1;
            Some(sample)
        } else {
            None
        }
    }
}

impl<S: Source> Source for PanicSafeSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        let buffered = self.buf_len.saturating_sub(self.buf_pos);
        if buffered > 0 {
            if self.inner_ended {
                return Some(buffered);
            }
            return match self.span_state {
                InnerSpanState::Infinite => None,
                InnerSpanState::StartOfSpan => Some(buffered),
                InnerSpanState::Remaining(rem) => Some(buffered.saturating_add(rem)),
            };
        }
        if self.inner_ended {
            return Some(0);
        }
        match self.span_state {
            InnerSpanState::Infinite => None,
            InnerSpanState::Remaining(rem) => Some(rem),
            InnerSpanState::StartOfSpan => {
                let inner = self.inner.as_ref()?;
                catch_unwind(AssertUnwindSafe(|| inner.current_span_len()))
                    .ok()
                    .flatten()
            }
        }
    }

    fn channels(&self) -> NonZero<u16> {
        if self.buf_pos >= self.buf_len {
            if let Some((_, ch, _)) = self.pending_sample {
                return ch;
            }
        }
        self.channels
    }

    fn sample_rate(&self) -> NonZero<u32> {
        if self.buf_pos >= self.buf_len {
            if let Some((_, _, sr)) = self.pending_sample {
                return sr;
            }
        }
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        // Always flush buffered pre-seek samples so stale audio cannot play after seek.
        self.buf_pos = 0;
        self.buf_len = 0;
        self.pending_sample = None;
        self.span_state = InnerSpanState::StartOfSpan;
        let Some(inner) = self.inner.as_mut() else {
            return Err(SeekError::NotSupported {
                underlying_source: "stream ended",
            });
        };
        match catch_unwind(AssertUnwindSafe(|| {
            let res = inner.try_seek(pos);
            let ch = inner.channels();
            let sr = inner.sample_rate();
            (res, ch, sr)
        })) {
            Ok((res, ch, sr)) => {
                if res.is_ok() {
                    self.channels = ch;
                    self.sample_rate = sr;
                    self.inner_ended = false;
                }
                res
            }
            Err(_) => {
                self.inner = None;
                self.inner_ended = true;
                Err(SeekError::NotSupported {
                    underlying_source: "decoder seek panicked",
                })
            }
        }
    }
}

/// Parses RFC 7845 §5.1 `OpusHead` output gain (bytes `16..18`, signed Q7.8 dB)
/// into a linear amplitude multiplier (`1.0` when `0` or header is too short).
fn opus_head_output_gain_linear(head: &[u8]) -> f32 {
    if head.len() < 18 {
        return 1.0;
    }
    let raw_q78 = i16::from_le_bytes([head[16], head[17]]);
    if raw_q78 == 0 {
        return 1.0;
    }
    let gain_db = f64::from(raw_q78) / 256.0;
    let linear = 10.0_f64.powf(gain_db / 20.0) as f32;
    if linear.is_finite() && linear >= 0.0 {
        linear
    } else {
        1.0
    }
}

/// Pure-Rust streaming Ogg Opus source backed by `ogg` + `opus-decoder`.
pub struct OpusSource<R: Read + Seek> {
    reader: ogg::reading::PacketReader<R>,
    decoder: OpusDecoder,
    channels: NonZero<u16>,
    output_gain: f32,
    /// Reusable PCM scratch buffer sized once (`5760 * channels`) to avoid per-packet allocations.
    scratch: Vec<f32>,
    buf_len: usize,
    buf_pos: usize,
    serial: u32,
    pre_skip: usize,
    samples_skipped: usize,
    head_pre_skip: usize,
    queued: VecDeque<Vec<u8>>,
}

impl<R: Read + Seek> OpusSource<R> {
    pub fn from_reader(reader: R) -> Result<Self, String> {
        let mut reader = ogg::reading::PacketReader::new(reader);

        let head_pkt = reader
            .read_packet()
            .map_err(|e| format!("OGG read error: {e}"))?
            .ok_or_else(|| "Missing OpusHead packet".to_string())?;

        let head = &head_pkt.data;
        if head.len() < 19 || &head[..8] != b"OpusHead" {
            return Err("Invalid OpusHead header".to_string());
        }

        let serial = head_pkt.stream_serial();
        let ch_count = if head[9] == 1 { 1usize } else { 2usize };
        let pre_skip = u16::from_le_bytes([head[10], head[11]]) as usize;
        let output_gain = opus_head_output_gain_linear(head);

        // Skip OpusTags packet.
        reader
            .read_packet()
            .map_err(|e| format!("OGG OpusTags read error: {e}"))?;

        let decoder = OpusDecoder::new(OPUS_SAMPLE_RATE, ch_count)
            .map_err(|e| format!("OpusDecoder init error: {e:?}"))?;

        Ok(Self {
            reader,
            decoder,
            channels: NonZero::new(ch_count as u16).unwrap(),
            output_gain,
            scratch: vec![0.0f32; OPUS_MAX_FRAME_SAMPLES * ch_count],
            buf_len: 0,
            buf_pos: 0,
            serial,
            pre_skip: pre_skip * ch_count,
            samples_skipped: 0,
            head_pre_skip: pre_skip,
            queued: VecDeque::new(),
        })
    }

    fn decode_next_packet(&mut self) -> bool {
        let channels = self.channels.get() as usize;
        loop {
            let packet = match self.queued.pop_front() {
                Some(pkt) => pkt,
                None => match self.reader.read_packet() {
                    Ok(Some(pkt)) => pkt.data,
                    _ => return false,
                },
            };
            if packet.is_empty() {
                continue;
            }
            let Ok(samples_per_ch) = self.decoder.decode_float(&packet, &mut self.scratch, false)
            else {
                continue;
            };
            let total = (samples_per_ch * channels).min(self.scratch.len());
            if total == 0 {
                continue;
            }
            if self.samples_skipped < self.pre_skip {
                let skip = (self.pre_skip - self.samples_skipped).min(total);
                self.samples_skipped += skip;
                if skip >= total {
                    continue;
                }
                self.buf_pos = skip;
            } else {
                self.buf_pos = 0;
            }
            if (self.output_gain - 1.0).abs() > f32::EPSILON {
                let gain = self.output_gain;
                for s in &mut self.scratch[self.buf_pos..total] {
                    *s *= gain;
                }
            }
            self.buf_len = total;
            return true;
        }
    }
}

impl<R: Read + Seek> Iterator for OpusSource<R> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.buf_pos >= self.buf_len && !self.decode_next_packet() {
            return None;
        }
        let sample = self.scratch[self.buf_pos];
        self.buf_pos += 1;
        Some(sample)
    }
}

impl<R: Read + Seek> Source for OpusSource<R> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> NonZero<u16> {
        self.channels
    }

    fn sample_rate(&self) -> NonZero<u32> {
        NonZero::new(OPUS_SAMPLE_RATE).unwrap()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let target_gp = (pos.as_secs_f64() * OPUS_SAMPLE_RATE as f64) as u64;
        self.reader
            .seek_absgp(Some(self.serial), target_gp)
            .map_err(|_| SeekError::NotSupported {
                underlying_source: "ogg seek failed",
            })?;

        self.queued.clear();
        let mut samples = 0u64;
        let mut end_gp = None;
        while let Ok(Some(pkt)) = self.reader.read_packet() {
            if !pkt.data.is_empty() {
                samples += opus_packet_samples_48k(&pkt.data);
            }
            let last = pkt.last_in_page();
            let gp = pkt.absgp_page();
            self.queued.push_back(pkt.data);
            if last {
                end_gp = Some(gp);
                break;
            }
            if self.queued.len() > 512 {
                break;
            }
        }

        let skip_frames = end_gp
            .map(|end| {
                let page_start = end.saturating_sub(samples);
                (target_gp + self.head_pre_skip as u64).saturating_sub(page_start)
            })
            .unwrap_or(0);

        let channels = self.channels.get() as usize;
        self.decoder =
            OpusDecoder::new(OPUS_SAMPLE_RATE, channels).map_err(|_| SeekError::NotSupported {
                underlying_source: "opus decoder reinit failed",
            })?;
        self.buf_len = 0;
        self.buf_pos = 0;
        self.pre_skip = skip_frames as usize * channels;
        self.samples_skipped = 0;
        Ok(())
    }
}

type PreparedSource<S> = (PanicSafeSource<S>, Option<f64>, f64);

/// Computes a frame-aligned sample count for skipping `secs` seconds on an unseekable stream
/// so multi-channel streams never land mid-frame and swap L/R channels.
fn aligned_skip_sample_count(secs: f64, sample_rate: u32, channels: u16) -> usize {
    if !secs.is_finite() || secs <= 0.05 || sample_rate == 0 || channels == 0 {
        return 0;
    }
    let frames = (secs * f64::from(sample_rate)).round();
    if !frames.is_finite() || frames <= 0.0 {
        return 0;
    }
    (frames as usize).saturating_mul(usize::from(channels))
}

/// Discards `secs` of decoded PCM samples on an unseekable stream (e.g. HLS `GrowingReader`)
/// right before `player.append(...)` on the blocking pool so mid-segment resume lands on the
/// exact frame-aligned timestamp with zero extra RAM and zero real-time callback work.
fn skip_decoded_samples<S: Source<Item = f32>>(safe: &mut PanicSafeSource<S>, secs: f64) -> f64 {
    let sr = safe.sample_rate().get();
    let ch = safe.channels().get();
    let target_samples = aligned_skip_sample_count(secs, sr, ch);
    if target_samples == 0 {
        return 0.0;
    }
    let mut skipped = 0usize;
    while skipped < target_samples {
        if safe.next().is_none() {
            break;
        }
        skipped += 1;
    }
    (skipped as f64) / (f64::from(sr) * f64::from(ch))
}

fn open_opus_source<R: Read + Seek>(
    buffered: BufReader<R>,
    enable_seek: bool,
    initial_seek_secs: f64,
) -> Result<PreparedSource<OpusSource<BufReader<R>>>, String> {
    let mut source = catch_unwind(AssertUnwindSafe(|| OpusSource::from_reader(buffered)))
        .map_err(|_| "Opus decoder init panicked".to_string())??;
    let mut applied_seek = 0.0f64;
    if enable_seek && initial_seek_secs.is_finite() && initial_seek_secs > 0.05 {
        let seek_res = catch_unwind(AssertUnwindSafe(|| {
            source.try_seek(Duration::from_secs_f64(initial_seek_secs))
        }));
        if matches!(seek_res, Ok(Ok(()))) {
            applied_seek = initial_seek_secs;
        }
    }
    let mut safe = PanicSafeSource::try_new(source)?;
    if !enable_seek && initial_seek_secs.is_finite() && initial_seek_secs > 0.05 {
        applied_seek = skip_decoded_samples(&mut safe, initial_seek_secs);
    }
    let dur = safe.total_duration().map(|d| d.as_secs_f64());
    Ok((safe, dur, applied_seek))
}

fn open_symphonia_source<R: Read + Seek + Send + Sync + 'static>(
    buffered: BufReader<R>,
    byte_len: u64,
    enable_seek: bool,
    initial_seek_secs: f64,
) -> Result<PreparedSource<Decoder<BufReader<R>>>, String> {
    let mut builder = Decoder::builder()
        .with_data(buffered)
        .with_seekable(enable_seek);
    if byte_len > 0 {
        builder = builder.with_byte_len(byte_len);
    }
    let mut source = catch_unwind(AssertUnwindSafe(|| builder.build()))
        .map_err(|_| "Decoder probe interrupted by stream boundary".to_string())?
        .map_err(|e| format!("Failed to decode stream: {e}"))?;
    let mut applied_seek = 0.0f64;
    if enable_seek && initial_seek_secs.is_finite() && initial_seek_secs > 0.05 {
        let seek_res = catch_unwind(AssertUnwindSafe(|| {
            source.try_seek(Duration::from_secs_f64(initial_seek_secs))
        }));
        if matches!(seek_res, Ok(Ok(()))) {
            applied_seek = initial_seek_secs;
        }
    }
    let mut safe = PanicSafeSource::try_new(source)?;
    if !enable_seek && initial_seek_secs.is_finite() && initial_seek_secs > 0.05 {
        applied_seek = skip_decoded_samples(&mut safe, initial_seek_secs);
    }
    let dur = safe.total_duration().map(|d| d.as_secs_f64());
    Ok((safe, dur, applied_seek))
}

#[allow(clippy::too_many_arguments)]
fn attach_source_to_player<S>(
    source: S,
    mixer: &Mixer,
    output_sample_rate: u32,
    volume: f32,
    rate_nudge_bits: Option<Arc<AtomicU32>>,
    eq_params: Arc<EqParams>,
    time_pitch: Arc<TimePitchParams>,
    fx_handles: MasterFxHandles,
    start_paused: bool,
    underflow_tracker: Option<(Arc<AtomicU64>, u32)>,
) -> ManagedPlayer
where
    S: Source<Item = f32> + Send + 'static,
{
    // Build `Player` and append the real audio source BEFORE registering `queue_rx` on
    // `mixer`: `rodio::Mixer::add` constructs `UniformSourceIterator` immediately, so
    // registering an empty queue would lock channel count to `Empty`'s mono (1 ch) and
    // duplicate the first 512 stereo samples (~10.7 ms at 48 kHz).
    let (player, queue_rx) = Player::new();
    // Keep rodio's stepped `Amplify` fixed at unity 1.0 and drive all gain transitions
    // smoothly per-sample post-limiter inside `MasterFxSource`.
    player.set_volume(1.0);
    if start_paused {
        player.pause();
    }
    let gain = Arc::new(PlayerGainControl::new(volume));
    let eq_src = EqSource::new(source, eq_params);
    let pitch_reclaim_tx = Some(fx_handles.pitch_reclaimer.sender());
    let pitch_src = TimePitchSource::with_nudge_and_reclaimer(
        eq_src,
        time_pitch,
        rate_nudge_bits,
        pitch_reclaim_tx,
    );
    let fx_src = MasterFxSource::with_gain_control(pitch_src, fx_handles, gain.clone());
    let resampled =
        SincResamplerSource::with_resume_control(fx_src, output_sample_rate, Some(gain.clone()));
    player.append(crate::audio::priority::AudioCallbackPrioritySource::new(
        resampled,
    ));
    mixer.add(queue_rx);
    ManagedPlayer {
        player,
        gain,
        underflow_tracker,
    }
}

/// Opens a lightweight standalone decoded `Source` (without EQ/pitch/Mixer) for bounded
/// background beat/silence analysis in `audio::transition`.
pub fn open_analysis_source(
    path: &Path,
    seek_secs: f64,
) -> Option<Box<dyn Source<Item = f32> + Send>> {
    let mut probe = File::open(path).ok()?;
    let byte_len = probe.metadata().ok()?.len();
    let mut head = [0u8; 64];
    let n = probe.read(&mut head).unwrap_or(0);
    drop(probe);

    let opus = is_ogg_opus(&head[..n]);
    let file = File::open(path).ok()?;
    let buffered = BufReader::with_capacity(READ_BUF_CAPACITY, file);
    if opus {
        let (safe, _, _) = open_opus_source(buffered, true, seek_secs).ok()?;
        Some(Box::new(safe))
    } else {
        let (safe, _, _) =
            open_symphonia_source(buffered, byte_len, byte_len > 0, seek_secs).ok()?;
        Some(Box::new(safe))
    }
}

/// Builds a streaming `rodio::Player` backed by a lean 32 KB `BufReader` — never loads the full track into RAM.
///
/// Any requested `initial_seek_secs` is executed synchronously on the `Source` **before**
/// `player.append(...)` (away from the real-time audio callback thread), eliminating the
/// `Player::try_seek()` channel deadlock inside `rodio 0.22`.
///
/// `seekable` MUST be `false` for in-progress live streams (`GrowingReader`, especially HLS fMP4
/// where `byte_len == 0`): Symphonia's `IsoMp4Reader` errors with `SeekError(Unseekable)` when
/// `is_seekable == true` without a known `byte_len`, which makes rodio hit `unreachable!()`.
#[allow(clippy::too_many_arguments)]
pub fn create_player_from_reader<R>(
    reader: R,
    byte_len: u64,
    seekable: bool,
    opus: bool,
    mixer: &Mixer,
    output_sample_rate: u32,
    volume: f32,
    rate_nudge_bits: Option<Arc<AtomicU32>>,
    initial_seek_secs: f64,
    eq_params: Arc<EqParams>,
    time_pitch: Arc<TimePitchParams>,
    fx_handles: MasterFxHandles,
    start_paused: bool,
) -> Result<(ManagedPlayer, Option<f64>, f64), String>
where
    R: Read + Seek + Send + Sync + 'static,
{
    let buffered = BufReader::with_capacity(READ_BUF_CAPACITY, reader);

    if opus {
        let (safe, dur, applied_seek) = open_opus_source(buffered, seekable, initial_seek_secs)?;
        // Always isolate Ogg Opus decoding off the real-time audio callback thread via the
        // 64 KiB SPSC prefetch ring (keeps packet decoding and upstream I/O strictly off RT).
        let prefetched = PcmPrefetchSource::try_new(safe)?;
        let underflow = Some((prefetched.underflow_counter(), prefetched.sample_rate().get()));
        let player = attach_source_to_player(
            prefetched,
            mixer,
            output_sample_rate,
            volume,
            rate_nudge_bits,
            eq_params,
            time_pitch,
            fx_handles,
            start_paused,
            underflow,
        );
        Ok((player, dur, applied_seek))
    } else {
        let enable_seek = seekable && byte_len > 0;
        let (safe, dur, applied_seek) =
            open_symphonia_source(buffered, byte_len, enable_seek, initial_seek_secs)?;
        let player = if !enable_seek {
            // Every effectively-unseekable live stream (`GrowingReader` or unknown-length
            // stream) decouples decoder/network waits off the real-time audio callback thread.
            let prefetched = PcmPrefetchSource::try_new(safe)?;
            let underflow = Some((prefetched.underflow_counter(), prefetched.sample_rate().get()));
            attach_source_to_player(
                prefetched,
                mixer,
                output_sample_rate,
                volume,
                rate_nudge_bits,
                eq_params,
                time_pitch,
                fx_handles,
                start_paused,
                underflow,
            )
        } else {
            attach_source_to_player(
                safe,
                mixer,
                output_sample_rate,
                volume,
                rate_nudge_bits,
                eq_params,
                time_pitch,
                fx_handles,
                start_paused,
                None,
            )
        };
        Ok((player, dur, applied_seek))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::num::{NonZeroU16, NonZeroU32};

    fn test_mixer() -> Mixer {
        let (mixer, _out) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        );
        mixer
    }

    #[test]
    fn isomp4_unseekable_zero_len_does_not_panic() {
        // Minimal synthetic ftyp box mimicking the start of a SoundCloud HLS fMP4 stream
        // with unknown length (`byte_len = 0`, `seekable = false`). Must return a clean `Err`
        // (not panic inside rodio/symphonia).
        let mut ftyp = Vec::new();
        ftyp.extend_from_slice(&24u32.to_be_bytes());
        ftyp.extend_from_slice(b"ftyp");
        ftyp.extend_from_slice(b"iso5");
        ftyp.extend_from_slice(&0u32.to_be_bytes());
        ftyp.extend_from_slice(b"iso5mp41");

        let mixer = test_mixer();
        let eq = Arc::new(EqParams::default());
        let tp = Arc::new(TimePitchParams::default());
        let loud = MasterFxHandles::default();
        let res = create_player_from_reader(
            Cursor::new(ftyp),
            0,
            false,
            false,
            &mixer,
            48_000,
            0.5,
            None,
            0.0,
            eq,
            tp,
            loud,
            true,
        );
        assert!(
            res.is_err(),
            "partial header without audio must return Err cleanly"
        );
    }

    #[test]
    fn corrupt_stream_returns_err_without_panic() {
        let mixer = test_mixer();
        let eq = Arc::new(EqParams::default());
        let tp = Arc::new(TimePitchParams::default());
        let loud = MasterFxHandles::default();
        let junk = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01, 0x02, 0x03];
        let res = create_player_from_reader(
            Cursor::new(junk),
            8,
            true,
            false,
            &mixer,
            48_000,
            0.5,
            None,
            0.0,
            eq,
            tp,
            loud,
            true,
        );
        assert!(res.is_err());
    }

    #[test]
    fn pre_append_seek_on_valid_mp3_succeeds_without_player_try_seek() {
        // Build 50 valid silent MPEG-1 Layer 3 frames (44.1 kHz, 128 kbps, Mono => 417 bytes/frame, ~1.306s).
        let mut mp3 = Vec::with_capacity(50 * 417);
        for _ in 0..50 {
            mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0xC0]);
            mp3.resize(mp3.len() + 413, 0);
        }

        let mixer = test_mixer();
        let eq = Arc::new(EqParams::default());
        let tp = Arc::new(TimePitchParams::default());
        let loud = MasterFxHandles::default();
        let len = mp3.len() as u64;
        let (player, dur, applied_seek) = create_player_from_reader(
            Cursor::new(mp3),
            len,
            true,
            false,
            &mixer,
            48_000,
            0.5,
            None,
            0.4,
            eq,
            tp,
            loud,
            true,
        )
        .expect("pre-append seek on MP3 must succeed");
        assert!(dur.unwrap_or(0.0) > 1.0);
        assert!((applied_seek - 0.4).abs() < 1e-6);
        player.stop();
    }

    #[test]
    fn unseekable_sub_segment_skip_advances_to_exact_offset() {
        let mut mp3 = Vec::with_capacity(60 * 417);
        for _ in 0..60 {
            mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0xC0]);
            mp3.resize(mp3.len() + 413, 0);
        }

        let mixer = test_mixer();
        let eq = Arc::new(EqParams::default());
        let tp = Arc::new(TimePitchParams::default());
        let loud = MasterFxHandles::default();
        let (player, _dur, applied_seek) = create_player_from_reader(
            Cursor::new(mp3),
            0,
            false,
            false,
            &mixer,
            48_000,
            0.5,
            None,
            0.35,
            eq,
            tp,
            loud,
            true,
        )
        .expect("unseekable sub-segment skip on MP3 must succeed");
        assert!((applied_seek - 0.35).abs() < 0.02);
        player.stop();
    }

    struct PanickingSource {
        emitted: usize,
    }

    impl Iterator for PanickingSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.emitted == 0 {
                self.emitted += 1;
                Some(0.25)
            } else {
                panic!("simulated codec panic mid-track");
            }
        }
    }

    impl Source for PanickingSource {
        fn current_span_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> NonZero<u16> {
            NonZero::new(2).unwrap()
        }

        fn sample_rate(&self) -> NonZero<u32> {
            NonZero::new(48_000).unwrap()
        }

        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn panic_safe_source_swallows_next_panic_cleanly() {
        let mut safe = PanicSafeSource::try_new(PanickingSource { emitted: 0 }).unwrap();
        assert_eq!(safe.next(), Some(0.25));
        assert_eq!(safe.next(), None);
        assert_eq!(safe.next(), None);
    }

    #[test]
    fn panic_safe_block_len_aligns_channels_respects_spans_and_guards_extremes() {
        // Stereo & 8-channel surround divide 512 evenly.
        assert_eq!(panic_safe_block_len(2, None), 512);
        assert_eq!(panic_safe_block_len(8, None), 512);
        // 6-channel 5.1 rounds down to whole 6-sample frames (510 = 85 * 6).
        assert_eq!(panic_safe_block_len(6, None), 510);
        // Span length strictly caps block size and aligns to whole frames.
        assert_eq!(panic_safe_block_len(2, Some(100)), 100);
        assert_eq!(panic_safe_block_len(6, Some(20)), 18);
        assert_eq!(panic_safe_block_len(6, Some(3)), 3);
        assert_eq!(panic_safe_block_len(2, Some(0)), 1);
        // Degenerate channel counts fall back safely to single-sample pulls.
        assert_eq!(panic_safe_block_len(0, None), 1);
        assert_eq!(panic_safe_block_len(513, None), 1);
        assert_eq!(panic_safe_block_len(512, None), 512);
    }

    #[test]
    fn panic_safe_source_flushes_buffer_on_seek_and_respects_span_boundaries() {
        /// Models rodio 0.22 `SymphoniaDecoder` semantics: `current_span_len()` returns the
        /// TOTAL packet length (constant throughout the packet, not remaining samples), and
        /// packet metadata switches lazily when `next()` reads sample 0 of the next packet.
        struct TwoSpanSeekSource {
            pos: usize,
            in_span2: bool,
            span1_len: usize,
            span2_len: usize,
        }

        impl Iterator for TwoSpanSeekSource {
            type Item = f32;

            fn next(&mut self) -> Option<f32> {
                let total = self.span1_len + self.span2_len;
                if self.pos >= total {
                    return None;
                }
                self.in_span2 = self.pos >= self.span1_len;
                let val = self.pos as f32;
                self.pos += 1;
                Some(val)
            }
        }

        impl Source for TwoSpanSeekSource {
            fn current_span_len(&self) -> Option<usize> {
                if self.in_span2 {
                    Some(self.span2_len)
                } else {
                    Some(self.span1_len)
                }
            }

            fn channels(&self) -> NonZero<u16> {
                if self.in_span2 {
                    NonZero::new(1).unwrap()
                } else {
                    NonZero::new(2).unwrap()
                }
            }

            fn sample_rate(&self) -> NonZero<u32> {
                if self.in_span2 {
                    NonZero::new(48_000).unwrap()
                } else {
                    NonZero::new(44_100).unwrap()
                }
            }

            fn total_duration(&self) -> Option<Duration> {
                None
            }

            fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
                let total = self.span1_len + self.span2_len;
                self.pos = (pos.as_secs() as usize).min(total);
                self.in_span2 = self.pos >= self.span1_len;
                Ok(())
            }
        }

        // Realistic 2304-sample stereo packet (4x512 + 256) followed by 1152-sample mono packet:
        // the 5th refill must stop strictly at 2304 instead of spilling 256 samples into span 2.
        let mut safe = PanicSafeSource::try_new(TwoSpanSeekSource {
            pos: 0,
            in_span2: false,
            span1_len: 2304,
            span2_len: 1152,
        })
        .unwrap();

        for expected in 0..2304usize {
            assert_eq!(safe.next(), Some(expected as f32));
            assert_eq!(safe.channels().get(), 2);
            assert_eq!(safe.sample_rate().get(), 44_100);
            if expected == 0 {
                assert_eq!(safe.current_span_len(), Some(2303));
            } else if expected == 2048 {
                // Start of 5th refill: exactly 255 samples remain in span 1 (not 2304 - 512).
                assert_eq!(safe.current_span_len(), Some(255));
            }
        }

        // Sample 2304 crosses cleanly into span 2 (mono, 48 kHz, 1152 samples).
        assert_eq!(safe.next(), Some(2304.0));
        assert_eq!(safe.channels().get(), 1);
        assert_eq!(safe.sample_rate().get(), 48_000);
        assert_eq!(safe.current_span_len(), Some(1151));

        // Seeking mid-packet (256 samples left in 2304-sample stereo packet) must NOT mix
        // into span 2 and must report exact remaining span-1 samples (255) before switching.
        safe.try_seek(Duration::from_secs(2048)).unwrap();
        assert_eq!(safe.next(), Some(2048.0));
        assert_eq!(safe.channels().get(), 2);
        assert_eq!(safe.sample_rate().get(), 44_100);
        assert_eq!(safe.current_span_len(), Some(255));
        for expected in 2049..2304usize {
            assert_eq!(safe.channels().get(), 2);
            assert_eq!(safe.sample_rate().get(), 44_100);
            assert_eq!(safe.next(), Some(expected as f32));
        }
        // Buffer drained right at the format boundary: metadata switches immediately to span 2.
        assert_eq!(safe.channels().get(), 1);
        assert_eq!(safe.sample_rate().get(), 48_000);
        assert_eq!(safe.current_span_len(), Some(1152));
        assert_eq!(safe.next(), Some(2304.0));
        assert_eq!(safe.current_span_len(), Some(1151));
    }

    #[test]
    fn panic_safe_source_reports_zero_span_len_after_early_eof_or_mid_span_panic() {
        struct FiniteTruncatedOrPanickingSource {
            emitted: usize,
            stop_at: usize,
            panic_at_stop: bool,
        }

        impl Iterator for FiniteTruncatedOrPanickingSource {
            type Item = f32;

            fn next(&mut self) -> Option<f32> {
                if self.emitted >= self.stop_at {
                    if self.panic_at_stop {
                        panic!("simulated mid-span decoder panic");
                    }
                    return None;
                }
                let v = self.emitted as f32;
                self.emitted += 1;
                Some(v)
            }
        }

        impl Source for FiniteTruncatedOrPanickingSource {
            fn current_span_len(&self) -> Option<usize> {
                Some(2304)
            }

            fn channels(&self) -> NonZero<u16> {
                NonZero::new(2).unwrap()
            }

            fn sample_rate(&self) -> NonZero<u32> {
                NonZero::new(48_000).unwrap()
            }

            fn total_duration(&self) -> Option<Duration> {
                None
            }
        }

        for panic_at_stop in [false, true] {
            let mut safe = PanicSafeSource::try_new(FiniteTruncatedOrPanickingSource {
                emitted: 0,
                stop_at: 4,
                panic_at_stop,
            })
            .unwrap();
            assert_eq!(safe.next(), Some(0.0));
            assert_eq!(safe.current_span_len(), Some(3));
            assert_eq!(safe.next(), Some(1.0));
            assert_eq!(safe.next(), Some(2.0));
            assert_eq!(safe.next(), Some(3.0));
            assert_eq!(safe.current_span_len(), Some(0));
            assert_eq!(safe.next(), None);
            assert_eq!(safe.current_span_len(), Some(0));
        }
    }

    struct SineNoneSpanSource {
        frame: usize,
        total_frames: usize,
        ch_idx: usize,
    }

    impl Iterator for SineNoneSpanSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.frame >= self.total_frames {
                return None;
            }
            let val = 0.4 * (std::f32::consts::TAU * 440.0 * self.frame as f32 / 48_000.0).sin();
            self.ch_idx += 1;
            if self.ch_idx >= 2 {
                self.ch_idx = 0;
                self.frame += 1;
            }
            Some(val)
        }
    }

    impl Source for SineNoneSpanSource {
        fn current_span_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> NonZero<u16> {
            NonZero::new(2).unwrap()
        }

        fn sample_rate(&self) -> NonZero<u32> {
            NonZero::new(48_000).unwrap()
        }

        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    fn count_rising_zero_crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count()
    }

    #[test]
    fn live_pitch_shift_changes_output_pitch_on_none_span_source_via_mixer() {
        let (mixer, mut out_mixer) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        );
        let safe = PanicSafeSource::try_new(SineNoneSpanSource {
            frame: 0,
            total_frames: 48_000 * 4,
            ch_idx: 0,
        })
        .unwrap();
        let eq = Arc::new(EqParams::default());
        let tp = Arc::new(TimePitchParams::default());
        let fx = MasterFxHandles::default();
        let player = attach_source_to_player(
            safe,
            &mixer,
            48_000,
            1.0,
            None,
            eq,
            tp.clone(),
            fx,
            false,
            None,
        );

        // Pull 0.25s at 0 st -> ~440 Hz
        let mut base_left = Vec::with_capacity(12_000);
        for _ in 0..12_000 {
            base_left.push(out_mixer.next().unwrap_or(0.0));
            let _ = out_mixer.next();
        }
        let base_crossings = count_rising_zero_crossings(&base_left[2400..]);

        // Shift live to +12 semitones (2.0x frequency = ~880 Hz) while keeping speed = 1.0x
        tp.set_pitch_semitones(12.0);

        // Settle 100ms then capture 200ms
        for _ in 0..(4800 * 2) {
            let _ = out_mixer.next();
        }
        let mut shifted_left = Vec::with_capacity(9_600);
        for _ in 0..9_600 {
            shifted_left.push(out_mixer.next().unwrap_or(0.0));
            let _ = out_mixer.next();
        }
        let shifted_crossings = count_rising_zero_crossings(&shifted_left);
        player.stop();

        assert!(
            shifted_crossings >= (base_crossings * 7) / 4,
            "+12 st pitch shift via Mixer must roughly double frequency: base={base_crossings} shifted={shifted_crossings}"
        );
    }

    #[test]
    fn skip_decoded_samples_always_aligns_to_whole_frames_preserving_lr_channels() {
        // Odd sample product (0.1000104167s * 48000 * 2 = 9601.0) previously swapped L/R.
        let secs_odd = 9_601.0 / (48_000.0 * 2.0);
        assert!(aligned_skip_sample_count(secs_odd, 48_000, 2).is_multiple_of(2));
        assert!(aligned_skip_sample_count(0.123_456, 44_100, 6).is_multiple_of(6));
        assert_eq!(aligned_skip_sample_count(0.02, 48_000, 2), 0);
        assert_eq!(aligned_skip_sample_count(f64::NAN, 48_000, 2), 0);

        let mut stereo = Vec::with_capacity(20_000 * 2);
        for _ in 0..20_000 {
            stereo.push(0.45_f32);
            stereo.push(-0.65_f32);
        }
        let mut safe = PanicSafeSource::try_new(rodio::buffer::SamplesBuffer::new(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
            stereo,
        ))
        .unwrap();

        let applied = skip_decoded_samples(&mut safe, secs_odd);
        assert!((applied - secs_odd).abs() < 0.001);
        let l = safe.next().unwrap();
        let r = safe.next().unwrap();
        assert!(
            (l - 0.45).abs() < 1e-6 && (r + 0.65).abs() < 1e-6,
            "skip_decoded_samples swapped L/R channels: got ({l}, {r})"
        );
    }

    #[test]
    fn opus_head_output_gain_parses_rfc7845_q78_db_accurately() {
        let make_head = |q78: i16| {
            let mut h = [0u8; 19];
            h[..8].copy_from_slice(b"OpusHead");
            h[8] = 1;
            h[9] = 2;
            h[16..18].copy_from_slice(&q78.to_le_bytes());
            h
        };

        // 0 dB -> exact unity 1.0
        assert_eq!(opus_head_output_gain_linear(&make_head(0)).to_bits(), 1.0_f32.to_bits());
        // -6.0 dB = -1536 in Q7.8 -> ~0.501187
        let minus6 = opus_head_output_gain_linear(&make_head(-6 * 256));
        assert!(
            (minus6 - 10.0_f32.powf(-6.0 / 20.0)).abs() < 1e-5,
            "expected -6 dB gain, got {minus6}"
        );
        // +6.0 dB = +1536 in Q7.8 -> ~1.99526
        let plus6 = opus_head_output_gain_linear(&make_head(6 * 256));
        assert!(
            (plus6 - 10.0_f32.powf(6.0 / 20.0)).abs() < 1e-4,
            "expected +6 dB gain, got {plus6}"
        );
        // Truncated header falls back cleanly to unity 1.0
        assert_eq!(opus_head_output_gain_linear(&[0u8; 10]), 1.0);
    }

    #[test]
    fn attach_source_to_player_preserves_distinct_stereo_from_frame_zero_at_48khz() {
        // Distinct asymmetric stereo payload: with the old `Player::connect_new` ordering,
        // `UniformSourceIterator` saw `Empty` (1 ch, 48 kHz) and duplicated L onto R for the
        // first 512 samples (`+0.35, +0.35, -0.70, -0.70...`).
        let mut stereo = Vec::with_capacity(1_024 * 2);
        for _ in 0..1_024 {
            stereo.push(0.35_f32);
            stereo.push(-0.70_f32);
        }
        let (mixer, mut out_mixer) = rodio::mixer::mixer(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        );
        let safe = PanicSafeSource::try_new(rodio::buffer::SamplesBuffer::new(
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
            stereo,
        ))
        .unwrap();
        let eq = Arc::new(EqParams::default());
        let tp = Arc::new(TimePitchParams::default());
        let fx = MasterFxHandles::default();
        let player = attach_source_to_player(
            safe, &mixer, 48_000, 1.0, None, eq, tp, fx, false, None,
        );

        for frame in 0..600 {
            let l = out_mixer.next().expect("missing left sample");
            let r = out_mixer.next().expect("missing right sample");
            assert!(
                (l - 0.35).abs() < 1e-5 && (r + 0.70).abs() < 1e-5,
                "frame {frame} stereo corrupted (mono duplication regression): got ({l}, {r})"
            );
        }
        player.stop();
    }
}
