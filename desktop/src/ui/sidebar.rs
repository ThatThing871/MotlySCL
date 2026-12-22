// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Floating rounded Liquid Glass sidebar (`CornerRadius::same(20)`) with animated
//! icon-rail collapse, smooth sliding active-tab glass pill, Lucide icons, and playlists.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::artwork::ArtworkCache;
use crate::i18n::{tr, tracks_count, update_available_label, Language};
use crate::models::{NavTab, Playlist, User};
use crate::ui::display_text::display_tooltip;
use crate::ui::icons::{
    paint_brand_mark, paint_heart, paint_lucide, LUCIDE_COMPASS, LUCIDE_MENU, LUCIDE_PLAYLISTS,
    LUCIDE_QUEUE, LUCIDE_RSS, LUCIDE_SEARCH, LUCIDE_SETTINGS, LUCIDE_USER, LUCIDE_X,
};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, is_light_theme, lerp_color, regular, semibold,
    ui_text_muted, ui_text_primary, ui_text_secondary, with_alpha, GREEN_GO,
};
use crate::ui::widgets::{
    paint_artwork, paint_floating_glass_panel, paint_luminous_tab_pill, paint_spinner, text_elided,
};
use crate::updater::UpdateInfo;

pub const SIDEBAR_FULL_W: f32 = 256.0;
pub const SIDEBAR_RAIL_W: f32 = 74.0;
pub const SIDEBAR_OUTER_INSET: f32 = 12.0;

pub struct SidebarProps<'a> {
    pub active_tab: &'a mut NavTab,
    pub now_playing_open: bool,
    pub collapsed: &'a mut bool,
    pub artwork: &'a mut ArtworkCache,
    pub user: Option<&'a User>,
    pub search_query: &'a mut String,
    pub search_busy: bool,
    pub playlists: &'a [Playlist],
    pub selected_playlist_id: Option<u64>,
    pub likes_count: usize,
    pub queue_count: usize,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub opacity_mul: f32,
    pub frameless: bool,
    pub player_bar_dock: Rect,
    pub any_modal_open: bool,
    pub enable_discover: bool,
    pub enable_following_feed: bool,
    pub available_update: Option<&'a UpdateInfo>,
    pub time: f64,
    pub lang: Language,
}

#[derive(Default)]
pub struct SidebarAction {
    pub tab_clicked: Option<NavTab>,
    pub open_playlist: Option<u64>,
    pub collapsed_changed: bool,
    pub submit_search: Option<String>,
    pub clear_search: bool,
    pub open_account_settings: bool,
    pub open_update_url: Option<String>,
    pub dismiss_update_tag: Option<String>,
}

pub fn render_sidebar(ctx: &egui::Context, props: SidebarProps<'_>) -> SidebarAction {
    let mut action = SidebarAction::default();
    let s = tr(props.lang);
    let (t_raw, _) = crate::ui::spring::spring_f32(
        ctx,
        Id::new("motly_sidebar_collapse_sp"),
        if *props.collapsed { 1.0 } else { 0.0 },
        380.0,
        39.0,
        0.001,
    );
    let t = t_raw.clamp(0.0, 1.0);
    let expand_t = (1.0 - t).clamp(0.0, 1.0);
    let width = egui::lerp(SIDEBAR_RAIL_W..=SIDEBAR_FULL_W, expand_t);
    let is_rail = t > 0.5;
    let panel_alpha = props.opacity_mul.clamp(0.0, 1.0);
    let label_curve = ((expand_t - 0.20) / 0.80).clamp(0.0, 1.0);
    let label_alpha = label_curve * label_curve * panel_alpha;

    let screen = ctx.content_rect();
    let glass_rect = Rect::from_min_size(
        pos2(
            screen.left() + SIDEBAR_OUTER_INSET,
            screen.top() + SIDEBAR_OUTER_INSET,
        ),
        vec2(
            width,
            (screen.height() - SIDEBAR_OUTER_INSET * 2.0).max(160.0),
        ),
    );

    // Floating Apple HIG Liquid Glass Sidebar:
    // - Only switches back to Order::Middle + GlassPass::Middle once 100% settled in the
    //   compact icon rail (`*props.collapsed && t >= 0.998`), preventing any mid-collapse
    //   layer-order or glass-tint hitch.
    let is_overlay_expanded = !(*props.collapsed && t >= 0.998);
    let sidebar_order = if is_overlay_expanded {
        egui::Order::Foreground
    } else {
        egui::Order::Middle
    };
    // Reuse Middle glass FBO for expanded Sidebar when no modal scrim is open and the
    // Sidebar does not intersect the Player Bar (eliminates a redundant fullscreen blit +
    // 3 Dual Kawase blur passes per frame without regressing Popover/Drawer/Modal refraction).
    let reuse_middle = !props.any_modal_open && !glass_rect.intersects(props.player_bar_dock);
    let glass_pass = if is_overlay_expanded && !reuse_middle {
        crate::ui::glass_gl::GlassPass::Foreground
    } else {
        crate::ui::glass_gl::GlassPass::Middle
    };
    egui::Area::new(Id::new("motly_sidebar"))
        .order(sidebar_order)
        .fixed_pos(glass_rect.min)
        .movable(false)
        .fade_in(false)
        .interactable(panel_alpha > 0.05)
        .show(ctx, |ui| {
            ui.set_min_size(glass_rect.size());
            ui.set_max_size(glass_rect.size());
            let _ = ui.allocate_exact_size(glass_rect.size(), Sense::hover());

            let base_a = (158.0 * panel_alpha).round() as u8;
            let unclipped = ui.painter().with_clip_rect(screen);
            paint_floating_glass_panel(
                &unclipped,
                glass_rect,
                26,
                base_a,
                props.dominant_tint,
                true,
                crate::ui::glass_gl::GlassVariant::RegularPanel,
                glass_pass,
                panel_alpha,
            );

            let inner = glass_rect.shrink2(vec2(10.0, 12.0));
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            body.set_clip_rect(glass_rect.shrink(1.5));

            // Top drag zone inside sidebar for frameless window dragging
            crate::ui::titlebar::drag_area(
                &body,
                Rect::from_min_size(
                    glass_rect.min,
                    vec2(glass_rect.width(), crate::ui::titlebar::TITLEBAR_HEIGHT),
                ),
                "sidebar",
                props.frameless,
            );

            // ── Header: MotlySCL Brand + Collapse Button (PureTune layout) ───
            let head_h = 34.0;
            let (head_rect, _) =
                body.allocate_exact_size(vec2(body.available_width(), head_h), Sense::hover());

            if label_alpha > 0.02 {
                let logo_c = pos2(head_rect.left() + 18.0, head_rect.center().y);
                let badge_r = Rect::from_center_size(logo_c, Vec2::splat(26.0));
                body.painter().rect_filled(
                    badge_r,
                    CornerRadius::same(8),
                    with_alpha(props.accent, label_alpha),
                );
                paint_brand_mark(
                    body.painter(),
                    logo_c,
                    8.5,
                    with_alpha(Color32::WHITE, label_alpha),
                );
                body.painter().text(
                    pos2(badge_r.right() + 9.0, head_rect.center().y),
                    Align2::LEFT_CENTER,
                    "MotlySCL",
                    bold(15.5),
                    with_alpha(ui_text_primary(), label_alpha),
                );
            }

            let menu_x = egui::lerp(head_rect.center().x..=(head_rect.right() - 16.0), expand_t);
            let menu_center = pos2(menu_x, head_rect.center().y);
            let menu_rect = Rect::from_center_size(menu_center, vec2(32.0, 30.0));
            let menu_resp = body
                .interact(menu_rect, body.id().with("menu_toggle"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if is_rail {
                    s.sidebar_expand
                } else {
                    s.sidebar_collapse
                });
            let mh = ease_out_cubic(anim_bool(
                ctx,
                menu_resp.id.with("h"),
                menu_resp.hovered(),
                0.14,
            ));
            if mh > 0.01 {
                body.painter()
                    .circle_filled(menu_center, 15.0, glass(0.10 * mh * panel_alpha));
            }
            paint_lucide(
                ctx,
                body.painter(),
                LUCIDE_MENU,
                menu_center,
                16.5,
                with_alpha(
                    lerp_color(ui_text_secondary(), ui_text_primary(), mh),
                    panel_alpha,
                ),
            );
            if menu_resp.clicked() {
                *props.collapsed = !*props.collapsed;
                action.collapsed_changed = true;
            }

            // ── Integrated PureTune Search Pill inside Sidebar ───────────────
            // Continuously interpolate the search slot height (`12px -> 54px`) with `expand_t`
            // so nav items below glide smoothly instead of teleporting +42px mid-animation.
            let focus_flag_id = Id::new("motly_sb_pending_search_focus");
            let shortcut_focus = !props.now_playing_open
                && body.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F));
            if shortcut_focus {
                if *props.active_tab == NavTab::Search && *props.collapsed {
                    ctx.memory_mut(|m| m.request_focus(Id::new("motly_search_page_input")));
                } else {
                    if *props.collapsed {
                        *props.collapsed = false;
                        action.collapsed_changed = true;
                    }
                    ctx.data_mut(|d| d.insert_temp(focus_flag_id, true));
                }
            }
            let search_slot_h = 12.0 + 42.0 * expand_t;
            let (search_slot, _) = body.allocate_exact_size(
                vec2(body.available_width(), search_slot_h),
                Sense::hover(),
            );
            if expand_t > 0.12 && label_alpha > 0.02 {
                let pill_rect = Rect::from_min_size(
                    pos2(search_slot.left(), search_slot.top() + 10.0 * expand_t),
                    vec2(search_slot.width(), (34.0 * expand_t).min(34.0)),
                );
                let pill_clip = search_slot.intersect(glass_rect.shrink(1.5));
                let pill_painter = body.painter().with_clip_rect(pill_clip);
                let edit_id = Id::new("motly_search_input");
                let focused = ctx.memory(|m| m.has_focus(edit_id));
                let fh = anim_bool(ctx, Id::new("motly_search_focus"), focused, 0.16);
                let light = is_light_theme();
                let pill_fill = if light {
                    Color32::from_rgba_unmultiplied(
                        255,
                        255,
                        255,
                        ((190.0 + 45.0 * fh) * label_alpha) as u8,
                    )
                } else {
                    glass((0.08 + 0.05 * fh) * label_alpha)
                };
                let pill_border = if fh > 0.05 {
                    with_alpha(props.accent, 0.72 * fh * label_alpha)
                } else if light {
                    Color32::from_rgba_unmultiplied(18, 22, 34, (22.0 * label_alpha) as u8)
                } else {
                    glass(0.14 * label_alpha)
                };
                pill_painter.rect_filled(pill_rect, CornerRadius::same(17), pill_fill);
                pill_painter.rect_stroke(
                    pill_rect,
                    CornerRadius::same(17),
                    Stroke::new(1.0_f32, pill_border),
                    StrokeKind::Inside,
                );

                if expand_t >= 0.86 {
                    let field_resp = body
                        .interact(pill_rect, Id::new("motly_search_pill"), Sense::click())
                        .on_hover_cursor(CursorIcon::Text);

                    let clearable = !props.search_query.is_empty();
                    let text_rect = Rect::from_min_max(
                        pos2(pill_rect.left() + 13.0, pill_rect.top() + 5.0),
                        pos2(pill_rect.right() - 32.0, pill_rect.bottom() - 5.0),
                    );
                    let edit = body.put(
                        text_rect,
                        egui::TextEdit::singleline(props.search_query)
                            .id(edit_id)
                            .desired_width(text_rect.width().max(1.0))
                            .frame(false)
                            .font(regular(13.0))
                            .text_color(with_alpha(ui_text_primary(), label_alpha))
                            .hint_text(
                                egui::RichText::new(s.search_placeholder)
                                    .font(regular(12.5))
                                    .color(with_alpha(ui_text_muted(), label_alpha)),
                            ),
                    );
                    let wants_pending_focus = ctx.data_mut(|d| {
                        let v = d.get_temp::<bool>(focus_flag_id).unwrap_or(false);
                        if v {
                            d.remove_temp::<bool>(focus_flag_id);
                        }
                        v
                    });
                    if field_resp.clicked() || shortcut_focus || wants_pending_focus {
                        edit.request_focus();
                    }
                    if edit.lost_focus() && body.input(|i| i.key_pressed(egui::Key::Enter)) {
                        let q = props.search_query.trim().to_string();
                        if !q.is_empty() {
                            action.submit_search = Some(q);
                        }
                    }

                    let right_icon_c = pos2(pill_rect.right() - 16.0, pill_rect.center().y);
                    if props.search_busy {
                        paint_spinner(&pill_painter, right_icon_c, 6.0, props.time, props.accent);
                    } else if clearable {
                        let xr = Rect::from_center_size(right_icon_c, Vec2::splat(22.0));
                        let xresp = body
                            .interact(xr, Id::new("motly_search_clear"), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.search_clear);
                        if xresp.hovered() {
                            pill_painter
                                .circle_filled(right_icon_c, 10.0, glass(0.12 * label_alpha));
                        }
                        paint_lucide(
                            ctx,
                            &pill_painter,
                            LUCIDE_X,
                            right_icon_c,
                            12.0,
                            with_alpha(ui_text_secondary(), label_alpha),
                        );
                        if xresp.clicked() {
                            props.search_query.clear();
                            action.clear_search = true;
                            edit.request_focus();
                        }
                    } else {
                        paint_lucide(
                            ctx,
                            &pill_painter,
                            LUCIDE_SEARCH,
                            right_icon_c,
                            13.5,
                            with_alpha(
                                lerp_color(ui_text_muted(), ui_text_primary(), fh),
                                label_alpha,
                            ),
                        );
                    }
                } else {
                    // During collapse/expand flight, render clipped lightweight preview text & icon
                    // so `TextEdit` never jolts the shrinking layout or pops out abruptly mid-glide.
                    let preview_txt = if props.search_query.is_empty() {
                        s.search_placeholder
                    } else {
                        props.search_query.as_str()
                    };
                    let preview_col = if props.search_query.is_empty() {
                        with_alpha(ui_text_muted(), label_alpha)
                    } else {
                        with_alpha(ui_text_primary(), label_alpha)
                    };
                    pill_painter.text(
                        pos2(pill_rect.left() + 13.0, pill_rect.center().y),
                        Align2::LEFT_CENTER,
                        preview_txt,
                        regular(12.5),
                        preview_col,
                    );
                    if pill_rect.width() > 36.0 {
                        let right_icon_c = pos2(pill_rect.right() - 16.0, pill_rect.center().y);
                        paint_lucide(
                            ctx,
                            &pill_painter,
                            LUCIDE_SEARCH,
                            right_icon_c,
                            13.5,
                            with_alpha(ui_text_muted(), label_alpha),
                        );
                    }
                }
            }

            // ── Animated Sliding Active Indicator & Primary Navigation ───────
            let discover_label = match props.lang {
                Language::Vietnamese => "Khám phá",
                Language::German => "Entdecken",
                Language::Russian => "Обзор",
                Language::Spanish => "Explorar",
                Language::ChineseSimplified => "发现",
                Language::English => "Discover",
            };
            let mut nav_items: Vec<(NavTab, &str, Option<usize>)> = Vec::with_capacity(6);
            if props.enable_discover {
                nav_items.push((NavTab::Discover, discover_label, None));
            }
            if props.enable_following_feed {
                nav_items.push((NavTab::Following, s.nav_following, None));
            }
            nav_items.push((NavTab::Search, s.nav_search, None));
            nav_items.push((
                NavTab::Likes,
                s.nav_likes,
                (props.likes_count > 0).then_some(props.likes_count),
            ));
            nav_items.push((
                NavTab::Playlists,
                s.nav_playlists,
                (!props.playlists.is_empty()).then_some(props.playlists.len()),
            ));
            nav_items.push((
                NavTab::Queue,
                s.nav_queue,
                (props.queue_count > 0).then_some(props.queue_count),
            ));

            // Pre-paint the sliding active glass pill before text so text stays crisp on top.
            let nav_start_y = body.cursor().top();
            let row_h = 40.0;
            let row_stride = row_h + body.spacing().item_spacing.y;
            let active_top_idx = nav_items.iter().position(|(tab, _, _)| match *tab {
                NavTab::Playlists => {
                    *props.active_tab == NavTab::Playlists && props.selected_playlist_id.is_none()
                }
                t => *props.active_tab == t,
            });
            if !props.now_playing_open {
                if let Some(idx) = active_top_idx {
                    let target_rel_y = idx as f32 * row_stride;
                    let (pill_rel_y, pill_vel) = crate::ui::spring::spring_f32(
                        ctx,
                        Id::new("motly_sidebar_nav_spring_y"),
                        target_rel_y,
                        380.0,
                        28.0,
                        0.15,
                    );
                    let pill_y = nav_start_y + pill_rel_y;
                    let stretch = (pill_vel.abs() * 0.0045).min(4.0);
                    let pill_rect = Rect::from_min_size(
                        pos2(body.min_rect().left(), pill_y - stretch * 0.5),
                        vec2(body.available_width(), row_h + stretch),
                    );
                    paint_luminous_tab_pill(
                        body.painter(),
                        pill_rect,
                        12,
                        props.accent,
                        panel_alpha,
                        false,
                    );
                    let bar = Rect::from_center_size(
                        pos2(pill_rect.left() + 3.0, pill_rect.center().y),
                        vec2(3.0, 18.0),
                    );
                    body.painter().rect_filled(
                        bar,
                        CornerRadius::same(2),
                        with_alpha(props.accent, panel_alpha),
                    );
                }
            }

            for (tab, label, badge) in nav_items {
                let selected = !props.now_playing_open
                    && *props.active_tab == tab
                    && !(tab == NavTab::Playlists && props.selected_playlist_id.is_some());
                if render_nav_row(
                    &mut body,
                    tab,
                    label,
                    badge,
                    selected,
                    is_rail,
                    t,
                    label_alpha,
                    panel_alpha,
                    props.accent,
                ) {
                    *props.active_tab = tab;
                    action.tab_clicked = Some(tab);
                }
            }

            body.add_space(10.0);
            let (div, _) =
                body.allocate_exact_size(vec2(body.available_width(), 1.0), Sense::hover());
            body.painter()
                .rect_filled(div.shrink2(vec2(6.0, 0.0)), 0.0, glass(0.08 * panel_alpha));
            body.add_space(8.0);

            let spacing_y = body.spacing().item_spacing.y;
            let update_h = egui::lerp(38.0_f32..=50.0_f32, expand_t);
            let update_reserve = if props.available_update.is_some() {
                4.0 + update_h + spacing_y
            } else {
                0.0
            };
            let footer_divider_h = 11.0_f32;
            let footer_content_h = egui::lerp(44.0_f32..=80.0_f32, t);
            let footer_total_h = footer_divider_h + footer_content_h;
            let bottom_reserve = spacing_y + update_reserve + footer_total_h;
            let list_h = (body.available_height() - bottom_reserve).max(0.0);

            body.allocate_ui(vec2(body.available_width(), list_h), |ui| {
                // Zero vertical gap between header slot and ScrollArea so collapsing `head_h`
                // all the way to `0.0px` never hits an 8px `item_spacing.y` cliff.
                ui.spacing_mut().item_spacing.y = 0.0;
                if !props.playlists.is_empty() {
                    let head_h = 22.0 * expand_t;
                    if head_h > 0.05 {
                        let (hdr_r, _) = ui
                            .allocate_exact_size(vec2(ui.available_width(), head_h), Sense::hover());
                        if label_alpha > 0.01 {
                            let hdr_painter = ui
                                .painter()
                                .with_clip_rect(hdr_r.intersect(glass_rect.shrink(1.5)));
                            hdr_painter.text(
                                pos2(hdr_r.left() + 8.0, hdr_r.top() + 8.0),
                                Align2::LEFT_CENTER,
                                s.sidebar_playlists_header,
                                semibold(10.5),
                                with_alpha(ui_text_muted(), label_alpha),
                            );
                        }
                    }
                }

                ScrollArea::vertical()
                    .id_salt("motly_sidebar_playlists")
                    .auto_shrink([false, false])
                    .min_scrolled_height(0.0)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = spacing_y;
                        for pl in props.playlists {
                            let selected = !props.now_playing_open
                                && *props.active_tab == NavTab::Playlists
                                && props.selected_playlist_id == Some(pl.id);
                            let (rect, mut resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 44.0),
                                Sense::click(),
                            );
                            if !ui.is_rect_visible(rect) {
                                continue;
                            }
                            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            if is_rail {
                                resp = display_tooltip(resp, &pl.title);
                            }
                            let h = ease_out_cubic(anim_bool(
                                ctx,
                                resp.id.with("h"),
                                resp.hovered(),
                                0.14,
                            ));
                            if selected {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(11),
                                    with_alpha(props.accent, 0.18 * panel_alpha),
                                );
                                ui.painter().rect_stroke(
                                    rect,
                                    CornerRadius::same(11),
                                    Stroke::new(
                                        1.0_f32,
                                        with_alpha(props.accent, 0.34 * panel_alpha),
                                    ),
                                    StrokeKind::Inside,
                                );
                            } else if h > 0.01 {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(11),
                                    glass(0.07 * h * panel_alpha),
                                );
                            }

                            let thumb = Rect::from_center_size(
                                pos2(
                                    rect.left() + egui::lerp(24.0_f32..=27.0_f32, t),
                                    rect.center().y,
                                ),
                                Vec2::splat(32.0),
                            );
                            paint_artwork(ui, props.artwork, pl.artwork_url.as_deref(), thumb, 8.0);

                            if label_alpha > 0.02 {
                                let tx = thumb.right() + 10.0;
                                let tw = (rect.right() - tx - 6.0).max(20.0);
                                text_elided(
                                    ui,
                                    pos2(tx, rect.center().y - 15.0),
                                    &pl.title,
                                    semibold(12.5),
                                    with_alpha(
                                        if selected { props.accent } else { ui_text_primary() },
                                        label_alpha,
                                    ),
                                    tw,
                                );
                                text_elided(
                                    ui,
                                    pos2(tx, rect.center().y + 2.0),
                                    &tracks_count(props.lang, pl.track_count),
                                    regular(11.0),
                                    with_alpha(ui_text_muted(), label_alpha),
                                    tw,
                                );
                            }

                            if resp.clicked() {
                                action.open_playlist = Some(pl.id);
                            }
                        }
                    });
            });

            // ── Optional 1-Shot Update Pill/Banner & Pinned Settings Row ────
            if let Some(upd) = props.available_update {
                body.add_space(4.0);
                if is_rail {
                    let (ur, uresp) = body.allocate_exact_size(
                        vec2(body.available_width(), update_h),
                        Sense::click(),
                    );
                    let tip = update_available_label(props.lang, &upd.tag);
                    let uresp = uresp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(&tip);
                    let uh =
                        ease_out_cubic(anim_bool(ctx, uresp.id.with("h"), uresp.hovered(), 0.14));
                    let pill = ur.shrink2(vec2(6.0, 2.0));
                    body.painter().rect_filled(
                        pill,
                        CornerRadius::same(11),
                        with_alpha(props.accent, (0.18 + 0.12 * uh) * panel_alpha),
                    );
                    body.painter().rect_stroke(
                        pill,
                        CornerRadius::same(11),
                        Stroke::new(
                            1.0_f32,
                            with_alpha(props.accent, (0.38 + 0.22 * uh) * panel_alpha),
                        ),
                        StrokeKind::Inside,
                    );
                    body.painter().text(
                        pill.center(),
                        Align2::CENTER_CENTER,
                        "↑",
                        bold(15.0),
                        with_alpha(props.accent, panel_alpha),
                    );
                    if uresp.clicked() {
                        action.open_update_url = Some(upd.release_url.clone());
                    }
                } else {
                    let (ur, _) = body.allocate_exact_size(
                        vec2(body.available_width(), update_h),
                        Sense::hover(),
                    );
                    let uresp = body
                        .interact(ur, body.id().with("upd_open"), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    let close_rect = Rect::from_center_size(
                        pos2(ur.right() - 15.0, ur.top() + 15.0),
                        Vec2::splat(20.0),
                    );
                    let xresp = body
                        .interact(close_rect, body.id().with("upd_dismiss"), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.update_dismiss_tip);
                    let uh = ease_out_cubic(anim_bool(
                        ctx,
                        uresp.id.with("h"),
                        uresp.hovered() && !xresp.hovered(),
                        0.14,
                    ));
                    body.painter().rect_filled(
                        ur,
                        CornerRadius::same(12),
                        with_alpha(props.accent, (0.14 + 0.10 * uh) * panel_alpha),
                    );
                    body.painter().rect_stroke(
                        ur,
                        CornerRadius::same(12),
                        Stroke::new(
                            1.0_f32,
                            with_alpha(props.accent, (0.32 + 0.20 * uh) * panel_alpha),
                        ),
                        StrokeKind::Inside,
                    );
                    if label_alpha > 0.02 {
                        let text_a = label_alpha * panel_alpha;
                        body.painter().circle_filled(
                            pos2(ur.left() + 14.0, ur.top() + 15.0),
                            3.5,
                            with_alpha(props.accent, text_a),
                        );
                        let title_txt = update_available_label(props.lang, &upd.tag);
                        text_elided(
                            &body,
                            pos2(ur.left() + 23.0, ur.top() + 8.0),
                            &title_txt,
                            semibold(11.5),
                            with_alpha(ui_text_primary(), text_a),
                            (ur.width() - 50.0).max(20.0),
                        );
                        text_elided(
                            &body,
                            pos2(ur.left() + 12.0, ur.top() + 26.0),
                            s.update_now_btn,
                            bold(11.5),
                            with_alpha(props.accent, text_a),
                            (ur.width() - 24.0).max(20.0),
                        );
                        if xresp.hovered() {
                            body.painter().circle_filled(
                                close_rect.center(),
                                9.5,
                                glass(0.14 * panel_alpha),
                            );
                        }
                        let xh = if xresp.hovered() { 1.0 } else { 0.65 };
                        paint_lucide(
                            ctx,
                            body.painter(),
                            LUCIDE_X,
                            close_rect.center(),
                            11.0,
                            with_alpha(ui_text_secondary(), xh * text_a),
                        );
                    }
                    if xresp.clicked() {
                        action.dismiss_update_tag = Some(upd.tag.clone());
                    } else if uresp.clicked() {
                        action.open_update_url = Some(upd.release_url.clone());
                    }
                }
            }

            // ── PureTune Pinned Account Profile & Settings Footer ────────────
            // Allocate one exact footer box anchored flush to `inner.bottom()` so neither
            // rail nor expanded controls ever overflow into the outer 26px glass corner radius.
            let (foot_box, _) = body.allocate_exact_size(
                vec2(body.available_width(), footer_total_h),
                Sense::hover(),
            );
            body.painter().rect_filled(
                Rect::from_min_size(
                    pos2(foot_box.left() + 6.0, foot_box.top() + 3.0),
                    vec2((foot_box.width() - 12.0).max(0.0), 1.0),
                ),
                0.0,
                glass(0.08 * panel_alpha),
            );
            let foot_r = Rect::from_min_max(
                pos2(foot_box.left(), foot_box.top() + footer_divider_h),
                foot_box.max,
            );

            let settings_selected =
                !props.now_playing_open && *props.active_tab == NavTab::Settings;

            // Smoothly morph the Settings gear button from dead-center rail pill (`+27.0`)
            // to bottom-right circular button (`right - 16.0`, aligned with the top menu toggle).
            let gear_c = pos2(
                egui::lerp((foot_r.left() + 27.0)..=(foot_r.right() - 16.0), expand_t),
                foot_r.bottom() - egui::lerp(19.0_f32..=22.0_f32, expand_t),
            );
            let gear_w = egui::lerp(32.0_f32..=foot_r.width().min(54.0), t);
            let gear_h = egui::lerp(32.0_f32..=38.0_f32, t);
            let gear_r = egui::lerp(12.0_f32..=16.0_f32, expand_t);
            let gear_rect = Rect::from_center_size(gear_c, vec2(gear_w, gear_h));

            let av_c = pos2(
                foot_r.left() + egui::lerp(20.0_f32..=27.0_f32, t),
                foot_r.top() + egui::lerp(18.0_f32..=22.0_f32, expand_t),
            );
            let acc_rect = if is_rail {
                Rect::from_center_size(av_c, Vec2::splat(34.0))
            } else {
                Rect::from_min_max(
                    foot_r.min,
                    pos2(
                        (gear_rect.left() - 6.0).max(foot_r.left() + 36.0),
                        foot_r.bottom(),
                    ),
                )
            };

            let tip = match props.user {
                Some(u) if u.is_go_plus => {
                    format!("{} (Go+) · {}", u.username, s.account_settings_suffix)
                }
                Some(u) => format!("{} · {}", u.username, s.account_settings_suffix),
                None => s.account_signin_tip.to_string(),
            };
            let acc_resp = body
                .interact(acc_rect, Id::new("motly_sb_account"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip);
            let ah = ease_out_cubic(anim_bool(
                ctx,
                acc_resp.id.with("h"),
                acc_resp.hovered(),
                0.14,
            ));
            if ah * expand_t > 0.01 {
                body.painter().rect_filled(
                    acc_rect,
                    CornerRadius::same(12),
                    glass(0.08 * ah * expand_t * panel_alpha),
                );
            }
            paint_account_avatar(
                &body,
                av_c,
                egui::lerp(14.5_f32..=15.0_f32, expand_t),
                props.user,
                props.accent,
                ah,
                panel_alpha,
            );

            if label_alpha > 0.02 {
                let tx = av_c.x + 22.0;
                let tw = (acc_rect.right() - tx - 4.0).max(16.0);
                let (name, sub) = match props.user {
                    Some(u) => (
                        u.username.as_str(),
                        if u.is_go_plus {
                            "SoundCloud Go+"
                        } else {
                            "SoundCloud"
                        },
                    ),
                    None => (s.account_signin_tip, s.nav_settings),
                };
                text_elided(
                    &body,
                    pos2(tx, av_c.y - 14.5),
                    name,
                    semibold(12.5),
                    with_alpha(ui_text_primary(), label_alpha),
                    tw,
                );
                text_elided(
                    &body,
                    pos2(tx, av_c.y + 1.5),
                    sub,
                    regular(10.5),
                    with_alpha(
                        if props.user.is_some_and(|u| u.is_go_plus) {
                            GREEN_GO
                        } else {
                            ui_text_muted()
                        },
                        label_alpha,
                    ),
                    tw,
                );
            }
            if acc_resp.clicked() {
                action.open_account_settings = true;
            }

            let gear_resp = body
                .interact(gear_rect, Id::new("motly_sb_settings_gear"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.nav_settings);
            let gh = ease_out_cubic(anim_bool(
                ctx,
                gear_resp.id.with("h"),
                gear_resp.hovered(),
                0.14,
            ));
            let gear_cr = gear_r.round() as u8;
            if settings_selected {
                paint_luminous_tab_pill(
                    body.painter(),
                    gear_rect,
                    gear_cr,
                    props.accent,
                    panel_alpha,
                    false,
                );
                if t > 0.5 {
                    let bar_a = ((t - 0.5) * 2.0).clamp(0.0, 1.0) * panel_alpha;
                    let bar = Rect::from_center_size(
                        pos2(gear_rect.left() + 3.0, gear_rect.center().y),
                        vec2(3.0, 18.0),
                    );
                    body.painter().rect_filled(
                        bar,
                        CornerRadius::same(2),
                        with_alpha(props.accent, bar_a),
                    );
                }
            } else if gh > 0.01 {
                body.painter().rect_filled(
                    gear_rect,
                    CornerRadius::same(gear_cr),
                    glass(0.085 * gh * panel_alpha),
                );
            }
            paint_lucide(
                ctx,
                body.painter(),
                LUCIDE_SETTINGS,
                gear_c,
                18.0,
                with_alpha(
                    if settings_selected {
                        props.accent
                    } else {
                        lerp_color(ui_text_secondary(), ui_text_primary(), gh)
                    },
                    panel_alpha,
                ),
            );
            if gear_resp.clicked() {
                *props.active_tab = NavTab::Settings;
                action.tab_clicked = Some(NavTab::Settings);
            }
        });

    // Clicking outside the expanded overlay Liquid Glass sidebar (or pressing Esc) folds it
    // smoothly back to the compact icon rail without shifting any page underneath.
    if !*props.collapsed
        && !action.collapsed_changed
        && panel_alpha > 0.5
        && !egui::Popup::is_any_open(ctx)
    {
        let dock_top = screen.bottom() - crate::ui::player_bar::PLAYER_BAR_HEIGHT - 12.0;
        let dismissed = ctx.input(|i| {
            let esc = i.key_pressed(egui::Key::Escape) && !ctx.wants_keyboard_input();
            let clicked_outside = i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !glass_rect.contains(p) && p.y < dock_top);
            esc || clicked_outside
        });
        if dismissed {
            *props.collapsed = true;
            action.collapsed_changed = true;
        }
    }

    action
}

fn paint_account_avatar(
    ui: &Ui,
    center: egui::Pos2,
    radius: f32,
    user: Option<&User>,
    accent: Color32,
    hover: f32,
    alpha: f32,
) {
    if let Some(u) = user {
        ui.painter().circle_filled(
            center,
            radius,
            with_alpha(lerp_color(accent, Color32::BLACK, 0.25 - 0.10 * hover), alpha),
        );
        if u.is_go_plus {
            ui.painter().circle_stroke(
                center,
                radius + 1.2,
                Stroke::new(1.5_f32, with_alpha(GREEN_GO, 0.85 * alpha)),
            );
        }
        let ch = u
            .username
            .chars()
            .next()
            .unwrap_or('S')
            .to_uppercase()
            .to_string();
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            ch,
            bold(12.5),
            with_alpha(Color32::WHITE, alpha),
        );
    } else {
        ui.painter()
            .circle_filled(center, radius, glass((0.10 + 0.08 * hover) * alpha));
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_USER,
            center,
            15.0,
            with_alpha(
                lerp_color(ui_text_secondary(), ui_text_primary(), hover),
                alpha,
            ),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_nav_row(
    ui: &mut Ui,
    tab: NavTab,
    label: &str,
    badge: Option<usize>,
    selected: bool,
    is_rail: bool,
    rail_t: f32,
    label_alpha: f32,
    panel_alpha: f32,
    accent: Color32,
) -> bool {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if is_rail {
        resp = resp.on_hover_text(label);
    }

    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14));
    let s = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.18));

    if !selected && h > 0.01 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(12), glass(0.065 * h * panel_alpha));
    }

    let icon_center = pos2(
        rect.left() + egui::lerp(24.0_f32..=27.0_f32, rail_t),
        rect.center().y,
    );
    let icon_col = with_alpha(
        lerp_color(lerp_color(ui_text_secondary(), ui_text_primary(), h), accent, s),
        panel_alpha,
    );

    match tab {
        NavTab::Discover => paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_COMPASS,
            icon_center,
            18.0,
            icon_col,
        ),
        NavTab::Following => paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_RSS,
            icon_center,
            18.0,
            icon_col,
        ),
        NavTab::Search => paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_SEARCH,
            icon_center,
            18.0,
            icon_col,
        ),
        NavTab::Likes => paint_heart(
            ui.ctx(),
            ui.painter(),
            icon_center,
            16.5,
            selected,
            icon_col,
        ),
        NavTab::Playlists => paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_PLAYLISTS,
            icon_center,
            18.0,
            icon_col,
        ),
        NavTab::Queue => paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_QUEUE,
            icon_center,
            18.0,
            icon_col,
        ),
        NavTab::Settings => paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_SETTINGS,
            icon_center,
            18.0,
            icon_col,
        ),
    }

    if label_alpha > 0.02 {
        let fg = lerp_color(ui_text_secondary(), ui_text_primary(), (h + s).min(1.0));
        ui.painter().text(
            pos2(rect.left() + 48.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if selected {
                semibold(14.0)
            } else {
                regular(14.0)
            },
            with_alpha(fg, label_alpha),
        );

        if let Some(count) = badge {
            ui.painter().text(
                pos2(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                count.to_string(),
                regular(11.5),
                with_alpha(ui_text_muted(), label_alpha),
            );
        }
    }

    resp.clicked()
}
