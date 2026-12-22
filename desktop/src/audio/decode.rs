// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::num::NonZero;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;
use std::time::Duration;

use opus_decoder::OpusDecoder;
use rodio::mixer::Mixer;
use rodio::source::SeekError;
use rodio::{Decoder, Player, Source};

use crate::audio::eq::{EqParams, EqSource};
use crate::audio::fx_chain::{MasterFxHandles, MasterFxSource, PlayerGainControl};
use crate::audio::pitch::{TimePitchParams, TimePitchSource};
use crate::audio::resampler::SincResamplerSource;

/// Bundles a `rodio::Player` with its dedicated lock-free post-limiter `PlayerGainControl`
/// so volume/crossfade/sleep-fade changes smooth per-sample without stepped `Amplify` zippering
/// and resumes apply a click-free 6 ms micro fade-in while keeping `Player::is_paused()` untouched.
pub struct ManagedPlayer {
    pub player: Player,
    pub gain: Arc<PlayerGainControl>,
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

/// Wraps any `rodio::Source` so panics inside third-party demuxers or codecs
/// (`symphonia-format-isomp4`, `opus-decoder`, etc.) cleanly end the track
/// instead of unwinding into the CPAL WASAPI audio output callback.
pub struct PanicSafeSource<S: Source> {
    inner: Option<S>,
    channels: NonZero<u16>,
    sample_rate: NonZero<u32>,
    total_duration: Option<Duration>,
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
        })
    }
}

impl<S: Source> Iterator for PanicSafeSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let inner = self.inner.as_mut()?;
        match catch_unwind(AssertUnwindSafe(|| inner.next())) {
            Ok(sample) => {
                if sample.is_none() {
                    self.inner = None;
                }
                sample
            }
            Err(_) => {
                self.inner = None;
                None
            }
        }
    }
}

impl<S: Source> Source for PanicSafeSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        let inner = self.inner.as_ref()?;
        catch_unwind(AssertUnwindSafe(|| inner.current_span_len()))
            .ok()
            .flatten()
    }

    fn channels(&self) -> NonZero<u16> {
        self.channels
    }

    fn sample_rate(&self) -> NonZero<u32> {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let Some(inner) = self.inner.as_mut() else {
            return Err(SeekError::NotSupported {
                underlying_source: "stream ended",
            });
        };
        match catch_unwind(AssertUnwindSafe(|| inner.try_seek(pos))) {
            Ok(res) => res,
            Err(_) => {
                self.inner = None;
                Err(SeekError::NotSupported {
                    underlying_source: "decoder seek panicked",
                })
            }
        }
    }
}

/// Pure-Rust streaming Ogg Opus source backed by `ogg` + `opus-decoder`.
pub struct OpusSource<R: Read + Seek> {
    reader: ogg::reading::PacketReader<R>,
    decoder: OpusDecoder,
    channels: NonZero<u16>,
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

/// Discards `secs` of decoded PCM samples on an unseekable stream (e.g. HLS `GrowingReader`)
/// right before `player.append(...)` on the blocking pool so mid-segment resume lands on the
/// exact timestamp with zero extra RAM and zero real-time callback work.
fn skip_decoded_samples<S: Source<Item = f32>>(safe: &mut PanicSafeSource<S>, secs: f64) -> f64 {
    if !secs.is_finite() || secs <= 0.05 {
        return 0.0;
    }
    let sr = safe.sample_rate().get() as f64;
    let ch = safe.channels().get() as f64;
    let target_samples = (secs * sr * ch).round() as usize;
    let mut skipped = 0usize;
    while skipped < target_samples {
        if safe.next().is_none() {
            break;
        }
        skipped += 1;
    }
    (skipped as f64) / (sr * ch)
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
    safe: PanicSafeSource<S>,
    mixer: &Mixer,
    output_sample_rate: u32,
    volume: f32,
    rate_nudge_bits: Option<Arc<AtomicU32>>,
    eq_params: Arc<EqParams>,
    time_pitch: Arc<TimePitchParams>,
    fx_handles: MasterFxHandles,
    start_paused: bool,
) -> ManagedPlayer
where
    S: Source<Item = f32> + Send + 'static,
{
    let player = Player::connect_new(mixer);
    // Keep rodio's stepped `Amplify` fixed at unity 1.0 and drive all gain transitions
    // smoothly per-sample post-limiter inside `MasterFxSource`.
    player.set_volume(1.0);
    if start_paused {
        player.pause();
    }
    let gain = Arc::new(PlayerGainControl::new(volume));
    let eq_src = EqSource::new(safe, eq_params);
    let pitch_src = match rate_nudge_bits {
        Some(nudge) => TimePitchSource::with_nudge(eq_src, time_pitch, Some(nudge)),
        None => TimePitchSource::new(eq_src, time_pitch),
    };
    let fx_src = MasterFxSource::with_gain_control(pitch_src, fx_handles, gain.clone());
    let resampled =
        SincResamplerSource::with_resume_control(fx_src, output_sample_rate, Some(gain.clone()));
    player.append(crate::audio::priority::AudioCallbackPrioritySource::new(
        resampled,
    ));
    ManagedPlayer { player, gain }
}

/// Opens a lightweight standalone decoded `Source` (without EQ/pitch/Mixer) for bounded
/// background beat/silence analysis in `audio::transition`.
pub fn open_analysis_source(path: &Path, seek_secs: f64) -> Option<Box<dyn Source<Item = f32> + Send>> {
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
        let (safe, _, _) = open_symphonia_source(buffered, byte_len, byte_len > 0, seek_secs).ok()?;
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
        let player = attach_source_to_player(
            safe,
            mixer,
            output_sample_rate,
            volume,
            rate_nudge_bits,
            eq_params,
            time_pitch,
            fx_handles,
            start_paused,
        );
        Ok((player, dur, applied_seek))
    } else {
        let enable_seek = seekable && byte_len > 0;
        let (safe, dur, applied_seek) =
            open_symphonia_source(buffered, byte_len, enable_seek, initial_seek_secs)?;
        let player = attach_source_to_player(
            safe,
            mixer,
            output_sample_rate,
            volume,
            rate_nudge_bits,
            eq_params,
            time_pitch,
            fx_handles,
            start_paused,
        );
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
}
