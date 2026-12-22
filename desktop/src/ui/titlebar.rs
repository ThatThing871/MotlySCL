// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! `ytm-rs`-style frameless integrated titlebar: draggable top bar, double-click
//! maximize/restore, 8-way edge resizing, and sleek top-right window controls.

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(target_os = "windows"))]
use egui::{CursorIcon, ResizeDirection};
use egui::{
    pos2, vec2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    ViewportCommand,
};

use crate::i18n::{tr, Language};
use crate::ui::icons::{paint_lucide, LUCIDE_PIP};
use crate::ui::theme::{
    anim_bool, glass, is_light_theme, lerp_color, ui_text_primary, ui_text_secondary,
    TEXT_SECONDARY,
};
use crate::ui::widgets::soft_shadow;

static WINDOW_MAXIMIZED: AtomicBool = AtomicBool::new(false);

pub fn set_window_maximized(val: bool) {
    WINDOW_MAXIMIZED.store(val, Ordering::Release);
}

pub fn is_window_maximized() -> bool {
    WINDOW_MAXIMIZED.load(Ordering::Acquire)
}

pub const TITLEBAR_HEIGHT: f32 = 54.0;
const BTN_W: f32 = 36.0;
const BTN_H: f32 = 28.0;
const BTN_GAP: f32 = 3.0;
#[cfg(not(target_os = "windows"))]
const EDGE: f32 = 8.0;
#[cfg(not(target_os = "windows"))]
const CORNER: f32 = 20.0;

/// Width reserved at the top-right corner for the custom floating window controls pill.
pub fn right_controls_width(frameless: bool) -> f32 {
    if frameless {
        4.0 * BTN_W + 3.0 * BTN_GAP + 20.0
    } else {
        0.0
    }
}

/// Interactive drag & double-click-maximize strip for the top of the window.
/// Must be registered BEFORE clickable widgets sitting on top of the strip.
pub fn drag_area(ui: &Ui, rect: Rect, id_salt: &str, frameless: bool) {
    if !frameless {
        return;
    }
    let resp = ui.interact(rect, Id::new(("motly_tb_drag", id_salt)), Sense::click());
    let pressed_key = resp.id.with("pressed");
    let (pressed, down, dragging) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.is_decidedly_dragging(),
        )
    });
    if pressed {
        let here = resp.is_pointer_button_down_on();
        ui.ctx().data_mut(|d| d.insert_temp(pressed_key, here));
    } else if !down {
        ui.ctx().data_mut(|d| d.remove::<bool>(pressed_key));
    }
    if resp.double_clicked() {
        let max = is_window_maximized();
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
    } else if down
        && dragging
        && ui
            .ctx()
            .data_mut(|d| d.remove_temp::<bool>(pressed_key))
            .unwrap_or(false)
    {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// Renders sleek custom (optional miniplayer +) minimize / maximize-restore / close buttons
/// in a PureTune-style floating pill over the foreground layer.
/// Returns `true` when the optional top-right Miniplayer button is clicked.
pub fn render_window_controls(
    ctx: &egui::Context,
    frameless: bool,
    now_playing_open: bool,
    enable_miniplayer: bool,
    lang: Language,
) -> bool {
    if !frameless {
        return false;
    }
    let mut toggle_miniplayer = false;
    let s = tr(lang);
    let screen = ctx.content_rect();
    let maximized = is_window_maximized();
    let show_mini = enable_miniplayer && !now_playing_open;
    let btn_count = if show_mini { 4.0 } else { 3.0 };
    let total_w = btn_count * BTN_W + (btn_count - 1.0) * BTN_GAP + 14.0;
    let notch_h = BTN_H + 8.0;
    let inset = 12.0;
    let notch_rect = Rect::from_min_max(
        pos2(screen.right() - total_w - inset, screen.top() + inset),
        pos2(screen.right() - inset, screen.top() + inset + notch_h),
    );

    let light = is_light_theme() && !now_playing_open;

    egui::Area::new(Id::new("motly_window_controls"))
        .order(egui::Order::Foreground)
        .fixed_pos(notch_rect.min)
        .movable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            ui.allocate_rect(notch_rect, Sense::hover());
            let p = ui.painter();
            let pill_cr = CornerRadius::same(18);
            if !now_playing_open {
                if light {
                    soft_shadow(p, notch_rect, 18.0, 10.0, 0.10);
                    p.rect_filled(
                        notch_rect,
                        pill_cr,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 234),
                    );
                    p.rect_stroke(
                        notch_rect,
                        pill_cr,
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(18, 22, 34, 24)),
                        StrokeKind::Inside,
                    );
                } else {
                    p.rect_filled(
                        notch_rect,
                        pill_cr,
                        Color32::from_rgba_unmultiplied(24, 26, 36, 176),
                    );
                    p.rect_stroke(
                        notch_rect,
                        pill_cr,
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 34)),
                        StrokeKind::Inside,
                    );
                }
            }

            let start_x = notch_rect.left() + 7.0;
            let top_y = notch_rect.top() + 4.0;
            let mini_tip = crate::i18n::keys(match lang {
                Language::Vietnamese => "Chế độ Miniplayer (Ctrl+M)",
                Language::German => "Miniplayer (Ctrl+M)",
                Language::Russian => "Мини-плеер (Ctrl+M)",
                Language::Spanish => "Minireproductor (Ctrl+M)",
                Language::ChineseSimplified => "迷你播放器 (Ctrl+M)",
                Language::English => "Miniplayer (Ctrl+M)",
            });

            let mut specs: Vec<(BtnKind, &str)> = Vec::with_capacity(4);
            if show_mini {
                specs.push((BtnKind::Miniplayer, mini_tip.as_ref()));
            }
            specs.push((BtnKind::Minimize, s.win_minimize));
            specs.push(if maximized {
                (BtnKind::Restore, s.win_restore)
            } else {
                (BtnKind::Maximize, s.win_maximize)
            });
            specs.push((BtnKind::Close, s.win_close));

            let base_fg = if now_playing_open {
                TEXT_SECONDARY
            } else {
                ui_text_secondary()
            };
            let active_fg = if now_playing_open {
                Color32::WHITE
            } else {
                ui_text_primary()
            };

            for (idx, (kind, tip)) in specs.into_iter().enumerate() {
                let r = Rect::from_min_size(
                    pos2(start_x + idx as f32 * (BTN_W + BTN_GAP), top_y),
                    vec2(BTN_W, BTN_H),
                );
                let resp = ui
                    .interact(r, Id::new(("motly_win_btn", kind as u8)), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tip);
                let h = anim_bool(ctx, resp.id.with("h"), resp.hovered(), 0.10);
                let down = resp.is_pointer_button_down_on();

                let fg = if kind == BtnKind::Close {
                    let red = if down {
                        Color32::from_rgb(0xB8, 0x0F, 0x1D)
                    } else {
                        Color32::from_rgb(0xE8, 0x11, 0x23)
                    };
                    if h > 0.01 {
                        p.rect_filled(r, CornerRadius::same(12), red.gamma_multiply(h));
                    }
                    lerp_color(base_fg, Color32::WHITE, h)
                } else {
                    if h > 0.01 {
                        let hover_bg = if now_playing_open {
                            Color32::from_rgba_unmultiplied(
                                255,
                                255,
                                255,
                                (if down { 42.0 } else { 28.0 } * h) as u8,
                            )
                        } else {
                            glass(if down { 0.16 } else { 0.10 } * h)
                        };
                        p.rect_filled(r, CornerRadius::same(12), hover_bg);
                    }
                    lerp_color(base_fg, active_fg, h)
                };

                let px = 1.0 / ctx.pixels_per_point();
                let snap = |pt: Pos2| {
                    pos2(
                        (pt.x / px).round() * px + px * 0.5,
                        (pt.y / px).round() * px + px * 0.5,
                    )
                };
                let c = snap(r.center());
                let stroke = Stroke::new(1.15_f32, fg);
                match kind {
                    BtnKind::Miniplayer => {
                        paint_lucide(ctx, p, LUCIDE_PIP, r.center(), 14.0, fg);
                    }
                    BtnKind::Minimize => {
                        p.line_segment([c + vec2(-5.0, 0.5), c + vec2(5.0, 0.5)], stroke);
                    }
                    BtnKind::Maximize => {
                        p.rect_stroke(
                            Rect::from_center_size(c, vec2(9.5, 9.5)),
                            CornerRadius::same(2),
                            stroke,
                            StrokeKind::Middle,
                        );
                    }
                    BtnKind::Restore => {
                        p.rect_stroke(
                            Rect::from_center_size(c + vec2(-1.2, 1.2), vec2(7.5, 7.5)),
                            CornerRadius::same(1),
                            stroke,
                            StrokeKind::Middle,
                        );
                        let back = Rect::from_center_size(c + vec2(1.2, -1.2), vec2(7.5, 7.5));
                        p.line_segment(
                            [pos2(back.left() + 2.0, back.top()), back.right_top()],
                            stroke,
                        );
                        p.line_segment(
                            [back.right_top(), pos2(back.right(), back.bottom() - 2.0)],
                            stroke,
                        );
                    }
                    BtnKind::Close => {
                        p.line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, 4.5)], stroke);
                        p.line_segment([c + vec2(-4.5, 4.5), c + vec2(4.5, -4.5)], stroke);
                    }
                }

                if resp.clicked() {
                    match kind {
                        BtnKind::Miniplayer => toggle_miniplayer = true,
                        BtnKind::Minimize => {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true))
                        }
                        BtnKind::Maximize => {
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(true))
                        }
                        BtnKind::Restore => {
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(false))
                        }
                        BtnKind::Close => ctx.send_viewport_cmd(ViewportCommand::Close),
                    }
                }
            }
        });

    toggle_miniplayer
}

/// Invisible 8-way resize hit borders around a frameless window (disabled when maximized).
/// On Windows, `win_frameless::frameless_wndproc` handles native `WM_NCHITTEST` border resizing
/// and Aero Snap directly so cursor icons never flicker or fight.
#[cfg_attr(target_os = "windows", allow(unused_variables))]
pub fn handle_resize_edges(ctx: &egui::Context, frameless: bool) {
    #[cfg(not(target_os = "windows"))]
    {
        if !frameless {
            return;
        }
    if is_window_maximized() {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let s = ctx.content_rect();
    let left = pos.x < s.left() + EDGE;
    let right = pos.x > s.right() - EDGE;
    let top = pos.y < s.top() + EDGE;
    let bottom = pos.y > s.bottom() - EDGE;
    let near_left = pos.x < s.left() + CORNER;
    let near_right = pos.x > s.right() - CORNER;
    let near_top = pos.y < s.top() + CORNER;
    let near_bottom = pos.y > s.bottom() - CORNER;

    let dir = match (left, right, top, bottom) {
        (true, _, true, _) | (true, _, _, _) if near_top && left => {
            Some(ResizeDirection::NorthWest)
        }
        (_, true, true, _) | (_, true, _, _) if near_top && right => {
            Some(ResizeDirection::NorthEast)
        }
        (true, _, _, true) | (true, _, _, _) if near_bottom && left => {
            Some(ResizeDirection::SouthWest)
        }
        (_, true, _, true) | (_, true, _, _) if near_bottom && right => {
            Some(ResizeDirection::SouthEast)
        }
        (_, _, true, _) if near_left => Some(ResizeDirection::NorthWest),
        (_, _, true, _) if near_right => Some(ResizeDirection::NorthEast),
        (_, _, _, true) if near_left => Some(ResizeDirection::SouthWest),
        (_, _, _, true) if near_right => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    };

    if let Some(dir) = dir {
        let cursor = match dir {
            ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
            ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        };
        ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum BtnKind {
    Miniplayer = 0,
    Minimize = 1,
    Maximize = 2,
    Restore = 3,
    Close = 4,
}
