// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Modular Performance & Feature Toggles Settings tab:
//! - Preserves ALL 16 features enabled by default (`Full Experience`).
//! - Gives low-RAM / battery-conscious users a 1-click **Ultra-Lite Mode** or 16 granular
//!   per-feature switches organized across Graphics/Fonts, Audio Processing, and Optional Modules.
//! - Toggling any switch takes effect immediately ("tắt là tắt, không chạy ngầm"),
//!   cancels background tasks, releases RAM/GPU buffers, and persists across restarts.

use egui::{pos2, vec2, Color32, CornerRadius, Sense, Ui};

use crate::config::{AppConfig, ArtworkMode};
use crate::i18n::{perf_custom_status_label, tr};
use crate::ui::settings_view::{section_card, setting_toggle_row, SettingsAction};
use crate::ui::theme::{regular, semibold, with_alpha, GREEN_GO, TEXT_PRIMARY, TEXT_SECONDARY};
use crate::ui::widgets::{card_divider, chip_toggle, pill_button};

fn feature_switch_row(
    ui: &mut Ui,
    action: &mut SettingsAction,
    id_salt: &str,
    title: &str,
    subtitle: &str,
    value: &mut bool,
    accent: Color32,
) {
    if setting_toggle_row(ui, id_salt, title, subtitle, value, accent) {
        action.features_changed = true;
        action.trim_ram_now = !*value;
        action.config_changed = true;
    }
}

pub fn render_performance_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    // ── Card 1: 1-Click Ultra-Lite Profile & Status ──────────────────────────
    section_card(ui, s.perf_mode_title, s.perf_mode_sub, |ui| {
        let disabled_cnt = config.disabled_feature_count();
        let (status_text, status_col) = if config.is_ultra_lite() {
            (s.perf_status_lite.to_string(), accent)
        } else if disabled_cnt == 0 {
            (s.perf_status_full.to_string(), GREEN_GO)
        } else {
            (perf_custom_status_label(lang, disabled_cnt), accent)
        };

        let g = ui
            .painter()
            .layout_no_wrap(status_text, semibold(11.5), status_col);
        let bw = g.size().x + 20.0;
        let (badge_rect, _) = ui.allocate_exact_size(vec2(bw, 24.0), Sense::hover());
        ui.painter().rect_filled(
            badge_rect,
            CornerRadius::same(12),
            with_alpha(status_col, 0.16),
        );
        ui.painter().galley(
            pos2(badge_rect.left() + 10.0, badge_rect.center().y - g.size().y * 0.5),
            g,
            status_col,
        );

        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            if pill_button(ui, s.perf_enable_ultra_lite, !config.is_ultra_lite(), accent)
                .clicked()
            {
                config.apply_ultra_lite();
                action.features_changed = true;
                action.trim_ram_now = true;
                action.ultra_lite_toast = true;
                action.config_changed = true;
            }
            if disabled_cnt > 0
                && pill_button(ui, s.perf_restore_defaults, false, accent).clicked()
            {
                config.restore_all_features();
                action.features_changed = true;
                action.features_restored_toast = true;
                action.config_changed = true;
            }
        });
    });

    // ── Card 2: Graphics, Artwork & Font Memory ──────────────────────────────
    section_card(ui, s.perf_visual_card_title, s.perf_visual_card_sub, |ui| {
        feature_switch_row(
            ui,
            action,
            "perf_backdrop_effects",
            s.perf_backdrop_title,
            s.perf_backdrop_sub,
            &mut config.enable_backdrop_effects,
            accent,
        );

        card_divider(ui);

        ui.label(
            egui::RichText::new(s.perf_artwork_title)
                .font(semibold(13.5))
                .color(TEXT_PRIMARY),
        );
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(s.perf_artwork_sub)
                    .font(regular(12.0))
                    .color(TEXT_SECONDARY),
            )
            .wrap(),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            for mode in ArtworkMode::ALL {
                if chip_toggle(ui, mode.label(lang), config.artwork_mode == mode, accent).clicked()
                    && config.artwork_mode != mode
                {
                    config.artwork_mode = mode;
                    action.features_changed = true;
                    action.trim_ram_now = mode != ArtworkMode::Full;
                    action.config_changed = true;
                }
            }
        });

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_cjk_fonts",
            s.perf_cjk_title,
            s.perf_cjk_sub,
            &mut config.enable_cjk_fonts,
            accent,
        );
    });

    // ── Card 3: Audio Processing Modules (Fully Independent) ─────────────────
    section_card(ui, s.perf_audio_card_title, s.perf_audio_card_sub, |ui| {
        feature_switch_row(
            ui,
            action,
            "perf_eq",
            s.perf_eq_title,
            s.perf_eq_sub,
            &mut config.enable_eq,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_speed_pitch",
            s.perf_speed_pitch_title,
            s.perf_speed_pitch_sub,
            &mut config.enable_speed_pitch,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_transitions",
            s.perf_transitions_title,
            s.perf_transitions_sub,
            &mut config.enable_transitions,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_normalization",
            s.perf_norm_title,
            s.perf_norm_sub,
            &mut config.enable_normalization,
            accent,
        );
    });

    // ── Card 4: Optional App Modules (Hide UI, Stop Tasks & Free Buffers) ────
    section_card(ui, s.perf_modules_card_title, s.perf_modules_card_sub, |ui| {
        feature_switch_row(
            ui,
            action,
            "perf_discover",
            s.perf_discover_title,
            s.perf_discover_sub,
            &mut config.enable_discover,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_following_feed",
            s.perf_following_title,
            s.perf_following_sub,
            &mut config.enable_following_feed,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_radio",
            s.perf_radio_title,
            s.perf_radio_sub,
            &mut config.enable_radio,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_playback_progress",
            s.perf_progress_title,
            s.perf_progress_sub,
            &mut config.enable_playback_progress,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_bookmarks",
            s.perf_bookmarks_title,
            s.perf_bookmarks_sub,
            &mut config.enable_bookmarks,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_lyrics",
            s.perf_lyrics_title,
            s.perf_lyrics_sub,
            &mut config.enable_lyrics,
            accent,
        );

        card_divider(ui);

        let perf_mini_title = crate::i18n::keys(s.perf_miniplayer_title);
        let perf_mini_sub = crate::i18n::keys(s.perf_miniplayer_sub);
        feature_switch_row(
            ui,
            action,
            "perf_miniplayer",
            &perf_mini_title,
            &perf_mini_sub,
            &mut config.enable_miniplayer,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_playlist_import",
            s.perf_import_title,
            s.perf_import_sub,
            &mut config.enable_playlist_import,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_wifi_cast",
            s.perf_wifi_cast_title,
            s.perf_wifi_cast_sub,
            &mut config.enable_wifi_cast,
            accent,
        );

        card_divider(ui);

        feature_switch_row(
            ui,
            action,
            "perf_discord_rpc",
            s.perf_discord_title,
            s.perf_discord_sub,
            &mut config.enable_discord_rpc,
            accent,
        );
    });
}
