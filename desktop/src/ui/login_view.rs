// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Account & Sign-In UI card extracted for modularity:
//! - Tab 1: 1-Click Browser OAuth (All Browsers via `motlysuana.org` or self-hosted `motly-auth-api`)
//! - Tab 2: Manual Token (F12 DevTools `oauth_token` / Cookie / cURL / JSON Smart Paste)

use egui::{vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Sense, Stroke, StrokeKind, Ui};

use crate::api::MOTLY_AUTH_API_HOST;
use crate::config::AppConfig;
use crate::i18n::{tr, Language};
use crate::models::{LoginBrowserTab, User};
use crate::ui::display_text::display_text;
use crate::ui::settings_view::{section_card, SettingsAction};
use crate::ui::theme::{
    bold, glass, lerp_color, regular, semibold, with_alpha, ERROR_RED, GREEN_GO, ui_text_muted,
    ui_text_primary, ui_text_secondary,
};
use crate::ui::widgets::{chip_toggle, paint_spinner, pill_button};

pub struct LoginViewProps<'a> {
    pub config: &'a AppConfig,
    pub lang: Language,
    pub browser_tab: &'a mut LoginBrowserTab,
    pub show_token: &'a mut bool,
    pub user: Option<&'a User>,
    pub token_input: &'a mut String,
    pub auth_busy: bool,
    pub auth_error: Option<&'a str>,
    pub oauth_waiting_url: Option<&'a str>,
    pub oauth_waiting_host: Option<&'a str>,
    pub has_session_auth: bool,
    pub web_boost_input: &'a mut String,
    pub web_boost_busy: bool,
    pub web_boost_error: Option<&'a str>,
    pub accent: Color32,
    pub time: f64,
}

fn inset_sub_frame(ui: &mut Ui, margin: i8, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(glass(0.045))
        .stroke(Stroke::new(1.0_f32, glass(0.09)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(margin))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

pub fn render_account_login_card(
    ui: &mut Ui,
    action: &mut SettingsAction,
    mut props: LoginViewProps<'_>,
) {
    let s = tr(props.lang);

    section_card(ui, s.account_card_title, s.account_card_sub, |ui| {
        if let Some(u) = props.user {
            render_signed_in_profile(ui, action, &mut props, u);
        } else {
            render_signed_out_browser_tabs(ui, action, props);
        }
    });
}

fn render_signed_in_profile(
    ui: &mut Ui,
    action: &mut SettingsAction,
    props: &mut LoginViewProps<'_>,
    u: &User,
) {
    let s = tr(props.lang);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let (av, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
        ui.painter().circle_filled(
            av.center(),
            22.0,
            lerp_color(props.accent, Color32::BLACK, 0.35),
        );
        let init = u
            .username
            .chars()
            .next()
            .unwrap_or('S')
            .to_uppercase()
            .to_string();
        ui.painter().text(
            av.center(),
            Align2::CENTER_CENTER,
            init,
            bold(18.0),
            Color32::WHITE,
        );
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(display_text(&u.username))
                    .font(semibold(15.5))
                    .color(ui_text_primary()),
            );
            let plan = u.subscription_plan.as_deref().unwrap_or(if u.is_go_plus {
                "SoundCloud Go+"
            } else {
                s.standard_account
            });
            let has_web_boost = props.has_session_auth && props.config.web_discover_token.is_some();
            let base_mode_tag = if props.config.oauth_token.is_some() {
                s.mode_direct_api
            } else if props.has_session_auth {
                if props.config.oauth_api_host.as_deref().is_none()
                    || props.config.oauth_api_host.as_deref() == Some(MOTLY_AUTH_API_HOST)
                {
                    s.mode_motly_oauth
                } else {
                    s.mode_custom_oauth
                }
            } else {
                s.mode_signed_in
            };
            let mode_line = if has_web_boost {
                format!("{plan}  ·  {base_mode_tag}  +  {}", s.web_boost_title)
            } else {
                format!("{plan}  ·  {base_mode_tag}")
            };
            ui.label(
                egui::RichText::new(mode_line)
                    .font(regular(12.5))
                    .color(if u.is_go_plus || has_web_boost {
                        GREEN_GO
                    } else {
                        ui_text_secondary()
                    }),
            );
        });
    });
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if pill_button(ui, s.view_profile_btn, false, props.accent).clicked() {
            action.view_my_profile = Some(u.id);
        }
        if pill_button(ui, s.sync_library_btn, true, props.accent).clicked() {
            action.refresh_library = true;
        }
        if pill_button(ui, s.sign_out_btn, false, props.accent).clicked() {
            action.logout = true;
        }
    });

    if props.has_session_auth {
        ui.add_space(12.0);
        render_web_discover_boost_section(ui, action, props);
    }
}

fn render_web_discover_boost_section(
    ui: &mut Ui,
    action: &mut SettingsAction,
    props: &mut LoginViewProps<'_>,
) {
    let s = tr(props.lang);
    let connected = props.config.web_discover_token.is_some();
    inset_sub_frame(ui, 12, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            ui.label(
                egui::RichText::new(s.web_boost_title)
                    .font(semibold(13.5))
                    .color(ui_text_primary()),
            );
            if connected {
                ui.label(
                    egui::RichText::new(format!("● {}", s.web_boost_active_badge))
                        .font(semibold(12.0))
                        .color(GREEN_GO),
                );
            }
        });
        ui.add_space(3.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(s.web_boost_sub)
                    .font(regular(12.0))
                    .color(ui_text_secondary()),
            )
            .wrap(),
        );
        ui.add_space(8.0);
        if connected {
            if pill_button(ui, s.web_boost_disconnect_btn, false, props.accent).clicked() {
                action.disconnect_web_discover_token = true;
            }
        } else {
            let submit_lbl = if props.web_boost_busy {
                s.verifying_btn
            } else {
                s.web_boost_connect_btn
            };
            if render_token_input_row(
                ui,
                "motly_web_boost_input",
                props.web_boost_input,
                props.show_token,
                props.web_boost_busy,
                submit_lbl,
                s,
                props.accent,
            ) {
                action.connect_web_discover_token = Some(props.web_boost_input.clone());
            }
            if props.web_boost_busy {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let (sr, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    paint_spinner(ui.painter(), sr.center(), 6.0, props.time, props.accent);
                    ui.label(
                        egui::RichText::new(s.verifying_btn)
                            .font(regular(12.0))
                            .color(ui_text_secondary()),
                    );
                });
            } else if let Some(err) = props.web_boost_error {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(err)
                            .font(regular(12.0))
                            .color(ERROR_RED),
                    )
                    .wrap(),
                );
            }
        }
    });
}

fn render_signed_out_browser_tabs(
    ui: &mut Ui,
    action: &mut SettingsAction,
    mut props: LoginViewProps<'_>,
) {
    let s = tr(props.lang);

    // ── Sign-In Method Selector Chips ─────────────────────────────────────────
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let tabs = [
            (LoginBrowserTab::ChromiumAndAll, s.browser_tab_chromium),
            (LoginBrowserTab::ManualToken, s.browser_tab_manual),
        ];
        for (tab, label) in tabs {
            if chip_toggle(ui, label, *props.browser_tab == tab, props.accent).clicked() {
                *props.browser_tab = tab;
            }
        }
    });

    ui.add_space(12.0);

    // ── Focused Guidance Panel for Selected Sign-In Method ───────────────────
    inset_sub_frame(ui, 14, |ui| match *props.browser_tab {
        LoginBrowserTab::ChromiumAndAll => {
            render_chromium_tab(ui, action, &props);
        }
        LoginBrowserTab::ManualToken => {
            render_manual_tab(ui, action, &mut props);
        }
    });

    if let Some(err) = props.auth_error {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(err)
                .font(regular(12.5))
                .color(ERROR_RED),
        );
    }
}

fn render_chromium_tab(ui: &mut Ui, action: &mut SettingsAction, props: &LoginViewProps<'_>) {
    let s = tr(props.lang);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        ui.label(
            egui::RichText::new(s.chromium_heading)
                .font(semibold(13.5))
                .color(ui_text_primary()),
        );
        let badge_galley =
            ui.painter()
                .layout_no_wrap(s.recommended_badge.to_string(), bold(9.5), GREEN_GO);
        let badge_sz = badge_galley.size() + vec2(14.0, 6.0);
        let (br, _) = ui.allocate_exact_size(badge_sz, Sense::hover());
        ui.painter()
            .rect_filled(br, CornerRadius::same(7), with_alpha(GREEN_GO, 0.16));
        ui.painter().rect_stroke(
            br,
            CornerRadius::same(7),
            Stroke::new(1.0_f32, with_alpha(GREEN_GO, 0.38)),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            br.center() - badge_galley.size() * 0.5,
            badge_galley,
            GREEN_GO,
        );
    });

    ui.add_space(6.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(s.chromium_desc)
                .font(regular(12.5))
                .color(ui_text_secondary()),
        )
        .wrap(),
    );
    ui.add_space(12.0);

    if let Some(auth_url) = props.oauth_waiting_url {
        let is_primary_host = props.oauth_waiting_host == Some(MOTLY_AUTH_API_HOST);
        let server_badge = if is_primary_host {
            s.server_motly_badge
        } else {
            s.server_custom_badge
        };

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let (sr, _) = ui.allocate_exact_size(egui::Vec2::splat(24.0), Sense::hover());
            paint_spinner(ui.painter(), sr.center(), 9.0, props.time, props.accent);
            ui.label(
                egui::RichText::new(s.waiting_browser_allow)
                    .font(semibold(13.0))
                    .color(ui_text_primary()),
            );
            let sg = ui.painter().layout_no_wrap(
                server_badge.to_string(),
                semibold(11.0),
                if is_primary_host {
                    GREEN_GO
                } else {
                    ui_text_secondary()
                },
            );
            let ssz = sg.size() + vec2(12.0, 6.0);
            let (srect, _) = ui.allocate_exact_size(ssz, Sense::hover());
            ui.painter().rect_filled(
                srect,
                CornerRadius::same(7),
                if is_primary_host {
                    with_alpha(GREEN_GO, 0.14)
                } else {
                    glass(0.08)
                },
            );
            ui.painter().galley(
                srect.center() - sg.size() * 0.5,
                sg,
                if is_primary_host {
                    GREEN_GO
                } else {
                    ui_text_secondary()
                },
            );
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            if pill_button(ui, s.open_link_btn, true, props.accent).clicked() {
                action.open_external_url = Some(auth_url.to_string());
            }
            if pill_button(ui, s.copy_link_btn, false, props.accent).clicked() {
                action.copy_text = Some(auth_url.to_string());
            }
            if pill_button(ui, s.cancel_btn, false, props.accent).clicked() {
                action.cancel_browser_oauth = true;
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let primary_lbl = if props.auth_busy {
                s.connecting_btn
            } else {
                s.signin_browser_allow_btn
            };
            if pill_button(ui, primary_lbl, true, props.accent).clicked() && !props.auth_busy {
                action.start_browser_oauth = true;
            }
        });
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(s.gateway_hint)
                    .font(regular(11.5))
                    .color(ui_text_muted()),
            )
            .wrap(),
        );
    }
}

fn render_manual_tab(ui: &mut Ui, action: &mut SettingsAction, props: &mut LoginViewProps<'_>) {
    let s = tr(props.lang);

    ui.label(
        egui::RichText::new(s.manual_heading)
            .font(semibold(13.5))
            .color(ui_text_primary()),
    );
    ui.add_space(6.0);
    for step in [s.manual_step1, s.manual_step2, s.manual_step3] {
        ui.add(
            egui::Label::new(
                egui::RichText::new(step)
                    .font(regular(12.0))
                    .color(ui_text_secondary()),
            )
            .wrap(),
        );
        ui.add_space(2.0);
    }

    ui.add_space(8.0);
    let submit_lbl = if props.auth_busy {
        s.verifying_btn
    } else {
        s.signin_btn
    };
    if render_token_input_row(
        ui,
        "motly_oauth_input",
        props.token_input,
        props.show_token,
        props.auth_busy,
        submit_lbl,
        s,
        props.accent,
    ) {
        action.sign_in_token = Some(props.token_input.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn render_token_input_row(
    ui: &mut Ui,
    id_key: &str,
    input: &mut String,
    show_token: &mut bool,
    busy: bool,
    submit_label: &str,
    s: &crate::i18n::Strings,
    accent: Color32,
) -> bool {
    let mut submitted = false;
    ui.horizontal(|ui| {
        let has_text = !input.is_empty();
        let reserve = if has_text { 228.0 } else { 164.0 };
        let box_w = (ui.available_width() - reserve).max(160.0);
        let (tr_rect, tclick) = ui.allocate_exact_size(vec2(box_w, 34.0), Sense::click());
        let tclick = tclick.on_hover_cursor(CursorIcon::Text);
        let tid = Id::new(id_key);
        let t_foc = ui.ctx().memory(|m| m.has_focus(tid));
        ui.painter().rect_filled(
            tr_rect,
            CornerRadius::same(8),
            glass(if t_foc { 0.11 } else { 0.065 }),
        );
        ui.painter().rect_stroke(
            tr_rect,
            CornerRadius::same(8),
            Stroke::new(
                1.0_f32,
                if t_foc {
                    with_alpha(accent, 0.72)
                } else {
                    glass(0.10)
                },
            ),
            StrokeKind::Inside,
        );
        let t_inner = tr_rect.shrink2(vec2(10.0, 5.0));
        let edit = ui.put(
            t_inner,
            egui::TextEdit::singleline(input)
                .id(tid)
                .frame(false)
                .password(!*show_token)
                .font(regular(13.0))
                .text_color(ui_text_primary())
                .hint_text(
                    egui::RichText::new("oauth_token=...")
                        .font(regular(13.0))
                        .color(ui_text_secondary()),
                ),
        );
        if tclick.clicked() {
            edit.request_focus();
        }

        let vis_lbl = if *show_token {
            s.hide_token_btn
        } else {
            s.show_token_btn
        };
        if pill_button(ui, vis_lbl, false, accent).clicked() {
            *show_token = !*show_token;
        }
        if has_text && pill_button(ui, s.clear_input_btn, false, accent).clicked() {
            input.clear();
        }
        let submit = pill_button(ui, submit_label, true, accent).clicked()
            || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if submit && !busy && !input.trim().is_empty() {
            submitted = true;
        }
    });
    submitted
}
