// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::api::stream::StreamSink;
use crate::models::StreamQuality;

const MIN_AUDIO_SIZE: u64 = 8192;
const AUDIO_SNIFF_LEN: usize = 16;
// Flush every 16 KB post-startup (~0.5-1s of compressed audio) to halve per-stream
// BufWriter heap while keeping 1.5x-2.0x playback speeds starvation-free.
const WRITE_BUF_CAPACITY: usize = 16 * 1024;
const STARTUP_FLUSH_BYTES: u64 = 128 * 1024;
const READ_STALL_LIMIT: Duration = Duration::from_secs(25);

const STATE_RUNNING: u8 = 0;
const STATE_DONE: u8 = 1;
const STATE_FAILED: u8 = 2;
const STATE_ABORTED: u8 = 3;

static WAITING_READERS: AtomicUsize = AtomicUsize::new(0);

/// True while one or more streaming readers are awaiting network bytes.
pub fn is_stream_waiting() -> bool {
    WAITING_READERS.load(Ordering::Acquire) > 0
}

struct WaitingGuard;

impl WaitingGuard {
    fn enter() -> Self {
        WAITING_READERS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        WAITING_READERS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn is_valid_audio(prefix: &[u8], total_size: u64) -> bool {
    total_size >= MIN_AUDIO_SIZE
        && (prefix.starts_with(b"ID3")
            || (prefix.len() >= 2 && prefix[0] == 0xff && prefix[1] & 0xe0 == 0xe0)
            || prefix.get(4..8) == Some(b"ftyp")
            || prefix.starts_with(b"OggS")
            || prefix.starts_with(b"RIFF")
            || prefix.starts_with(b"fLaC")
            || prefix.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]))
}

pub fn track_filename(track_id: u64) -> String {
    format!("track_{track_id}.audio")
}

fn is_audio_file_name(name: &OsStr) -> bool {
    name.to_str().is_some_and(|s| s.ends_with(".audio"))
}

fn parse_audio_track_id(name: &OsStr) -> Option<u64> {
    let s = name.to_str()?;
    s.strip_prefix("track_")?
        .strip_suffix(".audio")?
        .parse::<u64>()
        .ok()
}

fn is_temp_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".part") || n.ends_with(".tmp"))
}

pub fn is_valid_cached_file(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() < MIN_AUDIO_SIZE {
        return false;
    }
    let mut sniff = [0u8; AUDIO_SNIFF_LEN];
    let n = file.read(&mut sniff).unwrap_or(0);
    is_valid_audio(&sniff[..n], meta.len())
}

const MARK_USED_THROTTLE: Duration = Duration::from_secs(3600);
const STARTUP_CHUNK_FLUSH_BYTES: usize = 8 * 1024;
const ESTIMATED_BYTES_UNKNOWN: u64 = u64::MAX;

fn mark_used(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        if let Ok(elapsed) = SystemTime::now().duration_since(last_used(&meta)) {
            if elapsed < MARK_USED_THROTTLE {
                return;
            }
        }
    }
    let Ok(file) = OpenOptions::new().write(true).open(path) else {
        return;
    };
    let _ = file.set_times(FileTimes::new().set_accessed(SystemTime::now()));
}

fn last_used(meta: &Metadata) -> SystemTime {
    match (meta.accessed().ok(), meta.modified().ok()) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => UNIX_EPOCH,
    }
}

/// Shared state for an in-flight streaming download so playback can start immediately
/// from the `.part` file as bytes arrive.
pub struct LiveDownload {
    pub part_path: PathBuf,
    written: AtomicU64,
    total: AtomicU64,
    state: AtomicU8,
    reset_epoch: AtomicU64,
    start_offset_ms: AtomicU64,
    resolved_duration_ms: AtomicU64,
    complete_from_zero: AtomicBool,
    is_preview: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
    async_notify: tokio::sync::Notify,
}

impl LiveDownload {
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Acquire)
    }

    pub fn reset_epoch(&self) -> u64 {
        self.reset_epoch.load(Ordering::Acquire)
    }

    pub fn start_offset_secs(&self) -> f64 {
        self.start_offset_ms.load(Ordering::Acquire) as f64 / 1000.0
    }

    pub fn complete_from_zero(&self) -> bool {
        self.complete_from_zero.load(Ordering::Acquire)
    }

    pub fn set_resolved_duration(&self, secs: f64) {
        if secs.is_finite() && secs > 0.0 {
            let ms = (secs * 1000.0).round() as u64;
            self.resolved_duration_ms.fetch_max(ms, Ordering::AcqRel);
        }
    }

    pub fn resolved_duration_secs(&self) -> Option<f64> {
        let ms = self.resolved_duration_ms.load(Ordering::Acquire);
        (ms > 0).then_some(ms as f64 / 1000.0)
    }

    pub fn is_preview(&self) -> bool {
        self.is_preview.load(Ordering::Acquire)
    }

    /// Switches this live download into 30-second preview mode, replacing any prior full-track duration hint.
    pub fn set_preview_mode(&self, preview_secs: f64) {
        self.is_preview.store(true, Ordering::Release);
        let secs = if preview_secs.is_finite() && preview_secs > 1.0 {
            preview_secs
        } else {
            30.0
        };
        let ms = (secs * 1000.0).round() as u64;
        self.resolved_duration_ms.store(ms, Ordering::Release);
    }

    pub fn set_stream_origin(&self, start_secs: f64, complete_from_zero: bool) {
        let ms = if start_secs.is_finite() && start_secs > 0.0 {
            (start_secs * 1000.0).round() as u64
        } else {
            0
        };
        self.start_offset_ms.store(ms, Ordering::Release);
        self.complete_from_zero
            .store(complete_from_zero, Ordering::Release);
    }

    pub fn is_running(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_RUNNING
    }

    pub fn is_done(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_DONE
    }

    pub fn is_aborted(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_ABORTED
    }

    pub fn is_failed(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_FAILED
    }

    /// Aborts the download immediately so any waiting `GrowingReader` wakes up in 0 ms.
    pub fn abort(&self) {
        self.state.store(STATE_ABORTED, Ordering::Release);
        self.wake();
    }

    pub fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Release);
    }

    pub fn add_written(&self, n: u64) {
        self.written.fetch_add(n, Ordering::AcqRel);
        self.wake();
    }

    pub fn begin_reset(&self) {
        self.reset_epoch.fetch_add(1, Ordering::AcqRel);
        self.written.store(0, Ordering::Release);
        self.total.store(0, Ordering::Release);
        self.start_offset_ms.store(0, Ordering::Release);
        self.complete_from_zero.store(true, Ordering::Release);
        self.wake();
    }

    pub fn finish_reset(&self) {
        self.reset_epoch.fetch_add(1, Ordering::AcqRel);
        self.wake();
    }

    fn finish(&self, ok: bool) {
        let cur = self.state.load(Ordering::Acquire);
        if cur == STATE_ABORTED {
            self.wake();
            return;
        }
        self.state.store(
            if ok { STATE_DONE } else { STATE_FAILED },
            Ordering::Release,
        );
        self.wake();
    }

    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.async_notify.notified()
    }

    fn wake(&self) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.cv.notify_all();
        self.async_notify.notify_waiters();
    }
}

pub struct LiveGuard {
    track_id: u64,
    pub live: Arc<LiveDownload>,
    completed: bool,
}

impl LiveGuard {
    pub fn complete(mut self) {
        self.completed = true;
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        self.live.finish(self.completed);
        let mut map = live_registry().lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.track_id)
            .is_some_and(|l| Arc::ptr_eq(l, &self.live))
        {
            map.remove(&self.track_id);
            if map.is_empty() {
                map.shrink_to_fit();
            }
        }
    }
}

fn live_registry() -> &'static Mutex<HashMap<u64, Arc<LiveDownload>>> {
    static MAP: OnceLock<Mutex<HashMap<u64, Arc<LiveDownload>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn get_live(track_id: u64) -> Option<Arc<LiveDownload>> {
    live_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&track_id)
        .cloned()
}

fn part_clear_lock() -> &'static RwLock<()> {
    static LOCK: OnceLock<RwLock<()>> = OnceLock::new();
    LOCK.get_or_init(|| RwLock::new(()))
}

fn is_live_part_path(path: &Path, fname: &OsStr) -> bool {
    live_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|live| live.part_path == path || live.part_path.file_name() == Some(fname))
}

pub fn register_live(track_id: u64, part_path: PathBuf) -> LiveGuard {
    let live = Arc::new(LiveDownload {
        part_path,
        written: AtomicU64::new(0),
        total: AtomicU64::new(0),
        state: AtomicU8::new(STATE_RUNNING),
        reset_epoch: AtomicU64::new(0),
        start_offset_ms: AtomicU64::new(0),
        resolved_duration_ms: AtomicU64::new(0),
        complete_from_zero: AtomicBool::new(true),
        is_preview: AtomicBool::new(false),
        lock: Mutex::new(()),
        cv: Condvar::new(),
        async_notify: tokio::sync::Notify::new(),
    });
    live_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(track_id, live.clone());
    LiveGuard {
        track_id,
        live,
        completed: false,
    }
}

/// Blocking `Read + Seek` reader over a `.part` file while a background task is writing to it.
pub struct GrowingReader {
    file: File,
    pos: u64,
    file_pos: u64,
    epoch: u64,
    live: Arc<LiveDownload>,
}

impl GrowingReader {
    #[cfg(test)]
    pub fn open(live: Arc<LiveDownload>) -> io::Result<Self> {
        let epoch = live.reset_epoch();
        let file = File::open(&live.part_path)?;
        if live.reset_epoch() != epoch {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stream reset"));
        }
        Ok(Self {
            file,
            pos: 0,
            file_pos: 0,
            epoch,
            live,
        })
    }

    /// Opens `live.part_path` once, sniffs up to 64 header bytes, rewinds to offset 0, and
    /// verifies `reset_epoch` remained unchanged across open+read so header sniffing and
    /// subsequent decoding are guaranteed to belong to the exact same stream candidate and FD.
    pub fn open_with_head(live: Arc<LiveDownload>) -> io::Result<(Self, [u8; 64], usize)> {
        let epoch = live.reset_epoch();
        let mut file = File::open(&live.part_path)?;
        let mut head = [0u8; 64];
        let n = file.read(&mut head)?;
        file.seek(SeekFrom::Start(0))?;
        if live.reset_epoch() != epoch {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stream reset"));
        }
        Ok((
            Self {
                file,
                pos: 0,
                file_pos: 0,
                epoch,
                live,
            },
            head,
            n,
        ))
    }

    pub fn reset_epoch(&self) -> u64 {
        self.epoch
    }

    fn check_not_reset(&self) -> io::Result<()> {
        if self.live.reset_epoch() != self.epoch {
            // Must be non-retryable (NOT `ErrorKind::Interrupted`): `Read::read_exact`,
            // `ogg::PacketReader`, and Symphonia retry `Interrupted` in a tight loop, which
            // would spin at 100% CPU against a permanently invalidated `reset_epoch`.
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stream reset"));
        }
        Ok(())
    }

    fn wait_for(&self, want: u64) -> io::Result<u64> {
        let started = Instant::now();
        loop {
            let have = self.live.written();
            let state = self.live.state.load(Ordering::Acquire);
            if state == STATE_ABORTED {
                // Non-retryable so `Read::read_exact` / Ogg / Symphonia exit in 1 call
                // without spinning on a permanently aborted stream.
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "stream aborted",
                ));
            }
            self.check_not_reset()?;
            if have >= want {
                return Ok(have);
            }
            match state {
                STATE_DONE => return Ok(have),
                STATE_FAILED => {
                    return Err(io::Error::other("stream download failed"));
                }
                _ => {}
            }
            if started.elapsed() > READ_STALL_LIMIT {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "stream stalled"));
            }
            let _waiting = WaitingGuard::enter();
            let guard = self.live.lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .live
                .cv
                .wait_timeout(guard, Duration::from_millis(80))
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Read for GrowingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let have = self.wait_for(self.pos + 1)?;
        if have <= self.pos {
            return Ok(0);
        }
        let max_read = buf.len().min((have - self.pos) as usize);
        if self.file_pos != self.pos {
            self.file.seek(SeekFrom::Start(self.pos))?;
            self.file_pos = self.pos;
        }
        let n = self.file.read(&mut buf[..max_read])?;
        self.check_not_reset()?;
        self.pos += n as u64;
        self.file_pos = self.pos;
        Ok(n)
    }
}

impl Seek for GrowingReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        if self.live.is_aborted() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "stream aborted",
            ));
        }
        self.check_not_reset()?;
        let target = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(delta) => self.pos as i64 + delta,
            SeekFrom::End(delta) => {
                // Never block up to 25s waiting for u64::MAX on an unknown-length HLS stream.
                let total = self.live.total();
                let known = if total > 0 {
                    total
                } else if !self.live.is_running() {
                    self.live.written()
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "live stream length unknown",
                    ));
                };
                known as i64 + delta
            }
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of stream",
            ));
        }
        let target_u64 = target as u64;
        if self.live.is_running() && target_u64 > self.live.written().saturating_add(64 * 1024) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "seek target beyond buffered prefix",
            ));
        }
        self.pos = target_u64;
        Ok(self.pos)
    }
}

/// Streams HTTP audio chunks through a lean 16 KB `BufWriter` on disk and notifies
/// `LiveDownload`, avoiding whole-file RAM buffers and per-chunk flush storms.
pub struct DiskStreamSink {
    part_path: PathBuf,
    writer: Mutex<Option<(BufWriter<File>, usize)>>,
    live: Arc<LiveDownload>,
    written_bytes: AtomicU64,
    sniff: Mutex<([u8; AUDIO_SNIFF_LEN], usize)>,
}

impl DiskStreamSink {
    pub fn create(part_path: PathBuf, live: Arc<LiveDownload>) -> Result<Self, String> {
        if let Some(parent) = part_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create cache dir: {e}"))?;
        }
        // Hold shared read guard across `File::create` (after `register_live` already added
        // `part_path` to `live_registry`) so `AudioCache::clear` cannot race check-then-unlink.
        let _part_guard = part_clear_lock().read().unwrap_or_else(|e| e.into_inner());
        let file =
            File::create(&part_path).map_err(|e| format!("Failed to create part file: {e}"))?;
        Ok(Self {
            part_path,
            writer: Mutex::new(Some((BufWriter::with_capacity(WRITE_BUF_CAPACITY, file), 0))),
            live,
            written_bytes: AtomicU64::new(0),
            sniff: Mutex::new(([0u8; AUDIO_SNIFF_LEN], 0)),
        })
    }

    /// Flushes any remaining buffered bytes in `BufWriter` and notifies waiting readers.
    pub fn flush_remaining(&self) -> Result<(), String> {
        let flushed = {
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let Some((ref mut writer, ref mut pending)) = *guard else {
                return Ok(());
            };
            if *pending == 0 {
                return Ok(());
            }
            writer
                .flush()
                .map_err(|e| format!("Disk cache flush failed: {e}"))?;
            let n = *pending as u64;
            *pending = 0;
            n
        };
        if flushed > 0 {
            self.written_bytes.fetch_add(flushed, Ordering::AcqRel);
            self.live.add_written(flushed);
        }
        Ok(())
    }

    fn flush_and_validate_part(&self, remove_on_err: bool) -> Result<u64, String> {
        let tail_flushed = {
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((mut w, pending)) = guard.take() {
                w.flush()
                    .map_err(|e| format!("Flush before finalize failed: {e}"))?;
                pending as u64
            } else {
                0
            }
        };
        if tail_flushed > 0 {
            self.written_bytes
                .fetch_add(tail_flushed, Ordering::AcqRel);
            self.live.add_written(tail_flushed);
        }
        if self.live.is_aborted() {
            if remove_on_err {
                let _ = fs::remove_file(&self.part_path);
            }
            return Err("Stream aborted before finalize".to_string());
        }
        let size = self.written_bytes.load(Ordering::Acquire);
        let sniff = self.sniff.lock().unwrap_or_else(|e| e.into_inner());
        if !is_valid_audio(&sniff.0[..sniff.1], size) {
            if remove_on_err {
                let _ = fs::remove_file(&self.part_path);
            }
            return Err("Downloaded payload is not valid audio".to_string());
        }
        Ok(size)
    }

    /// Commits the completed `.part` payload to `final_path` WITHOUT removing `part_path` yet,
    /// using a zero-copy hard link (falling back to staged atomic rename) so concurrent readers
    /// such as a Cast HTTP relay can keep reading `part_path` until the caller publishes
    /// `final_path` and then deletes `part_path`.
    pub fn publish_to_keeping_part(&self, final_path: &Path) -> Result<u64, String> {
        let size = self.flush_and_validate_part(false)?;
        if !is_valid_cached_file(final_path) && fs::hard_link(&self.part_path, final_path).is_err()
        {
            static COPY_SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = COPY_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp = final_path.with_extension(format!(
                "audio.tmp.{}.{}",
                std::process::id(),
                seq
            ));
            if let Err(e) = fs::hard_link(&self.part_path, &tmp)
                .or_else(|_| fs::copy(&self.part_path, &tmp).map(|_| ()))
            {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed to stage cached track: {e}"));
            }
            if let Err(e) = fs::rename(&tmp, final_path) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed to commit staged cached track: {e}"));
            }
        }
        mark_used(final_path);
        Ok(fs::metadata(final_path).map(|m| m.len()).unwrap_or(size))
    }

    pub fn finalize_to(&self, final_path: &Path) -> Result<(), String> {
        let _ = self.flush_and_validate_part(true)?;
        if is_valid_cached_file(final_path) {
            let _ = fs::remove_file(&self.part_path);
            return Ok(());
        }
        if fs::rename(&self.part_path, final_path).is_err() {
            // If an active GrowingReader on Windows still holds `part_path` open, create a
            // zero-copy NTFS hard link first instead of duplicating the entire 5–20 MB file.
            if fs::hard_link(&self.part_path, final_path).is_err() {
                fs::copy(&self.part_path, final_path)
                    .map_err(|e| format!("Failed to commit cached track: {e}"))?;
            }
            let _ = fs::remove_file(&self.part_path);
        }
        mark_used(final_path);
        Ok(())
    }
}

impl StreamSink for DiskStreamSink {
    fn on_start(&self, total_bytes: u64) {
        self.live.set_total(total_bytes);
    }

    fn on_stream_origin(&self, start_secs: f64, complete_from_zero: bool) {
        self.live.set_stream_origin(start_secs, complete_from_zero);
    }

    fn on_resolved_duration(&self, duration_secs: f64) {
        self.live.set_resolved_duration(duration_secs);
    }

    fn on_preview_mode(&self, duration_secs: f64) {
        self.live.set_preview_mode(duration_secs);
    }

    fn is_aborted(&self) -> bool {
        self.live.is_aborted()
    }

    fn on_reset(&self) {
        if self.live.is_aborted() {
            return;
        }
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        // Invalidate existing readers BEFORE discarding the old writer and truncating
        // `part_path`. Use `BufWriter::into_parts()` so any unflushed bytes from the failed
        // candidate are discarded without flushing to the old FD offset after truncation,
        // then bump `reset_epoch` again after reopening so any concurrent open spanning
        // truncation fails fast with terminal `BrokenPipe`.
        self.live.begin_reset();
        if let Some((old_writer, _)) = guard.take() {
            let (_old_file, _discarded_buf) = old_writer.into_parts();
        }
        match File::create(&self.part_path) {
            Ok(file) => {
                *guard = Some((BufWriter::with_capacity(WRITE_BUF_CAPACITY, file), 0));
            }
            Err(_) => {
                *guard = None;
            }
        }
        self.written_bytes.store(0, Ordering::Release);
        self.sniff.lock().unwrap_or_else(|e| e.into_inner()).1 = 0;
        self.live.finish_reset();
    }

    fn on_chunk(&self, bytes: &[u8]) -> Result<(), String> {
        if self.live.is_aborted() {
            return Err("Stream aborted".to_string());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        {
            let mut sniff = self.sniff.lock().unwrap_or_else(|e| e.into_inner());
            let start = sniff.1;
            if start < AUDIO_SNIFF_LEN {
                let take = (AUDIO_SNIFF_LEN - start).min(bytes.len());
                let end = start + take;
                sniff.0[start..end].copy_from_slice(&bytes[..take]);
                sniff.1 = end;
            }
        }
        let flushed = {
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let (writer, pending) = guard
                .as_mut()
                .ok_or_else(|| "Stream writer already closed".to_string())?;
            writer
                .write_all(bytes)
                .map_err(|e| format!("Disk cache write failed: {e}"))?;
            *pending += bytes.len();

            let already_flushed = self.written_bytes.load(Ordering::Acquire);
            let need_flush = already_flushed == 0
                || (already_flushed < STARTUP_FLUSH_BYTES && *pending >= STARTUP_CHUNK_FLUSH_BYTES)
                || *pending >= WRITE_BUF_CAPACITY
                || is_stream_waiting();
            if need_flush {
                writer
                    .flush()
                    .map_err(|e| format!("Disk cache flush failed: {e}"))?;
                let n = *pending as u64;
                *pending = 0;
                n
            } else {
                0
            }
        };
        if flushed > 0 {
            self.written_bytes.fetch_add(flushed, Ordering::AcqRel);
            self.live.add_written(flushed);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct AudioCache {
    pub dir: PathBuf,
    estimated_bytes: Arc<AtomicU64>,
}

impl AudioCache {
    pub fn new(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        let cache = Self {
            dir,
            estimated_bytes: Arc::new(AtomicU64::new(ESTIMATED_BYTES_UNKNOWN)),
        };
        cache.sweep_temp_files();
        cache
    }

    pub fn reset_estimated_bytes(&self) {
        self.estimated_bytes
            .store(ESTIMATED_BYTES_UNKNOWN, Ordering::Release);
    }

    pub fn track_path(&self, track_id: u64) -> PathBuf {
        self.dir.join(track_filename(track_id))
    }

    pub fn part_path(&self, track_id: u64, generation: u64) -> PathBuf {
        self.dir.join(format!("track_{track_id}.{generation}.part"))
    }

    pub fn seek_part_path(&self, track_id: u64, generation: u64) -> PathBuf {
        self.dir
            .join(format!("track_{track_id}.seek.{generation}.part"))
    }

    pub fn quality_path(&self, track_id: u64) -> PathBuf {
        self.dir.join(format!("track_{track_id}.q"))
    }

    pub fn write_quality(&self, track_id: u64, quality: StreamQuality) {
        let label = match quality {
            StreamQuality::Hq256 => "hq256",
            StreamQuality::Hq160 => "hq160",
            StreamQuality::SqMp3 => "mp3",
            StreamQuality::SqOpus => "opus",
            StreamQuality::Standard => "sq",
            StreamQuality::Preview => "preview",
        };
        let _ = fs::write(self.quality_path(track_id), label);
        self.estimated_bytes
            .store(ESTIMATED_BYTES_UNKNOWN, Ordering::Release);
    }

    pub fn read_quality(&self, track_id: u64) -> StreamQuality {
        match fs::read_to_string(self.quality_path(track_id))
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some("hq256") => StreamQuality::Hq256,
            Some("hq160") => StreamQuality::Hq160,
            Some("mp3") => StreamQuality::SqMp3,
            Some("opus") => StreamQuality::SqOpus,
            _ => StreamQuality::Standard,
        }
    }

    pub fn resolve_valid_cached(&self, track_id: u64) -> Option<PathBuf> {
        let path = self.track_path(track_id);
        if path.exists() {
            if is_valid_cached_file(&path) {
                mark_used(&path);
                return Some(path);
            }
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(self.quality_path(track_id));
        }
        None
    }

    pub fn sweep_temp_files(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_temp_file(&path) && entry.metadata().map(|m| m.is_file()).unwrap_or(false) {
                let _ = fs::remove_file(&path);
            }
        }
    }

    /// Enforces a strict disk LRU ceiling in megabytes, never deleting the protected track.
    ///
    /// Uses compact 24-byte `(track_id, size, last_used)` records so scanning a 5 GB
    /// cache (~1,000+ tracks) allocates zero `PathBuf`/`String` entries for retained files.
    pub fn enforce_limit(&self, limit_mb: u64, protected_track_id: Option<u64>) {
        match protected_track_id {
            Some(tid) => self.enforce_limit_preserving(limit_mb, &[tid]),
            None => self.enforce_limit_preserving(limit_mb, &[]),
        }
    }

    pub fn enforce_limit_preserving(&self, limit_mb: u64, protected_track_ids: &[u64]) {
        if limit_mb == 0 {
            return;
        }
        let limit_bytes = limit_mb.saturating_mul(1024 * 1024);
        let cached_est = self.estimated_bytes.load(Ordering::Acquire);
        if cached_est != ESTIMATED_BYTES_UNKNOWN && cached_est <= limit_bytes {
            return;
        }

        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };

        let mut total = 0u64;
        let mut track_candidates: Vec<(u64, u64, SystemTime)> = Vec::new();
        let mut other_candidates: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        for entry in entries.flatten() {
            let fname = entry.file_name();
            if !is_audio_file_name(&fname) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let size = meta.len();
            total = total.saturating_add(size);
            if let Some(tid) = parse_audio_track_id(&fname) {
                if protected_track_ids.contains(&tid) {
                    continue;
                }
                track_candidates.push((tid, size, last_used(&meta)));
            } else {
                other_candidates.push((entry.path(), size, last_used(&meta)));
            }
        }

        if total <= limit_bytes {
            self.estimated_bytes.store(total, Ordering::Release);
            return;
        }

        if other_candidates.is_empty() {
            track_candidates.sort_by_key(|item| item.2);
            for (tid, size, _) in track_candidates {
                if total <= limit_bytes {
                    break;
                }
                let path = self.track_path(tid);
                if fs::remove_file(&path).is_ok() {
                    total = total.saturating_sub(size);
                    let _ = fs::remove_file(self.quality_path(tid));
                }
            }
            self.estimated_bytes.store(total, Ordering::Release);
            return;
        }

        let mut merged: Vec<(Option<u64>, Option<PathBuf>, u64, SystemTime)> =
            Vec::with_capacity(track_candidates.len() + other_candidates.len());
        merged.extend(
            track_candidates
                .into_iter()
                .map(|(tid, sz, ts)| (Some(tid), None, sz, ts)),
        );
        merged.extend(
            other_candidates
                .into_iter()
                .map(|(p, sz, ts)| (None, Some(p), sz, ts)),
        );
        merged.sort_by_key(|item| item.3);
        for (tid, custom_path, size, _) in merged {
            if total <= limit_bytes {
                break;
            }
            let path = match (tid, custom_path) {
                (Some(id), _) => self.track_path(id),
                (None, Some(p)) => p,
                (None, None) => continue,
            };
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                if let Some(id) = tid {
                    let _ = fs::remove_file(self.quality_path(id));
                } else {
                    let _ = fs::remove_file(path.with_extension("q"));
                }
            }
        }
        self.estimated_bytes.store(total, Ordering::Release);
    }

    /// Returns `(total_bytes, cached_track_count)` for cached `.audio` files on disk.
    pub fn stats(&self) -> (u64, usize) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return (0, 0);
        };
        let mut total_bytes = 0u64;
        let mut count = 0usize;
        for entry in entries.flatten() {
            if !is_audio_file_name(&entry.file_name()) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                count += 1;
            }
        }
        (total_bytes, count)
    }

    /// Removes cached audio and stale temp files while preserving `protected_track_id`,
    /// `protected_parts` (e.g., active/fading ranged seek `.part` files), and any `.part`
    /// currently registered in the live download registry.
    pub fn clear(
        &self,
        protected_track_id: Option<u64>,
        protected_parts: &[PathBuf],
    ) -> Result<usize, String> {
        let protected_name = protected_track_id.map(track_filename);
        let is_explicitly_protected = |path: &Path, fname: &OsStr| {
            protected_parts
                .iter()
                .any(|p| p == path || p.file_name() == Some(fname))
        };
        let entries =
            fs::read_dir(&self.dir).map_err(|e| format!("Failed to read cache directory: {e}"))?;
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let name = fname.to_string_lossy();
            if protected_name.as_deref() == Some(name.as_ref()) {
                continue;
            }
            let path = entry.path();
            let is_audio = is_audio_file_name(&fname);
            let is_tmp = !is_audio && is_temp_file(&path);
            if !is_audio && !is_tmp {
                continue;
            }
            if is_tmp && is_explicitly_protected(&path, &fname) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if is_audio {
                if fs::remove_file(&path).is_ok() {
                    removed += 1;
                    let _ = fs::remove_file(path.with_extension("q"));
                }
            } else if is_tmp {
                // Serialize temp-file check+unlink against `DiskStreamSink::create` (which
                // always runs after `register_live`) so newly started downloads cannot be
                // unlinked between `live_registry` inspection and `remove_file`.
                let _part_guard = part_clear_lock().write().unwrap_or_else(|e| e.into_inner());
                if !is_live_part_path(&path, &fname) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        self.estimated_bytes.store(
            if protected_track_id.is_some() {
                ESTIMATED_BYTES_UNKNOWN
            } else {
                0
            },
            Ordering::Release,
        );
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
    // Serialize GrowingReader tests because `WAITING_READERS` is process-wide global state.
    static WAITING_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "motly_audio_cache_{label}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = fs::create_dir_all(&p);
        p
    }

    #[test]
    fn growing_reader_streams_concurrent_writes_and_seeks() {
        let _guard = WAITING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("growing");
        let part = dir.join("stream.part");
        let guard = register_live(42, part.clone());
        let sink = DiskStreamSink::create(part, guard.live.clone()).unwrap();

        let mut payload = vec![0u8; 16_384];
        payload[..4].copy_from_slice(b"OggS");
        for (i, b) in payload[4..].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }

        let half = payload.len() / 2;
        sink.on_start(payload.len() as u64);
        sink.on_chunk(&payload[..half]).unwrap();

        let mut reader = GrowingReader::open(guard.live.clone()).unwrap();
        let mut head = vec![0u8; 4];
        reader.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"OggS");

        // Write remaining bytes from another thread while reader reads to EOF.
        let rest = payload[half..].to_vec();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            sink.on_chunk(&rest).unwrap();
            guard.complete();
        });

        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        handle.join().unwrap();

        assert_eq!(tail.len(), payload.len() - 4);
        assert_eq!(&tail[..], &payload[4..]);

        // Verify seek back to start works cleanly.
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"OggS");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_lru_limit_preserving_protected_track() {
        let dir = temp_dir("lru");
        let cache = AudioCache::new(dir.clone());

        let mut blob = vec![0u8; 700 * 1024];
        blob[..4].copy_from_slice(b"ID3\x04");

        let p_evict = cache.track_path(101);
        let p_keep = cache.track_path(202);
        fs::write(&p_evict, &blob).unwrap();
        fs::write(&p_keep, &blob).unwrap();
        cache.write_quality(101, StreamQuality::SqMp3);
        cache.write_quality(202, StreamQuality::Hq256);

        cache.enforce_limit(1, Some(202));

        assert!(p_keep.exists(), "protected track must not be evicted");
        assert_eq!(cache.read_quality(202), StreamQuality::Hq256);
        assert!(!p_evict.exists(), "unprotected older track must be evicted");
        assert!(
            !cache.quality_path(101).exists(),
            "evicted track quality sidecar must be removed"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_lru_limit_preserving_both_active_and_prefetched_tracks() {
        let dir = temp_dir("lru_multi");
        let cache = AudioCache::new(dir.clone());

        let mut blob = vec![0u8; 450 * 1024];
        blob[..4].copy_from_slice(b"ID3\x04");

        let p_evict = cache.track_path(101);
        let p_active = cache.track_path(202);
        let p_prefetch = cache.track_path(303);
        fs::write(&p_evict, &blob).unwrap();
        fs::write(&p_active, &blob).unwrap();
        fs::write(&p_prefetch, &blob).unwrap();

        // Total ~1.35 MiB > 1 MiB limit: unprotected 101 must be evicted while both 202 and 303 stay.
        cache.enforce_limit_preserving(1, &[303, 202]);

        assert!(p_active.exists(), "active playing track must not be evicted");
        assert!(p_prefetch.exists(), "prefetched track must not be evicted");
        assert!(!p_evict.exists(), "unprotected older track must be evicted");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn growing_reader_seek_beyond_buffered_fails_fast_without_blocking() {
        let _guard = WAITING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("fastfail");
        let part = dir.join("live.part");
        let guard = register_live(99, part.clone());
        let sink = DiskStreamSink::create(part, guard.live.clone()).unwrap();
        sink.on_chunk(b"ftypiso5").unwrap();

        let mut reader = GrowingReader::open(guard.live.clone()).unwrap();
        let t0 = Instant::now();
        // Both SeekFrom::End with unknown total and seeking far ahead must fail immediately (<50ms).
        let end_err = reader.seek(SeekFrom::End(-8)).unwrap_err();
        assert_eq!(end_err.kind(), io::ErrorKind::Unsupported);
        let far_err = reader.seek(SeekFrom::Start(5 * 1024 * 1024)).unwrap_err();
        assert_eq!(far_err.kind(), io::ErrorKind::WouldBlock);
        assert!(t0.elapsed() < Duration::from_millis(100));

        drop(guard);
        assert!(
            !is_stream_waiting(),
            "RAII waiting guard must clear on exit"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_download_abort_wakes_reader_immediately() {
        let _guard = WAITING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("abort");
        let part = dir.join("abort.part");
        let guard = register_live(100, part.clone());
        let _sink = DiskStreamSink::create(part, guard.live.clone()).unwrap();

        let live_bg = guard.live.clone();
        let handle = std::thread::spawn(move || {
            let mut reader = GrowingReader::open(live_bg).unwrap();
            let mut buf = [0u8; 16];
            reader.read_exact(&mut buf)
        });

        std::thread::sleep(Duration::from_millis(25));
        let t0 = Instant::now();
        guard.live.abort();
        let res = handle.join().unwrap();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
        assert!(t0.elapsed() < Duration::from_millis(150));

        drop(guard);
        assert!(
            !is_stream_waiting(),
            "RAII waiting guard must clear on exit"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn batched_sink_flushes_after_startup_threshold_and_commits_cleanly() {
        let _guard = WAITING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("batched");
        let part = dir.join("batched.part");
        let final_path = dir.join("track_777.audio");
        let guard = register_live(777, part.clone());
        let sink = DiskStreamSink::create(part, guard.live.clone()).unwrap();

        // Feed 220 KB in startup (flushed immediately) + 280 KB beyond threshold in 8 KB chunks.
        let total = 500 * 1024;
        let mut blob = vec![0u8; total];
        blob[..4].copy_from_slice(b"OggS");
        for (i, b) in blob[4..].iter_mut().enumerate() {
            *b = ((i * 13) % 251) as u8;
        }
        sink.on_start(total as u64);
        for chunk in blob.chunks(8192) {
            sink.on_chunk(chunk).unwrap();
        }
        sink.flush_remaining().unwrap();
        assert_eq!(guard.live.written(), total as u64);

        let mut reader = GrowingReader::open(guard.live.clone()).unwrap();
        guard.complete();
        sink.finalize_to(&final_path).unwrap();

        let mut read_back = Vec::new();
        reader.read_to_end(&mut read_back).unwrap();
        assert_eq!(read_back, blob);
        assert_eq!(fs::read(&final_path).unwrap(), blob);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn on_reset_aborts_stale_growing_reader_without_splicing_new_candidate_bytes() {
        let _guard = WAITING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("reset_epoch");
        let part = dir.join("track_901_g1.part");
        let guard = register_live(901, part.clone());
        let sink = DiskStreamSink::create(part, guard.live.clone()).unwrap();

        sink.on_stream_origin(0.0, true);
        assert!(guard.live.complete_from_zero());
        sink.on_chunk(b"OggS_candidate_A_payload_123456").unwrap();
        sink.flush_remaining().unwrap();

        let mut stale_reader = GrowingReader::open(guard.live.clone()).unwrap();
        let mut head = [0u8; 4];
        stale_reader.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"OggS");

        // Candidate A fails and candidate B calls `on_reset()` + writes MP3 bytes.
        let epoch_before = guard.live.reset_epoch();
        sink.on_stream_origin(45.0, false);
        assert!(!guard.live.complete_from_zero());
        sink.on_reset();
        assert!(guard.live.reset_epoch() > epoch_before);
        assert!(
            guard.live.complete_from_zero(),
            "begin_reset must restore default complete_from_zero=true before next candidate"
        );
        sink.on_stream_origin(45.0, false);
        assert!(!guard.live.complete_from_zero());
        sink.on_chunk(b"ID3_candidate_B_mp3_data").unwrap();
        sink.flush_remaining().unwrap();

        // Stale reader from candidate A MUST fail with terminal `BrokenPipe` (not retryable
        // `Interrupted`) so `Read::read_exact` / Ogg / Symphonia exit immediately without spinning.
        let mut buf = [0u8; 16];
        let read_err = stale_reader.read(&mut buf).unwrap_err();
        assert_eq!(read_err.kind(), io::ErrorKind::BrokenPipe);
        let exact_err = stale_reader.read_exact(&mut buf).unwrap_err();
        assert_eq!(exact_err.kind(), io::ErrorKind::BrokenPipe);
        let seek_err = stale_reader.seek(SeekFrom::Start(0)).unwrap_err();
        assert_eq!(seek_err.kind(), io::ErrorKind::BrokenPipe);

        // Fresh reader opened via single-FD `open_with_head` reads candidate B cleanly.
        let (mut fresh_reader, sniffed, sniff_len) =
            GrowingReader::open_with_head(guard.live.clone()).unwrap();
        assert_eq!(fresh_reader.reset_epoch(), guard.live.reset_epoch());
        assert_eq!(&sniffed[..4.min(sniff_len)], b"ID3_");
        guard.complete();
        let mut b_bytes = Vec::new();
        fresh_reader.read_to_end(&mut b_bytes).unwrap();
        assert_eq!(b_bytes, b"ID3_candidate_B_mp3_data");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn on_reset_discards_unflushed_candidate_bytes_without_corrupting_final_file() {
        let _guard = WAITING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("reset_discard_buf");
        let part = dir.join("track_902_g1.part");
        let final_path = dir.join("track_902.audio");
        let guard = register_live(902, part.clone());
        let sink = DiskStreamSink::create(part.clone(), guard.live.clone()).unwrap();

        // Advance past `STARTUP_FLUSH_BYTES` (192 KiB) so subsequent small chunks sit buffered
        // inside `BufWriter` without flushing immediately.
        let prefix = vec![0xAAu8; STARTUP_FLUSH_BYTES as usize + WRITE_BUF_CAPACITY];
        sink.on_chunk(&prefix).unwrap();
        let buffered_tail = vec![0xBBu8; 4096];
        sink.on_chunk(&buffered_tail).unwrap();
        assert!(
            guard.live.written() < (prefix.len() + buffered_tail.len()) as u64,
            "tail chunk must remain buffered inside BufWriter before on_reset"
        );

        // Reset mid-buffer: discarded BufWriter bytes must NOT flush past the truncated end.
        // Use a valid-size (`>= MIN_AUDIO_SIZE`) ID3 payload that is still much smaller than
        // Candidate A's 144 KiB offset so any stale flush past EOF would immediately show up.
        sink.on_reset();
        let mut candidate_b = vec![0x55u8; MIN_AUDIO_SIZE as usize + 512];
        candidate_b[..4].copy_from_slice(b"ID3\x03");
        sink.on_chunk(&candidate_b).unwrap();
        sink.flush_remaining().unwrap();
        sink.finalize_to(&final_path).unwrap();
        guard.complete();

        let disk_bytes = fs::read(&final_path).unwrap();
        assert_eq!(disk_bytes, candidate_b);
        assert_eq!(disk_bytes.len(), candidate_b.len());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_preserving_keeps_active_live_and_protected_part_files_but_prunes_stale_tmp() {
        let dir = temp_dir("clear_preserve");
        let cache = AudioCache::new(dir.clone());

        let keep_audio = cache.track_path(10);
        let prune_audio = cache.track_path(20);
        let active_seek_part = cache.seek_part_path(10, 3);
        let live_dl_part = cache.part_path(30, 1);
        let stale_part = cache.part_path(99, 1);

        fs::write(&keep_audio, b"keep-audio").unwrap();
        fs::write(&prune_audio, b"prune-audio").unwrap();
        fs::write(&active_seek_part, b"active-seek").unwrap();
        fs::write(&live_dl_part, b"live-download").unwrap();
        fs::write(&stale_part, b"stale-part").unwrap();

        let _live_guard = register_live(30, live_dl_part.clone());
        let removed = cache
            .clear(Some(10), std::slice::from_ref(&active_seek_part))
            .unwrap();

        assert_eq!(removed, 1);
        assert!(keep_audio.exists(), "protected track audio must stay");
        assert!(!prune_audio.exists(), "unprotected track audio must be pruned");
        assert!(
            active_seek_part.exists(),
            "protected active/fading .part must stay"
        );
        assert!(
            live_dl_part.exists(),
            "in-flight live_registry .part must stay"
        );
        assert!(!stale_part.exists(), "orphaned stale .part must be pruned");

        drop(_live_guard);
        let _ = fs::remove_dir_all(&dir);
    }
}
