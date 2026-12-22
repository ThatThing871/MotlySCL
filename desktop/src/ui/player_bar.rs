// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Floating Apple Music / PureTune Clear Liquid Glass Player Capsule (`CornerRadius::same(34)`):
//! - Left: Shuffle, Previous, spring-animated Play/Pause, Next, Repeat.
//! - Center: 44×44 rounded cover art (click to expand Now Playing), title, clickable artist,
//!   quality/automix pill, and sleek inline seek scrubber with elapsed/total time,
//!   A-B loop spans, right-drag bookmark ranges, and floating hover timestamp.
//! - Right: Volume mute + sleek slider, Heart, Lyrics, Queue, Quick Audio/EQ, Bookmarks, Cast.
//! - Smoothly fades out & hides when the immersive Now Playing sheet opens (zero duplicate bars).

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::artwork::ArtworkCache;
use crate::audio::PlaybackSnapshot;
use crate::bookmarks::{format_bookmark_span, TrackBookmark};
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
    anim_bool, bold, ease_out_cubic, format_duration_secs, glass, is_light_theme, lerp_color,
    regular, semibold, shade, spring_scale, ui_text_muted, ui_text_primary, ui_text_secondary,
    with_alpha, GLASS_MODAL, GREEN_GO,
};
use crate::ui::widgets::{
    attach_like_hover, effective_track_like, paint_artwork_active, paint_floating_glass_panel,
    paint_spinner, quality_pill, soft_shadow, text_elided,
};

/// Total bottom vertical footprint reserved for popovers & drawers above the floating Player Capsule.
pub const PLAYER_BAR_HEIGHT: f32 = 86.0;
/// Bottom padding added inside scrollable views so the final item scrolls cleanly above the capsule.
pub const FLOATING_BAR_CLEARANCE: f32 = 104.0;
const CAPSULE_HEIGHT: f32 = 68.0;
const CAPSULE_BOTTOM_FLOAT: f32 = 14.0;
const CAPSULE_MAX_WIDTH: f32 = 880.0;
pub const CAPSULE_ART_SIDE: f32 = 44.0;
pub const CAPSULE_ART_RADIUS: f32 = 10.0;

pub struct CapsuleGeometry {
    pub dock: Rect,
    pub row: Rect,
    pub art_rect: Rect,
}

/// Single source of truth for the floating Player Capsule and its `44×44` mini-avatar rect,
/// shared by `render_player_bar` and Now Playing's shared-element cover transition so the hero
/// album cover launches from and docks straight back into the exact Player Bar avatar.
pub fn compute_capsule_geometry(
    screen: Rect,
    content_left_x: f32,
    now_playing_t: f32,
) -> CapsuleGeometry {
    let np_t = now_playing_t.clamp(0.0, 1.0);
    let region_left = content_left_x.clamp(screen.left(), screen.right() - 320.0);
    let region_w = (screen.right() - region_left).max(320.0);
    let h_margin = 16.0;
    let capsule_w = (region_w - h_margin * 2.0).clamp(300.0, CAPSULE_MAX_WIDTH);
    let capsule_x = region_left + (region_w - capsule_w) * 0.5;
    let slide_down = np_t * 24.0;
    let capsule_y = (screen.bottom() - CAPSULE_HEIGHT - CAPSULE_BOTTOM_FLOAT + slide_down)
        .max(screen.top() + 8.0);
    let dock = Rect::from_min_size(pos2(capsule_x, capsule_y), vec2(capsule_w, CAPSULE_HEIGHT));
    let row = Rect::from_min_max(
        pos2(dock.left() + 18.0, dock.top() + 8.0),
        pos2(dock.right() - 18.0, dock.bottom() - 8.0),
    );
    let cy = row.center().y;
    let medium = row.width() >= 520.0;
    let left_zone_w = 14.0
        + if medium { 30.0 } else { 0.0 }
        + 34.0
        + 34.0
        + 30.0
        + if medium { 24.0 } else { 0.0 };
    let center_left = row.left() + left_zone_w + 4.0;
    let art_rect = Rect::from_center_size(
        pos2(center_left + CAPSULE_ART_SIDE * 0.5, cy),
        Vec2::splat(CAPSULE_ART_SIDE),
    );
    CapsuleGeometry {
        dock,
        row,
        art_rect,
    }
}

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
    pub now_playing_t: f32,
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
    /// Left edge of the main content region so the floating capsule centers cleanly beside the sidebar.
    pub content_left_x: f32,
    /// True while Now Playing's shared-element cover is actively flying between Player Bar and stage.
    pub dock_art_flying: bool,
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
    pub copy_link: Option<String>,
}

const RIGHT_DRAG_MIN_PX: f32 = 6.0;
const RIGHT_DRAG_MIN_SECS: f64 = 1.0;

pub fn render_player_bar(ctx: &egui::Context, props: PlayerBarProps<'_>) -> PlayerBarAction {
    let mut action = PlayerBarAction::default();
    let np_t = props.now_playing_t.clamp(0.0, 1.0);
    if np_t >= 0.95 {
        return action;
    }
    let bar_alpha = (1.0 - np_t).clamp(0.0, 1.0);
    let s = tr(props.lang);

    let screen = ctx.content_rect();
    let geom = compute_capsule_geometry(screen, props.content_left_x, np_t);
    let dock = geom.dock;

    // Detached Apple HIG Clear Liquid Glass Player Capsule floating on Order::Middle
    // strictly ABOVE the full-bleed scrollable Content Layer so album art refracts behind it.
    egui::Area::new(Id::new("motly_player_bar"))
        .order(egui::Order::Middle)
        .fixed_pos(dock.min)
        .movable(false)
        .fade_in(false)
        .interactable(bar_alpha > 0.20)
        .show(ctx, |ui| {
            ui.set_min_size(dock.size());
            ui.set_max_size(dock.size());
            let _ = ui.allocate_exact_size(dock.size(), Sense::hover());

            let unclipped = ui.painter().with_clip_rect(screen);
            paint_floating_glass_panel(
                &unclipped,
                dock,
                34,
                (164.0 * bar_alpha).round() as u8,
                props.dominant_tint,
                true,
                crate::ui::glass_gl::GlassVariant::ClearCapsule,
                crate::ui::glass_gl::GlassPass::Middle,
                bar_alpha,
            );

            // Registered strictly BEFORE inner controls/sliders so any button, scrubber,
            // artwork, or artist link wins hit-testing; only empty capsule space reaches here.
            let bg_resp = ui.interact(dock, Id::new("motly_player_bar_bg"), Sense::click());
            if bg_resp.clicked() {
                action.toggle_now_playing = true;
            }
            bg_resp.context_menu(|ui| {
                ui.set_min_width(196.0);
                let np_lbl = if props.now_playing_open {
                    s.close_now_playing_tip
                } else {
                    s.now_playing_tip
                };
                if ui.button(np_lbl).clicked() {
                    action.toggle_now_playing = true;
                    ui.close();
                }
                if props.enable_lyrics && ui.button(s.lyrics_tab).clicked() {
                    action.toggle_lyrics = true;
                    ui.close();
                }
                if ui.button(s.queue_title).clicked() {
                    action.toggle_queue_drawer = true;
                    ui.close();
                }
                ui.separator();
                let shuf_lbl = if props.shuffle {
                    format!("✓ {}", s.shuffle_btn)
                } else {
                    s.shuffle_btn.to_string()
                };
                if ui.button(shuf_lbl).clicked() {
                    action.toggle_shuffle = true;
                    ui.close();
                }
                if ui.button(props.repeat.label(props.lang)).clicked() {
                    action.cycle_repeat = true;
                    ui.close();
                }
                if let Some(track) = props.current_track {
                    ui.separator();
                    let (liked, _) = effective_track_like(track);
                    let like_lbl = if liked { s.unlike_tip } else { s.like_tip };
                    if ui.button(like_lbl).clicked() {
                        action.toggle_like = Some((track.id, !liked));
                        ui.close();
                    }
                    if let Some(url) = track.permalink_url.as_deref().filter(|u| !u.is_empty()) {
                        if ui.button(s.ctx_copy_link).clicked() {
                            action.copy_link = Some(url.to_string());
                            ui.close();
                        }
                    }
                }
                if props.enable_miniplayer {
                    ui.separator();
                    let mini_lbl = match props.lang {
                        Language::Vietnamese => "Trình phát thu nhỏ",
                        Language::German => "Miniplayer",
                        Language::Russian => "Мини-плеер",
                        Language::Spanish => "Minireproductor",
                        Language::ChineseSimplified => "迷你播放器",
                        Language::English => "Miniplayer",
                    };
                    if ui.button(mini_lbl).clicked() {
                        action.toggle_miniplayer = true;
                        ui.close();
                    }
                }
            });

            let row = geom.row;
            let cy = row.center().y;
            let wide = row.width() >= 680.0;
            let medium = row.width() >= 520.0;

            // ── 1. Left Zone: Transport Controls (PureTune / Apple Music Capsule) ──
            let mut left_x = row.left() + 14.0;
            if medium {
                if transport_icon(
                    ui,
                    pos2(left_x, cy),
                    28.0,
                    14.5,
                    "motly_shuffle",
                    s.shuffle_tip,
                    props.shuffle,
                    props.accent,
                    bar_alpha,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SHUFFLE, pt, sz, col),
                ) {
                    action.toggle_shuffle = true;
                }
                left_x += 30.0;
            }

            if transport_icon(
                ui,
                pos2(left_x, cy),
                30.0,
                16.5,
                "motly_prev",
                &crate::i18n::keys(s.prev_tip),
                false,
                props.accent,
                bar_alpha,
                |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SKIP_BACK, pt, sz, col),
            ) {
                action.prev = true;
            }
            left_x += 34.0;

            // Play/Pause button (bold monochrome glyph with subtle hover halo, Apple Music feel)
            let play_center = pos2(left_x, cy);
            let play_rect = Rect::from_center_size(play_center, Vec2::splat(38.0));
            let play_resp = ui
                .interact(play_rect, Id::new("motly_play_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if props.snap.is_playing {
                    s.pause_space_tip
                } else {
                    s.play_space_tip
                });
            let play_h = ease_out_cubic(anim_bool(
                ctx,
                Id::new("motly_play_h"),
                play_resp.hovered(),
                0.14,
            ));
            let play_sc = spring_scale(
                ctx,
                Id::new("motly_play_spring"),
                play_resp.hovered(),
                play_resp.is_pointer_button_down_on(),
            );
            let play_bg_alpha = if props.snap.is_playing {
                0.10 + 0.08 * play_h
            } else {
                0.08 + 0.10 * play_h
            };
            ui.painter().circle_filled(
                play_center,
                17.5 * play_sc,
                glass(play_bg_alpha * bar_alpha),
            );
            let play_fg = with_alpha(ui_text_primary(), bar_alpha);
            if props.buffering {
                paint_spinner(ui.painter(), play_center, 8.0, props.time, props.accent);
            } else if props.snap.is_playing {
                paint_pause(ui.painter(), play_center, 8.0 * play_sc, play_fg);
            } else {
                paint_play(
                    ui.painter(),
                    play_center + vec2(1.2, 0.0),
                    8.5 * play_sc,
                    play_fg,
                );
            }
            if play_resp.clicked() {
                action.toggle_play = true;
            }
            left_x += 34.0;

            if transport_icon(
                ui,
                pos2(left_x, cy),
                30.0,
                16.5,
                "motly_next",
                &crate::i18n::keys(s.next_tip),
                false,
                props.accent,
                bar_alpha,
                |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SKIP_FORWARD, pt, sz, col),
            ) {
                action.next = true;
            }
            left_x += 30.0;

            if medium {
                let rep_active = props.repeat != RepeatMode::Off;
                let rep_one = props.repeat == RepeatMode::One;
                if transport_icon(
                    ui,
                    pos2(left_x, cy),
                    28.0,
                    14.5,
                    "motly_repeat",
                    props.repeat.label(props.lang),
                    rep_active,
                    props.accent,
                    bar_alpha,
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
                left_x += 24.0;
            }

            // ── 2. Right Zone: Queue · Lyrics · EQ · Heart · Volume ──────────
            let mut right_x = row.right() - 12.0;
            let min_center_w = if wide { 240.0 } else { 140.0 };
            let right_floor = left_x + min_center_w;

            // Queue drawer icon (far right, matching Image 2's playlist/queue bars icon)
            if right_x - 14.0 >= right_floor {
                if transport_icon(
                    ui,
                    pos2(right_x, cy),
                    28.0,
                    15.5,
                    "motly_bar_queue",
                    s.nav_queue,
                    props.queue_drawer_open || props.queue_open,
                    props.accent,
                    bar_alpha,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_QUEUE, pt, sz, col),
                ) {
                    action.toggle_queue_drawer = true;
                }
                right_x -= 28.0;
            }

            // Lyrics toggle
            if props.enable_lyrics && right_x - 14.0 >= right_floor {
                if transport_icon(
                    ui,
                    pos2(right_x, cy),
                    28.0,
                    15.0,
                    "motly_bar_lyrics",
                    s.lyrics_tab,
                    props.lyrics_open,
                    props.accent,
                    bar_alpha,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_MIC, pt, sz, col),
                ) {
                    action.toggle_lyrics = true;
                }
                right_x -= 28.0;
            }

            // Quick Audio / EQ / Sleep Timer
            if right_x - 14.0 >= right_floor {
                let quick_active = props.quick_audio_open
                    || props.eq_or_speed_active
                    || props.sleep_timer_active
                    || props.snap.ab_loop.is_some();
                if transport_icon(
                    ui,
                    pos2(right_x, cy),
                    28.0,
                    15.0,
                    "motly_bar_eq",
                    s.quick_audio_tip,
                    quick_active,
                    props.accent,
                    bar_alpha,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_SLIDERS, pt, sz, col),
                ) {
                    action.toggle_quick_audio = true;
                }
                right_x -= 28.0;
            }

            // Bookmarks (when enabled & track loaded)
            if props.enable_bookmarks
                && props.current_track.is_some()
                && wide
                && right_x - 14.0 >= right_floor
            {
                let bm_count = props.bookmarks.len();
                let bm_active = props.bookmarks_popover_open || bm_count > 0;
                let bm_center = pos2(right_x, cy);
                let bm_tip = crate::i18n::keys(s.bookmarks_btn_tip);
                if transport_icon(
                    ui,
                    bm_center,
                    28.0,
                    14.5,
                    "motly_bar_bookmarks",
                    &bm_tip,
                    bm_active,
                    props.accent,
                    bar_alpha,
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
                        .layout_no_wrap(badge_text, bold(8.0), Color32::WHITE);
                    let bw = (bg.size().x + 5.0).max(12.0);
                    let badge_rect = Rect::from_center_size(
                        pos2(bm_center.x + 8.0, bm_center.y - 8.0),
                        vec2(bw, 12.0),
                    );
                    ui.painter().rect_filled(
                        badge_rect,
                        CornerRadius::same(6),
                        with_alpha(props.accent, bar_alpha),
                    );
                    ui.painter().galley(
                        badge_rect.center() - bg.size() * 0.5,
                        bg,
                        with_alpha(Color32::WHITE, bar_alpha),
                    );
                }
                right_x -= 28.0;
            }

            // Wi-Fi Cast (when enabled & wide)
            if props.enable_wifi_cast && wide && right_x - 14.0 >= right_floor {
                let is_connected = props.cast_connected_name.is_some();
                let cast_active = props.cast_popover_open || is_connected;
                let cast_tint = if is_connected { GREEN_GO } else { props.accent };
                let cast_tip = match props.cast_connected_name {
                    Some(name) => format!("{}: {name}", s.cast_connected_label),
                    None => s.cast_btn_tip.to_string(),
                };
                if transport_icon(
                    ui,
                    pos2(right_x, cy),
                    28.0,
                    14.5,
                    "motly_bar_cast",
                    &cast_tip,
                    cast_active,
                    cast_tint,
                    bar_alpha,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_CAST, pt, sz, col),
                ) {
                    action.toggle_cast_popover = true;
                }
                right_x -= 28.0;
            }

            // Non-Windows fallback Miniplayer button (Windows also has it in top-right pill)
            if !cfg!(target_os = "windows")
                && props.enable_miniplayer
                && wide
                && right_x - 14.0 >= right_floor
            {
                let mini_tip = crate::i18n::keys(match props.lang {
                    Language::Vietnamese => "Trình phát thu nhỏ (Ctrl+M)",
                    Language::German => "Miniplayer (Ctrl+M)",
                    Language::Russian => "Мини-плеер (Ctrl+M)",
                    Language::Spanish => "Minireproductor (Ctrl+M)",
                    Language::ChineseSimplified => "迷你播放器 (Ctrl+M)",
                    Language::English => "Floating Miniplayer (Ctrl+M)",
                });
                if transport_icon(
                    ui,
                    pos2(right_x, cy),
                    28.0,
                    14.5,
                    "motly_bar_mini",
                    &mini_tip,
                    false,
                    props.accent,
                    bar_alpha,
                    |c, p, pt, sz, col| paint_lucide(c, p, LUCIDE_PIP, pt, sz, col),
                ) {
                    action.toggle_miniplayer = true;
                }
                right_x -= 28.0;
            }

            // Heart (Like) right next to volume (matches Image 2!)
            if let Some(track) = props.current_track {
                if right_x - 14.0 >= right_floor {
                    let (liked, likes_count) = effective_track_like(track);
                    let heart_c = pos2(right_x, cy);
                    let heart_r = Rect::from_center_size(heart_c, Vec2::splat(28.0));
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
                        ui.painter()
                            .circle_filled(heart_c, 13.5, glass(0.11 * hh * bar_alpha));
                    }
                    let hcol = if liked {
                        props.accent
                    } else {
                        lerp_color(ui_text_secondary(), ui_text_primary(), hh)
                    };
                    paint_heart(
                        ctx,
                        ui.painter(),
                        heart_c,
                        15.0 * pop,
                        liked,
                        with_alpha(hcol, bar_alpha),
                    );
                    if hresp.clicked() {
                        action.toggle_like = Some((track.id, !liked));
                    }
                    right_x -= 30.0;
                }
            }

            // Sleek inline Volume Slider + Mute icon (matches Image 2 crimson-accent bar + dot knob)
            let vol_w = 64.0;
            if medium && right_x - (vol_w + 30.0) >= right_floor {
                let vol_rect =
                    Rect::from_center_size(pos2(right_x - vol_w * 0.5, cy), vec2(vol_w, 22.0));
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
                let track_h = 3.5 + 1.2 * vh;
                let bar_r = Rect::from_center_size(vol_rect.center(), vec2(vol_w, track_h));
                ui.painter()
                    .rect_filled(bar_r, CornerRadius::same(3), glass(0.15 * bar_alpha));
                let v_frac = props.volume.clamp(0.0, 1.0);
                let fill_col = with_alpha(props.accent, (0.86 + 0.14 * vh) * bar_alpha);
                if v_frac > 0.005 {
                    let filled = Rect::from_min_size(bar_r.min, vec2(vol_w * v_frac, track_h));
                    ui.painter()
                        .rect_filled(filled, CornerRadius::same(3), fill_col);
                }
                let knob_c = pos2(bar_r.left() + vol_w * v_frac, bar_r.center().y);
                let knob_r = 4.2 + 1.5 * vh;
                ui.painter()
                    .circle_filled(knob_c, knob_r, with_alpha(Color32::WHITE, bar_alpha));
                if is_light_theme() {
                    ui.painter().circle_stroke(
                        knob_c,
                        knob_r,
                        Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(18, 22, 34, (40.0 * bar_alpha) as u8),
                        ),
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
                right_x = vol_rect.left() - 16.0;
            }

            if right_x - 14.0 >= right_floor {
                let vol_path = if *props.volume <= 0.001 {
                    LUCIDE_VOLUME_MUTE
                } else if *props.volume < 0.5 {
                    LUCIDE_VOLUME_LOW
                } else {
                    LUCIDE_VOLUME_HIGH
                };
                let mute_rect = Rect::from_center_size(pos2(right_x, cy), Vec2::splat(26.0));
                if transport_icon(
                    ui,
                    pos2(right_x, cy),
                    26.0,
                    15.5,
                    "motly_mute",
                    if *props.volume <= 0.001 {
                        s.unmute_tip
                    } else {
                        s.mute_tip
                    },
                    false,
                    props.accent,
                    bar_alpha,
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
                right_x -= 22.0;
            }

            // ── 3. Center Zone: 44×44 Cover + Title/Artist + Inline Sleek Scrubber ──
            let center_left = left_x + 4.0;
            let center_right = (right_x - 4.0).max(center_left + 80.0);
            let center_rect = Rect::from_min_max(
                pos2(center_left, row.top()),
                pos2(center_right, row.bottom()),
            );

            if let Some(track) = props.current_track {
                let art_rect = geom.art_rect;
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
                if props.dock_art_flying {
                    ui.painter().rect_filled(
                        art_rect,
                        CornerRadius::same(CAPSULE_ART_RADIUS as u8),
                        glass(0.06 * bar_alpha),
                    );
                } else {
                    paint_artwork_active(
                        ui,
                        props.artwork,
                        track
                            .artwork_url
                            .as_deref()
                            .or(track.artist_avatar_url.as_deref()),
                        art_rect,
                        CAPSULE_ART_RADIUS,
                    );
                }
                if ah > 0.02 {
                    ui.painter()
                        .rect_filled(art_rect, CornerRadius::same(10), shade(0.45 * ah));
                    paint_lucide(
                        ctx,
                        ui.painter(),
                        if props.now_playing_open {
                            LUCIDE_CHEVRON_DOWN
                        } else {
                            LUCIDE_CHEVRON_UP
                        },
                        art_rect.center(),
                        17.0,
                        with_alpha(Color32::WHITE, ah * bar_alpha),
                    );
                }
                if art_resp.clicked() {
                    action.toggle_now_playing = true;
                }

                let meta_left = art_rect.right() + 10.0;
                let meta_right = center_rect.right();
                let meta_w = (meta_right - meta_left).max(40.0);

                // Row 1: Title + optional automix or quality badge on the right
                let automix_label = props.snap.automix_badge.map(|(bpm, beat_matched)| {
                    match (beat_matched, bpm) {
                        (true, Some(b)) => format!("AUTOMIX · {b} BPM"),
                        (true, None) => "AUTOMIX".to_string(),
                        (false, _) => "CROSSFADE".to_string(),
                    }
                });
                let q_reserve = if automix_label.is_some() {
                    98.0
                } else {
                    match props.quality {
                        Some(StreamQuality::Preview) => 84.0,
                        Some(_) => 58.0,
                        None => 0.0,
                    }
                };
                let show_badge =
                    (automix_label.is_some() || props.quality.is_some()) && meta_w >= q_reserve + 90.0;
                let title_max_w = if show_badge {
                    (meta_w - q_reserve).max(40.0)
                } else {
                    meta_w
                };
                let title_rect = text_elided(
                    ui,
                    pos2(meta_left, row.top() + 2.0),
                    &track.title,
                    semibold(13.0),
                    with_alpha(ui_text_primary(), bar_alpha),
                    title_max_w,
                );
                if show_badge {
                    if let Some(badge) = automix_label {
                        let g = ui
                            .painter()
                            .layout_no_wrap(badge, bold(8.0), with_alpha(props.accent, bar_alpha));
                        let bw = g.size().x + 12.0;
                        let ax = (title_rect.right() + 6.0).min(meta_right - bw);
                        let rect = Rect::from_min_size(
                            pos2(ax, title_rect.center().y - 8.5),
                            vec2(bw, 17.0),
                        );
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(5),
                            with_alpha(props.accent, 0.18 * bar_alpha),
                        );
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(5),
                            Stroke::new(1.0_f32, with_alpha(props.accent, 0.45 * bar_alpha)),
                            StrokeKind::Inside,
                        );
                        ui.painter().galley(
                            rect.center() - g.size() * 0.5,
                            g,
                            with_alpha(props.accent, bar_alpha),
                        );
                    } else if let Some(q) = props.quality {
                        let q_x = (title_rect.right() + 6.0).min(meta_right - q_reserve + 4.0);
                        let w = quality_pill(
                            ui.painter(),
                            pos2(q_x, title_rect.center().y),
                            q,
                            props.accent,
                        );
                        if q.is_preview() {
                            let pill_rect = Rect::from_min_size(
                                pos2(q_x, title_rect.center().y - 9.0),
                                vec2(w, 18.0),
                            );
                            ui.interact(pill_rect, Id::new("motly_bar_preview_pill"), Sense::hover())
                                .on_hover_text(s.preview_badge_tip);
                        }
                    }
                }

                // Row 2: Elapsed time + Artist + Duration/Remaining time (exact Image 2 middle line!)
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

                let row2_y = row.top() + 19.5;
                let elapsed_str = format_duration_secs(display_pos);
                let total_str = if duration > 0.0 {
                    if *props.show_remaining_time {
                        format!("-{}", format_duration_secs((duration - display_pos).max(0.0)))
                    } else {
                        format_duration_secs(duration)
                    }
                } else {
                    "0:00".to_string()
                };

                let mut artist_left = meta_left;
                let mut artist_right = meta_right;
                if meta_w >= 130.0 {
                    let time_font = regular(10.5);
                    let time_col = with_alpha(ui_text_muted(), bar_alpha);
                    let elapsed_w = crate::ui::theme::paint_tabular_time(
                        ui.painter(),
                        pos2(meta_left, row2_y + 1.0),
                        Align2::LEFT_TOP,
                        &elapsed_str,
                        time_font.clone(),
                        time_col,
                    );
                    let total_metrics = crate::ui::theme::measure_tabular_time(
                        ui.painter(),
                        &total_str,
                        &time_font,
                    );
                    let total_pos = pos2(meta_right - total_metrics.total_w, row2_y + 1.0);
                    let trect = Rect::from_min_size(
                        pos2(total_pos.x - 3.0, row2_y - 2.0),
                        vec2(total_metrics.total_w + 6.0, 16.0),
                    );
                    let tresp = ui
                        .interact(trect, Id::new("motly_time_toggle"), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.time_remaining_tip);
                    crate::ui::theme::paint_tabular_time_with_metrics(
                        ui.painter(),
                        pos2(meta_right, row2_y + 1.0),
                        Align2::RIGHT_TOP,
                        &total_str,
                        time_font,
                        with_alpha(
                            if tresp.hovered() {
                                ui_text_primary()
                            } else {
                                ui_text_muted()
                            },
                            bar_alpha,
                        ),
                        total_metrics,
                    );
                    if tresp.clicked() {
                        *props.show_remaining_time = !*props.show_remaining_time;
                        action.time_mode_toggled = true;
                    }
                    artist_left = meta_left + elapsed_w + 8.0;
                    artist_right = total_pos.x - 8.0;
                }

                let artist_w = (artist_right - artist_left).max(20.0);
                let artist_rect = text_elided(
                    ui,
                    pos2(artist_left, row2_y),
                    &track.artist,
                    regular(11.5),
                    with_alpha(ui_text_secondary(), bar_alpha),
                    artist_w,
                );
                if let Some(aid) = track.artist_id.filter(|&id| id > 0) {
                    let aresp = ui
                        .interact(
                            artist_rect.expand2(vec2(2.0, 1.5)),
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
                            Stroke::new(1.0_f32, with_alpha(props.accent, 0.78 * bar_alpha)),
                        );
                    }
                    if aresp.clicked() {
                        action.open_artist = Some(aid);
                    }
                }

                // Row 3: Sleek inline rounded seekbar (supports A-B loop, right-drag bookmarks & hover time)
                let seek_left = meta_left;
                let seek_right = meta_right;
                let seek_w = (seek_right - seek_left).max(40.0);
                let seek_cy = row.bottom() - 7.0;
                let hit_rect = Rect::from_center_size(
                    pos2((seek_left + seek_right) * 0.5, seek_cy),
                    vec2(seek_w, 16.0),
                );
                let seek_resp = ui
                    .interact(hit_rect, Id::new("motly_seek_line"), Sense::click_and_drag())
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
                let line_h = 3.2 + 2.0 * sh;
                let track_line = Rect::from_center_size(
                    pos2((seek_left + seek_right) * 0.5, seek_cy),
                    vec2(seek_w, line_h),
                );
                let pill_cr = CornerRadius::same(3);

                ui.painter()
                    .rect_filled(track_line, pill_cr, glass(0.14 * bar_alpha));

                let filled_w = seek_w * frac;
                if filled_w > 1.0 {
                    let filled_rect =
                        Rect::from_min_size(track_line.min, vec2(filled_w, track_line.height()));
                    ui.painter().rect_filled(
                        filled_rect,
                        pill_cr,
                        with_alpha(props.accent, bar_alpha),
                    );
                }

                // A-B loop & Bookmark spans
                if duration > 0.0 {
                    if let Some((a_secs, b_opt)) = props.snap.ab_loop {
                        let ax = seek_left + ((a_secs / duration).clamp(0.0, 1.0) as f32) * seek_w;
                        if let Some(b_secs) = b_opt {
                            let bx =
                                seek_left + ((b_secs / duration).clamp(0.0, 1.0) as f32) * seek_w;
                            let band = Rect::from_min_max(
                                pos2(ax.min(bx), seek_cy - 5.0),
                                pos2(ax.max(bx), seek_cy + 5.0),
                            );
                            ui.painter().rect_filled(
                                band,
                                CornerRadius::same(2),
                                with_alpha(props.accent, 0.24 * bar_alpha),
                            );
                            ui.painter().line_segment(
                                [pos2(bx, seek_cy - 5.0), pos2(bx, seek_cy + 5.0)],
                                Stroke::new(1.5_f32, props.accent),
                            );
                        }
                        ui.painter().line_segment(
                            [pos2(ax, seek_cy - 5.0), pos2(ax, seek_cy + 5.0)],
                            Stroke::new(1.5_f32, props.accent),
                        );
                    }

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
                                    pos2(ax.min(bx), seek_cy - 4.0),
                                    pos2(ax.max(bx), seek_cy + 4.0),
                                );
                                ui.painter().rect_filled(
                                    band,
                                    CornerRadius::same(2),
                                    with_alpha(props.accent, 0.25 * bar_alpha),
                                );
                                ui.painter().line_segment(
                                    [pos2(ax, seek_cy - 4.5), pos2(ax, seek_cy + 4.5)],
                                    Stroke::new(1.5_f32, with_alpha(marker_col, 0.90)),
                                );
                                ui.painter().line_segment(
                                    [pos2(bx, seek_cy - 4.5), pos2(bx, seek_cy + 4.5)],
                                    Stroke::new(1.5_f32, with_alpha(props.accent, 0.90)),
                                );
                            } else {
                                ui.painter().circle_filled(
                                    pos2(ax, seek_cy),
                                    2.5,
                                    with_alpha(marker_col, bar_alpha),
                                );
                            }
                        }
                    }

                    if let Some((s_t, e_t, s_x, e_x)) = *props.right_drag_range {
                        if (e_x - s_x).abs() >= RIGHT_DRAG_MIN_PX
                            && (e_t - s_t).abs() >= RIGHT_DRAG_MIN_SECS
                        {
                            let lo_x = s_x.min(e_x).clamp(seek_left, seek_right);
                            let hi_x = s_x.max(e_x).clamp(seek_left, seek_right);
                            let live_band = Rect::from_min_max(
                                pos2(lo_x, seek_cy - 5.0),
                                pos2(hi_x, seek_cy + 5.0),
                            );
                            ui.painter().rect_filled(
                                live_band,
                                CornerRadius::same(2),
                                with_alpha(props.accent, 0.34),
                            );
                            ui.painter().rect_stroke(
                                live_band,
                                CornerRadius::same(2),
                                Stroke::new(1.5_f32, props.accent),
                                StrokeKind::Inside,
                            );
                        }
                    }
                }

                // Buffering shimmer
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
                            .rect_filled(shim_r, pill_cr, with_alpha(props.accent, 0.45 * bar_alpha));
                    }
                }

                // Seek & Right-Drag Bookmark Interaction
                if duration > 0.0 {
                    let can_bm = props.enable_bookmarks;
                    let mut secondary_handled = false;

                    if can_bm {
                        if seek_resp.drag_started_by(egui::PointerButton::Secondary) {
                            if let Some(p) = seek_resp.interact_pointer_pos() {
                                let t =
                                    ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                                *props.right_drag_range = Some((t, t, p.x, p.x));
                            }
                            secondary_handled = true;
                        } else if seek_resp.dragged_by(egui::PointerButton::Secondary) {
                            if let Some(p) = seek_resp.interact_pointer_pos() {
                                let t =
                                    ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
                                if let Some((_, cur_t, _, cur_x)) = props.right_drag_range.as_mut()
                                {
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
                                    end_t = ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64
                                        * duration;
                                    end_x = p.x;
                                }
                                let dx = (end_x - start_x).abs();
                                let dt = (end_t - start_t).abs();
                                if dx >= RIGHT_DRAG_MIN_PX && dt >= RIGHT_DRAG_MIN_SECS {
                                    let lo = start_t.min(end_t);
                                    let hi = start_t.max(end_t);
                                    let mid_x =
                                        ((start_x + end_x) * 0.5).clamp(seek_left, seek_right);
                                    action.open_bookmarks_at =
                                        Some((lo, Some(hi), Some(pos2(mid_x, hit_rect.top()))));
                                } else {
                                    action.open_bookmarks_at = Some((
                                        start_t,
                                        None,
                                        Some(pos2(
                                            start_x.clamp(seek_left, seek_right),
                                            hit_rect.top(),
                                        )),
                                    ));
                                }
                            }
                            secondary_handled = true;
                        } else if seek_resp.secondary_clicked() {
                            *props.right_drag_range = None;
                            if let Some(p) = seek_resp.interact_pointer_pos() {
                                let t =
                                    ((p.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64 * duration;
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

                    let live_range_tip =
                        props.right_drag_range.and_then(|(s_t, e_t, s_x, e_x)| {
                            if (e_x - s_x).abs() >= RIGHT_DRAG_MIN_PX
                                && (e_t - s_t).abs() >= RIGHT_DRAG_MIN_SECS
                            {
                                let lo = s_t.min(e_t);
                                let hi = s_t.max(e_t);
                                let mid_x = ((s_x + e_x) * 0.5).clamp(seek_left, seek_right);
                                Some((
                                    format!(
                                        "{} → {}",
                                        format_duration_secs(lo),
                                        format_duration_secs(hi)
                                    ),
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
                            let knob = pos2(seek_left + filled_w, seek_cy);
                            over.circle_filled(
                                knob,
                                7.5 * sh,
                                with_alpha(props.accent, 0.28 * sh * bar_alpha),
                            );
                            over.circle_filled(
                                knob,
                                5.0 * sh,
                                with_alpha(props.accent, bar_alpha),
                            );
                            over.circle_filled(
                                knob,
                                2.2 * sh,
                                with_alpha(Color32::WHITE, bar_alpha),
                            );
                        }

                        let tip_data = if let Some((label, anchor_x)) = live_range_tip {
                            Some((label, anchor_x, 1.0_f32))
                        } else if let Some(hp) = seek_resp.hover_pos() {
                            let hover_t = ((hp.x - seek_left) / seek_w).clamp(0.0, 1.0) as f64
                                * duration;
                            let mut tip_str = format_duration_secs(hover_t);
                            if props.enable_bookmarks && !props.bookmarks.is_empty() {
                                if let Some(bm) = hovered_seek_bookmark(
                                    props.bookmarks,
                                    hp.x,
                                    seek_left,
                                    seek_w,
                                    duration,
                                ) {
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
                            paint_seek_hover_pill(
                                &over,
                                tip_str,
                                raw_x,
                                dock.top() - 12.0,
                                seek_left,
                                seek_right,
                                alpha_k * bar_alpha,
                            );
                        }
                    }
                } else {
                    *props.right_drag_range = None;
                }
            } else {
                ui.painter().text(
                    pos2(center_rect.left() + 8.0, cy),
                    Align2::LEFT_CENTER,
                    s.ready_to_play,
                    regular(13.0),
                    with_alpha(ui_text_muted(), bar_alpha),
                );
            }
        });

    action
}

/// Draws a floating seek-bar timestamp pill clamped horizontally within
/// `[clamp_left, clamp_right]`.
pub(crate) fn paint_seek_hover_pill(
    painter: &egui::Painter,
    tip_str: String,
    raw_x: f32,
    center_y: f32,
    clamp_left: f32,
    clamp_right: f32,
    alpha: f32,
) {
    if alpha <= 0.001 {
        return;
    }
    let g = painter.layout_no_wrap(tip_str, semibold(11.5), Color32::WHITE);
    let tip_w = g.size().x + 16.0;
    let tip_h = g.size().y + 8.0;
    let min_x = clamp_left + tip_w * 0.5;
    let max_x = clamp_right - tip_w * 0.5;
    let tip_x = if min_x <= max_x {
        raw_x.clamp(min_x, max_x)
    } else {
        (clamp_left + clamp_right) * 0.5
    };
    let bg = Rect::from_center_size(pos2(tip_x, center_y), vec2(tip_w, tip_h));
    soft_shadow(painter, bg, 8.0, 12.0, 0.36 * alpha);
    painter.rect_filled(
        bg,
        CornerRadius::same(8),
        with_alpha(GLASS_MODAL, 0.94 * alpha),
    );
    painter.rect_stroke(
        bg,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, glass(0.18 * alpha)),
        StrokeKind::Inside,
    );
    painter.galley(bg.center() - g.size() * 0.5, g, Color32::WHITE);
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
    alpha: f32,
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
            .circle_filled(center, hit_size * 0.46, glass(0.11 * h * alpha));
    }
    let col = with_alpha(
        if active {
            accent
        } else {
            lerp_color(ui_text_secondary(), ui_text_primary(), h)
        },
        alpha,
    );
    draw(ui.ctx(), ui.painter(), center, icon_size * sc, col);
    if active {
        ui.painter().circle_filled(
            pos2(center.x, rect.bottom() - 1.5),
            2.0,
            with_alpha(accent, alpha),
        );
    }
    resp.clicked()
}

/// Returns the bookmark label for the seekbar hover pill ONLY when the pointer directly
/// hovers a point bookmark marker (within `POINT_HOVER_RADIUS_PX`) or lies inside a range
/// bookmark span. Point bookmarks never bleed their label across the remainder of the track.
fn hovered_seek_bookmark(
    bookmarks: &[TrackBookmark],
    hover_x: f32,
    seek_left: f32,
    seek_w: f32,
    duration: f64,
) -> Option<&TrackBookmark> {
    if bookmarks.is_empty() || duration <= 0.0 || seek_w <= 0.0 {
        return None;
    }
    const POINT_HOVER_RADIUS_PX: f32 = 7.0;
    const RANGE_EDGE_SLOP_PX: f32 = 4.0;

    let time_to_x = |ms: u32| -> f32 {
        let secs = f64::from(ms) / 1000.0;
        seek_left + ((secs / duration).clamp(0.0, 1.0) as f32) * seek_w
    };

    let mut best_point: Option<(&TrackBookmark, f32)> = None;
    for bm in bookmarks.iter().filter(|b| b.end_time_ms.is_none()) {
        let dist = (hover_x - time_to_x(bm.time_ms)).abs();
        if dist <= POINT_HOVER_RADIUS_PX && best_point.is_none_or(|(_, best_d)| dist < best_d) {
            best_point = Some((bm, dist));
        }
    }
    if let Some((bm, _)) = best_point {
        return Some(bm);
    }

    let mut best_range: Option<(&TrackBookmark, f32)> = None;
    for bm in bookmarks {
        let Some(end_ms) = bm.end_time_ms else {
            continue;
        };
        let ax = time_to_x(bm.time_ms);
        let bx = time_to_x(end_ms);
        let lo = ax.min(bx);
        let hi = ax.max(bx);
        if hover_x >= lo - RANGE_EDGE_SLOP_PX && hover_x <= hi + RANGE_EDGE_SLOP_PX {
            let span = hi - lo;
            if best_range.is_none_or(|(_, best_span)| span < best_span) {
                best_range = Some((bm, span));
            }
        }
    }
    best_range.map(|(bm, _)| bm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_geometry_places_44px_art_inside_capsule_left_of_center() {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 820.0));
        let geom = compute_capsule_geometry(screen, 102.0, 0.0);
        assert_eq!(geom.art_rect.width(), CAPSULE_ART_SIDE);
        assert_eq!(geom.art_rect.height(), CAPSULE_ART_SIDE);
        assert!(geom.dock.contains_rect(geom.art_rect));
        assert!(geom.art_rect.center().x < geom.dock.center().x);
    }

    #[test]
    fn seek_bookmark_tooltip_only_shows_when_hovering_marker_or_range() {
        let bookmarks = vec![
            TrackBookmark {
                time_ms: 30_000,
                end_time_ms: None,
                label: "Chorus".to_string(),
            },
            TrackBookmark {
                time_ms: 120_000,
                end_time_ms: Some(150_000),
                label: "Guitar Solo".to_string(),
            },
        ];
        // 300s track across 300px seekbar starting at x=100 => 1px per second.
        let seek_left = 100.0;
        let seek_w = 300.0;
        let duration = 300.0;

        // Hovering right over the 0:30 point bookmark (x=130) shows its label.
        assert_eq!(
            hovered_seek_bookmark(&bookmarks, 130.0, seek_left, seek_w, duration)
                .map(|b| b.label.as_str()),
            Some("Chorus")
        );
        assert_eq!(
            hovered_seek_bookmark(&bookmarks, 135.0, seek_left, seek_w, duration)
                .map(|b| b.label.as_str()),
            Some("Chorus")
        );

        // Moving away from the point bookmark (e.g. 0:45 or 3:30 near end of song) must NOT
        // keep showing the point bookmark label to the end of the track.
        assert!(hovered_seek_bookmark(&bookmarks, 145.0, seek_left, seek_w, duration).is_none());
        assert!(hovered_seek_bookmark(&bookmarks, 310.0, seek_left, seek_w, duration).is_none());

        // Hovering inside the 2:00–2:30 range bookmark (x=220..250) shows its label,
        // and moving past its end (x=260) hides it again.
        assert_eq!(
            hovered_seek_bookmark(&bookmarks, 235.0, seek_left, seek_w, duration)
                .map(|b| b.label.as_str()),
            Some("Guitar Solo")
        );
        assert!(hovered_seek_bookmark(&bookmarks, 260.0, seek_left, seek_w, duration).is_none());
    }
}
