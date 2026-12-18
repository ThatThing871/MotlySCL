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
use crate::i18n::{tr, view_artist_profile_tip, Language};
use crate::models::Track;
use crate::time_fmt::format_relative_upload_age;
use crate::ui::display_text::display_tooltip;
use crate::ui::icons::{
    paint_heart, paint_lucide, paint_pause, paint_play, LUCIDE_COPY, LUCIDE_MESSAGE_SQUARE,
    LUCIDE_PLUS, LUCIDE_REPEAT_2,
};
use crate::ui::profile_view::format_compact_count;
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, format_duration_ms, format_duration_secs, glass, lerp_color,
    regular, semibold, shade, with_alpha, ui_text_muted, ui_text_primary, ui_text_secondary,
};
use crate::ui::widgets::{
    attach_like_hover, effective_track_like, paint_artwork, paint_cover_repost_badge,
    paint_cover_resume_bar, paint_liquid_glass_card, pill_button, render_track_context_menu,
    render_track_context_menu_items, text_elided, TrackRowAction,
};
use crate::waveform::{fallback_waveform_bars, WaveformCache, WAVEFORM_BARS};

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
        let h = ease_out_cubic(anim_bool(ui.ctx(), id.with("wh"), hovered, 0.14));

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
        let ph = ease_out_cubic(anim_bool(
            ui.ctx(),
            id.with("wph"),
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

        let artist_label = match reposter.filter(|r| !r.trim().is_empty()) {
            Some(rep) => format!("{}  ·  ↻ {}", track.artist, rep.trim()),
            None => track.artist.clone(),
        };
        let artist_r = Rect::from_min_size(pos2(title_x, top_y + 1.0), vec2(title_max_w, 16.0));
        let mut child_clicked = play_resp.clicked();
        if let Some(aid) = track.artist_id.filter(|&a| a > 0) {
            let aresp = ui
                .interact(artist_r, id.with("wart"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let aresp = display_tooltip(aresp, &view_artist_profile_tip(lang, &track.artist));
            text_elided(
                ui,
                artist_r.min,
                &artist_label,
                regular(12.0),
                if aresp.hovered() {
                    ui_text_primary()
                } else {
                    ui_text_secondary()
                },
                title_max_w,
            );
            if aresp.clicked() {
                act.open_artist = Some(aid);
                child_clicked = true;
            }
        } else {
            text_elided(
                ui,
                artist_r.min,
                &artist_label,
                regular(12.0),
                ui_text_secondary(),
                title_max_w,
            );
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

        // ── Middle Row: Interactive 96-bar SoundCloud Waveform ──────────────────
        let wave_r = Rect::from_min_size(
            pos2(content_left, top_y + 44.0),
            vec2(content_w, 56.0),
        );
        let wave_resp = ui
            .interact(wave_r, id.with("wwave"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);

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
        let played_frac = if is_current && dur_secs > 0.0 {
            (active_pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let hover_frac = wave_resp
            .hover_pos()
            .filter(|p| wave_r.contains(*p))
            .map(|p| ((p.x - wave_r.left()) / wave_r.width()).clamp(0.0, 1.0));

        let baseline_y = wave_r.top() + wave_r.height() * 0.68;
        let max_up = (baseline_y - wave_r.top() - 2.0).max(8.0);
        let max_down = (wave_r.bottom() - baseline_y - 2.0).max(4.0);
        let step_w = wave_r.width() / WAVEFORM_BARS as f32;
        let bar_w = (step_w * 0.68).clamp(1.5, 4.5);

        let base_alpha = if is_real { 1.0 } else { 0.68 };
        let played_top_col = accent;
        let played_bot_col = with_alpha(accent, 0.44);
        let hover_top_col = lerp_color(accent, Color32::WHITE, 0.35);
        let hover_bot_col = with_alpha(hover_top_col, 0.35);
        let idle_top_col = glass(0.46 * base_alpha);
        let idle_bot_col = glass(0.18 * base_alpha);

        let painter = ui.painter();
        for (i, &val) in bars.iter().enumerate() {
            let amp = (val as f32 / 255.0).clamp(0.07, 1.0);
            let frac = (i as f32 + 0.5) / WAVEFORM_BARS as f32;
            let x = wave_r.left() + i as f32 * step_w;

            let is_played = is_current && frac <= played_frac;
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

        // Hover vertical cursor line & floating timestamp pill
        if let Some(hf) = hover_frac {
            let hx = wave_r.left() + hf * wave_r.width();
            painter.line_segment(
                [pos2(hx, wave_r.top()), pos2(hx, wave_r.bottom())],
                Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 0.45)),
            );
            if dur_secs > 0.0 {
                let tip_txt = format_duration_secs(dur_secs * f64::from(hf));
                let tg = painter.layout_no_wrap(tip_txt, bold(10.0), Color32::WHITE);
                let pill_w = tg.size().x + 10.0;
                let max_x = wave_r.right() - pill_w;
                let pill_x = if wave_r.left() <= max_x {
                    (hx - pill_w * 0.5).clamp(wave_r.left(), max_x)
                } else {
                    wave_r.left()
                };
                let pill_r = Rect::from_min_size(pos2(pill_x, wave_r.top() - 2.0), vec2(pill_w, 16.0));
                painter.rect_filled(pill_r, CornerRadius::same(4), shade(0.84));
                painter.galley(pill_r.center() - tg.size() * 0.5, tg, Color32::WHITE);
            }
        }

        // Elapsed badge (left of baseline when current) & total duration badge (right of baseline)
        if is_current && active_pos_secs > 0.0 {
            let cur_txt = format_duration_secs(active_pos_secs);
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

        if wave_resp.clicked() {
            if let Some(pos) = wave_resp.interact_pointer_pos() {
                let frac = ((pos.x - wave_r.left()) / wave_r.width()).clamp(0.0, 0.995);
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
