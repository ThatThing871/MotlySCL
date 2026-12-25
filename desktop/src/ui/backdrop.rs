// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-CPU zero-GLSL living cover-color backdrop faithful to `LazerProOk1/soundcloud_mod`.
//!
//! Renders 3 slowly drifting radial color fields extracted from the active track's cover art
//! (`dominant`, `secondary`, `tertiary`) into a single reused `64×48` bilinear GPU texture
//! (`12 KB` total RAM, ~20 µs per upload, zero shader-compiler DLL overhead).

use egui::{pos2, Color32, ColorImage, Context, Painter, Rect, TextureHandle, TextureOptions};

use crate::artwork::ArtworkPalette;

const TEX_W: usize = 64;
const TEX_H: usize = 48;
const UPLOAD_INTERVAL_SECS: f64 = 0.115; // ~8.7 fps smooth drift with ~half UI/GPU draw load
const LYRICS_UPLOAD_INTERVAL_SECS: f64 = 0.033; // ~30 fps silky drift strictly on focused Lyrics stage (12 KB texture)
const CROSSFADE_SECS: f32 = 0.85;

#[derive(Clone, Copy)]
struct FloatRgb([f32; 3]);

impl FloatRgb {
    fn from_color32(c: Color32) -> Self {
        Self([c.r() as f32, c.g() as f32, c.b() as f32])
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self([
            self.0[0] + (other.0[0] - self.0[0]) * t,
            self.0[1] + (other.0[1] - self.0[1]) * t,
            self.0[2] + (other.0[2] - self.0[2]) * t,
        ])
    }

    fn approx_eq(self, other: Self) -> bool {
        (self.0[0] - other.0[0]).abs() < 0.35
            && (self.0[1] - other.0[1]).abs() < 0.35
            && (self.0[2] - other.0[2]).abs() < 0.35
    }
}

pub struct DynamicBackdrop {
    tex: Option<TextureHandle>,
    pixels: Vec<Color32>,
    cur: [FloatRgb; 3],
    target: [FloatRgb; 3],
    last_target: ArtworkPalette,
    last_upload_time: f64,
    last_brightness: f32,
    last_boost: f32,
    last_light_blend: f32,
    needs_upload: bool,
}

impl Default for DynamicBackdrop {
    fn default() -> Self {
        Self::new()
    }
}

impl DynamicBackdrop {
    pub fn new() -> Self {
        let idle = ArtworkPalette::idle();
        let f_idle = [
            FloatRgb::from_color32(idle.dominant),
            FloatRgb::from_color32(idle.secondary),
            FloatRgb::from_color32(idle.tertiary),
        ];
        Self {
            tex: None,
            pixels: Vec::new(),
            cur: f_idle,
            target: f_idle,
            last_target: idle,
            last_upload_time: -1.0,
            last_brightness: 1.0,
            last_boost: 0.0,
            last_light_blend: 0.0,
            needs_upload: true,
        }
    }

    pub fn snap_to(&mut self, palette: ArtworkPalette) {
        self.last_target = palette;
        let rgb = [
            FloatRgb::from_color32(palette.dominant),
            FloatRgb::from_color32(palette.secondary),
            FloatRgb::from_color32(palette.tertiary),
        ];
        self.cur = rgb;
        self.target = rgb;
        self.last_upload_time = -1.0;
        self.needs_upload = true;
    }

    pub fn release_texture(&mut self) {
        self.tex = None;
        self.last_upload_time = -1.0;
        self.needs_upload = true;
        if self.pixels.capacity() > 0 {
            self.pixels.clear();
            self.pixels.shrink_to_fit();
        }
    }

    /// Updates palette crossfade & animates the `64×48` living backdrop texture when needed.
    /// Returns `true` if a palette transition is still in progress (caller can maintain 30 fps).
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        ctx: &Context,
        painter: &Painter,
        screen: Rect,
        palette: ArtworkPalette,
        motion_time: f64,
        dt: f64,
        now: f64,
        animated: bool,
        smooth_lyrics: bool,
        brightness: f32,
        now_playing_boost: f32,
        light_blend: f32,
    ) -> bool {
        if palette != self.last_target {
            self.last_target = palette;
            self.target = [
                FloatRgb::from_color32(palette.dominant),
                FloatRgb::from_color32(palette.secondary),
                FloatRgb::from_color32(palette.tertiary),
            ];
            if self.last_upload_time < 0.0 {
                self.cur = self.target;
            }
            self.needs_upload = true;
        }

        let mut transitioning = false;
        let alpha = (dt as f32 / CROSSFADE_SECS * 4.2).clamp(0.04, 1.0);
        for i in 0..3 {
            if !self.cur[i].approx_eq(self.target[i]) {
                self.cur[i] = self.cur[i].lerp(self.target[i], alpha);
                transitioning = true;
                self.needs_upload = true;
            } else {
                self.cur[i] = self.target[i];
            }
        }

        let brightness = brightness.clamp(0.4, 1.6);
        let boost = now_playing_boost.clamp(0.0, 1.0);
        let light_k = light_blend.clamp(0.0, 1.0);
        if (self.last_brightness - brightness).abs() > 0.01
            || (self.last_boost - boost).abs() > 0.02
            || (self.last_light_blend - light_k).abs() > 0.02
        {
            self.last_brightness = brightness;
            self.last_boost = boost;
            self.last_light_blend = light_k;
            self.needs_upload = true;
        }

        let upload_interval = if smooth_lyrics {
            LYRICS_UPLOAD_INTERVAL_SECS
        } else {
            UPLOAD_INTERVAL_SECS
        };
        let due_anim = animated && (now - self.last_upload_time >= upload_interval);
        if self.tex.is_none()
            || (self.needs_upload && (now - self.last_upload_time >= 0.030))
            || due_anim
        {
            // `motion_time` carries the exact phase (retained frozen clock when paused on
            // animated styles, `0.0` on static styles), decoupled from `animated` scheduling
            // so pausing during a palette crossfade never jumps the phase back to 0.
            self.rasterize(motion_time as f32, brightness, boost, light_k);
            let img = ColorImage::new([TEX_W, TEX_H], self.pixels.clone());
            match self.tex.as_mut() {
                Some(handle) => handle.set(img, TextureOptions::LINEAR),
                None => {
                    self.tex = Some(ctx.load_texture(
                        "motly_dynamic_backdrop",
                        img,
                        TextureOptions::LINEAR,
                    ));
                }
            }
            self.last_upload_time = now;
            self.needs_upload = false;
        }

        if let Some(ref tex) = self.tex {
            painter.image(
                tex.id(),
                screen,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        transitioning
    }

    fn rasterize(&mut self, t: f32, brightness: f32, boost: f32, light_k: f32) {
        if self.pixels.len() != TEX_W * TEX_H {
            self.pixels.resize(TEX_W * TEX_H, Color32::BLACK);
        }
        // Calm irrational drift periods (~20.5s, 25.2s, 18.4s) keep color motion gentle and
        // unhurried without phase jumps when `boost` interpolates between Library and Now Playing.
        let w1 = t * (std::f32::consts::TAU / 20.5);
        let w2 = t * (std::f32::consts::TAU / 25.2);
        let w3 = t * (std::f32::consts::TAU / 18.4);
        let amp = 1.0 + 1.15 * boost;

        let c1x = 0.24 + (0.11 * amp) * w1.sin();
        let c1y = 0.22 + (0.10 * amp) * (w1 * 0.83 + 0.4).cos();
        let r1 = 0.82 + 0.07 * (w1 * 0.5).sin();

        let c2x = 0.78 - (0.11 * amp) * (w2 + 1.2).sin();
        let c2y = 0.76 - (0.10 * amp) * (w2 * 0.91 + 0.7).cos();
        let r2 = 0.78 + 0.07 * w2.cos();

        let c3x = 0.50 + (0.14 * amp) * (w3 + 2.4).cos();
        let c3y = 0.46 + (0.13 * amp) * (w3 * 0.87 + 1.1).sin();
        let r3 = 0.74 + 0.06 * w3.sin();

        let energy = brightness * (0.48 + 0.12 * boost);
        let d1 = self.cur[0].0;
        let d2 = self.cur[1].0;
        let d3 = self.cur[2].0;

        for y in 0..TEX_H {
            let v = y as f32 / (TEX_H - 1) as f32;
            let dv = (v - 0.5) * 1.12;
            for x in 0..TEX_W {
                let u = x as f32 / (TEX_W - 1) as f32;
                let du = (u - 0.5) * 1.12;

                let w_1 = blob_weight(u - c1x, (v - c1y) * 0.86, r1);
                let w_2 = blob_weight(u - c2x, (v - c2y) * 0.88, r2);
                let w_3 = blob_weight(u - c3x, (v - c3y) * 0.90, r3);

                // Vignette toward rich midnight obsidian so edges stay velvety without crushing glow
                let vig = (1.0 - (du * du + dv * dv) * (0.44 - 0.04 * boost)).clamp(0.36, 1.0);
                // Fast deterministic blue-noise-like dither (±0.6/255) kills 8-bit dark banding
                let hash = (((x * 73856093) ^ (y * 19349663)) & 0xff) as f32 / 255.0 - 0.5;

                let dark_r =
                    (6.0 + energy * (w_1 * d1[0] * 0.92 + w_2 * d2[0] * 0.74 + w_3 * d3[0] * 0.56))
                        * vig;
                let dark_g =
                    (6.5 + energy * (w_1 * d1[1] * 0.92 + w_2 * d2[1] * 0.74 + w_3 * d3[1] * 0.56))
                        * vig;
                let dark_b =
                    (9.0 + energy * (w_1 * d1[2] * 0.92 + w_2 * d2[2] * 0.74 + w_3 * d3[2] * 0.56))
                        * vig;

                let (r_f, g_f, b_f) = if light_k > 0.005 {
                    // Luminous pearlescent studio canvas infused with soft cover watercolor glows (PureTune Light).
                    let tint_w = 0.22 * brightness.clamp(0.7, 1.2);
                    let lr = 232.0 + (d1[0] - 180.0) * w_1 * tint_w * 0.42
                        + (d2[0] - 180.0) * w_2 * tint_w * 0.30
                        + (d3[0] - 180.0) * w_3 * tint_w * 0.22;
                    let lg = 234.0 + (d1[1] - 180.0) * w_1 * tint_w * 0.42
                        + (d2[1] - 180.0) * w_2 * tint_w * 0.30
                        + (d3[1] - 180.0) * w_3 * tint_w * 0.22;
                    let lb = 240.0 + (d1[2] - 180.0) * w_1 * tint_w * 0.42
                        + (d2[2] - 180.0) * w_2 * tint_w * 0.30
                        + (d3[2] - 180.0) * w_3 * tint_w * 0.22;
                    (
                        dark_r + (lr - dark_r) * light_k,
                        dark_g + (lg - dark_g) * light_k,
                        dark_b + (lb - dark_b) * light_k,
                    )
                } else {
                    (dark_r, dark_g, dark_b)
                };

                let r = (r_f + hash * 1.1).clamp(0.0, 255.0) as u8;
                let g = (g_f + hash * 1.1).clamp(0.0, 255.0) as u8;
                let b = (b_f + hash * 1.1).clamp(0.0, 255.0) as u8;
                self.pixels[y * TEX_W + x] = Color32::from_rgb(r, g, b);
            }
        }
    }
}

#[inline]
fn blob_weight(dx: f32, dy: f32, radius: f32) -> f32 {
    let d2 = dx * dx + dy * dy;
    let r2 = radius * radius;
    if d2 >= r2 || r2 <= 0.0 {
        return 0.0;
    }
    let dist = d2.sqrt() / radius;
    let falloff = (1.0 - dist).clamp(0.0, 1.0);
    // Smooth quartic bell matches radial-gradient(0%, 38%, 72%, 100%)
    let s = falloff * falloff * (3.0 - 2.0 * falloff);
    s * s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_backdrop_rasterizes_without_nan_or_panic() {
        let mut bd = DynamicBackdrop::new();
        assert_eq!(bd.pixels.capacity(), 0);
        bd.rasterize(12.5, 1.0, 0.5, 0.0);
        assert_eq!(bd.pixels.len(), TEX_W * TEX_H);
        let center = bd.pixels[(TEX_H / 2) * TEX_W + (TEX_W / 2)];
        assert!(center.r() > 0 || center.b() > 0);
        bd.rasterize(12.5, 1.0, 0.0, 1.0);
        let light_center = bd.pixels[(TEX_H / 2) * TEX_W + (TEX_W / 2)];
        assert!(light_center.r() > 180 && light_center.b() > 180);

        // Now Playing boost produces visible color motion over a few seconds without NaNs.
        bd.rasterize(0.0, 1.0, 1.0, 0.0);
        let frame_a = bd.pixels.clone();
        bd.rasterize(3.5, 1.0, 1.0, 0.0);
        let max_delta = frame_a
            .iter()
            .zip(bd.pixels.iter())
            .map(|(a, b)| {
                a.r().abs_diff(b.r())
                    .max(a.g().abs_diff(b.g()))
                    .max(a.b().abs_diff(b.b()))
            })
            .max()
            .unwrap_or(0);
        assert!(max_delta >= 8, "expected visible backdrop drift, got max_delta={max_delta}");

        bd.release_texture();
        assert_eq!(bd.pixels.capacity(), 0);
    }

    #[test]
    fn dynamic_backdrop_preserves_motion_phase_when_paused_during_crossfade() {
        let ctx = Context::default();
        let mut bd = DynamicBackdrop::new();
        let screen = Rect::from_min_max(pos2(0.0, 0.0), pos2(640.0, 480.0));
        let pal_a = ArtworkPalette {
            dominant: Color32::from_rgb(220, 60, 40),
            secondary: Color32::from_rgb(40, 140, 230),
            tertiary: Color32::from_rgb(160, 70, 220),
            is_neutral: false,
        };
        let pal_b = ArtworkPalette {
            dominant: Color32::from_rgb(30, 190, 130),
            secondary: Color32::from_rgb(240, 180, 45),
            tertiary: Color32::from_rgb(80, 95, 220),
            is_neutral: false,
        };

        // Advance while playing to a non-zero motion phase, then pause mid-crossfade.
        let frozen_phase = 5.4_f64;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let _ = bd.paint(
                ctx,
                &painter,
                screen,
                pal_a,
                frozen_phase,
                0.033,
                1.0,
                true,
                false,
                1.0,
                1.0,
                0.0,
            );
            // Switch palette and pause (`animated = false`) while keeping `frozen_phase`.
            let _ = bd.paint(
                ctx,
                &painter,
                screen,
                pal_b,
                frozen_phase,
                0.033,
                1.1,
                false,
                false,
                1.0,
                1.0,
                0.0,
            );
        });
        let paused_pixels = bd.pixels.clone();

        // Compare against rasterizing the same blended palette at `frozen_phase` vs `0.0`:
        // paused pixels must match `frozen_phase`, NOT reset to phase `0.0`.
        bd.rasterize(frozen_phase as f32, 1.0, 1.0, 0.0);
        assert_eq!(paused_pixels, bd.pixels);

        bd.rasterize(0.0, 1.0, 1.0, 0.0);
        assert_ne!(paused_pixels, bd.pixels);
    }
}
