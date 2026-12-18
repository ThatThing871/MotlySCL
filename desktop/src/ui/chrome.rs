// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Window backdrop painting and transient foreground toast rendering for [`MotlyApp`].

use super::*;
use crate::config::{AccentMode, ThemePreset};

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
        // Now Playing (Images 1 & 3) and Miniplayer always use deep velvety dark cinema even in Apple Pearl Light.
        let light_blend =
            if self.config.theme_preset == ThemePreset::ApplePearlLight && !self.miniplayer_mode {
                (1.0 - now_playing_t).clamp(0.0, 1.0)
            } else {
                0.0
            };
        if !self.config.enable_backdrop_effects {
            self.backdrop.release_texture();
            self.last_frame_time = now;
            let screen = ctx.content_rect();
            let bg_painter = ctx.layer_painter(egui::LayerId::background());
            let bg_col = if now_playing_t > 0.5 || self.miniplayer_mode {
                BG_BASE
            } else if self.config.backdrop_style == BackdropStyle::Oled {
                egui::Color32::BLACK
            } else {
                crate::ui::theme::ui_bg_base()
            };
            bg_painter.rect_filled(screen, 0.0, bg_col);
            return false;
        }
        let dt = (now - self.last_frame_time).clamp(0.0, 0.1);
        self.last_frame_time = now;

        let animated = self.config.backdrop_style == BackdropStyle::Kawarp
            && is_playing
            && (window_focused || self.lyrics_smooth_pacing);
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
        let lyrics_focus = if self.now_playing_open && self.show_lyrics && self.config.enable_lyrics
        {
            1.0_f32
        } else {
            0.0_f32
        };

        // Apple Music Living Light GLSL (4 KB 32x32 cover texture, 0 FBOs) strictly inside
        // Now Playing (Cover Focus, Lyrics, Queue). Once fully open (`now_playing_t >= 0.99`),
        // release the 12 KB CPU DynamicBackdrop texture completely for net -4 KB RAM!
        let use_ambient_gl = now_playing_t > 0.01
            && !self.miniplayer_mode
            && self.config.backdrop_style != BackdropStyle::Oled
            && crate::ui::ambient_gl::is_supported();
        let ambient_motion_time = if self.config.backdrop_style == BackdropStyle::Kawarp {
            self.bg_time
        } else {
            0.0
        };

        if use_ambient_gl && now_playing_t >= 0.99 {
            let active_cover = self.artwork.ambient_cover_for(current_art_url);
            if let Some(amb_fading) = crate::ui::ambient_gl::paint_now_playing_ambient(
                &bg_painter,
                screen,
                active_cover,
                palette,
                ambient_motion_time,
                now,
                brightness,
                1.0,
                lyrics_focus,
            ) {
                self.backdrop.release_texture();
                return amb_fading;
            }
        }

        let base_transitioning = match self.config.backdrop_style {
            BackdropStyle::Kawarp | BackdropStyle::StaticCover => self.backdrop.paint(
                ctx,
                &bg_painter,
                screen,
                palette,
                self.bg_time,
                dt,
                now,
                animated,
                self.lyrics_smooth_pacing,
                brightness,
                now_playing_t,
                light_blend,
            ),
            BackdropStyle::AmbientGlow | BackdropStyle::SolidDark
                if now_playing_t > 0.35 && !use_ambient_gl =>
            {
                self.backdrop.paint(
                    ctx,
                    &bg_painter,
                    screen,
                    palette,
                    self.bg_time,
                    dt,
                    now,
                    false,
                    false,
                    brightness,
                    now_playing_t,
                    0.0,
                )
            }
            BackdropStyle::AmbientGlow => {
                self.backdrop.release_texture();
                let glow_accent = if self.config.theme_preset == ThemePreset::DeezerDark
                    && self.config.accent_mode == AccentMode::Dynamic
                {
                    egui::Color32::from_rgb(162, 56, 255)
                } else {
                    self.accent_color
                };
                ambient_backdrop(&bg_painter, screen, glow_accent, brightness);
                false
            }
            BackdropStyle::SolidDark => {
                self.backdrop.release_texture();
                bg_painter.rect_filled(screen, 0.0, crate::ui::theme::ui_bg_base());
                false
            }
            BackdropStyle::Oled => {
                self.backdrop.release_texture();
                bg_painter.rect_filled(screen, 0.0, egui::Color32::BLACK);
                false
            }
        };

        if use_ambient_gl {
            let active_cover = self.artwork.ambient_cover_for(current_art_url);
            if let Some(amb_fading) = crate::ui::ambient_gl::paint_now_playing_ambient(
                &bg_painter,
                screen,
                active_cover,
                palette,
                ambient_motion_time,
                now,
                brightness,
                now_playing_t,
                lyrics_focus,
            ) {
                return base_transitioning || amb_fading;
            }
        }

        base_transitioning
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
