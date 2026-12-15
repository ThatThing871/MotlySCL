// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! SoundCloud Web-style horizontal Discover shelves (`<` / `>` carousel controls,
//! borderless square artwork cards, and 2D horizontal+vertical viewport culling).

use egui::scroll_area::ScrollBarVisibility;
use egui::{
    pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::artwork::ArtworkCache;
use crate::ui::icons::paint_play;
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, regular, shade, with_alpha, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use crate::ui::widgets::{paint_artwork, text_elided};

pub const SHELF_CARD_W: f32 = 172.0;
pub const SHELF_CARD_GAP: f32 = 16.0;
const SHELF_VIEWPORT_BUFFER_Y: f32 = 220.0;

fn paint_chevron(painter: &egui::Painter, center: Pos2, size: f32, right: bool, color: Color32) {
    let dx = if right { size * 0.45 } else { -size * 0.45 };
    let stroke = Stroke::new(1.9_f32, color);
    painter.line_segment(
        [
            pos2(center.x - dx * 0.5, center.y - size * 0.72),
            pos2(center.x + dx, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x + dx, center.y),
            pos2(center.x - dx * 0.5, center.y + size * 0.72),
        ],
        stroke,
    );
}

fn shelf_arrow_button(
    ui: &mut Ui,
    id: Id,
    center: Pos2,
    right: bool,
    accent: Color32,
) -> bool {
    let btn_sz = 34.0;
    let rect = Rect::from_center_size(center, Vec2::splat(btn_sz));
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() {
        with_alpha(Color32::from_rgb(20, 22, 30), 0.96)
    } else {
        shade(0.76)
    };
    ui.painter().circle_filled(center, btn_sz * 0.5, fill);
    ui.painter().circle_stroke(
        center,
        btn_sz * 0.5,
        Stroke::new(
            1.0_f32,
            if resp.hovered() {
                with_alpha(accent, 0.7)
            } else {
                glass(0.18)
            },
        ),
    );
    paint_chevron(ui.painter(), center, 6.5, right, Color32::WHITE);
    resp.clicked()
}

/// Renders a horizontal SoundCloud Web-style shelf with a bold section title, optional
/// subtitle, hidden scrollbar, and floating `<` / `>` navigation buttons on overflow.
pub fn render_horizontal_shelf<R>(
    ui: &mut Ui,
    shelf_id: impl std::hash::Hash + Copy,
    title: &str,
    subtitle: Option<&str>,
    accent: Color32,
    add_cards: impl FnOnce(&mut Ui) -> R,
) -> R {
    ui.label(
        egui::RichText::new(title)
            .font(bold(18.5))
            .color(TEXT_PRIMARY),
    );
    if let Some(sub) = subtitle {
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(sub)
                .font(regular(12.5))
                .color(TEXT_SECONDARY),
        );
    }
    ui.add_space(10.0);

    let pending_key = Id::new(("motly_shelf_target_x", shelf_id));
    let target_x = ui.ctx().data_mut(|d| d.remove_temp::<f32>(pending_key));

    let mut sa = ScrollArea::horizontal()
        .id_salt(("motly_shelf_scroll", shelf_id))
        .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, true]);
    if let Some(x) = target_x {
        sa = sa.horizontal_scroll_offset(x);
    }

    let out = sa.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SHELF_CARD_GAP;
            add_cards(ui)
        })
        .inner
    });

    let scroll_x = out.state.offset.x;
    let max_scroll = (out.content_size.x - out.inner_rect.width()).max(0.0);
    let step = (SHELF_CARD_W + SHELF_CARD_GAP) * 3.0;
    let arrow_y = out.inner_rect.top() + SHELF_CARD_W * 0.5;

    if max_scroll > 4.0 {
        if scroll_x > 4.0
            && shelf_arrow_button(
                ui,
                Id::new(("motly_shelf_prev", shelf_id)),
                pos2(out.inner_rect.left() + 20.0, arrow_y),
                false,
                accent,
            )
        {
            let next_x = (scroll_x - step).max(0.0);
            ui.ctx().data_mut(|d| d.insert_temp(pending_key, next_x));
            ui.ctx().request_repaint();
        }
        if scroll_x + 4.0 < max_scroll
            && shelf_arrow_button(
                ui,
                Id::new(("motly_shelf_next", shelf_id)),
                pos2(out.inner_rect.right() - 20.0, arrow_y),
                true,
                accent,
            )
        {
            let next_x = (scroll_x + step).min(max_scroll);
            ui.ctx().data_mut(|d| d.insert_temp(pending_key, next_x));
            ui.ctx().request_repaint();
        }
    }

    ui.add_space(22.0);
    out.inner
}

/// Renders a clean borderless SoundCloud Web-style square artwork card with 2-line title +
/// subtitle underneath and 2D viewport culling (zero artwork fetches/textures offscreen).
/// Returns `(open_clicked, play_clicked, card_response)`.
#[allow(clippy::too_many_arguments)]
pub fn web_shelf_card(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    title: &str,
    subtitle: &str,
    artwork_url: Option<&str>,
    is_active: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
) -> (bool, bool, egui::Response) {
    let art_sz = width;
    let card_h = art_sz + 48.0;
    let (card_r, resp) = ui.allocate_exact_size(vec2(width, card_h), Sense::click());

    // Strict 2D culling (1 buffered card horizontally + 1 row vertically) so offscreen
    // shelf cards allocate 0 bytes in ArtworkCache.
    if !ui.is_rect_visible(card_r.expand2(vec2(width + SHELF_CARD_GAP, SHELF_VIEWPORT_BUFFER_Y))) {
        return (false, false, resp);
    }

    let art_r = Rect::from_min_size(card_r.min, Vec2::splat(art_sz));
    paint_artwork(ui, artwork, artwork_url, art_r, 8.0);

    if !ui.is_rect_visible(card_r) {
        return (false, false, resp);
    }

    let id = ui.id().with(id_salt);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let play_c = pos2(art_r.right() - 22.0, art_r.bottom() - 22.0);
    let play_hit = Rect::from_center_size(play_c, Vec2::splat(36.0));
    let play_resp = ui
        .interact(play_hit, id.with("play"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered() || play_resp.hovered();
    let h = ease_out_cubic(anim_bool(ui.ctx(), id.with("h"), hovered, 0.14));

    if h > 0.02 {
        ui.painter()
            .rect_filled(art_r, CornerRadius::same(8), shade(0.16 * h));
    }
    if is_active {
        ui.painter().rect_stroke(
            art_r,
            CornerRadius::same(8),
            Stroke::new(1.5_f32, with_alpha(accent, 0.85)),
            StrokeKind::Inside,
        );
    } else if h > 0.02 {
        ui.painter().rect_stroke(
            art_r,
            CornerRadius::same(8),
            Stroke::new(1.0_f32, glass(0.14 * h)),
            StrokeKind::Inside,
        );
    }

    if is_active || h > 0.04 {
        let a = if is_active { 0.96 } else { h };
        ui.painter().circle_filled(play_c, 17.5, shade(0.32 * a));
        ui.painter()
            .circle_filled(play_c, 16.5 * (0.92 + 0.08 * a), with_alpha(accent, 0.96 * a));
        paint_play(
            ui.painter(),
            play_c + vec2(1.0, 0.0),
            7.0,
            with_alpha(Color32::WHITE, a),
        );
    }

    let title_y = art_r.bottom() + 8.0;
    let title_col = if is_active { accent } else { TEXT_PRIMARY };
    text_elided(ui, pos2(card_r.left(), title_y), title, bold(13.5), title_col, width);
    text_elided(
        ui,
        pos2(card_r.left(), title_y + 19.0),
        subtitle,
        regular(12.0),
        TEXT_SECONDARY,
        width,
    );

    let play = play_resp.clicked();
    let open = resp.clicked() && !play;
    (open, play, resp)
}
