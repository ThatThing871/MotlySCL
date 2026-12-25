// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

mod ambient_color;

use ambient_color::build_ambient_cover_64;
pub use ambient_color::{
    build_studio_mesh_64, compute_readable_dim, AmbientCover64, AMBIENT_RGBA_LEN, AMBIENT_TEX_SIDE,
};

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use tokio::sync::Semaphore;

use crate::api::catalog::compact_artwork_url;
use crate::config::ArtworkMode;

pub const ARTWORK_LRU_CAPACITY: usize = 48;
pub const THUMB_SIZE_LIST_PX: u32 = 96;
pub const THUMB_SIZE_GRID_PX: u32 = 128;
const HERO_SIZE_PX: u32 = 320;
const OFFSCREEN_GRACE_FRAMES: u64 = 6;
const MAX_CONCURRENT_DOWNLOADS: usize = 2;
const MAX_INFLIGHT_DOWNLOADS: usize = 10;
const MAX_FAILED_CACHE: usize = 96;
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_PALETTE_CACHE: usize = 160;
const MAX_ARTWORK_BYTES: usize = 8 * 1024 * 1024;

#[inline]
fn mode_allows_fetch(mode_u8: u8, is_hero: bool) -> bool {
    match ArtworkMode::from_u8(mode_u8) {
        ArtworkMode::Full => true,
        ArtworkMode::NowPlayingOnly => is_hero,
        ArtworkMode::Off => false,
    }
}

/// Three harmonious cover-art colors extracted via 12-sector Hue-Buckets, plus a neutral
/// flag so B&W/monochrome covers never acquire invented colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtworkPalette {
    pub dominant: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub is_neutral: bool,
}

impl ArtworkPalette {
    /// Rich SoundCloud ember + indigo + rose idle mesh palette shown when no track cover is loaded.
    pub const fn idle() -> Self {
        Self {
            dominant: Color32::from_rgb(255, 95, 22),
            secondary: Color32::from_rgb(99, 102, 241),
            tertiary: Color32::from_rgb(236, 72, 153),
            is_neutral: false,
        }
    }

    /// Velvety neutral obsidian/graphite palette for near-black and monochrome dark covers.
    /// Every shade stays strictly `<= 10%` HSV saturation (well under the `16%` neutral ceiling).
    pub const fn neutral_dark() -> Self {
        Self {
            dominant: Color32::from_rgb(30, 31, 33),
            secondary: Color32::from_rgb(44, 45, 48),
            tertiary: Color32::from_rgb(20, 21, 22),
            is_neutral: true,
        }
    }
}

struct LoadedArtwork {
    url: String,
    is_hero: bool,
    hero_gen: u64,
    cancelled: bool,
    image: Option<ColorImage>,
    accent: Option<Color32>,
    palette: Option<ArtworkPalette>,
    ambient_64: Option<Arc<AmbientCover64>>,
}

struct CachedThumb {
    handle: TextureHandle,
    last_seen_frame: u64,
    loaded_at: Instant,
}

/// Asynchronous cover-art loader backed by a strict 48-entry LRU texture cache
/// (`96×96` in List mode ≈ 36 KB/img, `128×128` in Grid/Wave mode ≈ 64 KB/img, ≤ ~3 MiB
/// max even on wide multi-shelf Discover / Grid views) with buffered viewport eviction
/// (keeps ~1 row above/below scroll area, drops scrolled-away textures) plus at most 1
/// active `320×320` hero texture (≈ 400 KB) and tiny `ArtworkPalette` structs (12 bytes/track)
/// for the moving Liquid Glass backdrop.
pub struct ArtworkCache {
    textures: lru::LruCache<String, CachedThumb>,
    /// Bounded LRU of extracted colors: an unbounded `HashMap` here grew
    /// forever, including accents of long-gone hero artworks.
    accents: lru::LruCache<String, Color32>,
    palettes: lru::LruCache<String, ArtworkPalette>,
    hero: Option<(String, TextureHandle)>,
    /// Single-slot `64×64` Linear-Light pre-blurred cover (`16 KB`) for the active track's
    /// unified Kawarp backdrop across Library & Now Playing (zero per-row LRU growth).
    active_ambient: Option<(String, Arc<AmbientCover64>)>,
    /// Tracks the latest requested compact URL for `active_ambient` so out-of-order thumbnail
    /// completions never overwrite a newer track's or hero's backdrop cover.
    desired_ambient_compact: Option<String>,
    hero_inflight: Option<String>,
    inflight: HashSet<String>,
    failed: HashMap<String, Instant>,
    evict_scratch: Vec<String>,
    tx: Sender<LoadedArtwork>,
    rx: Receiver<LoadedArtwork>,
    http: reqwest::Client,
    sem: Arc<Semaphore>,
    /// Dedicated priority lane for the active track's Player Bar thumb and Now Playing
    /// hero cover so restoring from tray never queues behind 18 list thumbnails.
    hero_sem: Arc<Semaphore>,
    rt: tokio::runtime::Handle,
    window_hidden: Arc<AtomicBool>,
    mode: ArtworkMode,
    mode_atomic: Arc<AtomicU8>,
    fetch_gen: Arc<AtomicU64>,
    hero_gen: Arc<AtomicU64>,
    thumb_size_px: u32,
    frame_seq: u64,
}

impl ArtworkCache {
    pub fn new(
        rt: tokio::runtime::Handle,
        shared_http: reqwest::Client,
        window_hidden: Arc<AtomicBool>,
    ) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            textures: lru::LruCache::new(NonZeroUsize::new(ARTWORK_LRU_CAPACITY).unwrap()),
            accents: lru::LruCache::new(NonZeroUsize::new(MAX_PALETTE_CACHE).unwrap()),
            palettes: lru::LruCache::new(NonZeroUsize::new(MAX_PALETTE_CACHE).unwrap()),
            hero: None,
            active_ambient: None,
            desired_ambient_compact: None,
            hero_inflight: None,
            inflight: HashSet::new(),
            failed: HashMap::new(),
            evict_scratch: Vec::new(),
            tx,
            rx,
            http: shared_http,
            sem: Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)),
            hero_sem: Arc::new(Semaphore::new(1)),
            rt,
            window_hidden,
            mode: ArtworkMode::Full,
            mode_atomic: Arc::new(AtomicU8::new(ArtworkMode::Full.as_u8())),
            fetch_gen: Arc::new(AtomicU64::new(0)),
            hero_gen: Arc::new(AtomicU64::new(0)),
            thumb_size_px: THUMB_SIZE_LIST_PX,
            frame_seq: 0,
        }
    }

    /// Switches thumbnail decode target (`96` for List, `128` for Grid), dropping stale-sized
    /// GPU thumbnails cleanly without touching the active Now Playing hero texture.
    pub fn set_thumb_size_px(&mut self, size_px: u32) {
        let clamped = size_px.clamp(THUMB_SIZE_LIST_PX, THUMB_SIZE_GRID_PX);
        if self.thumb_size_px == clamped {
            return;
        }
        self.thumb_size_px = clamped;
        self.fetch_gen.fetch_add(1, Ordering::AcqRel);
        self.textures.clear();
        self.inflight.clear();
        self.inflight.shrink_to_fit();
    }

    /// Advances the visible frame counter used by buffered viewport eviction.
    pub fn begin_frame(&mut self) {
        self.frame_seq = self.frame_seq.wrapping_add(1);
    }

    /// Returns `true` if any thumbnail texture other than the active track's Player Bar
    /// cover is currently resident in GPU memory.
    pub fn has_non_active_thumbs(&self, active_raw_url: Option<&str>) -> bool {
        if self.textures.is_empty() {
            return false;
        }
        let active_compact = compact_artwork_url(active_raw_url);
        self.textures
            .iter()
            .any(|(k, _)| active_compact.as_deref() != Some(k.as_str()))
    }

    /// Evicts every cached list/grid thumbnail except the active track's Player Bar cover
    /// immediately (regardless of `frame_seq` advances) and cancels pending background
    /// thumbnail fetches. Used after the 28-second debounce in Now Playing / Settings /
    /// Miniplayer so paused/idle views reclaim hidden GPU textures cleanly.
    pub fn evict_all_except_active(&mut self, active_raw_url: Option<&str>) -> usize {
        if self.textures.is_empty() && self.inflight.is_empty() {
            return 0;
        }
        let active_compact = compact_artwork_url(active_raw_url);
        self.evict_scratch.clear();
        for (k, _) in self.textures.iter() {
            if active_compact.as_deref() != Some(k.as_str()) {
                self.evict_scratch.push(k.clone());
            }
        }
        let evicted = self.evict_scratch.len();
        for key in self.evict_scratch.drain(..) {
            self.textures.pop(&key);
        }
        if evicted > 0 || !self.inflight.is_empty() {
            self.fetch_gen.fetch_add(1, Ordering::AcqRel);
            self.inflight.clear();
            self.inflight.shrink_to_fit();
        }
        evicted
    }

    /// Returns `true` when any cached thumbnail other than the active Player Bar track was
    /// not painted on the current frame (`last_seen_frame != frame_seq`).
    pub fn has_stale_offscreen_thumbs(&self, active_raw_url: Option<&str>) -> bool {
        if self.textures.is_empty() {
            return false;
        }
        let active_compact = compact_artwork_url(active_raw_url);
        let now_seq = self.frame_seq;
        self.textures.iter().any(|(k, v)| {
            active_compact.as_deref() != Some(k.as_str()) && v.last_seen_frame != now_seq
        })
    }

    fn evict_thumbs_older_than(
        &mut self,
        active_raw_url: Option<&str>,
        max_age_frames: u64,
    ) -> usize {
        if self.textures.is_empty() {
            return 0;
        }
        let active_compact = compact_artwork_url(active_raw_url);
        let now_seq = self.frame_seq;
        self.evict_scratch.clear();
        for (k, v) in self.textures.iter() {
            let is_active = active_compact.as_deref() == Some(k.as_str());
            if !is_active && now_seq.wrapping_sub(v.last_seen_frame) > max_age_frames {
                self.evict_scratch.push(k.clone());
            }
        }
        let evicted = self.evict_scratch.len();
        for key in self.evict_scratch.drain(..) {
            self.textures.pop(&key);
        }
        evicted
    }

    /// Evicts every offscreen thumbnail not painted on the current frame (`last_seen_frame != frame_seq`)
    /// while preserving 100% of currently visible covers and the active Player Bar cover.
    /// Invoked once on quiet Library idle so 0 Hz Library views reclaim scrolled-away covers
    /// immediately instead of keeping up to `ARTWORK_LRU_CAPACITY` textures until 6 more frames paint.
    pub fn evict_unseen_this_frame(&mut self, active_raw_url: Option<&str>) -> usize {
        self.evict_thumbs_older_than(active_raw_url, 0)
    }

    /// Evicts thumbnail GPU textures that have left both the viewport and its 1-row buffer
    /// for more than `OFFSCREEN_GRACE_FRAMES` rendered frames, while preserving the active
    /// track's Player Bar thumbnail.
    pub fn evict_offscreen(&mut self, active_raw_url: Option<&str>) {
        let _ = self.evict_thumbs_older_than(active_raw_url, OFFSCREEN_GRACE_FRAMES);
    }

    #[cfg(test)]
    pub fn mode(&self) -> ArtworkMode {
        self.mode
    }

    /// Updates artwork caching mode cleanly and evicts disabled textures immediately from VRAM/RAM.
    pub fn set_mode(&mut self, mode: ArtworkMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.mode_atomic.store(mode.as_u8(), Ordering::Release);
        match mode {
            ArtworkMode::Full => {}
            ArtworkMode::NowPlayingOnly => {
                self.fetch_gen.fetch_add(1, Ordering::AcqRel);
                self.textures.clear();
                self.desired_ambient_compact = None;
                self.inflight.clear();
                self.inflight.shrink_to_fit();
            }
            ArtworkMode::Off => {
                self.release_gpu_textures();
                self.accents.clear();
                self.palettes.clear();
                self.failed.clear();
                self.failed.shrink_to_fit();
            }
        }
    }

    /// Drops the `320×320` Now Playing hero texture (`~400 KB`) when the Now Playing sheet
    /// closes while keeping the tiny single-slot `16 KB` `active_ambient` cover alive for
    /// Library's unified static Kawarp backdrop (freed to `0 B` in [`Self::release_gpu_textures`]).
    pub fn release_hero(&mut self) -> bool {
        let had_hero = self.hero.take().is_some();
        if had_hero || self.hero_inflight.is_some() {
            self.hero_gen.fetch_add(1, Ordering::AcqRel);
            self.hero_inflight = None;
        }
        had_hero
    }

    /// Drops all decoded thumbnail & hero GPU textures (plus any unread decoded images in the
    /// channel) when hiding to System Tray or switching artwork OFF.
    /// Lightweight 12-byte palettes are preserved so colors resume immediately on show.
    pub fn release_gpu_textures(&mut self) {
        self.fetch_gen.fetch_add(1, Ordering::AcqRel);
        self.hero_gen.fetch_add(1, Ordering::AcqRel);
        self.textures.clear();
        self.release_hero();
        self.active_ambient = None;
        self.desired_ambient_compact = None;
        self.inflight.clear();
        self.inflight.shrink_to_fit();
        self.failed.clear();
        self.failed.shrink_to_fit();
        self.evict_scratch.clear();
        self.evict_scratch.shrink_to_fit();
        while self.rx.try_recv().is_ok() {}
    }

    /// Uploads newly decoded images onto GPU textures; evicted LRU entries drop immediately.
    /// Returns the count of newly decoded images uploaded on this frame.
    pub fn drain_ready(&mut self, ctx: &Context) -> usize {
        let mut uploaded = 0usize;
        while let Ok(item) = self.rx.try_recv() {
            if item.is_hero {
                let current_hero_gen = self.hero_gen.load(Ordering::Acquire);
                if item.hero_gen != current_hero_gen {
                    continue;
                }
                if self.hero_inflight.as_deref() == Some(item.url.as_str()) {
                    self.hero_inflight = None;
                }
                if item.cancelled || self.mode == ArtworkMode::Off {
                    continue;
                }
                if let Some(color_img) = item.image {
                    self.failed.remove(&item.url);
                    let handle = ctx.load_texture(
                        format!("hero:{}", item.url),
                        color_img,
                        TextureOptions::LINEAR,
                    );
                    self.hero = Some((item.url.clone(), handle));
                    uploaded = uploaded.saturating_add(1);
                    if let Some(amb) = item.ambient_64 {
                        self.active_ambient = Some((item.url.clone(), amb));
                        self.desired_ambient_compact = None;
                    }
                } else {
                    // Cooldown failed hero fetches so we do not spam every frame,
                    // while allowing automatic recovery after transient network errors.
                    self.record_failed(item.url.clone());
                }
                self.record_color_meta(&item.url, item.accent, item.palette);
                continue;
            }

            self.inflight.remove(&item.url);
            if item.cancelled || self.mode != ArtworkMode::Full {
                continue;
            }
            if let Some(color_img) = item.image {
                self.failed.remove(&item.url);
                let handle = ctx.load_texture(&item.url, color_img, TextureOptions::LINEAR);
                let entry = CachedThumb {
                    handle,
                    last_seen_frame: self.frame_seq,
                    loaded_at: Instant::now(),
                };
                if let Some((evicted_url, _)) = self.textures.push(item.url.clone(), entry) {
                    if evicted_url != item.url {
                        self.accents.pop(&evicted_url);
                    }
                }
                uploaded = uploaded.saturating_add(1);
                if let Some(amb) = item.ambient_64 {
                    if self.desired_ambient_compact.as_deref() == Some(item.url.as_str()) {
                        self.active_ambient = Some((item.url.clone(), amb));
                        self.desired_ambient_compact = None;
                    }
                }
                self.record_color_meta(&item.url, item.accent, item.palette);
            } else {
                self.record_failed(item.url);
            }
        }
        uploaded
    }

    fn record_failed(&mut self, url: String) {
        let now = Instant::now();
        if self.failed.len() >= MAX_FAILED_CACHE {
            self.failed
                .retain(|_, failed_at| now.duration_since(*failed_at) < FAILED_RETRY_COOLDOWN);
            if self.failed.len() >= MAX_FAILED_CACHE {
                self.failed.clear();
            }
        }
        self.failed.insert(url, now);
    }

    fn is_in_failed_cooldown(&mut self, url: &str) -> bool {
        if let Some(&failed_at) = self.failed.get(url) {
            if failed_at.elapsed() < FAILED_RETRY_COOLDOWN {
                return true;
            }
            self.failed.remove(url);
        }
        false
    }

    fn record_color_meta(
        &mut self,
        url: &str,
        accent: Option<Color32>,
        palette: Option<ArtworkPalette>,
    ) {
        if let Some(acc) = accent {
            self.accents.put(url.to_string(), acc);
        }
        if let Some(pal) = palette {
            self.palettes.put(url.to_string(), pal);
        }
    }

    /// Returns a cached `96×96` texture handle (promoting it in the LRU) or schedules async download.
    #[cfg(test)]
    pub fn get_or_request(&mut self, ctx: &Context, raw_url: &str) -> Option<&TextureHandle> {
        self.get_or_request_thumb(ctx, raw_url, false)
    }

    /// Returns a cached thumbnail texture along with its smooth arrival fade (`0.0..=1.0`)
    /// computed directly from `loaded_at` on the bounded 48-entry LRU — zero unbounded keys
    /// in `egui::AnimationManager`.
    pub fn get_or_request_with_fade(
        &mut self,
        ctx: &Context,
        raw_url: &str,
        fade_secs: f32,
    ) -> Option<(&TextureHandle, f32)> {
        if self.mode != ArtworkMode::Full {
            return None;
        }
        let url = compact_artwork_url(Some(raw_url))?;
        if self.textures.contains(url.as_ref()) {
            let frame_seq = self.frame_seq;
            return self.textures.get_mut(url.as_ref()).map(|entry| {
                entry.last_seen_frame = frame_seq;
                let fade = if fade_secs > 1e-4 {
                    (entry.loaded_at.elapsed().as_secs_f32() / fade_secs).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                (&entry.handle, fade)
            });
        }
        if self.is_in_failed_cooldown(url.as_ref())
            || self.inflight.contains(url.as_ref())
            || self.inflight.len() >= MAX_INFLIGHT_DOWNLOADS
        {
            return None;
        }

        let owned = url.into_owned();
        self.inflight.insert(owned.clone());
        self.spawn_fetch(ctx.clone(), owned, self.thumb_size_px, false, false);
        None
    }

    fn get_or_request_thumb(
        &mut self,
        ctx: &Context,
        raw_url: &str,
        priority: bool,
    ) -> Option<&TextureHandle> {
        if self.mode != ArtworkMode::Full {
            return None;
        }
        let url = compact_artwork_url(Some(raw_url))?;
        if self.textures.contains(url.as_ref()) {
            let frame_seq = self.frame_seq;
            return self.textures.get_mut(url.as_ref()).map(|entry| {
                entry.last_seen_frame = frame_seq;
                &entry.handle
            });
        }
        if self.is_in_failed_cooldown(url.as_ref())
            || self.inflight.contains(url.as_ref())
            || (!priority && self.inflight.len() >= MAX_INFLIGHT_DOWNLOADS)
        {
            return None;
        }

        let owned = url.into_owned();
        if priority {
            self.desired_ambient_compact = Some(owned.clone());
        }
        self.inflight.insert(owned.clone());
        self.spawn_fetch(ctx.clone(), owned, self.thumb_size_px, false, priority);
        None
    }

    /// Returns a crisp `320×320` texture for the active Now Playing track (replacing any previous hero).
    pub fn get_or_request_hero(&mut self, ctx: &Context, raw_url: &str) -> Option<&TextureHandle> {
        if self.mode == ArtworkMode::Off {
            return None;
        }
        let hero_url = hero_artwork_url(raw_url);
        if self.hero.as_ref().is_some_and(|(u, _)| u == &hero_url) {
            return self.hero.as_ref().map(|(_, h)| h);
        }
        if self.hero_inflight.as_deref() != Some(hero_url.as_str())
            && !self.is_in_failed_cooldown(&hero_url)
        {
            self.hero_gen.fetch_add(1, Ordering::AcqRel);
            self.hero_inflight = Some(hero_url.clone());
            self.spawn_fetch(ctx.clone(), hero_url, HERO_SIZE_PX, true, true);
        }
        if self.mode == ArtworkMode::Full {
            self.get_or_request_thumb(ctx, raw_url, true)
        } else {
            None
        }
    }

    /// Returns a texture handle for the currently playing track in Player Bar / Miniplayer:
    /// uses priority-scheduled thumbnail LRU in `Full` mode, reuses/fetches hero cover in
    /// `NowPlayingOnly` mode, and returns `None` in `Off` mode.
    pub fn get_or_request_active_thumb(
        &mut self,
        ctx: &Context,
        raw_url: &str,
    ) -> Option<&TextureHandle> {
        match self.mode {
            ArtworkMode::Full => self.get_or_request_thumb(ctx, raw_url, true),
            ArtworkMode::NowPlayingOnly => self.get_or_request_hero(ctx, raw_url),
            ArtworkMode::Off => None,
        }
    }

    /// Kicks off priority fetch for the active track's artwork immediately upon restoring
    /// from tray/minimize (before the first frame's track list schedules bulk thumbnails).
    /// Adds zero background RAM while hidden.
    pub fn prefetch_active_on_restore(
        &mut self,
        ctx: &Context,
        raw_url: &str,
        now_playing_open: bool,
    ) {
        if self.mode == ArtworkMode::Off || self.window_hidden.load(Ordering::Acquire) {
            return;
        }
        if now_playing_open || self.mode == ArtworkMode::NowPlayingOnly {
            let _ = self.get_or_request_hero(ctx, raw_url);
        } else {
            let _ = self.get_or_request_active_thumb(ctx, raw_url);
        }
    }

    /// Returns the extracted dominant accent color for a track's artwork if decoded.
    pub fn accent_for(&mut self, raw_url: Option<&str>) -> Option<Color32> {
        let raw = raw_url?;
        if let Some(compact) = compact_artwork_url(Some(raw)) {
            if let Some(c) = self.accents.get(compact.as_ref()) {
                return Some(*c);
            }
        }
        let hero = hero_artwork_url(raw);
        self.accents.get(&hero).copied()
    }

    /// Returns the 3-color k-means palette for the moving cover-color backdrop if decoded.
    pub fn palette_for(&mut self, raw_url: Option<&str>) -> Option<ArtworkPalette> {
        let raw = raw_url?;
        if let Some(compact) = compact_artwork_url(Some(raw)) {
            if let Some(p) = self.palettes.get(compact.as_ref()) {
                return Some(*p);
            }
        }
        let hero = hero_artwork_url(raw);
        self.palettes.get(&hero).copied()
    }

    /// Returns the single-slot `64×64` Linear-Light pre-blurred cover (`16 KB`) for the
    /// currently playing track if decoded, matching either its hero URL or thumbnail URL.
    /// Returns the caller's canonical `raw_url` key so upgrading from compact to hero for
    /// the same track never triggers a redundant 1.25s self-crossfade.
    pub fn ambient_cover_for<'a>(
        &self,
        raw_url: Option<&'a str>,
    ) -> Option<(&'a str, Arc<AmbientCover64>)> {
        let raw = raw_url?;
        let (stored_url, buf) = self.active_ambient.as_ref()?;
        let hero = hero_artwork_url(raw);
        if stored_url == &hero {
            return Some((raw, buf.clone()));
        }
        if let Some(compact) = compact_artwork_url(Some(raw)) {
            if stored_url.as_str() == compact.as_ref() {
                return Some((raw, buf.clone()));
            }
        }
        None
    }

    /// Ensures the single-slot `64×64` Kawarp cover exists for the currently playing track
    /// even when its thumbnail was previously cached from a scrolling list (`priority = false`).
    /// No-ops immediately once `active_ambient` matches `raw_url` or when Artwork is Off, and
    /// routes `NowPlayingOnly` strictly through `get_or_request_hero` (zero cancelled loops).
    pub fn ensure_active_ambient(&mut self, ctx: &Context, raw_url: &str) {
        if self.mode == ArtworkMode::Off
            || self.window_hidden.load(Ordering::Acquire)
            || self.ambient_cover_for(Some(raw_url)).is_some()
        {
            self.desired_ambient_compact = None;
            return;
        }
        if self.mode == ArtworkMode::NowPlayingOnly {
            self.desired_ambient_compact = None;
            let _ = self.get_or_request_hero(ctx, raw_url);
            return;
        }
        let hero_url = hero_artwork_url(raw_url);
        if self.hero_inflight.as_deref() == Some(hero_url.as_str()) {
            self.desired_ambient_compact = None;
            return;
        }
        let Some(compact) = compact_artwork_url(Some(raw_url)) else {
            self.desired_ambient_compact = None;
            return;
        };
        let url = compact.into_owned();
        self.desired_ambient_compact = Some(url.clone());
        if self.inflight.contains(&url) || self.is_in_failed_cooldown(&url) {
            return;
        }
        self.inflight.insert(url.clone());
        self.spawn_fetch(ctx.clone(), url, self.thumb_size_px, false, true);
    }

    fn spawn_fetch(&self, ctx: Context, url: String, size_px: u32, is_hero: bool, priority: bool) {
        let tx = self.tx.clone();
        let http = self.http.clone();
        let sem = if is_hero || priority {
            self.hero_sem.clone()
        } else {
            self.sem.clone()
        };
        let hidden = self.window_hidden.clone();
        let mode_atomic = self.mode_atomic.clone();
        let fetch_gen = self.fetch_gen.clone();
        let expected_gen = fetch_gen.load(Ordering::Acquire);
        let hero_gen = self.hero_gen.clone();
        let expected_hero_gen = hero_gen.load(Ordering::Acquire);

        self.rt.spawn(async move {
            let is_stale = || {
                (is_hero && hero_gen.load(Ordering::Acquire) != expected_hero_gen)
                    || (!is_hero && fetch_gen.load(Ordering::Acquire) != expected_gen)
                    || hidden.load(Ordering::Acquire)
                    || !mode_allows_fetch(mode_atomic.load(Ordering::Acquire), is_hero)
            };
            let send_cancelled = |url: String| {
                let _ = tx.send(LoadedArtwork {
                    url,
                    is_hero,
                    hero_gen: expected_hero_gen,
                    cancelled: true,
                    image: None,
                    accent: None,
                    palette: None,
                    ambient_64: None,
                });
            };
            if is_stale() {
                send_cancelled(url);
                return;
            }
            let Ok(_permit) = sem.acquire().await else {
                let _ = tx.send(LoadedArtwork {
                    url,
                    is_hero,
                    hero_gen: expected_hero_gen,
                    cancelled: false,
                    image: None,
                    accent: None,
                    palette: None,
                    ambient_64: None,
                });
                return;
            };
            if is_stale() {
                send_cancelled(url);
                return;
            }

            let candidates = artwork_fallback_candidates(&url, is_hero);
            let mut decoded = None;
            for candidate in candidates {
                if is_stale() {
                    send_cancelled(url);
                    return;
                }
                let Ok(mut resp) = http.get(&candidate).send().await else {
                    continue;
                };
                if !resp.status().is_success() {
                    continue;
                }
                if resp
                    .content_length()
                    .is_some_and(|len| len > MAX_ARTWORK_BYTES as u64)
                {
                    continue;
                }
                if is_stale() {
                    send_cancelled(url);
                    return;
                }
                let initial_cap = resp
                    .content_length()
                    .map(|len| (len as usize).min(256 * 1024))
                    .unwrap_or(16 * 1024);
                let mut bytes = Vec::with_capacity(initial_cap);
                let mut read_ok = true;
                loop {
                    match resp.chunk().await {
                        Ok(Some(chunk)) => {
                            if is_stale() {
                                send_cancelled(url);
                                return;
                            }
                            if bytes.len().saturating_add(chunk.len()) > MAX_ARTWORK_BYTES {
                                read_ok = false;
                                break;
                            }
                            bytes.extend_from_slice(&chunk);
                        }
                        Ok(None) => break,
                        Err(_) => {
                            read_ok = false;
                            break;
                        }
                    }
                }
                if !read_ok || bytes.is_empty() {
                    continue;
                }
                if is_stale() {
                    send_cancelled(url);
                    return;
                }
                let maybe = tokio::task::spawn_blocking(move || {
                    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
                        .with_guessed_format()
                        .ok()?;
                    let mut limits = image::Limits::default();
                    limits.max_image_width = Some(4096);
                    limits.max_image_height = Some(4096);
                    limits.max_alloc = Some(64 * 1024 * 1024);
                    reader.limits(limits);
                    let dyn_img = reader.decode().ok()?;
                    drop(bytes);
                    let resized = if dyn_img.width() == size_px && dyn_img.height() == size_px {
                        dyn_img.into_rgba8()
                    } else {
                        let scaled = dyn_img.resize_to_fill(size_px, size_px, FilterType::Triangle);
                        drop(dyn_img);
                        scaled.into_rgba8()
                    };
                    let size = [resized.width() as usize, resized.height() as usize];
                    let color = ColorImage::from_rgba_unmultiplied(size, resized.as_raw());
                    drop(resized);
                    let accent = extract_accent_color(&color);
                    let palette = extract_artwork_palette(&color);
                    let ambient_64 = if is_hero || priority {
                        Some(Arc::new(build_ambient_cover_64(&color)))
                    } else {
                        None
                    };
                    Some((color, accent, palette, ambient_64))
                })
                .await
                .ok()
                .flatten();
                if maybe.is_some() {
                    decoded = maybe;
                    break;
                }
            }
            if is_stale() {
                send_cancelled(url);
                return;
            }
            let (image, accent, palette, ambient_64) = match decoded {
                Some((img, acc, pal, amb)) => (Some(img), acc, Some(pal), amb),
                None => (None, None, None, None),
            };
            let _ = tx.send(LoadedArtwork {
                url,
                is_hero,
                hero_gen: expected_hero_gen,
                cancelled: false,
                image,
                accent,
                palette,
                ambient_64,
            });
            if !hidden.load(Ordering::Acquire) {
                ctx.request_repaint();
            }
        });
    }

    /// Injects a synthetic high-resolution demo cover directly into the GPU cache for
    /// offline screenshot verification (`--features demo-capture` only; never in release `.exe`).
    #[cfg(feature = "demo-capture")]
    pub fn insert_demo_cover(
        &mut self,
        ctx: &Context,
        raw_url: &str,
        color_img: ColorImage,
        hero_img: Option<ColorImage>,
        palette: ArtworkPalette,
        accent: Color32,
    ) {
        if let Some(compact) = compact_artwork_url(Some(raw_url)) {
            let compact = compact.into_owned();
            let handle = ctx.load_texture(&compact, color_img, TextureOptions::LINEAR);
            self.textures.put(
                compact.clone(),
                CachedThumb {
                    handle,
                    last_seen_frame: self.frame_seq,
                    loaded_at: Instant::now() - Duration::from_secs(1),
                },
            );
            self.accents.put(compact.clone(), accent);
            self.palettes.put(compact, palette);
        }
        if let Some(hero) = hero_img {
            let hero_url = hero_artwork_url(raw_url);
            let amb = Arc::new(build_ambient_cover_64(&hero));
            let handle = ctx.load_texture(format!("hero:{hero_url}"), hero, TextureOptions::LINEAR);
            self.hero = Some((hero_url.clone(), handle));
            self.active_ambient = Some((hero_url.clone(), amb));
            self.accents.put(hero_url.clone(), accent);
            self.palettes.put(hero_url, palette);
        }
    }
}

fn hero_artwork_url(raw: &str) -> String {
    let trimmed = normalize_artwork_scheme(raw.trim());
    for pat in [
        "-large.",
        "-t200x200.",
        "-t300x300.",
        "-badge.",
        "-small.",
        "-tiny.",
    ] {
        if trimmed.contains(pat) {
            return trimmed.replace(pat, "-t500x500.");
        }
    }
    trimmed
}

fn normalize_artwork_scheme(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        raw.to_string()
    }
}

/// Builds deduplicated fallback URL candidates when SoundCloud CDN lacks a rewritten
/// size variant (e.g. older avatars/tracks returning 404 for `-t200x200.` or `-t500x500.`).
fn artwork_fallback_candidates(url: &str, is_hero: bool) -> Vec<String> {
    let primary = normalize_artwork_scheme(url.trim());
    let mut out = Vec::with_capacity(4);
    if !primary.is_empty() {
        out.push(primary.clone());
    }
    const VARIANTS: &[&str] = &[
        "-t200x200.",
        "-t500x500.",
        "-t300x300.",
        "-large.",
        "-crop.",
        "-original.",
    ];
    let fallbacks: &[&str] = if is_hero {
        &["-t300x300.", "-large.", "-t200x200."]
    } else {
        &["-large.", "-t300x300.", "-t500x500."]
    };
    if let Some(matched) = VARIANTS.iter().copied().find(|pat| primary.contains(pat)) {
        for &target in fallbacks {
            if target != matched {
                let cand = primary.replace(matched, target);
                if !out.contains(&cand) {
                    out.push(cand);
                }
            }
        }
    }
    out
}

#[cfg(test)]
pub fn decode_and_resize_rgba(bytes: &[u8]) -> Option<ColorImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let resized = img
        .resize_to_fill(THUMB_SIZE_LIST_PX, THUMB_SIZE_LIST_PX, FilterType::Triangle)
        .to_rgba8();
    let size = [resized.width() as usize, resized.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, resized.as_raw()))
}

/// Extracts 3 harmonious colors from a cover via 12-sector Hue-Buckets while preserving
/// strict neutral greyscale tones on B&W and dark covers (`is_neutral == true`).
pub fn extract_artwork_palette(img: &ColorImage) -> ArtworkPalette {
    ambient_color::extract_artwork_palette_hue_bucket(img)
}

/// Extracts a vibrant, dark-mode-readable ambient accent color from a decoded cover image.
pub fn extract_accent_color(img: &ColorImage) -> Option<Color32> {
    if img.pixels.is_empty() {
        return None;
    }
    let step = (img.pixels.len() / 1024).max(1);
    let mut sum_r = 0.0f32;
    let mut sum_g = 0.0f32;
    let mut sum_b = 0.0f32;
    let mut weight_total = 0.0f32;

    for px in img.pixels.iter().step_by(step) {
        if px.a() < 128 {
            continue;
        }
        let r = px.r() as f32 / 255.0;
        let g = px.g() as f32 / 255.0;
        let b = px.b() as f32 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let chroma = max - min;
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

        if !(0.08..=0.92).contains(&luma) || chroma < 0.14 {
            continue;
        }
        let sat = chroma / max.max(0.001);
        let mid_luma = 1.0 - (luma - 0.52).abs() * 1.6;
        let w = sat * sat * mid_luma.max(0.15);
        sum_r += r * w;
        sum_g += g * w;
        sum_b += b * w;
        weight_total += w;
    }

    if weight_total < 0.5 {
        return None;
    }

    let mut r = sum_r / weight_total;
    let mut g = sum_g / weight_total;
    let mut b = sum_b / weight_total;

    let max_c = r.max(g).max(b);
    if max_c > 0.01 && max_c < 0.72 {
        let boost = 0.78 / max_c;
        r = (r * boost).min(1.0);
        g = (g * boost).min(1.0);
        b = (b * boost).min(1.0);
    }

    Some(Color32::from_rgb(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn decode_and_resize_produces_96x96_rgba_image() {
        let src: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(300, 300, Rgba([255, 85, 0, 255]));
        let mut encoded = std::io::Cursor::new(Vec::new());
        src.write_to(&mut encoded, image::ImageFormat::Png).unwrap();

        let color = decode_and_resize_rgba(encoded.get_ref()).expect("must decode PNG");
        assert_eq!(color.size, [96, 96]);
        assert_eq!(color.pixels.len(), 96 * 96);
    }

    #[test]
    fn extract_accent_picks_vibrant_color() {
        let img = ColorImage::new([32, 32], vec![Color32::from_rgb(48, 130, 246); 32 * 32]);
        let accent = extract_accent_color(&img).expect("vibrant blue cover yields accent");
        assert!(accent.b() > accent.r() && accent.b() >= 180);

        let gray = ColorImage::new([32, 32], vec![Color32::from_rgb(40, 40, 40); 32 * 32]);
        assert!(extract_accent_color(&gray).is_none());
    }

    #[test]
    fn extract_palette_finds_three_distinct_colors_and_lifts_dark_covers() {
        let mut pixels = Vec::with_capacity(48 * 48);
        for y in 0..48 {
            for _x in 0..48 {
                if y < 20 {
                    pixels.push(Color32::from_rgb(255, 85, 16));
                } else if y < 36 {
                    pixels.push(Color32::from_rgb(56, 189, 248));
                } else {
                    pixels.push(Color32::from_rgb(168, 85, 247));
                }
            }
        }
        let img = ColorImage::new([48, 48], pixels);
        let pal = extract_artwork_palette(&img);
        assert_ne!(pal.dominant, pal.secondary);
        assert_ne!(pal.dominant, pal.tertiary);
        assert_ne!(pal.secondary, pal.tertiary);

        let near_black = ColorImage::new([24, 24], vec![Color32::from_rgb(4, 4, 6); 24 * 24]);
        let neutral = extract_artwork_palette(&near_black);
        assert_eq!(neutral, ArtworkPalette::neutral_dark());
        assert!(neutral.is_neutral);
    }

    #[test]
    fn lru_eviction_caps_entries_strictly() {
        let mut cache: lru::LruCache<String, usize> =
            lru::LruCache::new(NonZeroUsize::new(ARTWORK_LRU_CAPACITY).unwrap());
        for i in 0..64 {
            cache.put(format!("url-{i}"), i);
        }
        assert_eq!(cache.len(), ARTWORK_LRU_CAPACITY);
        assert!(cache.get("url-0").is_none());
        assert!(cache.get("url-63").is_some());
    }

    #[test]
    fn artwork_mode_off_and_now_playing_skip_list_requests() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = ArtworkCache::new(rt.handle().clone(), http, hidden);
        let ctx = Context::default();

        cache.set_mode(ArtworkMode::NowPlayingOnly);
        assert_eq!(cache.mode(), ArtworkMode::NowPlayingOnly);
        assert!(cache
            .get_or_request(&ctx, "https://i1.sndcdn.com/artworks-abc-large.jpg")
            .is_none());
        assert!(cache.inflight.is_empty());

        cache.set_mode(ArtworkMode::Off);
        assert_eq!(cache.mode(), ArtworkMode::Off);
        assert!(cache
            .get_or_request_active_thumb(&ctx, "https://i1.sndcdn.com/artworks-abc-large.jpg")
            .is_none());
        assert!(cache.hero_inflight.is_none());
    }

    #[test]
    fn set_mode_off_and_release_gpu_textures_drain_channel_and_clear_failed() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = ArtworkCache::new(rt.handle().clone(), http, hidden);

        cache
            .failed
            .insert("https://example.com/bad.jpg".to_string(), Instant::now());
        cache
            .inflight
            .insert("https://example.com/in.jpg".to_string());
        cache.hero_inflight = Some("https://example.com/hero.jpg".to_string());
        let _ = cache.tx.send(LoadedArtwork {
            url: "https://example.com/queued.jpg".to_string(),
            is_hero: false,
            hero_gen: 0,
            cancelled: false,
            image: Some(ColorImage::new([4, 4], vec![Color32::RED; 16])),
            accent: Some(Color32::RED),
            palette: None,
            ambient_64: None,
        });

        let gen_before = cache.fetch_gen.load(Ordering::Acquire);
        cache.release_gpu_textures();
        assert!(cache.fetch_gen.load(Ordering::Acquire) > gen_before);
        assert!(cache.inflight.is_empty());
        assert!(cache.hero_inflight.is_none());
        assert!(cache.active_ambient.is_none());
        assert!(cache.failed.is_empty());
        assert!(cache.rx.is_empty());

        let _ = cache.tx.send(LoadedArtwork {
            url: "https://example.com/queued2.jpg".to_string(),
            is_hero: true,
            hero_gen: 0,
            cancelled: false,
            image: Some(ColorImage::new([4, 4], vec![Color32::BLUE; 16])),
            accent: None,
            palette: None,
            ambient_64: None,
        });
        cache.set_mode(ArtworkMode::Off);
        assert!(cache.rx.is_empty());
        assert!(cache.failed.is_empty());
        assert_eq!(
            cache.mode_atomic.load(Ordering::Acquire),
            ArtworkMode::Off.as_u8()
        );
    }

    #[test]
    fn artwork_fallback_candidates_cover_large_and_upgrade_http() {
        let thumb =
            artwork_fallback_candidates("http://i1.sndcdn.com/artworks-123-t200x200.jpg", false);
        assert_eq!(thumb[0], "https://i1.sndcdn.com/artworks-123-t200x200.jpg");
        assert!(thumb.contains(&"https://i1.sndcdn.com/artworks-123-large.jpg".to_string()));
        assert!(thumb.contains(&"https://i1.sndcdn.com/artworks-123-t500x500.jpg".to_string()));

        let hero =
            artwork_fallback_candidates("https://i1.sndcdn.com/artworks-123-t500x500.jpg", true);
        assert_eq!(hero[0], "https://i1.sndcdn.com/artworks-123-t500x500.jpg");
        assert!(hero.contains(&"https://i1.sndcdn.com/artworks-123-large.jpg".to_string()));
    }

    #[test]
    fn priority_hero_lane_is_isolated_from_saturated_list_thumbnail_semaphore() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = ArtworkCache::new(rt.handle().clone(), http, hidden.clone());
        let ctx = Context::default();

        // Saturate all bulk thumbnail permits as if 18 list rows were queued on restore.
        let _held: Vec<_> = (0..MAX_CONCURRENT_DOWNLOADS)
            .map(|_| cache.sem.clone().try_acquire_owned().expect("bulk permit"))
            .collect();
        assert_eq!(cache.sem.available_permits(), 0);
        // Priority hero/active-track lane still has full capacity immediately.
        assert!(cache.hero_sem.available_permits() >= 1);

        // Hidden window must never pre-warm artwork (0 background tray RAM/network).
        hidden.store(true, Ordering::Release);
        cache.prefetch_active_on_restore(
            &ctx,
            "https://i1.sndcdn.com/artworks-999-large.jpg",
            true,
        );
        assert!(cache.hero_inflight.is_none());
        assert!(cache.inflight.is_empty());
    }

    #[test]
    fn offscreen_eviction_keeps_active_and_buffer_and_size_switch_clears_thumbs() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = ArtworkCache::new(rt.handle().clone(), http, hidden);
        let ctx = Context::default();

        let mk = |name: &str| {
            ctx.load_texture(
                name,
                ColorImage::new([4, 4], vec![Color32::WHITE; 16]),
                TextureOptions::LINEAR,
            )
        };

        let active_raw = "https://i1.sndcdn.com/artworks-active-large.jpg";
        let active_key = compact_artwork_url(Some(active_raw)).unwrap().into_owned();
        let visible_key = "https://i1.sndcdn.com/artworks-vis-t200x200.jpg".to_string();
        let offscreen_key = "https://i1.sndcdn.com/artworks-old-t200x200.jpg".to_string();

        cache.begin_frame(); // frame 1
        cache.textures.put(
            active_key.clone(),
            CachedThumb {
                handle: mk("active"),
                last_seen_frame: 1,
                loaded_at: Instant::now(),
            },
        );
        cache.textures.put(
            offscreen_key.clone(),
            CachedThumb {
                handle: mk("old"),
                last_seen_frame: 1,
                loaded_at: Instant::now(),
            },
        );

        for _ in 0..8 {
            cache.begin_frame();
        }
        cache.textures.put(
            visible_key.clone(),
            CachedThumb {
                handle: mk("vis"),
                last_seen_frame: cache.frame_seq,
                loaded_at: Instant::now(),
            },
        );

        cache.evict_offscreen(Some(active_raw));
        assert!(
            cache.textures.contains(&active_key),
            "active track cover must stay"
        );
        assert!(
            cache.textures.contains(&visible_key),
            "visible/buffer cover must stay"
        );
        assert!(
            !cache.textures.contains(&offscreen_key),
            "offscreen stale cover must evict"
        );

        cache.set_thumb_size_px(THUMB_SIZE_GRID_PX);
        assert_eq!(cache.thumb_size_px, THUMB_SIZE_GRID_PX);
        assert!(
            cache.textures.is_empty(),
            "switching 96->128 clears old sized thumbs"
        );
    }

    #[test]
    fn evict_all_except_active_drops_all_hidden_thumbs_even_without_frame_advances() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut cache = ArtworkCache::new(
            rt.handle().clone(),
            reqwest::Client::new(),
            Arc::new(AtomicBool::new(false)),
        );
        let ctx = egui::Context::default();
        let mk = |name: &str| {
            ctx.load_texture(
                name,
                ColorImage::filled([2, 2], Color32::WHITE),
                TextureOptions::LINEAR,
            )
        };

        let active_raw = "https://i1.sndcdn.com/artworks-active-large.jpg";
        let active_key = compact_artwork_url(Some(active_raw)).unwrap().into_owned();
        let hidden_a = "https://i1.sndcdn.com/artworks-a-t200x200.jpg".to_string();
        let hidden_b = "https://i1.sndcdn.com/artworks-b-t200x200.jpg".to_string();

        cache.begin_frame();
        for (key, name) in [
            (active_key.clone(), "active"),
            (hidden_a.clone(), "a"),
            (hidden_b.clone(), "b"),
        ] {
            cache.textures.put(
                key,
                CachedThumb {
                    handle: mk(name),
                    last_seen_frame: cache.frame_seq,
                    loaded_at: Instant::now(),
                },
            );
        }
        cache.hero = Some((active_key.clone(), mk("hero")));

        // Without advancing frame_seq (paused/idle), evict_offscreen keeps all thumbs.
        cache.evict_offscreen(Some(active_raw));
        assert_eq!(cache.textures.len(), 3);
        assert!(cache.has_non_active_thumbs(Some(active_raw)));

        // After the 28s hidden-list debounce, evict_all_except_active drops all non-active
        // thumbs immediately while preserving the active thumb & hero cover.
        let evicted = cache.evict_all_except_active(Some(active_raw));
        assert_eq!(evicted, 2);
        assert!(!cache.has_non_active_thumbs(Some(active_raw)));
        assert!(cache.textures.contains(&active_key));
        assert!(!cache.textures.contains(&hidden_a));
        assert!(!cache.textures.contains(&hidden_b));
        assert!(cache.hero.is_some());

        // Closing Now Playing drops the 320x320 hero texture while keeping the tiny 16 KB
        // active_ambient cover alive for Library's unified Kawarp backdrop; hiding to Tray
        // (`release_gpu_textures`) releases active_ambient cleanly to 0 B.
        cache.active_ambient = Some((
            active_key.clone(),
            Arc::new(build_studio_mesh_64(ArtworkPalette::idle())),
        ));
        assert!(cache.release_hero());
        assert!(cache.hero.is_none());
        assert!(cache.active_ambient.is_some());
        assert!(!cache.release_hero());
        cache.release_gpu_textures();
        assert!(cache.active_ambient.is_none());
    }

    #[test]
    fn ensure_active_ambient_respects_now_playing_only_cooldown_and_stable_key() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = ArtworkCache::new(rt.handle().clone(), reqwest::Client::new(), hidden);
        let ctx = Context::default();
        let raw = "https://i1.sndcdn.com/artworks-abc123-large.jpg";
        let hero = hero_artwork_url(raw);
        let compact = compact_artwork_url(Some(raw)).unwrap().into_owned();

        // In NowPlayingOnly mode when hero recently failed, ensure_active_ambient must never
        // enqueue a non-hero compact fetch (which would cancel & loop every frame).
        cache.set_mode(ArtworkMode::NowPlayingOnly);
        cache.record_failed(hero.clone());
        cache.ensure_active_ambient(&ctx, raw);
        assert!(cache.inflight.is_empty());
        assert!(cache.hero_inflight.is_none());

        // Stable canonical key: compact -> hero upgrade for the same track keeps identical key.
        let cov = Arc::new(build_studio_mesh_64(ArtworkPalette::idle()));
        cache.active_ambient = Some((compact.clone(), cov.clone()));
        let key_from_compact = cache.ambient_cover_for(Some(raw)).unwrap().0;
        cache.active_ambient = Some((hero, cov.clone()));
        let key_from_hero = cache.ambient_cover_for(Some(raw)).unwrap().0;
        assert_eq!(key_from_compact, raw);
        assert_eq!(key_from_compact, key_from_hero);

        // Switching A -> B (in-flight) -> A clears desired_ambient_compact so B's late
        // completion cannot overwrite A's resident cover.
        cache.set_mode(ArtworkMode::Full);
        cache.active_ambient = Some((compact, cov.clone()));
        let other_compact = compact_artwork_url(Some(
            "https://i1.sndcdn.com/artworks-other999-large.jpg",
        ))
        .unwrap()
        .into_owned();
        cache.desired_ambient_compact = Some(other_compact.clone());
        cache.ensure_active_ambient(&ctx, raw);
        assert!(cache.desired_ambient_compact.is_none());
        let _ = cache.tx.send(LoadedArtwork {
            url: other_compact,
            is_hero: false,
            hero_gen: 0,
            cancelled: false,
            image: Some(ColorImage::new([2, 2], vec![Color32::WHITE; 4])),
            accent: None,
            palette: None,
            ambient_64: Some(cov),
        });
        let _ = cache.drain_ready(&ctx);
        assert_eq!(cache.ambient_cover_for(Some(raw)).unwrap().0, raw);
    }

    #[test]
    fn idle_viewport_eviction_drops_stale_offscreen_thumbs_without_evicting_visible_ones() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let hidden = Arc::new(AtomicBool::new(false));
        let mut cache = ArtworkCache::new(rt.handle().clone(), reqwest::Client::new(), hidden);
        let ctx = Context::default();

        let active_raw = "https://i1.sndcdn.com/artworks-active-large.jpg";
        let visible_raw = "https://i1.sndcdn.com/artworks-visible-large.jpg";
        let scrolled_raw = "https://i1.sndcdn.com/artworks-scrolled-large.jpg";
        let active_key = compact_artwork_url(Some(active_raw)).unwrap().into_owned();
        let visible_key = compact_artwork_url(Some(visible_raw)).unwrap().into_owned();
        let scrolled_key = compact_artwork_url(Some(scrolled_raw)).unwrap().into_owned();
        let mk = |name: &str| {
            ctx.load_texture(
                name,
                ColorImage::new([2, 2], vec![Color32::WHITE; 4]),
                TextureOptions::LINEAR,
            )
        };

        cache.begin_frame(); // frame 1: scrolled row was seen
        for (k, name) in [
            (&active_key, "a"),
            (&visible_key, "v"),
            (&scrolled_key, "s"),
        ] {
            cache.textures.push(
                k.clone(),
                CachedThumb {
                    handle: mk(name),
                    last_seen_frame: 1,
                    loaded_at: Instant::now(),
                },
            );
        }

        // Frame 2 (user stopped scrolling on 0 Hz Library): only visible_key painted on frame 2.
        cache.begin_frame();
        cache.textures.get_mut(&visible_key).unwrap().last_seen_frame = 2;
        assert!(cache.has_stale_offscreen_thumbs(Some(active_raw)));

        // Normal 6-frame grace keeps scrolled_key during scrolling; idle settle evicts it
        // immediately while preserving both active_key and visible_key (0 flicker).
        cache.evict_offscreen(Some(active_raw));
        assert!(cache.textures.contains(&scrolled_key));

        let evicted = cache.evict_unseen_this_frame(Some(active_raw));
        assert_eq!(evicted, 1);
        assert!(!cache.textures.contains(&scrolled_key));
        assert!(cache.textures.contains(&visible_key));
        assert!(cache.textures.contains(&active_key));
        assert!(!cache.has_stale_offscreen_thumbs(Some(active_raw)));
    }
}
