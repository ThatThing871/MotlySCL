// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! SoundCloud Web-style horizontal Wave / Stream track card (`TrackLayout::Wave`).
//!
//! Layout closely mirrors SoundCloud Web's signature stream card:
//! - Left `132×132` rounded square cover art (128px viewport-buffered texture).
//! - Right top: `36px` circular accent Play/Pause button + clickable Artist above bold Title,
//!   right-aligned localized upload age & `#Genre` pill tag.
//! - Right middle: full-width interactive 96-bar two-tone waveform with hover timestamp preview,
//!   click-to-seek (works cleanly on both the currently playing track and non-playing tracks),
//!   and crisp duration badge.
//! - Right bottom: interactive pill actions (`♥ likes`, `⧉ copy`, `+ queue`, `••• menu`) and
//!   compact right-aligned stats (`▶ plays`, `↻ reposts`, `💬 comments`).

use egui::{
    pos2, vec2, Color32, CornerRadius, CursorIcon, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};

use crate::artwork::ArtworkCache;
use crate::i18n::{tr, Language};
use crate::models::Track;
use crate::time_fmt::format_relative_upload_age;
use crate::ui::artist_links::{render_artist_links_with_menu, ArtistLinksStyle};
use crate::ui::display_text::display_text;
use crate::ui::icons::{
    paint_heart, paint_lucide, paint_pause, paint_play, LUCIDE_COPY, LUCIDE_MESSAGE_SQUARE,
    LUCIDE_PLUS, LUCIDE_REPEAT_2,
};
use crate::ui::profile_view::format_compact_count;
use crate::ui::theme::{
    bold, ease_out_cubic, format_duration_ms, format_duration_secs, glass, lerp_color,
    regular, semibold, shade, with_alpha, ui_text_muted, ui_text_primary, ui_text_secondary,
};
use crate::ui::widgets::{
    attach_like_hover, effective_track_like, paint_artwork, paint_cover_repost_badge,
    paint_cover_resume_bar, paint_liquid_glass_card, pill_button, render_track_context_menu,
    render_track_context_menu_items, text_elided, TrackRowAction,
};
use crate::waveform::{fallback_waveform_bars, WaveformCache, WAVEFORM_BARS};

const WAVE_TARGET_PITCH_PX: f32 = 3.0;
const WAVE_MIN_VISIBLE_BARS: usize = 48;
const FINE_SCRUB_MIN_DURATION_MS: u64 = 10 * 60 * 1000;
const MAX_SEEK_FRACTION: f32 = 0.995;
const WAVE_SCRUB_SLOT_KEY: &str = "motly_wave_active_scrub";

/// Single global temp slot storing the currently dragged wave card (0 bytes leaked across
/// virtualized lists because only one pointer drag can be active at once and it is removed
/// immediately on release, tab leave, layout switch, or sleep).
#[derive(Clone, Copy, Debug)]
struct ActiveWaveScrub {
    widget_id: egui::Id,
    current_frac: f32,
    last_x: f32,
    speed_divisor: f32,
}

impl Default for ActiveWaveScrub {
    fn default() -> Self {
        Self {
            widget_id: egui::Id::NULL,
            current_frac: 0.0,
            last_x: 0.0,
            speed_divisor: 1.0,
        }
    }
}

/// Returns `true` only for a genuine primary-button release on a focused window (never
/// committing a scrub aborted by Escape, focus loss, or an in-flight drag).
pub(crate) const fn should_commit_wave_scrub(
    window_focused: bool,
    escape_pressed: bool,
    primary_down: bool,
) -> bool {
    window_focused && !escape_pressed && !primary_down
}

/// Updates an active drag-scrub session for pointer position `pos` (shared between
/// continuous `dragged()` frames and the final release frame on `drag_stopped()`).
fn step_wave_scrub(
    scrub: &mut ActiveWaveScrub,
    pos: egui::Pos2,
    wave_r: Rect,
    duration_ms: u64,
    shift_held: bool,
) {
    let vertical_offset = if pos.y < wave_r.top() {
        wave_r.top() - pos.y
    } else if pos.y > wave_r.bottom() {
        pos.y - wave_r.bottom()
    } else {
        0.0
    };
    let divisor = fine_scrub_speed_divisor(duration_ms, vertical_offset, shift_held);
    let dx = pos.x - scrub.last_x;
    scrub.current_frac = advance_wave_scrub_frac(scrub.current_frac, dx, wave_r.width(), divisor);
    scrub.last_x = pos.x;
    scrub.speed_divisor = divisor;
}

/// Clears any lingering wave drag-scrub state from `egui` temp memory (called on tab leave,
/// layout change, playlist/profile close, logout, and sleep).
pub fn clear_active_scrub(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove_temp::<ActiveWaveScrub>(egui::Id::new(WAVE_SCRUB_SLOT_KEY)));
}

/// Computes an adaptive SoundCloud-Web bar count (~1 bar per 3 px: ~2 px bar + ~1 px gap)
/// clamped to `[48, WAVEFORM_BARS]` with zero per-frame allocations.
pub(crate) fn compute_visible_bar_count(width_px: f32) -> usize {
    if !width_px.is_finite() || width_px <= 0.0 {
        return WAVE_MIN_VISIBLE_BARS;
    }
    ((width_px / WAVE_TARGET_PITCH_PX).floor() as usize).clamp(WAVE_MIN_VISIBLE_BARS, WAVEFORM_BARS)
}

/// Resamples a single displayed bar directly from the `256`-bar cache slice (0 heap allocations)
/// using a fast integer 65% mean + 35% peak blend so shrinking cards keep crisp contrast.
pub(crate) fn sample_waveform_bar(
    bars: &[u8; WAVEFORM_BARS],
    bar_idx: usize,
    visible_bars: usize,
) -> u8 {
    if visible_bars == 0 || visible_bars >= WAVEFORM_BARS {
        return bars[bar_idx.min(WAVEFORM_BARS - 1)];
    }
    let clamped_idx = bar_idx.min(visible_bars - 1);
    let start = ((clamped_idx * WAVEFORM_BARS) / visible_bars).min(WAVEFORM_BARS - 1);
    let end = (((clamped_idx + 1) * WAVEFORM_BARS) / visible_bars)
        .max(start + 1)
        .min(WAVEFORM_BARS);
    let mut sum = 0u32;
    let mut peak = 0u32;
    let mut count = 0u32;
    for &v in &bars[start..end] {
        let vu = u32::from(v);
        sum += vu;
        if vu > peak {
            peak = vu;
        }
        count += 1;
    }
    if count <= 1 {
        peak as u8
    } else {
        let mean = sum / count;
        ((mean * 65 + peak * 35) / 100).min(255) as u8
    }
}

/// Returns the fine-scrub speed divisor (`1.0`, `2.0`, `4.0`, or `8.0`) while dragging on a
/// waveform. Only activates for long tracks (`> 10 min`) when dragging vertically away from
/// the waveform bar or holding `Shift`, keeping short tracks strictly 1:1.
pub(crate) fn fine_scrub_speed_divisor(
    duration_ms: u64,
    vertical_offset_px: f32,
    shift_held: bool,
) -> f32 {
    if duration_ms <= FINE_SCRUB_MIN_DURATION_MS {
        return 1.0;
    }
    let offset = if vertical_offset_px.is_finite() {
        vertical_offset_px.max(0.0)
    } else {
        0.0
    };
    let by_offset: f32 = if offset >= 136.0 {
        8.0
    } else if offset >= 72.0 {
        4.0
    } else if offset >= 24.0 {
        2.0
    } else {
        1.0
    };
    if shift_held {
        by_offset.max(4.0)
    } else {
        by_offset
    }
}

/// Advances the preview scrub fraction from horizontal pointer motion scaled by `speed_divisor`,
/// clamped cleanly into `[0.0, MAX_SEEK_FRACTION]`.
pub(crate) fn advance_wave_scrub_frac(
    current_frac: f32,
    delta_x: f32,
    wave_width: f32,
    speed_divisor: f32,
) -> f32 {
    let base = if current_frac.is_finite() {
        current_frac.clamp(0.0, MAX_SEEK_FRACTION)
    } else {
        0.0
    };
    if !delta_x.is_finite() || !wave_width.is_finite() || wave_width <= 0.0 {
        return base;
    }
    let div = if speed_divisor.is_finite() {
        speed_divisor.max(1.0)
    } else {
        1.0
    };
    (base + (delta_x / wave_width) / div).clamp(0.0, MAX_SEEK_FRACTION)
}

pub(crate) fn format_wave_scrub_label(secs: f64, speed_divisor: f32) -> String {
    let ts = format_duration_secs(secs);
    if speed_divisor >= 7.5 {
        format!("{ts} · 1/8x")
    } else if speed_divisor >= 3.5 {
        format!("{ts} · 1/4x")
    } else if speed_divisor >= 1.5 {
        format!("{ts} · 1/2x")
    } else {
        ts
    }
}

pub const WAVE_ROW_H: f32 = 156.0;
pub const WAVE_ROW_GAP: f32 = 10.0;
const WAVE_VIEWPORT_BUFFER_Y: f32 = 240.0;

#[allow(clippy::too_many_arguments)]
pub fn track_wave_card(
    ui: &mut Ui,
    id_key: impl std::hash::Hash,
    track: &Track,
    is_current: bool,
    is_playing: bool,
    active_pos_secs: f64,
    repost_badge: Option<&str>,
    reposter: Option<&str>,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    lang: Language,
) -> TrackRowAction {
    let mut act = TrackRowAction::default();
    let s = tr(lang);

    let row_w = ui.available_width().max(340.0);
    let (card_r, card_resp) = ui.allocate_exact_size(vec2(row_w, WAVE_ROW_H), Sense::click());

    // Keep buffered viewport artwork hot; skip painting completely offscreen cards.
    if !ui.is_rect_visible(card_r.expand2(vec2(0.0, WAVE_VIEWPORT_BUFFER_Y))) {
        return act;
    }

    let art_side = 132.0;
    let art_r = Rect::from_min_size(
        pos2(card_r.left() + 12.0, card_r.top() + (WAVE_ROW_H - art_side) * 0.5),
        Vec2::splat(art_side),
    );
    let cover_url = track
        .artwork_url
        .as_deref()
        .or(track.artist_avatar_url.as_deref());

    if !ui.is_rect_visible(card_r) {
        // Warm buffered viewport artwork without drawing card chrome yet.
        paint_artwork(ui, artwork, cover_url, art_r, 8.0);
        return act;
    }

    ui.push_id(id_key, |ui| {
        let id = ui.id();
        let hovered = ui.rect_contains_pointer(card_r);
        let h = ease_out_cubic(crate::ui::track_anim::anim_bool(
            ui.ctx(),
            id,
            crate::ui::track_anim::SLOT_WAVE_HOVER,
            hovered,
            0.14,
        ));

        // Apple HIG Standard Material 2D content card (keeps Real Liquid Glass GLSL for floating chrome)
        paint_liquid_glass_card(
            ui.painter(),
            card_r,
            16,
            h,
            is_current.then_some(accent),
        );

        paint_artwork(ui, artwork, cover_url, art_r, 12.0);

        if is_current {
            ui.painter().rect_stroke(
                art_r,
                CornerRadius::same(12),
                Stroke::new(1.5_f32, with_alpha(accent, 0.85)),
                StrokeKind::Inside,
            );
        }

        paint_cover_resume_bar(ui.painter(), art_r, track.id, accent);
        paint_cover_repost_badge(ui.painter(), art_r, repost_badge);

        // ── Right Content Column ────────────────────────────────────────────────
        let content_left = art_r.right() + 14.0;
        let content_right = card_r.right() - 14.0;
        let content_w = (content_right - content_left).max(160.0);

        // ── Top Header Row: Play/Pause circle + Artist/Title + Right Age & #Genre ──
        let top_y = art_r.top();
        let play_r = Rect::from_min_size(pos2(content_left, top_y + 1.0), Vec2::splat(36.0));
        let play_resp = ui
            .interact(play_r, id.with("wplay"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let ph = ease_out_cubic(crate::ui::track_anim::anim_bool(
            ui.ctx(),
            id,
            crate::ui::track_anim::SLOT_WAVE_PLAY,
            play_resp.hovered(),
            0.12,
        ));
        let play_fill = lerp_color(accent, Color32::WHITE, 0.14 * ph);
        ui.painter()
            .circle_filled(play_r.center(), 18.0, play_fill);
        if is_current && is_playing {
            paint_pause(ui.painter(), play_r.center(), 6.8, Color32::WHITE);
        } else {
            paint_play(
                ui.painter(),
                play_r.center() + vec2(1.2, 0.0),
                7.2,
                Color32::WHITE,
            );
        }
        if play_resp.clicked() {
            if is_current {
                act.toggle_play_pause = true;
            } else {
                act.play = true;
            }
        }

        // Right-aligned age & #Genre pill width reservation
        let age_str = track
            .created_at
            .as_deref()
            .and_then(|raw| format_relative_upload_age(raw, lang));
        let genre_pill_text: Option<String> = track.genre.as_deref().and_then(|g| {
            let trimmed = g.trim();
            if trimmed.is_empty() {
                None
            } else {
                let mut short: String = trimmed.chars().take(20).collect();
                if trimmed.chars().count() > 20 {
                    short.push('…');
                }
                Some(format!("#{short}"))
            }
        });

        let mut right_meta_w = 0.0_f32;
        if let Some(ref age) = age_str {
            let g = ui
                .painter()
                .layout_no_wrap(age.clone(), regular(11.0), ui_text_muted());
            right_meta_w = right_meta_w.max(g.size().x + 8.0);
            ui.painter()
                .galley(pos2(content_right - g.size().x, top_y + 1.0), g, ui_text_muted());
        }
        if let Some(ref gtxt) = genre_pill_text {
            let gg = ui
                .painter()
                .layout_no_wrap(gtxt.clone(), semibold(10.5), ui_text_secondary());
            let pill_w = gg.size().x + 14.0;
            right_meta_w = right_meta_w.max(pill_w + 8.0);
            let pill_r = Rect::from_min_size(
                pos2(content_right - pill_w, top_y + 18.0),
                vec2(pill_w, 18.0),
            );
            ui.painter()
                .rect_filled(pill_r, CornerRadius::same(9), glass(0.11));
            ui.painter().rect_stroke(
                pill_r,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, glass(0.12)),
                StrokeKind::Inside,
            );
            ui.painter().galley(
                pill_r.center() - gg.size() * 0.5,
                gg,
                ui_text_secondary(),
            );
        }

        // Stacked Artist + Title next to circular Play button
        let title_x = play_r.right() + 10.0;
        let title_max_w = (content_right - title_x - right_meta_w).max(80.0);

        let reposter_galley = reposter
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(|rep| {
                ui.painter().layout_no_wrap(
                    display_text(&format!("  ·  ↻ {rep}")).into_owned(),
                    regular(11.5),
                    ui_text_muted(),
                )
            });
        let rep_w = reposter_galley.as_ref().map_or(0.0, |g| g.size().x);
        let show_rep = reposter_galley.is_some() && title_max_w > rep_w + 56.0;
        let artist_max_w = if show_rep {
            (title_max_w - rep_w).max(40.0)
        } else {
            title_max_w
        };
        let mut child_clicked = play_resp.clicked();
        let artist_outcome = render_artist_links_with_menu(
            ui,
            Rect::from_min_size(pos2(title_x, top_y + 1.0), vec2(artist_max_w, 12.0)),
            id.with("wart"),
            track,
            lang,
            &ArtistLinksStyle {
                font: regular(12.0),
                color: ui_text_secondary(),
                hover_color: ui_text_primary(),
                sep_color: ui_text_muted(),
                underline_color: Some(with_alpha(accent, 0.72)),
                centered: false,
            },
            |resp| render_track_context_menu(resp, track, false, lang, &mut act),
        );
        if show_rep {
            if let Some(galley) = reposter_galley {
                let ry = artist_outcome.rect.center().y - galley.size().y * 0.5;
                ui.painter().galley(
                    pos2(artist_outcome.rect.right(), ry),
                    galley,
                    ui_text_muted(),
                );
            }
        }
        if let Some(target) = artist_outcome.clicked {
            act.open_artist = Some(target);
            child_clicked = true;
        }

        let title_col = if is_current { accent } else { ui_text_primary() };
        text_elided(
            ui,
            pos2(title_x, top_y + 18.0),
            &track.title,
            bold(14.5),
            title_col,
            title_max_w,
        );

        // ── Middle Row: Interactive High-Density SoundCloud Waveform + Fine-Scrub ──
        let wave_r = Rect::from_min_size(
            pos2(content_left, top_y + 44.0),
            vec2(content_w, 56.0),
        );
        let wave_id = id.with("wwave");
        let wave_resp = ui
            .interact(wave_r, wave_id, Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);

        let (shift_held, escape_pressed, window_focused, primary_down) = ui.input(|i| {
            (
                i.modifiers.shift,
                i.key_pressed(egui::Key::Escape),
                i.viewport().focused.unwrap_or(true),
                i.pointer.primary_down(),
            )
        });

        let scrub_slot_id = egui::Id::new(WAVE_SCRUB_SLOT_KEY);
        let mut active_scrub = ui
            .ctx()
            .data(|d| d.get_temp::<ActiveWaveScrub>(scrub_slot_id))
            .filter(|s| s.widget_id == wave_id);

        if !window_focused || escape_pressed {
            if active_scrub.is_some() {
                active_scrub = None;
                clear_active_scrub(ui.ctx());
            }
        } else if wave_resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(pos) = wave_resp
                .interact_pointer_pos()
                .or_else(|| ui.ctx().pointer_interact_pos())
            {
                let start_frac = if wave_r.width() > 0.0 {
                    ((pos.x - wave_r.left()) / wave_r.width()).clamp(0.0, MAX_SEEK_FRACTION)
                } else {
                    0.0
                };
                let scrub = ActiveWaveScrub {
                    widget_id: wave_id,
                    current_frac: start_frac,
                    last_x: pos.x,
                    speed_divisor: 1.0,
                };
                active_scrub = Some(scrub);
                ui.ctx().data_mut(|d| d.insert_temp(scrub_slot_id, scrub));
            }
        }

        let primary_dragged = wave_resp.dragged_by(egui::PointerButton::Primary);
        if window_focused && !escape_pressed && primary_dragged {
            if let Some(mut scrub) = active_scrub {
                if let Some(pos) = wave_resp
                    .interact_pointer_pos()
                    .or_else(|| ui.ctx().pointer_interact_pos())
                {
                    step_wave_scrub(&mut scrub, pos, wave_r, track.duration_ms, shift_held);
                    active_scrub = Some(scrub);
                    ui.ctx().data_mut(|d| d.insert_temp(scrub_slot_id, scrub));
                }
            }
        }

        let mut scrub_commit_frac: Option<f32> = None;
        if wave_resp.drag_stopped_by(egui::PointerButton::Primary) {
            if let Some(mut scrub) = active_scrub.take() {
                if should_commit_wave_scrub(window_focused, escape_pressed, primary_down) {
                    if let Some(pos) = wave_resp
                        .interact_pointer_pos()
                        .or_else(|| ui.ctx().pointer_interact_pos())
                    {
                        step_wave_scrub(&mut scrub, pos, wave_r, track.duration_ms, shift_held);
                    }
                    scrub_commit_frac = Some(scrub.current_frac);
                }
            }
            clear_active_scrub(ui.ctx());
        } else if active_scrub.is_some() && !primary_dragged && !primary_down {
            // Interrupted drags (e.g. card scrolled offscreen or another widget stole the
            // pointer) intentionally cancel without seeking so playback never jumps unexpectedly.
            active_scrub = None;
            clear_active_scrub(ui.ctx());
        }

        let real_bars = waveform.get_or_request(ui.ctx(), track.id, track.waveform_url.as_deref());
        let fallback;
        let (bars, is_real): (&[u8; WAVEFORM_BARS], bool) = match real_bars.as_deref() {
            Some(b) => (b, true),
            None => {
                fallback = fallback_waveform_bars(track.id);
                (&fallback, false)
            }
        };

        let dur_secs = (track.duration_ms as f64) / 1000.0;
        // Keep the released scrub position rendered on the commit frame so the waveform bar
        // never snaps back to the old playback position before the seek action is applied.
        let preview_frac = active_scrub.map(|s| s.current_frac).or(scrub_commit_frac);
        let played_frac = if let Some(frac) = preview_frac {
            frac
        } else if is_current && dur_secs > 0.0 {
            (active_pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let hover_frac = if preview_frac.is_some() {
            None
        } else {
            wave_resp
                .hover_pos()
                .filter(|p| wave_r.contains(*p))
                .map(|p| ((p.x - wave_r.left()) / wave_r.width()).clamp(0.0, 1.0))
        };

        let baseline_y = wave_r.top() + wave_r.height() * 0.68;
        let max_up = (baseline_y - wave_r.top() - 2.0).max(8.0);
        let max_down = (wave_r.bottom() - baseline_y - 2.0).max(4.0);
        let visible_bars = compute_visible_bar_count(wave_r.width());
        let step_w = wave_r.width() / visible_bars as f32;
        let bar_w = (step_w * 0.67).clamp(1.5, 2.8);

        let base_alpha = if is_real { 1.0 } else { 0.68 };
        let played_top_col = accent;
        let played_bot_col = with_alpha(accent, 0.44);
        let hover_top_col = lerp_color(accent, Color32::WHITE, 0.35);
        let hover_bot_col = with_alpha(hover_top_col, 0.35);
        let idle_top_col = glass(0.46 * base_alpha);
        let idle_bot_col = glass(0.18 * base_alpha);

        let show_progress = is_current || preview_frac.is_some();
        let painter = ui.painter();
        for i in 0..visible_bars {
            let val = sample_waveform_bar(bars, i, visible_bars);
            let amp = (val as f32 / 255.0).clamp(0.07, 1.0);
            let frac = (i as f32 + 0.5) / visible_bars as f32;
            let x = wave_r.left() + i as f32 * step_w;

            let is_played = show_progress && frac <= played_frac;
            let is_hovered_bar = hover_frac.is_some_and(|hf| frac <= hf);

            let (top_col, bot_col) = if is_played {
                (played_top_col, played_bot_col)
            } else if is_hovered_bar {
                (hover_top_col, hover_bot_col)
            } else {
                (idle_top_col, idle_bot_col)
            };

            let up_h = (max_up * amp).max(2.0);
            let down_h = (max_down * amp).max(1.5);
            painter.rect_filled(
                Rect::from_min_max(pos2(x, baseline_y - up_h), pos2(x + bar_w, baseline_y - 0.5)),
                CornerRadius::ZERO,
                top_col,
            );
            painter.rect_filled(
                Rect::from_min_max(pos2(x, baseline_y + 1.0), pos2(x + bar_w, baseline_y + 1.0 + down_h)),
                CornerRadius::ZERO,
                bot_col,
            );
        }

        // Active drag-scrub or hover vertical cursor line & floating timestamp pill
        let cursor_preview = active_scrub
            .map(|s| (s.current_frac, s.speed_divisor, true))
            .or_else(|| hover_frac.map(|hf| (hf, 1.0, false)));
        if let Some((cf, speed_div, is_dragging)) = cursor_preview {
            let cx = wave_r.left() + cf * wave_r.width();
            let line_stroke = if is_dragging {
                Stroke::new(1.5_f32, with_alpha(accent, 0.92))
            } else {
                Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 0.45))
            };
            painter.line_segment([pos2(cx, wave_r.top()), pos2(cx, wave_r.bottom())], line_stroke);
            if dur_secs > 0.0 {
                let tip_txt = format_wave_scrub_label(dur_secs * f64::from(cf), speed_div);
                let tip_col = if is_dragging && speed_div > 1.0 {
                    lerp_color(accent, Color32::WHITE, 0.45)
                } else {
                    Color32::WHITE
                };
                let tg = painter.layout_no_wrap(tip_txt, bold(10.0), tip_col);
                let pill_w = tg.size().x + 10.0;
                let max_x = wave_r.right() - pill_w;
                let pill_x = if wave_r.left() <= max_x {
                    (cx - pill_w * 0.5).clamp(wave_r.left(), max_x)
                } else {
                    wave_r.left()
                };
                let pill_r = Rect::from_min_size(pos2(pill_x, wave_r.top() - 2.0), vec2(pill_w, 16.0));
                painter.rect_filled(pill_r, CornerRadius::same(4), shade(0.86));
                painter.galley(pill_r.center() - tg.size() * 0.5, tg, tip_col);
            }
        }

        // Elapsed badge (left of baseline when current) & total duration badge (right of baseline)
        let shown_elapsed = if let Some(frac) = preview_frac {
            dur_secs * f64::from(frac)
        } else {
            active_pos_secs
        };
        if (is_current || preview_frac.is_some()) && shown_elapsed > 0.0 {
            let cur_txt = format_duration_secs(shown_elapsed);
            let cg = painter.layout_no_wrap(cur_txt, bold(10.0), accent);
            let badge_r = Rect::from_min_size(
                pos2(wave_r.left(), baseline_y - 16.0),
                cg.size() + vec2(8.0, 4.0),
            );
            painter.rect_filled(badge_r, CornerRadius::same(3), shade(0.82));
            painter.galley(badge_r.center() - cg.size() * 0.5, cg, accent);
        }
        if track.duration_ms > 0 {
            let dur_txt = format_duration_ms(track.duration_ms);
            let dg = painter.layout_no_wrap(dur_txt, regular(10.0), Color32::WHITE);
            let badge_sz = dg.size() + vec2(8.0, 4.0);
            let badge_r = Rect::from_min_size(
                pos2(wave_r.right() - badge_sz.x, baseline_y - badge_sz.y + 1.0),
                badge_sz,
            );
            painter.rect_filled(badge_r, CornerRadius::same(3), shade(0.82));
            painter.galley(badge_r.center() - dg.size() * 0.5, dg, Color32::WHITE);
        }

        if active_scrub.is_some() || primary_dragged {
            child_clicked = true;
        }
        if let Some(frac) = scrub_commit_frac {
            if track.duration_ms > 0 {
                act.seek_fraction = Some(frac);
            } else {
                act.play = true;
            }
            child_clicked = true;
        } else if wave_resp.clicked() && wave_r.width() > 0.0 {
            if let Some(pos) = wave_resp.interact_pointer_pos() {
                let frac = ((pos.x - wave_r.left()) / wave_r.width()).clamp(0.0, MAX_SEEK_FRACTION);
                if track.duration_ms > 0 {
                    act.seek_fraction = Some(frac);
                } else {
                    act.play = true;
                }
                child_clicked = true;
            }
        }

        // ── Bottom Action Pill Row + Right-Aligned Play/Repost/Comment Counters ──
        let bot_y = art_r.bottom() - 24.0;
        let btn_h = 24.0;
        let mut bx = content_left;

        // 1. Like pill button (`♥ <likes_count>`)
        let (liked, likes_count) = effective_track_like(track);
        let like_galley = (likes_count > 0).then(|| {
            ui.painter().layout_no_wrap(
                format_compact_count(likes_count),
                semibold(11.0),
                if liked { accent } else { ui_text_secondary() },
            )
        });
        let like_w = match &like_galley {
            Some(g) => 28.0 + g.size().x + 6.0,
            None => 30.0,
        };
        let like_r = Rect::from_min_size(pos2(bx, bot_y), vec2(like_w, btn_h));
        let like_resp = attach_like_hover(
            ui.interact(like_r, id.with("wlike"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand),
            likes_count,
            if liked { s.unlike_tip } else { s.like_tip },
        );
        paint_wave_pill_bg(ui.painter(), like_r, like_resp.hovered(), liked, accent);
        let heart_x = if like_galley.is_some() {
            like_r.left() + 14.0
        } else {
            like_r.center().x
        };
        let heart_sz = if like_resp.is_pointer_button_down_on() {
            11.0
        } else {
            12.0
        };
        paint_heart(
            ui.ctx(),
            ui.painter(),
            pos2(heart_x, like_r.center().y),
            heart_sz,
            liked,
            if liked { accent } else { ui_text_secondary() },
        );
        if let Some(g) = like_galley {
            ui.painter().galley(
                pos2(like_r.left() + 24.0, like_r.center().y - g.size().y * 0.5),
                g,
                if liked { accent } else { ui_text_secondary() },
            );
        }
        if like_resp.clicked() {
            act.toggle_like = true;
            child_clicked = true;
        }
        bx = like_r.right() + 6.0;

        // 2. Copy link pill button (if track has a SoundCloud URL)
        if track.permalink_url.as_deref().is_some_and(|u| !u.is_empty()) {
            let copy_r = Rect::from_min_size(pos2(bx, bot_y), vec2(28.0, btn_h));
            if wave_icon_pill(ui, copy_r, id.with("wcopy"), LUCIDE_COPY, 12.5, s.ctx_copy_link, accent) {
                act.copy_link = true;
                child_clicked = true;
            }
            bx = copy_r.right() + 6.0;
        }

        // 3. Add to Queue pill button
        let q_r = Rect::from_min_size(pos2(bx, bot_y), vec2(28.0, btn_h));
        if wave_icon_pill(ui, q_r, id.with("wq"), LUCIDE_PLUS, 13.0, s.add_to_queue_tip, accent) {
            act.enqueue = true;
            child_clicked = true;
        }
        bx = q_r.right() + 6.0;

        // 4. More (`•••`) pill button opening the shared context menu on left click
        let more_r = Rect::from_min_size(pos2(bx, bot_y), vec2(28.0, btn_h));
        let more_resp = ui
            .interact(more_r, id.with("wmore"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        paint_wave_pill_bg(ui.painter(), more_r, more_resp.hovered(), false, accent);
        let dot_col = if more_resp.hovered() {
            ui_text_primary()
        } else {
            ui_text_secondary()
        };
        for dx in [-4.5_f32, 0.0, 4.5] {
            ui.painter()
                .circle_filled(more_r.center() + vec2(dx, 0.0), 1.35, dot_col);
        }
        if more_resp.clicked() {
            child_clicked = true;
        }
        egui::Popup::menu(&more_resp).show(|ui| {
            render_track_context_menu_items(ui, track, false, lang, &mut act);
        });

        // Right-aligned stats: `▶ plays`, `↻ reposts`, `💬 comments` (only when space permits)
        let stats_min_x = more_r.right() + 12.0;
        let mut sx = content_right;
        sx = paint_wave_stat(ui, sx, stats_min_x, bot_y, btn_h, track.comment_count, Some(LUCIDE_MESSAGE_SQUARE));
        sx = paint_wave_stat(ui, sx, stats_min_x, bot_y, btn_h, track.reposts_count, Some(LUCIDE_REPEAT_2));
        let _ = paint_wave_stat(ui, sx, stats_min_x, bot_y, btn_h, track.playback_count, None);

        // Right-click anywhere on the card opens the shared track context menu
        render_track_context_menu(&card_resp, track, false, lang, &mut act);

        if card_resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !child_clicked {
            act.play = true;
        }
    });

    act
}

fn wave_icon_pill(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    icon_path: &'static str,
    icon_sz: f32,
    tip: &str,
    accent: Color32,
) -> bool {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);
    paint_wave_pill_bg(ui.painter(), rect, resp.hovered(), false, accent);
    paint_lucide(
        ui.ctx(),
        ui.painter(),
        icon_path,
        rect.center(),
        icon_sz,
        if resp.hovered() {
            ui_text_primary()
        } else {
            ui_text_secondary()
        },
    );
    resp.clicked()
}

fn paint_wave_stat(
    ui: &Ui,
    mut sx: f32,
    min_x: f32,
    bot_y: f32,
    btn_h: f32,
    count: u64,
    lucide_icon: Option<&'static str>,
) -> f32 {
    if count == 0 {
        return sx;
    }
    let txt = format_compact_count(count);
    let g = ui.painter().layout_no_wrap(txt, regular(11.0), ui_text_muted());
    let pad = if lucide_icon.is_some() { 16.0 } else { 14.0 };
    if sx - (g.size().x + pad) < min_x {
        return sx;
    }
    sx -= g.size().x;
    ui.painter()
        .galley(pos2(sx, bot_y + (btn_h - g.size().y) * 0.5), g, ui_text_muted());
    let cy = bot_y + btn_h * 0.5;
    if let Some(icon) = lucide_icon {
        sx -= 10.0;
        paint_lucide(ui.ctx(), ui.painter(), icon, pos2(sx, cy), 11.5, ui_text_muted());
        sx -= 14.0;
    } else {
        sx -= 8.0;
        paint_play(ui.painter(), pos2(sx, cy), 3.8, ui_text_muted());
        sx -= 12.0;
    }
    sx
}

fn paint_wave_pill_bg(
    painter: &egui::Painter,
    rect: Rect,
    hovered: bool,
    active: bool,
    accent: Color32,
) {
    let fill = if active {
        with_alpha(accent, if hovered { 0.22 } else { 0.14 })
    } else {
        glass(if hovered { 0.13 } else { 0.06 })
    };
    let stroke_col = if active {
        with_alpha(accent, 0.45)
    } else {
        glass(if hovered { 0.20 } else { 0.11 })
    };
    painter.rect_filled(rect, CornerRadius::same(6), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, stroke_col),
        StrokeKind::Inside,
    );
}

/// Renders an inline vertical stack of SoundCloud Web Wave cards (used inside scrollable pages).
#[allow(clippy::too_many_arguments)]
pub fn render_track_wave(
    ui: &mut Ui,
    id_prefix: impl std::hash::Hash + Copy,
    tracks: &[Track],
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    lang: Language,
) -> Option<(usize, TrackRowAction)> {
    let mut hit = None;
    for (idx, t) in tracks.iter().enumerate() {
        let r = track_wave_card(ui, (id_prefix, idx, t.id), t, current_id == Some(t.id), is_playing, active_pos_secs, None, None, artwork, waveform, accent, lang);
        if r.any_triggered() {
            hit = Some((idx, r));
        }
        ui.add_space(WAVE_ROW_GAP);
    }
    hit
}

/// Renders a virtualized, zero-clone vertical Wave stream inside `ScrollArea::show_rows`
/// (O(visible rows) layout & paint cost, ideal for Likes and Following Feed).
#[allow(clippy::too_many_arguments)]
pub fn render_track_wave_virtualized<'a, F>(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash,
    id_prefix: impl std::hash::Hash + Copy,
    count: usize,
    mut get_item: F,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    lang: Language,
    load_more_label: Option<&str>,
    load_more_busy: bool,
) -> crate::ui::widgets::VirtualizedTracksResult
where
    F: FnMut(usize) -> Option<(&'a Track, Option<&'a str>, Option<&'a str>)>,
{
    let load_more_row = usize::from(load_more_label.is_some());
    let total_rows = count + load_more_row + 1;
    let mut hit = None;
    let mut load_more_clicked = false;
    let mut near_bottom = false;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = WAVE_ROW_GAP;
        let scroll_out = ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false])
            .show_rows(ui, WAVE_ROW_H, total_rows, |ui, row_range| {
                for row_idx in row_range {
                    if row_idx == count && load_more_label.is_some() {
                        if let Some(label) = load_more_label {
                            ui.allocate_ui(vec2(ui.available_width(), WAVE_ROW_H), |ui| {
                                ui.add_space(16.0);
                                ui.vertical_centered(|ui| {
                                    if pill_button(ui, label, false, accent).clicked() && !load_more_busy {
                                        load_more_clicked = true;
                                    }
                                });
                            });
                        }
                        continue;
                    }
                    if row_idx >= count + load_more_row {
                        let _ = ui.allocate_exact_size(vec2(1.0, WAVE_ROW_H), Sense::hover());
                        continue;
                    }
                    if let Some((t, badge, reposter)) = get_item(row_idx) {
                        let r = track_wave_card(ui, (id_prefix, row_idx, t.id), t, current_id == Some(t.id), is_playing, active_pos_secs, badge, reposter, artwork, waveform, accent, lang);
                        if r.any_triggered() {
                            hit = Some((row_idx, r));
                        }
                    }
                }
            });
        near_bottom = crate::ui::widgets::is_scroll_near_bottom(
            scroll_out.state.offset.y,
            scroll_out.inner_rect.height(),
            scroll_out.content_size.y,
            crate::ui::widgets::INFINITE_SCROLL_THRESHOLD_PX,
        );
    });

    crate::ui::widgets::VirtualizedTracksResult {
        hit,
        load_more_clicked,
        near_bottom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_bar_count_adapts_to_width_and_clamps_to_buffer_bounds() {
        assert_eq!(compute_visible_bar_count(0.0), WAVE_MIN_VISIBLE_BARS);
        assert_eq!(compute_visible_bar_count(-50.0), WAVE_MIN_VISIBLE_BARS);
        assert_eq!(compute_visible_bar_count(f32::NAN), WAVE_MIN_VISIBLE_BARS);
        assert_eq!(compute_visible_bar_count(100.0), WAVE_MIN_VISIBLE_BARS);
        assert_eq!(compute_visible_bar_count(300.0), 100);
        assert_eq!(compute_visible_bar_count(660.0), 220);
        assert_eq!(compute_visible_bar_count(1200.0), WAVEFORM_BARS);
    }

    #[test]
    fn sample_waveform_bar_preserves_contrast_without_allocations() {
        let mut bars = [20u8; WAVEFORM_BARS];
        bars[128] = 250;
        assert_eq!(sample_waveform_bar(&bars, 128, WAVEFORM_BARS), 250);
        assert_eq!(sample_waveform_bar(&bars, 0, 128), 20);
        // At half density (128 bars), index 64 blends slots 128 (250) and 129 (20):
        // mean = 135, peak = 250 -> (135*65 + 250*35)/100 = 175.
        assert_eq!(sample_waveform_bar(&bars, 64, 128), 175);
    }

    #[test]
    fn fine_scrub_divisor_scales_only_for_tracks_over_10_minutes_and_shift() {
        // Short track (<= 10 min): always 1:1 even when dragged vertically or with Shift.
        assert_eq!(fine_scrub_speed_divisor(5 * 60 * 1000, 160.0, true), 1.0);
        assert_eq!(
            fine_scrub_speed_divisor(FINE_SCRUB_MIN_DURATION_MS, 160.0, true),
            1.0
        );

        // Long track (> 10 min): smooth 1x -> 2x -> 4x -> 8x ladder by vertical offset.
        let long_ms = 60 * 60 * 1000;
        assert_eq!(fine_scrub_speed_divisor(long_ms, 0.0, false), 1.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, 23.9, false), 1.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, 24.0, false), 2.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, 72.0, false), 4.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, 136.0, false), 8.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, f32::NAN, false), 1.0);

        // Shift guarantees at least 1/4x precision, while deep vertical pull still reaches 1/8x.
        assert_eq!(fine_scrub_speed_divisor(long_ms, 0.0, true), 4.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, 30.0, true), 4.0);
        assert_eq!(fine_scrub_speed_divisor(long_ms, 150.0, true), 8.0);
    }

    #[test]
    fn advance_wave_scrub_frac_applies_fine_divisor_and_clamps_safely() {
        // 1:1 drag: +100px across 500px width advances by +0.2.
        let f1 = advance_wave_scrub_frac(0.3, 100.0, 500.0, 1.0);
        assert!((f1 - 0.5).abs() < 1e-6);

        // 1/4x fine scrub: +100px across 500px advances by +0.05.
        let f4 = advance_wave_scrub_frac(0.3, 100.0, 500.0, 4.0);
        assert!((f4 - 0.35).abs() < 1e-6);

        // 1/8x fine scrub backwards: -80px across 400px moves by -0.025.
        let f8 = advance_wave_scrub_frac(0.5, -80.0, 400.0, 8.0);
        assert!((f8 - 0.475).abs() < 1e-6);

        // Clamps safely to [0.0, MAX_SEEK_FRACTION] and survives degenerate inputs.
        assert_eq!(
            advance_wave_scrub_frac(0.95, 500.0, 500.0, 1.0),
            MAX_SEEK_FRACTION
        );
        assert_eq!(advance_wave_scrub_frac(0.05, -500.0, 500.0, 1.0), 0.0);
        assert_eq!(advance_wave_scrub_frac(0.4, f32::NAN, 500.0, 2.0), 0.4);
        assert_eq!(advance_wave_scrub_frac(0.4, 50.0, 0.0, 2.0), 0.4);
    }

    #[test]
    fn format_wave_scrub_label_and_clear_active_scrub_behave_cleanly() {
        assert_eq!(format_wave_scrub_label(125.0, 1.0), "2:05");
        assert_eq!(format_wave_scrub_label(125.0, 2.0), "2:05 · 1/2x");
        assert_eq!(format_wave_scrub_label(125.0, 4.0), "2:05 · 1/4x");
        assert_eq!(format_wave_scrub_label(125.0, 8.0), "2:05 · 1/8x");

        let ctx = egui::Context::default();
        let slot_id = egui::Id::new(WAVE_SCRUB_SLOT_KEY);
        ctx.data_mut(|d| {
            d.insert_temp(
                slot_id,
                ActiveWaveScrub {
                    widget_id: egui::Id::new("w1"),
                    current_frac: 0.42,
                    last_x: 120.0,
                    speed_divisor: 4.0,
                },
            )
        });
        assert!(ctx.data(|d| d.get_temp::<ActiveWaveScrub>(slot_id)).is_some());
        clear_active_scrub(&ctx);
        assert!(ctx.data(|d| d.get_temp::<ActiveWaveScrub>(slot_id)).is_none());

        // Only a focused, non-Escape primary-button release commits a scrub seek.
        assert!(should_commit_wave_scrub(true, false, false));
        assert!(!should_commit_wave_scrub(false, false, false));
        assert!(!should_commit_wave_scrub(true, true, false));
        assert!(!should_commit_wave_scrub(true, false, true));
    }
}
