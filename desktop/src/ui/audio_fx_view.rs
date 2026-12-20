// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Clean, modular UI cards for **Punchy Bass Boost** and **Space Reverb** inside
//! Settings -> Equalizer / Audio Effects.
//!
//! Keeps default controls uncluttered (presets + essential sliders) while tucking deep
//! DSP controls behind a collapsed-by-default `Advanced` disclosure row.

use std::ops::RangeInclusive;

use egui::{vec2, Color32, Id, Ui};

use crate::audio::bass_boost::{BassBoostPreset, BASS_FREQ_MAX_HZ, BASS_FREQ_MIN_HZ};
use crate::audio::space_reverb::SpaceReverbPreset;
use crate::config::AppConfig;
use crate::i18n::{bass_preset_label, reverb_preset_label, tr, Strings};
use crate::ui::settings_view::{section_card, setting_toggle_row, SettingsAction};
use crate::ui::theme::{regular, semibold, ui_text_muted, ui_text_primary, ui_text_secondary};
use crate::ui::widgets::{card_divider, chip_toggle};

#[derive(Clone, Copy)]
enum SliderUnit {
    Percent,
    PercentNonZero,
    Hz,
    HzDec2,
    KHz,
    Secs,
    Ms,
    Mult,
}

impl SliderUnit {
    fn format(self, v: f32) -> String {
        match self {
            Self::Percent | Self::PercentNonZero => format!("{:.0}%", v * 100.0),
            Self::Hz => format!("{v:.0} Hz"),
            Self::HzDec2 => format!("{v:.2} Hz"),
            Self::KHz => format!("{:.1} kHz", v / 1000.0),
            Self::Secs => format!("{v:.1} s"),
            Self::Ms => format!("{v:.0} ms"),
            Self::Mult => format!("{v:.2}×"),
        }
    }

    fn is_highlighted(self, active: bool, v: f32) -> bool {
        if !active {
            return false;
        }
        match self {
            Self::PercentNonZero => v > 0.005,
            _ => true,
        }
    }
}

struct FxSlider<'a> {
    label: &'static str,
    value: &'a mut f32,
    range: RangeInclusive<f32>,
    step: f64,
    unit: SliderUnit,
}

/// Shared slider row keeping settings UI concise, borrow-safe, and free of repetition.
fn render_fx_sliders<'a>(
    ui: &mut Ui,
    sliders: impl IntoIterator<Item = FxSlider<'a>>,
    active: bool,
    accent: Color32,
    live: &mut bool,
    commit: &mut bool,
) {
    for spec in sliders {
        let val_snapshot = *spec.value;
        let value_text = spec.unit.format(val_snapshot);
        let highlighted = spec.unit.is_highlighted(active, val_snapshot);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(spec.label)
                    .font(regular(12.5))
                    .color(ui_text_primary()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(value_text)
                        .font(semibold(12.0))
                        .color(if highlighted {
                            accent
                        } else {
                            ui_text_secondary()
                        }),
                );
            });
        });
        ui.style_mut().spacing.slider_width = (ui.available_width() - 8.0).max(160.0);
        let resp = ui.add(
            egui::Slider::new(spec.value, spec.range)
                .step_by(spec.step)
                .show_value(false),
        );
        if resp.changed() {
            *live = true;
        }
        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
            *commit = true;
        }
        ui.add_space(4.0);
    }
}

fn slider<'a>(
    label: &'static str,
    value: &'a mut f32,
    range: RangeInclusive<f32>,
    step: f64,
    unit: SliderUnit,
) -> FxSlider<'a> {
    FxSlider {
        label,
        value,
        range,
        step,
        unit,
    }
}

fn collapsible_advanced_toggle(
    ui: &mut Ui,
    state_key: &str,
    s: &Strings,
    accent: Color32,
) -> bool {
    let id = Id::new(state_key);
    let mut open = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(id))
        .unwrap_or(false);
    let lbl = if open {
        s.fx_advanced_open
    } else {
        s.fx_advanced_closed
    };
    if chip_toggle(ui, lbl, open, accent).clicked() {
        open = !open;
        ui.ctx().data_mut(|d| d.insert_temp(id, open));
    }
    open
}

pub fn render_bass_boost_card(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);
    section_card(ui, s.fx_bass_title, s.fx_bass_sub, |ui| {
        if setting_toggle_row(
            ui,
            "fx_bass_enabled",
            s.fx_bass_enable,
            "",
            &mut config.bass_boost.enabled,
            accent,
        ) {
            if config.bass_boost.enabled && !config.bass_boost.is_effectively_active() {
                config.bass_boost = BassBoostPreset::Punchy.default_config();
            }
            action.bass_boost_changed = true;
            action.config_changed = true;
        }

        ui.add_space(10.0);
        let cur_preset = config.bass_boost.matching_preset();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for preset in BassBoostPreset::ALL {
                let selected = cur_preset == Some(preset);
                if chip_toggle(ui, bass_preset_label(lang, preset), selected, accent).clicked() {
                    config.bass_boost = preset.default_config();
                    action.bass_boost_changed = true;
                    action.config_changed = true;
                }
            }
        });

        ui.add_space(10.0);
        let active = config.bass_boost.enabled;
        let mut live = false;
        let mut commit = false;

        let bb = &mut config.bass_boost;
        let intensity_before = bb.intensity;
        render_fx_sliders(
            ui,
            [
                slider(
                    s.fx_bass_intensity,
                    &mut bb.intensity,
                    0.0..=1.0,
                    0.01,
                    SliderUnit::PercentNonZero,
                ),
                slider(
                    s.fx_bass_punch,
                    &mut bb.punch,
                    0.0..=1.0,
                    0.01,
                    SliderUnit::PercentNonZero,
                ),
            ],
            active,
            accent,
            &mut live,
            &mut commit,
        );

        ui.add_space(4.0);
        if collapsible_advanced_toggle(ui, "motly_fx_bass_adv", s, accent) {
            ui.add_space(8.0);
            render_fx_sliders(
                ui,
                [
                    slider(
                        s.fx_bass_freq,
                        &mut bb.freq_hz,
                        BASS_FREQ_MIN_HZ..=BASS_FREQ_MAX_HZ,
                        1.0,
                        SliderUnit::Hz,
                    ),
                    slider(
                        s.fx_bass_warmth,
                        &mut bb.warmth,
                        0.0..=1.0,
                        0.01,
                        SliderUnit::PercentNonZero,
                    ),
                    slider(
                        s.fx_bass_mono,
                        &mut bb.mono_bass,
                        0.0..=1.0,
                        0.01,
                        SliderUnit::PercentNonZero,
                    ),
                ],
                active,
                accent,
                &mut live,
                &mut commit,
            );
        }

        if live {
            if !bb.enabled && bb.intensity > 0.01 && bb.intensity != intensity_before {
                bb.enabled = true;
            }
            action.bass_boost_changed = true;
        }
        if commit {
            action.config_changed = true;
        }
    });
}

pub fn render_space_reverb_card(
    ui: &mut Ui,
    action: &mut SettingsAction,
    config: &mut AppConfig,
    accent: Color32,
) {
    let lang = config.language;
    let s = tr(lang);
    section_card(ui, s.fx_reverb_title, s.fx_reverb_sub, |ui| {
        if setting_toggle_row(
            ui,
            "fx_reverb_enabled",
            s.fx_reverb_enable,
            "",
            &mut config.space_reverb.enabled,
            accent,
        ) {
            if config.space_reverb.enabled && !config.space_reverb.is_effectively_active() {
                config.space_reverb = SpaceReverbPreset::Room.default_config();
            } else if !config.space_reverb.enabled {
                config.space_reverb.freeze = false;
            }
            action.space_reverb_changed = true;
            action.config_changed = true;
        }

        ui.add_space(10.0);
        let cur_preset = config.space_reverb.matching_preset();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for preset in SpaceReverbPreset::ALL {
                let selected = cur_preset == Some(preset);
                if chip_toggle(ui, reverb_preset_label(lang, preset), selected, accent).clicked() {
                    let keep_freeze =
                        preset != SpaceReverbPreset::Off && config.space_reverb.freeze;
                    config.space_reverb = preset.default_config();
                    config.space_reverb.freeze = keep_freeze;
                    action.space_reverb_changed = true;
                    action.config_changed = true;
                }
            }
            let can_freeze = config.space_reverb.is_effectively_active();
            ui.add_enabled_ui(can_freeze, |ui| {
                if chip_toggle(ui, s.fx_reverb_freeze, config.space_reverb.freeze, accent).clicked()
                {
                    config.space_reverb.freeze = !config.space_reverb.freeze;
                    action.space_reverb_changed = true;
                }
            });
        });

        ui.add_space(10.0);
        let active = config.space_reverb.enabled;
        let mut live = false;
        let mut commit = false;

        let rv = &mut config.space_reverb;
        let mix_before = rv.mix;
        render_fx_sliders(
            ui,
            [
                slider(
                    s.fx_reverb_mix,
                    &mut rv.mix,
                    0.0..=1.0,
                    0.01,
                    SliderUnit::PercentNonZero,
                ),
                slider(
                    s.fx_reverb_decay,
                    &mut rv.decay_secs,
                    0.2..=20.0,
                    0.1,
                    SliderUnit::Secs,
                ),
                slider(
                    s.fx_reverb_size,
                    &mut rv.size,
                    0.4..=2.0,
                    0.02,
                    SliderUnit::Percent,
                ),
                slider(
                    s.fx_reverb_duck,
                    &mut rv.duck,
                    0.0..=1.0,
                    0.01,
                    SliderUnit::PercentNonZero,
                ),
            ],
            active,
            accent,
            &mut live,
            &mut commit,
        );

        ui.add_space(4.0);
        if collapsible_advanced_toggle(ui, "motly_fx_reverb_adv", s, accent) {
            card_divider(ui);
            render_fx_sliders(
                ui,
                [
                    slider(
                        s.fx_reverb_predelay,
                        &mut rv.pre_delay_ms,
                        0.0..=250.0,
                        1.0,
                        SliderUnit::Ms,
                    ),
                    slider(
                        s.fx_reverb_er,
                        &mut rv.er_level,
                        0.0..=1.0,
                        0.01,
                        SliderUnit::Percent,
                    ),
                    slider(
                        s.fx_reverb_diffusion,
                        &mut rv.diffusion,
                        0.0..=1.0,
                        0.01,
                        SliderUnit::Percent,
                    ),
                    slider(
                        s.fx_reverb_bass_decay,
                        &mut rv.bass_decay,
                        0.2..=2.0,
                        0.05,
                        SliderUnit::Mult,
                    ),
                    slider(
                        s.fx_reverb_treble_decay,
                        &mut rv.treble_decay,
                        0.2..=2.0,
                        0.05,
                        SliderUnit::Mult,
                    ),
                    slider(
                        s.fx_reverb_low_cut,
                        &mut rv.low_cut_hz,
                        20.0..=500.0,
                        5.0,
                        SliderUnit::Hz,
                    ),
                    slider(
                        s.fx_reverb_high_cut,
                        &mut rv.high_cut_hz,
                        1_500.0..=18_000.0,
                        100.0,
                        SliderUnit::KHz,
                    ),
                    slider(
                        s.fx_reverb_mod_rate,
                        &mut rv.mod_rate_hz,
                        0.05..=2.0,
                        0.05,
                        SliderUnit::HzDec2,
                    ),
                    slider(
                        s.fx_reverb_mod_depth,
                        &mut rv.mod_depth,
                        0.0..=1.0,
                        0.01,
                        SliderUnit::Percent,
                    ),
                    slider(
                        s.fx_reverb_width,
                        &mut rv.stereo_width,
                        0.0..=1.5,
                        0.02,
                        SliderUnit::Percent,
                    ),
                ],
                active,
                accent,
                &mut live,
                &mut commit,
            );
        }

        if live {
            if !rv.enabled && rv.mix > 0.01 && rv.mix != mix_before {
                rv.enabled = true;
            }
            if !rv.is_effectively_active() {
                rv.freeze = false;
            }
            action.space_reverb_changed = true;
        }
        if commit {
            action.config_changed = true;
        }

        if !rv.enabled {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(s.fx_reverb_off_hint)
                    .font(regular(11.0))
                    .color(ui_text_muted()),
            );
        }
    });
}
