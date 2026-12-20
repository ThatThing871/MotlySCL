// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Apple System Settings-style Performance & Resource Manager:
//! - 3 1-click Profiles (Ultra-Lite, Balanced, Full Liquid Glass) with realistic RAM targets.
//! - Clear color-coded RAM/CPU impact badges on EVERY single toggle so users know at a glance
//!   which switches genuinely reduce memory (-10~40 MB) vs. CPU-only DSP vs. minimal (<0.5 MB).
//! - Every toggle takes effect immediately, releases buffers, and persists cleanly.

use egui::{vec2, Color32, CornerRadius, CursorIcon, Sense, Stroke, StrokeKind, Ui};

use crate::config::{AppConfig, ArtworkMode};
use crate::i18n::{perf_custom_status_label, tr, Language};
use crate::ui::icons::{paint_lucide, LUCIDE_CHECK};
use crate::ui::settings_view::{
    impact_badge_pill, render_gpu_fallback_hint, section_card, section_card_with_footer,
    setting_toggle_row_badged, SettingsAction,
};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, is_light_theme, regular, semibold, ui_text_muted,
    ui_text_primary, ui_text_secondary, with_alpha, AMBER_PREVIEW, GREEN_GO,
};
use crate::ui::widgets::{card_divider, chip_toggle};

const SKY_CPU: Color32 = Color32::from_rgb(56, 189, 248);

#[derive(Clone, Copy)]
enum ImpactTier {
    HighRam,
    MediumGpuRam,
    CpuOnly,
    Minimal,
}

impl ImpactTier {
    fn color(self) -> Color32 {
        match self {
            Self::HighRam => GREEN_GO,
            Self::MediumGpuRam => AMBER_PREVIEW,
            Self::CpuOnly => SKY_CPU,
            Self::Minimal => ui_text_muted(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn badged_feature_switch_row(
    ui: &mut Ui,
    action: &mut SettingsAction,
    id_salt: &str,
    title: &str,
    subtitle: &str,
    impact_label: &str,
    tier: ImpactTier,
    value: &mut bool,
    accent: Color32,
) {
    if setting_toggle_row_badged(
        ui,
        id_salt,
        title,
        subtitle,
        Some((impact_label, tier.color())),
        value,
        accent,
    ) {
        action.features_changed = true;
        action.trim_ram_now = !*value;
        action.config_changed = true;
    }
}

fn apply_balanced_profile(config: &mut AppConfig) {
    config.restore_all_features();
    config.artwork_mode = ArtworkMode::NowPlayingOnly;
    config.enable_backdrop_effects = false;
    config.enable_liquid_glass_shader = false;
    config.enable_cjk_fonts = false;
    config.enable_following_feed = false;
    config.enable_wifi_cast = false;
    config.enable_discord_rpc = false;
}

fn is_balanced_profile(config: &AppConfig) -> bool {
    config.artwork_mode == ArtworkMode::NowPlayingOnly
        && !config.enable_backdrop_effects
        && !config.enable_liquid_glass_shader
        && !config.enable_cjk_fonts
        && !config.enable_following_feed
        && !config.enable_wifi_cast
        && !config.enable_discord_rpc
        && config.enable_eq
        && config.enable_bass_boost
        && config.enable_space_reverb
        && config.enable_transitions
        && config.enable_lyrics
        && config.enable_discover
}

pub fn render_performance_tab(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);

    // ── Card 1: 3 Quick Profiles + Quiet Honest Tray Footer ──────────────────
    let disabled_cnt = config.disabled_feature_count();
    let status_summary = if config.is_ultra_lite() {
        s.perf_status_lite.to_string()
    } else if is_balanced_profile(config) {
        match lang {
            Language::Vietnamese => "Đang dùng: Cân bằng (~25–38 MB RAM)",
            Language::German => "Aktiv: Ausgewogen (~25–38 MB RAM)",
            Language::Russian => "Активно: Сбалансированный (~25–38 МБ ОЗУ)",
            Language::Spanish => "Activo: Equilibrado (~25–38 MB RAM)",
            Language::ChineseSimplified => "当前：均衡模式（约 25–38 MB 内存）",
            Language::English => "Active: Balanced (~25–38 MB RAM)",
        }
        .to_string()
    } else if disabled_cnt == 0 {
        s.perf_status_full.to_string()
    } else {
        perf_custom_status_label(lang, disabled_cnt)
    };
    let tray_note = match lang {
        Language::Vietnamese => {
            "Thu nhỏ xuống khay hệ thống (Tray) luôn tự xả tài nguyên đồ họa về ~2–8 MB RAM ở mọi chế độ."
        }
        Language::German => {
            "Im System-Tray werden Grafikressourcen in jedem Modus automatisch auf ~2–8 MB RAM freigegeben."
        }
        Language::Russian => {
            "При сворачивании в трей графические ресурсы автоматически освобождаются до ~2–8 МБ ОЗУ в любом режиме."
        }
        Language::Spanish => {
            "En la bandeja del sistema los recursos gráficos se liberan automáticamente a ~2–8 MB RAM en cualquier modo."
        }
        Language::ChineseSimplified => {
            "无论哪种模式，最小化到托盘都会自动释放图形资源至约 2–8 MB 内存。"
        }
        Language::English => {
            "Minimizing to System Tray automatically frees graphics resources down to ~2–8 MB RAM in every mode."
        }
    };
    let profile_footer = format!("{status_summary} · {tray_note}");

    section_card_with_footer(ui, s.perf_mode_title, s.perf_mode_sub, &profile_footer, |ui| {
        let gap = 10.0;
        let avail = ui.available_width().max(260.0);
        let cols: usize = if avail >= 520.0 { 3 } else { 1 };
        let card_w = ((avail - gap * (cols.saturating_sub(1)) as f32) / cols as f32).max(160.0);

        let profiles = [
            (
                "prof_lite",
                match lang {
                    Language::Vietnamese => "Siêu nhẹ",
                    Language::ChineseSimplified => "超轻量模式",
                    _ => "Ultra-Lite",
                },
                "~15–25 MB",
                match lang {
                    Language::Vietnamese => "Tắt ảnh bìa, kính lỏng & module phụ.",
                    Language::ChineseSimplified => "关闭封面、液态玻璃与附加模块。",
                    _ => "Disables artwork, glass & add-ons.",
                },
                s.perf_enable_ultra_lite,
                GREEN_GO,
                config.is_ultra_lite(),
                0u8,
            ),
            (
                "prof_balanced",
                match lang {
                    Language::Vietnamese => "Cân bằng",
                    Language::German => "Ausgewogen",
                    Language::Russian => "Сбалансированный",
                    Language::Spanish => "Equilibrado",
                    Language::ChineseSimplified => "均衡模式",
                    Language::English => "Balanced",
                },
                "~25–38 MB",
                match lang {
                    Language::Vietnamese => "Giữ ảnh bài đang phát, EQ & Lyrics.",
                    Language::ChineseSimplified => "保留当前封面、EQ 与歌词。",
                    _ => "Now Playing cover, EQ & Lyrics.",
                },
                "",
                SKY_CPU,
                is_balanced_profile(config),
                1u8,
            ),
            (
                "prof_full",
                match lang {
                    Language::Vietnamese => "Liquid Glass",
                    Language::ChineseSimplified => "完整液态玻璃",
                    _ => "Full Liquid Glass",
                },
                "~45–65 MB",
                match lang {
                    Language::Vietnamese => "Kính lỏng GLSL, nền động & đủ tính năng.",
                    Language::ChineseSimplified => "启用完整 GLSL 液态玻璃与全部功能。",
                    _ => "Real Liquid Glass GLSL & all features.",
                },
                s.perf_restore_defaults,
                accent,
                disabled_cnt == 0,
                2u8,
            ),
        ];

        // Compute uniform card height from measured wrapped descriptions so text NEVER overflows
        // the bottom border on any language or narrow split-view width.
        let desc_wrap_w = (card_w - 24.0).max(100.0);
        let max_desc_h = profiles
            .iter()
            .map(|(_, _, _, desc, _, _, _, _)| {
                ui.painter()
                    .layout(
                        (*desc).to_string(),
                        regular(11.0),
                        ui_text_secondary(),
                        desc_wrap_w,
                    )
                    .size()
                    .y
            })
            .fold(0.0_f32, f32::max);
        let card_h = (66.0 + max_desc_h).max(104.0);

        let mut picked = None;
        if cols == 3 {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (id_s, title, ram_lbl, desc, tip, col, active, idx) in profiles {
                    if profile_preset_card(
                        ui, id_s, title, ram_lbl, desc, tip, col, active, card_w, card_h,
                    ) {
                        picked = Some(idx);
                    }
                }
            });
        } else {
            for (id_s, title, ram_lbl, desc, tip, col, active, idx) in profiles {
                if profile_preset_card(
                    ui, id_s, title, ram_lbl, desc, tip, col, active, card_w, card_h,
                ) {
                    picked = Some(idx);
                }
                ui.add_space(8.0);
            }
        }

        if let Some(idx) = picked {
            match idx {
                0 => {
                    config.apply_ultra_lite();
                    action.features_changed = true;
                    action.trim_ram_now = true;
                    action.ultra_lite_toast = true;
                    action.config_changed = true;
                }
                1 => {
                    apply_balanced_profile(config);
                    action.features_changed = true;
                    action.trim_ram_now = true;
                    action.config_changed = true;
                }
                _ => {
                    config.restore_all_features();
                    action.features_changed = true;
                    action.features_restored_toast = true;
                    action.config_changed = true;
                }
            }
        }
    });

    // ── Card 2: Graphics, Artwork & Fonts (Highest Real RAM/VRAM Impact) ─────
    section_card(ui, s.perf_visual_card_title, s.perf_visual_card_sub, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(7.0, 4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(s.perf_artwork_title)
                        .font(semibold(13.0))
                        .color(ui_text_primary()),
                )
                .wrap(),
            );
            impact_badge_pill(ui, "-8~35 MB RAM", GREEN_GO);
        });
        ui.add_space(3.0);
        let art_extra = match lang {
            Language::Vietnamese => "Chỉ bài đang phát: -8~25 MB · Tắt ảnh: -15~35 MB.",
            Language::ChineseSimplified => "仅当前封面：-8~25 MB · 关闭：-15~35 MB。",
            _ => "Now Playing Only: -8~25 MB · Off: -15~35 MB.",
        };
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("{} {art_extra}", s.perf_artwork_sub))
                    .font(regular(11.5))
                    .color(ui_text_secondary()),
            )
            .wrap(),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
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

        badged_feature_switch_row(
            ui,
            action,
            "perf_cjk_fonts",
            s.perf_cjk_title,
            s.perf_cjk_sub,
            "-15~40 MB RAM",
            ImpactTier::HighRam,
            &mut config.enable_cjk_fonts,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_liquid_glass_shader",
            s.perf_liquid_glass_title,
            s.perf_liquid_glass_sub,
            "-2.6 MB VRAM",
            ImpactTier::MediumGpuRam,
            &mut config.enable_liquid_glass_shader,
            accent,
        );
        render_gpu_fallback_hint(ui, s.perf_liquid_glass_unsupported);

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_backdrop_effects",
            s.perf_backdrop_title,
            s.perf_backdrop_sub,
            "-1~3 MB + GPU",
            ImpactTier::MediumGpuRam,
            &mut config.enable_backdrop_effects,
            accent,
        );
    });

    // ── Card 3: Audio Processing Modules (Primarily Audio CPU, ~0 MB RAM) ────
    let audio_footer = match lang {
        Language::Vietnamese => {
            "EQ, Tốc độ/Cao độ và Chuẩn hóa âm lượng chủ yếu giảm CPU xử lý âm thanh (~0 MB RAM)."
        }
        Language::ChineseSimplified => "EQ、变速/变调和音量标准化主要降低音频 CPU 占用（约 0 MB 内存）。",
        _ => "EQ, Speed/Pitch, and Normalization primarily reduce audio DSP CPU load (~0 MB RAM).",
    };
    section_card_with_footer(
        ui,
        s.perf_audio_card_title,
        s.perf_audio_card_sub,
        audio_footer,
        |ui| {
            badged_feature_switch_row(
                ui,
                action,
                "perf_transitions",
                s.perf_transitions_title,
                s.perf_transitions_sub,
                "-2~6 MB",
                ImpactTier::MediumGpuRam,
                &mut config.enable_transitions,
                accent,
            );

            card_divider(ui);

            badged_feature_switch_row(
                ui,
                action,
                "perf_eq",
                s.perf_eq_title,
                s.perf_eq_sub,
                "CPU · ~0 MB",
                ImpactTier::CpuOnly,
                &mut config.enable_eq,
                accent,
            );

            card_divider(ui);

            badged_feature_switch_row(
                ui,
                action,
                "perf_bass_boost",
                s.perf_bass_boost_title,
                s.perf_bass_boost_sub,
                "CPU · 0 B",
                ImpactTier::CpuOnly,
                &mut config.enable_bass_boost,
                accent,
            );

            card_divider(ui);

            badged_feature_switch_row(
                ui,
                action,
                "perf_space_reverb",
                s.perf_space_reverb_title,
                s.perf_space_reverb_sub,
                "~0.4 MB / 0 B",
                ImpactTier::Minimal,
                &mut config.enable_space_reverb,
                accent,
            );

            card_divider(ui);

            badged_feature_switch_row(
                ui,
                action,
                "perf_speed_pitch",
                s.perf_speed_pitch_title,
                s.perf_speed_pitch_sub,
                "CPU · ~0 MB",
                ImpactTier::CpuOnly,
                &mut config.enable_speed_pitch,
                accent,
            );

            card_divider(ui);

            badged_feature_switch_row(
                ui,
                action,
                "perf_normalization",
                s.perf_norm_title,
                s.perf_norm_sub,
                "~0 MB RAM",
                ImpactTier::Minimal,
                &mut config.enable_normalization,
                accent,
            );
        },
    );

    // ── Card 4: Network & Background Modules (Light RAM Savings) ─────────────
    section_card(ui, s.perf_modules_card_title, s.perf_modules_card_sub, |ui| {
        badged_feature_switch_row(
            ui,
            action,
            "perf_discover",
            s.perf_discover_title,
            s.perf_discover_sub,
            "-3~10 MB",
            ImpactTier::MediumGpuRam,
            &mut config.enable_discover,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_following_feed",
            s.perf_following_title,
            s.perf_following_sub,
            "-3~8 MB",
            ImpactTier::MediumGpuRam,
            &mut config.enable_following_feed,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_wifi_cast",
            s.perf_wifi_cast_title,
            s.perf_wifi_cast_sub,
            "-1~2 MB · LAN",
            ImpactTier::MediumGpuRam,
            &mut config.enable_wifi_cast,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_discord_rpc",
            s.perf_discord_title,
            s.perf_discord_sub,
            "-1~2 MB · IPC",
            ImpactTier::MediumGpuRam,
            &mut config.enable_discord_rpc,
            accent,
        );
    });

    // ── Card 5: UI Cleanup Toggles (Negligible RAM Impact) ───────────────────
    let ui_only_title = match lang {
        Language::Vietnamese => "Tối giản giao diện (Ít tác dụng giảm RAM)",
        Language::ChineseSimplified => "界面精简选项（几乎不省内存）",
        _ => "Interface Cleanup (Minimal RAM Impact)",
    };
    let ui_only_footer = match lang {
        Language::Vietnamese => {
            "Các mục trong nhóm này gần như không tốn thêm RAM (< 0.5 MB) — tắt chủ yếu để giao diện gọn hơn, không có nhiều tác dụng giảm RAM."
        }
        Language::ChineseSimplified => {
            "本组选项几乎不额外占用内存（< 0.5 MB），关闭主要用于精简界面按钮。"
        }
        _ => {
            "Items in this group use negligible RAM (< 0.5 MB) — turning them off mainly declutters the interface."
        }
    };
    let ui_cleanup_tag = match lang {
        Language::Vietnamese => "< 0.1 MB · gọn UI",
        Language::ChineseSimplified => "< 0.1 MB · 精简界面",
        _ => "< 0.1 MB · UI only",
    };
    section_card_with_footer(ui, ui_only_title, "", ui_only_footer, |ui| {
        badged_feature_switch_row(
            ui,
            action,
            "perf_lyrics",
            s.perf_lyrics_title,
            s.perf_lyrics_sub,
            "< 0.5 MB",
            ImpactTier::Minimal,
            &mut config.enable_lyrics,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_radio",
            s.perf_radio_title,
            s.perf_radio_sub,
            "< 0.5 MB",
            ImpactTier::Minimal,
            &mut config.enable_radio,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_playlist_import",
            s.perf_import_title,
            s.perf_import_sub,
            ui_cleanup_tag,
            ImpactTier::Minimal,
            &mut config.enable_playlist_import,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_playback_progress",
            s.perf_progress_title,
            s.perf_progress_sub,
            "< 0.2 MB",
            ImpactTier::Minimal,
            &mut config.enable_playback_progress,
            accent,
        );

        card_divider(ui);

        badged_feature_switch_row(
            ui,
            action,
            "perf_bookmarks",
            s.perf_bookmarks_title,
            s.perf_bookmarks_sub,
            ui_cleanup_tag,
            ImpactTier::Minimal,
            &mut config.enable_bookmarks,
            accent,
        );

        card_divider(ui);

        let perf_mini_title = crate::i18n::keys(s.perf_miniplayer_title);
        let perf_mini_sub = crate::i18n::keys(s.perf_miniplayer_sub);
        badged_feature_switch_row(
            ui,
            action,
            "perf_miniplayer",
            &perf_mini_title,
            &perf_mini_sub,
            ui_cleanup_tag,
            ImpactTier::Minimal,
            &mut config.enable_miniplayer,
            accent,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn profile_preset_card(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    ram_badge: &str,
    desc: &str,
    tooltip: &str,
    tint: Color32,
    active: bool,
    width: f32,
    card_h: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, card_h), Sense::click());
    let mut resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    let h = ease_out_cubic(anim_bool(
        ui.ctx(),
        egui::Id::new(("motly_perf_prof", id_salt)),
        resp.hovered(),
        0.14,
    ));
    let a = ease_out_cubic(anim_bool(
        ui.ctx(),
        egui::Id::new(("motly_perf_prof_act", id_salt)),
        active,
        0.18,
    ));

    let light_ui = is_light_theme();
    let base_fill = if light_ui {
        Color32::from_rgba_unmultiplied(255, 255, 255, (150.0 + 55.0 * h) as u8)
    } else {
        glass(0.05 + 0.05 * h)
    };
    let active_fill = with_alpha(tint, if light_ui { 0.13 } else { 0.18 });
    let fill = crate::ui::theme::lerp_color(base_fill, active_fill, a);

    let base_border = if light_ui {
        Color32::from_rgba_unmultiplied(18, 22, 34, (22.0 + 20.0 * h) as u8)
    } else {
        glass(0.11 + 0.08 * h)
    };
    let border = crate::ui::theme::lerp_color(base_border, with_alpha(tint, 0.78), a);
    ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(14),
        Stroke::new(1.0_f32 + 0.5_f32 * a, border),
        StrokeKind::Inside,
    );

    let inner = rect.shrink2(vec2(12.0, 10.0));
    let mut inner_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    inner_ui.set_clip_rect(inner);
    inner_ui.horizontal(|ui| {
        let g = ui
            .painter()
            .layout_no_wrap(ram_badge.to_string(), bold(10.5), tint);
        let (br, _) = ui.allocate_exact_size(vec2(g.size().x + 12.0, 18.0), Sense::hover());
        ui.painter()
            .rect_filled(br, CornerRadius::same(9), with_alpha(tint, 0.15));
        ui.painter().galley(br.center() - g.size() * 0.5, g, tint);
        if active {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (cr, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                ui.painter().circle_filled(cr.center(), 8.5, tint);
                paint_lucide(
                    ui.ctx(),
                    ui.painter(),
                    LUCIDE_CHECK,
                    cr.center(),
                    10.0,
                    Color32::WHITE,
                );
            });
        }
    });
    inner_ui.add_space(5.0);
    inner_ui.label(
        egui::RichText::new(title)
            .font(semibold(13.5))
            .color(ui_text_primary()),
    );
    inner_ui.add_space(2.0);
    inner_ui.add(
        egui::Label::new(
            egui::RichText::new(desc)
                .font(regular(11.0))
                .color(ui_text_secondary()),
        )
        .wrap(),
    );

    resp.clicked()
}
