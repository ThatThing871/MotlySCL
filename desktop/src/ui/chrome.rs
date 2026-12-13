// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Window backdrop painting and transient foreground toast rendering for [`MotlyApp`].

use super::*;

const TOAST_LIFETIME_SECS: f64 = 4.0;

impl MotlyApp {
    pub(super) fn paint_backdrop(
        &mut self,
        ctx: &egui::Context,
        now: f64,
        is_playing: bool,
        window_focused: bool,
        current_art_url: Option<&str>,
        now_playing_t: f32,
    ) -> bool {
        if !self.config.enable_backdrop_effects {
            self.backdrop.release_texture();
            self.last_frame_time = now;
            let screen = ctx.content_rect();
            let bg_painter = ctx.layer_painter(egui::LayerId::background());
            let bg_col = if self.config.backdrop_style == BackdropStyle::Oled {
                egui::Color32::BLACK
            } else {
                BG_BASE
            };
            bg_painter.rect_filled(screen, 0.0, bg_col);
            return false;
        }
        let dt = (now - self.last_frame_time).clamp(0.0, 0.1);
        self.last_frame_time = now;

        let animated =
            self.config.backdrop_style == BackdropStyle::Kawarp && is_playing && window_focused;
        if animated {
            self.bg_time += dt;
        }

        let palette = self
            .artwork
            .palette_for(current_art_url)
            .unwrap_or_else(ArtworkPalette::idle);

        let screen = ctx.content_rect();
        let bg_painter = ctx.layer_painter(egui::LayerId::background());
        let brightness = self.config.bg_brightness;

        match self.config.backdrop_style {
            BackdropStyle::Kawarp | BackdropStyle::StaticCover => {
                let is_anim = animated;
                self.backdrop.paint(
                    ctx,
                    &bg_painter,
                    screen,
                    palette,
                    self.bg_time,
                    dt,
                    now,
                    is_anim,
                    brightness,
                    now_playing_t,
                )
            }
            BackdropStyle::AmbientGlow => {
                self.backdrop.release_texture();
                ambient_backdrop(&bg_painter, screen, self.accent_color, brightness);
                false
            }
            BackdropStyle::SolidDark => {
                self.backdrop.release_texture();
                bg_painter.rect_filled(screen, 0.0, BG_BASE);
                false
            }
            BackdropStyle::Oled => {
                self.backdrop.release_texture();
                bg_painter.rect_filled(screen, 0.0, egui::Color32::BLACK);
                false
            }
        }
    }

    pub(super) fn render_toast(&mut self, ctx: &egui::Context, now: f64) -> bool {
        let Some(ref toast) = self.toast else {
            return false;
        };
        let age = now - toast.created_at;
        if age >= TOAST_LIFETIME_SECS {
            self.toast = None;
            return false;
        }
        let fade_in = (age / 0.16).clamp(0.0, 1.0) as f32;
        let fade_out = ((TOAST_LIFETIME_SECS - age) / 0.32).clamp(0.0, 1.0) as f32;
        let alpha = fade_in.min(fade_out);

        let dot_col = match toast.kind {
            ToastKind::Info => self.accent_color,
            ToastKind::Success => GREEN_GO,
            ToastKind::Error => ERROR_RED,
        };

        let screen = ctx.content_rect();
        let over = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("motly_toast"),
        ));
        let max_w = (screen.width() * 0.45).clamp(200.0, 420.0);
        let text_width = max_w - 34.0;
        let font = semibold(12.5);
        let text = display_text::wrapped_display_text(ctx, &toast.message, &font, text_width);
        let mut job = egui::text::LayoutJob::single_section(
            text,
            egui::text::TextFormat::simple(font, with_alpha(TEXT_PRIMARY, alpha)),
        );
        job.wrap.max_width = text_width;
        let galley = ctx.fonts_mut(|f| f.layout_job(job));
        let box_size = galley.size() + egui::vec2(34.0, 18.0);
        let rect = egui::Rect::from_min_size(
            egui::pos2(
                screen.right() - box_size.x - 18.0,
                screen.bottom() - 104.0 - box_size.y,
            ),
            box_size,
        );

        soft_shadow(&over, rect, 12.0, 18.0, 0.45 * alpha);
        over.rect_filled(
            rect,
            egui::CornerRadius::same(12),
            with_alpha(GLASS_MODAL, 0.94 * alpha),
        );
        over.rect_stroke(
            rect,
            egui::CornerRadius::same(12),
            egui::Stroke::new(1.0_f32, with_alpha(dot_col, 0.44 * alpha)),
            egui::StrokeKind::Inside,
        );
        over.circle_filled(
            egui::pos2(rect.left() + 14.0, rect.center().y),
            3.8,
            with_alpha(dot_col, alpha),
        );
        over.galley(
            egui::pos2(rect.left() + 24.0, rect.top() + 9.0),
            galley,
            with_alpha(TEXT_PRIMARY, alpha),
        );

        true
    }
}
