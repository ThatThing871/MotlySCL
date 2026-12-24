// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! True Liquid Glass (`soundcloud_mod`) UI primitives & micro-animations:
//! rounded specular glass panels with corner artwork refraction, frosted cards,
//! spring-responsive buttons/toggles, pills, equalizer bars, and rounded track rows.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Mesh, Painter, Pos2, Rect,
    Response, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};

use crate::artwork::ArtworkCache;
use crate::config::TrackLayout;
use crate::i18n::{
    back_to_tip, playlist_subtitle, tr, tracks_count, view_artist_profile_tip, Language,
};
use crate::models::{Playlist, StreamQuality, Track};
use crate::playback_progress::PlaybackProgressStore;
use crate::ui::artist_links::{
    parse_artist_segments, render_artist_links_with_menu, resolve_segment_target, ArtistLinksStyle,
    ArtistTarget,
};
use crate::ui::display_text::{display_rich_text, display_text, display_tooltip, elided_text};
use crate::ui::icons::{
    paint_heart, paint_heart_scaled, paint_lucide, paint_music_placeholder, paint_pause,
    paint_play, LUCIDE_AUDIO_LINES, LUCIDE_LAYOUT_GRID, LUCIDE_LIST, LUCIDE_PLUS, LUCIDE_X,
};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, format_duration_ms, glass, lerp_color, regular, semibold,
    shade, spring_scale, with_alpha, AMBER_PREVIEW, ERROR_RED, GREEN_GO, ui_text_muted,
    ui_text_primary, ui_text_secondary,
};
use crate::ui::wave_card::{render_track_wave, render_track_wave_virtualized};
use crate::waveform::WaveformCache;

thread_local! {
    static FRAME_PROGRESS_STORE: RefCell<Option<Arc<Mutex<PlaybackProgressStore>>>> =
        const { RefCell::new(None) };
    static FRAME_PENDING_LIKES: RefCell<Vec<(u64, bool)>> = const { RefCell::new(Vec::new()) };
    static FRAME_OWN_PROFILE_LIKE_DELTA: Cell<(Option<u64>, i64)> =
        const { Cell::new((None, 0)) };
}

/// Scoped RAII frame binding exposing in-flight Like/Unlike display targets without
/// mutating confirmed `Track` / library state or allocating when idle (`0 B` heap at rest).
pub struct FrameLikeOverlayGuard {
    active: bool,
}

impl FrameLikeOverlayGuard {
    pub(super) fn enter(
        own_user_id: Option<u64>,
        pending: &HashMap<u64, super::PendingLikeToggle>,
    ) -> Self {
        if pending.is_empty() {
            return Self { active: false };
        }
        let mut own_delta: i64 = 0;
        FRAME_PENDING_LIKES.with(|slot| {
            let mut list = slot.borrow_mut();
            list.clear();
            list.reserve(pending.len());
            for (&tid, p) in pending {
                list.push((tid, p.target_liked));
                own_delta += i64::from(p.target_liked) - i64::from(p.confirmed_liked);
            }
        });
        FRAME_OWN_PROFILE_LIKE_DELTA.with(|cell| {
            cell.set((own_user_id, own_delta));
        });
        Self { active: true }
    }
}

impl Drop for FrameLikeOverlayGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        FRAME_PENDING_LIKES.with(|slot| {
            let mut list = slot.borrow_mut();
            list.clear();
            list.shrink_to_fit();
        });
        FRAME_OWN_PROFILE_LIKE_DELTA.with(|cell| {
            cell.set((None, 0));
        });
    }
}

pub fn resolve_track_like_display(
    confirmed_liked: bool,
    confirmed_count: u64,
    desired: Option<bool>,
) -> (bool, u64) {
    match desired {
        Some(true) if !confirmed_liked => (true, confirmed_count.saturating_add(1)),
        Some(false) if confirmed_liked => (false, confirmed_count.saturating_sub(1)),
        _ => (confirmed_liked, confirmed_count),
    }
}

pub fn effective_track_like(track: &Track) -> (bool, u64) {
    let desired = FRAME_PENDING_LIKES.with(|slot| {
        let list = slot.borrow();
        list.iter()
            .find(|&&(id, _)| id == track.id)
            .map(|&(_, liked)| liked)
    });
    resolve_track_like_display(track.liked, track.likes_count, desired)
}

pub fn effective_profile_likes_delta(profile_user_id: u64) -> i64 {
    FRAME_OWN_PROFILE_LIKE_DELTA.with(|cell| {
        let (own_id, delta) = cell.get();
        if own_id == Some(profile_user_id) {
            delta
        } else {
            0
        }
    })
}

/// Scoped RAII frame binding so `track_row` paints the subtle 2px YouTube progress bar
/// without duplicating RAM or holding any mutex across UI layout.
pub struct FrameProgressGuard;

impl FrameProgressGuard {
    pub fn enter(store: Option<Arc<Mutex<PlaybackProgressStore>>>) -> Self {
        FRAME_PROGRESS_STORE.with(|slot| {
            *slot.borrow_mut() = store;
        });
        Self
    }
}

impl Drop for FrameProgressGuard {
    fn drop(&mut self) {
        FRAME_PROGRESS_STORE.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

pub(crate) fn query_track_progress(track_id: u64) -> Option<(f32, bool)> {
    FRAME_PROGRESS_STORE.with(|slot| {
        let borrow = slot.borrow();
        let store = borrow.as_ref()?;
        let g = store.lock().unwrap_or_else(|e| e.into_inner());
        g.progress_indicator(track_id)
    })
}

pub fn vgradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(Shape::mesh(mesh));
}

pub fn soft_shadow(painter: &Painter, rect: Rect, radius: f32, blur: f32, alpha: f32) {
    if alpha <= 0.005 {
        return;
    }
    let shadow = egui::epaint::Shadow {
        offset: [0, (blur * 0.24).round() as i8],
        blur: blur.clamp(2.0, 64.0) as u8,
        spread: 0,
        color: shade(alpha),
    };
    painter.add(shadow.as_shape(rect, CornerRadius::same(radius.round() as u8)));
}

/// Generates perimeter points along a rounded rectangle inset by `inset`, so multi-color
/// Liquid Glass gradients conform exactly to rounded corners with zero corner bleed.
fn push_rounded_perimeter(rect: Rect, radius: f32, out: &mut Vec<Pos2>) {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    const SEG: usize = 6;
    let corners = [
        (
            pos2(rect.left() + r, rect.top() + r),
            std::f32::consts::PI,
            std::f32::consts::FRAC_PI_2 * 3.0,
        ),
        (
            pos2(rect.right() - r, rect.top() + r),
            std::f32::consts::FRAC_PI_2 * 3.0,
            std::f32::consts::TAU,
        ),
        (
            pos2(rect.right() - r, rect.bottom() - r),
            0.0,
            std::f32::consts::FRAC_PI_2,
        ),
        (
            pos2(rect.left() + r, rect.bottom() - r),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
    ];
    for (c, a0, a1) in corners {
        for i in 0..=SEG {
            let a = a0 + (a1 - a0) * (i as f32 / SEG as f32);
            out.push(pos2(c.x + a.cos() * r, c.y + a.sin() * r));
        }
    }
}

/// Paints a rounded Liquid Glass translucent island (`soundcloud_mod` material):
/// - Soft drop shadow + subtle cover-color ambient halo
/// - Smoked translucent glass fill letting the moving cover-color backdrop glow through
/// - Exact-clipped top-left artwork corner refraction (`--lg-light`) + top specular sheen
/// - Crisp `1px` diagonal lit rim + bright top highlight chord
fn effective_panel_radius(theme: crate::config::ThemePreset, effects: bool, radius: u8) -> u8 {
    if theme == crate::config::ThemePreset::FlatMinimal || !effects {
        radius.min(10)
    } else if theme == crate::config::ThemePreset::DeezerDark {
        radius.min(14)
    } else {
        radius
    }
}

fn resolve_2d_panel_style(
    theme: crate::config::ThemePreset,
    effects: bool,
    base_alpha: u8,
    op: f32,
) -> (Color32, Color32, bool) {
    let scaled_alpha = (f32::from(base_alpha) * op).round().clamp(0.0, 255.0) as u8;
    let min_a = |v: f32| (v * op).round().clamp(0.0, 255.0) as u8;
    match theme {
        crate::config::ThemePreset::OledBlack => (
            Color32::from_rgba_unmultiplied(5, 5, 8, scaled_alpha.max(min_a(242.0))),
            glass(0.08 * op),
            false,
        ),
        crate::config::ThemePreset::DeezerDark => (
            Color32::from_rgba_unmultiplied(23, 20, 30, scaled_alpha.max(min_a(242.0))),
            Color32::from_rgba_unmultiplied(162, 56, 255, min_a(64.0)),
            false,
        ),
        crate::config::ThemePreset::MidnightBlue => (
            Color32::from_rgba_unmultiplied(
                9,
                14,
                28,
                scaled_alpha.max(min_a(if effects { 168.0 } else { 228.0 })),
            ),
            glass(0.11 * op),
            effects,
        ),
        crate::config::ThemePreset::NordDark => (
            Color32::from_rgba_unmultiplied(
                26,
                31,
                42,
                scaled_alpha.max(min_a(if effects { 188.0 } else { 232.0 })),
            ),
            glass(0.10 * op),
            false,
        ),
        crate::config::ThemePreset::RosePine => (
            Color32::from_rgba_unmultiplied(
                24,
                20,
                36,
                scaled_alpha.max(min_a(if effects { 176.0 } else { 230.0 })),
            ),
            glass(0.11 * op),
            effects,
        ),
        crate::config::ThemePreset::FlatMinimal => (
            Color32::from_rgba_unmultiplied(16, 17, 22, scaled_alpha.max(min_a(228.0))),
            glass(0.08 * op),
            false,
        ),
        crate::config::ThemePreset::ApplePearlLight if crate::ui::theme::is_light_theme() => (
            Color32::from_rgba_unmultiplied(
                248,
                249,
                253,
                scaled_alpha.max(min_a(if effects { 216.0 } else { 244.0 })),
            ),
            Color32::from_rgba_unmultiplied(20, 24, 36, min_a(28.0)),
            false,
        ),
        crate::config::ThemePreset::ApplePearlLight | crate::config::ThemePreset::AppleMusicDark => (
            Color32::from_rgba_unmultiplied(
                22,
                20,
                27,
                scaled_alpha.max(min_a(if effects { 166.0 } else { 232.0 })),
            ),
            glass(0.13 * op),
            effects,
        ),
        crate::config::ThemePreset::LiquidGlass => (
            Color32::from_rgba_unmultiplied(
                14,
                15,
                24,
                scaled_alpha.max(min_a(if effects { 156.0 } else { 232.0 })),
            ),
            glass(0.14 * op),
            effects,
        ),
    }
}

pub const GLASS_HOVER_FALLOFF_PTS: f32 = 96.0;

/// Smoothly interpolates Liquid Glass pointer hover caustic intensity using cubic smoothstep
/// over `0.0..=falloff_pts` Euclidean distance from `rect` (`0 B` state, zero idle repaints,
/// and no hard step when panels shrink or expand past a stationary pointer).
pub fn glass_hover_intensity(
    rect: Rect,
    pointer: Option<Pos2>,
    min_intensity: f32,
    max_intensity: f32,
    falloff_pts: f32,
) -> f32 {
    let Some(p) = pointer else {
        return min_intensity;
    };
    if !falloff_pts.is_finite() || falloff_pts <= 0.0 {
        return if rect.contains(p) {
            max_intensity
        } else {
            min_intensity
        };
    }
    let dist = rect.distance_to_pos(p);
    let u = (1.0 - (dist / falloff_pts).clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let smooth = u * u * (3.0 - 2.0 * u);
    min_intensity + (max_intensity - min_intensity) * smooth
}

/// Paints a floating Liquid Glass functional surface (`apple-design` / `liquid-glass.md`):
/// - When the OpenGL Liquid Glass shader is active, captures the clean backdrop BEFORE painting
///   the subtle outer drop shadow / ambient aura, then runs the real-time optical refraction/blur/
///   Fresnel specular callback for `(variant, pass)` so no panel ever bakes its own shadow into
///   the shared refraction FBO.
/// - When disabled, unsupported, or on non-glass themes (`DeezerDark`, `OledBlack`, `FlatMinimal`,
///   `NordDark`), falls back smoothly to crisp 2D glass or opaque surfaces with zero FBO cost.
#[allow(clippy::too_many_arguments)]
pub fn paint_floating_glass_panel(
    painter: &Painter,
    rect: Rect,
    radius: u8,
    base_alpha: u8,
    art_tint: Color32,
    draw_shadow: bool,
    variant: crate::ui::glass_gl::GlassVariant,
    pass: crate::ui::glass_gl::GlassPass,
    opacity_mul: f32,
) {
    let theme = crate::ui::theme::active_theme();
    let effects = crate::ui::theme::backdrop_effects_enabled();
    let eff_radius = effective_panel_radius(theme, effects, radius);
    let cr = CornerRadius::same(eff_radius);
    let r = eff_radius as f32;
    let op = opacity_mul.clamp(0.0, 1.0);

    let will_draw_shadow = effects
        && draw_shadow
        && op > 0.01
        && !matches!(
            theme,
            crate::config::ThemePreset::OledBlack
                | crate::config::ThemePreset::FlatMinimal
                | crate::config::ThemePreset::DeezerDark
        );
    let use_shader = op > 0.01 && crate::ui::glass_gl::should_use_shader();

    if use_shader && will_draw_shadow {
        crate::ui::glass_gl::paint_glass_capture(painter, rect, pass);
    }

    let shadow_alpha = if crate::ui::theme::is_light_theme() {
        0.14 * op
    } else {
        0.34 * op
    };
    if will_draw_shadow {
        soft_shadow(painter, rect, r, 24.0, shadow_alpha);
        if !crate::ui::theme::is_light_theme() {
            let aura = egui::epaint::Shadow {
                offset: [0, 6],
                blur: 30,
                spread: 0,
                color: with_alpha(art_tint, 0.11 * op),
            };
            painter.add(aura.as_shape(rect, cr));
        }
    }

    if use_shader {
        let pointer = painter.ctx().input(|i| i.pointer.latest_pos());
        let hover_intensity =
            glass_hover_intensity(rect, pointer, 0.26, 0.90, GLASS_HOVER_FALLOFF_PTS);
        let spec = crate::ui::glass_gl::GlassSurfaceSpec::for_surface(
            variant,
            pass,
            r,
            op,
            art_tint,
            pointer,
            hover_intensity,
        );
        if crate::ui::glass_gl::paint_glass_surface(painter, rect, spec) {
            return;
        }
    }

    let (body_fill, rim_color, draw_refraction) =
        resolve_2d_panel_style(theme, effects, base_alpha, op);

    painter.rect_filled(rect, cr, body_fill);

    if draw_refraction && op > 0.05 {
        let mut ring = Vec::with_capacity(28);
        push_rounded_perimeter(rect.shrink(0.5), (r - 0.5).max(0.0), &mut ring);
        if ring.len() >= 3 {
            let mut mesh = Mesh::default();
            let center_pt = rect.center();
            mesh.colored_vertex(center_pt, glass(0.015 * op));

            let w = rect.width().max(1.0);
            let h = rect.height().max(1.0);
            let tint_rgb = [art_tint.r() as f32, art_tint.g() as f32, art_tint.b() as f32];
            for &pt in &ring {
                let nx = ((pt.x - rect.left()) / w).clamp(0.0, 1.0);
                let ny = ((pt.y - rect.top()) / h).clamp(0.0, 1.0);
                let corner = ((1.0 - nx * 0.95) * (1.0 - ny * 1.15)).clamp(0.0, 1.0).powi(2);
                let top_sheen = (1.0 - ny * 2.2).clamp(0.0, 1.0) * 0.04;
                let bottom_shade = ((ny - 0.55) / 0.45).clamp(0.0, 1.0) * 0.10;

                let alpha_tint = corner * 0.14;
                let rr = (tint_rgb[0] * alpha_tint + 255.0 * top_sheen).clamp(0.0, 255.0) as u8;
                let gg = (tint_rgb[1] * alpha_tint + 255.0 * top_sheen).clamp(0.0, 255.0) as u8;
                let bb = (tint_rgb[2] * alpha_tint + 255.0 * top_sheen).clamp(0.0, 255.0) as u8;
                let aa = ((alpha_tint + top_sheen + bottom_shade) * 255.0 * op).clamp(0.0, 255.0) as u8;
                mesh.colored_vertex(pt, Color32::from_rgba_unmultiplied(rr, gg, bb, aa));
            }
            let n = ring.len() as u32;
            for i in 0..n {
                mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % n));
            }
            painter.add(Shape::mesh(mesh));
        }
    }

    // Clean, uniform 1px outer glass rim
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(1.0_f32, rim_color),
        StrokeKind::Inside,
    );
}

/// Convenience wrapper for floating Regular-variant Liquid Glass panels on the Middle layer.
pub fn paint_liquid_glass_panel(
    painter: &Painter,
    rect: Rect,
    radius: u8,
    base_alpha: u8,
    art_tint: Color32,
    draw_shadow: bool,
) {
    paint_floating_glass_panel(
        painter,
        rect,
        radius,
        base_alpha,
        art_tint,
        draw_shadow,
        crate::ui::glass_gl::GlassVariant::RegularPanel,
        crate::ui::glass_gl::GlassPass::Middle,
        1.0,
    );
}

/// Pre-allocated paint slots for an auto-sized `Order::Foreground` Liquid Glass popover:
/// `capture` runs strictly before `shadow`, and `shadow` strictly before `glass`, keeping all
/// `Shape::Callback`s outside `Shape::Vec` and strictly behind popover controls / above `Middle`.
#[derive(Clone, Copy)]
pub struct ForegroundGlassSlots {
    pub capture: egui::layers::ShapeIdx,
    pub shadow: egui::layers::ShapeIdx,
    pub glass: egui::layers::ShapeIdx,
}

pub fn reserve_foreground_glass_slots(painter: &Painter) -> ForegroundGlassSlots {
    ForegroundGlassSlots {
        capture: painter.add(Shape::Noop),
        shadow: painter.add(Shape::Noop),
        glass: painter.add(Shape::Noop),
    }
}

/// Deferred three-slot foreground glass painter for auto-sized `Order::Foreground` popovers:
/// caller reserves slots via [`reserve_foreground_glass_slots`] BEFORE rendering popover contents,
/// then fills them once `panel_rect` is known so the pre-shadow capture never bakes the drop shadow.
pub fn fill_foreground_glass_slots(
    painter: &Painter,
    slots: ForegroundGlassSlots,
    rect: Rect,
    radius: u8,
    base_alpha: u8,
    art_tint: Color32,
    opacity_mul: f32,
) {
    let theme = crate::ui::theme::active_theme();
    let effects = crate::ui::theme::backdrop_effects_enabled();
    let eff_radius = effective_panel_radius(theme, effects, radius);
    let cr = CornerRadius::same(eff_radius);
    let r = eff_radius as f32;
    let op = opacity_mul.clamp(0.0, 1.0);
    if op <= 0.01 {
        return;
    }

    let will_draw_shadow = effects
        && !matches!(
            theme,
            crate::config::ThemePreset::OledBlack
                | crate::config::ThemePreset::FlatMinimal
                | crate::config::ThemePreset::DeezerDark
        );

    if will_draw_shadow {
        if let Some(cap_shape) = crate::ui::glass_gl::glass_capture_shape(
            rect,
            crate::ui::glass_gl::GlassPass::Foreground,
        ) {
            painter.set(slots.capture, cap_shape);
        }
        let drop = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: shade(0.42 * op),
        };
        painter.set(slots.shadow, Shape::from(drop.as_shape(rect, cr)));
    }

    if crate::ui::glass_gl::should_use_shader() {
        let pointer = painter.ctx().input(|i| i.pointer.latest_pos());
        let hover_intensity =
            glass_hover_intensity(rect, pointer, 0.25, 0.85, GLASS_HOVER_FALLOFF_PTS);
        let spec = crate::ui::glass_gl::GlassSurfaceSpec::for_surface(
            crate::ui::glass_gl::GlassVariant::RegularPanel,
            crate::ui::glass_gl::GlassPass::Foreground,
            r,
            op,
            art_tint,
            pointer,
            hover_intensity,
        );
        if let Some(cb_shape) = crate::ui::glass_gl::glass_surface_shape(rect, spec) {
            painter.set(slots.glass, cb_shape);
            return;
        }
    }

    let (fill, rim, _) = resolve_2d_panel_style(theme, effects, base_alpha.max(220), op);
    painter.set(
        slots.glass,
        Shape::Vec(vec![
            egui::epaint::RectShape::filled(rect, cr, fill).into(),
            egui::epaint::RectShape::stroke(rect, cr, Stroke::new(1.0_f32, rim), StrokeKind::Inside)
                .into(),
        ]),
    );
}

/// Paints a soft Apple HIG scroll-edge feather (`scroll-views.md › Scroll edge effects`)
/// in the content layer right before floating bars capture the framebuffer.
pub fn paint_scroll_edge_fade(
    painter: &Painter,
    rect: Rect,
    top_to_bottom: bool,
    max_alpha: f32,
) {
    if !rect.is_positive() || max_alpha <= 0.005 {
        return;
    }
    let a = (max_alpha.clamp(0.0, 1.0) * 255.0) as u8;
    let opaque = if crate::ui::theme::is_light_theme() {
        Color32::from_rgba_unmultiplied(234, 236, 242, a)
    } else {
        Color32::from_rgba_unmultiplied(8, 8, 14, a)
    };
    let clear = Color32::TRANSPARENT;
    let (top_c, bot_c) = if top_to_bottom {
        (opaque, clear)
    } else {
        (clear, opaque)
    };
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top_c);
    mesh.colored_vertex(rect.right_top(), top_c);
    mesh.colored_vertex(rect.right_bottom(), bot_c);
    mesh.colored_vertex(rect.left_bottom(), bot_c);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Paints a luminous frosted selection pill (sidebar nav indicator / segmented control)
/// without nesting a second GLSL capture callback inside an existing glass panel (Apple HIG).
pub fn paint_luminous_tab_pill(
    painter: &Painter,
    rect: Rect,
    radius: u8,
    accent: Color32,
    opacity: f32,
    tinted_fill: bool,
) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 0.01 || !rect.is_positive() {
        return;
    }
    let cr = CornerRadius::same(radius);
    let light = crate::ui::theme::is_light_theme();
    let fill = if tinted_fill {
        with_alpha(accent, if light { 0.18 * op } else { 0.28 * op })
    } else if light {
        Color32::from_rgba_unmultiplied(255, 255, 255, (196.0 * op) as u8)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, (34.0 * op) as u8)
    };
    painter.rect_filled(rect, cr, fill);
    if rect.width() > f32::from(radius) * 2.2 {
        let inset = f32::from(radius).max(6.0);
        painter.line_segment(
            [
                pos2(rect.left() + inset, rect.top() + 0.8),
                pos2(rect.right() - inset, rect.top() + 0.8),
            ],
            Stroke::new(
                1.0_f32,
                with_alpha(Color32::WHITE, if light { 0.85 * op } else { 0.24 * op }),
            ),
        );
    }
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(
            1.0_f32,
            if light {
                Color32::from_rgba_unmultiplied(20, 24, 36, (26.0 * op) as u8)
            } else {
                glass(0.20 * op)
            },
        ),
        StrokeKind::Inside,
    );
}

/// Paints a refined Apple HIG Standard Material 2D content card (Wave track cards, Daily Mix
/// Hero, playlist/user cards, active rows, and Now Playing Queue dock) with zero heap allocation
/// and zero extra GPU capture passes — keeping Real Liquid Glass GLSL strictly reserved for
/// floating functional surfaces (`materials.md › Liquid Glass`).
pub fn paint_liquid_glass_card(
    painter: &Painter,
    rect: Rect,
    radius: u8,
    hover_t: f32,
    accent: Option<Color32>,
) {
    if !rect.is_positive() {
        return;
    }
    let theme = crate::ui::theme::active_theme();
    let effects = crate::ui::theme::backdrop_effects_enabled();
    let eff_radius = if theme == crate::config::ThemePreset::FlatMinimal || !effects {
        radius.min(10)
    } else if theme == crate::config::ThemePreset::DeezerDark {
        radius.min(12)
    } else {
        radius
    };
    let cr = CornerRadius::same(eff_radius);
    let light = crate::ui::theme::is_light_theme();

    if effects
        && !matches!(
            theme,
            crate::config::ThemePreset::OledBlack
                | crate::config::ThemePreset::FlatMinimal
                | crate::config::ThemePreset::DeezerDark
        )
    {
        let shadow_a = if light {
            0.06 + 0.06 * hover_t
        } else {
            0.14 + 0.14 * hover_t
        };
        let shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: if light { 14 } else { 18 },
            spread: 0,
            color: shade(shadow_a),
        };
        painter.add(shadow.as_shape(rect, cr));
    }

    let base_fill = match theme {
        crate::config::ThemePreset::ApplePearlLight if light => Color32::from_rgba_unmultiplied(
            255,
            255,
            255,
            (226.0 + 22.0 * hover_t) as u8,
        ),
        crate::config::ThemePreset::ApplePearlLight | crate::config::ThemePreset::AppleMusicDark => {
            Color32::from_rgba_unmultiplied(24, 23, 31, (152.0 + 26.0 * hover_t) as u8)
        }
        crate::config::ThemePreset::OledBlack => {
            Color32::from_rgba_unmultiplied(10, 10, 14, (232.0 + 14.0 * hover_t) as u8)
        }
        crate::config::ThemePreset::DeezerDark => Color32::from_rgba_unmultiplied(
            (30.0 + 9.0 * hover_t) as u8,
            (26.0 + 8.0 * hover_t) as u8,
            (40.0 + 12.0 * hover_t) as u8,
            244,
        ),
        crate::config::ThemePreset::MidnightBlue => {
            Color32::from_rgba_unmultiplied(15, 22, 42, (158.0 + 24.0 * hover_t) as u8)
        }
        crate::config::ThemePreset::NordDark => {
            Color32::from_rgba_unmultiplied(33, 39, 54, (176.0 + 22.0 * hover_t) as u8)
        }
        crate::config::ThemePreset::RosePine => {
            Color32::from_rgba_unmultiplied(30, 25, 44, (158.0 + 24.0 * hover_t) as u8)
        }
        crate::config::ThemePreset::FlatMinimal => {
            Color32::from_rgba_unmultiplied(22, 24, 31, (222.0 + 16.0 * hover_t) as u8)
        }
        crate::config::ThemePreset::LiquidGlass => {
            let a = if effects {
                (132.0 + 28.0 * hover_t) as u8
            } else {
                (220.0 + 16.0 * hover_t) as u8
            };
            Color32::from_rgba_unmultiplied(17, 19, 28, a)
        }
    };

    let fill = match accent {
        Some(acc) => lerp_color(base_fill, with_alpha(acc, 0.24), 0.34 + 0.34 * hover_t),
        None => base_fill,
    };
    painter.rect_filled(rect, cr, fill);

    // Subtle specular top highlight hairline inside rounded corners for calm studio depth
    if effects
        && !matches!(
            theme,
            crate::config::ThemePreset::OledBlack
                | crate::config::ThemePreset::FlatMinimal
                | crate::config::ThemePreset::DeezerDark
        )
        && rect.width() > f32::from(eff_radius) * 2.5
    {
        let inset = f32::from(eff_radius).max(6.0);
        let top_a = if light {
            0.70 + 0.15 * hover_t
        } else {
            0.12 + 0.07 * hover_t
        };
        painter.line_segment(
            [
                pos2(rect.left() + inset, rect.top() + 0.8),
                pos2(rect.right() - inset, rect.top() + 0.8),
            ],
            Stroke::new(1.0_f32, with_alpha(Color32::WHITE, top_a)),
        );
    }

    let rim = match accent {
        Some(acc) => with_alpha(acc, 0.42 + 0.24 * hover_t),
        None if theme == crate::config::ThemePreset::DeezerDark => {
            Color32::from_rgba_unmultiplied(162, 56, 255, (42.0 + 48.0 * hover_t) as u8)
        }
        None if light => {
            Color32::from_rgba_unmultiplied(20, 24, 36, (18.0 + 22.0 * hover_t) as u8)
        }
        None => glass(if effects { 0.11 + 0.08 * hover_t } else { 0.09 + 0.05 * hover_t }),
    };
    painter.rect_stroke(rect, cr, Stroke::new(1.0_f32, rim), StrokeKind::Inside);
}

/// Paints a hairline divider inside Settings / Glass cards.
pub fn card_divider(ui: &mut Ui) {
    ui.add_space(6.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, glass(0.07));
    ui.add_space(6.0);
}

fn radial_glow(painter: &Painter, center: Pos2, rx: f32, ry: f32, color: Color32) {
    const STEPS: usize = 36;
    const RINGS: [(f32, f32); 4] = [(0.0, 1.0), (0.36, 0.56), (0.72, 0.16), (1.0, 0.0)];
    let mut mesh = Mesh::default();
    for &(t, a) in &RINGS {
        for i in 0..STEPS {
            let (s, c) = (i as f32 / STEPS as f32 * std::f32::consts::TAU).sin_cos();
            mesh.colored_vertex(center + vec2(c * rx, s * ry) * t, color.gamma_multiply(a));
        }
    }
    let at = |ring: usize, i: usize| (ring * STEPS + i % STEPS) as u32;
    for ring in 0..RINGS.len() - 1 {
        for i in 0..STEPS {
            mesh.add_triangle(at(ring, i), at(ring, i + 1), at(ring + 1, i));
            mesh.add_triangle(at(ring, i + 1), at(ring + 1, i + 1), at(ring + 1, i));
        }
    }
    painter.add(mesh);
}

pub fn ambient_backdrop(painter: &Painter, screen: Rect, accent: Color32, brightness: f32) {
    let b = brightness.clamp(0.4, 1.6);
    let light = crate::ui::theme::is_light_theme();
    painter.rect_filled(screen, 0.0, crate::ui::theme::ui_bg_base());
    let g1_alpha = if light { (0.14 * b).min(0.24) } else { (0.24 * b).min(0.48) };
    let g2_alpha = if light { (0.10 * b).min(0.18) } else { (0.16 * b).min(0.36) };
    radial_glow(
        painter,
        pos2(
            screen.left() + screen.width() * 0.20,
            screen.top() + screen.height() * 0.16,
        ),
        screen.width() * 0.52,
        screen.height() * 0.56,
        with_alpha(accent, g1_alpha),
    );
    let secondary = lerp_color(accent, Color32::from_rgb(76, 86, 200), 0.58);
    radial_glow(
        painter,
        pos2(
            screen.left() + screen.width() * 0.84,
            screen.top() + screen.height() * 0.78,
        ),
        screen.width() * 0.44,
        screen.height() * 0.48,
        with_alpha(secondary, g2_alpha),
    );
    if !light {
        vgradient(painter, screen, shade(0.06), shade(0.42));
    }
}

const ARTWORK_VIEWPORT_BUFFER_Y: f32 = 360.0;

pub fn paint_artwork(
    ui: &Ui,
    artwork: &mut ArtworkCache,
    url: Option<&str>,
    rect: Rect,
    radius: f32,
) {
    paint_artwork_alpha(ui, artwork, url, rect, radius, 1.0);
}

/// Paints rounded artwork with a smooth 220ms crossfade when a newly fetched cover finishes
/// decoding (eliminating jarring pop-in during fast scrolling at ~0 KB RAM and 0% idle CPU).
pub fn paint_artwork_alpha(
    ui: &Ui,
    artwork: &mut ArtworkCache,
    url: Option<&str>,
    rect: Rect,
    radius: f32,
    alpha_mul: f32,
) {
    let buffered_rect = rect.expand2(vec2(0.0, ARTWORK_VIEWPORT_BUFFER_Y));
    if !ui.is_rect_visible(buffered_rect) {
        return;
    }
    let cr = CornerRadius::same(radius.round() as u8);
    let draw_visible = ui.is_rect_visible(rect);
    let animate = crate::ui::theme::backdrop_effects_enabled();
    if let Some(u) = url {
        if let Some((tex, raw_fade)) = artwork.get_or_request_with_fade(ui.ctx(), u, 0.22) {
            if draw_visible {
                let fade = if animate {
                    if raw_fade < 1.0 {
                        ui.ctx().request_repaint();
                    }
                    ease_out_cubic(raw_fade)
                } else {
                    1.0
                };
                let eff_a = (fade * alpha_mul).clamp(0.0, 1.0);
                if eff_a < 0.995 {
                    paint_music_placeholder(ui.ctx(), ui.painter(), rect, cr);
                }
                let tint = if eff_a >= 0.995 {
                    Color32::WHITE
                } else {
                    Color32::from_white_alpha((eff_a * 255.0).round() as u8)
                };
                ui.painter().add(
                    egui::epaint::RectShape::filled(rect, cr, tint)
                        .with_texture(tex.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
                );
                ui.painter().rect_stroke(
                    rect,
                    cr,
                    Stroke::new(0.8_f32, glass(0.14 * eff_a)),
                    StrokeKind::Inside,
                );
            }
            return;
        }
    }
    if draw_visible {
        paint_music_placeholder(ui.ctx(), ui.painter(), rect, cr);
    }
}

/// Paints the active track artwork in Player Bar / Miniplayer so `ArtworkMode::NowPlayingOnly`
/// keeps active track cover visible while disabling all background row thumbnail downloads.
pub fn paint_artwork_active(
    ui: &Ui,
    artwork: &mut ArtworkCache,
    url: Option<&str>,
    rect: Rect,
    radius: f32,
) {
    let cr = CornerRadius::same(radius.round() as u8);
    if let Some(u) = url {
        if let Some(tex) = artwork.get_or_request_active_thumb(ui.ctx(), u) {
            ui.painter().add(
                egui::epaint::RectShape::filled(rect, cr, Color32::WHITE)
                    .with_texture(tex.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
            );
            ui.painter().rect_stroke(
                rect,
                cr,
                Stroke::new(0.8_f32, glass(0.14)),
                StrokeKind::Inside,
            );
            return;
        }
    }
    paint_music_placeholder(ui.ctx(), ui.painter(), rect, cr);
}

pub fn paint_artwork_hero_on(
    ctx: &egui::Context,
    painter: &Painter,
    artwork: &mut ArtworkCache,
    url: Option<&str>,
    rect: Rect,
    radius: f32,
) {
    let cr = CornerRadius::same(radius.round() as u8);
    if let Some(u) = url {
        if let Some(tex) = artwork.get_or_request_hero(ctx, u) {
            painter.add(
                egui::epaint::RectShape::filled(rect, cr, Color32::WHITE)
                    .with_texture(tex.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
            );
            painter.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0_f32, glass(0.20)),
                StrokeKind::Inside,
            );
            return;
        }
    }
    paint_music_placeholder(ctx, painter, rect, cr);
}

pub fn paint_equalizer_bars(painter: &Painter, rect: Rect, time: f64, color: Color32) {
    let bar_w = (rect.width() * 0.22).max(2.4);
    let gap = (rect.width() - bar_w * 3.0) / 2.0;
    let freqs = [5.2f64, 7.1, 6.0];
    let phases = [0.0f64, 2.1, 4.3];
    let cr = CornerRadius::same(2);
    for i in 0..3 {
        let wave = ((time * freqs[i] + phases[i]).sin() * 0.5 + 0.5) as f32;
        let h = rect.height() * (0.28 + 0.70 * wave);
        let x = rect.left() + i as f32 * (bar_w + gap);
        let bar = Rect::from_min_max(pos2(x, rect.bottom() - h), pos2(x + bar_w, rect.bottom()));
        painter.rect_filled(bar, cr, color);
    }
}

pub fn paint_spinner(painter: &Painter, center: Pos2, radius: f32, time: f64, color: Color32) {
    painter.circle_stroke(center, radius, Stroke::new(2.0_f32, with_alpha(color, 0.16)));
    let start = (time * 6.0) as f32;
    let sweep = std::f32::consts::PI * 1.35;
    let steps = 28;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let a = start + sweep * (i as f32 / steps as f32);
        pts.push(center + vec2(a.cos() * radius, a.sin() * radius));
    }
    painter.add(Shape::line(pts, Stroke::new(2.2_f32, color)));
}

/// Paints single-line truncated text onto any `Painter` (including clipped sub-painters)
/// without creating a child `Ui` or advancing the parent's auto-ID counter.
///
/// Uses `Color32::PLACEHOLDER` inside the `LayoutJob` so animating text alpha/color
/// hits `egui::GalleyCache` on every frame instead of re-shaping text from scratch.
pub fn paint_text_elided_on(
    ctx: &egui::Context,
    painter: &Painter,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    let mut job = egui::text::LayoutJob::single_section(
        elided_text(ctx, text, &font, max_width.max(12.0)).into_owned(),
        egui::text::TextFormat::simple(font, Color32::PLACEHOLDER),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(12.0));
    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    let rect = Rect::from_min_size(pos, galley.size());
    painter.galley(pos, galley, color);
    rect
}

pub fn text_elided(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    paint_text_elided_on(ui.ctx(), ui.painter(), pos, text, font, color, max_width)
}

pub fn pill_button(ui: &mut Ui, label: &str, primary: bool, accent: Color32) -> Response {
    let font = semibold(13.0);
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font,
        if primary {
            Color32::WHITE
        } else {
            ui_text_primary()
        },
    );
    let size = galley.size() + vec2(28.0, 14.0);
    let (base_rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14));
    let sc = spring_scale(
        ui.ctx(),
        resp.id,
        resp.hovered(),
        resp.is_pointer_button_down_on(),
    );
    let rect = Rect::from_center_size(base_rect.center(), base_rect.size() * sc);
    let r = (rect.height() * 0.5).round() as u8;
    let fill = if primary {
        lerp_color(with_alpha(accent, 0.90), Color32::WHITE, 0.14 * h)
    } else {
        glass(0.08 + 0.08 * h)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(r), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(r),
        Stroke::new(
            1.0_f32,
            if primary {
                glass(0.28 + 0.14 * h)
            } else {
                glass(0.14 + 0.10 * h)
            },
        ),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        rect.center() - galley.size() * 0.5,
        galley,
        if primary {
            Color32::WHITE
        } else {
            ui_text_primary()
        },
    );
    resp
}

pub fn chip_toggle(ui: &mut Ui, label: &str, selected: bool, accent: Color32) -> Response {
    let font = semibold(12.5);
    let fg = if selected {
        Color32::WHITE
    } else {
        ui_text_secondary()
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    let size = galley.size() + vec2(22.0, 12.0);
    let (base_rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12));
    let s = ease_out_cubic(anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.16));
    let sc = if resp.is_pointer_button_down_on() {
        0.96
    } else {
        1.0
    };
    let rect = Rect::from_center_size(base_rect.center(), base_rect.size() * sc);
    let r = (rect.height() * 0.5).round() as u8;
    let fill = lerp_color(glass(0.07 + 0.06 * h), with_alpha(accent, 0.86), s);
    ui.painter().rect_filled(rect, CornerRadius::same(r), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(r),
        Stroke::new(1.0_f32, lerp_color(glass(0.12 + 0.06 * h), glass(0.32), s)),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        rect.center() - galley.size() * 0.5,
        galley,
        lerp_color(
            lerp_color(ui_text_secondary(), ui_text_primary(), h),
            Color32::WHITE,
            s,
        ),
    );
    resp
}

pub fn toggle_switch(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    on: &mut bool,
    accent: Color32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(44.0, 24.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let mut changed = false;
    if resp.clicked() {
        *on = !*on;
        changed = true;
    }
    let target = if *on { 1.0_f32 } else { 0.0_f32 };
    let (raw_t, vel) = crate::ui::spring::spring_f32(
        ui.ctx(),
        Id::new(("motly_sw", id_salt)),
        target,
        460.0,
        30.0,
        0.002,
    );
    let t = raw_t.clamp(0.0, 1.0);
    let bg = lerp_color(glass(0.14), accent, t);
    ui.painter().rect_filled(rect, CornerRadius::same(12), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0_f32, glass(0.18)),
        StrokeKind::Inside,
    );
    let vel_stretch = (vel.abs() * 0.025).min(0.14);
    let stretch = if resp.is_pointer_button_down_on() {
        1.15
    } else {
        1.0 + vel_stretch
    };
    let knob_x = egui::lerp((rect.left() + 12.0)..=(rect.right() - 12.0), t);
    let knob_r = Rect::from_center_size(pos2(knob_x, rect.center().y), vec2(18.0 * stretch, 18.0));
    ui.painter().rect_filled(knob_r, CornerRadius::same(9), Color32::WHITE);
    if crate::ui::theme::is_light_theme() {
        ui.painter().rect_stroke(
            knob_r,
            CornerRadius::same(9),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(18, 22, 34, 24)),
            StrokeKind::Outside,
        );
    }
    changed
}

pub fn quality_pill(
    painter: &Painter,
    left_center: Pos2,
    quality: StreamQuality,
    accent: Color32,
) -> f32 {
    let label = quality.badge();
    let (fg, bg, border) = if quality.is_preview() {
        (
            AMBER_PREVIEW,
            with_alpha(AMBER_PREVIEW, 0.18),
            with_alpha(AMBER_PREVIEW, 0.42),
        )
    } else if quality.is_hq() {
        (
            GREEN_GO,
            with_alpha(GREEN_GO, 0.16),
            with_alpha(GREEN_GO, 0.38),
        )
    } else {
        (ui_text_secondary(), with_alpha(accent, 0.12), glass(0.14))
    };
    let galley = painter.layout_no_wrap(label.to_string(), bold(9.5), fg);
    let size = galley.size() + vec2(12.0, 6.0);
    let rect = Rect::from_min_size(pos2(left_center.x, left_center.y - size.y * 0.5), size);
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    painter.galley(rect.center() - galley.size() * 0.5, galley, fg);
    size.x
}

/// Identifies which in-memory song list a user requested removing a track from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveTrackTarget {
    Search(usize),
    RecentHistory(usize),
    Likes(usize),
    DiscoverCharts(usize),
    DiscoverPlaylist(usize),
    Playlist { playlist_id: u64, index: usize },
    FollowingFeed(usize),
    ProfilePopular(usize),
    ProfileTracks(usize),
    ProfileReposts(usize),
    ProfileLikes(usize),
    ProfilePlaylist(usize),
}

#[derive(Default)]
pub struct TrackRowAction {
    pub play: bool,
    pub toggle_play_pause: bool,
    pub seek_fraction: Option<f32>,
    pub play_next: bool,
    pub toggle_like: bool,
    pub enqueue: bool,
    pub remove: bool,
    pub move_up: bool,
    pub move_down: bool,
    pub open_artist: Option<ArtistTarget>,
    pub copy_link: bool,
}

impl TrackRowAction {
    pub fn any_triggered(&self) -> bool {
        self.play
            || self.toggle_play_pause
            || self.seek_fraction.is_some()
            || self.play_next
            || self.toggle_like
            || self.enqueue
            || self.remove
            || self.move_up
            || self.move_down
            || self.open_artist.is_some()
            || self.copy_link
    }

    pub fn resolved_seek_secs(&self, track: &Track) -> Option<f64> {
        let frac = self.seek_fraction?;
        Some((track.duration_ms as f64 / 1000.0) * f64::from(frac.clamp(0.0, 0.995)))
    }
}

/// Shared track-level actions emitted by list, grid, and wave views.
#[derive(Default)]
pub struct TrackListActions {
    pub play_track_in_list: Option<(usize, Vec<Track>)>,
    pub play_track_in_list_at: Option<(usize, Vec<Track>, f64)>,
    pub toggle_play_pause: bool,
    pub seek_current_secs: Option<f64>,
    pub toggle_like: Option<(u64, bool)>,
    pub enqueue_track: Option<Track>,
    pub play_next_track: Option<Track>,
    pub copy_track_link: Option<String>,
    pub open_artist: Option<ArtistTarget>,
}

impl TrackListActions {
    pub fn apply(
        &mut self,
        track: &Track,
        current_id: Option<u64>,
        r: TrackRowAction,
        make_queue: impl FnOnce() -> (usize, Vec<Track>),
    ) {
        if r.toggle_play_pause {
            self.toggle_play_pause = true;
        } else if let Some(secs) = r.resolved_seek_secs(track) {
            if current_id == Some(track.id) {
                self.seek_current_secs = Some(secs);
            } else {
                let (idx, list) = make_queue();
                self.play_track_in_list_at = Some((idx, list, secs));
            }
        } else if r.play {
            self.play_track_in_list = Some(make_queue());
        }
        if r.toggle_like {
            let (liked, _) = effective_track_like(track);
            self.toggle_like = Some((track.id, !liked));
        }
        if r.enqueue {
            self.enqueue_track = Some(track.clone());
        }
        if r.play_next {
            self.play_next_track = Some(track.clone());
        }
        if r.copy_link {
            self.copy_track_link = track.permalink_url.clone();
        }
        if let Some(aid) = r.open_artist {
            self.open_artist = Some(aid);
        }
    }
}

/// Paints the subtle YouTube-style resume bar along the bottom edge of square track artwork.
pub(crate) fn paint_cover_resume_bar(
    painter: &Painter,
    art_r: Rect,
    track_id: u64,
    accent: Color32,
) {
    if let Some((frac, _completed)) = query_track_progress(track_id) {
        let bar_h = 2.5;
        let bar_bg = Rect::from_min_max(
            pos2(art_r.left() + 4.0, art_r.bottom() - bar_h - 3.0),
            pos2(art_r.right() - 4.0, art_r.bottom() - 3.0),
        );
        painter.rect_filled(bar_bg, CornerRadius::same(2), shade(0.50));
        let fill_w = (bar_bg.width() * frac.clamp(0.0, 1.0)).max(2.0);
        painter.rect_filled(
            Rect::from_min_size(bar_bg.min, vec2(fill_w, bar_h)),
            CornerRadius::same(2),
            accent,
        );
    }
}

/// Paints a compact repost badge pill at the top-left corner of square track artwork.
pub(crate) fn paint_cover_repost_badge(painter: &Painter, art_r: Rect, badge: Option<&str>) {
    if let Some(badge) = badge {
        let bg_g = painter.layout_no_wrap(badge.to_string(), bold(9.0), Color32::WHITE);
        let pill_r = Rect::from_min_size(
            pos2(art_r.left() + 6.0, art_r.top() + 6.0),
            bg_g.size() + vec2(10.0, 5.0),
        );
        painter.rect_filled(pill_r, CornerRadius::same(6), shade(0.66));
        painter.galley(pill_r.center() - bg_g.size() * 0.5, bg_g, Color32::WHITE);
    }
}

/// Shared track menu items rendered inside both right-click context menus and the Wave `•••` menu.
pub(crate) fn render_track_context_menu_items(
    ui: &mut Ui,
    track: &Track,
    show_remove: bool,
    lang: Language,
    act: &mut TrackRowAction,
) {
    let s = tr(lang);
    ui.set_min_width(188.0);
    if ui.button(s.ctx_play_now).clicked() {
        act.play = true;
        ui.close();
    }
    if ui.button(s.ctx_play_next).clicked() {
        act.play_next = true;
        ui.close();
    }
    if show_remove {
        if ui.button(s.ctx_move_up).clicked() {
            act.move_up = true;
            ui.close();
        }
        if ui.button(s.ctx_move_down).clicked() {
            act.move_down = true;
            ui.close();
        }
        if ui.button(s.remove_from_queue_tip).clicked() {
            act.remove = true;
            ui.close();
        }
    } else {
        if ui.button(s.add_to_queue_tip).clicked() {
            act.enqueue = true;
            ui.close();
        }
        if ui.button(s.remove_from_list_tip).clicked() {
            act.remove = true;
            ui.close();
        }
    }
    ui.separator();
    let (liked, _) = effective_track_like(track);
    let like_lbl = if liked {
        s.unlike_track_tip
    } else {
        s.like_track_tip
    };
    if ui.button(like_lbl).clicked() {
        act.toggle_like = true;
        ui.close();
    }
    let segments = parse_artist_segments(&track.artist, track.uploader_name.as_deref());
    let mut emitted_artist = false;
    if segments.len() > 1 {
        for seg in segments.iter().take(6) {
            if let Some(target) = resolve_segment_target(track, seg.name, segments.len()) {
                emitted_artist = true;
                let lbl = display_text(&view_artist_profile_tip(lang, seg.name)).into_owned();
                if ui.button(lbl).clicked() {
                    act.open_artist = Some(target);
                    ui.close();
                }
            }
        }
    }
    if !emitted_artist {
        if let Some(aid) = track.artist_id.filter(|&id| id > 0) {
            if ui.button(s.ctx_view_artist).clicked() {
                act.open_artist = Some(ArtistTarget::ById(aid));
                ui.close();
            }
        }
    }
    if track.permalink_url.as_deref().is_some_and(|u| !u.is_empty())
        && ui.button(s.ctx_copy_link).clicked()
    {
        act.copy_link = true;
        ui.close();
    }
}

/// Shared right-click context menu for List rows, Web Grid cards, and Wave Stream cards.
pub(crate) fn render_track_context_menu(
    resp: &egui::Response,
    track: &Track,
    show_remove: bool,
    lang: Language,
    act: &mut TrackRowAction,
) {
    resp.context_menu(|ui| {
        render_track_context_menu_items(ui, track, show_remove, lang, act);
    });
}

#[allow(clippy::too_many_arguments)]
pub fn track_row(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    index: usize,
    track: &Track,
    is_current: bool,
    is_playing: bool,
    show_remove: bool,
    compact: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
) -> TrackRowAction {
    track_row_with_repost(
        ui,
        id_salt,
        index,
        track,
        is_current,
        is_playing,
        show_remove,
        compact,
        artwork,
        accent,
        time,
        lang,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn track_row_with_repost(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    index: usize,
    track: &Track,
    is_current: bool,
    is_playing: bool,
    show_remove: bool,
    compact: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
    repost_badge: Option<&str>,
    repost_by: Option<&str>,
) -> TrackRowAction {
    let mut act = TrackRowAction::default();
    let s = tr(lang);

    let row_h = if compact { 48.0 } else { 58.0 };
    let art_side = if compact { 36.0 } else { 44.0 };
    let row_w = ui.available_width().max(260.0);
    let (rect, row_resp) = ui.allocate_exact_size(vec2(row_w, row_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return act;
    }

    let id = ui.id().with(id_salt);
    let pointer_in_row = ui.rect_contains_pointer(rect);
    let h = ease_out_cubic(crate::ui::track_anim::anim_bool(
        ui.ctx(),
        id,
        crate::ui::track_anim::SLOT_ROW_HOVER,
        pointer_in_row,
        0.13,
    ));

    if is_current {
        paint_liquid_glass_card(ui.painter(), rect, 11, h, Some(accent));
    } else if h > 0.01 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(11), glass(0.075 * h));
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(11),
            Stroke::new(1.0_f32, glass(0.11 * h)),
            StrokeKind::Inside,
        );
    }

    // Track number / live equalizer / play hover indicator
    let num_center = pos2(rect.left() + 20.0, rect.center().y);
    if is_current && is_playing {
        paint_equalizer_bars(
            ui.painter(),
            Rect::from_center_size(num_center, vec2(14.0, 14.0)),
            time,
            accent,
        );
    } else if pointer_in_row {
        paint_play(ui.painter(), num_center, 6.2, ui_text_primary());
    } else {
        ui.painter().text(
            num_center,
            Align2::CENTER_CENTER,
            format!("{}", index + 1),
            regular(12.5),
            if is_current { accent } else { ui_text_muted() },
        );
    }

    // Cover art thumbnail (clean 8px rounded glass border)
    let art_rect = Rect::from_center_size(
        pos2(rect.left() + 40.0 + art_side * 0.5, rect.center().y),
        Vec2::splat(art_side),
    );
    paint_artwork(
        ui,
        artwork,
        track
            .artwork_url
            .as_deref()
            .or(track.artist_avatar_url.as_deref()),
        art_rect,
        8.0,
    );
    if let Some((ratio, completed)) = query_track_progress(track.id) {
        let inset = 3.0;
        let bar_h = 2.5;
        let rail = Rect::from_min_max(
            pos2(art_rect.left() + inset, art_rect.bottom() - bar_h - 1.5),
            pos2(art_rect.right() - inset, art_rect.bottom() - 1.5),
        );
        ui.painter()
            .rect_filled(rail, CornerRadius::same(1), Color32::from_black_alpha(165));
        let fill_w = (rail.width() * ratio.clamp(0.0, 1.0)).max(2.0);
        let fill = Rect::from_min_max(rail.min, pos2(rail.left() + fill_w, rail.max.y));
        let fill_col = if completed {
            with_alpha(accent, 0.72)
        } else {
            accent
        };
        ui.painter().rect_filled(fill, CornerRadius::same(1), fill_col);
    }
    if pointer_in_row && !(is_current && is_playing) {
        ui.painter()
            .rect_filled(art_rect, CornerRadius::same(8), shade(0.42 * h));
        paint_play(
            ui.painter(),
            art_rect.center(),
            7.5,
            with_alpha(Color32::WHITE, h),
        );
    }

    // Right-aligned actions & duration
    let dur_right = rect.right() - 14.0;
    let dur_text = format_duration_ms(track.duration_ms);
    let dur_galley = ui
        .painter()
        .layout_no_wrap(dur_text, regular(12.5), ui_text_muted());
    ui.painter().galley(
        pos2(
            dur_right - dur_galley.size().x,
            rect.center().y - dur_galley.size().y * 0.5,
        ),
        dur_galley,
        ui_text_muted(),
    );

    let (liked, likes_count) = effective_track_like(track);
    let like_center = pos2(dur_right - 72.0, rect.center().y);
    let like_rect = Rect::from_center_size(like_center, vec2(30.0, 30.0));
    let like_resp = attach_like_hover(
        ui.interact(like_rect, id.with("like"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand),
        likes_count,
        if liked { s.unlike_tip } else { s.like_tip },
    );
    let lh = ease_out_cubic(crate::ui::track_anim::anim_bool(
        ui.ctx(),
        id,
        crate::ui::track_anim::SLOT_ROW_LIKE,
        like_resp.hovered(),
        0.12,
    ));
    if lh > 0.01 {
        ui.painter()
            .circle_filled(like_center, 14.0, glass(0.11 * lh));
    }
    if liked || pointer_in_row || like_resp.hovered() {
        let heart_col = if liked {
            accent
        } else {
            lerp_color(ui_text_muted(), ui_text_primary(), lh.max(h * 0.7))
        };
        let heart_sz = if like_resp.is_pointer_button_down_on() {
            12.5
        } else {
            14.0 + 1.5 * lh
        };
        paint_heart_scaled(
            ui.ctx(),
            ui.painter(),
            like_center,
            15.0,
            heart_sz,
            liked,
            heart_col,
        );
    }
    if like_resp.clicked() {
        act.toggle_like = true;
    }

    let extra_center = pos2(like_center.x - 32.0, rect.center().y);
    let extra_rect = Rect::from_center_size(extra_center, vec2(28.0, 28.0));
    let mut consumed_click = like_resp.clicked();
    if pointer_in_row || ui.rect_contains_pointer(extra_rect) {
        let tip = if show_remove {
            s.remove_from_queue_tip
        } else {
            s.add_to_queue_tip
        };
        let extra_resp = ui
            .interact(extra_rect, id.with("extra"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tip);
        let eh = ease_out_cubic(crate::ui::track_anim::anim_bool(
            ui.ctx(),
            id,
            crate::ui::track_anim::SLOT_ROW_EXTRA,
            extra_resp.hovered(),
            0.12,
        ));
        if eh > 0.01 {
            ui.painter()
                .circle_filled(extra_center, 13.0, glass(0.12 * eh));
        }
        let fg = lerp_color(ui_text_secondary(), ui_text_primary(), eh);
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            if show_remove { LUCIDE_X } else { LUCIDE_PLUS },
            extra_center,
            14.5,
            fg,
        );
        if extra_resp.clicked() {
            consumed_click = true;
            if show_remove {
                act.remove = true;
            } else {
                act.enqueue = true;
            }
        }
    }

    // Track title & artist
    let text_x = art_rect.right() + 14.0;
    let text_max_w = (extra_rect.left() - text_x - 10.0).max(60.0);
    let title_col = if is_current { accent } else { ui_text_primary() };
    let title_y = if compact {
        rect.center().y - 16.5
    } else {
        rect.center().y - 18.0
    };
    let artist_y = if compact {
        rect.center().y + 1.5
    } else {
        rect.center().y + 2.5
    };
    let repost_reserve = if repost_badge.is_some() { 58.0 } else { 0.0 };
    let title_rect = text_elided(
        ui,
        pos2(text_x, title_y),
        &track.title,
        semibold(if compact { 13.5 } else { 14.0 }),
        title_col,
        (text_max_w - if track.is_go_plus { 42.0 } else { 0.0 } - repost_reserve).max(40.0),
    );

    let mut next_badge_x = title_rect.right() + 8.0;
    if track.is_go_plus {
        let badge_pos = pos2(next_badge_x, title_rect.center().y);
        if badge_pos.x + 34.0 < extra_rect.left() {
            let b_rect = Rect::from_center_size(badge_pos + vec2(15.0, 0.0), vec2(32.0, 16.0));
            ui.painter()
                .rect_filled(b_rect, CornerRadius::same(5), with_alpha(GREEN_GO, 0.16));
            ui.painter().text(
                b_rect.center(),
                Align2::CENTER_CENTER,
                "GO+",
                bold(8.5),
                GREEN_GO,
            );
            next_badge_x = b_rect.right() + 6.0;
        }
    }
    if let Some(tag) = repost_badge {
        let g = ui
            .painter()
            .layout_no_wrap(tag.to_string(), bold(8.5), accent);
        let bw = (g.size().x + 10.0).min(56.0);
        if next_badge_x + bw < extra_rect.left() {
            let b_rect = Rect::from_center_size(
                pos2(next_badge_x + bw * 0.5, title_rect.center().y),
                vec2(bw, 16.0),
            );
            ui.painter()
                .rect_filled(b_rect, CornerRadius::same(5), with_alpha(accent, 0.16));
            ui.painter().galley(
                pos2(
                    b_rect.center().x - g.size().x * 0.5,
                    b_rect.center().y - g.size().y * 0.5,
                ),
                g,
                accent,
            );
            if let Some(by) = repost_by {
                ui.interact(b_rect, id.with("repost_tip"), Sense::hover())
                    .on_hover_text(format!("{tag} · {by}"));
            }
        }
    }

    let age_galley = track
        .created_at
        .as_deref()
        .and_then(|ts| crate::time_fmt::format_relative_upload_age(ts, lang))
        .map(|age| {
            ui.painter().layout_no_wrap(
                format!("  ·  {age}"),
                regular(if compact { 11.5 } else { 12.0 }),
                ui_text_muted(),
            )
        });
    let age_w = age_galley.as_ref().map(|g| g.size().x).unwrap_or(0.0);
    let show_age = age_galley.is_some() && text_max_w > age_w + 64.0;
    let artist_max_w = if show_age {
        (text_max_w - age_w).max(40.0)
    } else {
        text_max_w
    };
    let artist_font = regular(if compact { 12.0 } else { 12.5 });
    let artist_outcome = render_artist_links_with_menu(
        ui,
        Rect::from_min_size(pos2(text_x, artist_y), vec2(artist_max_w, artist_font.size)),
        id.with("artist_link"),
        track,
        lang,
        &ArtistLinksStyle {
            font: artist_font,
            color: ui_text_secondary(),
            hover_color: ui_text_primary(),
            sep_color: ui_text_muted(),
            underline_color: Some(with_alpha(accent, 0.78)),
            centered: false,
        },
        |resp| render_track_context_menu(resp, track, show_remove, lang, &mut act),
    );
    let artist_rect = artist_outcome.rect;
    if show_age {
        if let Some(galley) = age_galley {
            let age_y = artist_rect.center().y - galley.size().y * 0.5;
            ui.painter()
                .galley(pos2(artist_rect.right(), age_y), galley, ui_text_muted());
        }
    }
    if let Some(target) = artist_outcome.clicked {
        consumed_click = true;
        act.open_artist = Some(target);
    }

    if row_resp.clicked() && !consumed_click {
        act.play = true;
    }
    if row_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    render_track_context_menu(&row_resp, track, show_remove, lang, &mut act);

    act
}

pub struct PlaylistCardAction {
    pub open: bool,
    pub play: bool,
}

pub fn playlist_card(
    ui: &mut Ui,
    playlist: &Playlist,
    card_w: f32,
    artwork: &mut ArtworkCache,
    accent: Color32,
    lang: Language,
) -> PlaylistCardAction {
    let s = tr(lang);
    let mut act = PlaylistCardAction {
        open: false,
        play: false,
    };
    let card_h = card_w + 58.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return act;
    }

    let id = ui.id().with(("pl_card", playlist.id));
    let hovered = ui.rect_contains_pointer(rect);
    let h = ease_out_cubic(anim_bool(ui.ctx(), id.with("h"), hovered, 0.16));

    paint_liquid_glass_card(ui.painter(), rect, 14, h * 0.85, None);

    let pad = 8.0;
    let art_side = card_w - pad * 2.0;
    let art_rect = Rect::from_min_size(rect.min + vec2(pad, pad - 1.5 * h), Vec2::splat(art_side));
    soft_shadow(ui.painter(), art_rect, 11.0, 16.0, 0.34);
    paint_artwork(ui, artwork, playlist.artwork_url.as_deref(), art_rect, 11.0);

    // Floating Play FAB with spring slide-in
    let fab_center = pos2(
        art_rect.right() - 26.0,
        art_rect.bottom() - 26.0 + 6.0 * (1.0 - h),
    );
    let fab_rect = Rect::from_center_size(fab_center, Vec2::splat(40.0));
    let mut play_clicked = false;
    if h > 0.05 {
        let fab_resp = ui
            .interact(fab_rect, id.with("fab"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(s.play_playlist_tip);
        let fh = ease_out_cubic(anim_bool(ui.ctx(), id.with("fh"), fab_resp.hovered(), 0.12));
        let r = 19.0 + 2.0 * fh;
        ui.painter()
            .circle_filled(fab_center, r, with_alpha(accent, h));
        ui.painter()
            .circle_stroke(fab_center, r, Stroke::new(1.0_f32, glass(0.32 * h)));
        paint_play(
            ui.painter(),
            fab_center + vec2(1.0, 0.0),
            7.5,
            with_alpha(Color32::WHITE, h),
        );
        if fab_resp.clicked() {
            play_clicked = true;
            act.play = true;
        }
    }

    let text_x = art_rect.left() + 2.0;
    text_elided(
        ui,
        pos2(text_x, art_rect.bottom() + 9.0),
        &playlist.title,
        semibold(13.5),
        ui_text_primary(),
        art_side - 4.0,
    );
    text_elided(
        ui,
        pos2(text_x, art_rect.bottom() + 28.0),
        &playlist_subtitle(lang, playlist.track_count, &playlist.creator),
        regular(12.0),
        ui_text_secondary(),
        art_side - 4.0,
    );

    if resp.clicked() && !play_clicked {
        act.open = true;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    act
}

#[derive(Default)]
pub struct PlaylistDetailAction {
    pub back: bool,
    pub delete_playlist: Option<u64>,
    pub open_creator: Option<u64>,
    pub play_all: Option<Vec<Track>>,
    pub play_shuffled: Option<Vec<Track>>,
    pub play_track_at: Option<(usize, Vec<Track>)>,
    pub play_track_at_secs: Option<(usize, Vec<Track>, f64)>,
    pub toggle_play_pause: bool,
    pub seek_current_secs: Option<f64>,
    pub toggle_like: Option<(u64, bool)>,
    pub enqueue_track: Option<Track>,
    pub play_next_track: Option<Track>,
    pub remove_track_index: Option<usize>,
    pub open_artist: Option<ArtistTarget>,
    pub copy_track_link: Option<String>,
    pub layout_changed: bool,
}

/// Compact 3-segment corner pill toggle switching between Compact List (`96px`),
/// Web Grid (`128px`), and Web Wave Stream (`132px` + interactive waveform).
pub fn layout_mode_toggle(
    ui: &mut Ui,
    layout: &mut TrackLayout,
    accent: Color32,
    lang: Language,
) -> bool {
    let s = tr(lang);
    let mut changed = false;
    let total_sz = vec2(92.0, 28.0);
    let (pill_r, _) = ui.allocate_exact_size(total_sz, Sense::hover());
    ui.painter()
        .rect_filled(pill_r, CornerRadius::same(14), glass(0.07));
    ui.painter().rect_stroke(
        pill_r,
        CornerRadius::same(14),
        Stroke::new(1.0_f32, glass(0.14)),
        StrokeKind::Inside,
    );

    let segments = [
        (TrackLayout::List, "motly_layout_list", LUCIDE_LIST, s.layout_list_tip, 2.0_f32),
        (
            TrackLayout::Grid,
            "motly_layout_grid",
            LUCIDE_LAYOUT_GRID,
            s.layout_grid_tip,
            32.0_f32,
        ),
        (
            TrackLayout::Wave,
            "motly_layout_wave",
            LUCIDE_AUDIO_LINES,
            s.layout_wave_tip,
            62.0_f32,
        ),
    ];

    let target_dx = match *layout {
        TrackLayout::List => 2.0_f32,
        TrackLayout::Grid => 32.0_f32,
        TrackLayout::Wave => 62.0_f32,
    };
    let (pill_dx, pill_vel) = crate::ui::spring::spring_f32(
        ui.ctx(),
        ui.id().with("motly_layout_spring_x"),
        target_dx,
        420.0,
        28.0,
        0.15,
    );
    let stretch = (pill_vel.abs() * 0.004).min(5.0);
    let inner_bounds = pill_r.shrink(2.0);
    let active_pill = Rect::from_min_size(
        pos2(pill_r.left() + pill_dx - stretch * 0.5, pill_r.top() + 2.0),
        vec2(28.0 + stretch, 24.0),
    )
    .intersect(inner_bounds);
    paint_luminous_tab_pill(ui.painter(), active_pill, 12, accent, 1.0, true);

    for (mode, id_key, icon_path, tip, dx) in segments {
        let seg_r = Rect::from_min_size(pos2(pill_r.left() + dx, pill_r.top() + 2.0), vec2(28.0, 24.0));
        let resp = ui
            .interact(seg_r, ui.id().with(id_key), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tip);
        let active = *layout == mode;
        if !active && resp.hovered() {
            ui.painter()
                .rect_filled(seg_r, CornerRadius::same(12), glass(0.10));
        }
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            icon_path,
            seg_r.center(),
            13.5,
            if active {
                if crate::ui::theme::is_light_theme() {
                    accent
                } else {
                    Color32::WHITE
                }
            } else {
                ui_text_secondary()
            },
        );
        if resp.clicked() && *layout != mode {
            *layout = mode;
            changed = true;
        }
    }
    changed
}

/// SoundCloud Web-style borderless large square track card (`128×128` buffered viewport cover,
/// hover play overlay, floating heart toggle, and crisp 2-line title/artist with zero outer box).
#[allow(clippy::too_many_arguments)]
pub fn track_grid_card(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    track: &Track,
    is_current: bool,
    is_playing: bool,
    repost_badge: Option<&str>,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
) -> TrackRowAction {
    let mut act = TrackRowAction::default();
    let s = tr(lang);
    let art_sz = width.max(120.0);
    let card_h = art_sz + 48.0;
    let (card_r, card_resp) = ui.allocate_exact_size(vec2(width, card_h), Sense::click());

    // Keep buffered viewport artwork hot (both horizontal & vertical); skip offscreen cards.
    let art_r = Rect::from_min_size(card_r.min, Vec2::splat(art_sz));
    let cover_url = track
        .artwork_url
        .as_deref()
        .or(track.artist_avatar_url.as_deref());
    if !ui.is_rect_visible(card_r.expand2(vec2(width + 16.0, ARTWORK_VIEWPORT_BUFFER_Y))) {
        return act;
    }

    paint_artwork(ui, artwork, cover_url, art_r, 8.0);

    if !ui.is_rect_visible(card_r) {
        return act;
    }

    let id = ui.id().with(id_salt);
    let hovered = card_resp.hovered();
    let h = ease_out_cubic(crate::ui::track_anim::anim_bool(
        ui.ctx(),
        id,
        crate::ui::track_anim::SLOT_GRID_HOVER,
        hovered,
        0.14,
    ));

    if h > 0.02 {
        ui.painter()
            .rect_filled(art_r, CornerRadius::same(8), shade(0.16 * h));
    }
    if is_current {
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

    paint_cover_resume_bar(ui.painter(), art_r, track.id, accent);
    paint_cover_repost_badge(ui.painter(), art_r, repost_badge);

    // Floating heart button in top-right corner of cover (visible on hover or when liked)
    let (liked, likes_count) = effective_track_like(track);
    let heart_c = pos2(art_r.right() - 16.0, art_r.top() + 16.0);
    let heart_r = Rect::from_center_size(heart_c, Vec2::splat(26.0));
    let heart_resp = attach_like_hover(
        ui.interact(heart_r, id.with("glike"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand),
        likes_count,
        if liked { s.unlike_tip } else { s.like_tip },
    );
    if liked || h > 0.05 || heart_resp.hovered() {
        let a = if liked { 0.72 } else { 0.58 * h.max(if heart_resp.hovered() { 1.0 } else { 0.0 }) };
        ui.painter().circle_filled(heart_c, 12.0, shade(a));
        let hcol = if liked {
            accent
        } else {
            Color32::WHITE
        };
        paint_heart(ui.ctx(), ui.painter(), heart_c, 13.0, liked, hcol);
    }
    if heart_resp.clicked() {
        act.toggle_like = true;
    }

    // Floating circular Play/Pause overlay in bottom-right of cover
    let play_c = pos2(art_r.right() - 22.0, art_r.bottom() - 22.0);
    if is_current || h > 0.04 {
        let a = if is_current { 0.96 } else { h };
        ui.painter().circle_filled(
            play_c,
            17.0 * (0.90 + 0.10 * a),
            with_alpha(accent, 0.94 * a),
        );
        if is_current && is_playing {
            paint_pause(ui.painter(), play_c, 6.8, Color32::WHITE);
        } else {
            paint_play(
                ui.painter(),
                play_c + vec2(1.0, 0.0),
                7.2,
                with_alpha(Color32::WHITE, a),
            );
        }
    }

    // Crisp Web-style bold track title + clickable artist name directly underneath artwork
    let text_x = card_r.left();
    let text_w = width.max(60.0);
    let title_y = art_r.bottom() + 8.0;
    let title_col = if is_current { accent } else { ui_text_primary() };
    text_elided(
        ui,
        pos2(text_x, title_y),
        &track.title,
        bold(13.5),
        title_col,
        text_w,
    );

    let dur_str = format_duration_ms(track.duration_ms);
    let dur_g = ui
        .painter()
        .layout_no_wrap(dur_str, regular(11.0), ui_text_muted());
    let artist_y = title_y + 19.0;
    let artist_max_w = (text_w - dur_g.size().x - 8.0).max(40.0);
    let artist_outcome = render_artist_links_with_menu(
        ui,
        Rect::from_min_size(pos2(text_x, artist_y), vec2(artist_max_w, 12.0)),
        id.with("gart"),
        track,
        lang,
        &ArtistLinksStyle {
            font: regular(12.0),
            color: ui_text_secondary(),
            hover_color: ui_text_primary(),
            sep_color: ui_text_muted(),
            underline_color: Some(with_alpha(accent, 0.72)),
            centered: false,
        },
        |resp| render_track_context_menu(resp, track, false, lang, &mut act),
    );
    let artist_clicked = if let Some(target) = artist_outcome.clicked {
        act.open_artist = Some(target);
        true
    } else {
        false
    };

    ui.painter().galley(
        pos2(card_r.right() - dur_g.size().x, artist_y + 1.0),
        dur_g,
        ui_text_muted(),
    );

    // Playing subtle indicator pulse on active card
    if is_current && is_playing {
        let eq_c = pos2(art_r.left() + 14.0, art_r.bottom() - 14.0);
        ui.painter().circle_filled(eq_c, 10.5, shade(0.68));
        paint_equalizer_bars(
            ui.painter(),
            Rect::from_center_size(eq_c, vec2(12.0, 12.0)),
            time,
            accent,
        );
    }

    // Right-click context menu shared with track_row
    render_track_context_menu(&card_resp, track, false, lang, &mut act);

    if card_resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
        && !heart_resp.clicked()
        && !artist_clicked
    {
        act.play = true;
    }

    act
}

/// Computes responsive grid layout metrics `(cols, card_w, gap, card_h)` matching `track_grid_card`.
pub fn track_grid_metrics(avail_w: f32) -> (usize, f32, f32, f32) {
    let gap = 16.0;
    let avail_w = avail_w.max(180.0);
    let cols = ((avail_w + gap) / (172.0 + gap)).floor().clamp(2.0, 7.0) as usize;
    let card_w = ((avail_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(120.0);
    let art_sz = card_w.max(120.0);
    let card_h = art_sz + 48.0;
    (cols, card_w, gap, card_h)
}

/// Renders a responsive multi-column grid of large Web-style track cards.
#[allow(clippy::too_many_arguments)]
pub fn render_track_grid(
    ui: &mut Ui,
    id_prefix: impl std::hash::Hash + Copy,
    tracks: &[Track],
    repost_badges: Option<&[Option<&str>]>,
    current_id: Option<u64>,
    is_playing: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
) -> Option<(usize, TrackRowAction)> {
    let (cols, card_w, gap, _card_h) = track_grid_metrics(ui.available_width());
    let mut hit: Option<(usize, TrackRowAction)> = None;

    for (row_idx, chunk) in tracks.chunks(cols).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (col_idx, t) in chunk.iter().enumerate() {
                let idx = row_idx * cols + col_idx;
                let badge = repost_badges.and_then(|arr| arr.get(idx).copied().flatten());
                let r = track_grid_card(
                    ui,
                    (id_prefix, idx, t.id),
                    card_w,
                    t,
                    current_id == Some(t.id),
                    is_playing,
                    badge,
                    artwork,
                    accent,
                    time,
                    lang,
                );
                if r.any_triggered() {
                    hit = Some((idx, r));
                }
            }
        });
        ui.add_space(gap);
    }

    hit
}

/// Vertical scroll distance (in logical points) from the bottom edge of a virtualized track
/// list / grid / wave stream at which infinite scroll triggers loading the next page.
pub const INFINITE_SCROLL_THRESHOLD_PX: f32 = 360.0;

/// Outcome returned by [`render_tracks_virtualized`] across List, Grid, and Wave layouts.
#[derive(Default)]
pub struct VirtualizedTracksResult {
    pub hit: Option<(usize, TrackRowAction)>,
    pub load_more_clicked: bool,
    pub near_bottom: bool,
}

/// Returns `true` when the user has scrolled down and the remaining content below the visible
/// viewport is within `threshold_px` logical points.
pub(crate) fn is_scroll_near_bottom(
    offset_y: f32,
    viewport_h: f32,
    content_h: f32,
    threshold_px: f32,
) -> bool {
    if !offset_y.is_finite()
        || !viewport_h.is_finite()
        || !content_h.is_finite()
        || viewport_h <= 0.0
        || content_h <= 0.0
    {
        return false;
    }
    let remaining = content_h - (offset_y + viewport_h);
    offset_y > 1.0 && remaining <= threshold_px
}

/// Renders a virtualized, zero-clone multi-column track grid inside its own `ScrollArea::show_rows`.
#[allow(clippy::too_many_arguments)]
pub fn render_track_grid_virtualized<'a, F>(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash,
    id_prefix: impl std::hash::Hash + Copy,
    count: usize,
    mut get_item: F,
    current_id: Option<u64>,
    is_playing: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
    load_more_label: Option<&str>,
    load_more_busy: bool,
) -> VirtualizedTracksResult
where
    F: FnMut(usize) -> Option<(&'a Track, Option<&'a str>)>,
{
    let (cols, card_w, gap, card_h) = track_grid_metrics(ui.available_width());
    let grid_rows = count.div_ceil(cols);
    let load_more_row = usize::from(load_more_label.is_some());
    // Extra trailing row gives clean bottom scroll clearance above the floating Player Bar capsule.
    let total_rows = grid_rows + load_more_row + 1;
    let mut hit: Option<(usize, TrackRowAction)> = None;
    let mut load_more_clicked = false;
    let mut near_bottom = false;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = gap;
        let scroll_out = ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false])
            .show_rows(ui, card_h, total_rows, |ui, row_range| {
                for row_idx in row_range {
                    if row_idx == grid_rows && load_more_label.is_some() {
                        if let Some(label) = load_more_label {
                            ui.allocate_ui(vec2(ui.available_width(), card_h), |ui| {
                                ui.add_space(12.0);
                                ui.vertical_centered(|ui| {
                                    if pill_button(ui, label, false, accent).clicked()
                                        && !load_more_busy
                                    {
                                        load_more_clicked = true;
                                    }
                                });
                            });
                        }
                        continue;
                    }
                    if row_idx >= grid_rows + load_more_row {
                        let _ = ui.allocate_exact_size(vec2(1.0, card_h), Sense::hover());
                        continue;
                    }
                    let start = row_idx * cols;
                    let end = (start + cols).min(count);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for idx in start..end {
                            if let Some((t, badge)) = get_item(idx) {
                                let r = track_grid_card(
                                    ui,
                                    (id_prefix, idx, t.id),
                                    card_w,
                                    t,
                                    current_id == Some(t.id),
                                    is_playing,
                                    badge,
                                    artwork,
                                    accent,
                                    time,
                                    lang,
                                );
                                if r.any_triggered() {
                                    hit = Some((idx, r));
                                }
                            }
                        }
                    });
                }
            });
        near_bottom = is_scroll_near_bottom(
            scroll_out.state.offset.y,
            scroll_out.inner_rect.height(),
            scroll_out.content_size.y,
            INFINITE_SCROLL_THRESHOLD_PX,
        );
    });

    VirtualizedTracksResult {
        hit,
        load_more_clicked,
        near_bottom,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_track_list_virtualized<'a, F>(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash,
    id_prefix: impl std::hash::Hash + Copy,
    count: usize,
    mut get_item: F,
    current_id: Option<u64>,
    is_playing: bool,
    compact: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
    load_more_label: Option<&str>,
    load_more_busy: bool,
) -> VirtualizedTracksResult
where
    F: FnMut(usize) -> Option<(&'a Track, Option<&'a str>, Option<&'a str>)>,
{
    let row_h = if compact { 48.0 } else { 58.0 };
    let load_more_row = usize::from(load_more_label.is_some());
    let clearance_rows = 2usize;
    let total_rows = count + load_more_row + clearance_rows;
    let mut hit: Option<(usize, TrackRowAction)> = None;
    let mut load_more_clicked = false;

    let scroll_out = ScrollArea::vertical()
        .id_salt(scroll_id)
        .auto_shrink([false, false])
        .show_rows(ui, row_h, total_rows, |ui, row_range| {
            for row_idx in row_range {
                if row_idx == count && load_more_label.is_some() {
                    if let Some(label) = load_more_label {
                        ui.allocate_ui(vec2(ui.available_width(), row_h), |ui| {
                            ui.add_space(8.0);
                            ui.vertical_centered(|ui| {
                                if pill_button(ui, label, false, accent).clicked()
                                    && !load_more_busy
                                {
                                    load_more_clicked = true;
                                }
                            });
                        });
                    }
                    continue;
                }
                if row_idx >= count + load_more_row {
                    let _ = ui.allocate_exact_size(vec2(1.0, row_h), Sense::hover());
                    continue;
                }
                if let Some((t, repost_badge, repost_by)) = get_item(row_idx) {
                    let r = track_row_with_repost(
                        ui,
                        (id_prefix, row_idx, t.id),
                        row_idx,
                        t,
                        current_id == Some(t.id),
                        is_playing,
                        false,
                        compact,
                        artwork,
                        accent,
                        time,
                        lang,
                        repost_badge,
                        repost_by,
                    );
                    if r.any_triggered() {
                        hit = Some((row_idx, r));
                    }
                }
            }
            ui.add_space(16.0);
        });
    let near_bottom = is_scroll_near_bottom(
        scroll_out.state.offset.y,
        scroll_out.inner_rect.height(),
        scroll_out.content_size.y,
        INFINITE_SCROLL_THRESHOLD_PX,
    );

    VirtualizedTracksResult {
        hit,
        load_more_clicked,
        near_bottom,
    }
}

/// Unified virtualized List / Grid / Wave dispatcher (`ScrollArea::show_rows`, zero track clones)
/// shared across Liked Tracks and Following Feed.
#[allow(clippy::too_many_arguments)]
pub fn render_tracks_virtualized<'a, F>(
    ui: &mut Ui,
    layout: TrackLayout,
    scroll_id: impl std::hash::Hash,
    id_prefix: impl std::hash::Hash + Copy,
    count: usize,
    mut get_item: F,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
    load_more_label: Option<&str>,
    load_more_busy: bool,
) -> VirtualizedTracksResult
where
    F: FnMut(usize) -> Option<(&'a Track, Option<&'a str>, Option<&'a str>)>,
{
    match layout {
        TrackLayout::List => render_track_list_virtualized(
            ui,
            (scroll_id, "list"),
            (id_prefix, "list"),
            count,
            get_item,
            current_id,
            is_playing,
            compact,
            artwork,
            accent,
            time,
            lang,
            load_more_label,
            load_more_busy,
        ),
        TrackLayout::Wave => render_track_wave_virtualized(
            ui,
            (scroll_id, "wave"),
            (id_prefix, "wave"),
            count,
            get_item,
            current_id,
            is_playing,
            active_pos_secs,
            artwork,
            waveform,
            accent,
            lang,
            load_more_label,
            load_more_busy,
        ),
        TrackLayout::Grid => render_track_grid_virtualized(
            ui,
            (scroll_id, "grid"),
            (id_prefix, "grid"),
            count,
            |idx| get_item(idx).map(|(t, badge, _)| (t, badge)),
            current_id,
            is_playing,
            artwork,
            accent,
            time,
            lang,
            load_more_label,
            load_more_busy,
        ),
    }
}

/// Renders a slice of tracks using Compact List rows, Web Grid cards, or Web Wave Stream cards,
/// returning the first triggered `(index, TrackRowAction)` if any user action occurred.
#[allow(clippy::too_many_arguments)]
pub fn render_tracks_in_layout(
    ui: &mut Ui,
    id_prefix: impl std::hash::Hash + Copy,
    layout: TrackLayout,
    tracks: &[Track],
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
) -> Option<(usize, TrackRowAction)> {
    match layout {
        TrackLayout::Grid => render_track_grid(
            ui, id_prefix, tracks, None, current_id, is_playing, artwork, accent, time, lang,
        ),
        TrackLayout::Wave => render_track_wave(
            ui,
            id_prefix,
            tracks,
            current_id,
            is_playing,
            active_pos_secs,
            artwork,
            waveform,
            accent,
            lang,
        ),
        TrackLayout::List => {
            let mut hit: Option<(usize, TrackRowAction)> = None;
            for (idx, track) in tracks.iter().enumerate() {
                let r = track_row(
                    ui,
                    (id_prefix, idx, track.id),
                    idx,
                    track,
                    current_id == Some(track.id),
                    is_playing,
                    false,
                    compact,
                    artwork,
                    accent,
                    time,
                    lang,
                );
                if r.any_triggered() {
                    hit = Some((idx, r));
                }
            }
            hit
        }
    }
}

/// Shared Playlist / Album detail hero and scrollable tracklist view.
#[allow(clippy::too_many_arguments)]
pub fn render_playlist_detail(
    ui: &mut Ui,
    back_label: &str,
    pl: &Playlist,
    can_delete: bool,
    busy: bool,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    track_layout: &mut TrackLayout,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
) -> PlaylistDetailAction {
    use crate::ui::icons::LUCIDE_CHEVRON_LEFT;

    let s = tr(lang);
    let mut act = PlaylistDetailAction::default();

    ui.horizontal(|ui| {
        let (br, bresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let bresp = display_tooltip(
            bresp.on_hover_cursor(CursorIcon::PointingHand),
            &back_to_tip(lang, back_label),
        );
        ui.painter().circle_filled(
            br.center(),
            15.0,
            glass(if bresp.hovered() { 0.14 } else { 0.07 }),
        );
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_CHEVRON_LEFT,
            br.center(),
            16.0,
            ui_text_primary(),
        );
        if bresp.clicked() {
            act.back = true;
        }
        ui.add_space(6.0);
        ui.label(display_rich_text(ui, back_label, semibold(13.5), ui_text_secondary()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if layout_mode_toggle(ui, track_layout, accent, lang) {
                act.layout_changed = true;
            }
        });
    });
    ui.add_space(12.0);

    ui.horizontal(|ui| {
        let (art_r, _) = ui.allocate_exact_size(Vec2::splat(132.0), Sense::hover());
        soft_shadow(ui.painter(), art_r, 12.0, 22.0, 0.42);
        paint_artwork(ui, artwork, pl.artwork_url.as_deref(), art_r, 12.0);
        ui.add_space(18.0);
        ui.vertical(|ui| {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(if pl.is_album {
                    s.album_badge
                } else {
                    s.playlist_badge
                })
                .font(semibold(10.5))
                .color(ui_text_muted()),
            );
            ui.label(display_rich_text(ui, &pl.title, bold(24.0), ui_text_primary()));
            ui.horizontal(|ui| {
                if let Some(cid) = pl.creator_id.filter(|&id| id > 0) {
                    let cresp = ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(display_text(&pl.creator))
                                    .font(semibold(13.0))
                                    .color(ui_text_secondary()),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    let cresp = display_tooltip(cresp, &view_artist_profile_tip(lang, &pl.creator));
                    if cresp.hovered() {
                        ui.painter().line_segment(
                            [
                                pos2(cresp.rect.left(), cresp.rect.bottom() - 1.0),
                                pos2(cresp.rect.right(), cresp.rect.bottom() - 1.0),
                            ],
                            Stroke::new(1.0_f32, with_alpha(accent, 0.78)),
                        );
                    }
                    if cresp.clicked() {
                        act.open_creator = Some(cid);
                    }
                } else {
                    ui.label(
                        egui::RichText::new(display_text(&pl.creator))
                            .font(regular(13.0))
                            .color(ui_text_secondary()),
                    );
                }
                ui.label(
                    egui::RichText::new(format!("·  {}", tracks_count(lang, pl.track_count)))
                        .font(regular(13.0))
                        .color(ui_text_secondary()),
                );
            });
            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                if !pl.tracks.is_empty() {
                    if pill_button(ui, s.play_btn, true, accent).clicked() {
                        act.play_all = Some(pl.tracks.clone());
                    }
                    if pill_button(ui, s.shuffle_btn, false, accent).clicked() {
                        act.play_shuffled = Some(pl.tracks.clone());
                    }
                }
                if can_delete && pill_button(ui, s.delete_playlist_btn, false, ERROR_RED).clicked() {
                    act.delete_playlist = Some(pl.id);
                }
            });
        });
    });

    ui.add_space(16.0);
    if pl.tracks.is_empty() && busy {
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
        });
        return act;
    }

    egui::ScrollArea::vertical()
        .id_salt(("motly_pl_tracks", pl.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some((i, r)) = render_tracks_in_layout(
                ui,
                ("pl_t", pl.id),
                *track_layout,
                &pl.tracks,
                current_id,
                is_playing,
                active_pos_secs,
                compact,
                artwork,
                waveform,
                accent,
                time,
                lang,
            ) {
                if let Some(t) = pl.tracks.get(i) {
                    if r.toggle_play_pause {
                        act.toggle_play_pause = true;
                    } else if let Some(secs) = r.resolved_seek_secs(t) {
                        if current_id == Some(t.id) {
                            act.seek_current_secs = Some(secs);
                        } else {
                            act.play_track_at_secs = Some((i, pl.tracks.clone(), secs));
                        }
                    } else if r.play {
                        act.play_track_at = Some((i, pl.tracks.clone()));
                    }
                    if r.toggle_like {
                        let (liked, _) = effective_track_like(t);
                        act.toggle_like = Some((t.id, !liked));
                    }
                    if r.enqueue {
                        act.enqueue_track = Some(t.clone());
                    }
                    if r.play_next {
                        act.play_next_track = Some(t.clone());
                    }
                    if r.remove {
                        act.remove_track_index = Some(i);
                    }
                    if r.copy_link {
                        act.copy_track_link = t.permalink_url.clone();
                    }
                    if let Some(aid) = r.open_artist {
                        act.open_artist = Some(aid);
                    }
                }
            }
            if busy && pl.tracks.len() < pl.track_count {
                ui.add_space(10.0);
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                    paint_spinner(ui.painter(), r.center(), 9.0, time, accent);
                });
            }
            ui.add_space(crate::ui::player_bar::FLOATING_BAR_CLEARANCE);
        });

    act
}

pub fn format_grouped_count(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (idx, b) in digits.bytes().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Attaches a zero-idle-cost hover tooltip showing the localized Like/Unlike label
/// and (when > 0) the exact thousand-grouped like count. Only formats while hovered.
pub fn attach_like_hover(resp: Response, likes_count: u64, tip: &'static str) -> Response {
    if likes_count == 0 {
        return resp.on_hover_text(tip);
    }
    resp.on_hover_ui(move |ui| {
        ui.label(format!("{tip} · {}", format_grouped_count(likes_count)));
    })
}

pub fn empty_state(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.add_space(56.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(title)
                .font(semibold(17.0))
                .color(ui_text_primary()),
        );
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(subtitle)
                .font(regular(13.5))
                .color(ui_text_secondary()),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_grouped_count_inserts_thousand_separators() {
        assert_eq!(format_grouped_count(0), "0");
        assert_eq!(format_grouped_count(7), "7");
        assert_eq!(format_grouped_count(999), "999");
        assert_eq!(format_grouped_count(1_000), "1,000");
        assert_eq!(format_grouped_count(1_241), "1,241");
        assert_eq!(format_grouped_count(1_234_567), "1,234,567");
    }

    #[test]
    fn resolve_track_like_display_handles_zero_clamped_unlike_and_queued_relike() {
        // Track starts confirmed liked at count 0.
        assert_eq!(resolve_track_like_display(true, 0, Some(false)), (false, 0));
        // If unlike fails, pending entry is dropped -> confirmed (true, 0) stays 0 (not 1).
        assert_eq!(resolve_track_like_display(true, 0, None), (true, 0));
        // If user clicks relike while unlike is still in flight -> displays (true, 0).
        assert_eq!(resolve_track_like_display(true, 0, Some(true)), (true, 0));
        // Once unlike confirms on server (confirmed becomes (false, 0)) while relike is queued -> (true, 1).
        assert_eq!(resolve_track_like_display(false, 0, Some(true)), (true, 1));
    }

    #[test]
    fn frame_like_overlay_guard_projects_pending_state_and_frees_heap_on_drop() {
        let track = Track {
            id: 42,
            likes_count: 100,
            liked: false,
            ..Track::default()
        };
        let empty: HashMap<u64, super::super::PendingLikeToggle> = HashMap::new();
        {
            let _g = FrameLikeOverlayGuard::enter(Some(7), &empty);
            assert_eq!(effective_track_like(&track), (false, 100));
            assert_eq!(effective_profile_likes_delta(7), 0);
            FRAME_PENDING_LIKES.with(|s| assert_eq!(s.borrow().capacity(), 0));
        }

        let mut pending = HashMap::new();
        pending.insert(
            42,
            super::super::PendingLikeToggle {
                req_gen: 1,
                in_flight_target: true,
                target_liked: true,
                confirmed_liked: false,
                track_snapshot: None,
            },
        );
        {
            let _g = FrameLikeOverlayGuard::enter(Some(7), &pending);
            assert_eq!(effective_track_like(&track), (true, 101));
            assert_eq!(effective_profile_likes_delta(7), 1);
            assert_eq!(effective_profile_likes_delta(99), 0);
        }
        // Dropping the guard releases all thread-local heap capacity (`0 B` at rest).
        assert_eq!(effective_track_like(&track), (false, 100));
        assert_eq!(effective_profile_likes_delta(7), 0);
        FRAME_PENDING_LIKES.with(|s| assert_eq!(s.borrow().capacity(), 0));
    }

    #[test]
    fn infinite_scroll_near_bottom_requires_scroll_and_threshold() {
        // Top of list (not yet scrolled) does not auto-fire even on short lists.
        assert!(!is_scroll_near_bottom(0.0, 600.0, 800.0, 360.0));
        // Mid-list with plenty of content left below viewport.
        assert!(!is_scroll_near_bottom(200.0, 600.0, 2000.0, 360.0));
        // Within 360px of bottom after scrolling down -> triggers!
        assert!(is_scroll_near_bottom(1050.0, 600.0, 2000.0, 360.0));
        // Exactly at bottom -> triggers!
        assert!(is_scroll_near_bottom(1400.0, 600.0, 2000.0, 360.0));
        // Invalid / non-finite / empty dimensions never trigger.
        assert!(!is_scroll_near_bottom(f32::NAN, 600.0, 2000.0, 360.0));
        assert!(!is_scroll_near_bottom(100.0, 0.0, 2000.0, 360.0));
        assert!(!is_scroll_near_bottom(100.0, 600.0, 0.0, 360.0));
    }

    #[test]
    fn glass_hover_intensity_smoothly_interpolates_without_step_discontinuity() {
        let rect = Rect::from_min_max(pos2(12.0, 12.0), pos2(86.0, 700.0));
        let min_i = 0.26_f32;
        let max_i = 0.90_f32;
        let falloff = GLASS_HOVER_FALLOFF_PTS;

        // No pointer -> minimum ambient caustic intensity.
        assert!((glass_hover_intensity(rect, None, min_i, max_i, falloff) - min_i).abs() < 1e-6);

        // Inside rect and right on edge -> maximum intensity.
        assert!(
            (glass_hover_intensity(rect, Some(pos2(40.0, 200.0)), min_i, max_i, falloff) - max_i)
                .abs()
                < 1e-6
        );
        assert!(
            (glass_hover_intensity(rect, Some(pos2(86.0, 200.0)), min_i, max_i, falloff) - max_i)
                .abs()
                < 1e-6
        );

        // Midpoint of cubic smoothstep (`u = 0.5`) equals exact midpoint `(min + max) / 2`.
        let mid = glass_hover_intensity(
            rect,
            Some(pos2(86.0 + falloff * 0.5, 200.0)),
            min_i,
            max_i,
            falloff,
        );
        assert!((mid - (min_i + max_i) * 0.5).abs() < 1e-5);

        // At and beyond `falloff_pts` -> settles cleanly at `min_intensity`.
        assert!(
            (glass_hover_intensity(
                rect,
                Some(pos2(86.0 + falloff, 200.0)),
                min_i,
                max_i,
                falloff
            ) - min_i)
                .abs()
                < 1e-6
        );
        assert!(
            (glass_hover_intensity(rect, Some(pos2(400.0, 200.0)), min_i, max_i, falloff) - min_i)
                .abs()
                < 1e-6
        );

        // Monotonic non-increasing across every 1px step with bounded derivative (no jump).
        let mut prev = max_i;
        for step in 1..=(falloff as i32) {
            let cur = glass_hover_intensity(
                rect,
                Some(pos2(86.0 + step as f32, 200.0)),
                min_i,
                max_i,
                falloff,
            );
            assert!(
                cur <= prev + 1e-6,
                "hover intensity must not increase with distance"
            );
            assert!(
                (prev - cur) < 0.02,
                "hover intensity must not jump abruptly across 1px ({prev} -> {cur})"
            );
            prev = cur;
        }

        // Degenerate / non-finite falloff stays finite and safe.
        assert!(
            (glass_hover_intensity(rect, Some(pos2(40.0, 200.0)), min_i, max_i, f32::NAN) - max_i)
                .abs()
                < 1e-6
        );
        assert!(
            (glass_hover_intensity(rect, Some(pos2(120.0, 200.0)), min_i, max_i, 0.0) - min_i)
                .abs()
                < 1e-6
        );
    }
}
