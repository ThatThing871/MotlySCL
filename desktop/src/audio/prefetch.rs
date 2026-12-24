// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Lock-free, zero-`unsafe` SPSC PCM prefetch ring buffer (`PcmPrefetchSource`).
//!
//! Decouples blocking or syscall-heavy upstream decoders (`GrowingReader` network waits
//! during live HLS/progressive streaming, and `opus-decoder` packet decoding) completely
//! off the real-time CPAL/WASAPI/CoreAudio/ALSA audio callback thread:
//! - Bounded `64 KiB` (`16,384` `f32` samples ≈ `170 ms` at 48 kHz stereo) ring allocated
//!   once on `spawn_blocking` and reclaimed off-thread when the producer exits.
//! - Zero blocking, zero mutex locking, zero syscalls, and zero heap allocations on the
//!   real-time consumer path (`Iterator::next`).
//! - On genuine network stalls, smoothly fades out over 4 ms to frame-aligned silence and
//!   fades back in once ~20 ms of decoded PCM is ready (zero OS XRuns, zero L/R swap,
//!   zero premature EOF cutoffs).

use std::num::NonZero;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;

/// Power-of-two sample capacity (`16,384` samples = `64 KiB`, ~170 ms at 48 kHz stereo).
const RING_CAP: usize = 16_384;
const RING_MASK: usize = RING_CAP - 1;
const PRODUCER_BATCH_SAMPLES: usize = 256;
const DEFAULT_PRESEED_FRAMES: usize = 512;
const ACTIVE_SLEEP_MS: u64 = 15;
const PAUSED_SLEEP_MS: u64 = 60;
const PAUSED_IDLE_TICKS: u32 = 32;
const UNDERFLOW_FADE_MS: f32 = 4.0;
const RESUME_PREFILL_MS: usize = 20;

const MAX_HOLD_CHANNELS: usize = 8;

struct PrefetchRing {
    slots: Box<[AtomicU32]>,
    write_idx: AtomicUsize,
    read_idx: AtomicUsize,
    eof: AtomicBool,
    stop: AtomicBool,
    wake_lock: Mutex<()>,
    wake_cond: Condvar,
}

impl PrefetchRing {
    fn new() -> Self {
        let slots: Box<[AtomicU32]> = (0..RING_CAP)
            .map(|_| AtomicU32::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            write_idx: AtomicUsize::new(0),
            read_idx: AtomicUsize::new(0),
            eof: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            wake_lock: Mutex::new(()),
            wake_cond: Condvar::new(),
        }
    }
}

/// Real-time-safe SPSC PCM prefetch wrapper for live streams and Ogg Opus sources.
pub struct PcmPrefetchSource {
    shared: Arc<PrefetchRing>,
    underflow_frames: Arc<AtomicU64>,
    channels: NonZero<u16>,
    sample_rate: NonZero<u32>,
    total_duration: Option<Duration>,
    local_read_idx: usize,
    ch_count: usize,
    ch_idx: usize,
    frame_from_ring: bool,
    stalled: bool,
    fade_gain: f32,
    fade_step: f32,
    resume_threshold: usize,
    last_frame: [f32; MAX_HOLD_CHANNELS],
}

impl PcmPrefetchSource {
    /// Wraps `source` behind a `64 KiB` lock-free SPSC ring buffer filled by a dedicated
    /// background decoder thread. Must be constructed off the real-time audio thread.
    ///
    /// Returns an error if the source channel count exceeds the ring capacity or if the
    /// OS rejects spawning the background producer thread (never truncates into fake EOF).
    pub fn try_new<S>(source: S) -> Result<Self, String>
    where
        S: Source<Item = f32> + Send + 'static,
    {
        Self::try_with_preseed(source, DEFAULT_PRESEED_FRAMES)
    }

    /// Returns a lock-free counter of synthetic underflow frames emitted at `sample_rate()`
    /// while waiting for a stalled upstream source, so playback position tracking can exclude
    /// network stall silence without drifting ahead of decoded audio.
    pub fn underflow_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.underflow_frames)
    }

    fn try_with_preseed<S>(mut source: S, preseed_frames: usize) -> Result<Self, String>
    where
        S: Source<Item = f32> + Send + 'static,
    {
        let channels = source.channels();
        let sample_rate = source.sample_rate();
        let total_duration = source.total_duration();
        let ch_count = channels.get().max(1) as usize;
        if ch_count > RING_CAP {
            return Err(format!(
                "Audio stream channel count ({ch_count}) exceeds prefetch ring capacity"
            ));
        }
        let sr = sample_rate.get().max(8_000);

        let shared = Arc::new(PrefetchRing::new());

        // Synchronously pre-seed a small initial burst off-thread so frame 0 plays
        // immediately without triggering a spurious startup underflow fade.
        let max_preseed = (RING_CAP / 2 / ch_count)
            .max(1)
            .saturating_mul(ch_count)
            .min(RING_CAP);
        let preseed_target = preseed_frames.saturating_mul(ch_count).min(max_preseed);
        let mut written = 0usize;
        let mut hit_eof = false;
        while written < preseed_target {
            match source.next() {
                Some(sample) => {
                    shared.slots[written & RING_MASK].store(sample.to_bits(), Ordering::Relaxed);
                    written += 1;
                }
                None => {
                    hit_eof = true;
                    break;
                }
            }
        }
        shared.write_idx.store(written, Ordering::Release);

        if hit_eof {
            shared.eof.store(true, Ordering::Release);
        } else {
            let prod_shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("audio-prefetch".to_string())
                .spawn(move || {
                    run_producer(source, prod_shared, ch_count, written);
                })
                .map_err(|e| format!("Failed to spawn audio-prefetch thread: {e}"))?;
        }

        let fade_frames = (UNDERFLOW_FADE_MS * 0.001 * sr as f32).round().max(16.0);
        let fade_step = (1.0 / fade_frames).clamp(1e-4, 0.25);
        let max_thresh = (RING_CAP / 2 / ch_count)
            .max(1)
            .saturating_mul(ch_count)
            .min(RING_CAP);
        let desired_thresh = (sr as usize * RESUME_PREFILL_MS / 1000)
            .max(1)
            .saturating_mul(ch_count);
        let resume_threshold = desired_thresh.min(max_thresh).max(ch_count);

        Ok(Self {
            shared,
            underflow_frames: Arc::new(AtomicU64::new(0)),
            channels,
            sample_rate,
            total_duration,
            local_read_idx: 0,
            ch_count,
            ch_idx: 0,
            frame_from_ring: false,
            stalled: false,
            fade_gain: 1.0,
            fade_step,
            resume_threshold,
            last_frame: [0.0; MAX_HOLD_CHANNELS],
        })
    }
}

fn run_producer<S>(mut source: S, shared: Arc<PrefetchRing>, ch_count: usize, mut w: usize)
where
    S: Source<Item = f32> + Send + 'static,
{
    let batch_limit = (PRODUCER_BATCH_SAMPLES / ch_count).max(1) * ch_count;
    let mut last_r = shared.read_idx.load(Ordering::Acquire);
    let mut idle_ticks = 0u32;

    while !shared.stop.load(Ordering::Acquire) {
        let r = shared.read_idx.load(Ordering::Acquire);
        let used = w.wrapping_sub(r);
        let free = RING_CAP.saturating_sub(used);

        if free >= ch_count {
            let target = (free.min(batch_limit) / ch_count) * ch_count;
            let mut produced = 0usize;
            let mut reached_eof = false;
            while produced < target {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                match source.next() {
                    Some(sample) => {
                        shared.slots[w & RING_MASK].store(sample.to_bits(), Ordering::Relaxed);
                        w = w.wrapping_add(1);
                        produced += 1;
                    }
                    None => {
                        reached_eof = true;
                        break;
                    }
                }
            }
            if produced > 0 {
                shared.write_idx.store(w, Ordering::Release);
            }
            if reached_eof {
                shared.eof.store(true, Ordering::Release);
                return;
            }
            if r != last_r {
                last_r = r;
                idle_ticks = 0;
            }
            continue;
        }

        if r == last_r {
            idle_ticks = idle_ticks.saturating_add(1);
        } else {
            last_r = r;
            idle_ticks = 0;
        }
        let sleep_ms = if idle_ticks >= PAUSED_IDLE_TICKS {
            PAUSED_SLEEP_MS
        } else {
            ACTIVE_SLEEP_MS
        };
        let guard = shared
            .wake_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        let _ = shared
            .wake_cond
            .wait_timeout(guard, Duration::from_millis(sleep_ms));
    }
}

impl Drop for PcmPrefetchSource {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // Never block or join on the real-time audio callback thread: `try_lock` guarantees
        // immediate visibility if the producer is already sleeping in `wait_timeout`, and if
        // the producer holds the lock it re-checks `stop` before sleeping. Upstream live
        // streams (`GrowingReader`) are cancelled by `AudioEngine` on stop/skip so any active
        // `source.next()` unblocks within its bounded 80 ms timeout and frees the ring off-thread.
        let _guard = self.shared.wake_lock.try_lock().ok();
        self.shared.wake_cond.notify_all();
    }
}

impl Iterator for PcmPrefetchSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.ch_idx == 0 {
            let mut avail = self
                .shared
                .write_idx
                .load(Ordering::Acquire)
                .wrapping_sub(self.local_read_idx);

            if !self.stalled {
                if avail >= self.ch_count {
                    self.frame_from_ring = true;
                    if self.fade_gain < 1.0 {
                        self.fade_gain = (self.fade_gain + self.fade_step).min(1.0);
                    }
                } else {
                    // Load `eof` before re-loading `write_idx` so the producer's final batch
                    // published before `eof = true` is always observed before terminating.
                    let eof = self.shared.eof.load(Ordering::Acquire);
                    avail = self
                        .shared
                        .write_idx
                        .load(Ordering::Acquire)
                        .wrapping_sub(self.local_read_idx);
                    if avail >= self.ch_count {
                        self.frame_from_ring = true;
                        if self.fade_gain < 1.0 {
                            self.fade_gain = (self.fade_gain + self.fade_step).min(1.0);
                        }
                    } else if eof {
                        return None;
                    } else {
                        self.stalled = true;
                        self.frame_from_ring = false;
                        self.fade_gain = (self.fade_gain - self.fade_step).max(0.0);
                    }
                }
            } else {
                let eof = self.shared.eof.load(Ordering::Acquire);
                avail = self
                    .shared
                    .write_idx
                    .load(Ordering::Acquire)
                    .wrapping_sub(self.local_read_idx);
                if avail >= self.resume_threshold || (eof && avail >= self.ch_count) {
                    self.stalled = false;
                    self.frame_from_ring = true;
                    self.fade_gain = (self.fade_gain + self.fade_step).min(1.0);
                } else if eof {
                    return None;
                } else {
                    self.frame_from_ring = false;
                    self.fade_gain = (self.fade_gain - self.fade_step).max(0.0);
                }
            }
            if !self.frame_from_ring {
                self.underflow_frames.fetch_add(1, Ordering::Relaxed);
            }
        }

        let out = if self.frame_from_ring {
            let raw = f32::from_bits(
                self.shared.slots[self.local_read_idx & RING_MASK].load(Ordering::Relaxed),
            );
            self.local_read_idx = self.local_read_idx.wrapping_add(1);
            if self.ch_idx < MAX_HOLD_CHANNELS {
                self.last_frame[self.ch_idx] = raw;
            }
            if self.fade_gain < 1.0 {
                raw * self.fade_gain
            } else {
                raw
            }
        } else if self.ch_idx < MAX_HOLD_CHANNELS && self.fade_gain > 0.0 {
            self.last_frame[self.ch_idx] * self.fade_gain
        } else {
            0.0
        };

        self.ch_idx += 1;
        if self.ch_idx >= self.ch_count {
            self.ch_idx = 0;
            if self.frame_from_ring {
                self.shared
                    .read_idx
                    .store(self.local_read_idx, Ordering::Release);
            }
        }

        Some(out)
    }
}

impl Source for PcmPrefetchSource {
    fn current_span_len(&self) -> Option<usize> {
        None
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

    fn try_seek(&mut self, _pos: Duration) -> Result<(), SeekError> {
        Err(SeekError::NotSupported {
            underlying_source: "pcm prefetch ring",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use rodio::buffer::SamplesBuffer;
    use rodio::math::nz;

    #[test]
    fn prefetch_passes_long_stereo_stream_bit_exact_and_drains_cleanly() {
        // Larger than RING_CAP (16,384) to verify wrap-around across multiple producer batches.
        let total_frames = 20_000usize;
        let mut data = Vec::with_capacity(total_frames * 2);
        for f in 0..total_frames {
            let l = ((f % 1024) as f32 / 1024.0) - 0.5;
            let r = -l * 0.5;
            data.push(l);
            data.push(r);
        }

        let mut src = PcmPrefetchSource::try_new(SamplesBuffer::new(
            nz!(2),
            nz!(48_000),
            data.clone(),
        ))
        .expect("prefetch construction must succeed");
        let underflow = src.underflow_counter();

        // Synchronize deterministically with producer progress before each burst so CI
        // scheduling jitter never triggers a spurious underflow in this fidelity test.
        let mut out = Vec::with_capacity(data.len());
        let burst = 2_048usize;
        loop {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let eof = src.shared.eof.load(Ordering::Acquire);
                let avail = src
                    .shared
                    .write_idx
                    .load(Ordering::Acquire)
                    .wrapping_sub(src.local_read_idx);
                if avail >= burst || eof {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "prefetch producer stalled unexpectedly"
                );
                std::thread::sleep(Duration::from_millis(1));
            }

            let mut pulled = 0usize;
            while pulled < burst {
                match src.next() {
                    Some(s) => {
                        out.push(s);
                        pulled += 1;
                    }
                    None => break,
                }
            }
            if pulled < burst {
                break;
            }
        }
        assert_eq!(underflow.load(Ordering::Relaxed), 0);
        assert_eq!(out.len(), data.len());
        for (idx, (a, b)) in out.iter().zip(data.iter()).enumerate() {
            assert_eq!(
                a.to_bits(),
                b.to_bits(),
                "sample diverged at index {idx}: got {a}, expected {b}"
            );
        }
    }

    struct StallingStereoSource {
        frame: usize,
        stall_at: usize,
        total_frames: usize,
        ch_idx: usize,
        release_gate: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Iterator for StallingStereoSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.frame >= self.total_frames {
                return None;
            }
            if self.ch_idx == 0 && self.frame == self.stall_at {
                let (lock, cvar) = &*self.release_gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cvar.wait(released).unwrap();
                }
            }
            let val = if self.ch_idx == 0 { 0.5 } else { -0.5 };
            self.ch_idx += 1;
            if self.ch_idx >= 2 {
                self.ch_idx = 0;
                self.frame += 1;
            }
            Some(val)
        }
    }

    impl Source for StallingStereoSource {
        fn current_span_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> NonZero<u16> {
            nz!(2)
        }

        fn sample_rate(&self) -> NonZero<u32> {
            nz!(48_000)
        }

        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn stalled_upstream_never_blocks_consumer_and_recovers_with_intact_lr_polarity() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let inner = StallingStereoSource {
            frame: 0,
            stall_at: 64,
            total_frames: 2_000,
            ch_idx: 0,
            release_gate: Arc::clone(&gate),
        };
        let mut src = PcmPrefetchSource::try_with_preseed(inner, 32)
            .expect("prefetch construction must succeed");
        let underflow = src.underflow_counter();

        // Drain past the 64 pre-stall frames into the stall: consumer MUST return immediately
        // (non-blocking) and decay smoothly to silence without swapping L/R polarity.
        let t0 = Instant::now();
        let mut saw_silence = false;
        for _ in 0..400 {
            let l = src.next().expect("stall must emit silence, not EOF");
            let r = src.next().expect("stall must emit silence, not EOF");
            assert!(l >= -1e-6 && r <= 1e-6, "L/R polarity swapped: ({l}, {r})");
            if l.abs() < 1e-6 && r.abs() < 1e-6 {
                saw_silence = true;
            }
        }
        assert!(
            t0.elapsed() < Duration::from_millis(50),
            "consumer blocked during upstream stall: {:?}",
            t0.elapsed()
        );
        assert!(saw_silence, "expected smooth fade-out to silence during stall");
        let stall_frames = underflow.load(Ordering::Relaxed);
        assert!(
            stall_frames >= 300,
            "expected underflow frame counter to track stall duration, got {stall_frames}"
        );

        // Unblock upstream producer and verify clean recovery with exact L=+0.5 / R=-0.5.
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        std::thread::sleep(Duration::from_millis(30));

        let mut recovered_full = false;
        let mut remaining = Vec::new();
        while let Some(l) = src.next() {
            let r = src.next().expect("stereo stream must end on whole frame");
            assert!(l >= -1e-6 && r <= 1e-6, "post-stall L/R swapped: ({l}, {r})");
            if (l - 0.5).abs() < 1e-5 && (r + 0.5).abs() < 1e-5 {
                recovered_full = true;
            }
            remaining.push((l, r));
            if remaining.len() > 20_000 {
                panic!("prefetch source failed to terminate at EOF");
            }
        }
        assert!(
            recovered_full,
            "consumer must fade back to full amplitude after upstream unblocks"
        );
    }

    #[test]
    fn dropping_prefetch_source_stops_blocked_producer_promptly() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let inner = StallingStereoSource {
            frame: 0,
            stall_at: 100_000,
            total_frames: 200_000,
            ch_idx: 0,
            release_gate: Arc::clone(&gate),
        };
        let src = PcmPrefetchSource::try_with_preseed(inner, 0)
            .expect("prefetch construction must succeed");
        let shared = Arc::clone(&src.shared);
        // Wait briefly for producer to fill ring and enter wait_timeout.
        std::thread::sleep(Duration::from_millis(25));
        drop(src);
        assert!(shared.stop.load(Ordering::Acquire));

        let deadline = Instant::now() + Duration::from_millis(200);
        while Arc::strong_count(&shared) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            Arc::strong_count(&shared),
            1,
            "producer thread did not exit promptly after consumer drop"
        );
    }
}
