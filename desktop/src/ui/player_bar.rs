// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Floating Pill Liquid Glass Player Dock (`CornerRadius::same(22)`):
//! - Inset rounded pill progress seekbar near the top edge with buffering shimmer,
//!   hover knob growth, and frosted glass floating timestamp preview.
//! - Left: 48×48 rounded cover art + bold title / artist + tucked Heart & quality badge.
//! - Center: Shuffle, Prev, spring-scaled Play/Pause sphere, Next, Repeat.
//! - Right: elapsed/total time, EQ/Speed, Queue, sleek Volume bar, Expand Now Playing.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Margin, Rect, Sense, Stroke,
    StrokeKind, Vec2,
};

use crate::artwork::ArtworkCache;
use crate::audio::PlaybackSnapshot;
use crate::bookmarks::{active_bookmark_at, format_bookmark_span, TrackBookmark};
use crate::i18n::{tr, view_artist_profile_tip, Language};
use crate::models::{RepeatMode, StreamQuality, Track};
use crate::ui::display_text::display_tooltip;
use crate::ui::icons::{
    paint_heart, paint_lucide, paint_pause, paint_play, paint_repeat_one, LUCIDE_BOOKMARK,
    LUCIDE_CAST, LUCIDE_CHEVRON_DOWN, LUCIDE_CHEVRON_UP, LUCIDE_MIC, LUCIDE_PIP, LUCIDE_QUEUE,
    LUCIDE_REPEAT, LUCIDE_SHUFFLE, LUCIDE_SKIP_BACK, LUCIDE_SKIP_FORWARD, LUCIDE_SLIDERS,
    LUCIDE_VOLUME_HIGH, LUCIDE_VOLUME_LOW, LUCIDE_VOLUME_MUTE,
};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, format_duration_secs, glass, lerp_color, regular, semibold,
    shade, spring_scale, with_alpha, GLASS_MODAL, GREEN_GO, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use crate::ui::widgets::{
    attach_like_hover, effective_track_like, paint_artwork_active, paint_liquid_glass_panel,
    paint_spinner, quality_pill, soft_shadow, text_elided,
};

pub const PLAYER_BAR_HEIGHT: f32 = 90.0;

pub struct PlayerBarProps<'a> {
    pub artwork: &'a mut ArtworkCache,
    pub current_track: Option<&'a Track>,
    pub snap: &'a PlaybackSnapshot,
    pub quality: Option<StreamQuality>,
    pub buffering: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub eq_or_speed_active: bool,
    pub now_playing_open: bool,
    pub lyrics_open: bool,
    pub queue_open: bool,
    pub quick_audio_open: bool,
    pub queue_drawer_open: bool,
    pub cast_popover_open: bool,
    pub cast_connected_name: Option<&'a str>,
    pub sleep_timer_active: bool,
    pub show_remaining_time: &'a mut bool,
    pub enable_lyrics: bool,
    pub enable_miniplayer: bool,
    pub enable_wifi_cast: bool,
    pub enable_bookmarks: bool,
    pub bookmarks: &'a [TrackBookmark],
    pub bookmarks_popover_open: bool,
    pub drag_seek: &'a mut Option<f64>,
    pub right_drag_range: &'a mut Option<(f64, f64, f32, f32)>,
    pub volume: &'a mut f32,
    pub muted_restore: &'a mut Option<f32>,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub time: f64,
    pub lang: Language,
}

#[derive(Default)]
pub struct PlayerBarAction {
    pub toggle_play: bool,
    pub next: bool,
    pub prev: bool,
    pub toggle_shuffle: bool,
    pub cycle_repeat: bool,
    pub seek_secs: Option<f64>,
    pub volume_changed: Option<f32>,
    pub volume_committed: Option<f32>,
    pub toggle_like: Option<(u64, bool)>,
    pub toggle_now_playing: bool,
    pub toggle_lyrics: bool,
    pub toggle_miniplayer: bool,
    pub toggle_queue_drawer: bool,
    pub toggle_quick_audio: bool,
    pub toggle_cast_popover: bool,
    pub toggle_bookmarks_popover: bool,
    pub open_bookmarks_at: Option<(f64, Option<f64>, Option<egui::Pos2>)>,
    pub time_mode_toggled: bool,
    pub open_artist: Option<u64>,
}

const WAVEFORM_BARS: usize = 72;
const RIGHT_DRAG_MIN_PX: f32 = 6.0;
const RIGHT_DRAG_MIN_SECS: f64 = 1.0;

fn track_waveform_bars(track_id: u64) -> [f32; WAVEFORM_BARS] {
    let mut raw = [0.0f32; WAVEFORM_BARS];
    let mut state = track_id ^ 0x9E37_79B9_7F4A_7C15;
    for slot in &mut raw {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        *slot = ((z & 0xFFFF) as f32) / 65535.0;
    }
    let mut smoothed = [0.0f32; WAVEFORM_BARS];
    for i in 0..WAVEFORM_BARS {
        let prev = raw[i.saturating_sub(1)];
        let cur = raw[i];
        let next = raw[(i + 1).min(WAVEFORM_BARS - 1)];
        let avg = 0.25 * prev + 0.50 * cur + 0.25 * next;
        let t = i as f32 / (WAVEFORM_BARS - 1) as f32;
        // Intro/outro musical contour + punchy mid dynamics
        let env = (0.55 + 0.45 * (t * std::f32::consts::PI).sin())
            * (0.85 + 0.15 * (t * 14.0).sin().abs());
        smoothed[i] = (avg * env).clamp(0.18, 1.0);
    }
    smoothed
}

pub fn render_player_bar(ctx: &egui::Context, props: PlayerBarProps<'_>) -> PlayerBarAction {
    let mut action = PlayerBarAction::default();
    let s = tr(props.lang);

    let frame = egui::Frame::NONE
        .fill(Color32::TRANSPARENT)
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 2,
            bottom: 10,
        });

    egui::TopBottomPanel::bottom("motly_player_bar")
        .exact_height(PLAYER_BAR_HEIGHT)
        .resizable(false)
        .frame(frame)
        .show_separator_line(false)
        .show(ctx, |ui| {
            let dock = ui.max_rect();
            paint_liquid_glass_panel(ui.painter(), dock, 22, 152, props.dominant_tint, true);

            let duration = props.snap.duration_secs.max(0.0);
            let display_pos = props
                .drag_seek
                .unwrap_or(props.snap.position_secs)
                .clamp(0.0, duration.max(1.0));
            let frac = if duration > 0.0 {
                (display_pos / duration).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };

            // ── 1. Inset Rounded Pill Seek Progress Bar ─────────────────────
            let seek_left = dock.left() + 24.0;
            let seek_right = dock.right() - 24.0;
            let seek_w = (seek_right - seek_left).max(60.0);
            let hit_rect =
                Rect::from_min_size(pos2(seek_left, dock.top() + 3.0), vec2(seek_w, 16.0));
            let seek_resp = ui
                .interact(
                    hit_rect,
                    Id::new("motly_seek_line"),
                    Sense::click_and_drag(),
                )
                .on_hover_cursor(if duration > 0.0 {
                    CursorIcon::PointingHand
                } else {
                    CursorIcon::Default
                });
            let sh = ease_out_cubic(anim_bool(
                ctx,
                Id::new("motly_seek_h"),
                seek_resp.hovered() || seek_resp.dragged(),
                0.14,
            ));
            let line_h = 3.4 + 2.4 * sh;
            let track_line = Rect::from_center_size(
                pos2(hit_rect.center().x, dock.top() + 10.5),
                vec2(seek_w, line_h),
            );
            let pill_cr = CornerRadius::same(3);

            // Minimal SoundCloud-style vector waveform seekbar (0 textures, 0 heap alloc)
            if duration > 0.0 {
                if let Some(track) = props.current_track {
                    let bars = track_waveform_bars(track.id);
                    let step = seek_w / WAVEFORM_BARS as f32;
                    let bar_w = (step * 0.56).clamp(1.6, 3.2);
                    let max_bar_h = 9.0 + 4.5 * sh;
                    let min_bar_h = 2.2;
                    let hover_frac = seek_resp
                        .hover_pos()
                        .map(|hp| ((hp.x - seek_left) / seek_w).clamp(0.0, 1.0));
                    for (idx, amp) in bars.iter().enumerate() {
                        let bar_t = (idx as f32 + 0.5) / WAVEFORM_BARS as f32;
                        let bh = min_bar_h + (max_bar_h - min_bar_h) * (*amp);
                        let bx = seek_left + idx as f32 * step + (step - bar_w) * 0.5;
                        let br = Rect::from_center_size(
                            pos2(bx + bar_w * 0.5, dock.top() + 10.5),
                            vec2(bar_w, bh),
                        );
                        let col = if bar_t <= frac {
                            props.accent
                        } else if hover_frac.is_some_and(|hf| bar_t <= hf) {
                            with_alpha(props.accent, 0.36)
                        } else {
                            glass(0.16)
                        };
                        ui.painter().rect_filled(br, CornerRadius::same(1), col);
                    }
                } else {
                    ui.painter().rect_filled(track_line, pill_cr, glass(0.11));
                    let filled_w = seek_w * frac;
                    if filled_w > 1.0 {
                        let filled_rect =
                            Rect::from_min_size(track_line.min, vec2(filled_w, track_line.height()));
                        ui.painter().rect_filled(filled_rect, pill_cr, props.accent);
                    }
                }
            } else {
                ui.painter().rect_filled(track_line, pill_cr, glass(0.11));
            }

            // Highlight active A-B loop span & markers directly on the seekbar
            if duration > 0.0 {
                if let Some((a_secs, b_opt)) = props.snap.ab_loop {
                    let ax = seek_left + ((a_secs / duration).clamp(0.0, 1.0) as f32) * seek_w;
                    if let Some(b_secs) = b_opt {
                        let bx = seek_left + ((b_secs / duration).clamp(0.0, 1.0) as f32) * seek_w;
                        let band = Rect::from_min_max(
                            pos2(ax.min(bx), dock.top() + 3.0),
                            pos2(ax.max(bx), dock.top() + 18.0),
                        );
                        ui.painter().rect_filled(
                            band,
                            CornerRadius::same(3),
                            with_alpha(props.accent, 0.20),
                        );
                        ui.painter().line_segment(
                            [pos2(bx, dock.top() + 3.0), pos2(bx, dock.top() + 18.0)],
                            Stroke::new(1.5_f32, props.accent),
                        );
                    }
                    ui.painter().line_segment(
                        [pos2(ax, dock.top() + 3.0), pos2(ax, dock.top() + 18.0)],
                        Stroke::new(1.5_f32, props.accent),
                    );
                }

                // Vector bookmark point markers & range bands on the seekbar (0 textures, 0 heap alloc)
                if props.enable_bookmarks && !props.bookmarks.is_empty() {
                    for bm in props.bookmarks {
                        let start_secs = f64::from(bm.time_ms) / 1000.0;
                        let ax = seek_left
                            + ((start_secs / duration).clamp(0.0, 1.0) as f32) * seek_w;
                        let marker_col = if start_secs <= display_pos {
                            Color32::WHITE
                        } else {
                            props.accent
                        };
                        if let Some(end_ms) = bm.end_time_ms {
                            let end_secs = f64::from(end_ms) / 1000.0;
                            let bx = seek_left
                                + ((end_secs / duration).clamp(0.0, 1.0) as f32) * seek_w;
                            let band = Rect::from_min_max(
                                pos2(ax.min(bx), dock.top() + 3.5),
                                pos2(ax.max(bx), dock.top() + 17.5),
                            );
                            ui.painter().rect_filled(
                                band,
                                CornerRadius::same(3),
                                with_alpha(props.accent, 0.22),
                            );
                            ui.painter().line_segment(
                                [pos2(ax, dock.top() + 3.5), pos2(ax, dock.top() + 17.5)],
                                Stroke::new(1.5_f32, with_alpha(marker_col, 0.90)),
                            );
                            let end_col = if end_secs <= display_pos {
                                Color32::WHITE
                            } else {
                                props.accent
                            };
                            ui.painter().line_segment(
                                [pos2(bx, dock.top() + 3.5), pos2(bx, dock.top() + 17.5)],
                                Stroke::new(1.5_f32, with_alpha(end_col, 0.90)),
                            );
                        } else {
                            ui.painter().line_segment(
                                [pos2(ax, dock.top() + 3.5), pos2(ax, dock.top() + 17.5)],
                                Stroke::new(1.5_f32, with_alpha(marker_col, 0.85)),
                            );
                            ui.painter()
                                .circle_filled(pos2(ax, dock.top() + 3.5), 2.3, marker_col);
                        }
                    }
                }

                // Live right-drag range highlight while user holds & drags right mouse button
                if let Some((s_t, e_t, s_x, e_x)) = *props.right_drag_range {
                    if (e_x - s_x).abs() >= RIGHT_DRAG_MIN_PX
                        && (e_t - s_t).abs() >= RIGHT_DRAG_MIN_SECS
                    {
                        let lo_x = s_x.min(e_x).clamp(seek_left, seek_right);
                        let hi_x = s_x.max(e_x).clamp(seek_left, seek_right);
                        let live_band = Rect::from_min_max(
                            pos2(lo_x, dock.top() + 3.0),
                            pos2(hi_x, dock.top() + 18.0),
                        );
                        ui.painter().rect_filled(
                            live_band,
                            CornerRadius::same(3),
                            with_alpha(props.accent, 0.34),
                        );
                        ui.painter().rect_stroke(
                            live_band,
                            CornerRadius::same(3),
                            Stroke::new(1.5_f32, props.accent),
                            StrokeKind::Inside,
                        );
                    }
                }
            }

            // Animated shimmer wave while buffering uncached/HLS seek segments
            if props.buffering {
                let sweep = ((props.time * 0.9) % 1.0) as f32;
                let shim_w = seek_w * 0.28;
                let s0 = (track_line.left() + (seek_w + shim_w) * sweep - shim_w)
                    .clamp(track_line.left(), track_line.right());
                let s1 = (s0 + shim_w).clamp(track_line.left(), track_line.right());
                if s1 > s0 + 2.0 {
                    let shim_r = Rect::from_min_max(
                        pos2(s0, track_line.top()),
                        pos2(s1, track_line.bottom()),
                    );
                    ui.painter()
                        .rect_filled(shim_r, pill_cr, with_alpha(props.accent, 0.45));
                }
            }

            let filled_w = seek_w * frac;

            if duration > 0.0 {
                let can_bm = props.enable_bookmarks && props.current_track.is_some();
                let mut secondary_handled = false;

                if can_bm {
                    if seek_resp.drag_started_by(egui::PointerButton::Secondary) {
                        if let Some(p) = seek_resp.interact_pointer_pos() {
                            let t = ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                            *props.right_drag_range = Some((t, t, p.x, p.x));
                        }
                        secondary_handled = true;
                    } else if seek_resp.dragged_by(egui::PointerButton::Secondary) {
                        if let Some(p) = seek_resp.interact_pointer_pos() {
                            let t = ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                            if let Some((_, cur_t, _, cur_x)) = props.right_drag_range.as_mut() {
                                *cur_t = t;
                                *cur_x = p.x;
                            } else {
                                *props.right_drag_range = Some((t, t, p.x, p.x));
                            }
                        }
                        secondary_handled = true;
                    } else if seek_resp.drag_stopped_by(egui::PointerButton::Secondary) {
                        if let Some((start_t, mut end_t, start_x, mut end_x)) =
                            props.right_drag_range.take()
                        {
                            if let Some(p) = seek_resp.interact_pointer_pos() {
                                end_t =
                                    ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                                end_x = p.x;
                            }
                            let dx = (end_x - start_x).abs();
                            let dt = (end_t - start_t).abs();
                            if dx >= RIGHT_DRAG_MIN_PX && dt >= RIGHT_DRAG_MIN_SECS {
                                let lo = start_t.min(end_t);
                                let hi = start_t.max(end_t);
                                let mid_x = ((start_x + end_x) * 0.5).clamp(seek_left, seek_right);
                                action.open_bookmarks_at =
                                    Some((lo, Some(hi), Some(pos2(mid_x, hit_rect.top()))));
                            } else {
                                action.open_bookmarks_at = Some((
                                    start_t,
                                    None,
                                    Some(pos2(start_x.clamp(seek_left, seek_right), hit_rect.top())),
                                ));
                            }
                        }
                        secondary_handled = true;
                    } else if seek_resp.secondary_clicked() {
                        *props.right_drag_range = None;
                        if let Some(p) = seek_resp.interact_pointer_pos() {
                            let t = ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                            action.open_bookmarks_at = Some((t, None, Some(p)));
                        }
                        secondary_handled = true;
                    }
                } else {
                    *props.right_drag_range = None;
                }

                if !secondary_handled && props.right_drag_range.is_none() {
                    if let Some(p) = seek_resp.interact_pointer_pos() {
                        let t = ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                        if seek_resp.dragged_by(egui::PointerButton::Primary) {
                            *props.drag_seek = Some(t);
                        }
                        if seek_resp.drag_stopped_by(egui::PointerButton::Primary)
                            || seek_resp.clicked()
                        {
                            *props.drag_seek = None;
                            action.seek_secs = Some(t);
                        }
                    }
                }

                let live_range_tip = props.right_drag_range.and_then(|(s_t, e_t, s_x, e_x)| {
                    if (e_x - s_x).abs() >= RIGHT_DRAG_MIN_PX
                        && (e_t - s_t).abs() >= RIGHT_DRAG_MIN_SECS
                    {
                        let lo = s_t.min(e_t);
                        let hi = s_t.max(e_t);
                        let mid_x = ((s_x + e_x) * 0.5).clamp(seek_left, seek_right);
                        Some((
                            format!("{} → {}", format_duration_secs(lo), format_duration_secs(hi)),
                            mid_x,
                        ))
                    } else {
                        None
                    }
                });

                if sh > 0.02 || live_range_tip.is_some() {
                    let over = ctx.layer_painter(egui::LayerId::new(
                        egui::Order::Foreground,
                        Id::new("motly_seek_over"),
                    ));
                    if sh > 0.02 {
                        let knob = pos2(seek_left + filled_w, track_line.center().y);
                        over.circle_filled(knob, 8.5 * sh, with_alpha(props.accent, 0.30 * sh));
                        over.circle_filled(knob, 6.0 * sh, props.accent);
                        over.circle_filled(knob, 2.5 * sh, Color32::WHITE);
                    }

                    let tip_data = if let Some((label, anchor_x)) = live_range_tip {
                        Some((label, anchor_x, 1.0_f32))
                    } else if let Some(hp) = seek_resp.hover_pos() {
                        let hover_t =
                            ((hp.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                        let mut tip_str = format_duration_secs(hover_t);
                        if props.enable_bookmarks && !props.bookmarks.is_empty() {
                            let hover_ms = (hover_t.max(0.0) * 1000.0)
                                .round()
                                .min(f64::from(u32::MAX))
                                as u32;
                            if let Some(bm) = active_bookmark_at(props.bookmarks, hover_ms) {
                                tip_str.push_str(" · ");
                                if bm.end_time_ms.is_some() {
                                    tip_str.push('[');
                                    tip_str.push_str(&format_bookmark_span(bm));
                                    tip_str.push_str("] ");
                                }
                                let mut chars = bm.label.chars();
                                let preview: String = chars.by_ref().take(30).collect();
                                tip_str.push_str(&preview);
                                if chars.next().is_some() {
                                    tip_str.push('…');
                                }
                            }
                        }
                        Some((tip_str, hp.x, sh))
                    } else {
                        None
                    };

                    if let Some((tip_str, raw_x, alpha_k)) = tip_data {
                        let g =
                            ui.painter()
                                .layout_no_wrap(tip_str, semibold(11.5), Color32::WHITE);
                        let tip_w = g.size().x + 16.0;
                        let tip_h = g.size().y + 8.0;
                        let min_x = seek_left + tip_w * 0.5;
                        let max_x = seek_right - tip_w * 0.5;
                        let tip_x = if min_x <= max_x {
                            raw_x.clamp(min_x, max_x)
                        } else {
                            (seek_left + seek_right) * 0.5
                        };
                        let bg = Rect::from_center_size(
                            pos2(tip_x, dock.top() - 12.0),
                            vec2(tip_w, tip_h),
                        );
                        soft_shadow(&over, bg, 8.0, 12.0, 0.40 * alpha_k);
                        over.rect_filled(
                            bg,
                            CornerRadius::same(8),
                            with_alpha(GLASS_MODAL, 0.94 * alpha_k),
                        );
                        over.rect_stroke(
                            bg,
                            CornerRadius::same(8),
                            Stroke::new(1.0_f32, glass(0.18 * alpha_k)),
                            StrokeKind::Inside,
                        );
                        over.galley(bg.center() - g.size() * 0.5, g, Color32::WHITE);
                    }
                }
            } else {
                *props.right_drag_range = None;
            }

            // Inner layout row inside the floating dock
            let row = Rect::from_min_max(
                pos2(dock.left() + 18.0, dock.top() + 14.0),
                pos2(dock.right() - 18.0, dock.bottom() - 6.0),
            );
            let cy = row.center().y;
            let cx = row.center().x;

            // ── 2. Center: Transport Controls with Spring Feedback ───────────
            let outer_offset = if row.width() < 680.0 { 96.0 } else { 104.0 };
            let skip_offset = if row.width() < 680.0 { 52.0 } else { 56.0 };
            let transport_half = outer_offset + 22.0;
            let play_center = pos2(cx, cy);
            let play_rect = Rect::from_center_size(play_center, Vec2::splat(44.0));
            let play_resp = ui
                .interact(play_rect, Id::new("motly_play_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if props.snap.is_playing {
                    s.pause_space_tip
                } else {
                    s.play_space_tip
                });
            let play_sc = spring_scale(
                ctx,
                Id::new("motly_play_spring"),
                play_resp.hovered(),
                play_resp.is_pointer_button_down_on(),
            );
            let disc_r = 20.0 * play_sc;
            if props.snap.is_playing {
                ui.painter().circle_filled(
                    play_center,
                    disc_r + 4.0,
                    with_alpha(props.accent, 0.22),
                );
            }
            ui.painter()
                .circle_filled(play_center, disc_r, Color32::WHITE);
            ui.painter().circle_stroke(
                play_center,
                disc_r,
                Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 0.45)),
            );
            if props.buffering {
                paint_spinner(
                    ui.painter(),
                    play_center,
                    9.0,
                    props.time,
                    Color32::from_rgb(16, 16, 20),
                );
            } else if props.snap.is_playing {
                paint_pause(
                    ui.painter(),
                    play_center,
                    8.0,
                    Color32::from_rgb(14, 14, 18),
                );
            } else {
                paint_play(
                    ui.painter(),
                    play_center + vec2(1.2, 0.0),
                    8.4,
                    Color32::from_rgb(14, 14, 18),
                );
            }
            if play_resp.clicked() {
                action.toggle_play = true;
            }

            if transport_icon(
                ui,
                pos2(cx - skip_offset, cy),
                34.0,
                19.0,
                "motly_prev",
                &crate::i18n::keys(s.prev_tip),
                false,
                props.accent,
                |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SKIP_BACK, pt, sz, col),
            ) {
                action.prev = true;
            }
            if transport_icon(
                ui,
                pos2(cx + skip_offset, cy),
                34.0,
                19.0,
                "motly_next",
                &crate::i18n::keys(s.next_tip),
                false,
                props.accent,
                |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SKIP_FORWARD, pt, sz, col),
            ) {
                action.next = true;
            }
            if transport_icon(
                ui,
                pos2(cx - outer_offset, cy),
                32.0,
                16.5,
                "motly_shuffle",
                s.shuffle_tip,
                props.shuffle,
                props.accent,
                |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SHUFFLE, pt, sz, col),
            ) {
                action.toggle_shuffle = true;
            }
            let rep_active = props.repeat != RepeatMode::Off;
            let rep_one = props.repeat == RepeatMode::One;
            if transport_icon(
                ui,
                pos2(cx + outer_offset, cy),
                32.0,
                16.5,
                "motly_repeat",
                props.repeat.label(props.lang),
                rep_active,
                props.accent,
                |c, p, pt, sz, col| {
                    if rep_one {
                        paint_repeat_one(c, p, pt, sz, col);
                    } else {
                        paint_lucide(c, p, LUCIDE_REPEAT, pt, sz, col);
                    }
                },
            ) {
                action.cycle_repeat = true;
            }

            // ── 3. Left: Active Track Cover + Metadata + Heart + Quality ─────
            let left_limit = (cx - transport_half - 12.0).max(row.left());
            if let Some(track) = props.current_track {
                let art_rect =
                    Rect::from_center_size(pos2(row.left() + 24.0, cy), Vec2::splat(48.0));
                let art_resp = ui
                    .interact(art_rect, Id::new("motly_bar_art"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if props.now_playing_open {
                        s.close_now_playing_tip
                    } else {
                        s.now_playing_tip
                    });
                let ah = ease_out_cubic(anim_bool(
                    ctx,
                    Id::new("motly_bar_art_h"),
                    art_resp.hovered(),
                    0.14,
                ));
                paint_artwork_active(
                    ui,
                    props.artwork,
                    track
                        .artwork_url
                        .as_deref()
                        .or(track.artist_avatar_url.as_deref()),
                    art_rect,
                    11.0,
                );
                if ah > 0.02 {
                    ui.painter()
                        .rect_filled(art_rect, CornerRadius::same(11), shade(0.45 * ah));
                    paint_lucide(
                        ctx,
                        ui.painter(),
                        if props.now_playing_open {
                            LUCIDE_CHEVRON_DOWN
                        } else {
                            LUCIDE_CHEVRON_UP
                        },
                        art_rect.center(),
                        18.0,
                        with_alpha(Color32::WHITE, ah),
                    );
                }
                if art_resp.clicked() {
                    action.toggle_now_playing = true;
                }

                let text_x = art_rect.right() + 12.0;
                let left_span = (left_limit - text_x).max(0.0);
                let show_heart = left_span >= 58.0;
                let heart_reserve = if show_heart { 36.0 } else { 4.0 };
                let max_text_w = (left_span - heart_reserve).max(16.0);
                if left_span >= 24.0 {
                    let title_rect = text_elided(
                        ui,
                        pos2(text_x, cy - 17.5),
                        &track.title,
                        semibold(14.0),
                        TEXT_PRIMARY,
                        max_text_w,
                    );
                    let q_reserve = match props.quality {
                        Some(StreamQuality::Preview) => 90.0,
                        Some(_) => 64.0,
                        None => 0.0,
                    };
                    let can_show_quality = props.quality.is_some() && max_text_w >= q_reserve + 32.0;
                    let artist_max_w = if can_show_quality {
                        (max_text_w - q_reserve).max(16.0)
                    } else {
                        max_text_w
                    };
                    let artist_rect = text_elided(
                        ui,
                        pos2(text_x, cy + 3.0),
                        &track.artist,
                        regular(12.5),
                        TEXT_SECONDARY,
                        artist_max_w,
                    );
                    if let Some(aid) = track.artist_id.filter(|&id| id > 0) {
                        let aresp = ui
                            .interact(
                                artist_rect.expand2(vec2(2.0, 2.0)),
                                Id::new(("motly_bar_artist", track.id)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let aresp = display_tooltip(
                            aresp,
                            &view_artist_profile_tip(props.lang, &track.artist),
                        );
                        if aresp.hovered() {
                            ui.painter().line_segment(
                                [
                                    pos2(artist_rect.left(), artist_rect.bottom() - 1.0),
                                    pos2(artist_rect.right(), artist_rect.bottom() - 1.0),
                                ],
                                Stroke::new(1.0_f32, with_alpha(props.accent, 0.78)),
                            );
                        }
                        if aresp.clicked() {
                            action.open_artist = Some(aid);
                        }
                    }

                    let mut text_right = title_rect.right().max(artist_rect.right());
                    let text_right_bound = text_x + max_text_w;
                    if can_show_quality {
                        if let Some(q) = props.quality {
                            let q_x = artist_rect.right() + 8.0;
                            let min_room = if q.is_preview() { 76.0 } else { 54.0 };
                            if q_x + min_room <= text_right_bound {
                                let w = quality_pill(
                                    ui.painter(),
                                    pos2(q_x, artist_rect.center().y),
                                    q,
                                    props.accent,
                                );
                                if q.is_preview() {
                                    let pill_rect = Rect::from_min_size(
                                        pos2(q_x, artist_rect.center().y - 10.0),
                                        vec2(w, 20.0),
                                    );
                                    ui.interact(
                                        pill_rect,
                                        Id::new("motly_bar_preview_pill"),
                                        Sense::hover(),
                                    )
                                    .on_hover_text(s.preview_badge_tip);
                                }
                                text_right = text_right.max(q_x + w);
                            }
                        }
                        if let Some((bpm, beat_matched)) = props.snap.automix_badge {
                            let badge = match (beat_matched, bpm) {
                                (true, Some(b)) => format!("AUTOMIX · {b} BPM"),
                                (true, None) => "AUTOMIX".to_string(),
                                (false, _) => "CROSSFADE".to_string(),
                            };
                            let ax = text_right.max(artist_rect.right()) + 6.0;
                            let g = ui
                                .painter()
                                .layout_no_wrap(badge, bold(8.0), props.accent);
                            let bw = g.size().x + 12.0;
                            if ax + bw <= text_right_bound {
                                let rect = Rect::from_min_size(
                                    pos2(ax, artist_rect.center().y - 8.5),
                                    vec2(bw, 17.0),
                                );
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(5),
                                    with_alpha(props.accent, 0.20),
                                );
                                ui.painter().rect_stroke(
                                    rect,
                                    CornerRadius::same(5),
                                    Stroke::new(1.0_f32, with_alpha(props.accent, 0.45)),
                                    StrokeKind::Inside,
                                );
                                ui.painter().galley(
                                    rect.center() - g.size() * 0.5,
                                    g,
                                    props.accent,
                                );
                                text_right = text_right.max(rect.right());
                            }
                        }
                    }

                    if show_heart {
                        let heart_x = (text_right + 20.0)
                            .max(text_right + 16.0)
                            .min(left_limit - 16.0);
                        if heart_x - 16.0 >= text_right + 2.0 {
                            let (liked, likes_count) = effective_track_like(track);
                            let heart_c = pos2(heart_x, cy);
                            let heart_r = Rect::from_center_size(heart_c, Vec2::splat(32.0));
                            let hresp = attach_like_hover(
                                ui.interact(heart_r, Id::new("motly_bar_like"), Sense::click())
                                    .on_hover_cursor(CursorIcon::PointingHand),
                                likes_count,
                                if liked { s.unlike_tip } else { s.like_tip },
                            );
                            let hh = ease_out_cubic(anim_bool(
                                ctx,
                                Id::new("motly_bar_like_h"),
                                hresp.hovered(),
                                0.14,
                            ));
                            let pop = spring_scale(
                                ctx,
                                Id::new("motly_bar_like_sp"),
                                hresp.hovered(),
                                hresp.is_pointer_button_down_on(),
                            );
                            if hh > 0.01 {
                                ui.painter().circle_filled(heart_c, 15.0, glass(0.11 * hh));
                            }
                            let hcol = if liked {
                                props.accent
                            } else {
                                lerp_color(TEXT_SECONDARY, TEXT_PRIMARY, hh)
                            };
                            paint_heart(ctx, ui.painter(), heart_c, 15.5 * pop, liked, hcol);
                            if hresp.clicked() {
                                action.toggle_like = Some((track.id, !liked));
                            }
                        }
                    }
                }
            } else {
                ui.painter().text(
                    pos2(row.left() + 6.0, cy),
                    Align2::LEFT_CENTER,
                    s.ready_to_play,
                    regular(13.0),
                    TEXT_MUTED,
                );
            }

            // ── 4. Right: Time + EQ/Speed + Queue + Volume + Expand ──────────
            let right_min = cx + transport_half + 12.0;
            let mut cursor_x = row.right() - 16.0;

            if cursor_x - 16.0 >= right_min {
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    32.0,
                    17.5,
                    "motly_bar_np_btn",
                    if props.now_playing_open {
                        s.close_now_playing_tip
                    } else {
                        s.now_playing_tip
                    },
                    props.now_playing_open,
                    props.accent,
                    |c, p, pt, sz, col| {
                        paint_lucide(
                            c,
                            p,
                            if props.now_playing_open {
                                LUCIDE_CHEVRON_DOWN
                            } else {
                                LUCIDE_CHEVRON_UP
                            },
                            pt,
                            sz,
                            col,
                        )
                    },
                ) {
                    action.toggle_now_playing = true;
                }
                cursor_x -= 34.0;
            }

            // Show full volume slider when there is room for all secondary buttons alongside it.
            let vol_w = 78.0;
            if cursor_x - (vol_w + 18.0 + 128.0) >= right_min {
                let vol_rect =
                    Rect::from_center_size(pos2(cursor_x - vol_w * 0.5, cy), vec2(vol_w, 22.0));
                let vol_resp = ui
                    .interact(
                        vol_rect,
                        Id::new("motly_vol_slider"),
                        Sense::click_and_drag(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                let vh = ease_out_cubic(anim_bool(
                    ctx,
                    Id::new("motly_vol_h"),
                    vol_resp.hovered() || vol_resp.dragged(),
                    0.14,
                ));
                let track_h = 3.5 + 1.5 * vh;
                let bar_r = Rect::from_center_size(vol_rect.center(), vec2(vol_w, track_h));
                ui.painter()
                    .rect_filled(bar_r, CornerRadius::same(3), glass(0.14));
                let v_frac = props.volume.clamp(0.0, 1.0);
                let fill_col = lerp_color(glass(0.86), props.accent, vh);
                if v_frac > 0.005 {
                    let filled = Rect::from_min_size(bar_r.min, vec2(vol_w * v_frac, track_h));
                    ui.painter()
                        .rect_filled(filled, CornerRadius::same(3), fill_col);
                }
                if vh > 0.02 {
                    ui.painter().circle_filled(
                        pos2(bar_r.left() + vol_w * v_frac, bar_r.center().y),
                        5.2 * vh,
                        Color32::WHITE,
                    );
                }
                if let Some(p) = vol_resp.interact_pointer_pos() {
                    if vol_resp.dragged() || vol_resp.clicked() {
                        let nv = ((p.x - bar_r.left()) / vol_w).clamp(0.0, 1.0);
                        *props.volume = nv;
                        if nv > 0.0 {
                            *props.muted_restore = None;
                        }
                        action.volume_changed = Some(nv);
                    }
                }
                if vol_resp.drag_stopped() || vol_resp.clicked() {
                    action.volume_committed = Some(*props.volume);
                }
                if vol_resp.hovered() {
                    let dy = ctx.input(|i| i.raw_scroll_delta.y);
                    if dy.abs() > 0.1 {
                        let nv = (*props.volume + dy.signum() * 0.05).clamp(0.0, 1.0);
                        *props.volume = nv;
                        if nv > 0.0 {
                            *props.muted_restore = None;
                        }
                        action.volume_changed = Some(nv);
                        action.volume_committed = Some(nv);
                    }
                }
                cursor_x = vol_rect.left() - 18.0;
            }

            if cursor_x - 15.0 >= right_min {
                let vol_path = if *props.volume <= 0.001 {
                    LUCIDE_VOLUME_MUTE
                } else if *props.volume < 0.5 {
                    LUCIDE_VOLUME_LOW
                } else {
                    LUCIDE_VOLUME_HIGH
                };
                let mute_rect = Rect::from_center_size(pos2(cursor_x, cy), Vec2::splat(28.0));
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    28.0,
                    16.5,
                    "motly_mute",
                    if *props.volume <= 0.001 {
                        s.unmute_tip
                    } else {
                        s.mute_tip
                    },
                    false,
                    props.accent,
                    |c, p, pt, sz, col| paint_lucide(c, p, vol_path, pt, sz, col),
                ) {
                    if *props.volume > 0.001 {
                        *props.muted_restore = Some(*props.volume);
                        *props.volume = 0.0;
                    } else {
                        *props.volume = props.muted_restore.take().unwrap_or(0.75);
                    }
                    action.volume_changed = Some(*props.volume);
                    action.volume_committed = Some(*props.volume);
                }
                if ui.rect_contains_pointer(mute_rect) {
                    let dy = ctx.input(|i| i.raw_scroll_delta.y);
                    if dy.abs() > 0.1 {
                        let nv = (*props.volume + dy.signum() * 0.05).clamp(0.0, 1.0);
                        *props.volume = nv;
                        if nv > 0.0 {
                            *props.muted_restore = None;
                        }
                        action.volume_changed = Some(nv);
                        action.volume_committed = Some(nv);
                    }
                }
                cursor_x -= 30.0;
            }

            if cursor_x - 15.0 >= right_min {
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    28.0,
                    16.5,
                    "motly_bar_queue",
                    s.nav_queue,
                    props.queue_drawer_open || props.queue_open,
                    props.accent,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_QUEUE, pt, sz, col),
                ) {
                    action.toggle_queue_drawer = true;
                }
                cursor_x -= 30.0;
            }

            if cursor_x - 15.0 >= right_min {
                let quick_active = props.quick_audio_open
                    || props.eq_or_speed_active
                    || props.sleep_timer_active
                    || props.snap.ab_loop.is_some();
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    28.0,
                    16.0,
                    "motly_bar_eq",
                    s.quick_audio_tip,
                    quick_active,
                    props.accent,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SLIDERS, pt, sz, col),
                ) {
                    action.toggle_quick_audio = true;
                }
                cursor_x -= 30.0;
            }

            if props.enable_wifi_cast && cursor_x - 15.0 >= right_min {
                let is_connected = props.cast_connected_name.is_some();
                let cast_active = props.cast_popover_open || is_connected;
                let cast_tint = if is_connected { GREEN_GO } else { props.accent };
                let cast_tip = match props.cast_connected_name {
                    Some(name) => format!("{}: {name}", s.cast_connected_label),
                    None => s.cast_btn_tip.to_string(),
                };
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    28.0,
                    15.5,
                    "motly_bar_cast",
                    &cast_tip,
                    cast_active,
                    cast_tint,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_CAST, pt, sz, col),
                ) {
                    action.toggle_cast_popover = true;
                }
                cursor_x -= 30.0;
            }

            if props.enable_bookmarks
                && props.current_track.is_some()
                && cursor_x - 15.0 >= right_min
            {
                let bm_count = props.bookmarks.len();
                let bm_active = props.bookmarks_popover_open || bm_count > 0;
                let bm_center = pos2(cursor_x, cy);
                let bm_tip = crate::i18n::keys(s.bookmarks_btn_tip);
                if transport_icon(
                    ui,
                    bm_center,
                    28.0,
                    15.5,
                    "motly_bar_bookmarks",
                    &bm_tip,
                    bm_active,
                    props.accent,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_BOOKMARK, pt, sz, col),
                ) {
                    action.toggle_bookmarks_popover = true;
                }
                if bm_count > 0 {
                    let badge_text = if bm_count > 99 {
                        "99+".to_string()
                    } else {
                        bm_count.to_string()
                    };
                    let bg = ui
                        .painter()
                        .layout_no_wrap(badge_text, bold(8.5), Color32::WHITE);
                    let bw = (bg.size().x + 6.0).max(13.0);
                    let bh = 13.0;
                    let badge_rect = Rect::from_center_size(
                        pos2(bm_center.x + 8.5, bm_center.y - 8.5),
                        vec2(bw, bh),
                    );
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(7), props.accent);
                    ui.painter()
                        .galley(badge_rect.center() - bg.size() * 0.5, bg, Color32::WHITE);
                }
                cursor_x -= 30.0;
            }

            if props.enable_lyrics && cursor_x - 15.0 >= right_min {
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    28.0,
                    15.5,
                    "motly_bar_lyrics",
                    s.lyrics_tab,
                    props.lyrics_open,
                    props.accent,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_MIC, pt, sz, col),
                ) {
                    action.toggle_lyrics = true;
                }
                cursor_x -= 30.0;
            }

            if props.enable_miniplayer && cursor_x - 15.0 >= right_min {
                let mini_tip = crate::i18n::keys(match props.lang {
                    Language::Vietnamese => "Trình phát thu nhỏ (Ctrl+M)",
                    Language::German => "Schwebender Miniplayer (Ctrl+M)",
                    Language::Russian => "Плавающий мини-плеер (Ctrl+M)",
                    Language::Spanish => "Minireproductor flotante (Ctrl+M)",
                    Language::ChineseSimplified => "悬浮迷你播放器 (Ctrl+M)",
                    Language::English => "Floating Miniplayer (Ctrl+M)",
                });
                if transport_icon(
                    ui,
                    pos2(cursor_x, cy),
                    28.0,
                    15.5,
                    "motly_bar_mini",
                    &mini_tip,
                    false,
                    props.accent,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_PIP, pt, sz, col),
                ) {
                    action.toggle_miniplayer = true;
                }
                cursor_x -= 24.0;
            } else {
                cursor_x -= 8.0;
            }

            let time_right = cursor_x;
            if duration > 0.0 && time_right - right_min > 86.0 {
                let right_str = if *props.show_remaining_time {
                    format!("-{}", format_duration_secs((duration - display_pos).max(0.0)))
                } else {
                    format_duration_secs(duration)
                };
                let time_str = format!("{} / {}", format_duration_secs(display_pos), right_str);
                let tg = ui
                    .painter()
                    .layout_no_wrap(time_str, regular(12.0), TEXT_SECONDARY);
                let trect = Rect::from_min_size(
                    pos2(time_right - tg.size().x - 4.0, cy - 11.0),
                    vec2(tg.size().x + 8.0, 22.0),
                );
                let tresp = ui
                    .interact(trect, Id::new("motly_time_toggle"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(s.time_remaining_tip);
                ui.painter().galley(
                    pos2(time_right - tg.size().x, cy - tg.size().y * 0.5),
                    tg,
                    if tresp.hovered() {
                        TEXT_PRIMARY
                    } else {
                        TEXT_SECONDARY
                    },
                );
                if tresp.clicked() {
                    *props.show_remaining_time = !*props.show_remaining_time;
                    action.time_mode_toggled = true;
                }
            }
        });

    action
}

#[allow(clippy::too_many_arguments)]
fn transport_icon(
    ui: &mut egui::Ui,
    center: egui::Pos2,
    hit_size: f32,
    icon_size: f32,
    id_salt: &str,
    tooltip: &str,
    active: bool,
    accent: Color32,
    draw: impl FnOnce(&egui::Context, &egui::Painter, egui::Pos2, f32, Color32),
) -> bool {
    let rect = Rect::from_center_size(center, Vec2::splat(hit_size));
    let resp = ui
        .interact(rect, Id::new(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12));
    let sc = spring_scale(
        ui.ctx(),
        resp.id,
        resp.hovered(),
        resp.is_pointer_button_down_on(),
    );
    if h > 0.01 {
        ui.painter()
            .circle_filled(center, hit_size * 0.46, glass(0.11 * h));
    }
    let col = if active {
        accent
    } else {
        lerp_color(TEXT_SECONDARY, Color32::WHITE, h)
    };
    draw(ui.ctx(), ui.painter(), center, icon_size * sc, col);
    if active {
        ui.painter()
            .circle_filled(pos2(center.x, rect.bottom() - 1.5), 2.0, accent);
    }
    resp.clicked()
}
