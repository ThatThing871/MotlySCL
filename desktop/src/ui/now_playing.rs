// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Immersive Apple Music / PureTune full-stage Now Playing sheet:
//! - Mode 0 (Cover Focus): Centered rounded square cover art, bold title/artist,
//!   sleek white scrubber with centered quality badge, transport controls + Heart,
//!   and slim centered volume bar over a deep atmospheric cover-color gradient.
//! - Mode 1 (Giant Synced Lyrics): Two-column Apple Music stage with left cover +
//!   compact controls and right frameless giant lyrics (`26pt` bold active line,
//!   pure CPU distance-based opacity falloff, translucent hover seek pill, smooth
//!   auto-scroll yielding to manual scroll — ZERO GPU blur shaders!).
//! - Mode 2 (Up Next Queue): Left cover + compact controls, right dark-glass queue.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::api::lyrics::TrackLyrics;
use crate::artwork::ArtworkCache;
use crate::audio::PlaybackSnapshot;
use crate::i18n::{tr, view_artist_profile_tip, Language};
use crate::models::{RepeatMode, StreamQuality, Track};
use crate::ui::display_text::{display_rich_text, display_tooltip};
use crate::ui::icons::{
    paint_heart, paint_lucide, paint_pause, paint_play, paint_repeat_one, LUCIDE_CHEVRON_DOWN,
    LUCIDE_COPY, LUCIDE_REPEAT, LUCIDE_SHUFFLE, LUCIDE_SKIP_BACK, LUCIDE_SKIP_FORWARD,
    LUCIDE_TRASH, LUCIDE_VOLUME_HIGH, LUCIDE_VOLUME_LOW, LUCIDE_VOLUME_MUTE,
};
use crate::ui::lyrics_view::{render_lyrics_column, LyricsColumnProps};
use crate::ui::player_bar::paint_seek_hover_pill;
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, format_duration_secs, glass, lerp_color, regular, semibold,
    spring_scale, with_alpha, with_dark_surface, AMBER_PREVIEW, NP_TEXT_MUTED, NP_TEXT_SECONDARY,
    TEXT_PRIMARY,
};
use crate::ui::titlebar::{drag_area, right_controls_width, TITLEBAR_HEIGHT};
use crate::ui::widgets::{
    attach_like_hover, chip_toggle, effective_track_like, paint_artwork_hero_on,
    paint_liquid_glass_card, paint_spinner, soft_shadow, track_row,
};

pub struct NowPlayingProps<'a> {
    pub artwork: &'a mut ArtworkCache,
    pub current_track: Option<&'a Track>,
    pub current_quality: Option<StreamQuality>,
    pub snap: &'a PlaybackSnapshot,
    pub buffering: bool,
    pub repeat: RepeatMode,
    pub drag_seek: &'a mut Option<f64>,
    pub volume: &'a mut f32,
    pub muted_restore: &'a mut Option<f32>,
    pub show_remaining_time: &'a mut bool,
    pub queue: &'a [Track],
    pub queue_index: Option<usize>,
    pub show_lyrics: &'a mut bool,
    pub karaoke_lyrics: &'a mut bool,
    pub lyrics_sync_offset: f32,
    pub playback_speed: f32,
    pub enable_lyrics: bool,
    pub enable_radio: bool,
    pub lyrics: Option<&'a TrackLyrics>,
    pub lyrics_busy: bool,
    pub lyrics_error: Option<&'a str>,
    pub compact_rows: bool,
    pub accent: Color32,
    pub time: f64,
    pub slide_t: f32,
    pub dock_art_rect: Rect,
    pub frameless: bool,
    pub lang: Language,
}

#[derive(Default)]
pub struct NowPlayingAction {
    pub close: bool,
    pub toggle_play: bool,
    pub prev: bool,
    pub next: bool,
    pub cycle_repeat: bool,
    pub seek_secs: Option<f64>,
    pub volume_changed: Option<f32>,
    pub volume_committed: Option<f32>,
    pub time_mode_toggled: bool,
    pub karaoke_toggled: bool,
    pub set_lyrics_offset: Option<f32>,
    pub toggle_like: Option<(u64, bool)>,
    pub copy_link: Option<String>,
    pub play_queue_index: Option<usize>,
    pub remove_queue_index: Option<usize>,
    pub play_next_track: Option<Track>,
    pub move_queue_item: Option<(usize, isize)>,
    pub shuffle_queue: bool,
    pub clear_queue: bool,
    pub open_artist: Option<u64>,
    pub fetch_lyrics: bool,
    pub fetch_lyrics_force: bool,
    pub lyrics_needs_smooth_pacing: bool,
    pub lyrics_next_wake_secs: Option<f64>,
    pub start_radio: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StageMode {
    Cover = 0,
    Lyrics = 1,
    Queue = 2,
}

pub fn render_now_playing(ui: &mut Ui, props: NowPlayingProps<'_>) -> NowPlayingAction {
    // Now Playing is always a velvety dark cinema stage, even when the library uses Apple Pearl Light.
    with_dark_surface(|| render_now_playing_inner(ui, props))
}

fn render_now_playing_inner(ui: &mut Ui, mut props: NowPlayingProps<'_>) -> NowPlayingAction {
    let mut action = NowPlayingAction::default();
    let s = tr(props.lang);
    if !props.enable_lyrics {
        *props.show_lyrics = false;
    }

    let open_t = props.slide_t.clamp(0.0, 1.0);
    let chrome_alpha = ((open_t - 0.16) / 0.56).clamp(0.0, 1.0);
    let slide_offset = (1.0 - open_t) * 28.0;
    let area = ui.max_rect().translate(vec2(0.0, slide_offset));
    let resting_area = ui.max_rect();

    // Top drag strip for frameless window (excluding top-right controls)
    let right_reserve = right_controls_width(props.frameless) + 12.0;
    if open_t > 0.5 {
        drag_area(
            ui,
            Rect::from_min_size(
                ui.max_rect().min,
                vec2((area.width() - right_reserve).max(80.0), TITLEBAR_HEIGHT),
            ),
            "now_playing",
            props.frameless,
        );
    }

    // Sync StageMode with external `props.show_lyrics` toggles (e.g. clicking Lyrics mic on Player Bar)
    let mode_id = Id::new("motly_np_stage_mode");
    let prev_lyr_id = Id::new("motly_np_prev_show_lyrics_v2");
    let mut mode_raw = ui.ctx().data_mut(|d| {
        let prev_lyr = d.get_temp::<bool>(prev_lyr_id).unwrap_or(false);
        let mut m = d
            .get_temp::<u8>(mode_id)
            .unwrap_or(if *props.show_lyrics { 1 } else { 0 });
        if *props.show_lyrics && !prev_lyr {
            m = 1;
        } else if !*props.show_lyrics && prev_lyr && m == 1 {
            m = 0;
        }
        if !props.enable_lyrics && m == 1 {
            m = 0;
        }
        d.insert_temp(prev_lyr_id, *props.show_lyrics);
        d.insert_temp(mode_id, m);
        m
    });
    let mut mode = match mode_raw {
        1 => StageMode::Lyrics,
        2 => StageMode::Queue,
        _ => StageMode::Cover,
    };

    // ── Minimal Top-Left Header (Close Chevron + Translucent Mode Pill) ─────
    let top_pad = 10.0;
    let header_rect = Rect::from_min_size(
        pos2(area.left() + 18.0, area.top() + top_pad),
        vec2((area.width() - 20.0 - right_reserve).max(160.0), 34.0),
    );
    if chrome_alpha > 0.01 {
        let mut head_ui = ui.new_child(egui::UiBuilder::new().max_rect(header_rect));
        if chrome_alpha < 0.995 {
            head_ui.multiply_opacity(chrome_alpha);
        }
        head_ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;

        // Subtle chevron-down close trigger (matches Image 1 top-left)
        let (close_rect, close_resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let close_resp = close_resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(s.close_now_playing_esc_tip);
        let ch = anim_bool(
            ui.ctx(),
            close_resp.id.with("h"),
            close_resp.hovered(),
            0.14,
        );
        ui.painter()
            .circle_filled(close_rect.center(), 15.0, glass(0.06 + 0.10 * ch));
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_CHEVRON_DOWN,
            close_rect.center(),
            17.0,
            lerp_color(NP_TEXT_SECONDARY, Color32::WHITE, ch),
        );
        if close_resp.clicked() {
            action.close = true;
        }

        // Unified Apple segmented glass capsule: Cover | Lyrics | Up Next
        // with spring-sliding active pill (interpolates x + width with gentle velocity stretch).
        let queue_lbl = format!("{} · {}", s.up_next, props.queue.len());
        let mut segments: Vec<(StageMode, &str, Option<&str>)> = Vec::with_capacity(3);
        segments.push((StageMode::Cover, s.now_playing_tab, Some(s.now_playing_upper)));
        if props.enable_lyrics {
            segments.push((StageMode::Lyrics, s.lyrics_tab, None));
        }
        segments.push((StageMode::Queue, &queue_lbl, None));

        let next_mode = np_segmented_mode_capsule(ui, &segments, mode, props.accent);
        if next_mode != mode {
            mode = next_mode;
            *props.show_lyrics = mode == StageMode::Lyrics;
            if *props.show_lyrics && props.lyrics.is_none() && !props.lyrics_busy {
                action.fetch_lyrics = true;
            }
            mode_raw = next_mode as u8;
            ui.ctx().data_mut(|d| {
                d.insert_temp(mode_id, mode_raw);
                d.insert_temp(prev_lyr_id, *props.show_lyrics);
            });
        }

        // Karaoke word-sweep toggle pill + compact per-track Sync Offset pill when Lyrics is active
        if mode == StageMode::Lyrics && props.enable_lyrics {
            let karaoke_lbl = match props.lang {
                Language::Vietnamese => "♪ Karaoke",
                Language::ChineseSimplified => "♪ 卡拉OK",
                _ => "♪ Karaoke",
            };
            if np_mode_pill(ui, karaoke_lbl, *props.karaoke_lyrics, props.accent, None) {
                *props.karaoke_lyrics = !*props.karaoke_lyrics;
                action.karaoke_toggled = true;
            }
            if props.lyrics.is_some_and(|l| !l.synced.is_empty()) {
                let shift_down = ui.input(|i| i.modifiers.shift);
                let step = if shift_down { 0.05_f32 } else { 0.25_f32 };
                let cur_off = props.lyrics_sync_offset;
                let off_tip = match props.lang {
                    Language::Vietnamese => {
                        "Chỉnh độ lệch lời (±0.25s, giữ Shift ±0.05s). Bấm vào số để đặt lại 0.0s, hoặc chuột phải vào 1 câu hát để khớp ngay."
                    }
                    Language::ChineseSimplified => {
                        "调整歌词偏移（±0.25s，按住 Shift ±0.05s）。点击数值重置，或右键任意歌词行立即同步。"
                    }
                    _ => {
                        "Adjust lyrics sync (±0.25s, Shift ±0.05s). Click value to reset, or right-click any lyric line to snap immediately."
                    }
                };
                if np_sync_stepper_pill(ui, cur_off, step, props.accent, off_tip, &mut action) {
                    ui.ctx().request_repaint();
                }
            }
        }

        // Copy SoundCloud link subtle button tucked in header
        if let Some(url) = props.current_track.and_then(|t| t.permalink_url.as_ref()) {
            let (cr, cresp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
            let cresp = cresp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.copy_sc_link_tip);
            let lh = anim_bool(ui.ctx(), cresp.id.with("h"), cresp.hovered(), 0.14);
            if lh > 0.01 {
                ui.painter().circle_filled(cr.center(), 14.0, glass(0.10 * lh));
            }
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_COPY,
                cr.center(),
                14.0,
                lerp_color(NP_TEXT_MUTED, Color32::WHITE, lh),
            );
            if cresp.clicked() {
                action.copy_link = Some(url.clone());
            }
        }
        });
    }

    let Some(track) = props.current_track else {
        ui.add_space(140.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(s.nothing_playing)
                    .font(semibold(18.0))
                    .color(TEXT_PRIMARY),
            );
        });
        return action;
    };

    let pad_x = if resting_area.width() < 700.0 { 16.0 } else { 40.0 };
    let content = Rect::from_min_max(
        pos2(resting_area.left() + pad_x, resting_area.top() + top_pad + 42.0),
        pos2(resting_area.right() - pad_x, resting_area.bottom() - 18.0),
    );

    let wide = content.width() >= 760.0;
    let (split_raw, _) = crate::ui::spring::spring_f32(
        ui.ctx(),
        Id::new("motly_np_split_sp"),
        if wide && mode != StageMode::Cover {
            1.0
        } else {
            0.0
        },
        280.0,
        33.5,
        0.002,
    );
    let split_t = split_raw.clamp(0.0, 1.0);

    if wide {
        render_unified_wide_stage(
            ui,
            content,
            track,
            mode,
            mode_id,
            prev_lyr_id,
            split_t,
            &mut props,
            &mut action,
        );
    } else {
        match mode {
            StageMode::Cover => {
                render_cover_focus_stage(ui, content, track, &mut props, &mut action);
            }
            StageMode::Lyrics => {
                render_split_lyrics_stage(ui, content, track, &mut props, &mut action);
            }
            StageMode::Queue => {
                render_split_queue_stage(ui, content, track, &mut props, &mut action);
            }
        }
    }

    action
}

/// Unified Apple Music wide-stage renderer with:
/// 1. Shared-element avatar zoom/morph from Player Bar dock (`open_t`: 0.0 -> 1.0)
/// 2. Smooth horizontal glide of Album Cover + controls between Centered Cover Focus (`split_t = 0`)
///    and Left Split Lyrics / Queue (`split_t = 1`), plus click-on-cover toggle!
#[allow(clippy::too_many_arguments)]
fn render_unified_wide_stage(
    ui: &mut Ui,
    content: Rect,
    track: &Track,
    mode: StageMode,
    mode_id: Id,
    prev_lyr_id: Id,
    split_t: f32,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    let s = tr(props.lang);
    let open_t = props.slide_t.clamp(0.0, 1.0);
    let (play_scale_raw, _) = crate::ui::spring::spring_f32(
        ui.ctx(),
        Id::new("motly_np_art_breathe_sp"),
        if props.snap.is_playing { 1.0 } else { 0.0 },
        260.0,
        28.0,
        0.002,
    );
    let play_scale_t = play_scale_raw.clamp(0.0, 1.0);
    let breathe = 0.955 + 0.045 * play_scale_t;

    // Centered Cover Focus geometry
    let center_col_w = (content.width() - 24.0).clamp(240.0, 410.0);
    let center_art = (content.height() - 255.0)
        .min(center_col_w - 24.0)
        .clamp(124.0, 344.0)
        * breathe;
    let center_top =
        (content.top() + ((content.height() - (center_art + 225.0)) * 0.44).max(4.0))
            .max(content.top());
    let center_cx = content.center().x;
    let center_cy = center_top + center_art * 0.5;

    // Left Split geometry
    let left_w = (content.width() * 0.42).clamp(270.0, 400.0);
    let left_rect = Rect::from_min_size(content.min, vec2(left_w, content.height()));
    let left_art = (left_rect.width() - 36.0)
        .min(left_rect.height() - 210.0)
        .clamp(120.0, 308.0)
        * breathe;
    let left_top = left_rect.top() + ((left_rect.height() - (left_art + 178.0)) * 0.44).max(6.0);
    let left_cx = left_rect.center().x;
    let left_cy = left_top + left_art * 0.5;

    // Interpolate between Cover Focus and Split Left
    let stage_cx = egui::lerp(center_cx..=left_cx, split_t);
    let stage_cy = egui::lerp(center_cy..=left_cy, split_t);
    let stage_side = egui::lerp(center_art..=left_art, split_t);
    let stage_col_w = egui::lerp(center_col_w..=left_art.max(240.0).min(left_w - 16.0), split_t);

    // Shared-element zoom directly between the exact 44×44 Player Bar avatar and Now Playing hero
    let origin_c = props.dock_art_rect.center();
    let origin_side = props
        .dock_art_rect
        .width()
        .max(crate::ui::player_bar::CAPSULE_ART_SIDE);
    let art_c = pos2(
        egui::lerp(origin_c.x..=stage_cx, open_t),
        egui::lerp(origin_c.y..=stage_cy, open_t),
    );
    let art_side = egui::lerp(origin_side..=stage_side, open_t);
    let art_radius = egui::lerp(crate::ui::player_bar::CAPSULE_ART_RADIUS..=18.0_f32, open_t);

    let base_art_rect = Rect::from_center_size(art_c, Vec2::splat(art_side));
    let art_resp = ui
        .interact(
            base_art_rect,
            Id::new("motly_np_hero_art_click"),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    let press_sc = spring_scale(
        ui.ctx(),
        Id::new("motly_np_hero_art_spring"),
        art_resp.hovered() && open_t > 0.9,
        art_resp.is_pointer_button_down_on(),
    );
    let art_rect = Rect::from_center_size(art_c, Vec2::splat(art_side * press_sc));
    paint_np_hero_cover(ui, props.artwork, track, art_rect, art_radius, open_t, 36.0, 0.60);

    // Clicking the hero album cover smoothly toggles Cover Focus <-> Lyrics (Apple Music gesture)
    if art_resp.clicked() && open_t > 0.85 && props.enable_lyrics {
        let next = if mode == StageMode::Cover {
            StageMode::Lyrics
        } else {
            StageMode::Cover
        };
        *props.show_lyrics = next == StageMode::Lyrics;
        if *props.show_lyrics && props.lyrics.is_none() && !props.lyrics_busy {
            action.fetch_lyrics = true;
        }
        ui.ctx().data_mut(|d| {
            d.insert_temp(mode_id, next as u8);
            d.insert_temp(prev_lyr_id, *props.show_lyrics);
        });
    }

    // Meta + Scrubber + Transport smoothly glide and crossfade with the album cover
    let chrome_alpha = ((open_t - 0.18) / 0.54).clamp(0.0, 1.0);
    if chrome_alpha > 0.01 {
        let mut ctrl_ui = ui.new_child(egui::UiBuilder::new().max_rect(content));
        if chrome_alpha < 0.995 {
            ctrl_ui.multiply_opacity(chrome_alpha);
        }
        let ui = &mut ctrl_ui;
        let mut y = stage_cy + stage_side * 0.5 + (20.0 - 4.0 * split_t) + (1.0 - open_t) * 20.0;
        let title_sz = 19.0 - 1.5 * split_t;
        let meta_rect = Rect::from_min_size(pos2(stage_cx - stage_col_w * 0.5, y), vec2(stage_col_w, 52.0));
        let mut meta_ui = ui.new_child(egui::UiBuilder::new().max_rect(meta_rect));
        meta_ui.vertical_centered(|ui| {
            ui.add(
                egui::Label::new(display_rich_text(
                    ui,
                    &track.title,
                    bold(title_sz),
                    TEXT_PRIMARY,
                ))
                .truncate(),
            );
            ui.add_space(3.0);
            paint_clickable_artist(ui, track, 13.0, props.accent, props.lang, action);
        });
        y += 54.0;

        let scrub_rect =
            Rect::from_min_size(pos2(stage_cx - stage_col_w * 0.5, y), vec2(stage_col_w, 34.0));
        paint_np_scrubber(ui, scrub_rect, track, props, action, split_t < 0.5);
        y += 44.0 - 4.0 * split_t;

        let trans_rect =
            Rect::from_min_size(pos2(stage_cx - stage_col_w * 0.5, y), vec2(stage_col_w, 44.0));
        paint_np_transport(ui, trans_rect, track, props, action, split_t >= 0.5);
        y += 50.0;

        if split_t < 0.35 && y + 26.0 <= content.bottom() {
            let vol_rect =
                Rect::from_min_size(pos2(stage_cx - stage_col_w * 0.5, y), vec2(stage_col_w, 26.0));
            paint_np_volume(ui, vol_rect, props, action);
            y += 30.0;
        }

        if split_t < 0.35
            && props.current_quality.is_some_and(StreamQuality::is_preview)
            && y + 18.0 <= content.bottom()
        {
            ui.painter().text(
                pos2(stage_cx, y + 8.0),
                Align2::CENTER_CENTER,
                s.preview_now_playing_note,
                semibold(11.0),
                AMBER_PREVIEW,
            );
        }
    }

    // Right column (Lyrics or Queue) glides smoothly in from the right as `split_t` -> 1.0
    let right_alpha = (split_t * chrome_alpha).clamp(0.0, 1.0);
    if right_alpha > 0.02 {
        let slide_in_x = (1.0 - split_t) * 28.0;
        let right_rect = Rect::from_min_max(
            pos2(left_rect.right() + 32.0 + slide_in_x, content.top()),
            pos2(content.right() + slide_in_x, content.bottom()),
        );
        let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(right_rect));
        if right_alpha < 0.99 {
            right_ui.multiply_opacity(right_alpha);
        }
        match mode {
            StageMode::Lyrics => render_giant_lyrics_column(&mut right_ui, right_rect, props, action),
            StageMode::Queue => render_queue_right_panel(&mut right_ui, right_rect, props, action),
            StageMode::Cover => {}
        }
    }
}

/// Compact translucent Apple-style `− | +0.0s | +` lyrics sync stepper tucked into the Lyrics header.
fn np_sync_stepper_pill(
    ui: &mut Ui,
    cur_off: f32,
    step: f32,
    accent: Color32,
    tooltip: &str,
    action: &mut NowPlayingAction,
) -> bool {
    let active = cur_off.abs() >= 0.01;
    let val_lbl = if !active {
        "0.0s".to_string()
    } else if (cur_off * 10.0 - (cur_off * 10.0).round()).abs() < 0.05 {
        format!("{cur_off:+.1}s")
    } else {
        format!("{cur_off:+.2}s")
    };
    let val_g = ui.painter().layout_no_wrap(
        val_lbl,
        semibold(11.5),
        if active { Color32::WHITE } else { NP_TEXT_SECONDARY },
    );
    let btn_w = 22.0_f32;
    let mid_w = (val_g.size().x + 10.0).max(40.0);
    let total_w = btn_w * 2.0 + mid_w;
    let (pill_rect, _) = ui.allocate_exact_size(vec2(total_w, 28.0), Sense::hover());

    let fill = if active {
        with_alpha(accent, 0.24)
    } else {
        glass(0.07)
    };
    let stroke = if active {
        with_alpha(accent, 0.55)
    } else {
        glass(0.14)
    };
    ui.painter()
        .rect_filled(pill_rect, CornerRadius::same(14), fill);
    ui.painter().rect_stroke(
        pill_rect,
        CornerRadius::same(14),
        Stroke::new(1.0_f32, stroke),
        StrokeKind::Inside,
    );

    let minus_rect = Rect::from_min_size(pill_rect.min, vec2(btn_w, 28.0));
    let mid_rect = Rect::from_min_size(pos2(minus_rect.right(), pill_rect.top()), vec2(mid_w, 28.0));
    let plus_rect = Rect::from_min_size(pos2(mid_rect.right(), pill_rect.top()), vec2(btn_w, 28.0));

    let minus_resp = ui
        .interact(minus_rect, Id::new("motly_np_lyr_off_minus"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let mid_resp = ui
        .interact(mid_rect, Id::new("motly_np_lyr_off_reset"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let plus_resp = ui
        .interact(plus_rect, Id::new("motly_np_lyr_off_plus"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);

    if minus_resp.hovered() {
        ui.painter()
            .circle_filled(minus_rect.center(), 10.0, glass(0.14));
    }
    if plus_resp.hovered() {
        ui.painter()
            .circle_filled(plus_rect.center(), 10.0, glass(0.14));
    }
    ui.painter().text(
        minus_rect.center(),
        Align2::CENTER_CENTER,
        "−",
        bold(13.0),
        if minus_resp.hovered() {
            Color32::WHITE
        } else {
            NP_TEXT_SECONDARY
        },
    );
    ui.painter().galley(
        mid_rect.center() - val_g.size() * 0.5,
        val_g,
        if active || mid_resp.hovered() {
            Color32::WHITE
        } else {
            NP_TEXT_SECONDARY
        },
    );
    ui.painter().text(
        plus_rect.center(),
        Align2::CENTER_CENTER,
        "+",
        bold(13.0),
        if plus_resp.hovered() {
            Color32::WHITE
        } else {
            NP_TEXT_SECONDARY
        },
    );

    let mut changed = false;
    if minus_resp.clicked() {
        action.set_lyrics_offset = Some((cur_off - step).clamp(-30.0, 30.0));
        changed = true;
    } else if plus_resp.clicked() {
        action.set_lyrics_offset = Some((cur_off + step).clamp(-30.0, 30.0));
        changed = true;
    } else if mid_resp.clicked() && active {
        action.set_lyrics_offset = Some(0.0);
        changed = true;
    }
    changed
}

fn np_segmented_mode_capsule(
    ui: &mut Ui,
    segments: &[(StageMode, &str, Option<&str>)],
    current: StageMode,
    accent: Color32,
) -> StageMode {
    let mut selected = current;
    let pad = 2.0_f32;
    let total_h = 28.0_f32;
    let pill_h = total_h - pad * 2.0;

    let mut widths = Vec::with_capacity(segments.len());
    let mut offsets = Vec::with_capacity(segments.len());
    let mut cursor_x = pad;
    for &(_, label, _) in segments {
        let w = (ui
            .painter()
            .layout_no_wrap(label.to_string(), semibold(11.5), Color32::WHITE)
            .size()
            .x
            + 20.0)
            .max(54.0);
        offsets.push(cursor_x);
        widths.push(w);
        cursor_x += w;
    }
    let total_w = cursor_x + pad;
    let (capsule_rect, _) = ui.allocate_exact_size(vec2(total_w, total_h), Sense::hover());

    ui.painter()
        .rect_filled(capsule_rect, CornerRadius::same(14), glass(0.07));
    ui.painter().rect_stroke(
        capsule_rect,
        CornerRadius::same(14),
        Stroke::new(1.0_f32, glass(0.14)),
        StrokeKind::Inside,
    );

    if let Some(active_idx) = segments.iter().position(|(m, _, _)| *m == current) {
        let target_x = offsets[active_idx];
        let target_w = widths[active_idx];
        let (pill_x, pill_vel) = crate::ui::spring::spring_f32(
            ui.ctx(),
            Id::new("motly_np_seg_x"),
            target_x,
            420.0,
            30.0,
            0.15,
        );
        let (pill_w, _) = crate::ui::spring::spring_f32(
            ui.ctx(),
            Id::new("motly_np_seg_w"),
            target_w,
            420.0,
            32.0,
            0.15,
        );
        let stretch = (pill_vel.abs() * 0.004).min(5.0);
        let inner_bounds = capsule_rect.shrink(pad);
        let active_pill = Rect::from_min_size(
            pos2(capsule_rect.left() + pill_x - stretch * 0.5, capsule_rect.top() + pad),
            vec2((pill_w + stretch).max(20.0), pill_h),
        )
        .intersect(inner_bounds);
        ui.painter().rect_filled(
            active_pill,
            CornerRadius::same(12),
            Color32::from_rgba_unmultiplied(255, 255, 255, 38),
        );
        ui.painter().rect_stroke(
            active_pill,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, with_alpha(accent, 0.48)),
            StrokeKind::Inside,
        );
    }

    for (idx, &(seg_mode, label, tooltip)) in segments.iter().enumerate() {
        let seg_r = Rect::from_min_size(
            pos2(capsule_rect.left() + offsets[idx], capsule_rect.top() + pad),
            vec2(widths[idx], pill_h),
        );
        let mut resp = ui
            .interact(seg_r, Id::new(("motly_np_seg_btn", idx)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if let Some(tip) = tooltip {
            resp = resp.on_hover_text(tip);
        }
        let active = seg_mode == current;
        let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12));
        if !active && h > 0.01 {
            ui.painter()
                .rect_filled(seg_r, CornerRadius::same(12), glass(0.08 * h));
        }
        let fg = if active {
            Color32::WHITE
        } else {
            lerp_color(NP_TEXT_SECONDARY, Color32::WHITE, h)
        };
        let g = ui
            .painter()
            .layout_no_wrap(label.to_string(), semibold(11.5), fg);
        ui.painter().galley(seg_r.center() - g.size() * 0.5, g, fg);
        if resp.clicked() {
            selected = seg_mode;
        }
    }

    selected
}

fn np_mode_pill(
    ui: &mut Ui,
    label: &str,
    active: bool,
    accent: Color32,
    tooltip: Option<&str>,
) -> bool {
    let fg = if active {
        Color32::WHITE
    } else {
        NP_TEXT_SECONDARY
    };
    let g = ui.painter().layout_no_wrap(label.to_string(), semibold(11.5), fg);
    let size = vec2(g.size().x + 20.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let mut resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(tip) = tooltip {
        resp = resp.on_hover_text(tip);
    }
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12));
    let fill = if active {
        Color32::from_rgba_unmultiplied(255, 255, 255, 36)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, (14.0 + 16.0 * h) as u8)
    };
    let border = if active {
        with_alpha(accent, 0.45)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, (20.0 + 16.0 * h) as u8)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(14),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        rect.center() - g.size() * 0.5,
        g,
        lerp_color(fg, Color32::WHITE, h),
    );
    resp.clicked()
}

/// Paints the shared-element Now Playing hero cover: uses `Order::Foreground` during open/close
/// flight so it glides cleanly over the floating Player Bar capsule into/out of its `44×44` slot.
#[allow(clippy::too_many_arguments)]
fn paint_np_hero_cover(
    ui: &Ui,
    artwork: &mut ArtworkCache,
    track: &Track,
    art_rect: Rect,
    radius: f32,
    open_t: f32,
    shadow_blur: f32,
    shadow_alpha: f32,
) {
    let cover_url = track
        .artwork_url
        .as_deref()
        .or(track.artist_avatar_url.as_deref());
    if open_t < 0.985 {
        let fly_painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            Id::new("motly_np_flying_art"),
        ));
        soft_shadow(
            &fly_painter,
            art_rect,
            radius,
            shadow_blur * open_t,
            shadow_alpha * open_t,
        );
        paint_artwork_hero_on(ui.ctx(), &fly_painter, artwork, cover_url, art_rect, radius);
    } else {
        soft_shadow(
            ui.painter(),
            art_rect,
            radius,
            shadow_blur * open_t,
            shadow_alpha * open_t,
        );
        paint_artwork_hero_on(ui.ctx(), ui.painter(), artwork, cover_url, art_rect, radius);
    }
}

/// Image 1 — Centered PureTune / Apple Music Cover Focus Stage.
fn render_cover_focus_stage(
    ui: &mut Ui,
    content: Rect,
    track: &Track,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    let s = tr(props.lang);
    let col_w = (content.width() - 24.0).clamp(240.0, 410.0);
    let base_art = (content.height() - 255.0)
        .min(col_w - 24.0)
        .clamp(124.0, 344.0);
    let (play_scale_raw, _) = crate::ui::spring::spring_f32(
        ui.ctx(),
        Id::new("motly_np_art_breathe_sp"),
        if props.snap.is_playing { 1.0 } else { 0.0 },
        260.0,
        28.0,
        0.002,
    );
    let play_scale_t = play_scale_raw.clamp(0.0, 1.0);
    let art_side = base_art * (0.955 + 0.045 * play_scale_t);
    let total_block_h = art_side + 225.0;
    let top_y = (content.top() + ((content.height() - total_block_h) * 0.44).max(4.0))
        .max(content.top());
    let cx = content.center().x;

    // 1. Centered Giant Rounded Square Album Cover zooming to/from exact Player Bar avatar
    let open_t = props.slide_t.clamp(0.0, 1.0);
    let target_c = pos2(cx, top_y + art_side * 0.5);
    let origin_c = props.dock_art_rect.center();
    let origin_side = props
        .dock_art_rect
        .width()
        .max(crate::ui::player_bar::CAPSULE_ART_SIDE);
    let draw_c = pos2(
        egui::lerp(origin_c.x..=target_c.x, open_t),
        egui::lerp(origin_c.y..=target_c.y, open_t),
    );
    let draw_side = egui::lerp(origin_side..=art_side, open_t);
    let draw_r = egui::lerp(crate::ui::player_bar::CAPSULE_ART_RADIUS..=18.0_f32, open_t);
    let art_rect = Rect::from_center_size(draw_c, Vec2::splat(draw_side));
    paint_np_hero_cover(ui, props.artwork, track, art_rect, draw_r, open_t, 38.0, 0.62);

    let chrome_alpha = ((open_t - 0.18) / 0.54).clamp(0.0, 1.0);
    if chrome_alpha <= 0.01 {
        return;
    }
    let mut ctrl_ui = ui.new_child(egui::UiBuilder::new().max_rect(content));
    if chrome_alpha < 0.995 {
        ctrl_ui.multiply_opacity(chrome_alpha);
    }
    let ui = &mut ctrl_ui;

    // 2. Centered Bold Title + Muted Clickable Artist
    let mut y = target_c.y + art_side * 0.5 + 20.0 + (1.0 - open_t) * 20.0;
    let meta_rect = Rect::from_min_size(pos2(cx - col_w * 0.5, y), vec2(col_w, 54.0));
    let mut meta_ui = ui.new_child(egui::UiBuilder::new().max_rect(meta_rect));
    meta_ui.vertical_centered(|ui| {
        ui.add(
            egui::Label::new(display_rich_text(ui, &track.title, bold(19.0), TEXT_PRIMARY))
                .truncate(),
        );
        ui.add_space(3.0);
        paint_clickable_artist(ui, track, 13.5, props.accent, props.lang, action);
    });
    y += 56.0;

    // 3. Centered Sleek White Scrubber + Elapsed · Quality Badge · Duration
    let scrub_rect = Rect::from_min_size(pos2(cx - col_w * 0.5, y), vec2(col_w, 36.0));
    paint_np_scrubber(ui, scrub_rect, track, props, action, true);
    y += 46.0;

    // 4. Centered Transport Controls (Repeat · Prev · Play/Pause · Next · Heart)
    let trans_rect = Rect::from_min_size(pos2(cx - col_w * 0.5, y), vec2(col_w, 46.0));
    paint_np_transport(ui, trans_rect, track, props, action, false);
    y += 52.0;

    // 5. Centered Slim Volume Bar
    if y + 26.0 <= content.bottom() {
        let vol_rect = Rect::from_min_size(pos2(cx - col_w * 0.5, y), vec2(col_w, 26.0));
        paint_np_volume(ui, vol_rect, props, action);
        y += 30.0;
    }

    if props.current_quality.is_some_and(StreamQuality::is_preview) && y + 18.0 <= content.bottom()
    {
        ui.painter().text(
            pos2(cx, y + 8.0),
            Align2::CENTER_CENTER,
            s.preview_now_playing_note,
            semibold(11.0),
            AMBER_PREVIEW,
        );
    }
}

/// Narrow-viewport Giant Synced & Karaoke Lyrics Stage (wide viewports use `render_unified_wide_stage`).
fn render_split_lyrics_stage(
    ui: &mut Ui,
    content: Rect,
    track: &Track,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    let ctrl_h = 84.0;
    let lyrics_rect = Rect::from_min_max(
        content.min,
        pos2(
            content.right(),
            (content.bottom() - ctrl_h).max(content.top() + 80.0),
        ),
    );
    let ctrl_r = Rect::from_min_max(pos2(content.left(), lyrics_rect.bottom() + 6.0), content.max);
    let sc_r = Rect::from_min_size(ctrl_r.min, vec2(ctrl_r.width(), 32.0));
    paint_np_scrubber(ui, sc_r, track, props, action, false);
    let tr_r = Rect::from_min_size(
        pos2(ctrl_r.left(), sc_r.bottom() + 4.0),
        vec2(ctrl_r.width(), 40.0),
    );
    paint_np_transport(ui, tr_r, track, props, action, true);

    render_giant_lyrics_column(ui, lyrics_rect, props, action);
}

/// Mode 2 — Narrow-viewport Up Next Queue Stage (wide viewports use `render_unified_wide_stage`).
fn render_split_queue_stage(
    ui: &mut Ui,
    content: Rect,
    _track: &Track,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    render_queue_right_panel(ui, content, props, action);
}

fn render_queue_right_panel(
    ui: &mut Ui,
    right_rect: Rect,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    let s = tr(props.lang);

    paint_liquid_glass_card(ui.painter(), right_rect, 18, 0.25, None);
    let inner = right_rect.shrink2(vec2(14.0, 12.0));
    let mut rui = ui.new_child(egui::UiBuilder::new().max_rect(inner));

    rui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("{}  ·  {}", s.up_next, props.queue.len()))
                .font(bold(16.0))
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (tr_r, tresp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            let tresp = tresp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.clear_queue_tip);
            let th = anim_bool(ui.ctx(), tresp.id.with("h"), tresp.hovered(), 0.12);
            if th > 0.01 {
                ui.painter()
                    .circle_filled(tr_r.center(), 14.0, glass(0.10 * th));
            }
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_TRASH,
                tr_r.center(),
                14.5,
                lerp_color(NP_TEXT_SECONDARY, Color32::WHITE, th),
            );
            if tresp.clicked() {
                action.clear_queue = true;
            }

            ui.add_space(4.0);
            let (sr, sresp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            let sresp = sresp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.shuffle_upcoming_tip);
            let sh = anim_bool(ui.ctx(), sresp.id.with("h"), sresp.hovered(), 0.12);
            if sh > 0.01 {
                ui.painter()
                    .circle_filled(sr.center(), 14.0, glass(0.10 * sh));
            }
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_SHUFFLE,
                sr.center(),
                14.5,
                lerp_color(NP_TEXT_SECONDARY, Color32::WHITE, sh),
            );
            if sresp.clicked() {
                action.shuffle_queue = true;
            }

            if props.enable_radio {
                ui.add_space(4.0);
                if chip_toggle(ui, "Radio", false, props.accent).clicked() {
                    action.start_radio = true;
                }
            }
        });
    });

    rui.add_space(8.0);
    ScrollArea::vertical()
        .id_salt("motly_np_queue")
        .auto_shrink([false, false])
        .show(&mut rui, |ui| {
            for (i, item) in props.queue.iter().enumerate() {
                let is_cur = props.queue_index == Some(i);
                let r = track_row(
                    ui,
                    ("np_q", i, item.id),
                    i,
                    item,
                    is_cur,
                    props.snap.is_playing,
                    true,
                    props.compact_rows,
                    props.artwork,
                    props.accent,
                    props.time,
                    props.lang,
                );
                if r.play {
                    action.play_queue_index = Some(i);
                }
                if r.play_next {
                    action.play_next_track = Some(item.clone());
                }
                if r.toggle_like {
                    let (liked, _) = effective_track_like(item);
                    action.toggle_like = Some((item.id, !liked));
                }
                if r.move_up {
                    action.move_queue_item = Some((i, -1));
                }
                if r.move_down {
                    action.move_queue_item = Some((i, 1));
                }
                if r.remove {
                    action.remove_queue_index = Some(i);
                }
                if r.copy_link {
                    action.copy_link = item.permalink_url.clone();
                }
                if let Some(aid) = r.open_artist {
                    action.open_artist = Some(aid);
                }
            }
            ui.add_space(24.0);
        });
}

/// Delegates the right-hand synced & Karaoke lyrics stage to the dedicated
/// `lyrics_view` Depth-Focus 60fps engine (constant slot height, smooth distance scale +
/// per-vertex viewport dissolve, monotonic phase-locked Karaoke clock).
fn render_giant_lyrics_column(
    ui: &mut Ui,
    rect: Rect,
    props: &NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    let out = render_lyrics_column(
        ui,
        rect,
        LyricsColumnProps {
            lyrics: props.lyrics,
            lyrics_busy: props.lyrics_busy,
            lyrics_error: props.lyrics_error,
            position_secs: props.snap.position_secs,
            is_playing: props.snap.is_playing,
            playback_speed: props.playback_speed,
            karaoke_enabled: *props.karaoke_lyrics,
            sync_offset_secs: props.lyrics_sync_offset,
            accent: props.accent,
            time: props.time,
            lang: props.lang,
        },
    );
    if out.seek_secs.is_some() {
        action.seek_secs = out.seek_secs;
    }
    if out.fetch_lyrics {
        action.fetch_lyrics = true;
    }
    if out.fetch_lyrics_force {
        action.fetch_lyrics_force = true;
    }
    action.lyrics_needs_smooth_pacing = out.needs_smooth_pacing;
    action.lyrics_next_wake_secs = out.next_wake_secs;
    if let Some(off) = out.set_sync_offset {
        action.set_lyrics_offset = Some(off);
    }
}

fn paint_clickable_artist(
    ui: &mut Ui,
    track: &Track,
    font_size: f32,
    accent: Color32,
    lang: Language,
    action: &mut NowPlayingAction,
) {
    if let Some(aid) = track.artist_id.filter(|&id| id > 0) {
        let resp = ui
            .add(
                egui::Label::new(display_rich_text(
                    ui,
                    &track.artist,
                    regular(font_size),
                    NP_TEXT_SECONDARY,
                ))
                .truncate()
                .sense(Sense::click()),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let resp = display_tooltip(resp, &view_artist_profile_tip(lang, &track.artist));
        if resp.hovered() {
            ui.painter().line_segment(
                [
                    pos2(resp.rect.left(), resp.rect.bottom() - 1.0),
                    pos2(resp.rect.right(), resp.rect.bottom() - 1.0),
                ],
                Stroke::new(1.0_f32, with_alpha(accent, 0.82)),
            );
        }
        if resp.clicked() {
            action.open_artist = Some(aid);
        }
    } else {
        ui.add(
            egui::Label::new(display_rich_text(
                ui,
                &track.artist,
                regular(font_size),
                NP_TEXT_SECONDARY,
            ))
            .truncate(),
        );
    }
}

/// Sleek Apple Music / PureTune monochrome white scrubber (`Image 1` style).
fn paint_np_scrubber(
    ui: &mut Ui,
    rect: Rect,
    track: &Track,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
    show_center_quality: bool,
) {
    let s = tr(props.lang);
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

    let bar_y = rect.top() + 8.0;
    let hit = Rect::from_center_size(pos2(rect.center().x, bar_y), vec2(rect.width(), 16.0));
    let resp = ui
        .interact(hit, Id::new("motly_np_scrubber"), Sense::click_and_drag())
        .on_hover_cursor(if duration > 0.0 {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Default
        });
    let sh = ease_out_cubic(anim_bool(
        ui.ctx(),
        Id::new("motly_np_scrub_h"),
        resp.hovered() || resp.dragged(),
        0.14,
    ));
    let bar_h = 4.0 + 2.2 * sh;
    let bar_r = Rect::from_center_size(pos2(rect.center().x, bar_y), vec2(rect.width(), bar_h));
    let cr = CornerRadius::same(3);

    ui.painter()
        .rect_filled(bar_r, cr, Color32::from_rgba_unmultiplied(255, 255, 255, 42));
    let fill_w = rect.width() * frac;
    if fill_w > 1.0 {
        ui.painter().rect_filled(
            Rect::from_min_size(bar_r.min, vec2(fill_w, bar_h)),
            cr,
            Color32::from_rgba_unmultiplied(255, 255, 255, (224.0 + 31.0 * sh) as u8),
        );
    }

    if props.buffering {
        let sweep = ((props.time * 0.9) % 1.0) as f32;
        let shim_w = rect.width() * 0.28;
        let s0 = (bar_r.left() + (rect.width() + shim_w) * sweep - shim_w)
            .clamp(bar_r.left(), bar_r.right());
        let s1 = (s0 + shim_w).clamp(bar_r.left(), bar_r.right());
        if s1 > s0 + 2.0 {
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(s0, bar_r.top()), pos2(s1, bar_r.bottom())),
                cr,
                with_alpha(props.accent, 0.55),
            );
        }
    }

    if sh > 0.02 && duration > 0.0 {
        ui.painter()
            .circle_filled(pos2(bar_r.left() + fill_w, bar_y), 5.5 * sh, Color32::WHITE);
    }

    if duration > 0.0 && rect.width() > 0.0 {
        if let Some(p) = resp.interact_pointer_pos() {
            let t = ((p.x - bar_r.left()) / rect.width()).clamp(0.0, 1.0) as f64 * duration;
            if resp.dragged_by(egui::PointerButton::Primary) {
                *props.drag_seek = Some(t);
            }
            if resp.drag_stopped_by(egui::PointerButton::Primary) || resp.clicked() {
                *props.drag_seek = None;
                action.seek_secs = Some(t);
            }
        }
        if sh > 0.02 {
            let ptr_pos = if resp.dragged_by(egui::PointerButton::Primary) {
                resp.interact_pointer_pos()
            } else {
                resp.hover_pos()
            };
            if let Some(hp) = ptr_pos {
                let hover_t =
                    ((hp.x - bar_r.left()) / rect.width()).clamp(0.0, 1.0) as f64 * duration;
                let over = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    Id::new("motly_np_seek_over"),
                ));
                paint_seek_hover_pill(
                    &over,
                    format_duration_secs(hover_t),
                    hp.x,
                    bar_r.top() - 16.0,
                    bar_r.left(),
                    bar_r.right(),
                    sh,
                );
            }
        }
    }

    // Row underneath scrubber: Elapsed | Optional Centered Quality Badge | Total/Remaining
    let time_y = bar_y + 18.0;
    crate::ui::theme::paint_tabular_time(
        ui.painter(),
        pos2(rect.left(), time_y),
        Align2::LEFT_CENTER,
        &format_duration_secs(display_pos),
        regular(11.0),
        NP_TEXT_MUTED,
    );

    if show_center_quality {
        let badge_txt = if let Some(q) = props.current_quality {
            Some(q.badge())
        } else if track.is_go_plus {
            Some("GO+")
        } else {
            None
        };
        if let Some(lbl) = badge_txt {
            let g = ui
                .painter()
                .layout_no_wrap(lbl.to_string(), semibold(10.5), NP_TEXT_SECONDARY);
            let pill_r = Rect::from_center_size(
                pos2(rect.center().x, time_y),
                vec2(g.size().x + 14.0, 17.0),
            );
            ui.painter().rect_filled(
                pill_r,
                CornerRadius::same(8),
                Color32::from_rgba_unmultiplied(255, 255, 255, 34),
            );
            ui.painter()
                .galley(pill_r.center() - g.size() * 0.5, g, NP_TEXT_SECONDARY);
        }
    }

    let right_str = if duration > 0.0 {
        if *props.show_remaining_time {
            format!("-{}", format_duration_secs((duration - display_pos).max(0.0)))
        } else {
            format_duration_secs(duration)
        }
    } else {
        "0:00".to_string()
    };
    let right_font = regular(11.0);
    let right_metrics =
        crate::ui::theme::measure_tabular_time(ui.painter(), &right_str, &right_font);
    let r_rect = Rect::from_min_size(
        pos2(rect.right() - right_metrics.total_w - 4.0, time_y - 8.0),
        vec2(right_metrics.total_w + 8.0, 16.0),
    );
    let r_resp = ui
        .interact(r_rect, Id::new("motly_np_time_toggle"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(s.time_remaining_tip);
    crate::ui::theme::paint_tabular_time_with_metrics(
        ui.painter(),
        pos2(rect.right(), time_y),
        Align2::RIGHT_CENTER,
        &right_str,
        right_font,
        if r_resp.hovered() {
            Color32::WHITE
        } else {
            NP_TEXT_MUTED
        },
        right_metrics,
    );
    if r_resp.clicked() {
        *props.show_remaining_time = !*props.show_remaining_time;
        action.time_mode_toggled = true;
    }
}

/// Centered Apple Music / PureTune transport row (`Repeat · Prev · Play/Pause · Next · Heart`).
fn paint_np_transport(
    ui: &mut Ui,
    rect: Rect,
    track: &Track,
    props: &NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
    compact: bool,
) {
    let s = tr(props.lang);
    let cx = rect.center().x;
    let cy = rect.center().y;
    let skip_dx = if compact { 52.0 } else { 64.0 };

    // Repeat (far left)
    let rep_active = props.repeat != RepeatMode::Off;
    let rep_one = props.repeat == RepeatMode::One;
    let rep_c = pos2(rect.left() + 16.0, cy);
    if np_icon_btn(
        ui,
        rep_c,
        32.0,
        if compact { 15.0 } else { 16.5 },
        "motly_np_repeat",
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

    // Prev
    if np_icon_btn(
        ui,
        pos2(cx - skip_dx, cy),
        38.0,
        if compact { 19.0 } else { 22.0 },
        "motly_np_prev",
        &crate::i18n::keys(s.prev_tip),
        false,
        props.accent,
        |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SKIP_BACK, pt, sz, col),
    ) {
        action.prev = true;
    }

    // Bold Play / Pause (pure white monochrome glyph with spring feedback, exact Image 1!)
    let play_c = pos2(cx, cy);
    let play_hit = Rect::from_center_size(play_c, Vec2::splat(46.0));
    let play_resp = ui
        .interact(play_hit, Id::new("motly_np_play"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if props.snap.is_playing {
            s.pause_space_tip
        } else {
            s.play_space_tip
        });
    let ph = ease_out_cubic(anim_bool(
        ui.ctx(),
        Id::new("motly_np_play_h"),
        play_resp.hovered(),
        0.14,
    ));
    let psc = spring_scale(
        ui.ctx(),
        Id::new("motly_np_play_sp"),
        play_resp.hovered(),
        play_resp.is_pointer_button_down_on(),
    );
    if ph > 0.01 {
        ui.painter().circle_filled(
            play_c,
            (if compact { 19.0 } else { 22.0 }) * psc,
            Color32::from_rgba_unmultiplied(255, 255, 255, (28.0 * ph) as u8),
        );
    }
    let glyph_sz = if compact { 10.5 } else { 12.5 };
    if props.buffering {
        paint_spinner(ui.painter(), play_c, glyph_sz, props.time, Color32::WHITE);
    } else if props.snap.is_playing {
        paint_pause(ui.painter(), play_c, glyph_sz * psc, Color32::WHITE);
    } else {
        paint_play(
            ui.painter(),
            play_c + vec2(1.8, 0.0),
            (glyph_sz + 0.8) * psc,
            Color32::WHITE,
        );
    }
    if play_resp.clicked() {
        action.toggle_play = true;
    }

    // Next
    if np_icon_btn(
        ui,
        pos2(cx + skip_dx, cy),
        38.0,
        if compact { 19.0 } else { 22.0 },
        "motly_np_next",
        &crate::i18n::keys(s.next_tip),
        false,
        props.accent,
        |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SKIP_FORWARD, pt, sz, col),
    ) {
        action.next = true;
    }

    // Heart (far right, crimson-pink filled when liked — matches Image 1!)
    let (liked, likes_count) = effective_track_like(track);
    let heart_c = pos2(rect.right() - 16.0, cy);
    let heart_r = Rect::from_center_size(heart_c, Vec2::splat(32.0));
    let hresp = attach_like_hover(
        ui.interact(heart_r, Id::new("motly_np_heart"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand),
        likes_count,
        if liked {
            s.unlike_track_tip
        } else {
            s.like_track_tip
        },
    );
    let hh = ease_out_cubic(anim_bool(ui.ctx(), hresp.id.with("h"), hresp.hovered(), 0.14));
    let pop = spring_scale(
        ui.ctx(),
        hresp.id.with("sp"),
        hresp.hovered(),
        hresp.is_pointer_button_down_on(),
    );
    if hh > 0.01 {
        ui.painter()
            .circle_filled(heart_c, 15.0, glass(0.12 * hh));
    }
    let hcol = if liked {
        props.accent
    } else {
        lerp_color(NP_TEXT_SECONDARY, Color32::WHITE, hh)
    };
    paint_heart(
        ui.ctx(),
        ui.painter(),
        heart_c,
        (if compact { 15.5 } else { 17.0 }) * pop,
        liked,
        hcol,
    );
    if hresp.clicked() {
        action.toggle_like = Some((track.id, !liked));
    }
}

/// Centered slim white Volume slider (`Image 1` bottom control).
fn paint_np_volume(
    ui: &mut Ui,
    rect: Rect,
    props: &mut NowPlayingProps<'_>,
    action: &mut NowPlayingAction,
) {
    let s = tr(props.lang);
    let cy = rect.center().y;
    let mute_c = pos2(rect.left() + 10.0, cy);
    let max_c = pos2(rect.right() - 10.0, cy);

    let vol_icon = if *props.volume <= 0.001 {
        LUCIDE_VOLUME_MUTE
    } else {
        LUCIDE_VOLUME_LOW
    };
    if np_icon_btn(
        ui,
        mute_c,
        24.0,
        13.5,
        "motly_np_vol_mute",
        if *props.volume <= 0.001 {
            s.unmute_tip
        } else {
            s.mute_tip
        },
        false,
        props.accent,
        |c, p, pt, sz, col| paint_lucide(c, p, vol_icon, pt, sz, col),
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

    paint_lucide(
        ui.ctx(),
        ui.painter(),
        LUCIDE_VOLUME_HIGH,
        max_c,
        13.5,
        NP_TEXT_MUTED,
    );

    let bar_left = rect.left() + 28.0;
    let bar_right = rect.right() - 28.0;
    let bar_w = (bar_right - bar_left).max(40.0);
    let hit = Rect::from_center_size(pos2((bar_left + bar_right) * 0.5, cy), vec2(bar_w, 20.0));
    let resp = ui
        .interact(hit, Id::new("motly_np_vol_slider"), Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::PointingHand);
    let vh = ease_out_cubic(anim_bool(
        ui.ctx(),
        Id::new("motly_np_vol_h"),
        resp.hovered() || resp.dragged(),
        0.14,
    ));
    let track_h = 3.5 + 1.5 * vh;
    let bar_r = Rect::from_center_size(hit.center(), vec2(bar_w, track_h));
    ui.painter().rect_filled(
        bar_r,
        CornerRadius::same(3),
        Color32::from_rgba_unmultiplied(255, 255, 255, 38),
    );
    let frac = props.volume.clamp(0.0, 1.0);
    if frac > 0.005 {
        ui.painter().rect_filled(
            Rect::from_min_size(bar_r.min, vec2(bar_w * frac, track_h)),
            CornerRadius::same(3),
            Color32::from_rgba_unmultiplied(255, 255, 255, (212.0 + 43.0 * vh) as u8),
        );
    }
    if vh > 0.02 {
        ui.painter()
            .circle_filled(pos2(bar_r.left() + bar_w * frac, cy), 5.0 * vh, Color32::WHITE);
    }
    if let Some(p) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() {
            let nv = ((p.x - bar_r.left()) / bar_w).clamp(0.0, 1.0);
            *props.volume = nv;
            if nv > 0.0 {
                *props.muted_restore = None;
            }
            action.volume_changed = Some(nv);
        }
    }
    if resp.drag_stopped() || resp.clicked() {
        action.volume_committed = Some(*props.volume);
    }
    if resp.hovered() {
        let dy = ui.ctx().input(|i| i.raw_scroll_delta.y);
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
}

#[allow(clippy::too_many_arguments)]
fn np_icon_btn(
    ui: &mut Ui,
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
        lerp_color(NP_TEXT_SECONDARY, Color32::WHITE, h)
    };
    draw(ui.ctx(), ui.painter(), center, icon_size * sc, col);
    if active {
        ui.painter()
            .circle_filled(pos2(center.x, rect.bottom() - 1.5), 2.0, accent);
    }
    resp.clicked()
}
