// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Window backdrop painting and transient foreground toast rendering for [`MotlyApp`].

use super::*;
use crate::config::ThemePreset;

const TOAST_LIFETIME_SECS: f64 = 4.0;

/// Returns the ambient color-flow speed multiplier for the current backdrop style and view.
/// - `Kawarp`: strictly static (`0.0` / `0 Hz` GPU) in Library, full fluid warp (`1.0`) in Now Playing.
/// - `AmbientGlow` (Studio Mesh): strictly static (`0.0`) in Library, gentle drift (`0.72`) in Now Playing.
/// - `StaticCover` / `SolidDark` / `Oled`: strictly static (`0.0`) to respect reduced-motion preferences.
pub(super) fn living_backdrop_motion_scale(style: BackdropStyle, in_now_playing: bool) -> f64 {
    match style {
        BackdropStyle::Kawarp if in_now_playing => 1.0,
        BackdropStyle::AmbientGlow if in_now_playing => 0.72,
        BackdropStyle::Kawarp
        | BackdropStyle::AmbientGlow
        | BackdropStyle::StaticCover
        | BackdropStyle::SolidDark
        | BackdropStyle::Oled => 0.0,
    }
}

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

        let in_now_playing = now_playing_t > 0.01 && !self.miniplayer_mode;
        let motion_scale =
            living_backdrop_motion_scale(self.config.backdrop_style, in_now_playing);
        let animated = motion_scale > 0.0 && is_playing && window_focused;
        if animated {
            self.bg_time += dt * motion_scale;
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

        // Ensure the active track's single-slot 64x64 Linear-Light cover is available even
        // when playing a track whose thumbnail was already cached from a scrolling list.
        let wants_cover_backdrop = matches!(
            self.config.backdrop_style,
            BackdropStyle::Kawarp | BackdropStyle::StaticCover
        ) || (in_now_playing && self.config.backdrop_style == BackdropStyle::SolidDark);
        if wants_cover_backdrop {
            if let Some(url) = current_art_url {
                self.artwork.ensure_active_ambient(ctx, url);
            }
        }

        // Unified 1-pass Vertex-Grid 64x64 Kawarp / Studio Mesh GLSL (0 offscreen FBOs, ~80 KB VRAM):
        // - Library (`now_playing_t == 0`): 0 Hz static with gentle `page_dim` (or Pearl Light wash).
        // - Now Playing (`now_playing_t > 0`): fluid Simplex warp with deeper cinema saturation & `p90` dim.
        let gpu_backdrop_style = match self.config.backdrop_style {
            BackdropStyle::Kawarp | BackdropStyle::StaticCover => Some(false),
            BackdropStyle::AmbientGlow => Some(true),
            BackdropStyle::SolidDark if in_now_playing => Some(false),
            BackdropStyle::SolidDark | BackdropStyle::Oled => None,
        };
        let ambient_motion_time = if motion_scale > 0.0 {
            self.bg_time
        } else {
            0.0
        };

        if let Some(use_studio_mesh) = gpu_backdrop_style {
            if crate::ui::ambient_gl::is_supported() {
                let np_k = if self.miniplayer_mode {
                    0.0_f32
                } else {
                    now_playing_t.clamp(0.0, 1.0)
                };
                // SolidDark uses solid canvas in Library and fades Kawarp cleanly in on Now Playing.
                let overlay_alpha = if self.config.backdrop_style == BackdropStyle::SolidDark {
                    bg_painter.rect_filled(screen, 0.0, crate::ui::theme::ui_bg_base());
                    np_k
                } else {
                    1.0
                };
                let is_still = matches!(
                    self.config.backdrop_style,
                    BackdropStyle::StaticCover | BackdropStyle::SolidDark
                ) || np_k <= 0.01;
                let intensity = if is_still {
                    0.0
                } else if use_studio_mesh {
                    0.28 * np_k
                } else {
                    0.38 * np_k
                };
                let np_dim = if lyrics_focus > 0.5 { 0.72 } else { 0.80 };
                let page_dim = if use_studio_mesh { 0.48 } else { 0.46 };
                let base_dim = (page_dim + (np_dim - page_dim) * np_k) * brightness;
                let np_target_light = if lyrics_focus > 0.5 { 0.36 } else { 0.44 };
                let target_light = 0.28 + (np_target_light - 0.28) * np_k;
                let active_cover = if use_studio_mesh {
                    None
                } else {
                    self.artwork.ambient_cover_for(current_art_url)
                };
                if let Some(amb_fading) = crate::ui::ambient_gl::paint_ambient_backdrop(
                    &bg_painter,
                    screen,
                    crate::ui::ambient_gl::AmbientBackdropParams {
                        active_cover,
                        palette,
                        use_studio_mesh,
                        motion_time: ambient_motion_time,
                        now,
                        intensity,
                        base_dim,
                        target_light,
                        user_brightness: brightness,
                        saturation: 1.20 + 0.14 * np_k,
                        contrast: 1.03 + 0.05 * np_k,
                        scale: 1.18 + 0.08 * np_k,
                        alpha: overlay_alpha,
                        light_blend,
                        lyrics_focus,
                    },
                ) {
                    self.backdrop.release_texture();
                    return amb_fading;
                }
            }
        }

        match self.config.backdrop_style {
            BackdropStyle::Kawarp | BackdropStyle::StaticCover | BackdropStyle::AmbientGlow => {
                self.backdrop.paint(
                    ctx,
                    &bg_painter,
                    screen,
                    palette,
                    ambient_motion_time,
                    dt,
                    now,
                    animated,
                    animated && self.lyrics_smooth_pacing,
                    brightness,
                    now_playing_t,
                    light_blend,
                )
            }
            BackdropStyle::SolidDark if now_playing_t > 0.35 => self.backdrop.paint(
                ctx,
                &bg_painter,
                screen,
                palette,
                ambient_motion_time,
                dt,
                now,
                false,
                false,
                brightness,
                now_playing_t,
                0.0,
            ),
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
        let compact_window = self.miniplayer_mode || screen.height() < 220.0;
        let max_w = if compact_window {
            (screen.width() - 24.0).clamp(140.0, 320.0)
        } else {
            (screen.width() * 0.45).clamp(200.0, 420.0)
        };
        let text_width = (max_w - 34.0).max(80.0);
        let font = semibold(if compact_window { 11.5 } else { 12.5 });
        let text = display_text::wrapped_display_text(ctx, &toast.message, &font, text_width);
        let mut job = egui::text::LayoutJob::single_section(
            text,
            egui::text::TextFormat::simple(font, with_alpha(TEXT_PRIMARY, alpha)),
        );
        job.wrap.max_width = text_width;
        let galley = ctx.fonts_mut(|f| f.layout_job(job));
        let box_size = galley.size() + egui::vec2(34.0, if compact_window { 12.0 } else { 18.0 });
        let rect = if compact_window {
            egui::Rect::from_min_size(
                egui::pos2(
                    (screen.center().x - box_size.x * 0.5).max(screen.left() + 8.0),
                    (screen.bottom() - box_size.y - 8.0).max(screen.top() + 6.0),
                ),
                box_size,
            )
        } else {
            egui::Rect::from_min_size(
                egui::pos2(
                    screen.right() - box_size.x - 18.0,
                    screen.bottom() - 104.0 - box_size.y,
                ),
                box_size,
            )
        };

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
        let pad_y = if compact_window { 6.0 } else { 9.0 };
        over.galley(
            egui::pos2(rect.left() + 24.0, rect.top() + pad_y),
            galley,
            with_alpha(TEXT_PRIMARY, alpha),
        );

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn living_backdrop_motion_scale_keeps_library_at_0hz_and_animates_only_in_now_playing() {
        // Library always stays at 0 Hz (static unified Kawarp/Studio Mesh) to protect GPU & battery.
        assert!(living_backdrop_motion_scale(BackdropStyle::Kawarp, false).abs() < 1e-6);
        assert!((living_backdrop_motion_scale(BackdropStyle::Kawarp, true) - 1.0).abs() < 1e-6);

        // AmbientGlow (Studio Mesh) stays static in Library and glides gently inside Now Playing.
        assert!(living_backdrop_motion_scale(BackdropStyle::AmbientGlow, false).abs() < 1e-6);
        let np_glow = living_backdrop_motion_scale(BackdropStyle::AmbientGlow, true);
        assert!(np_glow > 0.5 && np_glow < 1.0);

        // StaticCover / SolidDark / Oled always stay still to respect reduced-motion choices.
        assert!(living_backdrop_motion_scale(BackdropStyle::StaticCover, false).abs() < 1e-6);
        assert!(living_backdrop_motion_scale(BackdropStyle::StaticCover, true).abs() < 1e-6);
        assert!(living_backdrop_motion_scale(BackdropStyle::SolidDark, true).abs() < 1e-6);
        assert!(living_backdrop_motion_scale(BackdropStyle::Oled, true).abs() < 1e-6);
    }
}
