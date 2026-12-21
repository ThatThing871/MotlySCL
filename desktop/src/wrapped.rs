// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Local-only Motly Wrapped / Listening Receipt generator and PNG card exporter.
//!
//! Privacy & RAM guardrails:
//! - Stores listening counts strictly locally in `<cfg_dir>/listening_stats.json`
//!   via `write_atomic_private` (0o600 on Unix), capped at [`MAX_WRAPPED_TRACKS`].
//! - Reads and writes on demand so **0 bytes** stay resident in `MotlyApp` heap memory
//!   while minimized to the system tray.
//! - Renders a shareable `1080x1350` PNG card purely in Rust using the existing `image`
//!   and `unicode-normalization` crates (zero new dependencies, zero network calls).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::config::write_atomic_private_opts;
use crate::models::Track;

static WRAPPED_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn wrapped_io_lock() -> &'static Mutex<()> {
    WRAPPED_IO_LOCK.get_or_init(|| Mutex::new(()))
}

pub const MAX_WRAPPED_TRACKS: usize = 250;
pub const CARD_WIDTH: u32 = 1080;
pub const CARD_HEIGHT: u32 = 1350;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WrappedTrackEntry {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub play_count: u64,
    pub last_played_epoch_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WrappedStats {
    #[serde(default)]
    pub entries: Vec<WrappedTrackEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedTrackRank {
    pub title: String,
    pub artist: String,
    pub plays: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedArtistRank {
    pub artist: String,
    pub plays: u64,
    pub minutes: u64,
}

#[derive(Debug, Clone)]
pub struct WrappedSummary {
    pub listener_label: String,
    pub total_plays: u64,
    pub total_minutes: u64,
    pub unique_artists: usize,
    pub top_tracks: Vec<WrappedTrackRank>,
    pub top_artists: Vec<WrappedArtistRank>,
}

pub fn wrapped_stats_path(cfg_path: &Path) -> PathBuf {
    cfg_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("listening_stats.json")
}

fn load_wrapped_stats_unlocked(cfg_path: &Path) -> Result<WrappedStats, String> {
    let path = wrapped_stats_path(cfg_path);
    let raw = match crate::config::read_file_to_string_bounded(
        &path,
        crate::config::MAX_SMALL_JSON_BYTES,
    ) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(WrappedStats::default()),
        Err(e) => return Err(format!("Failed to read {}: {e}", path.display())),
    };
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut stats = serde_json::from_str::<WrappedStats>(raw)
        .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?;
    enforce_stats_cap(&mut stats);
    Ok(stats)
}

pub fn load_wrapped_stats(cfg_path: &Path) -> WrappedStats {
    let _guard = wrapped_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    load_wrapped_stats_unlocked(cfg_path).unwrap_or_default()
}

fn save_wrapped_stats_unlocked(cfg_path: &Path, stats: &WrappedStats) -> Result<(), String> {
    let path = wrapped_stats_path(cfg_path);
    let bytes = serde_json::to_vec(stats)
        .map_err(|e| format!("Failed to serialize listening stats: {e}"))?;
    // Skip forced fsync on non-critical play counts to keep the blocking pool responsive.
    write_atomic_private_opts(&path, &bytes, false, false)
}

#[cfg(test)]
pub fn save_wrapped_stats(cfg_path: &Path, stats: &WrappedStats) -> Result<(), String> {
    let _guard = wrapped_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    save_wrapped_stats_unlocked(cfg_path, stats)
}

/// Deletes `<cfg_dir>/listening_stats.json` cleanly when the user clears listening history.
pub fn clear_wrapped_stats(cfg_path: &Path) {
    let _guard = wrapped_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = wrapped_stats_path(cfg_path);
    let _ = fs::remove_file(path);
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn enforce_stats_cap(stats: &mut WrappedStats) {
    if stats.entries.len() <= MAX_WRAPPED_TRACKS {
        return;
    }
    stats.entries.sort_by(|a, b| {
        b.play_count
            .cmp(&a.play_count)
            .then_with(|| b.last_played_epoch_secs.cmp(&a.last_played_epoch_secs))
    });
    stats.entries.truncate(MAX_WRAPPED_TRACKS);
    stats.entries.shrink_to_fit();
}

/// Records one play into `stats`, enforcing [`MAX_WRAPPED_TRACKS`].
pub fn record_play_entry(stats: &mut WrappedStats, track: &Track, now_secs: u64) {
    if track.id == 0 {
        return;
    }
    if let Some(existing) = stats.entries.iter_mut().find(|e| e.id == track.id) {
        existing.play_count = existing.play_count.saturating_add(1);
        existing.last_played_epoch_secs = now_secs;
        if !track.title.trim().is_empty() {
            existing.title = track.title.clone();
        }
        if !track.artist.trim().is_empty() {
            existing.artist = track.artist.clone();
        }
        if track.duration_ms > 0 {
            existing.duration_ms = track.duration_ms;
        }
    } else {
        stats.entries.push(WrappedTrackEntry {
            id: track.id,
            title: track.title.clone(),
            artist: track.artist.clone(),
            duration_ms: track.duration_ms,
            play_count: 1,
            last_played_epoch_secs: now_secs,
        });
        enforce_stats_cap(stats);
    }
}

/// Serialized read-modify-write for `listening_stats.json` (0 resident RAM, race-free).
/// Skips overwriting if an existing file cannot be read/parsed so transient I/O errors never wipe stats.
#[cfg_attr(not(test), allow(dead_code))]
pub fn record_play_on_disk(cfg_path: &Path, track: &Track) {
    let _guard = wrapped_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut stats) = load_wrapped_stats_unlocked(cfg_path) else {
        return;
    };
    record_play_entry(&mut stats, track, now_epoch_secs());
    let _ = save_wrapped_stats_unlocked(cfg_path, &stats);
}

/// Epoch-guarded variant of [`record_play_on_disk`]: aborts without touching disk if a
/// Factory Reset bumped `epoch` while this task was queued on the blocking pool.
pub fn record_play_on_disk_guarded(
    cfg_path: &Path,
    track: &Track,
    epoch: &AtomicU64,
    expected_epoch: u64,
) {
    let _guard = wrapped_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    if epoch.load(Ordering::Acquire) != expected_epoch {
        return;
    }
    let Ok(mut stats) = load_wrapped_stats_unlocked(cfg_path) else {
        return;
    };
    record_play_entry(&mut stats, track, now_epoch_secs());
    let _ = save_wrapped_stats_unlocked(cfg_path, &stats);
}

/// Acquires `wrapped_io_lock()` to wait for any active `listening_stats.json` writer to finish,
/// then advances `epoch` so every queued pre-reset writer drops without recreating the file.
pub fn quiesce_and_drain_wrapped_writes(epoch: &AtomicU64) {
    let _guard = wrapped_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    epoch.fetch_add(1, Ordering::SeqCst);
}

/// Builds a [`WrappedSummary`] from persisted stats, falling back to `recent_history`
/// when no local plays have been recorded yet.
pub fn summarize_wrapped(
    stats: &WrappedStats,
    recent_history: &[Track],
    username: Option<&str>,
) -> WrappedSummary {
    let entries: Vec<WrappedTrackEntry> = if !stats.entries.is_empty() {
        stats.entries.clone()
    } else {
        recent_history
            .iter()
            .enumerate()
            .map(|(i, t)| WrappedTrackEntry {
                id: t.id,
                title: t.title.clone(),
                artist: t.artist.clone(),
                duration_ms: t.duration_ms,
                play_count: 1,
                last_played_epoch_secs: (recent_history.len().saturating_sub(i)) as u64,
            })
            .collect()
    };

    let mut total_plays = 0u64;
    let mut total_ms = 0u64;
    let mut artist_map: HashMap<String, (String, u64, u64)> = HashMap::new();

    for e in &entries {
        total_plays = total_plays.saturating_add(e.play_count);
        let dur = if e.duration_ms > 0 {
            e.duration_ms
        } else {
            180_000
        };
        total_ms = total_ms.saturating_add(dur.saturating_mul(e.play_count));
        let key = e.artist.trim().to_ascii_lowercase();
        if !key.is_empty() {
            let slot = artist_map
                .entry(key)
                .or_insert_with(|| (e.artist.trim().to_string(), 0, 0));
            slot.1 = slot.1.saturating_add(e.play_count);
            slot.2 = slot.2.saturating_add(dur.saturating_mul(e.play_count));
        }
    }

    let mut ranked_tracks = entries;
    ranked_tracks.sort_by(|a, b| {
        b.play_count
            .cmp(&a.play_count)
            .then_with(|| b.last_played_epoch_secs.cmp(&a.last_played_epoch_secs))
    });
    let top_tracks = ranked_tracks
        .into_iter()
        .take(5)
        .map(|e| WrappedTrackRank {
            title: e.title,
            artist: e.artist,
            plays: e.play_count,
        })
        .collect();

    let unique_artists = artist_map.len();
    let mut ranked_artists: Vec<WrappedArtistRank> = artist_map
        .into_values()
        .map(|(artist, plays, ms)| WrappedArtistRank {
            artist,
            plays,
            minutes: (ms / 60_000).max(1),
        })
        .collect();
    ranked_artists.sort_by(|a, b| {
        b.plays
            .cmp(&a.plays)
            .then_with(|| b.minutes.cmp(&a.minutes))
            .then_with(|| a.artist.cmp(&b.artist))
    });
    ranked_artists.truncate(5);

    let listener_label = username
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("@{s}"))
        .unwrap_or_else(|| "LOCAL LISTENER".to_string());

    WrappedSummary {
        listener_label,
        total_plays,
        total_minutes: total_ms / 60_000,
        unique_artists,
        top_tracks,
        top_artists: ranked_artists,
    }
}

/// Folds Latin/Vietnamese diacritics and punctuation into clean printable ASCII uppercase
/// for our built-in bitmap font renderer (zero external font dependencies).
pub fn fold_to_card_ascii_or(input: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.nfd() {
        match ch {
            'Đ' | 'đ' => out.push('D'),
            '–' | '—' | '−' => out.push('-'),
            '’' | '‘' => out.push('\''),
            '“' | '”' => out.push('"'),
            '·' | '•' => out.push('*'),
            '×' => out.push('X'),
            c if c.is_ascii_graphic() || c == ' ' => out.push(c.to_ascii_uppercase()),
            _ => {}
        }
    }
    let collapsed: String = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let has_alnum = collapsed.bytes().any(|b| b.is_ascii_alphanumeric());
    if collapsed.is_empty() || !has_alnum {
        fallback.to_string()
    } else {
        collapsed
    }
}

#[cfg(test)]
pub fn fold_to_card_ascii(input: &str) -> String {
    fold_to_card_ascii_or(input, "TRACK")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return chars.into_iter().take(max_chars).collect();
    }
    let mut s: String = chars.into_iter().take(max_chars - 3).collect();
    s.push_str("...");
    s
}

/// Renders a crisp `1080x1350` Motly Wrapped / Listening Receipt PNG card in pure Rust.
pub fn render_wrapped_png(summary: &WrappedSummary) -> Result<Vec<u8>, String> {
    let mut img = RgbaImage::from_pixel(CARD_WIDTH, CARD_HEIGHT, Rgba([9, 9, 11, 255]));

    // Subtle SoundCloud ember radial glow in the top-right corner
    let glow_cx = CARD_WIDTH as f32 * 0.88;
    let glow_cy = CARD_HEIGHT as f32 * 0.08;
    let glow_r = 680.0_f32;
    for y in 0..760u32 {
        for x in 240..CARD_WIDTH {
            let dx = x as f32 - glow_cx;
            let dy = y as f32 - glow_cy;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist < glow_r {
                let t = (1.0 - dist / glow_r).powi(2) * 0.24;
                blend_pixel(&mut img, x, y, Rgba([255, 85, 0, (t * 255.0) as u8]));
            }
        }
    }

    let orange = Rgba([255, 85, 0, 255]);
    let white = Rgba([255, 255, 255, 255]);
    let muted = Rgba([161, 161, 170, 255]);
    let dim = Rgba([113, 113, 122, 255]);
    let card_bg = Rgba([18, 18, 22, 240]);
    let card_border = Rgba([42, 42, 48, 255]);
    let track_bg = Rgba([28, 28, 34, 255]);

    // Header brand badge (5-bar waveform mark)
    fill_rounded_rect(&mut img, 64, 58, 56, 56, 14, Rgba([24, 24, 29, 255]));
    stroke_rounded_rect(&mut img, 64, 58, 56, 56, 14, card_border);
    let bar_heights = [14u32, 28, 38, 24, 16];
    for (i, &bh) in bar_heights.iter().enumerate() {
        let bx = 74 + (i as u32) * 8;
        let by = 58 + (56 - bh) / 2;
        fill_rounded_rect(&mut img, bx, by, 5, bh, 2, orange);
    }
    draw_text(&mut img, 138, 68, "MOTLYSCL", 4, white);
    draw_text(&mut img, 138, 102, "SOUNDCLOUD LISTENING RECEIPT", 2, muted);

    // Top-right listener badge
    let listener = truncate_chars(
        &fold_to_card_ascii_or(&summary.listener_label, "LOCAL LISTENER"),
        22,
    );
    let badge_w = (listener.len() as u32 * 12 + 32).clamp(140, 320);
    let badge_x = CARD_WIDTH - 64 - badge_w;
    fill_rounded_rect(
        &mut img,
        badge_x,
        66,
        badge_w,
        38,
        19,
        Rgba([34, 22, 16, 255]),
    );
    stroke_rounded_rect(
        &mut img,
        badge_x,
        66,
        badge_w,
        38,
        19,
        Rgba([255, 85, 0, 110]),
    );
    draw_text(&mut img, badge_x + 16, 78, &listener, 2, orange);

    // Hero headline
    draw_text(&mut img, 64, 152, "YOUR SOUNDCLOUD", 5, white);
    draw_text(&mut img, 64, 200, "WRAPPED", 5, orange);

    // 3 KPI Stat Tiles
    let kpis = [
        (summary.total_plays.to_string(), "TRACKS PLAYED"),
        (summary.total_minutes.to_string(), "MINUTES LISTENED"),
        (summary.unique_artists.to_string(), "ARTISTS"),
    ];
    let tile_w = 300u32;
    let tile_gap = 26u32;
    for (i, (num, label)) in kpis.iter().enumerate() {
        let tx = 64 + i as u32 * (tile_w + tile_gap);
        let ty = 272u32;
        fill_rounded_rect(&mut img, tx, ty, tile_w, 128, 18, card_bg);
        stroke_rounded_rect(&mut img, tx, ty, tile_w, 128, 18, card_border);
        draw_text(
            &mut img,
            tx + 24,
            ty + 26,
            &truncate_chars(num, 8),
            5,
            orange,
        );
        draw_text(&mut img, tx + 24, ty + 88, label, 2, muted);
    }

    // Section 1: TOP TRACKS card
    let tracks_y = 430u32;
    let tracks_h = 420u32;
    fill_rounded_rect(
        &mut img,
        64,
        tracks_y,
        CARD_WIDTH - 128,
        tracks_h,
        20,
        card_bg,
    );
    stroke_rounded_rect(
        &mut img,
        64,
        tracks_y,
        CARD_WIDTH - 128,
        tracks_h,
        20,
        card_border,
    );
    draw_text(&mut img, 92, tracks_y + 26, "TOP TRACKS", 3, dim);

    if summary.top_tracks.is_empty() {
        draw_text(
            &mut img,
            92,
            tracks_y + 92,
            "PLAY A FEW TRACKS TO POPULATE YOUR RECEIPT.",
            2,
            muted,
        );
    } else {
        for (idx, trk) in summary.top_tracks.iter().take(5).enumerate() {
            let ry = tracks_y + 72 + idx as u32 * 66;
            fill_rounded_rect(&mut img, 92, ry + 4, 34, 34, 10, Rgba([44, 24, 14, 255]));
            draw_text(&mut img, 103, ry + 13, &(idx + 1).to_string(), 2, orange);

            let title = truncate_chars(&fold_to_card_ascii_or(&trk.title, "TRACK"), 36);
            let artist = truncate_chars(&fold_to_card_ascii_or(&trk.artist, "ARTIST"), 40);
            draw_text(&mut img, 144, ry + 4, &title, 3, white);
            draw_text(&mut img, 144, ry + 32, &artist, 2, muted);

            let plays_lbl = format!("{}X", trk.plays);
            let pw = plays_lbl.len() as u32 * 18;
            draw_text(
                &mut img,
                CARD_WIDTH - 96 - pw,
                ry + 12,
                &plays_lbl,
                3,
                orange,
            );
        }
    }

    // Section 2: TOP ARTISTS card
    let artists_y = 876u32;
    let artists_h = 336u32;
    fill_rounded_rect(
        &mut img,
        64,
        artists_y,
        CARD_WIDTH - 128,
        artists_h,
        20,
        card_bg,
    );
    stroke_rounded_rect(
        &mut img,
        64,
        artists_y,
        CARD_WIDTH - 128,
        artists_h,
        20,
        card_border,
    );
    draw_text(&mut img, 92, artists_y + 26, "TOP ARTISTS", 3, dim);

    let max_artist_plays = summary
        .top_artists
        .iter()
        .map(|a| a.plays)
        .max()
        .unwrap_or(1)
        .max(1);
    for (idx, art) in summary.top_artists.iter().take(5).enumerate() {
        let ry = artists_y + 72 + idx as u32 * 48;
        let name = truncate_chars(&fold_to_card_ascii_or(&art.artist, "ARTIST"), 24);
        draw_text(&mut img, 92, ry + 6, &name, 2, white);

        let bar_x = 420u32;
        let bar_max_w = 430u32;
        let ratio = (art.plays as f32 / max_artist_plays as f32).clamp(0.08, 1.0);
        let fill_w = (bar_max_w as f32 * ratio).round() as u32;
        fill_rounded_rect(&mut img, bar_x, ry + 6, bar_max_w, 18, 9, track_bg);
        fill_rounded_rect(&mut img, bar_x, ry + 6, fill_w.max(18), 18, 9, orange);

        let stat = format!("{} PLAYS", art.plays);
        draw_text(&mut img, bar_x + bar_max_w + 20, ry + 6, &stat, 2, muted);
    }

    // Receipt perforation divider + footer
    let div_y = 1246u32;
    let mut dx = 64u32;
    while dx < CARD_WIDTH - 64 {
        fill_rounded_rect(&mut img, dx, div_y, 14, 2, 1, card_border);
        dx += 24;
    }
    draw_text(
        &mut img,
        64,
        1272,
        "GITHUB.COM/MOTLY-SUANA/MOTLYSCL",
        2,
        white,
    );
    draw_text(
        &mut img,
        64,
        1300,
        "GENERATED LOCALLY * ZERO TELEMETRY",
        2,
        dim,
    );
    draw_text(
        &mut img,
        CARD_WIDTH - 252,
        1284,
        "MOTLYSUANA.ORG",
        2,
        orange,
    );

    let mut png_bytes = Vec::with_capacity(64 * 1024);
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(png_bytes)
}

/// Resolves the output directory for exported Wrapped PNG cards.
/// In Portable mode, defaults strictly to `<data_dir>/exports` (never touches host Pictures/Downloads).
pub fn wrapped_export_dir_for(mode: crate::paths::StorageMode, cfg_path: &Path) -> PathBuf {
    if mode == crate::paths::StorageMode::Portable {
        return cfg_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("exports");
    }
    if let Some(dirs) = directories::UserDirs::new() {
        if let Some(pics) = dirs.picture_dir() {
            return pics.join("MotlySCL");
        }
        if let Some(dl) = dirs.download_dir() {
            return dl.to_path_buf();
        }
        if let Some(desk) = dirs.desktop_dir() {
            return desk.to_path_buf();
        }
    }
    cfg_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("exports")
}

/// Resolves the output directory for exported Wrapped PNG cards (Setup default).
#[allow(dead_code)]
pub fn wrapped_export_dir(cfg_path: &Path) -> PathBuf {
    wrapped_export_dir_for(crate::paths::StorageMode::Installed, cfg_path)
}

fn write_unique_png(out_dir: &Path, stamp: u64, png: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("Failed to create export folder {}: {e}", out_dir.display()))?;
    for attempt in 0..100u32 {
        let filename = if attempt == 0 {
            format!("MotlySCL-Wrapped-{stamp}.png")
        } else {
            format!("MotlySCL-Wrapped-{stamp}-{attempt}.png")
        };
        let candidate = out_dir.join(filename);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut f) => {
                f.write_all(png)
                    .map_err(|e| format!("Failed to write {}: {e}", candidate.display()))?;
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to create {}: {e}", candidate.display())),
        }
    }
    Err("Failed to allocate unique Wrapped PNG filename".to_string())
}

/// Generates and writes a local Motly Wrapped PNG card to disk, respecting [`crate::paths::StorageMode`].
pub fn export_wrapped_png_for(
    mode: crate::paths::StorageMode,
    cfg_path: &Path,
    recent_history: &[Track],
    username: Option<&str>,
) -> Result<PathBuf, String> {
    let stats = load_wrapped_stats(cfg_path);
    let summary = summarize_wrapped(&stats, recent_history, username);
    let png = render_wrapped_png(&summary)?;
    let out_dir = wrapped_export_dir_for(mode, cfg_path);
    write_unique_png(&out_dir, now_epoch_secs(), &png)
}

/// Generates and writes a local Motly Wrapped PNG card to disk, returning the saved path.
#[allow(dead_code)]
pub fn export_wrapped_png(
    cfg_path: &Path,
    recent_history: &[Track],
    username: Option<&str>,
) -> Result<PathBuf, String> {
    export_wrapped_png_for(
        crate::paths::StorageMode::Installed,
        cfg_path,
        recent_history,
        username,
    )
}

// ── Minimal Pure-Rust Raster Primitives & 5x7 Pixel Font ────────────────────

fn blend_pixel(img: &mut RgbaImage, x: u32, y: u32, src: Rgba<u8>) {
    if x >= img.width() || y >= img.height() || src[3] == 0 {
        return;
    }
    let dst = img.get_pixel_mut(x, y);
    if src[3] == 255 {
        *dst = src;
        return;
    }
    let a = src[3] as u32;
    let inv = 255 - a;
    dst[0] = ((src[0] as u32 * a + dst[0] as u32 * inv) / 255) as u8;
    dst[1] = ((src[1] as u32 * a + dst[1] as u32 * inv) / 255) as u8;
    dst[2] = ((src[2] as u32 * a + dst[2] as u32 * inv) / 255) as u8;
    dst[3] = 255;
}

fn inside_rounded(px: i32, py: i32, w: i32, h: i32, r: i32) -> bool {
    if px < 0 || py < 0 || px >= w || py >= h {
        return false;
    }
    let r = r.min(w / 2).min(h / 2);
    if r <= 0 {
        return true;
    }
    let cx = if px < r {
        r - 1
    } else if px >= w - r {
        w - r
    } else {
        return true;
    };
    let cy = if py < r {
        r - 1
    } else if py >= h - r {
        h - r
    } else {
        return true;
    };
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy <= r * r
}

fn fill_rounded_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, r: u32, col: Rgba<u8>) {
    let (wi, hi, ri) = (w as i32, h as i32, r as i32);
    for py in 0..hi {
        for px in 0..wi {
            if inside_rounded(px, py, wi, hi, ri) {
                blend_pixel(img, x + px as u32, y + py as u32, col);
            }
        }
    }
}

fn stroke_rounded_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, r: u32, col: Rgba<u8>) {
    let (wi, hi, ri) = (w as i32, h as i32, r as i32);
    for py in 0..hi {
        for px in 0..wi {
            if inside_rounded(px, py, wi, hi, ri)
                && !inside_rounded(px - 1, py - 1, wi - 2, hi - 2, (ri - 1).max(0))
            {
                blend_pixel(img, x + px as u32, y + py as u32, col);
            }
        }
    }
}

fn draw_text(img: &mut RgbaImage, x: u32, y: u32, text: &str, scale: u32, col: Rgba<u8>) {
    let mut cursor_x = x;
    let advance = 6 * scale;
    for ch in text.chars() {
        let rows = glyph_5x7(ch.to_ascii_uppercase());
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    let bx = cursor_x + rx * scale;
                    let by = y + (ry as u32) * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            blend_pixel(img, bx + dx, by + dy, col);
                        }
                    }
                }
            }
        }
        cursor_x = cursor_x.saturating_add(advance);
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '*' => [0x00, 0x00, 0x0E, 0x0E, 0x0E, 0x00, 0x00],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn sample_track(id: u64, title: &str, artist: &str, duration_ms: u64) -> Track {
        Track {
            id,
            urn: format!("soundcloud:tracks:{id}"),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: Some(id),
            duration_ms,
            ..Default::default()
        }
    }

    #[test]
    fn wrapped_stats_enforces_250_cap_and_roundtrips_atomically() {
        let mut stats = WrappedStats::default();
        for id in 1..=280u64 {
            let t = sample_track(id, &format!("Track {id}"), "Artist", 200_000);
            record_play_entry(&mut stats, &t, id);
        }
        assert_eq!(stats.entries.len(), MAX_WRAPPED_TRACKS);

        // Replaying track 280 increments its count instead of duplicating
        let top = sample_track(280, "Track 280", "Artist", 200_000);
        record_play_entry(&mut stats, &top, 999);
        let found = stats.entries.iter().find(|e| e.id == 280).unwrap();
        assert_eq!(found.play_count, 2);

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_wrapped_{}_{}", std::process::id(), seq));
        let cfg_path = dir.join("config.json");
        save_wrapped_stats(&cfg_path, &stats).expect("save wrapped stats");
        let loaded = load_wrapped_stats(&cfg_path);
        assert_eq!(loaded.entries.len(), MAX_WRAPPED_TRACKS);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn summarize_falls_back_to_recent_history_and_renders_valid_1080x1350_png() {
        let history = vec![
            sample_track(1, "Lạc Trôi", "Sơn Tùng M-TP", 234_000),
            sample_track(2, "Good Things Fall Apart", "ILLENIUM", 217_000),
            sample_track(3, "A Moment Apart", "ODESZA", 234_000),
        ];
        assert_eq!(
            fold_to_card_ascii("Sơn Tùng M-TP — Lạc Trôi"),
            "SON TUNG M-TP - LAC TROI"
        );
        assert_eq!(fold_to_card_ascii_or("日本語", "ARTIST"), "ARTIST");
        assert_eq!(
            fold_to_card_ascii_or("@日本語", "LOCAL LISTENER"),
            "LOCAL LISTENER"
        );

        let summary = summarize_wrapped(&WrappedStats::default(), &history, Some("motlysuana"));
        assert_eq!(summary.total_plays, 3);
        assert_eq!(summary.unique_artists, 3);
        assert_eq!(summary.top_tracks.len(), 3);
        assert_eq!(summary.listener_label, "@motlysuana");

        let png = render_wrapped_png(&summary).expect("render wrapped PNG");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&png).expect("decode rendered PNG");
        assert_eq!(decoded.width(), CARD_WIDTH);
        assert_eq!(decoded.height(), CARD_HEIGHT);

        // Collision-safe unique PNG creation (never overwrites same-second clicks)
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_wrapped_png_{}_{}", std::process::id(), seq));
        let p1 = write_unique_png(&dir, 1700000000, &png).expect("first png");
        let p2 = write_unique_png(&dir, 1700000000, &png).expect("second png");
        assert_ne!(p1, p2);
        assert!(p1.is_file() && p2.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_play_on_disk_does_not_overwrite_corrupt_stats_file() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_wrapped_corrupt_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        let cfg_path = dir.join("config.json");
        let stats_path = wrapped_stats_path(&cfg_path);
        fs::write(&stats_path, b"{not valid json").expect("write corrupt");
        record_play_on_disk(&cfg_path, &sample_track(42, "Safe", "Artist", 180_000));
        assert_eq!(
            fs::read_to_string(&stats_path).expect("read back"),
            "{not valid json"
        );
        clear_wrapped_stats(&cfg_path);
        assert!(!stats_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrapped_export_dir_for_portable_stays_inside_data_dir() {
        let portable_cfg = PathBuf::from("/media/usb/MotlySCL/data/config.json");
        let export_dir =
            wrapped_export_dir_for(crate::paths::StorageMode::Portable, &portable_cfg);
        assert_eq!(export_dir, PathBuf::from("/media/usb/MotlySCL/data/exports"));
    }

    #[test]
    fn guarded_wrapped_write_drops_stale_pre_reset_tasks_after_quiesce() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_wrapped_quiesce_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        let cfg_path = dir.join("config.json");
        let epoch = AtomicU64::new(0);
        let pre_reset_epoch = epoch.load(Ordering::Acquire);

        // Simulate Factory Reset bumping epoch under the serialized wrapped I/O lock.
        quiesce_and_drain_wrapped_writes(&epoch);
        assert_eq!(epoch.load(Ordering::Acquire), 1);

        // A stale pre-reset task waking up after purge MUST NOT recreate `listening_stats.json`.
        record_play_on_disk_guarded(
            &cfg_path,
            &sample_track(10, "Stale", "Artist", 180_000),
            &epoch,
            pre_reset_epoch,
        );
        assert!(!wrapped_stats_path(&cfg_path).exists());

        // A fresh post-reset task with the current epoch writes normally.
        record_play_on_disk_guarded(
            &cfg_path,
            &sample_track(11, "Fresh", "Artist", 180_000),
            &epoch,
            epoch.load(Ordering::Acquire),
        );
        assert!(wrapped_stats_path(&cfg_path).is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}
