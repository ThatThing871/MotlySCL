// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-CPU Linear-Light cover pre-blurring, Hue-Bucket palette extraction with neutral
//! greyscale preservation, and 90th-percentile (`p90`) luminance readability calculation.
//!
//! Zero OpenGL dependencies: runs once per track change on a background worker thread
//! (`< 0.3 ms` on `64×64`), producing a compact `16 KB` RGBA8 buffer for the 1-pass
//! Vertex-Grid Kawarp shader (`ui/ambient_gl.rs`).

use std::sync::Arc;

use egui::{Color32, ColorImage};

use super::ArtworkPalette;

pub const AMBIENT_TEX_SIDE: usize = 64;
pub const AMBIENT_RGBA_LEN: usize = AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE * 4;
const BOX_BLUR_RADIUS: usize = 6;
const BOX_BLUR_PASSES: usize = 3;

/// How far near-black cover pockets pull toward a bounded accent tint at full colour
/// (matching Kawarp / Better Lyrics while keeping greyscale covers strictly neutral).
const DARK_TINT_STRENGTH: f32 = 0.45;
const TINT_MAX_LUMA: f32 = 110.0;
const HUE_BINS: usize = 12;
const VIVID_CHROMA_MIN: f32 = 0.06;
const VIVID_SHARE_MIN: f32 = 0.015;
const MIN_BIN_WEIGHT: f32 = 0.05;

/// Pre-blurred `64×64` RGBA8 cover (`16 KB`) plus perceptual luminance metadata computed
/// once per track change for the 1-pass Kawarp & Studio Mesh ambient renderer.
#[derive(Clone, Debug)]
pub struct AmbientCover64 {
    pub rgba: Arc<[u8; AMBIENT_RGBA_LEN]>,
    /// 90th-percentile perceived lightness (`0.0..=1.0`, sRGB-encoded) after blur.
    /// Drives per-cover readability dimming (`dim_prev` / `dim_curr`) so bright covers
    /// never wash out white text while dark covers stay velvety without being crushed.
    pub light_p90: f32,
    /// `true` when the source cover is monochrome/greyscale/near-black so neutral covers
    /// never acquire invented blue/purple/orange hues.
    pub is_neutral: bool,
}

#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb_f32(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub fn linear_to_srgb_u8(c: f32) -> u8 {
    (linear_to_srgb_f32(c) * 255.0).round().clamp(0.0, 255.0) as u8
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn rgb_to_hue_deg(r: f32, g: f32, b: f32, max_c: f32, chroma: f32) -> f32 {
    if chroma <= 1e-6 {
        return 0.0;
    }
    let mut h = if (max_c - r).abs() <= 1e-6 {
        ((g - b) / chroma) % 6.0
    } else if (max_c - g).abs() <= 1e-6 {
        (b - r) / chroma + 2.0
    } else {
        (r - g) / chroma + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    h
}

#[inline]
fn hue_bin_dist(a: usize, b: usize) -> usize {
    let d = a.abs_diff(b);
    d.min(HUE_BINS - d)
}

#[derive(Clone, Copy)]
struct HueBin {
    r: f32,
    g: f32,
    b: f32,
    weight: f32,
}

impl HueBin {
    const ZERO: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        weight: 0.0,
    };

    fn mean_rgb_u8(self) -> [f32; 3] {
        if self.weight <= 1e-6 {
            return [128.0, 128.0, 128.0];
        }
        let inv = 1.0 / self.weight;
        [
            (self.r * inv).clamp(0.0, 255.0),
            (self.g * inv).clamp(0.0, 255.0),
            (self.b * inv).clamp(0.0, 255.0),
        ]
    }
}

struct CoverColorAnalysis {
    bins: [HueBin; HUE_BINS],
    accent_rgb: [f32; 3],
    colour_strength: f32,
    is_neutral: bool,
    avg_luma: f32,
    valid_count: usize,
}

fn analyze_cover_colors(img: &ColorImage) -> CoverColorAnalysis {
    let mut bins = [HueBin::ZERO; HUE_BINS];
    if img.pixels.is_empty() {
        return CoverColorAnalysis {
            bins,
            accent_rgb: [128.0, 128.0, 128.0],
            colour_strength: 0.0,
            is_neutral: true,
            avg_luma: 0.0,
            valid_count: 0,
        };
    }

    let step = (img.pixels.len() / 1024).max(1);
    let mut valid_count = 0usize;
    let mut vivid_count = 0usize;
    let mut luma_sum = 0.0_f32;

    for px in img.pixels.iter().step_by(step) {
        if px.a() < 128 {
            continue;
        }
        valid_count += 1;
        let r = f32::from(px.r()) / 255.0;
        let g = f32::from(px.g()) / 255.0;
        let b = f32::from(px.b()) / 255.0;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let chroma = max_c - min_c;
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        luma_sum += luma;

        // Score vividness wherever colour is perceptibly visible: gate on max/min channel
        // rather than Rec.709 luma so deep saturated cobalt blues (rgb(0,0,150)) stay vivid
        // while near-black noise and near-white highlights are cleanly excluded.
        if chroma < VIVID_CHROMA_MIN || max_c < 0.08 || min_c > 0.94 {
            continue;
        }
        let sat = chroma / max_c.max(1e-4);
        let vivid_score = chroma * sat;
        if vivid_score < 0.025 {
            continue;
        }
        vivid_count += 1;
        let hue = rgb_to_hue_deg(r, g, b, max_c, chroma);
        let bin_idx = ((hue / (360.0 / HUE_BINS as f32)).floor() as usize) % HUE_BINS;
        let mid_val = (1.0 - (max_c - 0.55).abs() * 1.2).max(0.25);
        let w = (0.35 + vivid_score * 2.4) * mid_val;
        let bin = &mut bins[bin_idx];
        bin.r += f32::from(px.r()) * w;
        bin.g += f32::from(px.g()) * w;
        bin.b += f32::from(px.b()) * w;
        bin.weight += w;
    }

    if valid_count == 0 {
        return CoverColorAnalysis {
            bins,
            accent_rgb: [128.0, 128.0, 128.0],
            colour_strength: 0.0,
            is_neutral: true,
            avg_luma: 0.0,
            valid_count: 0,
        };
    }

    let avg_luma = luma_sum / valid_count as f32;
    let vivid_share = vivid_count as f32 / valid_count as f32;
    let strongest_bin = bins
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.weight.total_cmp(&b.weight))
        .map(|(idx, bin)| (idx, bin.weight))
        .unwrap_or((0, 0.0));

    let is_neutral = vivid_share < VIVID_SHARE_MIN || strongest_bin.1 <= MIN_BIN_WEIGHT;
    let colour_strength = if is_neutral {
        0.0
    } else {
        ((vivid_share - VIVID_SHARE_MIN) / 0.14).clamp(0.15, 1.0)
    };
    let accent_rgb = if is_neutral {
        let g = (avg_luma * 255.0).clamp(32.0, 160.0);
        [g, g, g]
    } else {
        bins[strongest_bin.0].mean_rgb_u8()
    };

    CoverColorAnalysis {
        bins,
        accent_rgb,
        colour_strength,
        is_neutral,
        avg_luma,
        valid_count,
    }
}

fn normalize_mesh_color(mut rgb: [f32; 3]) -> Color32 {
    let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    if luma < 44.0 {
        let scale = (56.0 / luma.max(6.0)).min(3.0);
        for c in &mut rgb {
            *c = (*c * scale).min(230.0);
        }
    } else if luma > 215.0 {
        let scale = 215.0 / luma;
        for c in &mut rgb {
            *c *= scale;
        }
    }
    let avg = (rgb[0] + rgb[1] + rgb[2]) / 3.0;
    for c in &mut rgb {
        *c = (avg + (*c - avg) * 1.12).clamp(0.0, 255.0);
    }
    Color32::from_rgb(
        rgb[0].round() as u8,
        rgb[1].round() as u8,
        rgb[2].round() as u8,
    )
}

fn tonal_variant(rgb: [f32; 3], scale: f32, lift: f32) -> [f32; 3] {
    [
        (rgb[0] * scale + lift).clamp(16.0, 240.0),
        (rgb[1] * scale + lift).clamp(16.0, 240.0),
        (rgb[2] * scale + lift).clamp(16.0, 240.0),
    ]
}

/// Extracts 3 harmonious cover colors using 12 Hue-Buckets (30° sectors).
///
/// - Empty image (no cover yet): returns [`ArtworkPalette::idle`].
/// - Greyscale, monochrome B&W, or near-black cover: sets `is_neutral = true` and emits
///   strictly neutral charcoal/silver shades (saturation `<= 16%`, never inventing blue/purple).
/// - Colorful covers: picks up to 3 well-separated vivid hue buckets, falling back to
///   same-hue tonal variations on single-color artwork rather than rotating RGB channels.
pub fn extract_artwork_palette_hue_bucket(img: &ColorImage) -> ArtworkPalette {
    let analysis = analyze_cover_colors(img);
    if analysis.valid_count == 0 {
        return ArtworkPalette::idle();
    }

    if analysis.is_neutral {
        if analysis.avg_luma < 0.12 {
            return ArtworkPalette::neutral_dark();
        }
        let base = (analysis.avg_luma * 195.0).clamp(48.0, 176.0);
        let hi = (base * 1.16).clamp(58.0, 196.0) as u8;
        let mid = base.round() as u8;
        let lo = (base * 0.72).clamp(28.0, 140.0) as u8;
        return ArtworkPalette {
            dominant: Color32::from_rgb(mid, mid, mid.saturating_add(2)),
            secondary: Color32::from_rgb(hi, hi, hi.saturating_add(2)),
            tertiary: Color32::from_rgb(lo, lo, lo.saturating_add(2)),
            is_neutral: true,
        };
    }

    let mut ranked: Vec<(usize, HueBin)> = analysis
        .bins
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, b)| b.weight > MIN_BIN_WEIGHT)
        .collect();
    ranked.sort_by(|(_, a), (_, b)| b.weight.total_cmp(&a.weight));

    let Some(&(idx0, bin0)) = ranked.first() else {
        return ArtworkPalette::neutral_dark();
    };
    let c0 = bin0.mean_rgb_u8();
    let w0 = bin0.weight;

    // Pick secondary from a perceptually distinct hue sector when present; otherwise use
    // a richer/deeper tonal shade of the cover's own hue (never fabricate unrelated colors).
    let sec_pick = ranked
        .iter()
        .skip(1)
        .find(|(idx, b)| hue_bin_dist(*idx, idx0) >= 2 && b.weight >= w0 * 0.08)
        .or_else(|| {
            ranked
                .iter()
                .skip(1)
                .find(|(idx, b)| hue_bin_dist(*idx, idx0) >= 1 && b.weight >= w0 * 0.14)
        })
        .copied();
    let (idx1, c1) = match sec_pick {
        Some((idx, b)) => (Some(idx), b.mean_rgb_u8()),
        None => (None, tonal_variant(c0, 0.76, 12.0)),
    };

    let ter_pick = ranked
        .iter()
        .skip(1)
        .find(|(idx, b)| {
            Some(*idx) != idx1
                && hue_bin_dist(*idx, idx0) >= 2
                && idx1.is_none_or(|i1| hue_bin_dist(*idx, i1) >= 2)
                && b.weight >= w0 * 0.06
        })
        .or_else(|| {
            ranked
                .iter()
                .skip(1)
                .find(|(idx, b)| Some(*idx) != idx1 && b.weight >= w0 * 0.12)
        })
        .copied();
    let c2 = match ter_pick {
        Some((_, b)) => b.mean_rgb_u8(),
        None => tonal_variant(c0, 1.15, 6.0),
    };

    ArtworkPalette {
        dominant: normalize_mesh_color(c0),
        secondary: normalize_mesh_color(c1),
        tertiary: normalize_mesh_color(c2),
        is_neutral: false,
    }
}

/// Separable O(N) sliding-window box blur running directly in **Linear Light** RGB.
/// Cascading 3 passes with `radius = 6` closely approximates a wide Gaussian without
/// producing muddy sRGB midpoint greys between complementary colors.
pub(crate) fn box_blur_linear(
    src: &[[f32; 3]],
    scratch: &mut [[f32; 3]],
    dst: &mut [[f32; 3]],
    side: usize,
    radius: usize,
) {
    debug_assert_eq!(src.len(), side * side);
    debug_assert_eq!(scratch.len(), side * side);
    debug_assert_eq!(dst.len(), side * side);
    if side == 0 {
        return;
    }
    let edge = (side - 1) as isize;
    let r = radius as isize;
    let inv_d = 1.0 / (2 * radius + 1) as f32;

    // Horizontal pass: src -> scratch
    for y in 0..side {
        let row = y * side;
        let mut sum = [0.0_f32; 3];
        for off in -r..=r {
            let sx = off.clamp(0, edge) as usize;
            let p = src[row + sx];
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
        }
        for x in 0..side {
            scratch[row + x] = [
                (sum[0] * inv_d).max(0.0),
                (sum[1] * inv_d).max(0.0),
                (sum[2] * inv_d).max(0.0),
            ];
            if x + 1 < side {
                let leave = (x as isize - r).clamp(0, edge) as usize;
                let enter = (x as isize + r + 1).clamp(0, edge) as usize;
                let a = src[row + leave];
                let b = src[row + enter];
                sum[0] += b[0] - a[0];
                sum[1] += b[1] - a[1];
                sum[2] += b[2] - a[2];
            }
        }
    }

    // Vertical pass: scratch -> dst
    for x in 0..side {
        let mut sum = [0.0_f32; 3];
        for off in -r..=r {
            let sy = off.clamp(0, edge) as usize;
            let p = scratch[sy * side + x];
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
        }
        for y in 0..side {
            dst[y * side + x] = [
                (sum[0] * inv_d).max(0.0),
                (sum[1] * inv_d).max(0.0),
                (sum[2] * inv_d).max(0.0),
            ];
            if y + 1 < side {
                let leave = (y as isize - r).clamp(0, edge) as usize;
                let enter = (y as isize + r + 1).clamp(0, edge) as usize;
                let a = scratch[leave * side + x];
                let b = scratch[enter * side + x];
                sum[0] += b[0] - a[0];
                sum[1] += b[1] - a[1];
                sum[2] += b[2] - a[2];
            }
        }
    }
}

/// Computes the 90th-percentile perceptual lightness (`0.0..=1.0`, sRGB-encoded) from a
/// Linear-Light RGB buffer.
pub(crate) fn compute_light_p90_linear(linear_grid: &[[f32; 3]]) -> f32 {
    if linear_grid.is_empty() {
        return 0.0;
    }
    let mut lums: Vec<f32> = linear_grid
        .iter()
        .map(|p| (0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]).clamp(0.0, 1.0))
        .collect();
    let at = (lums.len() - 1) * 9 / 10;
    let (_, p90_lin, _) = lums.select_nth_unstable_by(at, f32::total_cmp);
    linear_to_srgb_f32(*p90_lin).clamp(0.0, 1.0)
}

fn clamp_neutral_srgb(rgb: [f32; 3]) -> [f32; 3] {
    let max_c = rgb[0].max(rgb[1]).max(rgb[2]);
    if max_c <= 1e-5 {
        return [0.0, 0.0, 0.0];
    }
    let min_c = rgb[0].min(rgb[1]).min(rgb[2]);
    let sat = (max_c - min_c) / max_c;
    const MAX_NEUTRAL_SAT: f32 = 0.14;
    if sat <= MAX_NEUTRAL_SAT {
        return rgb;
    }
    let lum = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    let denom = (max_c - min_c) - MAX_NEUTRAL_SAT * (max_c - lum);
    let k = if denom > 1e-6 {
        (MAX_NEUTRAL_SAT * lum / denom).clamp(0.0, 1.0)
    } else {
        1.0
    };
    [
        (lum + (rgb[0] - lum) * k).clamp(0.0, 1.0),
        (lum + (rgb[1] - lum) * k).clamp(0.0, 1.0),
        (lum + (rgb[2] - lum) * k).clamp(0.0, 1.0),
    ]
}

fn pack_linear_grid(linear_grid: &[[f32; 3]], is_neutral: bool) -> AmbientCover64 {
    let light_p90 = compute_light_p90_linear(linear_grid);
    let mut out = Box::new([0u8; AMBIENT_RGBA_LEN]);
    for (i, &p) in linear_grid.iter().enumerate() {
        let base = i * 4;
        let (mut r, mut g, mut b) = if is_neutral {
            let c = clamp_neutral_srgb([
                linear_to_srgb_f32(p[0]),
                linear_to_srgb_f32(p[1]),
                linear_to_srgb_f32(p[2]),
            ]);
            (
                (c[0] * 255.0).round().clamp(0.0, 255.0) as u8,
                (c[1] * 255.0).round().clamp(0.0, 255.0) as u8,
                (c[2] * 255.0).round().clamp(0.0, 255.0) as u8,
            )
        } else {
            (
                linear_to_srgb_u8(p[0]),
                linear_to_srgb_u8(p[1]),
                linear_to_srgb_u8(p[2]),
            )
        };
        if is_neutral {
            let hi = r.max(g).max(b);
            let lo = r.min(g).min(b);
            // Guard u8 rounding at very dark values (e.g. 1 LSB out of 5 = 20% > 16%):
            // snap to exact perceptual grey so every neutral pixel obeys <= 16% HSV saturation.
            if hi > 0 && usize::from(hi - lo) * 100 > usize::from(hi) * 16 {
                let gray = ((2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) + 5000)
                    / 10_000) as u8;
                r = gray;
                g = gray;
                b = gray;
            }
        }
        out[base] = r;
        out[base + 1] = g;
        out[base + 2] = b;
        out[base + 3] = 255;
    }
    AmbientCover64 {
        rgba: Arc::from(out),
        light_p90,
        is_neutral,
    }
}

/// Downsamples any decoded cover art to `64×64` directly in **Linear Light**, applies bounded
/// dark-pocket colour tinting (strictly `0` tint on greyscale/B&W covers), blurs 3 passes in
/// **Linear Light** (`radius = 6`), and computes `light_p90` for per-cover readability dimming
/// (`< 0.3 ms` once per track).
pub fn build_ambient_cover_64(img: &ColorImage) -> AmbientCover64 {
    let src_w = img.size[0];
    let src_h = img.size[1];
    if src_w == 0 || src_h == 0 || img.pixels.len() < src_w.saturating_mul(src_h) {
        return build_studio_mesh_64(ArtworkPalette::idle());
    }

    let analysis = analyze_cover_colors(img);
    let len = AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE;
    let mut srgb_lut = [0.0_f32; 256];
    for (i, slot) in srgb_lut.iter_mut().enumerate() {
        *slot = srgb_to_linear(i as f32 / 255.0);
    }

    // Average source blocks directly in Linear Light so fine complementary detail (e.g. red/green
    // patterns) preserves physical luminance instead of collapsing into dark sRGB mud.
    let mut cur = vec![[0.0_f32; 3]; len];
    for ty in 0..AMBIENT_TEX_SIDE {
        let y0 = (ty * src_h) / AMBIENT_TEX_SIDE;
        let y1 = (((ty + 1) * src_h) / AMBIENT_TEX_SIDE).clamp(y0 + 1, src_h);
        for tx in 0..AMBIENT_TEX_SIDE {
            let x0 = (tx * src_w) / AMBIENT_TEX_SIDE;
            let x1 = (((tx + 1) * src_w) / AMBIENT_TEX_SIDE).clamp(x0 + 1, src_w);
            let mut sum = [0.0_f32; 3];
            let mut count = 0.0_f32;
            for sy in y0..y1 {
                let row_off = sy * src_w;
                for px in &img.pixels[row_off + x0..row_off + x1] {
                    sum[0] += srgb_lut[usize::from(px.r())];
                    sum[1] += srgb_lut[usize::from(px.g())];
                    sum[2] += srgb_lut[usize::from(px.b())];
                    count += 1.0;
                }
            }
            if count > 0.0 {
                let inv = 1.0 / count;
                cur[ty * AMBIENT_TEX_SIDE + tx] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
            }
        }
    }

    // Bounded dark-pocket tint (faithful to Kawarp / ytm-rs): pulls deep shadows gently toward
    // the cover's own hue without exceeding the cover's brightness level, and stays strictly 0
    // on greyscale/monochrome covers (`colour_strength == 0`).
    if analysis.colour_strength > 0.0 {
        let level = cur
            .iter()
            .map(|p| linear_to_srgb_f32(p[0].max(p[1]).max(p[2])) * 255.0)
            .sum::<f32>()
            / len as f32;
        let tint_raw = analysis.accent_rgb;
        let tint_luma = 0.299 * tint_raw[0] + 0.587 * tint_raw[1] + 0.114 * tint_raw[2];
        let tint_max = tint_raw[0].max(tint_raw[1]).max(tint_raw[2]);
        let tint_k = (TINT_MAX_LUMA / tint_luma.max(1.0))
            .min(level / tint_max.max(1.0))
            .min(1.0);
        let tint = [
            tint_raw[0] * tint_k,
            tint_raw[1] * tint_k,
            tint_raw[2] * tint_k,
        ];

        for p in &mut cur {
            // Measure true darkness by max channel (value), not Rec.601 luma, so vivid saturated
            // reds (255,0,0) and blues (0,0,255) keep 100% pure hue while genuine black shadow
            // pockets receive a gentle bounded lift toward the cover's own accent.
            let val = linear_to_srgb_f32(p[0].max(p[1]).max(p[2]));
            if val < 0.45 {
                let dark = 1.0 - smoothstep(0.0, 0.45, val);
                let pull = dark * DARK_TINT_STRENGTH * analysis.colour_strength;
                let sr = linear_to_srgb_f32(p[0]) * 255.0;
                let sg = linear_to_srgb_f32(p[1]) * 255.0;
                let sb = linear_to_srgb_f32(p[2]) * 255.0;
                *p = [
                    srgb_to_linear((sr + (tint[0] - sr) * pull) / 255.0),
                    srgb_to_linear((sg + (tint[1] - sg) * pull) / 255.0),
                    srgb_to_linear((sb + (tint[2] - sb) * pull) / 255.0),
                ];
            }
        }
    }

    let mut scratch = vec![[0.0_f32; 3]; len];
    let mut next = vec![[0.0_f32; 3]; len];
    for _ in 0..BOX_BLUR_PASSES {
        box_blur_linear(&cur, &mut scratch, &mut next, AMBIENT_TEX_SIDE, BOX_BLUR_RADIUS);
        std::mem::swap(&mut cur, &mut next);
    }

    pack_linear_grid(&cur, analysis.is_neutral)
}

#[inline]
fn radial_lobe(dx: f32, dy: f32, radius: f32) -> f32 {
    let d = (dx * dx + dy * dy).sqrt() / radius;
    let f = (1.0 - d).clamp(0.0, 1.0);
    f * f * (3.0 - 2.0 * f)
}

/// Builds a smooth 4-anchor Linear-Light **Studio Mesh** `64×64` texture (`16 KB`) directly
/// from an [`ArtworkPalette`] for `BackdropStyle::AmbientGlow` and frame-0 fallback before
/// cover decode lands. Preserves strict neutral charcoal/silver tones when `palette.is_neutral`.
pub fn build_studio_mesh_64(palette: ArtworkPalette) -> AmbientCover64 {
    let to_lin = |c: Color32| {
        [
            srgb_to_linear(f32::from(c.r()) / 255.0),
            srgb_to_linear(f32::from(c.g()) / 255.0),
            srgb_to_linear(f32::from(c.b()) / 255.0),
        ]
    };
    let c0 = to_lin(palette.dominant);
    let c1 = to_lin(palette.secondary);
    let c2 = to_lin(palette.tertiary);
    let c3 = [
        (c0[0] * 0.55 + c2[0] * 0.45) * 0.72,
        (c0[1] * 0.55 + c2[1] * 0.45) * 0.72,
        (c0[2] * 0.55 + c2[2] * 0.45) * 0.72,
    ];
    let floor = if palette.is_neutral {
        [0.008, 0.008, 0.009]
    } else {
        [0.007, 0.008, 0.014]
    };

    let len = AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE;
    let mut grid = vec![[0.0_f32; 3]; len];
    let inv = 1.0 / (AMBIENT_TEX_SIDE - 1) as f32;
    for y in 0..AMBIENT_TEX_SIDE {
        let v = y as f32 * inv;
        for x in 0..AMBIENT_TEX_SIDE {
            let u = x as f32 * inv;
            let w0 = radial_lobe(u - 0.24, v - 0.28, 0.86);
            let w1 = radial_lobe(u - 0.78, v - 0.30, 0.84);
            let w2 = radial_lobe(u - 0.62, v - 0.78, 0.86);
            let w3 = radial_lobe(u - 0.22, v - 0.76, 0.82);
            let base_w = 0.22_f32;
            let total = (w0 + w1 + w2 + w3 + base_w).max(1e-4);
            grid[y * AMBIENT_TEX_SIDE + x] = [
                (c0[0] * w0 + c1[0] * w1 + c2[0] * w2 + c3[0] * w3 + floor[0] * base_w) / total,
                (c0[1] * w0 + c1[1] * w1 + c2[1] * w2 + c3[1] * w3 + floor[1] * base_w) / total,
                (c0[2] * w0 + c1[2] * w1 + c2[2] * w2 + c3[2] * w3 + floor[2] * base_w) / total,
            ];
        }
    }

    pack_linear_grid(&grid, palette.is_neutral)
}

/// Computes per-cover readability dimming so white UI & Lyrics text stay crisp over bright
/// album art (`light_p90` close to `1.0`) without crushing dark/moody covers.
pub fn compute_readable_dim(base_dim: f32, light_p90: f32, target_light: f32) -> f32 {
    let base = base_dim.clamp(0.05, 1.40);
    let effective = light_p90.clamp(0.0, 1.0) * base;
    if effective <= target_light || effective <= 1e-4 {
        base
    } else {
        (base * (target_light / effective)).clamp(0.10, base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hsv_saturation(c: Color32) -> f32 {
        let r = f32::from(c.r()) / 255.0;
        let g = f32::from(c.g()) / 255.0;
        let b = f32::from(c.b()) / 255.0;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c <= 1e-5 {
            0.0
        } else {
            (max_c - min_c) / max_c
        }
    }

    #[test]
    fn linear_light_blur_avoids_srgb_mud_and_smooths_hard_edges() {
        // Pure red left half + pure green right half: linear light midpoint is luminous yellow
        // (~186/255), whereas naive sRGB averaging produces muddy brown (~128/255).
        let mut pixels = Vec::with_capacity(64 * 64);
        for _y in 0..64 {
            for x in 0..64 {
                pixels.push(if x < 32 {
                    Color32::from_rgb(255, 0, 0)
                } else {
                    Color32::from_rgb(0, 255, 0)
                });
            }
        }
        let img = ColorImage::new([64, 64], pixels);
        let amb = build_ambient_cover_64(&img);
        assert_eq!(amb.rgba.len(), AMBIENT_RGBA_LEN);
        assert_eq!(amb.rgba.len(), 16_384);
        assert!(!amb.is_neutral);

        // Center seam pixel at (32, 32) blends red + green in linear light -> both R and G > 165.
        let seam = (32 * AMBIENT_TEX_SIDE + 32) * 4;
        let seam_r = amb.rgba[seam];
        let seam_g = amb.rgba[seam + 1];
        assert!(
            seam_r >= 165 && seam_g >= 165,
            "expected luminous linear-light blend at seam (>=165), got ({seam_r}, {seam_g})"
        );
        // 3-pass box blur smoothly removes the hard step edge across adjacent pixels.
        let left_adj = (32 * AMBIENT_TEX_SIDE + 31) * 4;
        assert!(amb.rgba[seam].abs_diff(amb.rgba[left_adj]) < 24);

        // 128x128 red/green checkerboard must downsample in Linear Light (~188,188,0; p90 ~0.71)
        // rather than collapsing into muddy sRGB (~128,128,0; p90 ~0.48).
        let mut checker = Vec::with_capacity(128 * 128);
        for y in 0..128 {
            for x in 0..128 {
                checker.push(if (x + y) % 2 == 0 {
                    Color32::from_rgb(255, 0, 0)
                } else {
                    Color32::from_rgb(0, 255, 0)
                });
            }
        }
        let amb_chk = build_ambient_cover_64(&ColorImage::new([128, 128], checker));
        let mid = (32 * AMBIENT_TEX_SIDE + 32) * 4;
        assert!(
            amb_chk.rgba[mid] >= 180 && amb_chk.rgba[mid + 1] >= 180,
            "expected linear-light downsample (~188,188), got ({}, {})",
            amb_chk.rgba[mid],
            amb_chk.rgba[mid + 1]
        );
        assert!(
            amb_chk.light_p90 > 0.65,
            "expected linear-light p90 > 0.65, got {}",
            amb_chk.light_p90
        );
    }

    #[test]
    fn neutral_greyscale_and_black_covers_stay_strictly_neutral_without_invented_colors() {
        // Pure near-black cover with tiny dark noise must stay neutral (never ember/blue/purple).
        let near_black = ColorImage::new([32, 32], vec![Color32::from_rgb(4, 4, 6); 32 * 32]);
        let pal_black = extract_artwork_palette_hue_bucket(&near_black);
        assert!(pal_black.is_neutral);
        for c in [pal_black.dominant, pal_black.secondary, pal_black.tertiary] {
            assert!(
                hsv_saturation(c) <= 0.16,
                "neutral dark palette exceeded 16% saturation: {c:?}"
            );
        }
        let amb_black = build_ambient_cover_64(&near_black);
        assert!(amb_black.is_neutral);
        assert!(amb_black.light_p90 < 0.08);
        assert!(amb_black.rgba.as_chunks::<4>().0.iter().all(|px| {
            hsv_saturation(Color32::from_rgb(px[0], px[1], px[2])) <= 0.16
        }));

        // Near-black tinted cover (8, 8, 20) classified as neutral must clamp every packed pixel
        // to <= 16% HSV saturation rather than leaking 60% dark blue saturation.
        let tinted_dark =
            ColorImage::new([32, 32], vec![Color32::from_rgb(8, 8, 20); 32 * 32]);
        let amb_tinted_dark = build_ambient_cover_64(&tinted_dark);
        assert!(amb_tinted_dark.is_neutral);
        assert!(amb_tinted_dark.rgba.as_chunks::<4>().0.iter().all(|px| {
            hsv_saturation(Color32::from_rgb(px[0], px[1], px[2])) <= 0.16
        }));

        // B&W photo gradient (dark charcoal to bright white) must remain strictly neutral.
        let mut bw = Vec::with_capacity(64 * 64);
        for y in 0..64 {
            let v = ((y * 255) / 63) as u8;
            for _x in 0..64 {
                bw.push(Color32::from_rgb(v, v, v));
            }
        }
        let bw_img = ColorImage::new([64, 64], bw);
        let pal_bw = extract_artwork_palette_hue_bucket(&bw_img);
        assert!(pal_bw.is_neutral);
        for c in [pal_bw.dominant, pal_bw.secondary, pal_bw.tertiary] {
            assert!(
                hsv_saturation(c) <= 0.16,
                "B&W palette exceeded 16% saturation: {c:?}"
            );
        }
        let amb_bw = build_ambient_cover_64(&bw_img);
        assert!(amb_bw.is_neutral);
        assert!(amb_bw.rgba.as_chunks::<4>().0.iter().all(|px| {
            px[0].max(px[1]).max(px[2]) - px[0].min(px[1]).min(px[2]) <= 2
                && hsv_saturation(Color32::from_rgb(px[0], px[1], px[2])) <= 0.16
        }));
    }

    #[test]
    fn hue_bucket_palette_extracts_distinct_vivid_hues_and_keeps_monochrome_faithful() {
        let mut tri = Vec::with_capacity(48 * 48);
        for y in 0..48 {
            for _x in 0..48 {
                if y < 20 {
                    tri.push(Color32::from_rgb(255, 85, 16));
                } else if y < 36 {
                    tri.push(Color32::from_rgb(48, 185, 245));
                } else {
                    tri.push(Color32::from_rgb(168, 72, 245));
                }
            }
        }
        let pal = extract_artwork_palette_hue_bucket(&ColorImage::new([48, 48], tri));
        assert!(!pal.is_neutral);
        assert_ne!(pal.dominant, pal.secondary);
        assert_ne!(pal.dominant, pal.tertiary);
        assert_ne!(pal.secondary, pal.tertiary);

        // Single-hue red cover must stay red-family (never fabricate blue secondary/tertiary).
        let mono_red = ColorImage::new([32, 32], vec![Color32::from_rgb(200, 28, 36); 32 * 32]);
        let pal_red = extract_artwork_palette_hue_bucket(&mono_red);
        assert!(!pal_red.is_neutral);
        for c in [pal_red.dominant, pal_red.secondary, pal_red.tertiary] {
            assert!(
                c.r() > c.b() + 60 && c.r() > c.g() + 60,
                "monochrome red cover invented non-red color: {c:?}"
            );
        }

        // Deep saturated cobalt blue (low Rec.709 luma ~0.042) must stay vivid blue, not neutral.
        let cobalt = ColorImage::new([32, 32], vec![Color32::from_rgb(0, 0, 150); 32 * 32]);
        let pal_cobalt = extract_artwork_palette_hue_bucket(&cobalt);
        assert!(!pal_cobalt.is_neutral);
        assert!(
            pal_cobalt.dominant.b() > pal_cobalt.dominant.r() + 80
                && pal_cobalt.dominant.b() > pal_cobalt.dominant.g() + 80,
            "deep cobalt blue cover misclassified: {:?}",
            pal_cobalt.dominant
        );
    }

    #[test]
    fn p90_art_light_and_readable_dim_protect_bright_covers_without_crushing_dark_ones() {
        // Pure white cover -> light_p90 near 1.0, readable_dim pulls luminance down to target.
        let white = ColorImage::new([32, 32], vec![Color32::WHITE; 32 * 32]);
        let amb_white = build_ambient_cover_64(&white);
        assert!(amb_white.light_p90 > 0.95, "got {}", amb_white.light_p90);
        let white_dim = compute_readable_dim(0.78, amb_white.light_p90, 0.44);
        assert!(white_dim < 0.50 && white_dim * amb_white.light_p90 <= 0.45);

        // Dark cover -> light_p90 low, readable_dim keeps full base_dim uncrushed.
        let dark = ColorImage::new([32, 32], vec![Color32::from_rgb(22, 32, 58); 32 * 32]);
        let amb_dark = build_ambient_cover_64(&dark);
        assert!(amb_dark.light_p90 < 0.25, "got {}", amb_dark.light_p90);
        assert!((compute_readable_dim(0.78, amb_dark.light_p90, 0.44) - 0.78).abs() < 1e-5);

        // Mostly dark cover with a 20% bright highlight quadrant -> p90 catches the highlight
        // (far higher than mean luminance) so text over the bright region stays legible.
        let mut spot = vec![Color32::from_rgb(16, 18, 24); 64 * 64];
        for y in 0..30 {
            for x in 0..30 {
                spot[y * 64 + x] = Color32::from_rgb(245, 245, 245);
            }
        }
        let amb_spot = build_ambient_cover_64(&ColorImage::new([64, 64], spot));
        assert!(
            amb_spot.light_p90 > 0.65,
            "p90 should reflect bright highlight region, got {}",
            amb_spot.light_p90
        );
    }
}
