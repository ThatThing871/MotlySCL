// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Comprehensive `ytm-rs` & `soundcloud_mod`-inspired Settings page:
//! - Audio & EQ (Output device selector, non-DRM 256k HQ toggle, Playback speed, 10-band RBJ Graphic EQ + live response curve + presets + Auto-Headroom)
//! - Appearance (Backdrop style, Brightness, Dynamic/Fixed Accent color, Row density, Frameless titlebar)
//! - Storage & Cache (Live disk usage, LRU ceiling, Clear Audio Cache)
//! - Account & General (Close-to-Tray, OAuth token login, Profile card, Sync Library, Sign Out)
//! - About & Diagnostics (Version, Native Rust architecture, config/crash log paths, MIT attribution)

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Rect, ScrollArea, Sense, Shape,
    Stroke, StrokeKind, Ui,
};

use crate::api::lyrics::DEFAULT_LYRICSPLUS_MIRROR;
use crate::audio::eq::{preset_name, response_db, BANDS, BAND_LABELS, MAX_DB, PRESETS};
use crate::config::{
    AccentMode, AppConfig, BackdropStyle, CustomEqPreset, ThemePreset, TransitionMode,
    CACHE_LIMIT_PRESETS_MB,
};
use crate::i18n::{
    brightness_label, cache_folder_label, cache_used_label, eq_preset_label, playback_speed_label,
    tr, transition_duration_label, update_channel_hint, wrapped_export_btn_label, Language,
};
use crate::models::{LoginBrowserTab, SettingsTab, User};
use crate::presence::discord::DEFAULT_DISCORD_APP_ID;
use crate::ui::audio_fx_view::{render_bass_boost_card, render_space_reverb_card};
use crate::ui::icons::{
    paint_brand_mark, paint_lucide, LUCIDE_AUDIO_LINES, LUCIDE_COMPASS, LUCIDE_LAYOUT_GRID,
    LUCIDE_MIC, LUCIDE_PLAYLISTS, LUCIDE_REFRESH, LUCIDE_SLIDERS, LUCIDE_SPEAKER, LUCIDE_USER,
};
use crate::ui::login_view::{render_account_login_card, LoginViewProps};
use crate::ui::performance_view::render_performance_tab;
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, is_light_theme, lerp_color, regular, semibold,
    ui_text_muted, ui_text_primary, ui_text_secondary, with_alpha, ACCENT, ERROR_RED, GREEN_GO,
};
use crate::ui::widgets::{card_divider, chip_toggle, pill_button, toggle_switch};
use crate::updater::{InstallChannel, UpdateInfo};

pub struct SettingsViewProps<'a> {
    pub active_tab: &'a mut SettingsTab,
    pub browser_tab: &'a mut LoginBrowserTab,
    pub show_token: &'a mut bool,
    pub config: &'a mut AppConfig,
    pub output_devices: &'a [String],
    pub cache_bytes: u64,
    pub cache_tracks: usize,
    pub user: Option<&'a User>,
    pub token_input: &'a mut String,
    pub eq_preset_name: &'a mut String,
    pub auth_busy: bool,
    pub auth_error: Option<&'a str>,
    pub oauth_waiting_url: Option<&'a str>,
    pub oauth_waiting_host: Option<&'a str>,
    pub has_session_auth: bool,
    pub web_boost_input: &'a mut String,
    pub web_boost_busy: bool,
    pub web_boost_error: Option<&'a str>,
    pub discord_id_input: &'a mut String,
    pub lyricsplus_mirror_input: &'a mut String,
    pub lyrics_cache_bytes: u64,
    pub lyrics_cache_tracks: usize,
    pub cfg_path: &'a str,
    pub data_dir: &'a str,
    pub cache_path: &'a str,
    pub crash_log_path: &'a str,
    pub storage_mode: crate::paths::StorageMode,
    pub available_update: Option<&'a UpdateInfo>,
    pub install_channel: InstallChannel,
    pub update_check_busy: bool,
    pub update_status_msg: Option<&'a str>,
    pub accent: Color32,
    pub time: f64,
}

#[derive(Default)]
pub struct SettingsAction {
    pub config_changed: bool,
    pub language_changed: bool,
    pub eq_changed: bool,
    pub bass_boost_changed: bool,
    pub space_reverb_changed: bool,
    pub speed_changed: Option<f32>,
    pub pitch_changed: Option<f32>,
    pub transition_changed: bool,
    pub normalize_changed: Option<bool>,
    pub output_device_changed: Option<Option<String>>,
    pub refresh_devices: bool,
    pub eq_preset_saved: bool,
    pub eq_preset_deleted: bool,
    pub eq_preset_name_taken: bool,
    pub clear_cache: bool,
    pub cache_limit_changed: bool,
    pub refresh_cache_stats: bool,
    pub start_browser_oauth: bool,
    pub cancel_browser_oauth: bool,
    pub sign_in_token: Option<String>,
    pub connect_web_discover_token: Option<String>,
    pub disconnect_web_discover_token: bool,
    pub logout: bool,
    pub refresh_library: bool,
    pub open_external_url: Option<String>,
    pub copy_text: Option<String>,
    pub open_shortcuts: bool,
    pub open_changelog: bool,
    pub export_wrapped: bool,
    pub check_for_updates: bool,
    pub view_my_profile: Option<u64>,
    pub features_changed: bool,
    pub trim_ram_now: bool,
    pub ultra_lite_toast: bool,
    pub features_restored_toast: bool,
    pub save_discord_id: bool,
    pub reset_discord_id: bool,
    pub lyrics_source_changed: bool,
    pub save_lyricsplus_mirror: bool,
    pub reset_lyricsplus_mirror: bool,
    pub clear_lyrics_cache: bool,
    pub refresh_lyrics_cache_stats: bool,
    pub open_reset_modal: bool,
}

pub fn render_settings_view(ui: &mut Ui, mut props: SettingsViewProps<'_>) -> SettingsAction {
    let mut action = SettingsAction::default();
    let lang = props.config.language;
    let s = tr(lang);

    let any_audio_fx_enabled = props.config.enable_eq
        || props.config.enable_bass_boost
        || props.config.enable_space_reverb;
    if *props.active_tab == SettingsTab::Equalizer && !any_audio_fx_enabled {
        *props.active_tab = SettingsTab::Audio;
    }
    if *props.active_tab == SettingsTab::Lyrics && !props.config.enable_lyrics {
        *props.active_tab = SettingsTab::Audio;
    }

    // Apple macOS System Settings categories with semantic squircle badge colors.
    let mut categories: Vec<(SettingsTab, &str, &'static str, Color32)> = Vec::with_capacity(8);
    categories.push((
        SettingsTab::Audio,
        s.tab_audio,
        LUCIDE_SPEAKER,
        Color32::from_rgb(255, 55, 95),
    ));
    if any_audio_fx_enabled {
        categories.push((
            SettingsTab::Equalizer,
            s.tab_equalizer,
            LUCIDE_AUDIO_LINES,
            Color32::from_rgb(175, 82, 222),
        ));
    }
    categories.push((
        SettingsTab::Appearance,
        s.tab_appearance,
        LUCIDE_LAYOUT_GRID,
        Color32::from_rgb(10, 132, 255),
    ));
    if props.config.enable_lyrics {
        categories.push((
            SettingsTab::Lyrics,
            s.lyrics_tab,
            LUCIDE_MIC,
            Color32::from_rgb(255, 69, 130),
        ));
    }
    categories.push((
        SettingsTab::Performance,
        s.tab_performance,
        LUCIDE_SLIDERS,
        Color32::from_rgb(48, 209, 88),
    ));
    categories.push((
        SettingsTab::Storage,
        s.tab_storage,
        LUCIDE_PLAYLISTS,
        Color32::from_rgb(99, 102, 241),
    ));
    categories.push((
        SettingsTab::Account,
        s.tab_account,
        LUCIDE_USER,
        Color32::from_rgb(50, 173, 230),
    ));
    categories.push((
        SettingsTab::About,
        s.tab_about,
        LUCIDE_COMPASS,
        Color32::from_rgb(142, 142, 147),
    ));

    let avail_w = ui.available_width().max(320.0);
    let avail_h = ui.available_height().max(260.0);
    let split_mode = avail_w >= 700.0;
    let shell_w = avail_w.min(960.0);
    let side_pad = ((avail_w - shell_w) * 0.5).max(0.0);

    let select_tab = |target: SettingsTab, active_tab: &mut SettingsTab, act: &mut SettingsAction| {
        *active_tab = target;
        if target == SettingsTab::Audio {
            act.refresh_devices = true;
        } else if target == SettingsTab::Storage {
            act.refresh_cache_stats = true;
        } else if target == SettingsTab::Lyrics {
            act.refresh_lyrics_cache_stats = true;
        }
    };

    if split_mode {
        // ── macOS System Settings 2-Pane Split View (settings.md + split-views.md) ──
        let nav_w = 216.0_f32;
        let gutter = 20.0_f32;
        let detail_w = (shell_w - nav_w - gutter).clamp(360.0, 720.0);
        let nav_h = (avail_h - crate::ui::player_bar::FLOATING_BAR_CLEARANCE - 6.0).max(240.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if side_pad > 0.5 {
                ui.add_space(side_pad);
            }

            // Left Pane: Calm translucent macOS Settings Sidebar with Account row + Category list
            let light = is_light_theme();
            let nav_bg = if light {
                Color32::from_rgba_unmultiplied(255, 255, 255, 168)
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 11)
            };
            let nav_border = if light {
                Color32::from_rgba_unmultiplied(18, 22, 34, 22)
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 22)
            };
            ui.allocate_ui_with_layout(
                vec2(nav_w, nav_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::Frame::NONE
                        .fill(nav_bg)
                        .stroke(Stroke::new(1.0_f32, nav_border))
                        .corner_radius(CornerRadius::same(16))
                        .inner_margin(egui::Margin::symmetric(10, 12))
                        .show(ui, |ui| {
                            ui.set_width(nav_w - 20.0);
                            ui.set_min_height((nav_h - 24.0).max(200.0));

                            // Compact Settings label
                            ui.horizontal(|ui| {
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(s.settings_title)
                                        .font(semibold(11.5))
                                        .color(ui_text_muted()),
                                );
                            });
                            ui.add_space(8.0);

                            // macOS Apple Account Header Row
                            if settings_account_header_row(
                                ui,
                                props.user,
                                *props.active_tab == SettingsTab::Account,
                                props.accent,
                                s.account_signin_tip,
                            ) {
                                select_tab(SettingsTab::Account, props.active_tab, &mut action);
                            }

                            card_divider(ui);

                            // Vertical Category List with colorful 22x22 Apple squircle badges
                            // and a damped-spring sliding active pill (left sidebar stays anchored).
                            ScrollArea::vertical()
                                .id_salt("motly_settings_nav_scroll")
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    let nav_start_y = ui.cursor().top();
                                    let row_h = 34.0_f32;
                                    let row_stride = row_h + 3.0;
                                    if let Some(active_idx) = categories
                                        .iter()
                                        .position(|(t, _, _, _)| *t == *props.active_tab)
                                    {
                                        let target_rel_y = active_idx as f32 * row_stride;
                                        let (pill_rel_y, pill_vel) = crate::ui::spring::spring_f32(
                                            ui.ctx(),
                                            Id::new("motly_settings_nav_spring_y"),
                                            target_rel_y,
                                            420.0,
                                            30.0,
                                            0.15,
                                        );
                                        let pill_y = nav_start_y + pill_rel_y;
                                        let stretch = (pill_vel.abs() * 0.003).min(2.5);
                                        let pill_rect = Rect::from_min_size(
                                            pos2(ui.min_rect().left(), pill_y - stretch * 0.5),
                                            vec2(ui.available_width(), row_h + stretch),
                                        );
                                        ui.painter().rect_filled(
                                            pill_rect,
                                            CornerRadius::same(9),
                                            with_alpha(
                                                props.accent,
                                                if light { 0.14 } else { 0.22 },
                                            ),
                                        );
                                        ui.painter().rect_stroke(
                                            pill_rect,
                                            CornerRadius::same(9),
                                            Stroke::new(
                                                1.0_f32,
                                                with_alpha(
                                                    props.accent,
                                                    if light { 0.28 } else { 0.36 },
                                                ),
                                            ),
                                            StrokeKind::Inside,
                                        );
                                    }
                                    for &(tab, label, icon_path, badge_col) in &categories {
                                        let active = *props.active_tab == tab;
                                        if settings_sidebar_row(
                                            ui,
                                            label,
                                            icon_path,
                                            badge_col,
                                            active,
                                        ) {
                                            select_tab(tab, props.active_tab, &mut action);
                                        }
                                    }
                                });
                        });
                },
            );

            ui.add_space(gutter);

            // Right Pane: Active Pane Title (Title 1: 22pt Bold) + Scrollable Apple Inset Groups
            let active_pane_title = categories
                .iter()
                .find(|(t, _, _, _)| *t == *props.active_tab)
                .map(|(_, lbl, _, _)| *lbl)
                .unwrap_or(s.settings_title);
            ui.allocate_ui_with_layout(
                vec2(detail_w, nav_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(detail_w);
                    ui.set_clip_rect(ui.max_rect());
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(active_pane_title)
                                .font(bold(22.0))
                                .color(ui_text_primary()),
                        );
                    });
                    ui.add_space(12.0);
                    render_settings_detail_scroll(ui, &mut props, &mut action);
                },
            );
        });
    } else {
        // ── Compact Window Fallback (< 700px): Single-row horizontal scroll strip (never wraps!) ──
        let compact_h = (avail_h - crate::ui::player_bar::FLOATING_BAR_CLEARANCE - 6.0).max(240.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if side_pad > 0.5 {
                ui.add_space(side_pad);
            }
            ui.allocate_ui_with_layout(
                vec2(shell_w, compact_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(shell_w);
                    ui.set_clip_rect(ui.max_rect());
                    ScrollArea::horizontal()
                        .id_salt("motly_settings_compact_tabs")
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                for &(tab, label, icon_path, badge_col) in &categories {
                                    let active = *props.active_tab == tab;
                                    if settings_compact_tab(
                                        ui,
                                        label,
                                        icon_path,
                                        badge_col,
                                        active,
                                        props.accent,
                                    ) {
                                        select_tab(tab, props.active_tab, &mut action);
                                    }
                                }
                            });
                        });
                    ui.add_space(10.0);
                    let active_pane_title = categories
                        .iter()
                        .find(|(t, _, _, _)| *t == *props.active_tab)
                        .map(|(_, lbl, _, _)| *lbl)
                        .unwrap_or(s.settings_title);
                    ui.label(
                        egui::RichText::new(active_pane_title)
                            .font(bold(22.0))
                            .color(ui_text_primary()),
                    );
                    ui.add_space(10.0);
                    render_settings_detail_scroll(ui, &mut props, &mut action);
                },
            );
        });
    }

    action
}

fn render_settings_detail_scroll(
    ui: &mut Ui,
    props: &mut SettingsViewProps<'_>,
    action: &mut SettingsAction,
) {
    // Subtle right-pane-only vertical settle when switching Settings categories (6px -> 0px over 150ms)
    // while keeping the left navigation sidebar completely stationary.
    let pane_slide = if !props.config.enable_backdrop_effects {
        0.0
    } else {
        let tab_key = *props.active_tab as u8;
        let key_id = Id::new("motly_settings_pane_tab");
        let t0_id = Id::new("motly_settings_pane_t0");
        let changed = ui.ctx().data_mut(|d| {
            let prev = d.get_temp::<u8>(key_id);
            if prev != Some(tab_key) {
                d.insert_temp(key_id, tab_key);
                d.insert_temp(t0_id, props.time);
                true
            } else {
                false
            }
        });
        let t0 = ui
            .ctx()
            .data(|d| d.get_temp::<f64>(t0_id).unwrap_or(props.time - 1.0));
        let elapsed = ((props.time - t0) / 0.15).clamp(0.0, 1.0) as f32;
        if changed || elapsed < 1.0 {
            ui.ctx().request_repaint();
        }
        (1.0 - ease_out_cubic(if changed { 0.0 } else { elapsed })) * 6.0
    };

    ScrollArea::vertical()
        .id_salt(("motly_settings_scroll", *props.active_tab as u8))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if pane_slide > 0.05 {
                ui.add_space(pane_slide);
            }
            // Reserve 14px for the vertical scrollbar track so right-aligned toggles & buttons
            // are NEVER overlapped or clipped by the scrollbar.
            let content_w = (ui.available_width() - 14.0).max(240.0);
            ui.set_width(content_w);
            match *props.active_tab {
                SettingsTab::Audio => render_audio_tab(
                    ui,
                    action,
                    props.config,
                    props.output_devices,
                    props.accent,
                ),
                SettingsTab::Equalizer => {
                    if props.config.enable_eq
                        || props.config.enable_bass_boost
                        || props.config.enable_space_reverb
                    {
                        render_equalizer_tab(
                            ui,
                            action,
                            props.config,
                            props.eq_preset_name,
                            props.accent,
                        )
                    }
                }
                SettingsTab::Appearance => {
                    render_appearance_tab(ui, action, props.config, props.accent)
                }
                SettingsTab::Lyrics => {
                    if props.config.enable_lyrics {
                        render_lyrics_tab(
                            ui,
                            action,
                            props.config,
                            props.lyricsplus_mirror_input,
                            props.lyrics_cache_bytes,
                            props.lyrics_cache_tracks,
                            props.accent,
                        )
                    }
                }
                SettingsTab::Performance => {
                    render_performance_tab(ui, action, props.config, props.accent)
                }
                SettingsTab::Storage => render_storage_tab(
                    ui,
                    action,
                    props.config,
                    props.cache_bytes,
                    props.cache_tracks,
                    props.data_dir,
                    props.cache_path,
                    props.storage_mode,
                    props.accent,
                ),
                SettingsTab::Account => render_account_tab(
                    ui,
                    action,
                    props.config,
                    props.browser_tab,
                    props.show_token,
                    props.user,
                    props.token_input,
                    props.auth_busy,
                    props.auth_error,
                    props.oauth_waiting_url,
                    props.oauth_waiting_host,
                    props.has_session_auth,
                    props.web_boost_input,
                    props.web_boost_busy,
                    props.web_boost_error,
                    props.discord_id_input,
                    props.accent,
                    props.time,
                ),
                SettingsTab::About => render_about_tab(
                    ui,
                    action,
                    props.config,
                    props.cfg_path,
                    props.data_dir,
                    props.cache_path,
                    props.crash_log_path,
                    props.storage_mode,
                    props.available_update,
                    props.install_channel,
                    props.update_check_busy,
                    props.update_status_msg,
                    props.accent,
                ),
            }
            ui.add_space(18.0);
        });
}

fn settings_account_header_row(
    ui: &mut Ui,
    user: Option<&User>,
    active: bool,
    accent: Color32,
    signin_label: &str,
) -> bool {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14));
    let a = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("a"), active, 0.16));

    let light = is_light_theme();
    if a > 0.01 {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(10),
            with_alpha(accent, (if light { 0.14 } else { 0.20 }) * a),
        );
    }
    if h > 0.01 && a < 0.99 {
        let hv = h * (1.0 - a);
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(10),
            if light {
                Color32::from_rgba_unmultiplied(18, 22, 34, (14.0 * hv) as u8)
            } else {
                glass(0.06 * hv)
            },
        );
    }

    let av_c = pos2(rect.left() + 24.0, rect.center().y);
    ui.painter().circle_filled(
        av_c,
        16.0,
        if user.is_some() {
            with_alpha(accent, 0.85)
        } else {
            glass(0.14)
        },
    );
    if let Some(u) = user {
        let initial = u
            .username
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "S".into());
        ui.painter().text(
            av_c,
            Align2::CENTER_CENTER,
            initial,
            bold(13.0),
            Color32::WHITE,
        );
    } else {
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_USER,
            av_c,
            15.0,
            ui_text_secondary(),
        );
    }

    let tx = av_c.x + 24.0;
    let tw = (rect.right() - tx - 8.0).max(40.0);
    let (name, sub, sub_col) = match user {
        Some(u) if u.is_go_plus => (u.username.as_str(), "SoundCloud Go+", GREEN_GO),
        Some(u) => (u.username.as_str(), "SoundCloud", ui_text_muted()),
        None => (signin_label, "SoundCloud", ui_text_muted()),
    };
    crate::ui::widgets::text_elided(
        ui,
        pos2(tx, rect.center().y - 15.0),
        name,
        semibold(13.0),
        ui_text_primary(),
        tw,
    );
    crate::ui::widgets::text_elided(
        ui,
        pos2(tx, rect.center().y + 2.0),
        sub,
        regular(11.0),
        sub_col,
        tw,
    );
    resp.clicked()
}

fn settings_sidebar_row(
    ui: &mut Ui,
    label: &str,
    icon_path: &'static str,
    badge_col: Color32,
    active: bool,
) -> bool {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14));
    let a = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("a"), active, 0.16));

    let light = is_light_theme();
    if h > 0.01 && a < 0.95 {
        let hv = h * (1.0 - a);
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(9),
            if light {
                Color32::from_rgba_unmultiplied(18, 22, 34, (12.0 * hv) as u8)
            } else {
                glass(0.065 * hv)
            },
        );
    }

    // Apple macOS System Settings 22x22 rounded-6 squircle icon badge
    let badge_r = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(22.0, 22.0));
    ui.painter()
        .rect_filled(badge_r, CornerRadius::same(6), badge_col);
    paint_lucide(
        ui.ctx(),
        ui.painter(),
        icon_path,
        badge_r.center(),
        12.5,
        Color32::WHITE,
    );

    let fg = lerp_color(ui_text_secondary(), ui_text_primary(), h.max(a));
    let tx = badge_r.right() + 10.0;
    let tw = (rect.right() - tx - 8.0).max(40.0);
    crate::ui::widgets::text_elided(
        ui,
        pos2(tx, rect.center().y - 8.5),
        label,
        if active { semibold(13.0) } else { regular(13.0) },
        fg,
        tw,
    );
    resp.clicked()
}

fn settings_compact_tab(
    ui: &mut Ui,
    label: &str,
    icon_path: &'static str,
    badge_col: Color32,
    active: bool,
    accent: Color32,
) -> bool {
    let font = if active { semibold(12.5) } else { regular(12.5) };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, ui_text_primary());
    let size = vec2(galley.size().x + 40.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12));

    let light = is_light_theme();
    let bg = if active {
        with_alpha(accent, if light { 0.16 } else { 0.24 })
    } else if light {
        Color32::from_rgba_unmultiplied(255, 255, 255, (150.0 + 40.0 * h) as u8)
    } else {
        glass(0.06 + 0.05 * h)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
    if active {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, with_alpha(accent, 0.42)),
            StrokeKind::Inside,
        );
    }
    let badge_r = Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(18.0, 18.0));
    ui.painter()
        .rect_filled(badge_r, CornerRadius::same(5), badge_col);
    paint_lucide(
        ui.ctx(),
        ui.painter(),
        icon_path,
        badge_r.center(),
        10.5,
        Color32::WHITE,
    );
    ui.painter().galley(
        pos2(badge_r.right() + 7.0, rect.center().y - galley.size().y * 0.5),
        galley,
        if active {
            ui_text_primary()
        } else {
            ui_text_secondary()
        },
    );
    resp.clicked()
}

/// Apple macOS System Settings Inset Grouped Section (`materials.md › Standard materials`).
/// Uses a calm translucent elevated container with a crisp 1px border and zero heavy drop shadows
/// so form controls stay cleanly scannable without glass-on-glass clutter (`liquid-glass.md`).
pub fn section_card(ui: &mut Ui, title: &str, subtitle: &str, add_contents: impl FnOnce(&mut Ui)) {
    section_card_with_footer(ui, title, subtitle, "", add_contents);
}

/// Apple Inset Grouped Section with an optional quiet explanatory footer note below the box.
pub fn section_card_with_footer(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    footer: &str,
    add_contents: impl FnOnce(&mut Ui),
) {
    if !title.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .font(semibold(13.0))
                        .color(ui_text_primary()),
                );
                if !subtitle.is_empty() {
                    ui.add_space(1.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(subtitle)
                                .font(regular(11.5))
                                .color(ui_text_muted()),
                        )
                        .wrap(),
                    );
                }
            });
        });
        ui.add_space(6.0);
    }

    let light = is_light_theme();
    let fill = if light {
        Color32::from_rgba_unmultiplied(255, 255, 255, 214)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 14)
    };
    let border = if light {
        Color32::from_rgba_unmultiplied(18, 22, 34, 22)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 22)
    };
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });

    if !footer.is_empty() {
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(footer)
                        .font(regular(11.5))
                        .color(ui_text_muted()),
                )
                .wrap(),
            );
        });
    }
    ui.add_space(16.0);
}

pub fn render_gpu_fallback_hint(ui: &mut Ui, text: &str) {
    if !crate::ui::glass_gl::gpu_supported() {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .font(regular(11.5))
                    .color(crate::ui::theme::AMBER_PREVIEW),
            )
            .wrap(),
        );
    }
}

pub fn setting_toggle_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    subtitle: &str,
    value: &mut bool,
    accent: Color32,
) -> bool {
    setting_toggle_row_badged(ui, id_salt, title, subtitle, None, value, accent)
}

/// Renders a compact tinted Apple-style metric/impact pill badge (e.g. `-15~40 MB RAM`).
pub fn impact_badge_pill(ui: &mut Ui, text: &str, color: Color32) {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_string(), semibold(10.0), color);
    let sz = vec2(g.size().x + 12.0, 17.0);
    let (rect, _) = ui.allocate_exact_size(sz, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(8), with_alpha(color, 0.14));
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(0.8_f32, with_alpha(color, 0.28)),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - g.size() * 0.5, g, color);
}

/// Clean Apple System Settings two-column toggle row:
/// - Left: Wrapped Title (`13pt` Semibold) + optional inline tinted impact pill badge +
///   wrapped description (`11.5pt` secondary) strictly constrained inside `avail - 56px`.
/// - Right: Fixed `56px` lane holding ONLY the native-feel Apple toggle switch (zero overlap!).
#[allow(clippy::too_many_arguments)]
pub fn setting_toggle_row_badged(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    subtitle: &str,
    impact_note: Option<(&str, Color32)>,
    value: &mut bool,
    accent: Color32,
) -> bool {
    const SWITCH_COL_W: f32 = 56.0;
    let mut changed = false;
    let total_w = ui.available_width().max(180.0);
    let text_w = (total_w - SWITCH_COL_W).max(120.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            vec2(text_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(text_w);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(7.0, 4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(title)
                                .font(semibold(13.0))
                                .color(ui_text_primary()),
                        )
                        .wrap(),
                    );
                    if let Some((note_txt, note_col)) = impact_note {
                        impact_badge_pill(ui, note_txt, note_col);
                    }
                });
                if !subtitle.is_empty() {
                    ui.add_space(3.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(subtitle)
                                .font(regular(11.5))
                                .color(ui_text_secondary()),
                        )
                        .wrap(),
                    );
                }
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if toggle_switch(ui, id_salt, value, accent) {
                changed = true;
            }
        });
    });
    changed
}

fn render_audio_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    output_devices: &[String],
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    // ── Output Device ────────────────────────────────────────────────────────
    section_card(ui, s.audio_device_title, s.audio_device_sub, |ui| {
        ui.horizontal(|ui| {
            let current_label = config.output_device.as_deref().unwrap_or(s.system_default);

            egui::ComboBox::from_id_salt("motly_output_device_combo")
                .width((ui.available_width() - 44.0).clamp(120.0, 420.0))
                .selected_text(current_label)
                .show_ui(ui, |ui| {
                    let is_def = config.output_device.is_none();
                    if ui.selectable_label(is_def, s.system_default).clicked() && !is_def {
                        config.output_device = None;
                        action.output_device_changed = Some(None);
                        action.config_changed = true;
                    }
                    for name in output_devices {
                        let selected = config.output_device.as_deref() == Some(name.as_str());
                        if ui.selectable_label(selected, name).clicked() && !selected {
                            config.output_device = Some(name.clone());
                            action.output_device_changed = Some(Some(name.clone()));
                            action.config_changed = true;
                        }
                    }
                });

            let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
            let resp = resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.rescan_devices_tip);
            ui.painter().circle_filled(
                r.center(),
                15.0,
                glass(if resp.hovered() { 0.14 } else { 0.07 }),
            );
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_REFRESH,
                r.center(),
                15.0,
                ui_text_primary(),
            );
            if resp.clicked() {
                action.refresh_devices = true;
            }
        });

        if output_devices.is_empty() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                paint_lucide(
                    ui.ctx(),
                    ui.painter(),
                    LUCIDE_SPEAKER,
                    ir.center(),
                    14.0,
                    ui_text_muted(),
                );
                ui.label(
                    egui::RichText::new(s.default_endpoint_note)
                        .font(regular(12.0))
                        .color(ui_text_muted()),
                );
            });
        }

        card_divider(ui);
        if setting_toggle_row(
            ui,
            "audio_wifi_cast",
            s.perf_wifi_cast_title,
            s.perf_wifi_cast_sub,
            &mut config.enable_wifi_cast,
            accent,
        ) {
            action.features_changed = true;
            action.trim_ram_now = !config.enable_wifi_cast;
            action.config_changed = true;
        }
    });

    // ── Streaming Quality & Playback Speed ───────────────────────────────────
    section_card(ui, s.stream_quality_title, s.stream_quality_sub, |ui| {
        if setting_toggle_row(
            ui,
            "prefer_hq",
            s.prefer_hq_title,
            s.prefer_hq_sub,
            &mut config.prefer_hq,
            accent,
        ) {
            action.config_changed = true;
        }

        if config.enable_speed_pitch {
            card_divider(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.label(
                    egui::RichText::new(playback_speed_label(lang, config.playback_speed))
                        .font(semibold(13.5))
                        .color(ui_text_primary()),
                );
                for &preset in &[0.75f32, 1.0, 1.25, 1.5, 2.0] {
                    let active = (config.playback_speed - preset).abs() < 0.01;
                    if chip_toggle(ui, &format!("{preset:.2}×"), active, accent).clicked() {
                        config.playback_speed = preset;
                        action.speed_changed = Some(preset);
                        action.config_changed = true;
                    }
                }
            });
            ui.add_space(6.0);
            let mut spd = config.playback_speed;
            ui.style_mut().spacing.slider_width = (ui.available_width() - 8.0).max(160.0);
            let slider = ui.add(
                egui::Slider::new(&mut spd, 0.5..=2.0)
                    .step_by(0.05)
                    .show_value(false),
            );
            if slider.changed() {
                config.playback_speed = spd;
                action.speed_changed = Some(spd);
            }
            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                action.config_changed = true;
            }

            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                let pitch_title = match lang {
                    Language::Vietnamese => {
                        format!("Cao độ (Pitch): {:+.1} bán cung", config.playback_pitch)
                    }
                    Language::German => {
                        format!("Tonhöhe (Pitch): {:+.1} Halbtöne", config.playback_pitch)
                    }
                    Language::Russian => {
                        format!("Высота тона (Pitch): {:+.1} полут.", config.playback_pitch)
                    }
                    Language::Spanish => {
                        format!("Tono (Pitch): {:+.1} semitonos", config.playback_pitch)
                    }
                    Language::ChineseSimplified => {
                        format!("变调 (Pitch)：{:+.1} 半音", config.playback_pitch)
                    }
                    Language::English => {
                        format!("Pitch Shift: {:+.1} semitones", config.playback_pitch)
                    }
                };
                ui.label(
                    egui::RichText::new(pitch_title)
                        .font(semibold(13.5))
                        .color(ui_text_primary()),
                );
                for &semi in &[-4.0f32, -2.0, 0.0, 2.0, 4.0] {
                    let active = (config.playback_pitch - semi).abs() < 0.05;
                    let lbl = if semi > 0.0 {
                        format!("+{semi:.0} st")
                    } else if semi == 0.0 {
                        "0 st".to_string()
                    } else {
                        format!("{semi:.0} st")
                    };
                    if chip_toggle(ui, &lbl, active, accent).clicked() {
                        config.playback_pitch = semi;
                        action.pitch_changed = Some(semi);
                        action.config_changed = true;
                    }
                }
            });
            ui.add_space(6.0);
            let mut pitch = config.playback_pitch;
            ui.style_mut().spacing.slider_width = (ui.available_width() - 8.0).max(160.0);
            let p_slider = ui.add(
                egui::Slider::new(&mut pitch, -12.0..=12.0)
                    .step_by(0.5)
                    .show_value(false),
            );
            if p_slider.changed() {
                config.playback_pitch = pitch;
                action.pitch_changed = Some(pitch);
            }
            if p_slider.drag_stopped() || (p_slider.changed() && !p_slider.dragged()) {
                action.config_changed = true;
            }
        }

        if config.enable_normalization {
            card_divider(ui);
            if setting_toggle_row(
                ui,
                "normalize_volume",
                s.norm_title,
                s.norm_sub,
                &mut config.normalize_volume,
                accent,
            ) {
                action.normalize_changed = Some(config.normalize_volume);
                action.config_changed = true;
            }
        }
    });

    // ── Track Transitions & AutoMix ──────────────────────────────────────────
    if config.enable_transitions {
        section_card(ui, s.transition_card_title, s.transition_card_sub, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for mode in TransitionMode::ALL {
                    let lbl = match mode {
                        TransitionMode::Off => s.transition_mode_off,
                        TransitionMode::Crossfade => s.transition_mode_crossfade,
                        TransitionMode::AutoMix => s.transition_mode_automix,
                    };
                    let active = config.transition_mode == mode;
                    if chip_toggle(ui, lbl, active, accent).clicked() && !active {
                        config.transition_mode = mode;
                        action.transition_changed = true;
                        action.config_changed = true;
                    }
                }
            });
            ui.add_space(6.0);
            let mode_desc = match config.transition_mode {
                TransitionMode::Off => s.transition_desc_off,
                TransitionMode::Crossfade => s.transition_desc_crossfade,
                TransitionMode::AutoMix => s.transition_desc_automix,
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(mode_desc)
                        .font(regular(12.0))
                        .color(ui_text_secondary()),
                )
                .wrap(),
            );

            if config.transition_mode != TransitionMode::Off {
                card_divider(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    ui.label(
                        egui::RichText::new(transition_duration_label(
                            lang,
                            config.transition_secs,
                        ))
                        .font(semibold(13.5))
                        .color(ui_text_primary()),
                    );
                    for &preset in &[3.0f32, 5.0, 8.0] {
                        let active = (config.transition_secs - preset).abs() < 0.05;
                        if chip_toggle(ui, &format!("{preset:.0}s"), active, accent).clicked() {
                            config.transition_secs = preset;
                            action.transition_changed = true;
                            action.config_changed = true;
                        }
                    }
                });
                ui.add_space(6.0);
                let mut secs = config.transition_secs;
                ui.style_mut().spacing.slider_width = (ui.available_width() - 8.0).max(160.0);
                let t_slider = ui.add(
                    egui::Slider::new(&mut secs, 2.0..=10.0)
                        .step_by(0.5)
                        .show_value(false),
                );
                if t_slider.changed() {
                    config.transition_secs = secs;
                    action.transition_changed = true;
                }
                if t_slider.drag_stopped() || (t_slider.changed() && !t_slider.dragged()) {
                    action.config_changed = true;
                }
            }
        });
    }

    // ── Smart Queue ──────────────────────────────────────────────────────────
    section_card(ui, s.settings_queue_title, "", |ui| {
        if setting_toggle_row(
            ui,
            "keep_manual_queue_on_play",
            s.settings_keep_manual_queue,
            s.settings_keep_manual_queue_sub,
            &mut config.keep_manual_queue_on_play,
            accent,
        ) {
            action.config_changed = true;
        }
    });
}

fn render_equalizer_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    eq_preset_name: &mut String,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    // ── 10-Band Graphic Equalizer ────────────────────────────────────────────
    if config.enable_eq {
    section_card(ui, s.eq_title, s.eq_sub, |ui| {
        if setting_toggle_row(ui, "eq_enabled", s.eq_enable, "", &mut config.eq_enabled, accent) {
            action.eq_changed = true;
            action.config_changed = true;
        }
        card_divider(ui);
        if setting_toggle_row(
            ui,
            "eq_noclip",
            s.eq_anti_clip,
            "",
            &mut config.eq_no_clip,
            accent,
        ) {
            action.eq_changed = true;
            action.config_changed = true;
        }

        ui.add_space(12.0);
        // Preset chips
        let cur_preset = preset_name(&config.eq_gains);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for (name, preset_gains) in PRESETS {
                let selected = cur_preset == Some(name);
                if chip_toggle(ui, eq_preset_label(lang, name), selected, accent).clicked() {
                    config.eq_gains = preset_gains;
                    if name != "Flat" {
                        config.eq_enabled = true;
                    }
                    action.eq_changed = true;
                    action.config_changed = true;
                }
            }
        });

        // ── User-saved custom presets ─────────────────────────────────────
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(s.eq_custom_presets)
                    .font(semibold(12.5))
                    .color(ui_text_secondary()),
            );
            if config.custom_eq_presets.is_empty() {
                ui.label(
                    egui::RichText::new(s.eq_preset_name_ph)
                        .font(regular(12.0))
                        .color(ui_text_muted()),
                );
            }
        });
        let name_taken = |name: &str| PRESETS.iter().any(|(built_in, _)| *built_in == name);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let mut save_clicked = false;
            ui.add(
                egui::TextEdit::singleline(eq_preset_name)
                    .hint_text(s.eq_preset_name_ph)
                    .text_color(ui_text_primary())
                    .desired_width(160.0)
                    .margin(egui::Margin::symmetric(10, 5))
                    .font(egui::TextStyle::Small),
            );
            if ui
                .add_enabled(
                    !eq_preset_name.trim().is_empty(),
                    egui::Button::new(egui::RichText::new(s.eq_save_preset).font(regular(12.0))),
                )
                .clicked()
            {
                save_clicked = true;
            }
            if save_clicked {
                let name = eq_preset_name.trim().to_string();
                if name_taken(&name) {
                    action.eq_preset_name_taken = true;
                } else {
                    let gains = config.eq_gains;
                    if let Some(existing) =
                        config.custom_eq_presets.iter_mut().find(|p| p.name == name)
                    {
                        existing.gains = gains;
                    } else {
                        config
                            .custom_eq_presets
                            .push(CustomEqPreset { name, gains });
                    }
                    eq_preset_name.clear();
                    action.eq_preset_saved = true;
                    action.config_changed = true;
                }
            }
        });
        if !config.custom_eq_presets.is_empty() {
            ui.add_space(6.0);
            let mut delete_idx: Option<usize> = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for (idx, preset) in config.custom_eq_presets.iter().enumerate() {
                    let selected = preset.gains == config.eq_gains && cur_preset.is_none();
                    if chip_toggle(ui, &preset.name, selected, accent).clicked() {
                        config.eq_gains = preset.gains;
                        config.eq_enabled = true;
                        action.eq_changed = true;
                        action.config_changed = true;
                    }
                    let del_resp = ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("×")
                                    .font(regular(12.0))
                                    .color(ui_text_muted()),
                            )
                            .small(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(match lang {
                            Language::Vietnamese => "Xóa preset",
                            Language::German => "Preset löschen",
                            Language::Russian => "Удалить пресет",
                            Language::Spanish => "Eliminar preset",
                            Language::ChineseSimplified => "删除预设",
                            Language::English => "Delete preset",
                        });
                    if del_resp.clicked() {
                        delete_idx = Some(idx);
                    }
                }
            });
            if let Some(idx) = delete_idx {
                config.custom_eq_presets.remove(idx);
                action.eq_preset_deleted = true;
                action.config_changed = true;
            }
        }

        ui.add_space(14.0);
        // Live Frequency Response Curve Canvas
        let graph_w = ui.available_width();
        let (graph_rect, _) = ui.allocate_exact_size(vec2(graph_w, 92.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(
            graph_rect,
            CornerRadius::same(10),
            Color32::from_rgba_premultiplied(8, 8, 12, 130),
        );
        p.rect_stroke(
            graph_rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, glass(0.08)),
            StrokeKind::Inside,
        );

        // 0 dB center line + +/- 6 dB guides
        for db in [-6.0f32, 0.0, 6.0] {
            let y = graph_rect.center().y - (db / MAX_DB) * (graph_rect.height() * 0.42);
            p.hline(
                graph_rect.left() + 8.0..=graph_rect.right() - 8.0,
                y,
                Stroke::new(1.0_f32, glass(if db == 0.0 { 0.16 } else { 0.06 })),
            );
        }

        let active_gains = if config.eq_enabled {
            config.eq_gains
        } else {
            [0.0; 10]
        };
        let curve_col = if config.eq_enabled {
            accent
        } else {
            ui_text_muted()
        };
        let steps = 72;
        let mut pts = Vec::with_capacity(steps + 1);
        let f_min = 24.0f32;
        let f_max = 18_500.0f32;
        for k in 0..=steps {
            let frac = k as f32 / steps as f32;
            let freq = f_min * (f_max / f_min).powf(frac);
            let db = response_db(&active_gains, freq).clamp(-MAX_DB, MAX_DB);
            let x = egui::lerp(
                (graph_rect.left() + 10.0)..=(graph_rect.right() - 10.0),
                frac,
            );
            let y = graph_rect.center().y - (db / MAX_DB) * (graph_rect.height() * 0.42);
            pts.push(pos2(x, y));
        }
        p.add(Shape::line(pts, Stroke::new(2.2_f32, curve_col)));

        // Band center dots
        for (i, &hz) in BANDS.iter().enumerate() {
            let frac = (hz / f_min).ln() / (f_max / f_min).ln();
            let x = egui::lerp(
                (graph_rect.left() + 10.0)..=(graph_rect.right() - 10.0),
                frac,
            );
            let y =
                graph_rect.center().y - (active_gains[i] / MAX_DB) * (graph_rect.height() * 0.42);
            p.circle_filled(pos2(x, y), 3.5, curve_col);
        }

        ui.add_space(12.0);
        // 10 Interactive Vertical Band Sliders (scrolls horizontally only on ultra-narrow widths)
        let avail_w = ui.available_width();
        let col_w = (avail_w / 10.0).max(32.0);
        let total_eq_w = (col_w * 10.0).max(avail_w);
        let slider_h = 128.0;
        #[allow(clippy::needless_range_loop)]
        let mut paint_bands = |ui: &mut Ui| {
            let (sliders_rect, _) =
                ui.allocate_exact_size(vec2(total_eq_w, slider_h + 38.0), Sense::hover());

            for i in 0..10 {
                let col_x = sliders_rect.left() + (i as f32 + 0.5) * col_w;
                let track_rect = Rect::from_center_size(
                    pos2(col_x, sliders_rect.top() + 18.0 + slider_h * 0.5),
                    vec2(26.0, slider_h),
                );
                let resp = ui
                    .interact(
                        track_rect,
                        Id::new(("motly_eq_band", i)),
                        Sense::click_and_drag(),
                    )
                    .on_hover_cursor(CursorIcon::ResizeVertical);

                if resp.double_clicked() {
                    config.eq_gains[i] = 0.0;
                    action.eq_changed = true;
                    action.config_changed = true;
                } else if let Some(ptr) = resp.interact_pointer_pos() {
                    if resp.dragged() || resp.clicked() {
                        let norm = 1.0 - ((ptr.y - track_rect.top()) / slider_h).clamp(0.0, 1.0);
                        let raw_db = (norm * 2.0 - 1.0) * MAX_DB;
                        let snapped = (raw_db * 2.0).round() * 0.5;
                        if (config.eq_gains[i] - snapped).abs() > 0.01 {
                            config.eq_gains[i] = snapped;
                            if !config.eq_enabled {
                                config.eq_enabled = true;
                            }
                            action.eq_changed = true;
                        }
                    }
                }
                if resp.drag_stopped() || resp.clicked() {
                    action.config_changed = true;
                }

                let gain = config.eq_gains[i];
                let rail = Rect::from_center_size(track_rect.center(), vec2(4.0, slider_h));
                ui.painter()
                    .rect_filled(rail, CornerRadius::same(2), glass(0.12));

                let mid_y = track_rect.center().y;
                let knob_y = mid_y - (gain / MAX_DB) * (slider_h * 0.5);
                let active_fill = if config.eq_enabled {
                    accent
                } else {
                    ui_text_muted()
                };
                let fill_rect = Rect::from_min_max(
                    pos2(rail.left(), knob_y.min(mid_y)),
                    pos2(rail.right(), knob_y.max(mid_y)),
                );
                ui.painter()
                    .rect_filled(fill_rect, CornerRadius::same(2), active_fill);
                let knob_r = if resp.hovered() || resp.dragged() {
                    7.0
                } else {
                    5.5
                };
                ui.painter().circle_filled(
                    pos2(col_x, knob_y),
                    knob_r,
                    if config.eq_enabled {
                        Color32::WHITE
                    } else {
                        ui_text_secondary()
                    },
                );
                if config.eq_enabled && crate::ui::theme::is_light_theme() {
                    ui.painter().circle_stroke(
                        pos2(col_x, knob_y),
                        knob_r,
                        Stroke::new(1.25_f32, with_alpha(accent, 0.85)),
                    );
                }

                // dB readout top, frequency bottom
                ui.painter().text(
                    pos2(col_x, sliders_rect.top() + 6.0),
                    Align2::CENTER_CENTER,
                    if gain > 0.0 {
                        format!("+{gain:.0}")
                    } else {
                        format!("{gain:.0}")
                    },
                    regular(10.5),
                    if gain.abs() > 0.05 && config.eq_enabled {
                        ui_text_primary()
                    } else {
                        ui_text_muted()
                    },
                );
                ui.painter().text(
                    pos2(col_x, sliders_rect.bottom() - 8.0),
                    Align2::CENTER_CENTER,
                    BAND_LABELS[i],
                    semibold(11.0),
                    ui_text_secondary(),
                );
            }
        };
        if total_eq_w > avail_w + 1.0 {
            egui::ScrollArea::horizontal()
                .id_salt("motly_eq_cols_scroll")
                .auto_shrink([false, true])
                .show(ui, paint_bands);
        } else {
            paint_bands(ui);
        }
    });
    }

    if config.enable_bass_boost {
        render_bass_boost_card(ui, action, config, accent);
    }

    if config.enable_space_reverb {
        render_space_reverb_card(ui, action, config, accent);
    }
}

fn render_appearance_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    // ── 1. Theme Gallery (macOS System Settings › Appearance / Wallpaper style) ──
    let (theme_title, theme_sub) = match lang {
        Language::Vietnamese => (
            "Chủ đề giao diện",
            "Chọn phong cách Liquid Glass, OLED thuần đen hoặc 2D siêu nhẹ",
        ),
        Language::German => (
            "Erscheinungsbild & Thema",
            "Wähle Liquid Glass, OLED Tiefschwarz oder leichtes 2D-Design",
        ),
        Language::Russian => (
            "Оформление и тема",
            "Выберите Liquid Glass, OLED Чёрный или лёгкий 2D-стиль",
        ),
        Language::Spanish => (
            "Tema y apariencia",
            "Elige Liquid Glass, OLED Negro puro o estilo 2D ultraligero",
        ),
        Language::ChineseSimplified => (
            "外观主题",
            "选择 Liquid Glass 液态玻璃、OLED 纯黑或超轻量 2D 主题",
        ),
        Language::English => (
            "Appearance & Theme",
            "Choose Liquid Glass, OLED Pitch Black, or ultra-light 2D styling",
        ),
    };
    section_card(ui, theme_title, theme_sub, |ui| {
        let gap = 12.0;
        let avail = ui.available_width().max(240.0);
        let cols: usize = if avail >= 520.0 {
            3
        } else if avail >= 320.0 {
            2
        } else {
            1
        };
        let card_w = ((avail - gap * (cols.saturating_sub(1)) as f32) / cols as f32).max(132.0);
        for chunk in ThemePreset::ALL.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &preset in chunk {
                    if theme_swatch_card(
                        ui,
                        preset,
                        config.theme_preset == preset,
                        card_w,
                        accent,
                        lang,
                    ) {
                        config.theme_preset = preset;
                        if preset == ThemePreset::OledBlack {
                            config.backdrop_style = BackdropStyle::Oled;
                        } else if preset == ThemePreset::DeezerDark
                            && config.backdrop_style == BackdropStyle::Oled
                        {
                            config.backdrop_style = BackdropStyle::SolidDark;
                        }
                        action.config_changed = true;
                    }
                }
            });
            ui.add_space(10.0);
        }

        card_divider(ui);

        if setting_toggle_row(
            ui,
            "appearance_liquid_glass_shader",
            s.perf_liquid_glass_title,
            s.perf_liquid_glass_sub,
            &mut config.enable_liquid_glass_shader,
            accent,
        ) {
            action.features_changed = true;
            action.trim_ram_now = !config.enable_liquid_glass_shader;
            action.config_changed = true;
        }
        render_gpu_fallback_hint(ui, s.perf_liquid_glass_unsupported);
    });

    // ── 2. Accent Color (macOS Circular Swatch Dots) & Backdrop Surface ─────
    section_card(ui, s.accent_title, s.accent_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
            for mode in AccentMode::ALL {
                let selected = config.accent_mode == mode;
                if let Some([r, g, b]) = mode.fixed_rgb() {
                    let dot_col = Color32::from_rgb(r, g, b);
                    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                    let resp = resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(mode.label(lang));
                    let h = ease_out_cubic(anim_bool(
                        ui.ctx(),
                        resp.id.with("h"),
                        resp.hovered(),
                        0.12,
                    ));
                    let c = rect.center();
                    if selected {
                        ui.painter().circle_stroke(
                            c,
                            12.0,
                            Stroke::new(2.0_f32, dot_col),
                        );
                    }
                    ui.painter().circle_filled(c, 8.5 + 1.0 * h, dot_col);
                    if selected {
                        ui.painter().circle_filled(c, 3.0, Color32::WHITE);
                    }
                    if resp.clicked() {
                        config.accent_mode = mode;
                        action.config_changed = true;
                    }
                } else if chip_toggle(ui, mode.label(lang), selected, accent).clicked() {
                    config.accent_mode = mode;
                    action.config_changed = true;
                }
            }
        });

        card_divider(ui);

        ui.label(
            egui::RichText::new(s.backdrop_title)
                .font(semibold(13.0))
                .color(ui_text_primary()),
        );
        ui.label(
            egui::RichText::new(s.backdrop_sub)
                .font(regular(11.5))
                .color(ui_text_secondary()),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for style in BackdropStyle::ALL {
                if chip_toggle(
                    ui,
                    style.label(lang),
                    config.backdrop_style == style,
                    accent,
                )
                .clicked()
                {
                    config.backdrop_style = style;
                    action.config_changed = true;
                }
            }
        });

        if !config.enable_backdrop_effects {
            ui.add_space(8.0);
            let hint = match lang {
                Language::Vietnamese => {
                    "Hiệu ứng nền động & Liquid Glass đang TẮT trong tab Hiệu năng — app dùng nền tĩnh siêu nhẹ."
                }
                Language::German => {
                    "Animierter Hintergrund & Liquid Glass sind im Tab Leistung AUS — statischer Leichtmodus aktiv."
                }
                Language::Russian => {
                    "Анимация фона и Liquid Glass отключены во вкладке Производительность — используется лёгкий плоский фон."
                }
                Language::Spanish => {
                    "El fondo animado y Liquid Glass están desactivados en Rendimiento — usando fondo plano ligero."
                }
                Language::ChineseSimplified => {
                    "动态背景与 Liquid Glass 已在“性能”标签页关闭 — 当前使用超轻量纯色背景。"
                }
                Language::English => {
                    "Dynamic Backdrop & Liquid Glass are OFF in the Performance tab — using ultra-light flat backdrop."
                }
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(hint)
                        .font(regular(11.5))
                        .color(with_alpha(accent, 0.92)),
                )
                .wrap(),
            );
        }

        card_divider(ui);

        let pct = (config.bg_brightness * 100.0).round() as i32;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(brightness_label(lang, pct))
                    .font(semibold(13.0))
                    .color(ui_text_primary()),
            );
        });
        ui.add_space(4.0);
        ui.style_mut().spacing.slider_width = (ui.available_width() - 8.0).max(160.0);
        let slider = ui.add(
            egui::Slider::new(&mut config.bg_brightness, 0.4..=1.6)
                .step_by(0.05)
                .show_value(false),
        );
        if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
            action.config_changed = true;
        }
    });

    // ── 3. Layout Density, Window Chrome & Language ──────────────────────────
    section_card(ui, s.density_title, s.density_sub, |ui| {
        let lang_row_w = ui.available_width().max(220.0);
        let lang_text_w = (lang_row_w - 158.0).max(110.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                vec2(lang_text_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(lang_text_w);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(s.lang_card_title)
                                .font(semibold(13.0))
                                .color(ui_text_primary()),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(s.lang_card_sub)
                                .font(regular(11.5))
                                .color(ui_text_secondary()),
                        )
                        .wrap(),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("appearance_lang_combo")
                    .selected_text(config.language.native_name())
                    .width(142.0)
                    .show_ui(ui, |ui| {
                        for option in Language::ALL {
                            if ui
                                .selectable_label(config.language == option, option.native_name())
                                .clicked()
                                && config.language != option
                            {
                                config.language = option;
                                action.config_changed = true;
                                action.language_changed = true;
                            }
                        }
                    });
            });
        });

        card_divider(ui);

        if setting_toggle_row(
            ui,
            "compact_rows",
            s.compact_rows_title,
            s.compact_rows_sub,
            &mut config.compact_rows,
            accent,
        ) {
            action.config_changed = true;
        }

        if cfg!(target_os = "windows") {
            card_divider(ui);
            if setting_toggle_row(
                ui,
                "frameless_tb",
                s.frameless_title,
                s.frameless_sub,
                &mut config.frameless_titlebar,
                accent,
            ) {
                action.config_changed = true;
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_lyrics_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    lyricsplus_mirror_input: &mut String,
    lyrics_cache_bytes: u64,
    lyrics_cache_tracks: usize,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    // ── Card 1: Playback Display & Built-in Default Providers ────────────────
    section_card(ui, s.lyrics_settings_title, s.lyrics_settings_sub, |ui| {
        if setting_toggle_row(
            ui,
            "settings_lyrics_karaoke",
            s.lyrics_karaoke_toggle_title,
            s.lyrics_karaoke_toggle_sub,
            &mut config.karaoke_lyrics,
            accent,
        ) {
            action.config_changed = true;
        }

        card_divider(ui);

        about_kv_row(
            ui,
            s.lyrics_default_sources_label,
            "LRCLIB v2 (Word & Line Sync) · NetEase (YRC / LRC) · Lyrist · Lyrics.ovh",
            false,
        );
    });

    // ── Card 2: Optional LyricsPlus (KPOE) Opt-in Source ─────────────────────
    section_card(ui, s.lyricsplus_card_title, s.lyricsplus_card_sub, |ui| {
        if setting_toggle_row(
            ui,
            "settings_enable_lyricsplus",
            s.lyricsplus_toggle_title,
            s.lyricsplus_toggle_sub,
            &mut config.enable_lyricsplus,
            accent,
        ) {
            action.config_changed = true;
            action.lyrics_source_changed = true;
        }

        card_divider(ui);

        ui.label(
            egui::RichText::new(s.lyricsplus_mirror_label)
                .font(regular(12.0))
                .color(ui_text_muted()),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let max_box_w = ui.available_width().max(140.0);
            let box_w = (max_box_w - 196.0).clamp(160.0, 380.0).min(max_box_w);
            let edit = framed_text_input(
                ui,
                "lyricsplus_mirror_input",
                lyricsplus_mirror_input,
                DEFAULT_LYRICSPLUS_MIRROR,
                box_w,
                accent,
            );
            let submitted = pill_button(ui, s.lyricsplus_save_btn, true, accent).clicked()
                || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if submitted {
                action.save_lyricsplus_mirror = true;
            }
            if pill_button(ui, s.lyricsplus_reset_btn, false, accent).clicked() {
                action.reset_lyricsplus_mirror = true;
            }
        });
        ui.add_space(6.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(s.lyricsplus_privacy_note)
                    .font(regular(11.5))
                    .color(ui_text_muted()),
            )
            .wrap(),
        );
    });

    // ── Card 3: Zero-RAM Lyrics Disk Cache ───────────────────────────────────
    section_card(ui, s.lyrics_cache_card_title, s.lyrics_cache_card_sub, |ui| {
        let kb = lyrics_cache_bytes as f64 / 1024.0;
        let size_str = if kb >= 1024.0 {
            format!("{:.2} MB", kb / 1024.0)
        } else {
            format!("{:.1} KB", kb)
        };
        let usage = format!("{size_str} · {lyrics_cache_tracks} / 128");
        about_kv_row(ui, s.lyrics_cache_usage_label, &usage, false);
        ui.add_space(10.0);
        if pill_button(ui, s.lyrics_cache_clear_btn, false, accent).clicked() {
            action.clear_lyrics_cache = true;
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_storage_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    cache_bytes: u64,
    cache_tracks: usize,
    data_dir: &str,
    cache_path: &str,
    storage_mode: crate::paths::StorageMode,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);
    let mb = cache_bytes as f64 / (1024.0 * 1024.0);
    let limit_mb = config.audio_cache_limit_mb.max(1) as f64;
    let frac = (mb / limit_mb).clamp(0.0, 1.0) as f32;
    let mode_lbl = match storage_mode {
        crate::paths::StorageMode::Installed => s.storage_mode_setup,
        crate::paths::StorageMode::Portable => s.storage_mode_portable,
    };

    // ── Storage Mode & Data Location Card ────────────────────────────────────
    section_card(ui, s.storage_mode_label, "", |ui| {
        about_kv_row(ui, s.storage_mode_label, mode_lbl, false);
        card_divider(ui);
        if about_kv_row(ui, s.storage_data_dir_label, data_dir, true) {
            action.copy_text = Some(data_dir.to_string());
        }
    });

    // ── macOS System Settings Storage Meter Card ─────────────────────────────
    section_card(ui, s.cache_title, s.cache_sub, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(cache_used_label(lang, mb, cache_tracks))
                    .font(semibold(14.0))
                    .color(ui_text_primary()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let lim_lbl = if config.audio_cache_limit_mb >= 1024
                    && config.audio_cache_limit_mb.is_multiple_of(1024)
                {
                    format!("/ {} GB", config.audio_cache_limit_mb / 1024)
                } else {
                    format!("/ {} MB", config.audio_cache_limit_mb)
                };
                ui.label(
                    egui::RichText::new(lim_lbl)
                        .font(regular(12.0))
                        .color(ui_text_muted()),
                );
            });
        });
        ui.add_space(8.0);

        // Rounded macOS Storage Bar
        let (bar_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
        let track_bg = if is_light_theme() {
            Color32::from_rgba_unmultiplied(18, 22, 34, 18)
        } else {
            glass(0.09)
        };
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(5), track_bg);
        let fill_w = (bar_rect.width() * frac).max(if mb > 0.01 { 8.0 } else { 0.0 });
        if fill_w > 0.5 {
            let fill_rect = Rect::from_min_size(bar_rect.min, vec2(fill_w, bar_rect.height()));
            ui.painter()
                .rect_filled(fill_rect, CornerRadius::same(5), accent);
        }

        card_divider(ui);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(s.cache_limit_title)
                    .font(semibold(13.0))
                    .color(ui_text_primary()),
            );
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for &limit in CACHE_LIMIT_PRESETS_MB {
                let lbl = if limit >= 1024 && limit.is_multiple_of(1024) {
                    format!("{} GB", limit / 1024)
                } else {
                    format!("{limit} MB")
                };
                if chip_toggle(ui, &lbl, config.audio_cache_limit_mb == limit, accent).clicked()
                    && config.audio_cache_limit_mb != limit
                {
                    config.audio_cache_limit_mb = limit;
                    action.config_changed = true;
                    action.cache_limit_changed = true;
                }
            }
        });

        card_divider(ui);

        ui.add(
            egui::Label::new(
                egui::RichText::new(cache_folder_label(lang, cache_path))
                    .font(regular(11.5))
                    .color(ui_text_muted()),
            )
            .wrap(),
        );
        ui.add_space(10.0);
        if pill_button(ui, s.clear_cache_btn, false, accent).clicked() {
            action.clear_cache = true;
        }
    });

    // ── Danger Zone: 1-Click Factory Reset / Delete All Data ─────────────────
    section_card(ui, s.danger_zone_title, s.danger_zone_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            if pill_button(ui, s.reset_data_btn, true, ERROR_RED).clicked() {
                action.open_reset_modal = true;
            }
        });
    });
}

fn framed_text_input(
    ui: &mut Ui,
    widget_id: &str,
    buf: &mut String,
    hint: &str,
    width: f32,
    accent: Color32,
) -> egui::Response {
    let (rect, click) = ui.allocate_exact_size(vec2(width.max(140.0), 34.0), Sense::click());
    let click = click.on_hover_cursor(CursorIcon::Text);
    let tid = Id::new(widget_id);
    let focused = ui.ctx().memory(|m| m.has_focus(tid));
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(8),
        glass(if focused { 0.11 } else { 0.065 }),
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(
            1.0_f32,
            if focused {
                with_alpha(accent, 0.72)
            } else {
                glass(0.10)
            },
        ),
        StrokeKind::Inside,
    );
    let inner = rect.shrink2(vec2(10.0, 5.0));
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(buf)
            .id(tid)
            .frame(false)
            .font(regular(13.0))
            .text_color(ui_text_primary())
            .hint_text(
                egui::RichText::new(hint)
                    .font(regular(13.0))
                    .color(ui_text_secondary()),
            ),
    );
    if click.clicked() {
        edit.request_focus();
    }
    edit
}

#[allow(clippy::too_many_arguments)]
fn render_discord_card(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    discord_id_input: &mut String,
    accent: Color32,
) {
    let s = tr(config.language);
    section_card(ui, s.discord_card_title, s.discord_card_sub, |ui| {
        if setting_toggle_row(
            ui,
            "settings_discord_rpc",
            s.discord_enable_title,
            s.discord_enable_sub,
            &mut config.enable_discord_rpc,
            accent,
        ) {
            action.features_changed = true;
            action.config_changed = true;
        }
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(s.discord_appid_label)
                .font(regular(12.0))
                .color(ui_text_muted()),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let max_box_w = ui.available_width().max(140.0);
            let box_w = (max_box_w - 196.0).clamp(150.0, 360.0).min(max_box_w);
            let edit = framed_text_input(
                ui,
                "discord_client_id_input",
                discord_id_input,
                DEFAULT_DISCORD_APP_ID,
                box_w,
                accent,
            );
            let submitted = pill_button(ui, s.discord_save_id_btn, true, accent).clicked()
                || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if submitted {
                action.save_discord_id = true;
            }
            if pill_button(ui, s.discord_reset_id_btn, false, accent).clicked() {
                action.reset_discord_id = true;
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_account_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    browser_tab: &mut LoginBrowserTab,
    show_token: &mut bool,
    user: Option<&User>,
    token_input: &mut String,
    auth_busy: bool,
    auth_error: Option<&str>,
    oauth_waiting_url: Option<&str>,
    oauth_waiting_host: Option<&str>,
    has_session_auth: bool,
    web_boost_input: &mut String,
    web_boost_busy: bool,
    web_boost_error: Option<&str>,
    discord_id_input: &mut String,
    accent: Color32,
    time: f64,
) {
    let lang = config.language;
    let s = tr(lang);

    render_account_login_card(
        ui,
        action,
        LoginViewProps {
            config,
            lang,
            browser_tab,
            show_token,
            user,
            token_input,
            auth_busy,
            auth_error,
            oauth_waiting_url,
            oauth_waiting_host,
            has_session_auth,
            web_boost_input,
            web_boost_busy,
            web_boost_error,
            accent,
            time,
        },
    );

    render_discord_card(ui, action, config, discord_id_input, accent);

    section_card(ui, s.tray_card_title, s.tray_card_sub, |ui| {
        if setting_toggle_row(
            ui,
            "close_to_tray",
            s.close_to_tray_title,
            s.close_to_tray_sub,
            &mut config.close_to_tray,
            accent,
        ) {
            action.config_changed = true;
        }
    });
}

fn about_kv_row(ui: &mut Ui, label: &str, value: &str, copyable: bool) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(semibold(12.5))
                .color(ui_text_primary()),
        );
        ui.add_space(12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(value)
                        .font(regular(12.0))
                        .color(ui_text_muted()),
                )
                .truncate()
                .sense(if copyable {
                    Sense::click()
                } else {
                    Sense::hover()
                }),
            );
            if copyable {
                resp = resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(value);
                if resp.clicked() {
                    clicked = true;
                }
            }
        });
    });
    clicked
}

#[allow(clippy::too_many_arguments)]
fn render_about_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    cfg_path: &str,
    data_dir: &str,
    cache_path: &str,
    crash_log_path: &str,
    storage_mode: crate::paths::StorageMode,
    available_update: Option<&UpdateInfo>,
    install_channel: InstallChannel,
    update_check_busy: bool,
    update_status_msg: Option<&str>,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);
    let mode_lbl = match storage_mode {
        crate::paths::StorageMode::Installed => s.storage_mode_setup,
        crate::paths::StorageMode::Portable => s.storage_mode_portable,
    };
    section_card(ui, "", "", |ui| {
        ui.horizontal(|ui| {
            let (mr, _) = ui.allocate_exact_size(vec2(52.0, 52.0), Sense::hover());
            ui.painter()
                .rect_filled(mr, CornerRadius::same(13), with_alpha(ACCENT, 0.16));
            paint_brand_mark(ui.painter(), mr.center(), 16.0, accent);
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(format!("MotlySCL v{}", env!("CARGO_PKG_VERSION")))
                        .font(bold(17.5))
                        .color(ui_text_primary()),
                );
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(s.about_desc)
                            .font(regular(12.5))
                            .color(ui_text_secondary()),
                    )
                    .wrap(),
                );
            });
        });

        card_divider(ui);
        about_kv_row(ui, "Engine", s.about_engine, false);
        card_divider(ui);
        about_kv_row(ui, s.storage_mode_label, mode_lbl, false);
        card_divider(ui);
        if about_kv_row(ui, s.storage_data_dir_label, data_dir, true) {
            action.copy_text = Some(data_dir.to_string());
        }
        card_divider(ui);
        if about_kv_row(ui, s.about_config_prefix.trim_end_matches(':'), cfg_path, true) {
            action.copy_text = Some(cfg_path.to_string());
        }
        card_divider(ui);
        if about_kv_row(ui, s.about_cache_prefix.trim_end_matches(':'), cache_path, true) {
            action.copy_text = Some(cache_path.to_string());
        }
        card_divider(ui);
        if about_kv_row(
            ui,
            s.about_crash_prefix.trim_end_matches(':'),
            crash_log_path,
            true,
        ) {
            action.copy_text = Some(crash_log_path.to_string());
        }
        card_divider(ui);
        about_kv_row(ui, "License", s.about_license, false);

        card_divider(ui);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let changelog_btn_lbl = match lang {
                Language::Vietnamese => "Có gì mới & Lịch sử",
                Language::German => "Neuigkeiten & Verlauf",
                Language::Russian => "Что нового и история",
                Language::Spanish => "Novedades e historial",
                Language::ChineseSimplified => "更新日志与版本对比",
                Language::English => "What's New & Changelog",
            };
            if pill_button(ui, changelog_btn_lbl, false, accent).clicked() {
                action.open_changelog = true;
            }
            if pill_button(ui, &format!("{} (?)", s.shortcuts_title), false, accent).clicked() {
                action.open_shortcuts = true;
            }
            if pill_button(ui, wrapped_export_btn_label(lang), true, accent).clicked() {
                action.export_wrapped = true;
            }
        });
    });

    section_card_with_footer(
        ui,
        s.update_card_title,
        "",
        &update_channel_hint(lang, install_channel),
        |ui| {
            if setting_toggle_row(
                ui,
                "check_updates_on_startup",
                s.update_startup_title,
                s.update_startup_sub,
                &mut config.check_updates_on_startup,
                accent,
            ) {
                action.config_changed = true;
            }
            card_divider(ui);
            let (cl_title, cl_sub) = match lang {
                Language::Vietnamese => (
                    "Tự hiện Có gì mới sau khi cập nhật",
                    "Hiển thị tóm tắt tính năng mới và so sánh bản cũ/mới 1 lần sau khi nâng cấp.",
                ),
                Language::German => (
                    "Neuigkeiten nach Updates automatisch zeigen",
                    "Zeigt nach einem Update einmalig neue Funktionen und Versionsvergleich.",
                ),
                Language::Russian => (
                    "Показывать «Что нового» после обновления",
                    "Один раз показывает новые функции и сравнение версий после обновления.",
                ),
                Language::Spanish => (
                    "Mostrar Novedades tras actualizar",
                    "Muestra un resumen de cambios y comparación de versiones una vez al actualizar.",
                ),
                Language::ChineseSimplified => (
                    "更新后自动显示更新日志",
                    "升级到新版本后首次打开时展示新功能与新旧版本对比。",
                ),
                Language::English => (
                    "Show What's New after updating",
                    "Displays a one-time summary of new features and old-vs-new version comparison after upgrades.",
                ),
            };
            if setting_toggle_row(
                ui,
                "show_changelog_on_update",
                cl_title,
                cl_sub,
                &mut config.show_changelog_on_update,
                accent,
            ) {
                action.config_changed = true;
            }
            card_divider(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                let btn_lbl = if update_check_busy {
                    s.update_checking_btn
                } else {
                    s.update_check_btn
                };
                if pill_button(ui, btn_lbl, false, accent).clicked() && !update_check_busy {
                    action.check_for_updates = true;
                }
                if let Some(upd) = available_update {
                    if pill_button(
                        ui,
                        &format!("{} ({})", s.update_now_btn, upd.tag),
                        true,
                        accent,
                    )
                    .clicked()
                    {
                        action.open_external_url = Some(upd.release_url.clone());
                    }
                    if pill_button(ui, "SHA256SUMS.txt", false, accent).clicked() {
                        action.open_external_url = Some(upd.sha256_sums_url.clone());
                    }
                    if let Some(cmd) = install_channel.package_manager_command() {
                        if pill_button(ui, cmd, false, accent).clicked() {
                            action.copy_text = Some(cmd.to_string());
                        }
                    }
                } else if let Some(msg) = update_status_msg {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(msg)
                            .font(regular(12.0))
                            .color(ui_text_secondary()),
                    );
                }
            });
        },
    );
}

/// Vertical macOS System Settings desktop-preview theme card (mini window mockup on top with
/// crisp 2px accent ring on selection + centered label cleanly underneath).
fn theme_swatch_card(
    ui: &mut Ui,
    preset: ThemePreset,
    selected: bool,
    width: f32,
    accent: Color32,
    lang: Language,
) -> bool {
    let preview_h = 74.0;
    let card_h = preview_h + 28.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, card_h), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12));

    let (bg_c, sb_c, card_c, dot_c, tag_lbl, is_glass) = match preset {
        ThemePreset::ApplePearlLight => (
            Color32::from_rgb(230, 233, 240),
            Color32::from_rgba_unmultiplied(255, 255, 255, 232),
            Color32::from_rgba_unmultiplied(255, 255, 255, 210),
            Color32::from_rgb(250, 45, 72),
            "GLSL",
            true,
        ),
        ThemePreset::AppleMusicDark => (
            Color32::from_rgb(18, 15, 24),
            Color32::from_rgba_unmultiplied(52, 42, 66, 210),
            Color32::from_rgba_unmultiplied(40, 34, 52, 200),
            Color32::from_rgb(250, 45, 72),
            "GLSL",
            true,
        ),
        ThemePreset::LiquidGlass => (
            Color32::from_rgb(13, 17, 32),
            Color32::from_rgba_unmultiplied(46, 56, 92, 205),
            Color32::from_rgba_unmultiplied(30, 38, 66, 195),
            ACCENT,
            "GLSL",
            true,
        ),
        ThemePreset::MidnightBlue => (
            Color32::from_rgb(9, 17, 38),
            Color32::from_rgba_unmultiplied(28, 48, 90, 205),
            Color32::from_rgba_unmultiplied(20, 36, 70, 200),
            Color32::from_rgb(56, 189, 248),
            "GLSL",
            true,
        ),
        ThemePreset::RosePine => (
            Color32::from_rgb(25, 23, 36),
            Color32::from_rgba_unmultiplied(54, 46, 76, 210),
            Color32::from_rgba_unmultiplied(38, 34, 56, 200),
            Color32::from_rgb(235, 111, 146),
            "GLSL",
            true,
        ),
        ThemePreset::DeezerDark => (
            Color32::from_rgb(14, 11, 20),
            Color32::from_rgb(30, 24, 42),
            Color32::from_rgb(24, 19, 34),
            Color32::from_rgb(162, 56, 255),
            "2D",
            false,
        ),
        ThemePreset::OledBlack => (
            Color32::BLACK,
            Color32::from_rgb(18, 18, 22),
            Color32::from_rgb(12, 12, 16),
            ACCENT,
            "OLED",
            false,
        ),
        ThemePreset::NordDark => (
            Color32::from_rgb(36, 41, 51),
            Color32::from_rgb(52, 60, 74),
            Color32::from_rgb(44, 51, 64),
            Color32::from_rgb(136, 192, 208),
            "2D",
            false,
        ),
        ThemePreset::FlatMinimal => (
            Color32::from_rgb(22, 24, 31),
            Color32::from_rgb(34, 38, 48),
            Color32::from_rgb(29, 32, 41),
            ACCENT,
            "2D",
            false,
        ),
    };

    let thumb = Rect::from_min_size(rect.min, vec2(width, preview_h));
    ui.painter().rect_filled(thumb, CornerRadius::same(11), bg_c);

    // Subtle ambient color glow inside the mini preview canvas
    let glow_c = pos2(thumb.right() - 26.0, thumb.top() + 20.0);
    ui.painter()
        .circle_filled(glow_c, 22.0, with_alpha(dot_c, if is_glass { 0.24 } else { 0.14 }));

    // Mini floating sidebar on the left
    let sb_w = (width * 0.22).clamp(22.0, 34.0);
    let mini_sb = Rect::from_min_size(
        pos2(thumb.left() + 6.0, thumb.top() + 6.0),
        vec2(sb_w, preview_h - 12.0),
    );
    ui.painter()
        .rect_filled(mini_sb, CornerRadius::same(5), sb_c);

    // Mini hero banner + 2 cover tiles + bottom floating player capsule
    let content_x = mini_sb.right() + 6.0;
    let content_w = (thumb.right() - content_x - 7.0).max(28.0);
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(content_x, thumb.top() + 8.0), vec2(content_w, 18.0)),
        CornerRadius::same(5),
        card_c,
    );
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(content_x + 4.0, thumb.top() + 14.0), vec2(14.0, 6.0)),
        CornerRadius::same(3),
        dot_c,
    );
    let tile_w = ((content_w - 6.0) * 0.5).max(10.0);
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(content_x, thumb.top() + 30.0), vec2(tile_w, 20.0)),
        CornerRadius::same(4),
        with_alpha(dot_c, 0.78),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(
            pos2(content_x + tile_w + 6.0, thumb.top() + 30.0),
            vec2(tile_w, 20.0),
        ),
        CornerRadius::same(4),
        card_c,
    );
    // Mini floating player pill at bottom
    ui.painter().rect_filled(
        Rect::from_min_size(
            pos2(content_x + 6.0, thumb.bottom() - 15.0),
            vec2((content_w - 12.0).max(18.0), 9.0),
        ),
        CornerRadius::same(4),
        sb_c,
    );

    // Tiny corner badge (`GLSL` / `OLED` / `2D`)
    let badge_fg = if preset == ThemePreset::ApplePearlLight {
        Color32::from_rgb(24, 28, 38)
    } else {
        Color32::from_rgba_unmultiplied(245, 247, 255, 225)
    };
    let badge_bg = if preset == ThemePreset::ApplePearlLight {
        Color32::from_rgba_unmultiplied(255, 255, 255, 210)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 120)
    };
    let tg = ui
        .painter()
        .layout_no_wrap(tag_lbl.to_string(), semibold(9.5), badge_fg);
    let tag_r = Rect::from_min_size(
        pos2(thumb.right() - tg.size().x - 14.0, thumb.top() + 6.0),
        vec2(tg.size().x + 8.0, 14.0),
    );
    ui.painter().rect_filled(tag_r, CornerRadius::same(5), badge_bg);
    ui.painter()
        .galley(tag_r.center() - tg.size() * 0.5, tg, badge_fg);

    // Apple macOS selection ring (2px accent outline when selected, 1px hairline otherwise)
    let border = if selected {
        accent
    } else if is_light_theme() {
        Color32::from_rgba_unmultiplied(18, 22, 34, (32.0 + 34.0 * h) as u8)
    } else {
        glass(0.14 + 0.14 * h)
    };
    ui.painter().rect_stroke(
        thumb,
        CornerRadius::same(11),
        Stroke::new(if selected { 2.2_f32 } else { 1.0_f32 }, border),
        StrokeKind::Inside,
    );

    // Centered Theme name below the thumbnail (elided cleanly so long names never overflow)
    let label_fg = if selected {
        ui_text_primary()
    } else {
        lerp_color(ui_text_secondary(), ui_text_primary(), h)
    };
    let name_font = if selected {
        semibold(12.0)
    } else {
        regular(12.0)
    };
    let max_lbl_w = (rect.width() - 6.0).max(40.0);
    let measured_w = ui
        .painter()
        .layout_no_wrap(preset.label(lang).to_string(), name_font.clone(), label_fg)
        .size()
        .x
        .min(max_lbl_w);
    let lx = (rect.center().x - measured_w * 0.5).max(rect.left() + 3.0);
    crate::ui::widgets::text_elided(
        ui,
        pos2(lx, thumb.bottom() + 7.0),
        preset.label(lang),
        name_font,
        label_fg,
        max_lbl_w,
    );

    resp.clicked()
}
