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
use crate::ui::settings_view::SettingsAction;
use crate::ui::theme::{
    bold, glass, lerp_color, regular, semibold, with_alpha, ERROR_RED, GREEN_GO, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::ui::widgets::{chip_toggle, liquid_glass_card_frame, paint_spinner, pill_button};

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
    pub accent: Color32,
    pub time: f64,
}

pub fn render_account_login_card(
    ui: &mut Ui,
    action: &mut SettingsAction,
    props: LoginViewProps<'_>,
) {
    let s = tr(props.lang);

    liquid_glass_card_frame(ui, 16, 0.14, None, 18, |ui| {
        ui.label(
            egui::RichText::new(s.account_card_title)
                .font(semibold(15.0))
                .color(TEXT_PRIMARY),
        );
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(s.account_card_sub)
                .font(regular(12.5))
                .color(TEXT_SECONDARY),
        );
        ui.add_space(12.0);

        if let Some(u) = props.user {
            render_signed_in_profile(ui, action, &props, u);
        } else {
            render_signed_out_browser_tabs(ui, action, props);
        }
    });
    ui.add_space(14.0);
}

fn render_signed_in_profile(
    ui: &mut Ui,
    action: &mut SettingsAction,
    props: &LoginViewProps<'_>,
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
                    .color(TEXT_PRIMARY),
            );
            let plan = u.subscription_plan.as_deref().unwrap_or(if u.is_go_plus {
                "SoundCloud Go+"
            } else {
                s.standard_account
            });
            let mode_tag = if props.config.oauth_token.is_some() {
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
            ui.label(
                egui::RichText::new(format!("{plan}  ·  {mode_tag}"))
                    .font(regular(12.5))
                    .color(if u.is_go_plus {
                        GREEN_GO
                    } else {
                        TEXT_SECONDARY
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

    // ── Focused Frosted Guidance Card for Selected Sign-In Method ─────────────
    liquid_glass_card_frame(ui, 12, 0.08, None, 14, |ui| match *props.browser_tab {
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
                .color(TEXT_PRIMARY),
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
                .color(TEXT_SECONDARY),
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
                    .color(TEXT_PRIMARY),
            );
            let sg = ui.painter().layout_no_wrap(
                server_badge.to_string(),
                semibold(11.0),
                if is_primary_host {
                    GREEN_GO
                } else {
                    TEXT_SECONDARY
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
                    TEXT_SECONDARY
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
                    .color(TEXT_MUTED),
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
            .color(TEXT_PRIMARY),
    );
    ui.add_space(6.0);
    for step in [s.manual_step1, s.manual_step2, s.manual_step3] {
        ui.add(
            egui::Label::new(
                egui::RichText::new(step)
                    .font(regular(12.0))
                    .color(TEXT_SECONDARY),
            )
            .wrap(),
        );
        ui.add_space(2.0);
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let has_text = !props.token_input.is_empty();
        let reserve = if has_text { 228.0 } else { 164.0 };
        let box_w = (ui.available_width() - reserve).max(160.0);
        let (tr_rect, tclick) = ui.allocate_exact_size(vec2(box_w, 34.0), Sense::click());
        let tclick = tclick.on_hover_cursor(CursorIcon::Text);
        let tid = Id::new("motly_oauth_input");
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
                    with_alpha(props.accent, 0.72)
                } else {
                    glass(0.10)
                },
            ),
            StrokeKind::Inside,
        );
        let t_inner = tr_rect.shrink2(vec2(10.0, 5.0));
        let edit = ui.put(
            t_inner,
            egui::TextEdit::singleline(props.token_input)
                .id(tid)
                .frame(false)
                .password(!*props.show_token)
                .font(regular(13.0))
                .text_color(TEXT_PRIMARY)
                .hint_text(
                    egui::RichText::new("2-xxxxxx-xxxxxxxx-xxxxxxxxxxxxxx")
                        .font(regular(13.0))
                        .color(TEXT_SECONDARY),
                ),
        );
        if tclick.clicked() {
            edit.request_focus();
        }

        let vis_lbl = if *props.show_token {
            s.hide_token_btn
        } else {
            s.show_token_btn
        };
        if pill_button(ui, vis_lbl, false, props.accent).clicked() {
            *props.show_token = !*props.show_token;
        }
        if has_text && pill_button(ui, s.clear_input_btn, false, props.accent).clicked() {
            props.token_input.clear();
        }
        let submit = pill_button(
            ui,
            if props.auth_busy {
                s.verifying_btn
            } else {
                s.signin_btn
            },
            true,
            props.accent,
        )
        .clicked()
            || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if submit && !props.auth_busy && !props.token_input.trim().is_empty() {
            action.sign_in_token = Some(props.token_input.clone());
        }
    });
}
