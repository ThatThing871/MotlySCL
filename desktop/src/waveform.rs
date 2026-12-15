// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Ultra-lightweight SoundCloud waveform JSON loader & bounded LRU cache.
//!
//! - **Zero idle overhead**: fetches strictly on demand when `TrackLayout::Wave` renders a
//!   visible track card; `clear()` drops all entries on Tray hide / mode switch / logout.
//! - **Tiny RAM ceiling**: 32 tracks × 96 `u8` bars ≈ **~3 KB** total RAM, lazily building a
//!   zero-idle-pool (`pool_max_idle_per_host(0)`), no-redirect HTTPS client backed by
//!   `crate::api::shared_rustls_client_config()` (zero duplicate TLS root stores or idle sockets).
//! - **Strict SSRF & size guard**: allows ONLY `https://wave.sndcdn.com/*.json` with no
//!   userinfo/port and streams response chunks capped early at `256 KiB`.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use egui::Context;
use serde::Deserialize;
use tokio::sync::Semaphore;

pub const WAVEFORM_BARS: usize = 96;
const WAVEFORM_LRU_CAPACITY: usize = 32;
const MAX_WAVEFORM_JSON_BYTES: usize = 256 * 1024;
const MAX_WAVEFORM_URL_LEN: usize = 512;
const MAX_CONCURRENT_DOWNLOADS: usize = 2;
const MAX_INFLIGHT_DOWNLOADS: usize = 4;
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_FAILED_CACHE: usize = 64;

#[derive(Debug, Deserialize)]
struct WaveformJsonDto {
    #[serde(default)]
    samples: Vec<f64>,
}

struct LoadedWaveform {
    track_id: u64,
    gen: u64,
    bars: Option<Arc<[u8; WAVEFORM_BARS]>>,
    cancelled: bool,
}

/// Strictly validates that `raw` is a genuine SoundCloud waveform CDN JSON URL
/// (`https://wave.sndcdn.com/<path>.json`) with no credentials, custom port, or traversal.
pub fn is_trusted_waveform_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_WAVEFORM_URL_LEN
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.contains("%2e") || lowered.contains("%2f") {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.host_str() != Some("wave.sndcdn.com")
    {
        return false;
    }
    let path = parsed.path();
    path.starts_with('/')
        && path.ends_with(".json")
        && path.len() > "/.json".len()
        && !path.contains("..")
}

/// Downsamples raw SoundCloud waveform samples (~1800 points) to `WAVEFORM_BARS` (`96`) `u8`
/// peaks using **max-per-bucket** aggregation so snare/kick transients stay crisp.
pub fn downsample_waveform_samples(samples: &[f64]) -> [u8; WAVEFORM_BARS] {
    let mut peaks = [0.0_f64; WAVEFORM_BARS];
    let n = samples.len();
    if n == 0 {
        return [24u8; WAVEFORM_BARS];
    }

    let mut global_max = 0.0_f64;
    for (bar_idx, peak_slot) in peaks.iter_mut().enumerate() {
        let start = (bar_idx * n) / WAVEFORM_BARS;
        let end = (((bar_idx + 1) * n) / WAVEFORM_BARS).max(start + 1).min(n);
        let mut bucket_max = 0.0_f64;
        for &val in &samples[start..end] {
            if val.is_finite() && val > bucket_max {
                bucket_max = val;
            }
        }
        *peak_slot = bucket_max;
        if bucket_max > global_max {
            global_max = bucket_max;
        }
    }

    if global_max <= 0.0 {
        return [24u8; WAVEFORM_BARS];
    }

    let mut out = [20u8; WAVEFORM_BARS];
    for (dst, &peak) in out.iter_mut().zip(peaks.iter()) {
        let norm = (peak / global_max).clamp(0.0, 1.0);
        // Subtle perceptual lift (gamma 0.85) so mid-level passages remain readable.
        let lifted = norm.powf(0.85);
        *dst = (16.0 + lifted * 239.0).round().clamp(16.0, 255.0) as u8;
    }
    out
}

/// Deterministic zero-allocation placeholder waveform bars shown softly while the real
/// `wave.sndcdn.com` JSON loads (or when a track omits `waveform_url`).
pub fn fallback_waveform_bars(track_id: u64) -> [u8; WAVEFORM_BARS] {
    let mut out = [48u8; WAVEFORM_BARS];
    let mut state = track_id ^ 0x9E37_79B9_7F4A_7C15;
    for (i, slot) in out.iter_mut().enumerate() {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let rnd = ((z ^ (z >> 31)) & 0xFF) as f32 / 255.0;

        let pos = i as f32 / (WAVEFORM_BARS - 1) as f32;
        // Intro/outro taper + gentle musical phrase envelope
        let edge = (pos * 7.0).min(1.0) * ((1.0 - pos) * 7.0).min(1.0);
        let phrase = 0.55
            + 0.35
                * (pos * std::f32::consts::TAU * 2.5 + (track_id % 7) as f32)
                    .sin()
                    .abs();
        let h = (0.18 + (0.28 + 0.54 * rnd) * phrase) * (0.45 + 0.55 * edge);
        *slot = (h * 255.0).round().clamp(20.0, 240.0) as u8;
    }
    out
}

pub struct WaveformCache {
    entries: lru::LruCache<u64, Arc<[u8; WAVEFORM_BARS]>>,
    inflight: HashSet<u64>,
    failed: HashMap<u64, Instant>,
    tx: Sender<LoadedWaveform>,
    rx: Receiver<LoadedWaveform>,
    http: Arc<OnceLock<reqwest::Client>>,
    rt: tokio::runtime::Handle,
    sem: Arc<Semaphore>,
    window_hidden: Arc<AtomicBool>,
    fetch_gen: Arc<AtomicU64>,
}

impl WaveformCache {
    pub fn new(
        rt: tokio::runtime::Handle,
        http: Arc<OnceLock<reqwest::Client>>,
        window_hidden: Arc<AtomicBool>,
    ) -> Self {
        let (tx, rx) = crossbeam_channel::bounded(WAVEFORM_LRU_CAPACITY);
        Self {
            entries: lru::LruCache::new(
                NonZeroUsize::new(WAVEFORM_LRU_CAPACITY).expect("non-zero"),
            ),
            inflight: HashSet::with_capacity(MAX_INFLIGHT_DOWNLOADS),
            failed: HashMap::new(),
            tx,
            rx,
            http,
            rt,
            sem: Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)),
            window_hidden,
            fetch_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Drains any completed waveform fetches into the bounded LRU cache.
    pub fn poll(&mut self, ctx: &Context) {
        let current_gen = self.fetch_gen.load(Ordering::Acquire);
        let mut updated = false;
        while let Ok(msg) = self.rx.try_recv() {
            if msg.gen != current_gen {
                continue;
            }
            self.inflight.remove(&msg.track_id);
            if msg.cancelled {
                continue;
            }
            if let Some(bars) = msg.bars {
                self.failed.remove(&msg.track_id);
                self.entries.put(msg.track_id, bars);
                updated = true;
            } else {
                if self.failed.len() >= MAX_FAILED_CACHE {
                    self.failed.clear();
                }
                self.failed.insert(msg.track_id, Instant::now());
            }
        }
        if updated {
            ctx.request_repaint();
        }
    }

    /// Returns cached waveform bars immediately, or schedules one bounded lazy fetch if
    /// `waveform_url` is a validated `https://wave.sndcdn.com/*.json` URL.
    pub fn get_or_request(
        &mut self,
        ctx: &Context,
        track_id: u64,
        waveform_url: Option<&str>,
    ) -> Option<Arc<[u8; WAVEFORM_BARS]>> {
        if let Some(cached) = self.entries.get(&track_id) {
            return Some(Arc::clone(cached));
        }
        if self.window_hidden.load(Ordering::Relaxed) || track_id == 0 {
            return None;
        }
        let raw_url = waveform_url?;
        if !is_trusted_waveform_url(raw_url) {
            return None;
        }
        if self.inflight.contains(&track_id) || self.inflight.len() >= MAX_INFLIGHT_DOWNLOADS {
            return None;
        }
        if let Some(failed_at) = self.failed.get(&track_id) {
            if failed_at.elapsed() < FAILED_RETRY_COOLDOWN {
                return None;
            }
        }

        self.inflight.insert(track_id);
        let my_gen = self.fetch_gen.load(Ordering::Acquire);
        let url = raw_url.trim().to_string();
        let http = self
            .http
            .get_or_init(crate::api::build_no_redirect_http_client)
            .clone();
        let tx = self.tx.clone();
        let sem = Arc::clone(&self.sem);
        let hidden = Arc::clone(&self.window_hidden);
        let fetch_gen = Arc::clone(&self.fetch_gen);
        let ctx_clone = ctx.clone();

        self.rt.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                if fetch_gen.load(Ordering::Acquire) == my_gen {
                    let _ = tx.send(LoadedWaveform {
                        track_id,
                        gen: my_gen,
                        bars: None,
                        cancelled: true,
                    });
                }
                return;
            };
            if fetch_gen.load(Ordering::Acquire) != my_gen {
                return;
            }
            if hidden.load(Ordering::Relaxed) {
                let _ = tx.send(LoadedWaveform {
                    track_id,
                    gen: my_gen,
                    bars: None,
                    cancelled: true,
                });
                return;
            }

            let bars = fetch_and_downsample(&http, &url).await.map(Arc::new);
            if fetch_gen.load(Ordering::Acquire) != my_gen {
                return;
            }
            let _ = tx.send(LoadedWaveform {
                track_id,
                gen: my_gen,
                bars,
                cancelled: false,
            });
            if !hidden.load(Ordering::Relaxed) {
                ctx_clone.request_repaint();
            }
        });

        None
    }

    /// Drops all cached waveform arrays and failure state (0 bytes retained in Tray or off-Wave).
    pub fn clear(&mut self) {
        self.fetch_gen.fetch_add(1, Ordering::AcqRel);
        self.entries.clear();
        self.inflight.clear();
        self.inflight.shrink_to_fit();
        self.failed.clear();
        self.failed.shrink_to_fit();
        while self.rx.try_recv().is_ok() {}
    }
}

async fn fetch_and_downsample(http: &reqwest::Client, url: &str) -> Option<[u8; WAVEFORM_BARS]> {
    tokio::time::timeout(Duration::from_secs(8), async move {
        let mut resp = http.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let mut buf = Vec::with_capacity(8192);
        while let Some(chunk) = resp.chunk().await.ok()? {
            if buf.len().saturating_add(chunk.len()) > MAX_WAVEFORM_JSON_BYTES {
                return None;
            }
            buf.extend_from_slice(&chunk);
        }
        let dto: WaveformJsonDto = serde_json::from_slice(&buf).ok()?;
        if dto.samples.is_empty() {
            return None;
        }
        Some(downsample_waveform_samples(&dto.samples))
    })
    .await
    .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_waveform_url_enforces_exact_https_host_and_json_path() {
        assert!(is_trusted_waveform_url(
            "https://wave.sndcdn.com/abcdef12345_m.json"
        ));
        assert!(!is_trusted_waveform_url(
            "http://wave.sndcdn.com/abcdef12345_m.json"
        ));
        assert!(!is_trusted_waveform_url(
            "https://evil.com/abcdef12345_m.json"
        ));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com.evil.com/a.json"
        ));
        assert!(!is_trusted_waveform_url(
            "https://user:pass@wave.sndcdn.com/a.json"
        ));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com:8443/a.json"
        ));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com/../secret.json"
        ));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com/not_json.png"
        ));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com/abcdef_m.json?redirect=1"
        ));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com/abcdef_m.json#frag"
        ));
        assert!(!is_trusted_waveform_url("https://wave.sndcdn.com/.json"));
        assert!(!is_trusted_waveform_url(
            "https://wave.sndcdn.com/%2e%2e/secret.json"
        ));
    }

    #[test]
    fn downsample_uses_max_per_bucket_and_handles_edge_inputs() {
        let mut samples = vec![10.0; 1800];
        samples[500] = 140.0; // sharp snare spike in middle-left bucket
        samples[501] = f64::NAN;
        let bars = downsample_waveform_samples(&samples);
        assert_eq!(bars.len(), WAVEFORM_BARS);
        let spike_bucket = (500 * WAVEFORM_BARS) / 1800;
        assert_eq!(bars[spike_bucket], 255);
        assert!(bars[0] < 100);

        let empty = downsample_waveform_samples(&[]);
        assert!(empty.iter().all(|&b| b > 0));
    }

    #[test]
    fn fallback_waveform_is_deterministic_and_non_zero() {
        let a = fallback_waveform_bars(620_131_050);
        let b = fallback_waveform_bars(620_131_050);
        let c = fallback_waveform_bars(999_999_999);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.iter().all(|&v| v >= 20));
    }

    #[test]
    fn clear_bumps_generation_and_drops_stale_waveform_messages() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = WaveformCache::new(rt.handle().clone(), Arc::new(OnceLock::new()), hidden);
        assert!(
            cache.http.get().is_none(),
            "waveform HTTP client must stay unallocated until Wave mode fetches a track"
        );
        let ctx = Context::default();

        let old_gen = cache.fetch_gen.load(Ordering::Acquire);
        cache.clear();
        let new_gen = cache.fetch_gen.load(Ordering::Acquire);
        assert_eq!(new_gen, old_gen + 1);

        // A stale message arriving after `clear()` must be ignored cleanly.
        let _ = cache.tx.send(LoadedWaveform {
            track_id: 42,
            gen: old_gen,
            bars: Some(Arc::new([128u8; WAVEFORM_BARS])),
            cancelled: false,
        });
        cache.poll(&ctx);
        assert!(cache.entries.get(&42).is_none());

        // A cancelled message (e.g. window hidden before request started) clears inflight
        // without putting the track on the 60s failure cooldown.
        cache.inflight.insert(99);
        let _ = cache.tx.send(LoadedWaveform {
            track_id: 99,
            gen: new_gen,
            bars: None,
            cancelled: true,
        });
        cache.poll(&ctx);
        assert!(!cache.inflight.contains(&99));
        assert!(!cache.failed.contains_key(&99));

        // A current-generation message populates the cache normally.
        let _ = cache.tx.send(LoadedWaveform {
            track_id: 42,
            gen: new_gen,
            bars: Some(Arc::new([200u8; WAVEFORM_BARS])),
            cancelled: false,
        });
        cache.poll(&ctx);
        assert!(cache.entries.get(&42).is_some());
    }
}
