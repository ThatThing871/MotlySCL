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
use crate::ui::icons::{paint_brand_mark, paint_lucide, LUCIDE_REFRESH, LUCIDE_SPEAKER};
use crate::ui::login_view::{render_account_login_card, LoginViewProps};
use crate::ui::performance_view::render_performance_tab;
use crate::ui::theme::{
    bold, glass, regular, semibold, with_alpha, ACCENT, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::ui::widgets::{
    card_divider, chip_toggle, liquid_glass_card_frame, pill_button, toggle_switch,
};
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
    pub cfg_path: &'a str,
    pub cache_path: &'a str,
    pub crash_log_path: &'a str,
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
    pub export_wrapped: bool,
    pub check_for_updates: bool,
    pub view_my_profile: Option<u64>,
    pub features_changed: bool,
    pub trim_ram_now: bool,
    pub ultra_lite_toast: bool,
    pub features_restored_toast: bool,
    pub save_discord_id: bool,
    pub reset_discord_id: bool,
}

pub fn render_settings_view(ui: &mut Ui, props: SettingsViewProps<'_>) -> SettingsAction {
    let mut action = SettingsAction::default();
    let lang = props.config.language;
    let s = tr(lang);

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(s.settings_title)
                .font(bold(24.0))
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt("settings_lang_quick")
                .selected_text(
                    egui::RichText::new(props.config.language.native_name())
                        .font(semibold(12.5))
                        .color(TEXT_PRIMARY),
                )
                .width(126.0)
                .show_ui(ui, |ui| {
                    for option in Language::ALL {
                        if ui
                            .selectable_label(props.config.language == option, option.native_name())
                            .clicked()
                            && props.config.language != option
                        {
                            props.config.language = option;
                            action.config_changed = true;
                            action.language_changed = true;
                        }
                    }
                });
        });
    });
    ui.add_space(12.0);

    if *props.active_tab == SettingsTab::Equalizer && !props.config.enable_eq {
        *props.active_tab = SettingsTab::Audio;
    }

    // ── Section Tabs ─────────────────────────────────────────────────────────
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        let mut tabs = Vec::with_capacity(7);
        tabs.push((SettingsTab::Audio, s.tab_audio));
        if props.config.enable_eq {
            tabs.push((SettingsTab::Equalizer, s.tab_equalizer));
        }
        tabs.push((SettingsTab::Appearance, s.tab_appearance));
        tabs.push((SettingsTab::Performance, s.tab_performance));
        tabs.push((SettingsTab::Storage, s.tab_storage));
        tabs.push((SettingsTab::Account, s.tab_account));
        tabs.push((SettingsTab::About, s.tab_about));
        for (tab, label) in tabs {
            if chip_toggle(ui, label, *props.active_tab == tab, props.accent).clicked() {
                *props.active_tab = tab;
                if tab == SettingsTab::Audio {
                    action.refresh_devices = true;
                } else if tab == SettingsTab::Storage {
                    action.refresh_cache_stats = true;
                }
            }
        }
    });

    ui.add_space(14.0);

    ScrollArea::vertical()
        .id_salt(("motly_settings_scroll", *props.active_tab as u8))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let max_w = ui.available_width().min(780.0);
            ui.set_max_width(max_w);

            match *props.active_tab {
                SettingsTab::Audio => render_audio_tab(
                    ui,
                    &mut action,
                    props.config,
                    props.output_devices,
                    props.accent,
                ),
                SettingsTab::Equalizer => {
                    if props.config.enable_eq {
                        render_equalizer_tab(
                            ui,
                            &mut action,
                            props.config,
                            props.eq_preset_name,
                            props.accent,
                        )
                    }
                }
                SettingsTab::Appearance => {
                    render_appearance_tab(ui, &mut action, props.config, props.accent)
                }
                SettingsTab::Performance => {
                    render_performance_tab(ui, &mut action, props.config, props.accent)
                }
                SettingsTab::Storage => render_storage_tab(
                    ui,
                    &mut action,
                    props.config,
                    props.cache_bytes,
                    props.cache_tracks,
                    props.cache_path,
                    props.accent,
                ),
                SettingsTab::Account => render_account_tab(
                    ui,
                    &mut action,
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
                    &mut action,
                    props.config,
                    props.cfg_path,
                    props.cache_path,
                    props.crash_log_path,
                    props.available_update,
                    props.install_channel,
                    props.update_check_busy,
                    props.update_status_msg,
                    props.accent,
                ),
            }
            ui.add_space(28.0);
        });

    action
}

pub fn section_card(ui: &mut Ui, title: &str, subtitle: &str, add_contents: impl FnOnce(&mut Ui)) {
    liquid_glass_card_frame(ui, 16, 0.14, None, 18, |ui| {
        ui.set_width(ui.available_width());
        if !title.is_empty() {
            ui.label(
                egui::RichText::new(title)
                    .font(semibold(15.5))
                    .color(TEXT_PRIMARY),
            );
            if !subtitle.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(subtitle)
                            .font(regular(12.5))
                            .color(TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            }
            ui.add_space(12.0);
        }
        add_contents(ui);
    });
    ui.add_space(14.0);
}

pub fn setting_toggle_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    subtitle: &str,
    value: &mut bool,
    accent: Color32,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let text_w = (ui.available_width() - 62.0).max(120.0);
        ui.vertical(|ui| {
            ui.set_max_width(text_w);
            ui.set_min_width(text_w.min(ui.available_width()));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(title)
                        .font(semibold(13.5))
                        .color(TEXT_PRIMARY),
                )
                .wrap(),
            );
            if !subtitle.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(subtitle)
                            .font(regular(12.0))
                            .color(TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            }
        });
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
                .width((ui.available_width() - 48.0).clamp(200.0, 420.0))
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
                TEXT_PRIMARY,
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
                    TEXT_MUTED,
                );
                ui.label(
                    egui::RichText::new(s.default_endpoint_note)
                        .font(regular(12.0))
                        .color(TEXT_MUTED),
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
                        .color(TEXT_PRIMARY),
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
                        .color(TEXT_PRIMARY),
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
                        .color(TEXT_SECONDARY),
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
                        .color(TEXT_PRIMARY),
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
    section_card(ui, s.eq_title, s.eq_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 6.0);
            ui.label(
                egui::RichText::new(s.eq_enable)
                    .font(semibold(13.5))
                    .color(TEXT_PRIMARY),
            );
            if toggle_switch(ui, "eq_enabled", &mut config.eq_enabled, accent) {
                action.eq_changed = true;
                action.config_changed = true;
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(s.eq_anti_clip)
                    .font(regular(13.0))
                    .color(TEXT_SECONDARY),
            );
            if toggle_switch(ui, "eq_noclip", &mut config.eq_no_clip, accent) {
                action.eq_changed = true;
                action.config_changed = true;
            }
        });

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
                    .color(TEXT_SECONDARY),
            );
            if config.custom_eq_presets.is_empty() {
                ui.label(
                    egui::RichText::new(s.eq_preset_name_ph)
                        .font(regular(12.0))
                        .color(TEXT_MUTED),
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
                    .text_color(TEXT_PRIMARY)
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
                                    .color(TEXT_MUTED),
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
            TEXT_MUTED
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
                    TEXT_MUTED
                };
                let fill_rect = Rect::from_min_max(
                    pos2(rail.left(), knob_y.min(mid_y)),
                    pos2(rail.right(), knob_y.max(mid_y)),
                );
                ui.painter()
                    .rect_filled(fill_rect, CornerRadius::same(2), active_fill);
                ui.painter().circle_filled(
                    pos2(col_x, knob_y),
                    if resp.hovered() || resp.dragged() {
                        7.0
                    } else {
                        5.5
                    },
                    if config.eq_enabled {
                        Color32::WHITE
                    } else {
                        TEXT_SECONDARY
                    },
                );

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
                        TEXT_PRIMARY
                    } else {
                        TEXT_MUTED
                    },
                );
                ui.painter().text(
                    pos2(col_x, sliders_rect.bottom() - 8.0),
                    Align2::CENTER_CENTER,
                    BAND_LABELS[i],
                    semibold(11.0),
                    TEXT_SECONDARY,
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

fn render_appearance_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    section_card(ui, s.lang_card_title, s.lang_card_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for option in Language::ALL {
                if chip_toggle(ui, option.native_name(), config.language == option, accent)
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

    let (theme_title, theme_sub) = match lang {
        Language::Vietnamese => (
            "Giao diện & Chủ đề (Theme)",
            "Chọn phong cách màu sắc & bố cục (bao gồm chế độ OLED Đen tuyệt đối)",
        ),
        Language::German => (
            "Design & Farbschema",
            "Wähle Oberflächenstil und Farbschema einschließlich OLED Tiefschwarz",
        ),
        Language::Russian => (
            "Тема и оформление",
            "Выберите стиль панелей и цветовую тему, включая OLED Чёрный",
        ),
        Language::Spanish => (
            "Tema y estilo de diseño",
            "Elige el estilo de paneles y colores, incluido OLED Negro puro",
        ),
        Language::ChineseSimplified => {
            ("主题与界面风格", "选择面板材质与配色主题（包含 OLED 纯黑）")
        }
        Language::English => (
            "Theme & Layout Style",
            "Choose panel surface style and color theme including OLED Pitch Black",
        ),
    };
    section_card(ui, theme_title, theme_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for preset in ThemePreset::ALL {
                if chip_toggle(
                    ui,
                    preset.label(lang),
                    config.theme_preset == preset,
                    accent,
                )
                .clicked()
                {
                    config.theme_preset = preset;
                    if preset == ThemePreset::OledBlack {
                        config.backdrop_style = BackdropStyle::Oled;
                    }
                    action.config_changed = true;
                }
            }
        });
    });

    section_card(ui, s.backdrop_title, s.backdrop_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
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
            ui.add_space(10.0);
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
                        .font(regular(12.0))
                        .color(with_alpha(accent, 0.92)),
                )
                .wrap(),
            );
        }

        ui.add_space(14.0);
        ui.label(
            egui::RichText::new(brightness_label(
                lang,
                (config.bg_brightness * 100.0).round() as i32,
            ))
            .font(semibold(13.0))
            .color(TEXT_PRIMARY),
        );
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

    section_card(ui, s.accent_title, s.accent_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for mode in AccentMode::ALL {
                let swatch_col = mode
                    .fixed_rgb()
                    .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                    .unwrap_or(accent);
                if chip_toggle(ui, mode.label(lang), config.accent_mode == mode, swatch_col)
                    .clicked()
                {
                    config.accent_mode = mode;
                    action.config_changed = true;
                }
            }
        });
    });

    section_card(ui, s.density_title, s.density_sub, |ui| {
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

fn render_storage_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    cache_bytes: u64,
    cache_tracks: usize,
    cache_path: &str,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);
    let mb = cache_bytes as f64 / (1024.0 * 1024.0);
    section_card(ui, s.cache_title, s.cache_sub, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(cache_used_label(lang, mb, cache_tracks))
                        .font(semibold(15.0))
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    egui::RichText::new(cache_folder_label(lang, cache_path))
                        .font(regular(12.0))
                        .color(TEXT_MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_button(ui, s.clear_cache_btn, false, accent).clicked() {
                    action.clear_cache = true;
                }
            });
        });

        ui.add_space(14.0);
        ui.label(
            egui::RichText::new(s.cache_limit_title)
                .font(semibold(13.0))
                .color(TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for &limit in CACHE_LIMIT_PRESETS_MB {
                let lbl = if limit >= 1024 && limit % 1024 == 0 {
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
            .text_color(TEXT_PRIMARY)
            .hint_text(
                egui::RichText::new(hint)
                    .font(regular(13.0))
                    .color(TEXT_SECONDARY),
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
                .color(TEXT_MUTED),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let box_w = (ui.available_width() - 180.0).max(160.0);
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

#[allow(clippy::too_many_arguments)]
fn render_about_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    cfg_path: &str,
    cache_path: &str,
    crash_log_path: &str,
    available_update: Option<&UpdateInfo>,
    install_channel: InstallChannel,
    update_check_busy: bool,
    update_status_msg: Option<&str>,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);
    section_card(ui, "", "", |ui| {
        ui.horizontal(|ui| {
            let (mr, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
            ui.painter()
                .rect_filled(mr, CornerRadius::same(12), with_alpha(ACCENT, 0.14));
            paint_brand_mark(ui.painter(), mr.center(), 15.0, accent);
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(format!("MotlySCL v{}", env!("CARGO_PKG_VERSION")))
                        .font(bold(18.0))
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    egui::RichText::new(s.about_desc)
                        .font(regular(13.0))
                        .color(TEXT_SECONDARY),
                );
            });
        });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(s.about_engine)
                .font(regular(12.5))
                .color(TEXT_SECONDARY),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("{} {cfg_path}", s.about_config_prefix))
                .font(regular(12.0))
                .color(TEXT_MUTED),
        );
        ui.label(
            egui::RichText::new(format!("{} {cache_path}", s.about_cache_prefix))
                .font(regular(12.0))
                .color(TEXT_MUTED),
        );
        ui.label(
            egui::RichText::new(format!("{}   {crash_log_path}", s.about_crash_prefix))
                .font(regular(12.0))
                .color(TEXT_MUTED),
        );
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(s.about_license)
                .font(regular(12.0))
                .color(TEXT_MUTED),
        );
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            if pill_button(ui, &format!("{} (?)", s.shortcuts_title), false, accent).clicked() {
                action.open_shortcuts = true;
            }
            if pill_button(ui, wrapped_export_btn_label(lang), true, accent).clicked() {
                action.export_wrapped = true;
            }
        });
    });

    section_card(ui, s.update_card_title, "", |ui| {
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
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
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
                        .font(regular(12.5))
                        .color(TEXT_SECONDARY),
                );
            }
        });
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(update_channel_hint(lang, install_channel))
                .font(regular(11.5))
                .color(TEXT_MUTED),
        );
    });
}
