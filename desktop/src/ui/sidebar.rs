// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Floating rounded Liquid Glass sidebar (`CornerRadius::same(26)`) with critically-damped
//! macOS-paced (~220 ms) icon-rail collapse, fixed-width clipped content reveal, smooth
//! sliding active-tab glass pill, Lucide icons, and playlists.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, Vec2,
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
    anim_bool, backdrop_effects_enabled, bold, ease_out_cubic, glass, is_light_theme, lerp_color,
    regular, semibold, ui_text_muted, ui_text_primary, ui_text_secondary, with_alpha, GREEN_GO,
};
use crate::ui::widgets::{
    paint_artwork, paint_floating_glass_panel, paint_luminous_tab_pill, paint_spinner,
    paint_text_elided_on,
};
use crate::updater::UpdateInfo;

pub const SIDEBAR_FULL_W: f32 = 256.0;
pub const SIDEBAR_RAIL_W: f32 = 74.0;
pub const SIDEBAR_OUTER_INSET: f32 = 12.0;

const SIDEBAR_INNER_PAD_X: f32 = 10.0;
const SIDEBAR_INNER_PAD_Y: f32 = 12.0;
/// Fixed inner layout width (`SIDEBAR_FULL_W - 20px`) used to lay out all expanded labels,
/// badges, playlists, and footer text so sliding the glass panel clips cleanly without
/// per-frame re-truncation (`…`) jitter or overlapping controls.
const SIDEBAR_FULL_INNER_W: f32 = SIDEBAR_FULL_W - SIDEBAR_INNER_PAD_X * 2.0;
/// Horizontal center of the compact rail inner column (`(74 - 20) / 2 = 27px`), anchoring
/// the menu toggle, all nav icons, playlist thumbnails, update arrow, and account avatar on
/// one rock-steady vertical spine across both collapsed and expanded states.
const SIDEBAR_RAIL_ICON_X: f32 = (SIDEBAR_RAIL_W - SIDEBAR_INNER_PAD_X * 2.0) * 0.5;
/// Unified leading X offset for all expanded text & brand elements.
const SIDEBAR_LABEL_X: f32 = 52.0;
/// Critically-damped macOS-style spring (~220 ms perceptual completion, zero overshoot)
/// with sub-0.2px HiDPI settle precision so the landing tail never snaps perceptibly.
const SIDEBAR_SPRING_STIFFNESS: f32 = 320.0;
const SIDEBAR_SPRING_DAMPING: f32 = 35.8;
const SIDEBAR_SPRING_POS_EPS: f32 = 0.0006;
const SIDEBAR_SPRING_VEL_EPS: f32 = 0.01;
const SIDEBAR_SETTLED_RAIL_T: f32 = 0.9994;

#[inline]
fn snap_px(val: f32, ppp: f32) -> f32 {
    let scale = ppp.max(0.5);
    (val * scale).round() / scale
}

#[inline]
fn effective_prev_collapse_t(effects_enabled: bool, cached_pos: Option<f32>) -> f32 {
    if effects_enabled {
        cached_pos.unwrap_or(0.0).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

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
    pub any_overlay_open: bool,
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
    /// `true` while the sidebar collapse/expand spring is in motion or was just triggered
    /// on this frame (used to defer `save_config()` and post-paint memory trims until settled).
    pub animating: bool,
    pub submit_search: Option<String>,
    pub clear_search: bool,
    pub open_account_settings: bool,
    pub open_update_url: Option<String>,
    pub dismiss_update_tag: Option<String>,
}

/// Chooses a single consistent `egui::Order` and `GlassPass` across the entire expand, open,
/// and collapse flight:
/// - Keeps a constant `Order::Foreground` whenever no popover/drawer/modal is open so opening
///   and closing the Sidebar NEVER tears down/recreates its `egui::LayerId` at the endpoints.
/// - Drops the settled rail behind overlays (`Order::Middle`) strictly when an overlay/modal
///   is open so dark modal scrims always cover the collapsed rail cleanly.
/// - Tests Player Bar intersection against `full_expanded_rect` (not the animating `glass_rect`)
///   so `GlassPass` never flips mid-slide at ~63% width on default 1180×760 windows.
fn resolve_sidebar_layer_and_pass(
    collapsed: bool,
    collapse_t: f32,
    any_modal_open: bool,
    any_overlay_open: bool,
    full_expanded_rect: Rect,
    player_bar_dock: Rect,
) -> (egui::Order, crate::ui::glass_gl::GlassPass) {
    let is_settled_rail = collapsed && collapse_t >= SIDEBAR_SETTLED_RAIL_T;
    if is_settled_rail {
        let order = if any_overlay_open {
            egui::Order::Middle
        } else {
            egui::Order::Foreground
        };
        return (order, crate::ui::glass_gl::GlassPass::Middle);
    }
    let will_intersect_player_bar = full_expanded_rect.intersects(player_bar_dock);
    let glass_pass = if any_modal_open || will_intersect_player_bar {
        crate::ui::glass_gl::GlassPass::Foreground
    } else {
        crate::ui::glass_gl::GlassPass::Middle
    };
    (egui::Order::Foreground, glass_pass)
}

#[allow(clippy::too_many_arguments)]
fn paint_clipped_elided(
    ui: &Ui,
    clip: Rect,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    fixed_max_width: f32,
) {
    if !clip.is_positive() {
        return;
    }
    let clipped = ui.painter().with_clip_rect(clip);
    paint_text_elided_on(ui.ctx(), &clipped, pos, text, font, color, fixed_max_width);
}

/// Paints single-line text using `Color32::PLACEHOLDER` in the `LayoutJob` so animating
/// `label_alpha` / hover colors hits `egui::GalleyCache` on every frame with 0 re-shaping.
fn paint_text_cached(
    ctx: &egui::Context,
    painter: &egui::Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    font: FontId,
    color: Color32,
) {
    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER));
    let draw_pos = anchor.anchor_size(pos, galley.size()).min;
    painter.galley(draw_pos, galley, color);
}

fn wake_sidebar_motion(ctx: &egui::Context, action: &mut SidebarAction) {
    action.collapsed_changed = true;
    if backdrop_effects_enabled() {
        action.animating = true;
        crate::ui::spring::mark_active();
    }
    ctx.request_repaint();
}

pub fn render_sidebar(ctx: &egui::Context, props: SidebarProps<'_>) -> SidebarAction {
    let mut action = SidebarAction::default();
    let s = tr(props.lang);
    let ppp = ctx.pixels_per_point().max(0.5);
    let screen = ctx.content_rect();
    let panel_alpha = props.opacity_mul.clamp(0.0, 1.0);
    let glass_h = snap_px(
        (screen.height() - SIDEBAR_OUTER_INSET * 2.0).max(160.0),
        ppp,
    );
    let glass_min = pos2(
        snap_px(screen.left() + SIDEBAR_OUTER_INSET, ppp),
        snap_px(screen.top() + SIDEBAR_OUTER_INSET, ppp),
    );
    let collapse_sp_id = Id::new("motly_sidebar_collapse_sp");
    let focus_flag_id = Id::new("motly_sb_pending_search_focus");

    // Process keyboard (`Ctrl+F`, `Esc`) and click-outside dismissal BEFORE evaluating the
    // spring so those transitions begin sliding on Frame 0 with zero 1-frame click lag.
    let shortcut_focus = !props.now_playing_open
        && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F));
    if shortcut_focus {
        if *props.active_tab == NavTab::Search && *props.collapsed {
            ctx.memory_mut(|m| m.request_focus(Id::new("motly_search_page_input")));
        } else {
            if *props.collapsed {
                *props.collapsed = false;
                wake_sidebar_motion(ctx, &mut action);
            }
            ctx.data_mut(|d| d.insert_temp(focus_flag_id, true));
        }
    }
    if !*props.collapsed
        && !action.collapsed_changed
        && panel_alpha > 0.5
        && !egui::Popup::is_any_open(ctx)
        && !props.any_overlay_open
    {
        let prev_t = effective_prev_collapse_t(
            backdrop_effects_enabled(),
            crate::ui::spring::peek_f32(ctx, collapse_sp_id),
        );
        let prev_w = snap_px(
            egui::lerp(SIDEBAR_RAIL_W..=SIDEBAR_FULL_W, 1.0 - prev_t),
            ppp,
        );
        let prev_glass_rect = Rect::from_min_size(glass_min, vec2(prev_w, glass_h));
        let dock_top = screen.bottom() - crate::ui::player_bar::PLAYER_BAR_HEIGHT - 12.0;
        let dismissed = ctx.input(|i| {
            let esc = i.key_pressed(egui::Key::Escape) && !ctx.wants_keyboard_input();
            let clicked_outside = i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !prev_glass_rect.contains(p) && p.y < dock_top);
            esc || clicked_outside
        });
        if dismissed {
            *props.collapsed = true;
            wake_sidebar_motion(ctx, &mut action);
        }
    }

    let collapse_target = if *props.collapsed { 1.0 } else { 0.0 };
    let (t_raw, t_vel) = crate::ui::spring::spring_f32(
        ctx,
        collapse_sp_id,
        collapse_target,
        SIDEBAR_SPRING_STIFFNESS,
        SIDEBAR_SPRING_DAMPING,
        SIDEBAR_SPRING_POS_EPS,
    );
    let t = t_raw.clamp(0.0, 1.0);
    let expand_t = (1.0 - t).clamp(0.0, 1.0);
    action.animating |= (t_raw - collapse_target).abs() > SIDEBAR_SPRING_POS_EPS
        || t_vel.abs() > SIDEBAR_SPRING_VEL_EPS;

    // Snap dynamic width to the physical pixel grid so the GLSL glass bezel (`u_rect_px`)
    // and 2D egui strokes/clips step in 1:1 lockstep with zero slow-tail edge shimmer.
    let width = snap_px(egui::lerp(SIDEBAR_RAIL_W..=SIDEBAR_FULL_W, expand_t), ppp);
    let is_rail = t > 0.5;
    let label_t = ((expand_t - 0.08) / 0.92).clamp(0.0, 1.0);
    let label_alpha = label_t * label_t * (3.0 - 2.0 * label_t) * panel_alpha;

    let glass_rect = Rect::from_min_size(glass_min, vec2(width, glass_h));
    let full_expanded_rect = Rect::from_min_size(glass_min, vec2(SIDEBAR_FULL_W, glass_h));
    let (sidebar_order, glass_pass) = resolve_sidebar_layer_and_pass(
        *props.collapsed,
        t,
        props.any_modal_open,
        props.any_overlay_open,
        full_expanded_rect,
        props.player_bar_dock,
    );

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

            let inner = glass_rect.shrink2(vec2(SIDEBAR_INNER_PAD_X, SIDEBAR_INNER_PAD_Y));
            let panel_clip = glass_rect.shrink(1.5);
            let content_clip = glass_rect.shrink2(vec2(6.0, 2.0));
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            body.set_clip_rect(panel_clip);

            // Only expose frameless window drag in the empty trailing top-right header strip
            // once expanded so quick double-clicks on the fixed left menu toggle or brand mark
            // can never accidentally maximize the window.
            if expand_t > 0.85 {
                let drag_left = inner.left() + 174.0;
                let drag_right = (glass_rect.right() - 6.0).max(drag_left);
                if drag_right - drag_left >= 16.0 {
                    crate::ui::titlebar::drag_area(
                        &body,
                        Rect::from_min_max(
                            pos2(drag_left, glass_rect.top()),
                            pos2(
                                drag_right,
                                glass_rect.top() + crate::ui::titlebar::TITLEBAR_HEIGHT,
                            ),
                        ),
                        "sidebar",
                        props.frameless,
                    );
                }
            }

            // ── Header: Fixed Left Menu Toggle + Clipped Brand Reveal ────────
            let head_h = 34.0;
            let (head_rect, _) =
                body.allocate_exact_size(vec2(body.available_width(), head_h), Sense::hover());

            // Keep the hamburger toggle anchored at the exact rail spine (`+27px`) so users
            // can open and immediately cancel/collapse at the exact same pointer coordinate.
            let menu_center = pos2(head_rect.left() + SIDEBAR_RAIL_ICON_X, head_rect.center().y);
            let menu_rect = Rect::from_center_size(menu_center, vec2(34.0, 32.0));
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
                    .circle_filled(menu_center, 15.5, glass(0.10 * mh * panel_alpha));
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
                wake_sidebar_motion(ctx, &mut action);
            }

            if label_alpha > 0.02 {
                let brand_painter = body.painter().with_clip_rect(content_clip);
                let logo_c = pos2(
                    head_rect.left() + SIDEBAR_LABEL_X + 12.0,
                    head_rect.center().y,
                );
                let badge_r = Rect::from_center_size(logo_c, Vec2::splat(24.0));
                brand_painter.rect_filled(
                    badge_r,
                    CornerRadius::same(7),
                    with_alpha(props.accent, label_alpha),
                );
                paint_brand_mark(
                    &brand_painter,
                    logo_c,
                    8.0,
                    with_alpha(Color32::WHITE, label_alpha),
                );
                paint_text_cached(
                    ctx,
                    &brand_painter,
                    pos2(badge_r.right() + 9.0, head_rect.center().y),
                    Align2::LEFT_CENTER,
                    "MotlySCL",
                    bold(15.5),
                    with_alpha(ui_text_primary(), label_alpha),
                );
            }

            // ── Integrated Search Pill (Single Consistent TextEdit, Zero 86% Jump) ─
            let edit_id = Id::new("motly_search_input");
            if *props.collapsed {
                ctx.data_mut(|d| {
                    d.remove_temp::<bool>(focus_flag_id);
                });
                if ctx.memory(|m| m.has_focus(edit_id)) {
                    ctx.memory_mut(|m| m.surrender_focus(edit_id));
                }
            }

            let search_slot_h = snap_px(8.0 + 38.0 * expand_t, ppp);
            let (search_slot, _) = body
                .allocate_exact_size(vec2(body.available_width(), search_slot_h), Sense::hover());
            if label_alpha > 0.02 && search_slot.height() > 10.0 {
                let pill_rect = Rect::from_min_size(
                    pos2(search_slot.left(), search_slot.bottom() - 40.0),
                    vec2(search_slot.width(), 34.0),
                );
                let pill_clip = search_slot.intersect(content_clip);
                let pill_painter = body.painter().with_clip_rect(pill_clip);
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

                // Mount the exact same `TextEdit` at a fixed width across the entire reveal
                // (locking `.interactive(...)` while sliding) so typography and baseline
                // never swap or pop at `expand_t == 0.86`.
                let search_interactive = expand_t >= 0.88 && !*props.collapsed;
                let field_clicked = if search_interactive {
                    body.interact(pill_rect, Id::new("motly_search_pill"), Sense::click())
                        .on_hover_cursor(CursorIcon::Text)
                        .clicked()
                } else {
                    false
                };

                let clearable = !props.search_query.is_empty();
                let full_text_w = (SIDEBAR_FULL_INNER_W - 45.0).max(40.0);
                let text_rect = Rect::from_min_size(
                    pos2(pill_rect.left() + 13.0, pill_rect.top() + 5.0),
                    vec2(full_text_w, 24.0),
                );
                let text_clip = Rect::from_min_max(
                    pos2(pill_rect.left() + 10.0, pill_rect.top() + 2.0),
                    pos2(
                        (pill_rect.right() - 30.0).max(pill_rect.left() + 10.0),
                        pill_rect.bottom() - 2.0,
                    ),
                )
                .intersect(pill_clip);
                let mut edit_ui = body.new_child(
                    egui::UiBuilder::new()
                        .id_salt("motly_sb_search_edit_child")
                        .max_rect(text_rect),
                );
                edit_ui.set_clip_rect(text_clip);
                let edit = edit_ui.add(
                    egui::TextEdit::singleline(props.search_query)
                        .id(edit_id)
                        .interactive(search_interactive)
                        .desired_width(full_text_w)
                        .frame(false)
                        .font(regular(13.0))
                        .text_color(with_alpha(ui_text_primary(), label_alpha))
                        .hint_text(
                            egui::RichText::new(s.search_placeholder)
                                .font(regular(13.0))
                                .color(with_alpha(ui_text_muted(), label_alpha)),
                        ),
                );
                if search_interactive {
                    let wants_pending_focus = ctx.data_mut(|d| {
                        let v = d.get_temp::<bool>(focus_flag_id).unwrap_or(false);
                        if v {
                            d.remove_temp::<bool>(focus_flag_id);
                        }
                        v
                    });
                    if field_clicked || shortcut_focus || wants_pending_focus {
                        edit.request_focus();
                    }
                    if edit.lost_focus() && body.input(|i| i.key_pressed(egui::Key::Enter)) {
                        let q = props.search_query.trim().to_string();
                        if !q.is_empty() {
                            action.submit_search = Some(q);
                        }
                    }
                }

                // Anchor trailing search/clear icon to the fixed expanded right edge so it
                // glides cleanly into view instead of sliding across typed query text.
                let right_icon_c = pos2(
                    pill_rect.left() + SIDEBAR_FULL_INNER_W - 16.0,
                    pill_rect.center().y,
                );
                if props.search_busy {
                    paint_spinner(&pill_painter, right_icon_c, 6.0, props.time, props.accent);
                } else if clearable {
                    let mut x_hovered = false;
                    let mut x_clicked = false;
                    if search_interactive {
                        let xr = Rect::from_center_size(right_icon_c, Vec2::splat(22.0));
                        let xresp = body
                            .interact(xr, Id::new("motly_search_clear"), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(s.search_clear);
                        x_hovered = xresp.hovered();
                        x_clicked = xresp.clicked();
                    }
                    if x_hovered {
                        pill_painter.circle_filled(right_icon_c, 10.0, glass(0.12 * label_alpha));
                    }
                    paint_lucide(
                        ctx,
                        &pill_painter,
                        LUCIDE_X,
                        right_icon_c,
                        12.0,
                        with_alpha(ui_text_secondary(), label_alpha),
                    );
                    if x_clicked {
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
                    content_clip,
                    tab,
                    label,
                    badge,
                    selected,
                    is_rail,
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
            let update_h = snap_px(egui::lerp(38.0_f32..=48.0_f32, expand_t), ppp);
            let update_reserve = if props.available_update.is_some() {
                4.0 + update_h + spacing_y
            } else {
                0.0
            };
            let footer_divider_h = 11.0_f32;
            let footer_content_h = snap_px(egui::lerp(44.0_f32..=78.0_f32, t), ppp);
            let footer_total_h = footer_divider_h + footer_content_h;
            let bottom_reserve = spacing_y + update_reserve + footer_total_h;
            let list_h = (body.available_height() - bottom_reserve).max(0.0);

            body.allocate_ui(vec2(body.available_width(), list_h), |ui| {
                // Zero vertical gap between header slot and ScrollArea so collapsing `head_h`
                // all the way to `0.0px` never hits an 8px `item_spacing.y` cliff.
                ui.spacing_mut().item_spacing.y = 0.0;
                if !props.playlists.is_empty() {
                    let head_h = snap_px(18.0 * expand_t, ppp);
                    if head_h > 0.05 {
                        let (hdr_r, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), head_h),
                            Sense::hover(),
                        );
                        if label_alpha > 0.01 {
                            let hdr_painter =
                                ui.painter().with_clip_rect(hdr_r.intersect(content_clip));
                            paint_text_cached(
                                ctx,
                                &hdr_painter,
                                pos2(hdr_r.left() + 8.0, hdr_r.center().y),
                                Align2::LEFT_CENTER,
                                s.sidebar_playlists_header,
                                semibold(10.5),
                                with_alpha(ui_text_muted(), label_alpha),
                            );
                        }
                    }
                }

                let fixed_pl_tw = (SIDEBAR_FULL_INNER_W - SIDEBAR_LABEL_X - 6.0).max(40.0);
                ScrollArea::vertical()
                    .id_salt("motly_sidebar_playlists")
                    .auto_shrink([false, false])
                    .min_scrolled_height(0.0)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = spacing_y;
                        let scroll_clip = ui.clip_rect().intersect(content_clip);
                        for pl in props.playlists {
                            let selected = !props.now_playing_open
                                && *props.active_tab == NavTab::Playlists
                                && props.selected_playlist_id == Some(pl.id);
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 44.0),
                                Sense::hover(),
                            );
                            if !ui.is_rect_visible(rect) {
                                continue;
                            }
                            let mut resp = ui
                                .interact(
                                    rect,
                                    ui.id().with(("motly_sb_pl", pl.id)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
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

                            // Keep thumbnail locked to the exact rail icon spine (+27px).
                            let thumb = Rect::from_center_size(
                                pos2(rect.left() + SIDEBAR_RAIL_ICON_X, rect.center().y),
                                Vec2::splat(32.0),
                            );
                            paint_artwork(ui, props.artwork, pl.artwork_url.as_deref(), thumb, 8.0);

                            if label_alpha > 0.02 {
                                let tx = rect.left() + SIDEBAR_LABEL_X;
                                paint_clipped_elided(
                                    ui,
                                    scroll_clip,
                                    pos2(tx, rect.center().y - 15.0),
                                    &pl.title,
                                    semibold(12.5),
                                    with_alpha(
                                        if selected {
                                            props.accent
                                        } else {
                                            ui_text_primary()
                                        },
                                        label_alpha,
                                    ),
                                    fixed_pl_tw,
                                );
                                paint_clipped_elided(
                                    ui,
                                    scroll_clip,
                                    pos2(tx, rect.center().y + 2.0),
                                    &tracks_count(props.lang, pl.track_count),
                                    regular(11.0),
                                    with_alpha(ui_text_muted(), label_alpha),
                                    fixed_pl_tw,
                                );
                            }

                            if resp.clicked() {
                                action.open_playlist = Some(pl.id);
                            }
                        }
                    });
            });

            // ── Unified Update Pill/Banner (Zero Hard-Snap at t == 0.5) ──────
            if let Some(upd) = props.available_update {
                body.add_space(4.0);
                let (ur, _) = body
                    .allocate_exact_size(vec2(body.available_width(), update_h), Sense::hover());
                let title_txt = update_available_label(props.lang, &upd.tag);
                let mut uresp = body
                    .interact(ur, body.id().with("upd_open"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if is_rail {
                    uresp = uresp.on_hover_text(&title_txt);
                }

                let close_center = pos2(ur.left() + SIDEBAR_FULL_INNER_W - 15.0, ur.top() + 15.0);
                let mut x_hovered = false;
                let mut x_clicked = false;
                if expand_t > 0.72 {
                    let close_rect = Rect::from_center_size(close_center, Vec2::splat(20.0));
                    let xresp = body
                        .interact(close_rect, body.id().with("upd_dismiss"), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.update_dismiss_tip);
                    x_hovered = xresp.hovered();
                    x_clicked = xresp.clicked();
                }

                let uh = ease_out_cubic(anim_bool(
                    ctx,
                    uresp.id.with("h"),
                    uresp.hovered() && !x_hovered,
                    0.14,
                ));
                let pill_inset = egui::lerp(0.0_f32..=3.0_f32, t);
                let card_rect = ur.shrink2(vec2(pill_inset, 1.0));
                body.painter().rect_filled(
                    card_rect,
                    CornerRadius::same(12),
                    with_alpha(props.accent, (0.15 + 0.11 * uh) * panel_alpha),
                );
                body.painter().rect_stroke(
                    card_rect,
                    CornerRadius::same(12),
                    Stroke::new(
                        1.0_f32,
                        with_alpha(props.accent, (0.34 + 0.20 * uh) * panel_alpha),
                    ),
                    StrokeKind::Inside,
                );

                // Keep the leading ↑ update glyph anchored on the +27px rail spine in both
                // rail and expanded states so the card expands smoothly without snapping at 50%.
                let arrow_c = pos2(ur.left() + SIDEBAR_RAIL_ICON_X, ur.center().y);
                paint_text_cached(
                    ctx,
                    body.painter(),
                    arrow_c,
                    Align2::CENTER_CENTER,
                    "↑",
                    bold(15.0),
                    with_alpha(props.accent, panel_alpha),
                );

                if label_alpha > 0.02 {
                    let text_a = label_alpha * panel_alpha;
                    let upd_clip = ur.intersect(content_clip);
                    let fixed_upd_tw = (SIDEBAR_FULL_INNER_W - SIDEBAR_LABEL_X - 28.0).max(40.0);
                    paint_clipped_elided(
                        &body,
                        upd_clip,
                        pos2(ur.left() + SIDEBAR_LABEL_X, ur.top() + 7.0),
                        &title_txt,
                        semibold(11.5),
                        with_alpha(ui_text_primary(), text_a),
                        fixed_upd_tw,
                    );
                    paint_clipped_elided(
                        &body,
                        upd_clip,
                        pos2(ur.left() + SIDEBAR_LABEL_X, ur.top() + 24.0),
                        s.update_now_btn,
                        bold(11.5),
                        with_alpha(props.accent, text_a),
                        fixed_upd_tw,
                    );
                    let upd_painter = body.painter().with_clip_rect(upd_clip);
                    if x_hovered {
                        upd_painter.circle_filled(close_center, 9.5, glass(0.14 * panel_alpha));
                    }
                    let xh = if x_hovered { 1.0 } else { 0.65 };
                    paint_lucide(
                        ctx,
                        &upd_painter,
                        LUCIDE_X,
                        close_center,
                        11.0,
                        with_alpha(ui_text_secondary(), xh * text_a),
                    );
                }

                if x_clicked {
                    action.dismiss_update_tag = Some(upd.tag.clone());
                } else if uresp.clicked() {
                    action.open_update_url = Some(upd.release_url.clone());
                }
            }

            // ── Pinned Account Profile & Settings Footer ─────────────────────
            // Allocate one exact footer box anchored flush to `inner.bottom()` so neither
            // rail nor expanded controls ever overflow into the outer 26px glass corner radius.
            let (foot_box, _) = body
                .allocate_exact_size(vec2(body.available_width(), footer_total_h), Sense::hover());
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

            // Smoothly glide the Settings gear button from the centered rail pill (`+27px`)
            // to the bottom-right circular icon (`right - 16px`), avoiding any t == 0.5 jump.
            let gear_c = pos2(
                egui::lerp(
                    (foot_r.left() + SIDEBAR_RAIL_ICON_X)
                        ..=(foot_r.right() - 16.0).max(foot_r.left() + SIDEBAR_RAIL_ICON_X),
                    expand_t,
                ),
                foot_r.bottom() - egui::lerp(19.0_f32..=22.0_f32, expand_t),
            );
            let gear_w = egui::lerp(32.0_f32..=foot_r.width().min(54.0), t);
            let gear_h = egui::lerp(32.0_f32..=38.0_f32, t);
            let gear_r = egui::lerp(12.0_f32..=16.0_f32, expand_t);
            let gear_rect = Rect::from_center_size(gear_c, vec2(gear_w, gear_h));

            // Keep account avatar locked horizontally on the +27px rail spine in both states.
            let av_c = pos2(
                foot_r.left() + SIDEBAR_RAIL_ICON_X,
                foot_r.top() + egui::lerp(18.0_f32..=22.0_f32, expand_t),
            );
            let acc_right = egui::lerp(
                (av_c.x + 17.0)..=(gear_rect.left() - 6.0).max(av_c.x + 17.0),
                expand_t,
            );
            let acc_rect = Rect::from_min_max(
                pos2(foot_r.left(), (av_c.y - 18.0).max(foot_r.top())),
                pos2(acc_right, (av_c.y + 18.0).min(foot_r.bottom())),
            );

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
                let tx = foot_r.left() + SIDEBAR_LABEL_X;
                let fixed_acc_tw = (SIDEBAR_FULL_INNER_W - SIDEBAR_LABEL_X - 44.0).max(40.0);
                let acc_clip = Rect::from_min_max(
                    pos2(tx, foot_r.top()),
                    pos2((gear_rect.left() - 4.0).max(tx), foot_r.bottom()),
                )
                .intersect(content_clip);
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
                paint_clipped_elided(
                    &body,
                    acc_clip,
                    pos2(tx, av_c.y - 14.5),
                    name,
                    semibold(12.5),
                    with_alpha(ui_text_primary(), label_alpha),
                    fixed_acc_tw,
                );
                paint_clipped_elided(
                    &body,
                    acc_clip,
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
                    fixed_acc_tw,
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
                let bar_a = t * t * panel_alpha;
                if bar_a > 0.02 {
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

    action
}

fn paint_account_avatar(
    ui: &Ui,
    center: Pos2,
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
            with_alpha(
                lerp_color(accent, Color32::BLACK, 0.25 - 0.10 * hover),
                alpha,
            ),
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
        paint_text_cached(
            ui.ctx(),
            ui.painter(),
            center,
            Align2::CENTER_CENTER,
            &ch,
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
    content_clip: Rect,
    tab: NavTab,
    label: &str,
    badge: Option<usize>,
    selected: bool,
    is_rail: bool,
    label_alpha: f32,
    panel_alpha: f32,
    accent: Color32,
) -> bool {
    // Allocate geometry with hover sense and bind interaction to a stable per-tab ID so
    // conditional sibling widgets (e.g. Search TextEdit) can NEVER shift nav auto-IDs and
    // flash the adjacent icon's accent state when collapsing or expanding.
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let row_id = ui.id().with(("motly_sb_nav", tab as u8));
    let mut resp = ui
        .interact(rect, row_id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if is_rail {
        resp = resp.on_hover_text(label);
    }

    let h = ease_out_cubic(anim_bool(ui.ctx(), row_id.with("h"), resp.hovered(), 0.14));
    let s = ease_out_cubic(anim_bool(ui.ctx(), row_id.with("s"), selected, 0.18));

    if !selected && h > 0.01 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(12), glass(0.065 * h * panel_alpha));
    }

    // Anchor icon on the fixed +27px rail spine so nav icons never drift horizontally.
    let icon_center = pos2(rect.left() + SIDEBAR_RAIL_ICON_X, rect.center().y);
    let icon_col = with_alpha(
        lerp_color(
            lerp_color(ui_text_secondary(), ui_text_primary(), h),
            accent,
            s,
        ),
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
        let text_painter = ui.painter().with_clip_rect(content_clip);
        let fg = lerp_color(ui_text_secondary(), ui_text_primary(), (h + s).min(1.0));
        paint_text_cached(
            ui.ctx(),
            &text_painter,
            pos2(rect.left() + SIDEBAR_LABEL_X, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if selected {
                semibold(14.0)
            } else {
                regular(14.0)
            },
            with_alpha(fg, label_alpha),
        );

        // Anchor badge to the fixed expanded right edge so it never slides over the tab label.
        if let Some(count) = badge {
            let count_str = count.to_string();
            paint_text_cached(
                ui.ctx(),
                &text_painter,
                pos2(rect.left() + SIDEBAR_FULL_INNER_W - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                &count_str,
                regular(11.5),
                with_alpha(ui_text_muted(), label_alpha),
            );
        }
    }

    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::glass_gl::GlassPass;

    #[test]
    fn sidebar_layer_and_pass_stay_constant_across_full_expand_and_collapse_flight() {
        // Default 1180x760 window: Player Bar starts at x=201, so expanded Sidebar (right=268)
        // intersects Player Bar. Pass MUST remain Foreground across the entire flight (even at
        // width=76px before the 63% crossover) to prevent a mid-slide FBO blur hitch & flash.
        let full_rect = Rect::from_min_size(pos2(12.0, 12.0), vec2(SIDEBAR_FULL_W, 736.0));
        let default_dock = Rect::from_min_size(pos2(201.0, 678.0), vec2(880.0, 68.0));

        // Settled rail keeps constant `Order::Foreground` when no overlay is open (eliminating
        // LayerId churn on open/close) and drops behind overlays (`Order::Middle`) when open.
        assert_eq!(
            resolve_sidebar_layer_and_pass(true, 1.0, false, false, full_rect, default_dock),
            (egui::Order::Foreground, GlassPass::Middle)
        );
        assert_eq!(
            resolve_sidebar_layer_and_pass(true, 1.0, false, true, full_rect, default_dock),
            (egui::Order::Middle, GlassPass::Middle)
        );
        for &(collapsed, t) in &[
            (false, 0.99),
            (false, 0.75),
            (false, 0.37),
            (false, 0.0),
            (true, 0.50),
            (true, 0.99),
        ] {
            assert_eq!(
                resolve_sidebar_layer_and_pass(collapsed, t, false, false, full_rect, default_dock),
                (egui::Order::Foreground, GlassPass::Foreground),
                "layer/pass must not flip mid-flight (collapsed={collapsed}, t={t})"
            );
        }

        // Wide 1600x900 window: Player Bar starts far right (x=411 > 268), so expanded Sidebar
        // reuses Middle glass FBO for the entire flight unless a modal scrim is open.
        let wide_dock = Rect::from_min_size(pos2(411.0, 818.0), vec2(880.0, 68.0));
        assert_eq!(
            resolve_sidebar_layer_and_pass(false, 0.5, false, false, full_rect, wide_dock),
            (egui::Order::Foreground, GlassPass::Middle)
        );
        assert_eq!(
            resolve_sidebar_layer_and_pass(false, 0.5, true, true, full_rect, wide_dock),
            (egui::Order::Foreground, GlassPass::Foreground)
        );
    }

    #[test]
    fn snap_px_aligns_to_physical_pixel_grid() {
        assert_eq!(snap_px(74.3, 1.0), 74.0);
        assert_eq!(snap_px(74.6, 1.0), 75.0);
        assert_eq!(snap_px(74.4, 2.0), 74.5);
        assert!((snap_px(74.1, 1.25) - 74.4).abs() < 1e-5);
    }

    #[test]
    fn effective_prev_collapse_t_ignores_stale_spring_when_effects_disabled() {
        assert_eq!(effective_prev_collapse_t(true, Some(0.6)), 0.6);
        assert_eq!(effective_prev_collapse_t(true, None), 0.0);
        // With backdrop effects off, `spring_f32` snaps directly to target without updating
        // `ctx.data`; clicking inside the expanded sidebar must use `0.0`, never stale `1.0`.
        assert_eq!(effective_prev_collapse_t(false, Some(1.0)), 0.0);
    }

    #[test]
    fn sidebar_fixed_spine_and_inner_width_invariants_prevent_overlap() {
        assert_eq!(SIDEBAR_FULL_INNER_W, 236.0);
        assert_eq!(SIDEBAR_RAIL_ICON_X, 27.0);
        const {
            assert!(SIDEBAR_LABEL_X > SIDEBAR_RAIL_ICON_X + 18.0);
            assert!(SIDEBAR_FULL_INNER_W - SIDEBAR_LABEL_X >= 180.0);
        }
    }
}
