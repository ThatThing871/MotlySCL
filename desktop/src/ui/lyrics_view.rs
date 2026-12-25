// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Apple Music-inspired Depth-Focus Synced & 60fps Karaoke Lyrics engine.
//!
//! Architecture & performance invariants:
//! 1. **Zero per-frame text re-shaping**: Every lyric line is laid out once at a single
//!    crisp base font (`bold(26.0)`, `Color32::WHITE`) inside a quantized wrap-width bucket.
//!    Visual focus, color, hover, and edge dissolve are applied purely at mesh paint time so
//!    `epaint`'s `GalleyCache` hits 100% in steady state and never thrashing the font atlas.
//! 2. **Constant slot heights (0 px transition jump)**: Active, inactive, Karaoke ON, and
//!    Karaoke OFF rows share the exact same vertical slot metric. Advancing from line `i`
//!    to `i+1` never triggers height snaps or line-rewrap jumps.
//! 3. **Continuous Depth-Focus scaling + per-vertex edge dissolve**: Visible rows smoothly
//!    scale larger (`0.78× -> 1.06×`) as they approach the focal zone (`36%` viewport Y) and
//!    shrink, dim, and dissolve seamlessly to `0.0` alpha at the top and bottom viewport edges
//!    with ZERO per-line GPU blur shaders and ZERO extra VRAM.
//! 4. **Monotonic live-sampled Karaoke clock**: Tracks live audio-engine position with a
//!    slew-rate-limited deadband PLL (zero 450 ms sawtooth surge/brake) and paints Karaoke in
//!    a single-pass sub-pixel per-vertex gradient mesh (zero moving `gl.scissor` pixel steps
//!    and zero double-blended glyph-edge shimmer).
//! 5. **Strict O(log N) viewport culling**: Only the ~8–12 visible rows are tessellated and
//!    drawn per frame; offscreen lines perform zero layout, mesh, or interaction work.

use std::sync::Arc;

use egui::epaint::{Mesh, Vertex};
use egui::{
    pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, ScrollArea, Sense, Shape,
    TextureId, Ui, Vec2,
};

use crate::api::lyrics::{LyricLine, SyncPrecision, TrackLyrics};
use crate::i18n::{tr, Language};
use crate::ui::display_text::{display_text, needs_arabic_layout};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, lerp_color, regular, semibold, with_alpha, NP_TEXT_MUTED,
    NP_TEXT_SECONDARY,
};
use crate::ui::widgets::{chip_toggle, paint_spinner};

const BASE_FONT_SIZE: f32 = 26.0;
const BG_FONT_SIZE: f32 = 20.0;
const MIN_DEPTH_SCALE: f32 = 0.78;
const MAX_DEPTH_SCALE: f32 = 1.06;
const ROW_PAD_X: f32 = 12.0;
const ROW_PAD_Y: f32 = 10.0;
const ROW_GAP_Y: f32 = 10.0;
const FOCAL_ANCHOR_RATIO: f32 = 0.36;
const WRAP_BUCKET_PX: f32 = 4.0;
/// Full width of the smooth analog per-vertex Karaoke light wave (logical px at 1.0× scale).
const KARAOKE_FEATHER_PX: f32 = 28.0;
const INTERLUDE_MIN_GAP_SECS: f64 = 5.0;

const PLL_CLOCK_ID: &str = "motly_lyrics_pll_clock_v2";
const LAYOUT_CACHE_ID: &str = "motly_lyrics_layout_cache_v3";
const PLAIN_LAYOUT_CACHE_ID: &str = "motly_lyrics_plain_layout_cache_v1";
const SCROLL_META_ID: &str = "motly_lyrics_scroll_meta_v2";
const PLAIN_TRACK_ID: &str = "motly_lyrics_plain_track_v2";

pub struct LyricsColumnProps<'a> {
    pub lyrics: Option<&'a TrackLyrics>,
    pub lyrics_busy: bool,
    pub lyrics_error: Option<&'a str>,
    pub position_secs: f64,
    pub is_playing: bool,
    pub playback_speed: f32,
    pub karaoke_enabled: bool,
    pub sync_offset_secs: f32,
    pub accent: Color32,
    pub time: f64,
    pub lang: Language,
}

#[derive(Default)]
pub struct LyricsColumnAction {
    pub seek_secs: Option<f64>,
    pub fetch_lyrics: bool,
    pub fetch_lyrics_force: bool,
    pub set_sync_offset: Option<f32>,
    /// True only when 60/120fps VSync pacing is genuinely needed (active Karaoke sweep,
    /// interlude dots, or scroll/row ease). False in steady-state Karaoke-OFF / Plain mode.
    pub needs_smooth_pacing: bool,
    /// When `needs_smooth_pacing` is false during synced playback, exact seconds until
    /// the next lyric line transition so the runner sleeps at ~0% GPU/CPU in between.
    pub next_wake_secs: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SmoothLyricsClock {
    track_id: u64,
    visual_pos: f64,
    last_frame_time: f64,
    last_snap_pos: f64,
    last_snap_time: f64,
}

#[derive(Clone)]
struct CachedLyricRow {
    galley: Arc<egui::Galley>,
    slot_height: f32,
    text_height: f32,
    text_width: f32,
    is_rtl: bool,
    is_background: bool,
    singer: Option<u8>,
    /// Pre-computed Unicode scalar counts per `LyricWord` (0 per-frame UTF-8 counting).
    word_char_counts: Vec<usize>,
    total_word_chars: usize,
}

#[derive(Clone, Default)]
struct LyricsLayoutCache {
    track_id: u64,
    line_count: usize,
    wrap_w_bucket: i32,
    ppp_bits: u32,
    font_atlas_epoch: u64,
    is_light_theme: bool,
    has_duet: bool,
    rows: Vec<CachedLyricRow>,
    row_tops: Vec<f32>,
    total_rows_h: f32,
}

#[derive(Clone)]
struct CachedPlainRow {
    galley: Option<Arc<egui::Galley>>,
    slot_height: f32,
    text_height: f32,
}

#[derive(Clone, Default)]
struct PlainLyricsLayoutCache {
    track_id: u64,
    plain_len: usize,
    wrap_w_bucket: i32,
    ppp_bits: u32,
    font_atlas_epoch: u64,
    is_light_theme: bool,
    rows: Vec<CachedPlainRow>,
    row_tops: Vec<f32>,
    total_rows_h: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct LyricsScrollMeta {
    track_id: u64,
    manual_until: f64,
    cur_off: f32,
    last_anim_time: f64,
    needs_reset: bool,
}

/// Computes exact wall-clock scroll step `dt` (clamped cleanly to 1..=33 ms, using 16 ms
/// on the first frame waking from sparse sleep) instead of relying on `egui`'s lagged
/// rolling-average `stable_dt`, preventing abrupt first-frame jumps when lines advance.
#[inline]
fn scroll_step_dt(now: f64, last_anim_time: f64) -> f32 {
    if last_anim_time <= 0.0 || now <= last_anim_time {
        return 0.016;
    }
    let raw = now - last_anim_time;
    if raw > 0.12 {
        0.016
    } else {
        (raw as f32).clamp(0.001, 0.033)
    }
}

/// Decides whether synced Lyrics playback should run at smooth 60 FPS focused / 30 FPS unfocused:
/// - Focused synced playback stays locked at steady 60 FPS even when Karaoke word-sweep is OFF
///   so every line transition glides smoothly without cold-start stutter or GPU clock-ramp lag.
/// - Unfocused Karaoke-OFF still sleeps between line boundaries (`next_lyric_wake_secs`) and
///   pausing/leaving Lyrics/Tray drops immediately to 0 Hz.
#[allow(clippy::too_many_arguments)]
#[inline]
const fn should_smooth_pace_lyrics(
    is_playing: bool,
    focused: bool,
    has_synced_lines: bool,
    scroll_animating: bool,
    row_animating: bool,
    karaoke_sweep_active: bool,
    bg_karaoke_active: bool,
    interlude_active: bool,
) -> bool {
    (is_playing && focused && has_synced_lines)
        || scroll_animating
        || row_animating
        || karaoke_sweep_active
        || bg_karaoke_active
        || interlude_active
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DepthFocusStyle {
    scale: f32,
    alpha: f32,
    proximity: f32,
}

/// Drops only cached lyric `Galley` layout tables while preserving scroll position
/// (`LyricsScrollMeta`, `PLAIN_TRACK_ID`) and smooth playback clock state (used when
/// fonts or the glyph atlas are replaced mid-session).
pub fn clear_lyrics_layout_cache(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove_temp::<Arc<LyricsLayoutCache>>(Id::new(LAYOUT_CACHE_ID));
        d.remove_temp::<Arc<PlainLyricsLayoutCache>>(Id::new(PLAIN_LAYOUT_CACHE_ID));
    });
}

/// Drops cached lyric layout jobs, scroll metadata, and smooth clock state (called when
/// hiding to Tray or closing Lyrics so zero lyric memory lingers while inactive).
pub fn clear_lyrics_cache(ctx: &egui::Context) {
    clear_lyrics_layout_cache(ctx);
    ctx.data_mut(|d| {
        d.remove_temp::<SmoothLyricsClock>(Id::new(PLL_CLOCK_ID));
        d.remove_temp::<LyricsScrollMeta>(Id::new(SCROLL_META_ID));
        d.remove_temp::<u64>(Id::new(PLAIN_TRACK_ID));
    });
}

/// Advances a monotonic phase-locked visual playback clock between periodic audio snapshots.
/// - Never jumps backwards on minor audio-buffer jitter during continuous playback.
/// - Snaps immediately on track changes, pause, or explicit seeks (`> 0.45s` jump).
fn advance_smooth_clock(
    prev: Option<SmoothLyricsClock>,
    track_id: u64,
    snap_pos: f64,
    now: f64,
    playing: bool,
    speed: f32,
) -> SmoothLyricsClock {
    let rate = f64::from(speed.clamp(0.5, 2.0));
    let Some(p) = prev.filter(|c| c.track_id == track_id) else {
        return SmoothLyricsClock {
            track_id,
            visual_pos: snap_pos,
            last_frame_time: now,
            last_snap_pos: snap_pos,
            last_snap_time: now,
        };
    };

    if !playing {
        return SmoothLyricsClock {
            track_id,
            visual_pos: snap_pos,
            last_frame_time: now,
            last_snap_pos: snap_pos,
            last_snap_time: now,
        };
    }

    let snap_changed = (snap_pos - p.last_snap_pos).abs() > 0.0005;
    let (anchor_pos, anchor_time) = if snap_changed {
        (snap_pos, now)
    } else {
        (p.last_snap_pos, p.last_snap_time)
    };

    // Detect explicit user seek or A-B loop jump
    if (snap_pos - p.visual_pos).abs() > 0.45 {
        return SmoothLyricsClock {
            track_id,
            visual_pos: snap_pos,
            last_frame_time: now,
            last_snap_pos: snap_pos,
            last_snap_time: now,
        };
    }

    // After a deliberate sparse sleep (e.g. Karaoke-OFF waiting for the next lyric boundary),
    // re-anchor cleanly onto the fresh audio snapshot rather than capping advancement to 100ms
    // and leaving the newly entered lyric line inactive.
    let raw_dt = (now - p.last_frame_time).max(0.0);
    if snap_changed && raw_dt > 0.15 {
        return SmoothLyricsClock {
            track_id,
            visual_pos: snap_pos.max(p.visual_pos),
            last_frame_time: now,
            last_snap_pos: snap_pos,
            last_snap_time: now,
        };
    }

    let frame_dt = raw_dt.min(0.10);
    let extrap_dt = (now - anchor_time).clamp(0.0, 1.5);
    let target = anchor_pos + extrap_dt * rate;

    let predicted = p.visual_pos + frame_dt * rate;
    let err = target - predicted;
    // Deadband + slew-rate-limited phase lock: absorbs 10-25ms WASAPI/CPAL buffer quanta
    // without visible sweep velocity surges or braking, while gently correcting real drift.
    let pull_rate = if err.abs() < 0.022 { 1.2 } else { 3.2 };
    let raw_corr = err * (1.0 - (-frame_dt * pull_rate).exp());
    let max_corr = frame_dt * rate * 0.14;
    let corrected = predicted + raw_corr.clamp(-max_corr, max_corr);

    // Monotonic guard: never step backwards on audio-buffer jitter
    let visual_pos = corrected.max(p.visual_pos);

    SmoothLyricsClock {
        track_id,
        visual_pos,
        last_frame_time: now,
        last_snap_pos: anchor_pos,
        last_snap_time: anchor_time,
    }
}

fn smooth_playback_position(
    ctx: &egui::Context,
    track_id: u64,
    snap_pos: f64,
    now: f64,
    playing: bool,
    speed: f32,
) -> f64 {
    let id = Id::new(PLL_CLOCK_ID);
    let prev = ctx.data(|d| d.get_temp::<SmoothLyricsClock>(id));
    let next = advance_smooth_clock(prev, track_id, snap_pos, now, playing, speed);
    ctx.data_mut(|d| d.insert_temp(id, next));
    next.visual_pos
}

/// Pre-computes Unicode scalar counts for each timed word once when building the layout cache.
/// Operates strictly on `chars().count()`, never slicing raw UTF-8 byte offsets (100% safe for
/// Vietnamese diacritics, CJK, and multi-codepoint emoji).
fn precompute_word_char_counts(line: &LyricLine) -> (Vec<usize>, usize) {
    if line.words.is_empty() {
        return (Vec::new(), 0);
    }
    let mut counts = Vec::with_capacity(line.words.len());
    let mut total = 0usize;
    for w in &line.words {
        let c = w.text.chars().count().max(1);
        counts.push(c);
        total = total.saturating_add(c);
    }
    (counts, total)
}

/// Computes continuous word-level character progress `(filled_chars, total_chars)` using
/// pre-computed per-word char counts (zero per-frame UTF-8 scanning).
fn karaoke_word_char_progress_cached(
    line: &LyricLine,
    word_char_counts: &[usize],
    total_word_chars: usize,
    pos: f64,
) -> Option<(f64, usize)> {
    if line.words.is_empty() || word_char_counts.len() != line.words.len() {
        return karaoke_word_char_progress(line, pos);
    }
    if total_word_chars == 0 {
        return Some((1.0, 1));
    }
    let mut filled = 0.0_f64;
    for (w, &wc) in line.words.iter().zip(word_char_counts.iter()) {
        let w_chars = wc.max(1) as f64;
        if pos >= w.time_secs + w.duration_secs {
            filled += w_chars;
        } else if pos > w.time_secs {
            let frac = ((pos - w.time_secs) / w.duration_secs.max(0.04)).clamp(0.0, 1.0);
            filled += w_chars * frac;
            break;
        } else {
            break;
        }
    }
    Some((filled.clamp(0.0, total_word_chars as f64), total_word_chars))
}

/// Computes continuous word-level character progress `(filled_chars, total_chars)` when exact
/// word timestamps exist (LRCLIB lyricsfile / LyricsPlus / NetEase YRC / Enhanced LRC).
fn karaoke_word_char_progress(line: &LyricLine, pos: f64) -> Option<(f64, usize)> {
    if line.words.is_empty() {
        return None;
    }
    let (counts, total_chars) = precompute_word_char_counts(line);
    karaoke_word_char_progress_cached(line, &counts, total_chars, pos)
}

/// Computes continuous karaoke fill progress `0.0..=1.0` for an active line:
/// uses exact word-level timestamps when available (LRCLIB lyricsfile / LyricsPlus / NetEase YRC /
/// Enhanced LRC), otherwise smoothly sweeps across the line duration (capped naturally across long
/// instrumental breaks so lines finish singing cleanly instead of crawling for 15+ seconds).
fn karaoke_line_progress(line: &LyricLine, next_time: Option<f64>, pos: f64) -> f32 {
    if let Some((filled, total_chars)) = karaoke_word_char_progress(line, pos) {
        return (filled / total_chars as f64).clamp(0.0, 1.0) as f32;
    }
    let char_count = line.text.chars().count();
    let natural_cap = (char_count as f64 * 0.13).clamp(2.8, 7.5);
    let end = line
        .end_secs
        .filter(|&e| e > line.time_secs + 0.25)
        .or_else(|| {
            next_time
                .filter(|&t| t > line.time_secs + 0.25)
                .map(|t| t.min(line.time_secs + natural_cap))
        })
        .unwrap_or(line.time_secs + natural_cap.min(4.5));
    ((pos - line.time_secs) / (end - line.time_secs).max(0.35)).clamp(0.0, 1.0) as f32
}

/// Maps continuous Karaoke progress onto an exact proportional-font pixel offset along
/// `galley.rows`: for word-timed lyrics (`line.words`), advances across actual glyph widths
/// so narrow vs. wide glyphs (`i` vs `W`/CJK/Vietnamese) sweep at true vocal timing without drift.
fn karaoke_target_px(
    galley: &egui::Galley,
    line: &LyricLine,
    word_char_counts: &[usize],
    total_word_chars: usize,
    next_time: Option<f64>,
    pos: f64,
    total_w: f32,
) -> f32 {
    if let Some((filled, total_chars)) =
        karaoke_word_char_progress_cached(line, word_char_counts, total_word_chars, pos)
    {
        let total_glyphs: usize = galley.rows.iter().map(|r| r.row.glyphs.len()).sum();
        if total_glyphs > 0 && total_chars > 0 {
            let target_glyph = (filled / total_chars as f64) * total_glyphs as f64;
            let whole = (target_glyph.floor() as usize).min(total_glyphs);
            let frac = (target_glyph - target_glyph.floor()).clamp(0.0, 1.0) as f32;
            let mut seen = 0usize;
            let mut px = 0.0_f32;
            for placed in &galley.rows {
                let row_w = placed.rect().width().max(1.0);
                let row_glyphs = &placed.row.glyphs;
                if seen + row_glyphs.len() <= whole {
                    seen += row_glyphs.len();
                    px += row_w;
                    continue;
                }
                let local_idx = whole.saturating_sub(seen);
                let mut local_px = 0.0_f32;
                for g in row_glyphs.iter().take(local_idx) {
                    local_px += g.advance_width.max(0.0);
                }
                if let Some(g) = row_glyphs.get(local_idx) {
                    local_px += g.advance_width.max(0.0) * frac;
                }
                return (px + local_px.min(row_w)).clamp(0.0, total_w);
            }
            return total_w;
        }
    }
    total_w * karaoke_line_progress(line, next_time, pos).clamp(0.0, 1.0)
}

/// Smooth analog highlight curve `0.0..=1.0` across `[sweep_x - feather/2, sweep_x + feather/2]`.
#[inline]
fn karaoke_glow_t(x: f32, sweep_x: f32, feather: f32) -> f32 {
    let half = (feather * 0.5).max(1.0);
    1.0 - smoothstep(sweep_x - half, sweep_x + half, x)
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-5 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Computes smooth vertical edge dissolve `0.0..=1.0` for any vertex screen Y inside `viewport`.
/// Lines smoothly dissolve into the moving backdrop at both top and bottom edges without
/// hard clip lines or opaque scrim bands.
#[inline]
fn vertical_edge_dissolve(y: f32, viewport: Rect) -> f32 {
    let h = viewport.height().max(120.0);
    let top_zone = (h * 0.22).clamp(48.0, 130.0);
    let bot_zone = (h * 0.26).clamp(60.0, 155.0);
    let top_fade = smoothstep(viewport.top() + 2.0, viewport.top() + top_zone, y);
    let bot_fade = 1.0 - smoothstep(viewport.bottom() - bot_zone, viewport.bottom() - 2.0, y);
    (top_fade * bot_fade).clamp(0.0, 1.0)
}

/// Computes continuous Apple Music depth-focus scale and base opacity from a row's vertical
/// position relative to the focal anchor, smoothly blended with `act_t` and hover `h`.
fn compute_depth_focus(
    row_center_y: f32,
    viewport: Rect,
    act_t: f32,
    hover_t: f32,
) -> DepthFocusStyle {
    let h = viewport.height().max(160.0);
    let focal_y = viewport.top() + h * FOCAL_ANCHOR_RATIO;
    let span = if row_center_y < focal_y {
        (h * 0.42).max(110.0)
    } else {
        (h * 0.58).max(140.0)
    };
    let norm_dist = ((row_center_y - focal_y).abs() / span).clamp(0.0, 1.0);
    // Raised-cosine bell: 1.0 smoothly at focal center, 0.0 smoothly at periphery
    let proximity = 0.5 * (1.0 + (norm_dist * std::f32::consts::PI).cos());

    // Blend geometric proximity with active transition so lines grow smoothly as they approach
    // center (both during auto-scroll and manual browse) AND bloom slightly more when active.
    let focus_weight = (proximity * 0.68 + act_t.clamp(0.0, 1.0) * 0.32).clamp(0.0, 1.0);
    let scale = MIN_DEPTH_SCALE + (MAX_DEPTH_SCALE - MIN_DEPTH_SCALE) * focus_weight;

    // Far lines fade gently down to ghostly translucency; active line reaches full crisp white.
    let inactive_alpha = 0.14 + 0.44 * proximity.powf(1.45);
    let active_alpha = 0.48 + 0.52 * proximity.powf(0.65);
    let mut alpha = inactive_alpha + (active_alpha - inactive_alpha) * act_t.clamp(0.0, 1.0);
    let hover_floor = 0.86 * hover_t.clamp(0.0, 1.0);
    if hover_floor > alpha {
        alpha = hover_floor;
    }

    DepthFocusStyle {
        scale,
        alpha: alpha.clamp(0.0, 1.0),
        proximity,
    }
}

fn get_or_build_layout_cache(
    ui: &Ui,
    lyr: &TrackLyrics,
    text_max_w: f32,
) -> Arc<LyricsLayoutCache> {
    // Wrap at slightly narrower width so scaling up to MAX_DEPTH_SCALE (1.06x) never clips
    // the right edge of the lyrics column.
    let safe_wrap_w =
        ((text_max_w / (MAX_DEPTH_SCALE + 0.01)).floor() / WRAP_BUCKET_PX).floor() * WRAP_BUCKET_PX;
    let safe_wrap_w = safe_wrap_w.max(80.0);
    let wrap_w_bucket = safe_wrap_w as i32;
    let ppp_bits = ui.ctx().pixels_per_point().to_bits();
    let font_atlas_epoch = crate::ui::theme::active_font_atlas_generation(ui.ctx());
    let light_theme = crate::ui::theme::is_light_theme();
    let cache_id = Id::new(LAYOUT_CACHE_ID);

    if let Some(cached) = ui
        .ctx()
        .data(|d| d.get_temp::<Arc<LyricsLayoutCache>>(cache_id))
    {
        if cached.track_id == lyr.track_id
            && cached.line_count == lyr.synced.len()
            && cached.wrap_w_bucket == wrap_w_bucket
            && cached.ppp_bits == ppp_bits
            && cached.font_atlas_epoch == font_atlas_epoch
            && cached.is_light_theme == light_theme
        {
            return cached;
        }
    }

    let lead_font = bold(BASE_FONT_SIZE);
    let bg_font = semibold(BG_FONT_SIZE);
    let has_duet = lyr.has_duet();
    let mut rows = Vec::with_capacity(lyr.synced.len());
    let mut row_tops = Vec::with_capacity(lyr.synced.len());
    let mut cursor_y = 0.0_f32;

    for line in &lyr.synced {
        let is_rtl = needs_arabic_layout(&line.text);
        let visual = display_text(&line.text).into_owned();
        let font = if line.is_background {
            bg_font.clone()
        } else {
            lead_font.clone()
        };
        let min_h = if line.is_background {
            BG_FONT_SIZE * 1.15
        } else {
            BASE_FONT_SIZE * 1.15
        };
        let job = egui::text::LayoutJob::simple(visual, font, Color32::WHITE, safe_wrap_w);
        let galley = ui.painter().layout_job(job);
        let text_h = galley.size().y.max(min_h);
        let text_w = galley.size().x.min(safe_wrap_w);
        let pad_y = if line.is_background {
            ROW_PAD_Y * 0.65
        } else {
            ROW_PAD_Y
        };
        let slot_height = text_h + pad_y * 2.0;
        let gap_y = if line.is_background {
            ROW_GAP_Y * 0.6
        } else {
            ROW_GAP_Y
        };
        let (word_char_counts, total_word_chars) = precompute_word_char_counts(line);

        row_tops.push(cursor_y);
        cursor_y += slot_height + gap_y;
        rows.push(CachedLyricRow {
            galley,
            slot_height,
            text_height: text_h,
            text_width: text_w,
            is_rtl,
            is_background: line.is_background,
            singer: line.singer,
            word_char_counts,
            total_word_chars,
        });
    }

    let cache = Arc::new(LyricsLayoutCache {
        track_id: lyr.track_id,
        line_count: lyr.synced.len(),
        wrap_w_bucket,
        ppp_bits,
        font_atlas_epoch,
        is_light_theme: light_theme,
        has_duet,
        rows,
        row_tops,
        total_rows_h: cursor_y,
    });
    ui.ctx()
        .data_mut(|d| d.insert_temp(cache_id, Arc::clone(&cache)));
    crate::ui::theme::record_font_atlas_high_water(ui.ctx());
    cache
}

fn get_or_build_plain_layout_cache(
    ui: &Ui,
    track_id: u64,
    plain: &str,
    avail_w: f32,
) -> Arc<PlainLyricsLayoutCache> {
    let wrap_w = ((avail_w / WRAP_BUCKET_PX).floor() * WRAP_BUCKET_PX).max(120.0);
    let wrap_w_bucket = wrap_w as i32;
    let ppp_bits = ui.ctx().pixels_per_point().to_bits();
    let font_atlas_epoch = crate::ui::theme::active_font_atlas_generation(ui.ctx());
    let light_theme = crate::ui::theme::is_light_theme();
    let cache_id = Id::new(PLAIN_LAYOUT_CACHE_ID);

    if let Some(cached) = ui
        .ctx()
        .data(|d| d.get_temp::<Arc<PlainLyricsLayoutCache>>(cache_id))
    {
        if cached.track_id == track_id
            && cached.plain_len == plain.len()
            && cached.wrap_w_bucket == wrap_w_bucket
            && cached.ppp_bits == ppp_bits
            && cached.font_atlas_epoch == font_atlas_epoch
            && cached.is_light_theme == light_theme
        {
            return cached;
        }
    }

    let font = semibold(20.0);
    let mut rows = Vec::new();
    let mut row_tops = Vec::new();
    let mut cursor_y = 0.0_f32;

    for raw_line in plain.lines() {
        row_tops.push(cursor_y);
        if raw_line.trim().is_empty() {
            let slot_height = 14.0_f32;
            cursor_y += slot_height;
            rows.push(CachedPlainRow {
                galley: None,
                slot_height,
                text_height: 0.0,
            });
            continue;
        }
        let visual = display_text(raw_line).into_owned();
        let job = egui::text::LayoutJob::simple(visual, font.clone(), Color32::WHITE, wrap_w);
        let galley = ui.painter().layout_job(job);
        let text_h = galley.size().y.max(22.0);
        let slot_height = text_h + 10.0;
        cursor_y += slot_height;
        rows.push(CachedPlainRow {
            galley: Some(galley),
            slot_height,
            text_height: text_h,
        });
    }

    let cache = Arc::new(PlainLyricsLayoutCache {
        track_id,
        plain_len: plain.len(),
        wrap_w_bucket,
        ppp_bits,
        font_atlas_epoch,
        is_light_theme: light_theme,
        rows,
        row_tops,
        total_rows_h: cursor_y,
    });
    ui.ctx()
        .data_mut(|d| d.insert_temp(cache_id, Arc::clone(&cache)));
    crate::ui::theme::record_font_atlas_high_water(ui.ctx());
    cache
}

/// Builds a scaled, vertically edge-dissolved `Mesh` from a single `PlacedRow` without
/// mutating or cloning the cached `Galley`, matching `epaint::Tessellator::tessellate_text`
/// premultiplied sRGB color semantics exactly.
#[allow(clippy::too_many_arguments)]
fn build_scaled_placed_row_mesh(
    placed_row: &egui::epaint::text::PlacedRow,
    text_origin: Pos2,
    pivot: Pos2,
    scale: f32,
    tint_rgb: Color32,
    base_alpha: f32,
    viewport: Rect,
    uv_norm: Vec2,
    out: &mut Mesh,
) {
    let src_mesh = &placed_row.row.visuals.mesh;
    if src_mesh.is_empty() || base_alpha <= 0.002 {
        return;
    }
    let raw_row_origin = text_origin + placed_row.pos.to_vec2();
    let idx_offset = out.vertices.len() as u32;
    out.indices
        .extend(src_mesh.indices.iter().map(|&idx| idx + idx_offset));
    out.vertices.reserve(src_mesh.vertices.len());

    let glyph_range = &placed_row.row.visuals.glyph_vertex_range;
    for (vi, v) in src_mesh.vertices.iter().enumerate() {
        let raw_pos = raw_row_origin + v.pos.to_vec2();
        let scaled_pos = pivot + (raw_pos - pivot) * scale;
        let dissolve = vertical_edge_dissolve(scaled_pos.y, viewport);
        let a = (base_alpha * dissolve).clamp(0.0, 1.0);
        let col = if glyph_range.contains(&vi) {
            tint_rgb.gamma_multiply(a)
        } else {
            v.color.gamma_multiply(a)
        };
        out.vertices.push(Vertex {
            pos: scaled_pos,
            uv: pos2(v.uv.x * uv_norm.x, v.uv.y * uv_norm.y),
            color: col,
        });
    }
}

/// Paints a cached `Galley` with smooth scale around `pivot` and per-vertex viewport dissolve.
#[allow(clippy::too_many_arguments)]
fn paint_scaled_galley(
    painter: &egui::Painter,
    galley: &egui::Galley,
    text_origin: Pos2,
    pivot: Pos2,
    scale: f32,
    tint_rgb: Color32,
    alpha: f32,
    viewport: Rect,
    uv_norm: Vec2,
) {
    if alpha <= 0.003 || galley.is_empty() {
        return;
    }
    let mut mesh = Mesh::with_texture(TextureId::default());
    mesh.vertices.reserve(galley.num_vertices);
    mesh.indices.reserve(galley.num_indices);
    for placed in &galley.rows {
        build_scaled_placed_row_mesh(
            placed,
            text_origin,
            pivot,
            scale,
            tint_rgb,
            alpha,
            viewport,
            uv_norm,
            &mut mesh,
        );
    }
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// Appends a single scaled Karaoke `PlacedRow` into `out` in ONE pass using hardware
/// per-vertex sub-pixel color interpolation. Only the 1–2 glyph quads straddling the
/// luminous feather wave are vertically split at exact floating-point X boundaries,
/// completely eliminating integer-pixel `gl.scissor()` stepping and double-blended edge haloing.
#[allow(clippy::too_many_arguments)]
fn build_scaled_karaoke_row_mesh(
    placed_row: &egui::epaint::text::PlacedRow,
    text_origin: Pos2,
    pivot: Pos2,
    scale: f32,
    bright_rgb: Color32,
    unsung_alpha: f32,
    line_alpha: f32,
    sweep_x: f32,
    feather_px: f32,
    viewport: Rect,
    uv_norm: Vec2,
    out: &mut Mesh,
) {
    let src_mesh = &placed_row.row.visuals.mesh;
    if src_mesh.is_empty() || line_alpha <= 0.002 {
        return;
    }
    let raw_row_origin = text_origin + placed_row.pos.to_vec2();
    let half_f = (feather_px * 0.5).max(1.0);
    let f_lo = sweep_x - half_f;
    let f_hi = sweep_x + half_f;

    let color_at = |x: f32, y: f32| -> Color32 {
        let glow_t = karaoke_glow_t(x, sweep_x, feather_px);
        let dissolve = vertical_edge_dissolve(y, viewport);
        let rgb = lerp_color(Color32::WHITE, bright_rgb, glow_t);
        let a = ((unsung_alpha + (line_alpha - unsung_alpha) * glow_t) * dissolve).clamp(0.0, 1.0);
        rgb.gamma_multiply(a)
    };

    // Standard `epaint` non-italic glyph quads are emitted in 4-vertex groups `[LT, RT, LB, RB]`.
    if src_mesh.vertices.len().is_multiple_of(4)
        && placed_row.row.visuals.glyph_vertex_range == (0..src_mesh.vertices.len())
    {
        out.vertices.reserve(src_mesh.vertices.len() + 12);
        out.indices.reserve(src_mesh.indices.len() + 18);

        for quad in src_mesh.vertices.as_chunks::<4>().0 {
            let p_lt = pivot + (raw_row_origin + quad[0].pos.to_vec2() - pivot) * scale;
            let p_rt = pivot + (raw_row_origin + quad[1].pos.to_vec2() - pivot) * scale;
            let p_lb = pivot + (raw_row_origin + quad[2].pos.to_vec2() - pivot) * scale;
            let x0 = p_lt.x;
            let x1 = p_rt.x;
            let y0 = p_lt.y;
            let y1 = p_lb.y;
            let u0 = quad[0].uv.x * uv_norm.x;
            let u1 = quad[1].uv.x * uv_norm.x;
            let v0 = quad[0].uv.y * uv_norm.y;
            let v1 = quad[2].uv.y * uv_norm.y;
            let dx = x1 - x0;

            // Collect exact sub-pixel split cuts strictly inside this glyph quad (at most 3).
            let mut xs = [x0, 0.0, 0.0, 0.0, 0.0];
            let mut n = 1usize;
            if dx > 0.5 && x1 > f_lo && x0 < f_hi {
                for cut in [f_lo, sweep_x, f_hi] {
                    if cut > xs[n - 1] + 0.25 && cut < x1 - 0.25 {
                        xs[n] = cut;
                        n += 1;
                    }
                }
            }
            xs[n] = x1;
            n += 1;

            let inv_dx = if dx.abs() > 1e-4 { 1.0 / dx } else { 0.0 };
            for pair in xs[..n].windows(2) {
                let xa = pair[0];
                let xb = pair[1];
                let ta = ((xa - x0) * inv_dx).clamp(0.0, 1.0);
                let tb = ((xb - x0) * inv_dx).clamp(0.0, 1.0);
                let ua = u0 + (u1 - u0) * ta;
                let ub = u0 + (u1 - u0) * tb;

                let idx = out.vertices.len() as u32;
                out.indices
                    .extend_from_slice(&[idx, idx + 1, idx + 2, idx + 2, idx + 1, idx + 3]);
                out.vertices.extend_from_slice(&[
                    Vertex {
                        pos: pos2(xa, y0),
                        uv: pos2(ua, v0),
                        color: color_at(xa, y0),
                    },
                    Vertex {
                        pos: pos2(xb, y0),
                        uv: pos2(ub, v0),
                        color: color_at(xb, y0),
                    },
                    Vertex {
                        pos: pos2(xa, y1),
                        uv: pos2(ua, v1),
                        color: color_at(xa, y1),
                    },
                    Vertex {
                        pos: pos2(xb, y1),
                        uv: pos2(ub, v1),
                        color: color_at(xb, y1),
                    },
                ]);
            }
        }
        return;
    }

    // Fallback for any unexpected non-quad layout geometry: direct per-vertex color sweep.
    let idx_offset = out.vertices.len() as u32;
    out.indices
        .extend(src_mesh.indices.iter().map(|&idx| idx + idx_offset));
    out.vertices.reserve(src_mesh.vertices.len());
    for v in &src_mesh.vertices {
        let scaled_pos = pivot + (raw_row_origin + v.pos.to_vec2() - pivot) * scale;
        out.vertices.push(Vertex {
            pos: scaled_pos,
            uv: pos2(v.uv.x * uv_norm.x, v.uv.y * uv_norm.y),
            color: color_at(scaled_pos.x, scaled_pos.y),
        });
    }
}

/// Paints the active Karaoke lyric line in ONE single mesh draw using sub-pixel per-vertex
/// luminous wave interpolation (zero moving `gl.scissor` pixel quantization, zero alpha-haloing).
#[allow(clippy::too_many_arguments)]
fn paint_scaled_karaoke_galley(
    painter: &egui::Painter,
    galley: &egui::Galley,
    line: &LyricLine,
    word_char_counts: &[usize],
    total_word_chars: usize,
    next_time: Option<f64>,
    smooth_pos: f64,
    text_origin: Pos2,
    pivot: Pos2,
    scale: f32,
    bright_rgb: Color32,
    line_alpha: f32,
    viewport: Rect,
    uv_norm: Vec2,
) {
    if line_alpha <= 0.003 || galley.is_empty() {
        return;
    }

    let unsung_alpha = (line_alpha * 0.42).max(line_alpha.min(0.38));
    let total_w: f32 = galley
        .rows
        .iter()
        .map(|row| row.rect().width().max(1.0))
        .sum();
    if total_w <= 0.5 {
        return;
    }

    let target_px = karaoke_target_px(
        galley,
        line,
        word_char_counts,
        total_word_chars,
        next_time,
        smooth_pos,
        total_w,
    );
    let frac = (target_px / total_w).clamp(0.0, 1.0);
    // Sweep virtual distance from `-half_f` (100% unsung) to `total_w + half_f` (100% sung)
    // so the luminous edge enters and exits cleanly with zero sudden pop on row boundaries.
    let half_f_unscaled = KARAOKE_FEATHER_PX * 0.5;
    let sweep_dist = -half_f_unscaled + (total_w + KARAOKE_FEATHER_PX) * frac;
    let feather_scaled = KARAOKE_FEATHER_PX * scale;

    let mut mesh = Mesh::with_texture(TextureId::default());
    mesh.vertices.reserve(galley.num_vertices + 16);
    mesh.indices.reserve(galley.num_indices + 24);

    let mut row_start_px = 0.0_f32;
    for placed in &galley.rows {
        let rr = placed.rect();
        let rw = rr.width().max(1.0);
        let scaled_left = pivot.x + (text_origin.x + rr.left() - pivot.x) * scale;
        let row_sweep_local = sweep_dist - row_start_px;
        let sweep_x = scaled_left + row_sweep_local * scale;

        build_scaled_karaoke_row_mesh(
            placed,
            text_origin,
            pivot,
            scale,
            bright_rgb,
            unsung_alpha,
            line_alpha,
            sweep_x,
            feather_scaled,
            viewport,
            uv_norm,
            &mut mesh,
        );
        row_start_px += rw;
    }

    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// Renders the right-hand Apple Music Depth-Focus Synced & Karaoke Lyrics column.
pub fn render_lyrics_column(
    ui: &mut Ui,
    rect: Rect,
    props: LyricsColumnProps<'_>,
) -> LyricsColumnAction {
    let mut action = LyricsColumnAction::default();
    let s = tr(props.lang);
    let mut lyr_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));

    if props.lyrics_busy {
        lyr_ui.add_space(rect.height() * 0.36);
        lyr_ui.vertical_centered(|ui| {
            let (sr, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            paint_spinner(ui.painter(), sr.center(), 11.0, props.time, props.accent);
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(s.lyrics_searching)
                    .font(regular(14.0))
                    .color(NP_TEXT_SECONDARY),
            );
        });
        return action;
    }

    let Some(lyr) = props.lyrics else {
        lyr_ui.add_space(rect.height() * 0.36);
        lyr_ui.vertical_centered(|ui| {
            let msg = match props.lyrics_error {
                Some("No lyrics found for this track") | None => s.lyrics_not_found,
                Some(other) => other,
            };
            ui.label(
                egui::RichText::new(msg)
                    .font(semibold(16.0))
                    .color(NP_TEXT_MUTED),
            );
            ui.add_space(12.0);
            if chip_toggle(ui, s.lyrics_retry, false, props.accent).clicked() {
                action.fetch_lyrics = true;
                action.fetch_lyrics_force = true;
            }
        });
        return action;
    };

    if lyr.instrumental {
        lyr_ui.add_space(rect.height() * 0.38);
        lyr_ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(s.lyrics_instrumental)
                    .font(bold(22.0))
                    .color(NP_TEXT_SECONDARY),
            );
        });
        return action;
    }

    if !lyr.synced.is_empty() {
        render_synced_depth_lyrics(&mut lyr_ui, rect, lyr, &props, &mut action);
    } else if let Some(ref plain) = lyr.plain {
        render_plain_lyrics(&mut lyr_ui, rect, lyr, plain, props.lang, props.accent);
    }

    action
}

/// Returns a guaranteed finite end timestamp for any lyric line (including background rows
/// whose upstream omitted `duration`), preventing untimed background vocals from staying
/// active or holding 60fps pacing indefinitely.
fn finite_line_end_secs(line: &LyricLine) -> f64 {
    if let Some(end) = line
        .end_secs
        .filter(|&e| e.is_finite() && e > line.time_secs + 0.05)
    {
        return end;
    }
    if let Some(last_w) = line.words.last() {
        let w_end = last_w.time_secs + last_w.duration_secs;
        if w_end.is_finite() && w_end > line.time_secs + 0.05 {
            return w_end;
        }
    }
    let natural = if line.is_background {
        (line.text.chars().count() as f64 * 0.13).clamp(1.8, 5.0)
    } else {
        (line.text.chars().count() as f64 * 0.13).clamp(2.8, 7.5)
    };
    line.time_secs + natural
}

/// Detects an active instrumental intro or mid-song interlude (`>= 5.0s`) and returns
/// `(upcoming_line_idx, progress_0_to_1)` for subtle 3-dot breathing indicator rendering.
fn active_interlude_progress(
    lines: &[LyricLine],
    active_idx: Option<usize>,
    effective_pos: f64,
) -> Option<(usize, f32)> {
    if lines.is_empty() {
        return None;
    }
    let Some(idx) = active_idx else {
        let t0 = lines[0].time_secs;
        if t0 >= INTERLUDE_MIN_GAP_SECS && effective_pos >= 0.4 && effective_pos < t0 - 0.25 {
            let frac = ((effective_pos - 0.4) / (t0 - 0.65).max(0.5)).clamp(0.0, 1.0) as f32;
            return Some((0, frac));
        }
        return None;
    };

    // Compute the latest vocal completion time across the active lead row and any
    // accompanying background rows overlapping it, then locate the next future vocal row.
    let mut cur_end = finite_line_end_secs(&lines[idx]);
    let mut next_future_idx: Option<usize> = None;
    for (j, cand) in lines.iter().enumerate().skip(idx + 1) {
        if cand.time_secs <= cur_end + 0.25 {
            cur_end = cur_end.max(finite_line_end_secs(cand));
        } else {
            next_future_idx = Some(j);
            break;
        }
    }
    let next_idx = next_future_idx?;
    let next_start = lines[next_idx].time_secs;
    let gap = next_start - cur_end;
    if gap >= INTERLUDE_MIN_GAP_SECS
        && effective_pos >= cur_end + 0.35
        && effective_pos < next_start - 0.25
    {
        let frac =
            ((effective_pos - cur_end - 0.35) / (gap - 0.60).max(0.5)).clamp(0.0, 1.0) as f32;
        return Some((next_idx, frac));
    }
    None
}

/// Computes exact wall-clock seconds until the next lyric boundary (line entry or background
/// vocal transition) so Karaoke-OFF playback wakes only when needed.
fn next_lyric_wake_secs(lines: &[LyricLine], effective_pos: f64, speed: f32) -> Option<f64> {
    let rate = f64::from(speed.clamp(0.5, 2.0));
    let mut soonest = f64::INFINITY;
    for line in lines {
        let enter_at = (line.time_secs - 0.14).max(0.0);
        if enter_at > effective_pos + 0.01 {
            soonest = soonest.min(enter_at - effective_pos);
            break;
        }
        if line.is_background {
            let exit_at = finite_line_end_secs(line) + 0.20;
            if exit_at > effective_pos + 0.01 {
                soonest = soonest.min(exit_at - effective_pos);
            }
        }
    }
    if soonest.is_finite() {
        Some((soonest / rate).clamp(0.04, 5.0))
    } else {
        None
    }
}

fn paint_interlude_dots(
    painter: &egui::Painter,
    anchor: Pos2,
    progress: f32,
    time: f64,
    bright_rgb: Color32,
    viewport: Rect,
) {
    let dissolve = vertical_edge_dissolve(anchor.y, viewport);
    if dissolve <= 0.01 {
        return;
    }
    let pulse = 0.5 + 0.5 * ((time * 2.6).sin() as f32);
    for dot in 0..3usize {
        let seg_lo = dot as f32 / 3.0;
        let seg_hi = (dot + 1) as f32 / 3.0;
        let fill = ((progress - seg_lo) / (seg_hi - seg_lo)).clamp(0.0, 1.0);
        let alpha = ((0.24 + 0.66 * fill) * (0.86 + 0.14 * pulse) * dissolve).clamp(0.0, 1.0);
        let r = 3.8 + 1.4 * fill;
        let cx = anchor.x + dot as f32 * 14.0;
        painter.circle_filled(pos2(cx, anchor.y), r, bright_rgb.gamma_multiply(alpha));
    }
}

fn render_synced_depth_lyrics(
    lyr_ui: &mut Ui,
    rect: Rect,
    lyr: &TrackLyrics,
    props: &LyricsColumnProps<'_>,
    action: &mut LyricsColumnAction,
) {
    let s = tr(props.lang);
    let smooth_pos = smooth_playback_position(
        lyr_ui.ctx(),
        lyr.track_id,
        props.position_secs,
        props.time,
        props.is_playing,
        props.playback_speed,
    );
    let sync_offset = f64::from(props.sync_offset_secs.clamp(-30.0, 30.0));
    let effective_pos = (smooth_pos + sync_offset).max(0.0);
    // Primary focal line prefers lead vocals; falls back to any line if only background started.
    let active_idx = lyr
        .synced
        .iter()
        .rposition(|l| !l.is_background && l.time_secs <= effective_pos + 0.14)
        .or_else(|| {
            lyr.synced
                .iter()
                .rposition(|l| l.time_secs <= effective_pos + 0.14)
        });
    let interlude = if props.karaoke_enabled {
        active_interlude_progress(&lyr.synced, active_idx, effective_pos)
    } else {
        None
    };

    let avail_w = (rect.width() - 12.0).max(120.0);
    let text_max_w = (avail_w - ROW_PAD_X * 2.0).max(80.0);
    let cache = get_or_build_layout_cache(lyr_ui, lyr, text_max_w);

    let viewport_h = rect.height().max(200.0);
    let top_pad = viewport_h * FOCAL_ANCHOR_RATIO;
    let bottom_pad = viewport_h * 0.56;
    let footer_h = if lyr.source.is_some() { 42.0 } else { 0.0 };
    let total_content_h = top_pad + cache.total_rows_h + footer_h + bottom_pad;
    let max_off = (total_content_h - viewport_h).max(0.0);

    // Exact auto-scroll target is known BEFORE ScrollArea::show (zero 1-frame lag!).
    // During a song's intro (`active_idx == None`), pre-center on line 0 (top of track)
    // so switching to a new track ALWAYS snaps cleanly to the start instead of carrying
    // over the previous track's mid-song ScrollArea offset.
    let target_idx = active_idx.unwrap_or(0);
    let desired_tgt = cache.row_tops.get(target_idx).and_then(|&top| {
        let slot_h = cache.rows.get(target_idx)?.slot_height;
        let center_rel = top_pad + top + slot_h * 0.5;
        Some((center_rel - viewport_h * FOCAL_ANCHOR_RATIO).clamp(0.0, max_off))
    });
    let initial_target = desired_tgt.unwrap_or(0.0);

    // Fixed-ID scroll metadata (O(1) memory across unlimited tracks; explicit `needs_reset`
    // flag forces `ScrollArea` back to the top on every track change / replay).
    let scroll_id = Id::new("motly_np_giant_lyrics_slot");
    let meta_id = Id::new(SCROLL_META_ID);
    let mut meta = lyr_ui
        .ctx()
        .data(|d| d.get_temp::<LyricsScrollMeta>(meta_id))
        .filter(|m| m.track_id == lyr.track_id)
        .unwrap_or(LyricsScrollMeta {
            track_id: lyr.track_id,
            manual_until: 0.0,
            cur_off: initial_target,
            last_anim_time: props.time,
            needs_reset: true,
        });

    let pointer_inside = lyr_ui.rect_contains_pointer(rect);
    let user_scrolled = pointer_inside
        && lyr_ui
            .ctx()
            .input(|i| i.raw_scroll_delta.y.abs() > 0.1 || i.pointer.primary_down());
    if user_scrolled && !meta.needs_reset {
        meta.manual_until = props.time + 4.5;
    }
    let auto_scroll_allowed = props.time >= meta.manual_until && desired_tgt.is_some();
    let prev_off = meta.cur_off;

    let mut sa = ScrollArea::vertical()
        .id_salt(scroll_id)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false]);

    let mut scroll_animating = false;
    if meta.needs_reset {
        sa = sa.vertical_scroll_offset(initial_target.max(0.0));
    } else if auto_scroll_allowed {
        if let Some(tgt) = desired_tgt {
            let diff = tgt - prev_off;
            if diff.abs() > 0.25 {
                let dt = scroll_step_dt(props.time, meta.last_anim_time);
                // Smooth Apple Music exponential ease (8.5 rad/s -> silky 60 FPS glide)
                let k = 1.0 - (-dt * 8.5).exp();
                let next_off = (prev_off + diff * k).max(0.0);
                sa = sa.vertical_scroll_offset(next_off);
                scroll_animating = true;
            } else if diff.abs() > 0.01 {
                sa = sa.vertical_scroll_offset(tgt.max(0.0));
            }
        }
    }

    let karaoke_on = props.karaoke_enabled;
    let bright_rgb = lerp_color(Color32::WHITE, props.accent, 0.10);
    let mut row_animating = false;

    let out = sa.show(lyr_ui, |ui| {
        ui.add_space(top_pad);
        let (rows_rect, _) =
            ui.allocate_exact_size(vec2(avail_w, cache.total_rows_h), Sense::hover());
        let rows_origin_y = rows_rect.top();
        let viewport = rect;

        // O(log N) viewport culling: find strictly visible lyric rows with generous 72px margin
        let vis_top_rel = (viewport.top() - 72.0 - rows_origin_y).max(0.0);
        let vis_bot_rel = (viewport.bottom() + 72.0 - rows_origin_y).max(0.0);
        let first_vis = cache
            .row_tops
            .partition_point(|&top| top < vis_top_rel)
            .saturating_sub(1);
        let last_vis = cache
            .row_tops
            .partition_point(|&top| top <= vis_bot_rel)
            .min(cache.rows.len());

        // Step A: fetch all visible galleys FIRST (100% GalleyCache hit in steady state)
        // so `font_image_size()` below reflects any first-frame atlas growth!
        struct VisibleDraw<'a> {
            idx: usize,
            line: &'a LyricLine,
            cached_row: &'a CachedLyricRow,
            row_rect: Rect,
            text_origin: Pos2,
            pivot: Pos2,
            galley: Arc<egui::Galley>,
            style: DepthFocusStyle,
            act_t: f32,
            is_active: bool,
            is_rtl: bool,
            hover_t: f32,
        }

        let mut visible_draws = Vec::with_capacity(last_vis.saturating_sub(first_vis));

        for i in first_vis..last_vis {
            let cached_row = &cache.rows[i];
            let line = &lyr.synced[i];
            let top_y = rows_origin_y + cache.row_tops[i];
            let row_rect = Rect::from_min_size(
                pos2(rows_rect.left(), top_y),
                vec2(avail_w, cached_row.slot_height),
            );
            if row_rect.bottom() < viewport.top() - 48.0
                || row_rect.top() > viewport.bottom() + 48.0
            {
                continue;
            }

            let bg_window_active = line.is_background
                && effective_pos + 0.14 >= line.time_secs
                && effective_pos <= finite_line_end_secs(line) + 0.20;
            let is_active = active_idx == Some(i) || bg_window_active;
            // Slot-indexed ID (independent of track_id) caps AnimationManager entries to O(lines)
            // instead of growing unboundedly across tracks over long sessions.
            let row_id = Id::new(("motly_lyr_row_slot", i));
            let row_resp = ui
                .interact(row_rect, row_id, Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let hovered = row_resp.hovered();

            let act_raw = anim_bool(ui.ctx(), row_id.with("act"), is_active, 0.42);
            let hover_raw = anim_bool(ui.ctx(), row_id.with("hov"), hovered, 0.16);
            if (act_raw > 0.005 && act_raw < 0.995) || (hover_raw > 0.005 && hover_raw < 0.995) {
                row_animating = true;
            }
            let act_t = ease_out_cubic(act_raw);
            let hover_t = ease_out_cubic(hover_raw);

            if row_resp.clicked() {
                // Seek to the audible audio timestamp matching this lyric line under current offset.
                action.seek_secs = Some((line.time_secs - sync_offset).max(0.0));
                meta.manual_until = 0.0;
                ui.ctx().data_mut(|d| {
                    d.remove_temp::<SmoothLyricsClock>(Id::new(PLL_CLOCK_ID));
                });
            }
            let sync_line_lbl = match props.lang {
                Language::Vietnamese => "Khớp dòng này vào lúc này",
                Language::German => "Diese Zeile jetzt synchronisieren",
                Language::Russian => "Синхронизировать эту строку с текущим моментом",
                Language::Spanish => "Sincronizar esta línea con ahora",
                Language::ChineseSimplified => "将此行同步到当前进度",
                Language::English => "Sync this line to now",
            };
            let reset_sync_lbl = match props.lang {
                Language::Vietnamese => "Đặt lại độ lệch lời (0.0s)",
                Language::German => "Sync-Versatz zurücksetzen (0.0s)",
                Language::Russian => "Сбросить сдвиг текста (0.0s)",
                Language::Spanish => "Restablecer desfase (0.0s)",
                Language::ChineseSimplified => "重置歌词偏移 (0.0s)",
                Language::English => "Reset lyrics sync (0.0s)",
            };
            row_resp.context_menu(|ui| {
                if ui.button(sync_line_lbl).clicked() {
                    let new_off = (line.time_secs - smooth_pos).clamp(-30.0, 30.0) as f32;
                    action.set_sync_offset = Some(new_off);
                    meta.manual_until = 0.0;
                    ui.close();
                }
                if props.sync_offset_secs.abs() >= 0.01 && ui.button(reset_sync_lbl).clicked() {
                    action.set_sync_offset = Some(0.0);
                    meta.manual_until = 0.0;
                    ui.close();
                }
                if ui.button(s.lyrics_copy_line).clicked() {
                    ui.ctx().copy_text(line.text.clone());
                    ui.close();
                }
            });

            let mut style = compute_depth_focus(row_rect.center().y, viewport, act_t, hover_t);
            if cached_row.is_background {
                style.alpha = (style.alpha * 0.78).clamp(0.0, 0.92);
            }
            let galley = Arc::clone(&cached_row.galley);
            let text_top = row_rect.top() + (cached_row.slot_height - cached_row.text_height) * 0.5;
            let right_duet = cache.has_duet && cached_row.singer == Some(2) && !cached_row.is_rtl;
            let (text_origin, pivot) = if right_duet {
                let right_edge = row_rect.right() - ROW_PAD_X;
                let ox = (right_edge - cached_row.text_width).max(row_rect.left() + ROW_PAD_X);
                (pos2(ox, text_top), pos2(right_edge, row_rect.center().y))
            } else {
                let ox = row_rect.left() + ROW_PAD_X;
                (pos2(ox, text_top), pos2(ox, row_rect.center().y))
            };

            visible_draws.push(VisibleDraw {
                idx: i,
                line,
                cached_row,
                row_rect,
                text_origin,
                pivot,
                galley,
                style,
                act_t,
                is_active,
                is_rtl: cached_row.is_rtl,
                hover_t,
            });
        }

        // Step B: read authoritative font atlas size AFTER all layout_job calls
        let font_tex_size = ui.ctx().fonts(|f| f.font_image_size());
        let uv_norm = vec2(
            1.0 / font_tex_size[0].max(1) as f32,
            1.0 / font_tex_size[1].max(1) as f32,
        );

        // Draw farther rows first so the scaled focal/active row sits cleanly on top
        visible_draws.sort_by(|a, b| {
            a.style
                .proximity
                .partial_cmp(&b.style.proximity)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let painter = ui.painter();
        if let Some((upcoming_idx, frac)) = interlude {
            if let Some(&up_top) = cache.row_tops.get(upcoming_idx) {
                let dots_y = rows_origin_y + up_top - 14.0;
                if dots_y >= viewport.top() && dots_y <= viewport.bottom() {
                    paint_interlude_dots(
                        painter,
                        pos2(rows_rect.left() + ROW_PAD_X + 6.0, dots_y),
                        frac,
                        props.time,
                        bright_rgb,
                        viewport,
                    );
                }
            }
        }
        for item in &visible_draws {
            if item.hover_t > 0.01 && !item.is_active {
                let edge_fade = vertical_edge_dissolve(item.row_rect.center().y, viewport);
                let pill_a = (20.0 * item.hover_t * edge_fade).round() as u8;
                if pill_a > 0 {
                    painter.rect_filled(
                        item.row_rect,
                        CornerRadius::same(10),
                        Color32::from_rgba_unmultiplied(255, 255, 255, pill_a),
                    );
                }
            }

            if item.is_active && karaoke_on && !item.is_rtl {
                let next_time = lyr.synced.get(item.idx + 1).map(|n| n.time_secs);
                paint_scaled_karaoke_galley(
                    painter,
                    &item.galley,
                    item.line,
                    &item.cached_row.word_char_counts,
                    item.cached_row.total_word_chars,
                    next_time,
                    effective_pos,
                    item.text_origin,
                    item.pivot,
                    item.style.scale,
                    bright_rgb,
                    item.style.alpha,
                    viewport,
                    uv_norm,
                );
            } else {
                let tint = lerp_color(Color32::WHITE, bright_rgb, item.act_t);
                paint_scaled_galley(
                    painter,
                    &item.galley,
                    item.text_origin,
                    item.pivot,
                    item.style.scale,
                    tint,
                    item.style.alpha,
                    viewport,
                    uv_norm,
                );
            }
        }

        if let Some(ref src) = lyr.source {
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.add_space(ROW_PAD_X);
                let mode_tag = if !karaoke_on {
                    "Synced"
                } else {
                    match lyr.precision {
                        SyncPrecision::Syllable => "Syllable Karaoke",
                        SyncPrecision::Word => "Word Karaoke",
                        SyncPrecision::Line | SyncPrecision::Plain => "Karaoke",
                    }
                };
                ui.label(
                    egui::RichText::new(format!("{mode_tag} · {src}"))
                        .font(regular(11.5))
                        .color(with_alpha(Color32::WHITE, 0.55)),
                );
            });
        }

        ui.add_space(bottom_pad);
    });

    if !lyr.synced.is_empty() {
        meta.needs_reset = false;
    }
    meta.cur_off = out.state.offset.y;
    meta.last_anim_time = props.time;
    lyr_ui.ctx().data_mut(|d| d.insert_temp(meta_id, meta));

    // Smooth 60 FPS frame pacing for focused Synced Lyrics playback (both Karaoke ON & OFF),
    // dropping to 30 FPS / line-boundary sleep when unfocused and 0 Hz when paused or hidden.
    let focused = lyr_ui.ctx().input(|i| i.focused);
    let karaoke_sweep_active = props.is_playing
        && karaoke_on
        && active_idx.is_some_and(|idx| {
            let line = &lyr.synced[idx];
            let next_t = lyr.synced.get(idx + 1).map(|n| n.time_secs);
            karaoke_line_progress(line, next_t, effective_pos) < 0.998
        });
    let bg_karaoke_active = props.is_playing
        && karaoke_on
        && lyr.synced.iter().any(|l| {
            l.is_background
                && effective_pos + 0.14 >= l.time_secs
                && effective_pos <= finite_line_end_secs(l) + 0.05
        });
    let interlude_active = props.is_playing && karaoke_on && interlude.is_some();
    let needs_smooth = should_smooth_pace_lyrics(
        props.is_playing,
        focused,
        !lyr.synced.is_empty(),
        scroll_animating,
        row_animating,
        karaoke_sweep_active,
        bg_karaoke_active,
        interlude_active,
    );

    action.needs_smooth_pacing = needs_smooth;
    if needs_smooth {
        let frame_ms = if props.is_playing && !focused { 33 } else { 13 };
        lyr_ui
            .ctx()
            .request_repaint_after(std::time::Duration::from_millis(frame_ms));
    } else if props.is_playing {
        if let Some(wait_secs) =
            next_lyric_wake_secs(&lyr.synced, effective_pos, props.playback_speed)
        {
            action.next_wake_secs = Some(wait_secs);
            lyr_ui
                .ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(wait_secs));
        }
    }
}

fn render_plain_lyrics(
    lyr_ui: &mut Ui,
    rect: Rect,
    lyr: &TrackLyrics,
    plain: &str,
    lang: Language,
    accent: Color32,
) {
    let s = tr(lang);
    let viewport_h = rect.height().max(200.0);
    let avail_w = (rect.width() - 24.0).max(120.0);
    let cache = get_or_build_plain_layout_cache(lyr_ui, lyr.track_id, plain, avail_w);

    let plain_track_key = Id::new(PLAIN_TRACK_ID);
    let reset_plain = lyr_ui.ctx().data_mut(|d| {
        let prev = d.get_temp::<u64>(plain_track_key);
        if prev != Some(lyr.track_id) {
            d.insert_temp(plain_track_key, lyr.track_id);
            true
        } else {
            false
        }
    });
    let mut sa = ScrollArea::vertical()
        .id_salt("motly_np_lyrics_plain_slot")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false]);
    if reset_plain {
        sa = sa.vertical_scroll_offset(0.0);
    }
    sa.show(lyr_ui, |ui| {
        ui.add_space(viewport_h * 0.14);
        let (rows_rect, _) =
            ui.allocate_exact_size(vec2(avail_w, cache.total_rows_h), Sense::hover());
        let rows_origin_y = rows_rect.top();

        // O(log N) viewport culling on cached plain-lyrics layout rows (zero per-frame re-shaping).
        let vis_top_rel = (rect.top() - 48.0 - rows_origin_y).max(0.0);
        let vis_bot_rel = (rect.bottom() + 48.0 - rows_origin_y).max(0.0);
        let first_vis = cache
            .row_tops
            .partition_point(|&top| top < vis_top_rel)
            .saturating_sub(1);
        let last_vis = cache
            .row_tops
            .partition_point(|&top| top <= vis_bot_rel)
            .min(cache.rows.len());

        let mut visible = Vec::with_capacity(last_vis.saturating_sub(first_vis));
        for i in first_vis..last_vis {
            let row = &cache.rows[i];
            let Some(ref cached_galley) = row.galley else {
                continue;
            };
            let top_y = rows_origin_y + cache.row_tops[i];
            let row_rect = Rect::from_min_size(
                pos2(rows_rect.left(), top_y),
                vec2(avail_w, row.slot_height),
            );
            if row_rect.bottom() < rect.top() - 32.0 || row_rect.top() > rect.bottom() + 32.0 {
                continue;
            }
            let galley = Arc::clone(cached_galley);
            visible.push((row_rect, row.text_height, galley));
        }

        let font_tex_size = ui.ctx().fonts(|f| f.font_image_size());
        let uv_norm = vec2(
            1.0 / font_tex_size[0].max(1) as f32,
            1.0 / font_tex_size[1].max(1) as f32,
        );
        let painter = ui.painter();
        for (row_rect, text_h, galley) in &visible {
            let pivot = pos2(row_rect.left() + ROW_PAD_X, row_rect.center().y);
            let style = compute_depth_focus(row_rect.center().y, rect, 0.35, 0.0);
            let text_origin = pos2(
                row_rect.left() + ROW_PAD_X,
                row_rect.top() + (row_rect.height() - *text_h) * 0.5,
            );
            paint_scaled_galley(
                painter,
                galley,
                text_origin,
                pivot,
                (style.scale * 0.96).clamp(0.82, 1.04),
                Color32::WHITE,
                (style.alpha * 1.15).clamp(0.18, 0.90),
                rect,
                uv_norm,
            );
        }

        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(ROW_PAD_X);
            if chip_toggle(ui, s.lyrics_copy, false, accent).clicked() {
                ui.ctx().copy_text(plain.to_owned());
            }
            if let Some(ref src) = lyr.source {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(format!("Lyrics · {src}"))
                        .font(regular(11.5))
                        .color(with_alpha(Color32::WHITE, 0.34)),
                );
            }
        });
        ui.add_space(viewport_h * 0.30);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::lyrics::LyricWord;

    #[test]
    fn smooth_clock_never_steps_backwards_on_audio_jitter_but_snaps_on_seek() {
        let track_id = 42;
        let mut clock = advance_smooth_clock(None, track_id, 10.0, 100.0, true, 1.0);
        assert!((clock.visual_pos - 10.0).abs() < 1e-6);

        // Advance smoothly across 15 frames (240ms) without a new audio tick
        for step in 1..=15 {
            let now = 100.0 + f64::from(step) * 0.016;
            let next = advance_smooth_clock(Some(clock), track_id, 10.0, now, true, 1.0);
            assert!(
                next.visual_pos >= clock.visual_pos,
                "visual clock must never step backwards during extrapolation"
            );
            clock = next;
        }
        assert!(clock.visual_pos > 10.20);

        // Late watcher tick arrives reporting slightly behind extrapolated visual_pos (10.17s)
        let after_jitter = advance_smooth_clock(Some(clock), track_id, 10.17, 100.256, true, 1.0);
        assert!(
            after_jitter.visual_pos >= clock.visual_pos,
            "visual clock must never jump backward on minor audio snapshot jitter"
        );

        // Explicit user seek forward (+12s) snaps immediately
        let after_seek_fwd =
            advance_smooth_clock(Some(after_jitter), track_id, 22.5, 100.272, true, 1.0);
        assert!((after_seek_fwd.visual_pos - 22.5).abs() < 1e-6);

        // Explicit user seek backward (-10s) snaps immediately
        let after_seek_back =
            advance_smooth_clock(Some(after_seek_fwd), track_id, 5.0, 100.288, true, 1.0);
        assert!((after_seek_back.visual_pos - 5.0).abs() < 1e-6);

        // Pause snaps cleanly to exact snapshot
        let paused =
            advance_smooth_clock(Some(after_seek_back), track_id, 5.12, 100.304, false, 1.0);
        assert!((paused.visual_pos - 5.12).abs() < 1e-6);
    }

    #[test]
    fn depth_focus_peaks_at_focal_center_and_dissolves_to_zero_at_edges() {
        let viewport = Rect::from_min_max(pos2(0.0, 100.0), pos2(500.0, 700.0));
        let focal_y = viewport.top() + viewport.height() * FOCAL_ANCHOR_RATIO;

        let center_active = compute_depth_focus(focal_y, viewport, 1.0, 0.0);
        let near_inactive = compute_depth_focus(focal_y + 90.0, viewport, 0.0, 0.0);
        let far_inactive = compute_depth_focus(focal_y + 290.0, viewport, 0.0, 0.0);

        assert!((center_active.scale - MAX_DEPTH_SCALE).abs() < 0.01);
        assert!(center_active.scale > near_inactive.scale);
        assert!(near_inactive.scale > far_inactive.scale);
        assert!(far_inactive.scale >= MIN_DEPTH_SCALE - 0.001);

        assert!(center_active.alpha > near_inactive.alpha);
        assert!(near_inactive.alpha > far_inactive.alpha);

        // Edge dissolve reaches 0.0 at viewport edges and 1.0 in the focal interior
        assert!(vertical_edge_dissolve(viewport.top(), viewport) < 0.001);
        assert!(vertical_edge_dissolve(viewport.bottom(), viewport) < 0.001);
        assert!(vertical_edge_dissolve(focal_y, viewport) > 0.99);
    }

    #[test]
    fn karaoke_progress_tracks_word_and_line_timings_monotonically() {
        let word_line = LyricLine {
            time_secs: 10.0,
            end_secs: Some(12.0),
            text: "Hello world".into(),
            words: vec![
                LyricWord {
                    time_secs: 10.0,
                    duration_secs: 1.0,
                    text: "Hello ".into(),
                },
                LyricWord {
                    time_secs: 11.0,
                    duration_secs: 1.0,
                    text: "world".into(),
                },
            ],
            is_background: false,
            singer: None,
        };
        let p0 = karaoke_line_progress(&word_line, Some(13.0), 10.0);
        let p1 = karaoke_line_progress(&word_line, Some(13.0), 10.5);
        let p2 = karaoke_line_progress(&word_line, Some(13.0), 11.5);
        let p3 = karaoke_line_progress(&word_line, Some(13.0), 12.2);
        assert!(p0 <= p1 && p1 < p2 && p2 < p3);
        assert!((p3 - 1.0).abs() < 1e-4);

        let plain_line = LyricLine {
            time_secs: 20.0,
            end_secs: None,
            text: "Synced line with natural singing length".into(),
            words: Vec::new(),
            is_background: false,
            singer: None,
        };
        assert!((karaoke_line_progress(&plain_line, Some(24.0), 22.0) - 0.5).abs() < 1e-4);

        // Long instrumental break (20s gap) finishes sweeping in natural vocal duration instead of crawling
        let after_bridge = karaoke_line_progress(&plain_line, Some(45.0), 28.0);
        assert!((after_bridge - 1.0).abs() < 1e-4);

        // Smooth analog glow curve transitions continuously across the feather width
        let g_left = karaoke_glow_t(80.0, 100.0, KARAOKE_FEATHER_PX);
        let g_mid = karaoke_glow_t(100.0, 100.0, KARAOKE_FEATHER_PX);
        let g_right = karaoke_glow_t(120.0, 100.0, KARAOKE_FEATHER_PX);
        assert!((g_left - 1.0).abs() < 1e-4);
        assert!((g_mid - 0.5).abs() < 1e-4);
        assert!(g_right.abs() < 1e-4);
    }

    #[test]
    fn precomputed_word_char_counts_are_utf8_safe_for_vietnamese_cjk_and_emoji() {
        let line = LyricLine {
            time_secs: 1.0,
            end_secs: Some(4.0),
            text: "Lạc Trôi 夜に駆ける 🌸".into(),
            words: vec![
                LyricWord {
                    time_secs: 1.0,
                    duration_secs: 1.0,
                    text: "Lạc ".into(),
                },
                LyricWord {
                    time_secs: 2.0,
                    duration_secs: 1.0,
                    text: "夜に駆ける ".into(),
                },
                LyricWord {
                    time_secs: 3.0,
                    duration_secs: 1.0,
                    text: "🌸".into(),
                },
            ],
            is_background: false,
            singer: Some(1),
        };
        let (counts, total) = precompute_word_char_counts(&line);
        assert_eq!(counts, vec![4, 6, 1]);
        assert_eq!(total, 11);
        let (filled_mid, tot) =
            karaoke_word_char_progress_cached(&line, &counts, total, 2.5).unwrap();
        assert_eq!(tot, 11);
        assert!((filled_mid - 7.0).abs() < 1e-6);
    }

    #[test]
    fn event_driven_pacing_and_interlude_dots_compute_exact_timings() {
        let lines = vec![
            LyricLine {
                time_secs: 10.0,
                end_secs: Some(13.0),
                text: "First".into(),
                words: Vec::new(),
                is_background: false,
                singer: Some(1),
            },
            LyricLine {
                time_secs: 22.0,
                end_secs: Some(25.0),
                text: "Second".into(),
                words: Vec::new(),
                is_background: false,
                singer: Some(2),
            },
        ];
        // Intro interlude before first line
        assert!(active_interlude_progress(&lines, None, 4.0).is_some());
        // Mid-song instrumental break (13.0 -> 22.0 = 9s gap)
        let mid = active_interlude_progress(&lines, Some(0), 17.5).expect("interlude active");
        assert_eq!(mid.0, 1);
        assert!(mid.1 > 0.3 && mid.1 < 0.7);
        // Next wake seconds shrinks proportionally at 2.0x speed
        let wake_1x = next_lyric_wake_secs(&lines, 18.0, 1.0).unwrap();
        let wake_2x = next_lyric_wake_secs(&lines, 18.0, 2.0).unwrap();
        assert!((wake_1x - 3.86).abs() < 0.05);
        assert!((wake_2x - 1.93).abs() < 0.05);

        // Interlude still fires when an expired background row sits between two verses
        let with_bg = vec![
            lines[0].clone(),
            LyricLine {
                time_secs: 11.0,
                end_secs: None, // untimed background row must still expire finitely
                text: "(Ooh)".into(),
                words: Vec::new(),
                is_background: true,
                singer: Some(1),
            },
            lines[1].clone(),
        ];
        assert!(finite_line_end_secs(&with_bg[1]) < 15.0);
        let mid_bg = active_interlude_progress(&with_bg, Some(0), 17.5).expect("interlude past bg");
        assert_eq!(mid_bg.0, 2);

        // Smooth clock re-anchors cleanly onto fresh snapshot after a scheduled sparse sleep
        let c0 = advance_smooth_clock(None, 7, 9.56, 100.0, true, 1.0);
        let c1 = advance_smooth_clock(Some(c0), 7, 9.86, 100.30, true, 1.0);
        assert!(
            (c1.visual_pos - 9.86).abs() < 1e-6,
            "sparse wake after 0.30s sleep must re-anchor instead of lagging at 9.67s"
        );
    }

    #[test]
    fn clear_lyrics_layout_cache_preserves_scroll_and_clock_state() {
        let ctx = egui::Context::default();
        let meta = LyricsScrollMeta {
            track_id: 42,
            manual_until: 120.0,
            cur_off: 315.5,
            last_anim_time: 100.0,
            needs_reset: false,
        };
        let clock = SmoothLyricsClock {
            track_id: 42,
            visual_pos: 18.25,
            last_frame_time: 100.0,
            last_snap_pos: 18.0,
            last_snap_time: 99.75,
        };
        ctx.data_mut(|d| {
            d.insert_temp(
                Id::new(LAYOUT_CACHE_ID),
                Arc::new(LyricsLayoutCache::default()),
            );
            d.insert_temp(
                Id::new(PLAIN_LAYOUT_CACHE_ID),
                Arc::new(PlainLyricsLayoutCache::default()),
            );
            d.insert_temp(Id::new(SCROLL_META_ID), meta);
            d.insert_temp(Id::new(PLAIN_TRACK_ID), 42_u64);
            d.insert_temp(Id::new(PLL_CLOCK_ID), clock);
        });

        clear_lyrics_layout_cache(&ctx);
        ctx.data(|d| {
            assert!(d
                .get_temp::<Arc<LyricsLayoutCache>>(Id::new(LAYOUT_CACHE_ID))
                .is_none());
            assert!(d
                .get_temp::<Arc<PlainLyricsLayoutCache>>(Id::new(PLAIN_LAYOUT_CACHE_ID))
                .is_none());
            let kept_meta = d
                .get_temp::<LyricsScrollMeta>(Id::new(SCROLL_META_ID))
                .expect("scroll meta must survive font replacement");
            assert_eq!(kept_meta.track_id, 42);
            assert!((kept_meta.cur_off - 315.5).abs() < 1e-4);
            assert_eq!(d.get_temp::<u64>(Id::new(PLAIN_TRACK_ID)), Some(42));
            assert_eq!(
                d.get_temp::<SmoothLyricsClock>(Id::new(PLL_CLOCK_ID)),
                Some(clock)
            );
        });

        // Full `clear_lyrics_cache` (on Tray hide / close) still clears everything.
        clear_lyrics_cache(&ctx);
        ctx.data(|d| {
            assert!(d
                .get_temp::<LyricsScrollMeta>(Id::new(SCROLL_META_ID))
                .is_none());
            assert!(d.get_temp::<u64>(Id::new(PLAIN_TRACK_ID)).is_none());
            assert!(d
                .get_temp::<SmoothLyricsClock>(Id::new(PLL_CLOCK_ID))
                .is_none());
        });
    }

    #[test]
    fn focused_synced_lyrics_uses_steady_60fps_and_wall_clock_scroll_dt() {
        // Wall-clock scroll dt avoids first-frame jump after a 2s sleep.
        assert!((scroll_step_dt(102.0, 100.0) - 0.016).abs() < 1e-6);
        assert!((scroll_step_dt(100.016, 100.0) - 0.016).abs() < 1e-5);
        assert!((scroll_step_dt(100.0, 0.0) - 0.016).abs() < 1e-6);

        // Focused playing synced lyrics (even with Karaoke OFF) stays smooth 60 FPS.
        assert!(should_smooth_pace_lyrics(
            true, true, true, false, false, false, false, false
        ));
        // Unfocused Karaoke-OFF without active scroll sleeps between line boundaries.
        assert!(!should_smooth_pace_lyrics(
            true, false, true, false, false, false, false, false
        ));
        // Paused synced lyrics without active scroll/row motion parks at 0 Hz.
        assert!(!should_smooth_pace_lyrics(
            false, true, true, false, false, false, false, false
        ));
    }
}
