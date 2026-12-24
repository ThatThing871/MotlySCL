// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-allocation immediate-mode floating Liquid Glass overlays:
//! - Quick Audio Popover (AutoMix, Volume Normalization, Quick EQ, Speed, Sleep Timer, A-B Loop)
//! - Slide-Out Queue & Recently Played Drawer
//! - Keyboard & Mouse Shortcuts Modal

use egui::{
    pos2, vec2, Align2, Area, Color32, CornerRadius, CursorIcon, Id, Order, Rect, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::audio::bass_boost::BassBoostPreset;
use crate::audio::eq::PRESETS;
use crate::audio::space_reverb::SpaceReverbPreset;
use crate::audio::SleepTimerStatus;
use crate::bookmarks::{
    active_bookmark_at, format_bookmark_span, format_timestamp_ms, TrackBookmark,
};
use crate::cast::{CastConnectionState, CastDevice};
use crate::config::{AppConfig, TransitionMode};
use crate::i18n::{
    bass_preset_label, eq_preset_label, reverb_preset_label, sleep_remaining_label, tr, Language,
};
use crate::models::Track;
use crate::ui::icons::{
    paint_lucide, LUCIDE_BOOKMARK, LUCIDE_CAST, LUCIDE_CHECK, LUCIDE_COPY, LUCIDE_EDIT,
    LUCIDE_REFRESH, LUCIDE_REPEAT, LUCIDE_SHUFFLE, LUCIDE_SPEAKER, LUCIDE_TRASH, LUCIDE_X,
};
use crate::ui::player_bar::PLAYER_BAR_HEIGHT;
use crate::ui::settings_view::setting_toggle_row;
use crate::ui::theme::{
    bold, format_duration_secs, glass, regular, semibold, ui_text_muted, ui_text_primary,
    ui_text_secondary, with_alpha, ERROR_RED, GREEN_GO,
};
use crate::ui::titlebar::TITLEBAR_HEIGHT;
use crate::ui::widgets::{
    card_divider, chip_toggle, effective_track_like, empty_state, fill_foreground_glass_slots,
    paint_floating_glass_panel, paint_spinner, pill_button, reserve_foreground_glass_slots,
    text_elided, track_row,
};

#[derive(Default)]
pub struct QuickAudioAction {
    pub close: bool,
    pub eq_changed: bool,
    pub bass_boost_changed: bool,
    pub space_reverb_changed: bool,
    pub speed_changed: Option<f32>,
    pub transition_changed: bool,
    pub normalize_changed: Option<bool>,
    pub set_sleep_mins: Option<u32>,
    pub set_sleep_end_of_track: bool,
    pub cycle_ab_loop: bool,
    pub clear_ab_loop: bool,
    pub open_full_settings: bool,
    pub open_shortcuts: bool,
    pub config_changed: bool,
}

pub struct QuickAudioProps<'a> {
    pub config: &'a mut AppConfig,
    pub sleep_timer: Option<SleepTimerStatus>,
    pub ab_loop: Option<(f64, Option<f64>)>,
    pub has_track: bool,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub open_t: f32,
}

pub fn render_quick_audio_popover(
    ctx: &egui::Context,
    props: QuickAudioProps<'_>,
) -> QuickAudioAction {
    let mut act = QuickAudioAction::default();
    let t = props.open_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return act;
    }
    let s = tr(props.config.language);
    let lang = props.config.language;
    let screen = ctx.content_rect();
    let pop_w = (screen.width() - 32.0).clamp(260.0, 356.0);
    let max_h = (screen.height() - PLAYER_BAR_HEIGHT - TITLEBAR_HEIGHT - 24.0).clamp(240.0, 490.0);
    let rise_y = (1.0 - t) * 12.0;

    let mut panel_rect = Rect::NOTHING;
    Area::new(Id::new("motly_quick_audio_popover"))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .anchor(
            Align2::RIGHT_BOTTOM,
            vec2(-16.0, -(PLAYER_BAR_HEIGHT + 8.0) + rise_y),
        )
        .constrain_to(screen)
        .show(ctx, |ui| {
            let unclipped = ui.painter().with_clip_rect(screen);
            let glass_slots = reserve_foreground_glass_slots(&unclipped);
            if t < 0.995 {
                ui.multiply_opacity(t);
            }
            ui.set_max_width(pop_w);
            ui.set_max_height(max_h);
            let frame = egui::Frame::NONE
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(16));
            let resp = frame.show(ui, |ui| {
                ui.set_width(pop_w - 32.0);
                // Header
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(s.quick_audio_title)
                            .font(bold(15.0))
                            .color(ui_text_primary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if popover_circle_icon_btn(
                            ui,
                            28.0,
                            LUCIDE_X,
                            14.0,
                            ui_text_secondary(),
                            0.14,
                            None,
                        ) {
                            act.close = true;
                        }
                    });
                });
                ui.add_space(6.0);

                ScrollArea::vertical()
                    .id_salt("motly_quick_audio_scroll")
                    .max_height((max_h - 68.0).max(160.0))
                    .show(ui, |ui| {
                        let mut drew_audio_section = false;
                        if props.config.enable_transitions {
                            // Transitions
                            ui.label(
                                egui::RichText::new(s.transition_card_title)
                                    .font(semibold(12.5))
                                    .color(ui_text_secondary()),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                for mode in TransitionMode::ALL {
                                    let lbl = match mode {
                                        TransitionMode::Off => s.transition_mode_off,
                                        TransitionMode::Crossfade => s.transition_mode_crossfade,
                                        TransitionMode::AutoMix => s.transition_mode_automix,
                                    };
                                    let active = props.config.transition_mode == mode;
                                    if chip_toggle(ui, lbl, active, props.accent).clicked()
                                        && !active
                                    {
                                        props.config.transition_mode = mode;
                                        act.transition_changed = true;
                                        act.config_changed = true;
                                    }
                                }
                                if props.config.transition_mode != TransitionMode::Off {
                                    for &sec in &[3.0f32, 5.0, 8.0] {
                                        let active =
                                            (props.config.transition_secs - sec).abs() < 0.05;
                                        if chip_toggle(
                                            ui,
                                            &format!("{sec:.0}s"),
                                            active,
                                            props.accent,
                                        )
                                        .clicked()
                                        {
                                            props.config.transition_secs = sec;
                                            act.transition_changed = true;
                                            act.config_changed = true;
                                        }
                                    }
                                }
                            });
                            drew_audio_section = true;
                        }

                        if props.config.enable_normalization {
                            if drew_audio_section {
                                card_divider(ui);
                            }
                            if setting_toggle_row(
                                ui,
                                "qa_norm",
                                s.norm_title,
                                "",
                                &mut props.config.normalize_volume,
                                props.accent,
                            ) {
                                act.normalize_changed = Some(props.config.normalize_volume);
                                act.config_changed = true;
                            }
                            drew_audio_section = true;
                        }

                        if props.config.enable_eq {
                            if drew_audio_section {
                                card_divider(ui);
                            }
                            if setting_toggle_row(
                                ui,
                                "qa_eq",
                                s.eq_enable,
                                "",
                                &mut props.config.eq_enabled,
                                props.accent,
                            ) {
                                act.eq_changed = true;
                                act.config_changed = true;
                            }
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                for &(preset_name, preset_gains) in PRESETS.iter().filter(|&&(name, _)| {
                                    matches!(
                                        name,
                                        "Flat"
                                            | "Bass Boost"
                                            | "Vocal"
                                            | "Electronic"
                                            | "Late Night"
                                    )
                                }) {
                                    let active = if preset_name == "Flat" {
                                        !props.config.eq_enabled
                                    } else {
                                        props.config.eq_enabled
                                            && (0..10).all(|i| {
                                                (props.config.eq_gains[i] - preset_gains[i]).abs()
                                                    < 0.05
                                            })
                                    };
                                    if chip_toggle(
                                        ui,
                                        eq_preset_label(lang, preset_name),
                                        active,
                                        props.accent,
                                    )
                                    .clicked()
                                    {
                                        props.config.eq_gains = preset_gains;
                                        props.config.eq_enabled = preset_name != "Flat";
                                        act.eq_changed = true;
                                        act.config_changed = true;
                                    }
                                }
                            });
                            drew_audio_section = true;
                        }

                        if props.config.enable_bass_boost {
                            if drew_audio_section {
                                card_divider(ui);
                            }
                            ui.label(
                                egui::RichText::new("Punchy Bass")
                                    .font(semibold(12.5))
                                    .color(ui_text_secondary()),
                            );
                            ui.add_space(4.0);
                            let cur_bass = props.config.bass_boost.matching_preset();
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                for preset in BassBoostPreset::ALL {
                                    let active = cur_bass == Some(preset);
                                    if chip_toggle(
                                        ui,
                                        bass_preset_label(lang, preset),
                                        active,
                                        props.accent,
                                    )
                                    .clicked()
                                    {
                                        props.config.bass_boost = preset.default_config();
                                        act.bass_boost_changed = true;
                                        act.config_changed = true;
                                    }
                                }
                            });
                            drew_audio_section = true;
                        }

                        if props.config.enable_space_reverb {
                            if drew_audio_section {
                                card_divider(ui);
                            }
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("Space Reverb")
                                        .font(semibold(12.5))
                                        .color(ui_text_secondary()),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let can_freeze =
                                            props.config.space_reverb.is_effectively_active();
                                        ui.add_enabled_ui(can_freeze, |ui| {
                                            if chip_toggle(
                                                ui,
                                                "❄ Freeze",
                                                props.config.space_reverb.freeze,
                                                props.accent,
                                            )
                                            .clicked()
                                            {
                                                props.config.space_reverb.freeze =
                                                    !props.config.space_reverb.freeze;
                                                act.space_reverb_changed = true;
                                            }
                                        });
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            let cur_rev = props.config.space_reverb.matching_preset();
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                for preset in SpaceReverbPreset::QUICK_PRESETS {
                                    let active = cur_rev == Some(preset);
                                    if chip_toggle(
                                        ui,
                                        reverb_preset_label(lang, preset),
                                        active,
                                        props.accent,
                                    )
                                    .clicked()
                                    {
                                        let keep_freeze = preset != SpaceReverbPreset::Off
                                            && props.config.space_reverb.freeze;
                                        props.config.space_reverb = preset.default_config();
                                        props.config.space_reverb.freeze = keep_freeze;
                                        act.space_reverb_changed = true;
                                        act.config_changed = true;
                                    }
                                }
                            });
                            drew_audio_section = true;
                        }

                        if props.config.enable_speed_pitch {
                            if drew_audio_section {
                                card_divider(ui);
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                for &spd in &[0.75f32, 1.0, 1.25, 1.5] {
                                    let active = (props.config.playback_speed - spd).abs() < 0.01;
                                    if chip_toggle(ui, &format!("{spd:.2}×"), active, props.accent)
                                        .clicked()
                                    {
                                        props.config.playback_speed = spd;
                                        act.speed_changed = Some(spd);
                                        act.config_changed = true;
                                    }
                                }
                            });
                            drew_audio_section = true;
                        }

                        if drew_audio_section {
                            card_divider(ui);
                        }

                        // Sleep Timer
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(s.sleep_timer_title)
                                    .font(semibold(12.5))
                                    .color(ui_text_secondary()),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    match props.sleep_timer {
                                        Some(SleepTimerStatus::EndOfTrack) => {
                                            ui.label(
                                                egui::RichText::new(s.sleep_end_track)
                                                    .font(semibold(11.5))
                                                    .color(props.accent),
                                            );
                                        }
                                        Some(SleepTimerStatus::RemainingSecs(sec)) => {
                                            ui.label(
                                                egui::RichText::new(sleep_remaining_label(lang, sec))
                                                    .font(semibold(11.5))
                                                    .color(props.accent),
                                            );
                                        }
                                        None => {}
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            if chip_toggle(
                                ui,
                                s.sleep_off,
                                props.sleep_timer.is_none(),
                                props.accent,
                            )
                            .clicked()
                            {
                                act.set_sleep_mins = Some(0);
                            }
                            if chip_toggle(
                                ui,
                                s.sleep_end_track,
                                props.sleep_timer == Some(SleepTimerStatus::EndOfTrack),
                                props.accent,
                            )
                            .clicked()
                            {
                                act.set_sleep_end_of_track = true;
                            }
                            for &mins in &[15u32, 30, 45, 60] {
                                let label = match lang {
                                    Language::Vietnamese => format!("{mins}p"),
                                    Language::Russian => format!("{mins} мин"),
                                    Language::ChineseSimplified => format!("{mins} 分"),
                                    Language::English | Language::German | Language::Spanish => {
                                        format!("{mins}m")
                                    }
                                };
                                let active = matches!(
                                    props.sleep_timer,
                                    Some(SleepTimerStatus::RemainingSecs(sec))
                                        if sec <= u64::from(mins) * 60
                                            && sec > u64::from(mins.saturating_sub(15)) * 60
                                );
                                if chip_toggle(ui, &label, active, props.accent).clicked() {
                                    act.set_sleep_mins = Some(mins);
                                }
                            }
                        });

                        // A-B Loop
                        if props.has_track {
                            card_divider(ui);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(s.ab_loop_title)
                                        .font(semibold(12.5))
                                        .color(ui_text_secondary()),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if let Some((a, b_opt)) = props.ab_loop {
                                            let txt = match b_opt {
                                                Some(b) => format!(
                                                    "{} → {}",
                                                    format_duration_secs(a),
                                                    format_duration_secs(b)
                                                ),
                                                None => format!("A: {}", format_duration_secs(a)),
                                            };
                                            ui.label(
                                                egui::RichText::new(txt)
                                                    .font(semibold(11.5))
                                                    .color(props.accent),
                                            );
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let btn_lbl = match props.ab_loop {
                                    None => s.ab_set_a,
                                    Some((_, None)) => s.ab_set_b,
                                    Some((_, Some(_))) => s.ab_clear,
                                };
                                if chip_toggle(ui, btn_lbl, props.ab_loop.is_some(), props.accent)
                                    .clicked()
                                {
                                    act.cycle_ab_loop = true;
                                }
                                if props.ab_loop.is_some()
                                    && pill_button(ui, s.sleep_off, false, props.accent).clicked()
                                {
                                    act.clear_ab_loop = true;
                                }
                            });
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if pill_button(ui, s.quick_open_settings, false, props.accent).clicked()
                            {
                                act.open_full_settings = true;
                                act.close = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if pill_button(ui, "?", false, props.accent)
                                        .on_hover_text(s.shortcuts_title)
                                        .clicked()
                                    {
                                        act.open_shortcuts = true;
                                        act.close = true;
                                    }
                                },
                            );
                        });
                    });
            });
            panel_rect = resp.response.rect;
            if panel_rect.width() > 10.0 {
                fill_foreground_glass_slots(
                    &unclipped,
                    glass_slots,
                    panel_rect,
                    20,
                    224,
                    props.dominant_tint,
                    t,
                );
            }
        });

    if t > 0.5 && !act.close && panel_rect.width() > 10.0 && clicked_outside_panel(ctx, panel_rect)
    {
        act.close = true;
    }

    act
}

fn clicked_outside_panel(ctx: &egui::Context, panel_rect: Rect) -> bool {
    if egui::Popup::is_any_open(ctx) {
        return false;
    }
    let dock_top = ctx.content_rect().bottom() - PLAYER_BAR_HEIGHT - 14.0;
    ctx.input(|i| {
        i.pointer.primary_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !panel_rect.contains(p) && p.y < dock_top)
    })
}

#[derive(Default)]
pub struct QueueDrawerAction {
    pub close: bool,
    pub play_queue_index: Option<usize>,
    pub remove_queue_index: Option<usize>,
    pub remove_recent_index: Option<usize>,
    pub play_track_in_list: Option<(usize, Vec<Track>)>,
    pub play_next_track: Option<Track>,
    pub enqueue_track: Option<Track>,
    pub move_queue_item: Option<(usize, isize)>,
    pub toggle_like: Option<(u64, bool)>,
    pub open_artist: Option<crate::ui::artist_links::ArtistTarget>,
    pub copy_link: Option<String>,
    pub shuffle_queue: bool,
    pub clear_queue: bool,
    pub clear_recent_history: bool,
}

pub struct QueueDrawerProps<'a> {
    pub queue: &'a [Track],
    pub queue_index: Option<usize>,
    pub manual_queue_count: usize,
    pub recent_history: &'a [Track],
    pub recent_tab: &'a mut bool,
    pub is_playing: bool,
    pub artwork: &'a mut crate::artwork::ArtworkCache,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub time: f64,
    pub lang: Language,
    pub open_t: f32,
}

pub fn render_queue_drawer(ctx: &egui::Context, props: QueueDrawerProps<'_>) -> QueueDrawerAction {
    let mut act = QueueDrawerAction::default();
    let t = props.open_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return act;
    }
    let s = tr(props.lang);
    let screen = ctx.content_rect();
    let drawer_w = (screen.width() - 28.0).clamp(290.0, 388.0);
    let top_y = TITLEBAR_HEIGHT + 4.0;
    let drawer_h = (screen.height() - top_y - 12.0).max(240.0);
    let slide_x = (1.0 - t) * 36.0;
    let left_x = (screen.right() - drawer_w - 12.0).max(12.0) + slide_x;

    let rect = Rect::from_min_size(pos2(left_x, top_y), vec2(drawer_w, drawer_h));

    Area::new(Id::new("motly_queue_drawer"))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .fixed_pos(rect.min + vec2(14.0, 14.0))
        .show(ctx, |ui| {
            let unclipped = ui.painter().with_clip_rect(screen);
            paint_floating_glass_panel(
                &unclipped,
                rect,
                24,
                220,
                props.dominant_tint,
                true,
                crate::ui::glass_gl::GlassVariant::RegularPanel,
                crate::ui::glass_gl::GlassPass::Foreground,
                t,
            );
            if t < 0.995 {
                ui.multiply_opacity(t);
            }
            ui.set_width(drawer_w - 28.0);
            ui.set_max_height(drawer_h - 28.0);

            ui.horizontal(|ui| {
                if chip_toggle(
                    ui,
                    &format!("{} ({})", s.queue_tab_up_next, props.queue.len()),
                    !*props.recent_tab,
                    props.accent,
                )
                .clicked()
                {
                    *props.recent_tab = false;
                }
                if chip_toggle(
                    ui,
                    &format!("{} ({})", s.queue_tab_recent, props.recent_history.len()),
                    *props.recent_tab,
                    props.accent,
                )
                .clicked()
                {
                    *props.recent_tab = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if popover_circle_icon_btn(
                        ui,
                        28.0,
                        LUCIDE_X,
                        14.0,
                        ui_text_secondary(),
                        0.14,
                        None,
                    ) {
                        act.close = true;
                    }

                    if *props.recent_tab {
                        if !props.recent_history.is_empty() {
                            let (cr, cresp) =
                                ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                            let cresp = cresp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(s.clear_history_btn);
                            if cresp.hovered() {
                                ui.painter().circle_filled(cr.center(), 12.0, glass(0.12));
                            }
                            paint_lucide(
                                ui.ctx(),
                                ui.painter(),
                                LUCIDE_TRASH,
                                cr.center(),
                                13.5,
                                ui_text_secondary(),
                            );
                            if cresp.clicked() {
                                act.clear_recent_history = true;
                            }
                        }
                    } else if !props.queue.is_empty() {
                        let (cr, cresp) =
                            ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                        let cresp = cresp
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.clear_queue_tip);
                        if cresp.hovered() {
                            ui.painter().circle_filled(cr.center(), 12.0, glass(0.12));
                        }
                        paint_lucide(
                            ui.ctx(),
                            ui.painter(),
                            LUCIDE_TRASH,
                            cr.center(),
                            13.5,
                            ui_text_secondary(),
                        );
                        if cresp.clicked() {
                            act.clear_queue = true;
                        }

                        let (sr, sresp) =
                            ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                        let sresp = sresp
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.shuffle_upcoming_tip);
                        if sresp.hovered() {
                            ui.painter().circle_filled(sr.center(), 12.0, glass(0.12));
                        }
                        paint_lucide(
                            ui.ctx(),
                            ui.painter(),
                            LUCIDE_SHUFFLE,
                            sr.center(),
                            13.5,
                            ui_text_secondary(),
                        );
                        if sresp.clicked() {
                            act.shuffle_queue = true;
                        }
                    }
                });
            });

            ui.add_space(8.0);
            let cur_id = props
                .queue_index
                .and_then(|idx| props.queue.get(idx))
                .map(|t| t.id);

            if *props.recent_tab {
                if props.recent_history.is_empty() {
                    empty_state(ui, s.recent_empty_title, s.recent_empty_sub);
                } else {
                    ScrollArea::vertical()
                        .id_salt("motly_drawer_recent")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, t) in props.recent_history.iter().enumerate() {
                                let r = track_row(
                                    ui,
                                    ("qd_rec", i, t.id),
                                    i,
                                    t,
                                    cur_id == Some(t.id),
                                    props.is_playing,
                                    false,
                                    true,
                                    props.artwork,
                                    props.accent,
                                    props.time,
                                    props.lang,
                                );
                                if r.play {
                                    act.play_track_in_list =
                                        Some((i, props.recent_history.to_vec()));
                                }
                                if r.play_next {
                                    act.play_next_track = Some(t.clone());
                                }
                                if r.enqueue {
                                    act.enqueue_track = Some(t.clone());
                                }
                                if r.remove {
                                    act.remove_recent_index = Some(i);
                                }
                                if r.toggle_like {
                                    let (liked, _) = effective_track_like(t);
                                    act.toggle_like = Some((t.id, !liked));
                                }
                                if r.copy_link {
                                    act.copy_link = t.permalink_url.clone();
                                }
                                if let Some(aid) = r.open_artist {
                                    act.open_artist = Some(aid);
                                }
                            }
                        });
                }
            } else if props.queue.is_empty() {
                empty_state(ui, s.queue_empty_title, s.queue_empty_sub);
            } else {
                let manual_range = crate::queue::manual_queue_range(
                    props.queue.len(),
                    props.queue_index,
                    props.manual_queue_count,
                );
                ScrollArea::vertical()
                    .id_salt("motly_drawer_up_next")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, t) in props.queue.iter().enumerate() {
                            if !manual_range.is_empty() && i == manual_range.start {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} ({})",
                                        s.queue_section_manual,
                                        manual_range.len()
                                    ))
                                    .font(semibold(11.0))
                                    .color(props.accent),
                                );
                                ui.add_space(2.0);
                            } else if !manual_range.is_empty() && i == manual_range.end {
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(s.queue_section_from_list)
                                        .font(semibold(11.0))
                                        .color(ui_text_secondary()),
                                );
                                ui.add_space(2.0);
                            }
                            let r = track_row(
                                ui,
                                ("qd_q", i, t.id),
                                i,
                                t,
                                props.queue_index == Some(i),
                                props.is_playing,
                                true,
                                true,
                                props.artwork,
                                props.accent,
                                props.time,
                                props.lang,
                            );
                            if r.play {
                                act.play_queue_index = Some(i);
                            }
                            if r.play_next {
                                act.play_next_track = Some(t.clone());
                            }
                            if r.move_up {
                                act.move_queue_item = Some((i, -1));
                            }
                            if r.move_down {
                                act.move_queue_item = Some((i, 1));
                            }
                            if r.remove {
                                act.remove_queue_index = Some(i);
                            }
                            if r.toggle_like {
                                let (liked, _) = effective_track_like(t);
                                act.toggle_like = Some((t.id, !liked));
                            }
                            if r.copy_link {
                                act.copy_link = t.permalink_url.clone();
                            }
                            if let Some(aid) = r.open_artist {
                                act.open_artist = Some(aid);
                            }
                        }
                    });
            }
        });

    if t > 0.5 && !act.close && clicked_outside_panel(ctx, rect) {
        act.close = true;
    }

    act
}

/// Shared centered Liquid Glass modal shell (dimmed scrim + animated glass panel)
/// reused by both the Shortcuts modal and the 2-step Reset All Data confirmation modal.
#[allow(clippy::too_many_arguments)]
fn render_centered_glass_modal(
    ctx: &egui::Context,
    scrim_id: &str,
    modal_id: &str,
    max_w: f32,
    mh: f32,
    dominant_tint: Color32,
    open_t: f32,
    add_contents: impl FnOnce(&mut Ui),
) -> bool {
    let mut dismissed_outside = false;
    let t = open_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return false;
    }
    let screen = ctx.content_rect();
    let mw = (screen.width() - 48.0).clamp(300.0, max_w);
    let clamped_h = mh.min((screen.height() - 40.0).max(240.0));
    let mrect = Rect::from_center_size(
        screen.center() + vec2(0.0, (1.0 - t) * 14.0),
        vec2(mw, clamped_h),
    );

    Area::new(Id::new(scrim_id))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha((140.0 * t).round() as u8));
            paint_floating_glass_panel(
                ui.painter(),
                mrect,
                22,
                232,
                dominant_tint,
                true,
                crate::ui::glass_gl::GlassVariant::RegularPanel,
                crate::ui::glass_gl::GlassPass::Foreground,
                t,
            );
            if t > 0.5
                && resp.clicked()
                && !ctx.input(|i| i.pointer.interact_pos().is_some_and(|p| mrect.contains(p)))
            {
                dismissed_outside = true;
            }
        });

    Area::new(Id::new(modal_id))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .fixed_pos(mrect.min + vec2(20.0, 18.0))
        .show(ctx, |ui| {
            if t < 0.995 {
                ui.multiply_opacity(t);
            }
            ui.set_width(mw - 40.0);
            ui.set_max_height((clamped_h - 36.0).max(160.0));
            add_contents(ui);
        });

    dismissed_outside
}

pub fn render_shortcuts_modal(
    ctx: &egui::Context,
    accent: Color32,
    dominant_tint: Color32,
    lang: Language,
    open_t: f32,
) -> bool {
    let mut close = false;
    let s = tr(lang);
    let dismissed = render_centered_glass_modal(
        ctx,
        "motly_shortcuts_scrim",
        "motly_shortcuts_modal",
        480.0,
        416.0,
        dominant_tint,
        open_t,
        |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(s.shortcuts_title)
                        .font(bold(17.0))
                        .color(ui_text_primary()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if popover_circle_icon_btn(
                        ui,
                        28.0,
                        LUCIDE_X,
                        14.0,
                        ui_text_secondary(),
                        0.14,
                        None,
                    ) {
                        close = true;
                    }
                });
            });
            ui.add_space(10.0);

            let rows: &[(&str, &str)] = match lang {
                Language::Vietnamese => &[
                    ("Space", "Phát / Tạm dừng"),
                    ("Ctrl + Left / Right", "Bài trước / Bài tiếp theo"),
                    ("Left / Right  hoặc  J / L", "Tua lùi / tiến 5 giây"),
                    ("Ctrl + L", "Thích / Bỏ thích bài đang nghe"),
                    ("M", "Tắt / Bật tiếng"),
                    ("Lăn chuột lên thanh âm lượng", "Tăng / Giảm âm lượng ±5%"),
                    ("Ctrl + V", "Dán & mở thẳng link SoundCloud"),
                    ("Chuột phải vào bài hát", "Phát tiếp theo, Đẩy lên/xuống, Sao chép link"),
                    ("B  hoặc  Ctrl + B", "Đánh dấu mốc nhạc (hoặc chuột phải thanh nhạc)"),
                    ("Ctrl + M", "Bật / Tắt Miniplayer nổi"),
                    ("Ctrl + + / - / 0", "Phóng to / Thu nhỏ giao diện"),
                    ("Esc", "Đóng cửa sổ nổi / Now Playing"),
                    ("?  hoặc  Ctrl + /", "Mở bảng phím tắt này"),
                ],
                Language::German => &[
                    ("Space", "Abspielen / Pause"),
                    ("Ctrl + Left / Right", "Vorheriger / Nächster Titel"),
                    ("Left / Right  oder  J / L", "-5 s / +5 s spulen"),
                    ("Ctrl + L", "Aktuellen Titel liken / entfernen"),
                    ("M", "Stumm / Ton an"),
                    ("Mausrad auf Lautstärke", "Lautstärke ±5%"),
                    ("Ctrl + V", "SoundCloud-Link einfügen & öffnen"),
                    ("Rechtsklick auf Titel", "Als Nächstes, Verschieben, Link kopieren"),
                    ("B  oder  Ctrl + B", "Zeitmarken öffnen (oder Rechtsklick Zeitleiste)"),
                    ("Ctrl + M", "Miniplayer ein-/ausblenden"),
                    ("Ctrl + + / - / 0", "Zoom vergrößern / verkleinern / zurücksetzen"),
                    ("Esc", "Overlay / Aktuelle Wiedergabe schließen"),
                    ("?  oder  Ctrl + /", "Tastaturkürzel anzeigen"),
                ],
                Language::Russian => &[
                    ("Space", "Пуск / Пауза"),
                    ("Ctrl + Left / Right", "Предыдущий / Следующий трек"),
                    ("Left / Right  или  J / L", "Перемотка -5 с / +5 с"),
                    ("Ctrl + L", "Нравится / Убрать лайк с трека"),
                    ("M", "Без звука / Вкл. звук"),
                    ("Колёсико на громкости", "Громкость ±5%"),
                    ("Ctrl + V", "Вставить и открыть ссылку SoundCloud"),
                    ("ПКМ по треку", "Следующим, Переместить, Копировать ссылку"),
                    ("B  или  Ctrl + B", "Метки трека (или ПКМ по полосе прогресса)"),
                    ("Ctrl + M", "Переключить мини-плеер"),
                    ("Ctrl + + / - / 0", "Масштаб интерфейса"),
                    ("Esc", "Закрыть окно / Экран плеера"),
                    ("?  или  Ctrl + /", "Показать горячие клавиши"),
                ],
                Language::Spanish => &[
                    ("Space", "Reproducir / Pausar"),
                    ("Ctrl + Left / Right", "Pista anterior / siguiente"),
                    ("Left / Right  o  J / L", "Retroceder / avanzar 5 s"),
                    ("Ctrl + L", "Me gusta / Quitar en pista actual"),
                    ("M", "Silenciar / Activar sonido"),
                    ("Rueda en volumen", "Ajustar volumen ±5%"),
                    ("Ctrl + V", "Pegar y abrir enlace de SoundCloud"),
                    ("Clic derecho en pista", "Siguiente, Subir/Bajar, Copiar enlace"),
                    ("B  o  Ctrl + B", "Marcadores (o clic derecho en la barra)"),
                    ("Ctrl + M", "Alternar minireproductor flotante"),
                    ("Ctrl + + / - / 0", "Zoom de interfaz"),
                    ("Esc", "Cerrar ventana / Reproduciendo"),
                    ("?  o  Ctrl + /", "Mostrar atajos"),
                ],
                Language::ChineseSimplified => &[
                    ("Space", "播放 / 暂停"),
                    ("Ctrl + Left / Right", "上一首 / 下一首"),
                    ("Left / Right  或  J / L", "快退 / 快进 5 秒"),
                    ("Ctrl + L", "喜欢 / 取消喜欢当前曲目"),
                    ("M", "静音 / 取消静音"),
                    ("在音量条上滚动滚轮", "调节音量 ±5%"),
                    ("Ctrl + V", "粘贴并直接打开 SoundCloud 链接"),
                    ("右键点击曲目", "下一首播放、上下移动、复制链接"),
                    ("B  或  Ctrl + B", "打开时间书签（或右键点击进度条）"),
                    ("Ctrl + M", "切换悬浮迷你播放器"),
                    ("Ctrl + + / - / 0", "界面缩放 / 重置"),
                    ("Esc", "关闭弹窗 / 正在播放界面"),
                    ("?  或  Ctrl + /", "打开此快捷键面板"),
                ],
                Language::English => &[
                    ("Space", "Play / Pause"),
                    ("Ctrl + Left / Right", "Previous / Next track"),
                    ("Left / Right  or  J / L", "Seek -5s / +5s"),
                    ("Ctrl + L", "Like / Unlike current track"),
                    ("M", "Mute / Unmute"),
                    ("Scroll on Volume slider", "Adjust volume ±5%"),
                    ("Ctrl + V", "Paste & open SoundCloud URL"),
                    ("Right-click any track", "Play Next, Move Up/Down, Copy Link"),
                    ("B  or  Ctrl + B", "Track bookmarks (or right-click seekbar)"),
                    ("Ctrl + M", "Toggle Floating Miniplayer"),
                    ("Ctrl + + / - / 0", "UI Zoom in / out / reset"),
                    ("Esc", "Dismiss overlay / close Now Playing"),
                    ("?  or  Ctrl + /", "Toggle this shortcuts modal"),
                ],
            };

            for (key, desc) in rows {
                let key_label = crate::i18n::keys(key);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(*desc)
                            .font(regular(12.5))
                            .color(ui_text_primary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let key_box = ui.painter().layout_no_wrap(
                            key_label.as_ref().to_owned(),
                            semibold(11.0),
                            accent,
                        );
                        let sz = key_box.size() + vec2(14.0, 8.0);
                        let (kr, _) = ui.allocate_exact_size(sz, Sense::hover());
                        ui.painter()
                            .rect_filled(kr, CornerRadius::same(6), with_alpha(accent, 0.14));
                        ui.painter().rect_stroke(
                            kr,
                            CornerRadius::same(6),
                            Stroke::new(1.0_f32, with_alpha(accent, 0.35)),
                            StrokeKind::Inside,
                        );
                        ui.painter().galley(kr.center() - key_box.size() * 0.5, key_box, accent);
                    });
                });
                ui.add_space(4.0);
            }
        },
    );

    close || dismissed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetDataModalAction {
    None,
    Cancel,
    Confirm,
}

/// 2-step confirmation dialog before permanently wiping all local MotlySCL data.
pub fn render_reset_data_modal(
    ctx: &egui::Context,
    dominant_tint: Color32,
    lang: Language,
    storage_mode: crate::paths::StorageMode,
    data_dir: &str,
    open_t: f32,
) -> ResetDataModalAction {
    let mut act = ResetDataModalAction::None;
    let s = tr(lang);
    let mode_lbl = match storage_mode {
        crate::paths::StorageMode::Installed => s.storage_mode_setup,
        crate::paths::StorageMode::Portable => s.storage_mode_portable,
    };

    let dismissed = render_centered_glass_modal(
        ctx,
        "motly_reset_data_scrim",
        "motly_reset_data_modal",
        500.0,
        408.0,
        dominant_tint,
        open_t,
        |ui| {
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                paint_lucide(ui.ctx(), ui.painter(), LUCIDE_TRASH, ir.center(), 16.0, ERROR_RED);
                ui.label(
                    egui::RichText::new(s.reset_modal_title)
                        .font(bold(16.5))
                        .color(ui_text_primary()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if popover_circle_icon_btn(
                        ui,
                        28.0,
                        LUCIDE_X,
                        14.0,
                        ui_text_secondary(),
                        0.14,
                        None,
                    ) {
                        act = ResetDataModalAction::Cancel;
                    }
                });
            });
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(s.reset_modal_intro)
                        .font(regular(12.5))
                        .color(ui_text_secondary()),
                )
                .wrap(),
            );
            ui.add_space(8.0);

            egui::Frame::NONE
                .fill(with_alpha(ERROR_RED, 0.08))
                .stroke(Stroke::new(1.0_f32, with_alpha(ERROR_RED, 0.28)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(s.reset_modal_items)
                                .font(regular(12.0))
                                .color(ui_text_primary()),
                        )
                        .wrap(),
                    );
                });

            ui.add_space(8.0);
            egui::Frame::NONE
                .fill(with_alpha(ui_text_primary(), 0.05))
                .stroke(Stroke::new(1.0_f32, with_alpha(ui_text_primary(), 0.14)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        egui::RichText::new(mode_lbl)
                            .font(bold(11.0))
                            .color(ui_text_secondary()),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(data_dir)
                                .font(regular(11.5))
                                .color(ui_text_primary()),
                        )
                        .wrap(),
                    );
                });
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(s.reset_modal_keep_note)
                        .font(regular(11.5))
                        .color(ui_text_muted()),
                )
                .wrap(),
            );

            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if pill_button(ui, s.reset_modal_confirm_btn, true, ERROR_RED).clicked() {
                    act = ResetDataModalAction::Confirm;
                }
                if pill_button(ui, s.reset_modal_cancel_btn, false, ui_text_secondary()).clicked() {
                    act = ResetDataModalAction::Cancel;
                }
            });
        },
    );

    if dismissed && act == ResetDataModalAction::None {
        ResetDataModalAction::Cancel
    } else {
        act
    }
}

#[derive(Default)]
pub struct CastPopoverAction {
    pub close: bool,
    pub rescan: bool,
    pub connect_device: Option<CastDevice>,
    pub disconnect: bool,
}

pub struct CastPopoverProps<'a> {
    pub devices: &'a [CastDevice],
    pub scanning: bool,
    pub cast_state: &'a CastConnectionState,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub time: f64,
    pub lang: Language,
    pub open_t: f32,
}

pub fn render_cast_popover(
    ctx: &egui::Context,
    props: CastPopoverProps<'_>,
) -> CastPopoverAction {
    let mut act = CastPopoverAction::default();
    let t = props.open_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return act;
    }
    let s = tr(props.lang);
    let screen = ctx.content_rect();
    let pop_w = (screen.width() - 32.0).clamp(270.0, 360.0);
    let max_h = (screen.height() - PLAYER_BAR_HEIGHT - TITLEBAR_HEIGHT - 24.0).clamp(240.0, 440.0);
    let rise_y = (1.0 - t) * 12.0;

    let mut panel_rect = Rect::NOTHING;
    Area::new(Id::new("motly_cast_popover"))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .anchor(
            Align2::RIGHT_BOTTOM,
            vec2(-16.0, -(PLAYER_BAR_HEIGHT + 8.0) + rise_y),
        )
        .constrain_to(screen)
        .show(ctx, |ui| {
            let unclipped = ui.painter().with_clip_rect(screen);
            let glass_slots = reserve_foreground_glass_slots(&unclipped);
            if t < 0.995 {
                ui.multiply_opacity(t);
            }
            ui.set_max_width(pop_w);
            ui.set_max_height(max_h);
            let frame = egui::Frame::NONE
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(16));
            let resp = frame.show(ui, |ui| {
                ui.set_width(pop_w - 32.0);
                // Header
                ui.horizontal(|ui| {
                    let (cr, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_lucide(
                        ui.ctx(),
                        ui.painter(),
                        LUCIDE_CAST,
                        cr.center(),
                        16.0,
                        props.accent,
                    );
                    ui.label(
                        egui::RichText::new(s.cast_popover_title)
                            .font(bold(15.0))
                            .color(ui_text_primary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if popover_circle_icon_btn(
                            ui,
                            28.0,
                            LUCIDE_X,
                            14.0,
                            ui_text_secondary(),
                            0.14,
                            None,
                        ) {
                            act.close = true;
                        }

                        let (rr, rresp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                        let rresp = rresp
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.cast_rescan_tip);
                        if rresp.hovered() {
                            ui.painter().circle_filled(rr.center(), 12.0, glass(0.14));
                        }
                        if props.scanning {
                            paint_spinner(ui.painter(), rr.center(), 6.5, props.time, props.accent);
                        } else {
                            paint_lucide(
                                ui.ctx(),
                                ui.painter(),
                                LUCIDE_REFRESH,
                                rr.center(),
                                13.5,
                                ui_text_secondary(),
                            );
                        }
                        if rresp.clicked() && !props.scanning {
                            act.rescan = true;
                        }
                    });
                });
                ui.add_space(10.0);

                // Local computer row
                let local_active = matches!(props.cast_state, CastConnectionState::Disconnected);
                let (local_rect, local_resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
                let local_resp = local_resp.on_hover_cursor(CursorIcon::PointingHand);
                let local_fill = if local_active {
                    with_alpha(GREEN_GO, 0.14)
                } else if local_resp.hovered() {
                    glass(0.10)
                } else {
                    glass(0.05)
                };
                ui.painter()
                    .rect_filled(local_rect, CornerRadius::same(12), local_fill);
                if local_active {
                    ui.painter().rect_stroke(
                        local_rect,
                        CornerRadius::same(12),
                        Stroke::new(1.0_f32, with_alpha(GREEN_GO, 0.45)),
                        StrokeKind::Inside,
                    );
                }
                let icon_col = if local_active { GREEN_GO } else { ui_text_primary() };
                paint_lucide(
                    ui.ctx(),
                    ui.painter(),
                    LUCIDE_SPEAKER,
                    pos2(local_rect.left() + 20.0, local_rect.center().y),
                    16.0,
                    icon_col,
                );
                let title_g = ui.painter().layout_no_wrap(
                    s.cast_this_computer.to_string(),
                    semibold(13.0),
                    if local_active { GREEN_GO } else { ui_text_primary() },
                );
                ui.painter().galley(
                    pos2(local_rect.left() + 38.0, local_rect.top() + 8.0),
                    title_g,
                    if local_active { GREEN_GO } else { ui_text_primary() },
                );
                let sub_g = ui.painter().layout_no_wrap(
                    s.cast_this_computer_sub.to_string(),
                    regular(11.0),
                    ui_text_muted(),
                );
                ui.painter().galley(
                    pos2(local_rect.left() + 38.0, local_rect.top() + 25.0),
                    sub_g,
                    ui_text_muted(),
                );
                if local_active {
                    paint_lucide(
                        ui.ctx(),
                        ui.painter(),
                        LUCIDE_CHECK,
                        pos2(local_rect.right() - 18.0, local_rect.center().y),
                        14.0,
                        GREEN_GO,
                    );
                } else if local_resp.clicked() {
                    act.disconnect = true;
                }

                card_divider(ui);

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(s.cast_speakers_heading)
                            .font(semibold(12.0))
                            .color(ui_text_secondary()),
                    );
                    if props.scanning {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(s.cast_scanning_label)
                                    .font(regular(11.0))
                                    .color(props.accent),
                            );
                        });
                    }
                });
                ui.add_space(6.0);

                ScrollArea::vertical()
                    .id_salt("motly_cast_dev_scroll")
                    .max_height((max_h - 175.0).max(110.0))
                    .show(ui, |ui| {
                        if props.devices.is_empty() {
                            ui.add_space(10.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(if props.scanning {
                                        s.cast_scanning_label
                                    } else {
                                        s.cast_empty_label
                                    })
                                    .font(regular(12.0))
                                    .color(ui_text_muted()),
                                )
                                .wrap(),
                            );
                            ui.add_space(8.0);
                        } else {
                            for dev in props.devices {
                                let is_conn = matches!(
                                    props.cast_state,
                                    CastConnectionState::Connected { device }
                                        if device.protocol == dev.protocol && device.ip == dev.ip && device.port == dev.port
                                );
                                let is_connecting = matches!(
                                    props.cast_state,
                                    CastConnectionState::Connecting { device_name, protocol }
                                        if *protocol == dev.protocol && *device_name == dev.name
                                );

                                let (dr, dresp) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 50.0),
                                    Sense::click(),
                                );
                                let mut dresp = dresp.on_hover_cursor(CursorIcon::PointingHand);
                                if is_conn {
                                    dresp = dresp.on_hover_text(s.cast_disconnect_btn);
                                }
                                let bg = if is_conn {
                                    with_alpha(GREEN_GO, 0.14)
                                } else if is_connecting || dresp.hovered() {
                                    glass(0.11)
                                } else {
                                    glass(0.05)
                                };
                                ui.painter().rect_filled(dr, CornerRadius::same(11), bg);
                                if is_conn {
                                    ui.painter().rect_stroke(
                                        dr,
                                        CornerRadius::same(11),
                                        Stroke::new(1.0_f32, with_alpha(GREEN_GO, 0.45)),
                                        StrokeKind::Inside,
                                    );
                                }

                                let badge_w = 42.0;
                                let name_col = if is_conn { GREEN_GO } else { ui_text_primary() };
                                let max_name_w = (dr.width() - badge_w - 48.0).max(80.0);
                                text_elided(
                                    ui,
                                    pos2(dr.left() + 12.0, dr.top() + 8.0),
                                    &dev.name,
                                    semibold(13.0),
                                    name_col,
                                    max_name_w,
                                );

                                let sub_str = if is_connecting {
                                    s.cast_connecting_label.to_string()
                                } else if is_conn {
                                    format!("{} · {}", s.cast_connected_label, dev.ip)
                                } else if let Some(ref model) = dev.model {
                                    format!("{model} · {}", dev.ip)
                                } else {
                                    dev.ip.to_string()
                                };
                                text_elided(
                                    ui,
                                    pos2(dr.left() + 12.0, dr.top() + 27.0),
                                    &sub_str,
                                    regular(11.0),
                                    ui_text_muted(),
                                    max_name_w,
                                );

                                let badge_rect = Rect::from_min_size(
                                    pos2(dr.right() - badge_w - 10.0, dr.center().y - 10.0),
                                    vec2(badge_w, 20.0),
                                );
                                let badge_col = if is_conn { GREEN_GO } else { props.accent };
                                ui.painter().rect_filled(
                                    badge_rect,
                                    CornerRadius::same(6),
                                    with_alpha(badge_col, 0.16),
                                );
                                let bg_text = ui.painter().layout_no_wrap(
                                    dev.protocol.badge_label().to_string(),
                                    semibold(9.5),
                                    badge_col,
                                );
                                ui.painter().galley(
                                    badge_rect.center() - bg_text.size() * 0.5,
                                    bg_text,
                                    badge_col,
                                );

                                if dresp.clicked() {
                                    if is_conn {
                                        act.disconnect = true;
                                    } else {
                                        act.connect_device = Some(dev.clone());
                                    }
                                }
                                ui.add_space(6.0);
                            }
                        }

                        if !local_active {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(s.cast_local_suspended_note)
                                        .font(regular(11.0))
                                        .color(ui_text_muted()),
                                )
                                .wrap(),
                            );
                        }
                    });
            });
            panel_rect = resp.response.rect;
            if panel_rect.width() > 10.0 {
                fill_foreground_glass_slots(
                    &unclipped,
                    glass_slots,
                    panel_rect,
                    20,
                    224,
                    props.dominant_tint,
                    t,
                );
            }
        });

    if t > 0.5 && !act.close && panel_rect.width() > 10.0 && clicked_outside_panel(ctx, panel_rect)
    {
        act.close = true;
    }

    act
}

#[derive(Default)]
pub struct BookmarksPopoverState {
    pub time_input: String,
    pub label_input: String,
    pub anchor_x: Option<f32>,
    pub focus_label_once: bool,
    pub paste_mode: bool,
    pub paste_input: String,
    pub focus_paste_once: bool,
    pub editing_time_ms: Option<u32>,
    pub edit_buf: String,
    pub focus_edit_once: bool,
}

impl BookmarksPopoverState {
    pub fn open_at(&mut self, secs: f64, end_secs: Option<f64>, anchor_x: Option<f32>) {
        self.time_input = match end_secs.filter(|e| e.is_finite()) {
            Some(e) if (e - secs).abs() >= 1.0 => {
                let lo_ms = (secs.min(e).max(0.0) * 1000.0)
                    .round()
                    .min(f64::from(u32::MAX)) as u32;
                let hi_ms = (secs.max(e).max(0.0) * 1000.0)
                    .round()
                    .min(f64::from(u32::MAX)) as u32;
                format!("{} - {}", format_timestamp_ms(lo_ms), format_timestamp_ms(hi_ms))
            }
            _ => {
                let ms = (secs.max(0.0) * 1000.0)
                    .round()
                    .min(f64::from(u32::MAX)) as u32;
                format_timestamp_ms(ms)
            }
        };
        self.label_input.clear();
        self.anchor_x = anchor_x;
        self.focus_label_once = true;
        self.paste_mode = false;
        self.paste_input.clear();
        self.editing_time_ms = None;
        self.edit_buf.clear();
    }

    pub fn clear_transient(&mut self) {
        self.label_input.clear();
        self.paste_input.clear();
        self.edit_buf.clear();
        self.paste_mode = false;
        self.editing_time_ms = None;
        self.focus_label_once = false;
        self.focus_paste_once = false;
        self.focus_edit_once = false;
    }
}

pub struct BookmarksPopoverProps<'a> {
    pub track_title: &'a str,
    pub current_pos_secs: f64,
    pub ab_loop: Option<(f64, Option<f64>)>,
    pub bookmarks: &'a [TrackBookmark],
    pub state: &'a mut BookmarksPopoverState,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub lang: Language,
    pub open_t: f32,
}

#[derive(Default)]
pub struct BookmarksPopoverAction {
    pub close: bool,
    pub add: Option<(String, String)>,
    pub seek_secs: Option<f64>,
    pub toggle_loop_range: Option<(f64, f64)>,
    pub rename: Option<(u32, String)>,
    pub remove_time_ms: Option<u32>,
    pub clear_all: bool,
    pub import_tracklist: Option<String>,
    pub copy_tracklist: bool,
}

/// Compact circular Lucide icon button used inside floating popovers.
pub(crate) fn popover_circle_icon_btn(
    ui: &mut Ui,
    size: f32,
    icon: &'static str,
    icon_size: f32,
    color: Color32,
    hover_alpha: f32,
    tooltip: Option<&str>,
) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let mut resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(tip) = tooltip {
        resp = resp.on_hover_text(tip);
    }
    if resp.hovered() {
        ui.painter()
            .circle_filled(r.center(), size * 0.46, glass(hover_alpha));
    }
    paint_lucide(ui.ctx(), ui.painter(), icon, r.center(), icon_size, color);
    resp.clicked()
}

/// Paints a circular hover/active icon button at a pre-computed row slot.
fn paint_row_circle_icon(
    ui: &Ui,
    center: egui::Pos2,
    icon: &'static str,
    hovered: bool,
    active_accent: Option<Color32>,
    hover_color: Color32,
) {
    if let Some(accent) = active_accent {
        ui.painter()
            .circle_filled(center, 10.5, with_alpha(accent, 0.22));
    } else if hovered {
        ui.painter().circle_filled(center, 10.0, glass(0.14));
    }
    let fg = active_accent.unwrap_or(if hovered { hover_color } else { ui_text_muted() });
    paint_lucide(ui.ctx(), ui.painter(), icon, center, 12.5, fg);
}

pub fn render_bookmarks_popover(
    ctx: &egui::Context,
    props: BookmarksPopoverProps<'_>,
) -> BookmarksPopoverAction {
    let mut act = BookmarksPopoverAction::default();
    let t = props.open_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return act;
    }
    let s = tr(props.lang);
    let screen = ctx.content_rect();
    let pop_w = (screen.width() - 32.0).clamp(312.0, 424.0);
    let max_h = (screen.height() - PLAYER_BAR_HEIGHT - TITLEBAR_HEIGHT - 24.0).clamp(250.0, 480.0);
    let rise_y = (1.0 - t) * 12.0;

    let area = Area::new(Id::new("motly_bookmarks_popover"))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .constrain_to(screen);
    let area = if let Some(ax) = props.state.anchor_x {
        let left_x = (ax - pop_w * 0.5).clamp(16.0, (screen.width() - pop_w - 16.0).max(16.0));
        area.anchor(
            Align2::LEFT_BOTTOM,
            vec2(left_x, -(PLAYER_BAR_HEIGHT + 8.0) + rise_y),
        )
    } else {
        area.anchor(
            Align2::RIGHT_BOTTOM,
            vec2(-16.0, -(PLAYER_BAR_HEIGHT + 8.0) + rise_y),
        )
    };

    let mut panel_rect = Rect::NOTHING;
    area.show(ctx, |ui| {
        let unclipped = ui.painter().with_clip_rect(screen);
        let glass_slots = reserve_foreground_glass_slots(&unclipped);
        if t < 0.995 {
            ui.multiply_opacity(t);
        }
        ui.set_max_width(pop_w);
        ui.set_max_height(max_h);
        let frame = egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::same(16));
        let resp = frame.show(ui, |ui| {
            let inner_w = pop_w - 32.0;
            ui.set_width(inner_w);

            // Header
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_lucide(
                    ui.ctx(),
                    ui.painter(),
                    LUCIDE_BOOKMARK,
                    ir.center(),
                    15.5,
                    props.accent,
                );
                ui.label(
                    egui::RichText::new(s.bookmarks_title)
                        .font(bold(15.0))
                        .color(ui_text_primary()),
                );
                if !props.bookmarks.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("({})", props.bookmarks.len()))
                            .font(semibold(12.0))
                            .color(props.accent),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if popover_circle_icon_btn(
                        ui,
                        28.0,
                        LUCIDE_X,
                        14.0,
                        ui_text_secondary(),
                        0.14,
                        None,
                    ) {
                        act.close = true;
                    }
                });
            });

            // Subtitle (current track title)
            let (title_r, _) = ui.allocate_exact_size(vec2(inner_w, 16.0), Sense::hover());
            text_elided(
                ui,
                title_r.min,
                props.track_title,
                regular(11.5),
                ui_text_muted(),
                inner_w,
            );
            ui.add_space(6.0);

            // Quick-add form: [timestamp] [Now] [label...] [Add]
            let mut submit_add = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let time_resp = ui.add(
                    egui::TextEdit::singleline(&mut props.state.time_input)
                        .id_salt("motly_bm_time_in")
                        .desired_width(94.0)
                        .char_limit(24)
                        .hint_text(s.bookmarks_time_hint),
                );
                if time_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit_add = true;
                }

                if chip_toggle(ui, s.bookmarks_now_btn, false, props.accent).clicked() {
                    let ms = (props.current_pos_secs.max(0.0) * 1000.0)
                        .round()
                        .min(f64::from(u32::MAX)) as u32;
                    props.state.time_input = format_timestamp_ms(ms);
                }

                let label_w = (ui.available_width() - 62.0).max(90.0);
                let label_resp = ui.add(
                    egui::TextEdit::singleline(&mut props.state.label_input)
                        .id_salt("motly_bm_label_in")
                        .desired_width(label_w)
                        .char_limit(80)
                        .hint_text(s.bookmarks_label_hint),
                );
                if props.state.focus_label_once {
                    label_resp.request_focus();
                    props.state.focus_label_once = false;
                }
                if label_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit_add = true;
                }

                if pill_button(ui, s.bookmarks_add_btn, true, props.accent).clicked() {
                    submit_add = true;
                }
            });
            if submit_add {
                act.add = Some((
                    props.state.time_input.clone(),
                    props.state.label_input.clone(),
                ));
            }

            ui.add_space(6.0);

            // Toolbar: Paste list | Copy | Clear
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if chip_toggle(
                    ui,
                    s.bookmarks_paste_btn,
                    props.state.paste_mode,
                    props.accent,
                )
                .clicked()
                {
                    props.state.paste_mode = !props.state.paste_mode;
                    if props.state.paste_mode {
                        props.state.focus_paste_once = true;
                    } else {
                        props.state.paste_input.clear();
                    }
                }
                if !props.bookmarks.is_empty() {
                    if chip_toggle(ui, s.bookmarks_copy_btn, false, props.accent).clicked() {
                        act.copy_tracklist = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if popover_circle_icon_btn(
                            ui,
                            24.0,
                            LUCIDE_TRASH,
                            13.0,
                            ui_text_secondary(),
                            0.12,
                            Some(s.bookmarks_clear_btn),
                        ) {
                            act.clear_all = true;
                        }
                    });
                }
            });

            // Collapsible multiline tracklist paste area
            if props.state.paste_mode {
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("motly_bm_paste_scroll")
                    .max_height(88.0)
                    .show(ui, |ui| {
                        let paste_resp = ui.add(
                            egui::TextEdit::multiline(&mut props.state.paste_input)
                                .id_salt("motly_bm_paste_in")
                                .desired_rows(3)
                                .desired_width(f32::INFINITY)
                                .hint_text(s.bookmarks_paste_hint),
                        );
                        if props.state.focus_paste_once {
                            paste_resp.request_focus();
                            props.state.focus_paste_once = false;
                        }
                    });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if pill_button(ui, s.bookmarks_import_btn, true, props.accent).clicked() {
                        let raw = std::mem::take(&mut props.state.paste_input);
                        props.state.paste_mode = false;
                        act.import_tracklist = Some(raw);
                    }
                    if !props.bookmarks.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if popover_circle_icon_btn(
                                ui,
                                24.0,
                                LUCIDE_COPY,
                                13.0,
                                ui_text_secondary(),
                                0.12,
                                Some(s.bookmarks_copy_btn),
                            ) {
                                act.copy_tracklist = true;
                            }
                        });
                    }
                });
            }

            card_divider(ui);

            // Scrollable bookmarks list
            let list_max_h = (max_h - if props.state.paste_mode { 255.0 } else { 150.0 }).max(96.0);
            let cur_ms = (props.current_pos_secs.max(0.0) * 1000.0)
                .round()
                .min(f64::from(u32::MAX)) as u32;
            let active_ms = active_bookmark_at(props.bookmarks, cur_ms).map(|b| b.time_ms);

            ScrollArea::vertical()
                .id_salt("motly_bookmarks_list_scroll")
                .max_height(list_max_h)
                .show(ui, |ui| {
                    if props.bookmarks.is_empty() {
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(s.bookmarks_empty)
                                    .font(regular(12.0))
                                    .color(ui_text_muted()),
                            )
                            .wrap(),
                        );
                        ui.add_space(8.0);
                        return;
                    }

                    for bm in props.bookmarks {
                        let is_active = active_ms == Some(bm.time_ms);
                        let is_editing = props.state.editing_time_ms == Some(bm.time_ms);

                        if is_editing {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format_bookmark_span(bm))
                                        .font(semibold(11.5))
                                        .color(props.accent),
                                );
                                let ew = (ui.available_width() - 56.0).max(90.0);
                                let eresp = ui.add(
                                    egui::TextEdit::singleline(&mut props.state.edit_buf)
                                        .id_salt(("motly_bm_edit", bm.time_ms))
                                        .desired_width(ew)
                                        .char_limit(80),
                                );
                                if props.state.focus_edit_once {
                                    eresp.request_focus();
                                    props.state.focus_edit_once = false;
                                }
                                let commit_key = eresp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let cancel_key = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                let save_clicked = popover_circle_icon_btn(
                                    ui,
                                    24.0,
                                    LUCIDE_CHECK,
                                    13.0,
                                    props.accent,
                                    0.14,
                                    None,
                                );
                                if commit_key || save_clicked {
                                    let new_lbl = std::mem::take(&mut props.state.edit_buf);
                                    props.state.editing_time_ms = None;
                                    act.rename = Some((bm.time_ms, new_lbl));
                                }
                                let cancel_clicked = popover_circle_icon_btn(
                                    ui,
                                    24.0,
                                    LUCIDE_X,
                                    12.5,
                                    ui_text_secondary(),
                                    0.14,
                                    None,
                                );
                                if cancel_key || cancel_clicked {
                                    props.state.editing_time_ms = None;
                                    props.state.edit_buf.clear();
                                }
                            });
                            ui.add_space(4.0);
                            continue;
                        }

                        let (row_r, row_resp) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 34.0),
                            Sense::hover(),
                        );
                        let bg = if is_active {
                            with_alpha(props.accent, 0.16)
                        } else if row_resp.hovered() {
                            glass(0.10)
                        } else {
                            glass(0.04)
                        };
                        ui.painter().rect_filled(row_r, CornerRadius::same(9), bg);
                        if is_active {
                            ui.painter().rect_stroke(
                                row_r,
                                CornerRadius::same(9),
                                Stroke::new(1.0_f32, with_alpha(props.accent, 0.42)),
                                StrokeKind::Inside,
                            );
                        }

                        // Action button rects on the right (Delete, Edit, optional A-B Loop for ranges)
                        let del_c = pos2(row_r.right() - 16.0, row_r.center().y);
                        let edit_c = pos2(row_r.right() - 40.0, row_r.center().y);
                        let del_rect = Rect::from_center_size(del_c, Vec2::splat(22.0));
                        let edit_rect = Rect::from_center_size(edit_c, Vec2::splat(22.0));
                        let range_span = bm
                            .end_time_ms
                            .map(|end_ms| (f64::from(bm.time_ms) / 1000.0, f64::from(end_ms) / 1000.0));
                        let loop_c = pos2(row_r.right() - 64.0, row_r.center().y);
                        let loop_rect = Rect::from_center_size(loop_c, Vec2::splat(22.0));
                        let actions_left = if range_span.is_some() {
                            loop_rect.left() - 4.0
                        } else {
                            edit_rect.left() - 4.0
                        };
                        let seek_rect =
                            Rect::from_min_max(row_r.min, pos2(actions_left, row_r.bottom()));

                        let seek_resp = ui
                            .interact(
                                seek_rect,
                                Id::new(("motly_bm_row", bm.time_ms)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let edit_resp = ui
                            .interact(
                                edit_rect,
                                Id::new(("motly_bm_edit_btn", bm.time_ms)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.bookmarks_edit_tip);
                        let del_resp = ui
                            .interact(
                                del_rect,
                                Id::new(("motly_bm_del_btn", bm.time_ms)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.bookmarks_delete_tip);

                        // Timestamp or range pill
                        let ts_str = format_bookmark_span(bm);
                        let ts_col = if is_active { Color32::WHITE } else { props.accent };
                        let ts_g = ui.painter().layout_no_wrap(ts_str, semibold(11.0), ts_col);
                        let pill_w = (ts_g.size().x + 12.0).max(46.0);
                        let pill_r = Rect::from_min_size(
                            pos2(row_r.left() + 7.0, row_r.center().y - 10.0),
                            vec2(pill_w, 20.0),
                        );
                        ui.painter().rect_filled(
                            pill_r,
                            CornerRadius::same(6),
                            if is_active {
                                props.accent
                            } else {
                                with_alpha(props.accent, 0.16)
                            },
                        );
                        ui.painter()
                            .galley(pill_r.center() - ts_g.size() * 0.5, ts_g, ts_col);

                        // Bookmark label
                        let lbl_x = pill_r.right() + 8.0;
                        let lbl_w = (seek_rect.right() - lbl_x - 4.0).max(40.0);
                        text_elided(
                            ui,
                            pos2(lbl_x, row_r.center().y - 7.5),
                            &bm.label,
                            if is_active {
                                semibold(12.5)
                            } else {
                                regular(12.5)
                            },
                            if is_active || seek_resp.hovered() {
                                ui_text_primary()
                            } else {
                                ui_text_secondary()
                            },
                            lbl_w,
                        );

                        // Optional A-B Loop toggle for range bookmarks
                        if let Some((start_s, end_s)) = range_span {
                            let is_looping = props.ab_loop.is_some_and(|(a, b_opt)| {
                                b_opt.is_some_and(|b| {
                                    (a - start_s).abs() < 0.5 && (b - end_s).abs() < 0.5
                                })
                            });
                            let loop_resp = ui
                                .interact(
                                    loop_rect,
                                    Id::new(("motly_bm_loop_btn", bm.time_ms)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(if is_looping {
                                    s.bookmarks_unloop_tip
                                } else {
                                    s.bookmarks_loop_tip
                                });
                            paint_row_circle_icon(
                                ui,
                                loop_c,
                                LUCIDE_REPEAT,
                                loop_resp.hovered(),
                                is_looping.then_some(props.accent),
                                ui_text_primary(),
                            );
                            if loop_resp.clicked() {
                                act.toggle_loop_range = Some((start_s, end_s));
                            }
                        }

                        // Edit & Delete icons
                        paint_row_circle_icon(
                            ui,
                            edit_c,
                            LUCIDE_EDIT,
                            edit_resp.hovered(),
                            None,
                            ui_text_primary(),
                        );
                        paint_row_circle_icon(
                            ui,
                            del_c,
                            LUCIDE_TRASH,
                            del_resp.hovered(),
                            None,
                            Color32::from_rgb(248, 113, 113),
                        );

                        if seek_resp.clicked() {
                            act.seek_secs = Some(f64::from(bm.time_ms) / 1000.0);
                        }
                        if edit_resp.clicked() {
                            props.state.editing_time_ms = Some(bm.time_ms);
                            props.state.edit_buf = bm.label.clone();
                            props.state.focus_edit_once = true;
                        }
                        if del_resp.clicked() {
                            act.remove_time_ms = Some(bm.time_ms);
                        }

                        ui.add_space(4.0);
                    }
                });
        });
        panel_rect = resp.response.rect;
        if panel_rect.width() > 10.0 {
            fill_foreground_glass_slots(
                &unclipped,
                glass_slots,
                panel_rect,
                20,
                224,
                props.dominant_tint,
                t,
            );
        }
    });

    if t > 0.5 && !act.close && panel_rect.width() > 10.0 && clicked_outside_panel(ctx, panel_rect)
    {
        act.close = true;
    }

    act
}
