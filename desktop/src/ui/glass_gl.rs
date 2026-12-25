// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! True Apple HIG Liquid Glass OpenGL shader pipeline for `egui_glow 0.33` + `glow 0.16`.
//!
//! Designed around Apple's two-layer Liquid Glass model (`materials.md` / `liquid-glass.md`):
//! - The Content Layer (`Order::Background`) renders completely crisp and full-bleed with
//!   ZERO glass applied, scrolling directly behind floating controls.
//! - The Functional Layer (`Order::Middle`: floating Player Bar capsule, Sidebar island,
//!   top Search/Action capsules) captures the fully rendered Content Layer once per frame
//!   via `glBlitFramebuffer(..., LINEAR)`.
//! - Floating Overlays (`Order::Foreground`: popovers, Queue Drawer, modals) trigger a
//!   second pass reusing the exact same capture FBO (zero extra VRAM) only on frames where
//!   an overlay is open, refracting both content and floating bars underneath.
//!
//! Optical & driver safety invariants:
//! 1. Restores `gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo())`,
//!    `TEXTURE0`, VAO, and shader program at the end of every `Shape::Callback`.
//! 2. Disables `SCISSOR_TEST` and sets `glViewport` to offscreen FBO size during capture &
//!    Dual Kawase blur, then restores intersected `clip_rect_in_pixels` / `viewport_in_pixels`.
//! 3. macOS OpenGL 3.2 Core compliant: dedicated empty VAO for attribute-free fullscreen
//!    triangles (`gl_VertexID`), `#version 150` desktop / `#version 300 es` GLES, zero
//!    `layout(location = ...)` qualifiers below GLSL 330, and zero `pow(0.0, y)` UB.
//! 4. Color-space matched to `egui_glow 0.33`: `GL_RGBA8` with `FRAMEBUFFER_SRGB` disabled
//!    and premultiplied sRGB output `vec4(out_rgb * alpha, alpha)`.
//! 5. Single shared offscreen FBO set quantized in 32px steps and capped at `<= 960×540`
//!    (`<= 2.60 MiB` total RGBA8 VRAM even on 4K HiDPI displays).
//! 6. Apple optical physics: continuous squircle SDF (`n = 3.8`), flat clear interior with
//!    gentle convex magnification, circular meniscus rim bending, physical prismatic RGB
//!    edge dispersion, Apple HIG saturation boost (1.26–1.34×) + S-curve contrast lift,
//!    adaptive luminance dimming over bright album art, and asymmetric dual-lobe specular
//!    rim + interactive pointer hover caustic.
//! 7. `release_gpu_resources()` frees all FBOs/textures/programs/VAO + `gl.finish()` on Tray hide,
//!    Minimize sleep, non-glass theme, or Settings toggle OFF; `destroy_all()` cleans up
//!    programs & VAO on shutdown; unsupported GPUs log once and fall back to 2D glass.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use egui::{Color32, PaintCallback, PaintCallbackInfo, Painter, Pos2, Rect, Shape};
use egui_glow::ShaderVersion;
use glow::HasContext as _;

const MAX_CAPTURE_W: u32 = 960;
const MAX_CAPTURE_H: u32 = 540;
const FBO_QUANTIZE_STEP: u32 = 32;
const MIN_CAPTURE_DIM: u32 = 64;

static SHADER_TOGGLE_ENABLED: AtomicBool = AtomicBool::new(true);
static GPU_SUPPORTED: AtomicBool = AtomicBool::new(true);
static CURRENT_FRAME_ID: AtomicU64 = AtomicU64::new(0);

static ENGINE: OnceLock<Mutex<GlassEngine>> = OnceLock::new();

fn engine() -> &'static Mutex<GlassEngine> {
    ENGINE.get_or_init(|| Mutex::new(GlassEngine::default()))
}

pub fn set_shader_enabled(enabled: bool) {
    SHADER_TOGGLE_ENABLED.store(enabled, Ordering::Release);
}

pub fn gpu_supported() -> bool {
    GPU_SUPPORTED.load(Ordering::Acquire)
}

/// Returns `true` when the active theme, user settings, and GPU capabilities allow
/// rendering real OpenGL Liquid Glass surfaces on the floating functional layer.
pub fn should_use_shader() -> bool {
    SHADER_TOGGLE_ENABLED.load(Ordering::Acquire)
        && GPU_SUPPORTED.load(Ordering::Acquire)
        && crate::ui::theme::backdrop_effects_enabled()
        && theme_supports_glass(crate::ui::theme::active_theme())
}

pub fn theme_supports_glass(preset: crate::config::ThemePreset) -> bool {
    matches!(
        preset,
        crate::config::ThemePreset::LiquidGlass
            | crate::config::ThemePreset::ApplePearlLight
            | crate::config::ThemePreset::AppleMusicDark
            | crate::config::ThemePreset::MidnightBlue
            | crate::config::ThemePreset::RosePine
    )
}

/// Advances the monotonic frame counter once per rendered frame in `runner.rs`
/// so capture + Dual Kawase blur runs at most once per layer pass per frame.
pub fn begin_frame() -> u64 {
    CURRENT_FRAME_ID.fetch_add(1, Ordering::AcqRel) + 1
}

/// Probes GPU GLSL version up front WITHOUT compiling shaders or allocating GLSL compiler
/// heaps until a Liquid Glass surface is actually drawn (keeps non-glass & off-mode RAM minimal).
pub fn probe_gpu_support(gl: &glow::Context) -> bool {
    let supported = resolve_glsl_header(gl).is_some();
    GPU_SUPPORTED.store(supported, Ordering::Release);
    if !supported {
        let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
        guard.mark_unsupported("requires OpenGL 3.2+ or GLES 3.0+");
    }
    supported
}

/// Releases ALL offscreen FBOs, textures, compiled GLSL programs, and VAO immediately
/// without calling `gl.finish()` (the caller runs one consolidated `gl.finish()` after
/// tearing down all GL surfaces/contexts during Tray/Minimize sleep).
pub fn release_gpu_resources(gl: &glow::Context) -> bool {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    guard.release_all_gpu(gl, false)
}

/// Releases only the offscreen FBOs and textures (preserving compiled GLSL programs & VAO)
/// when no Liquid Glass surface has been drawn for at least `idle_frames` consecutive frames
/// (e.g. full-screen Now Playing Cover Focus / Lyrics stage). Re-creating FBOs when leaving
/// Now Playing takes <0.15ms with zero shader re-compilation hitch.
pub fn release_unused_fbos(gl: &glow::Context, current_frame: u64, idle_frames: u64) -> bool {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    if guard.fbos.is_some() && current_frame.saturating_sub(guard.last_drawn_frame) >= idle_frames {
        guard.release_fbos_no_finish(gl);
        unsafe {
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        true
    } else {
        false
    }
}

/// Destroys every OpenGL object owned by the glass renderer during application shutdown.
pub fn destroy_all(gl: &glow::Context) {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    let _ = guard.release_all_gpu(gl, true);
}

/// Drops cached Rust-side GL object handles without issuing OpenGL delete calls.
/// Used only when tearing down a `GlContext` that could not be made current (e.g. lost
/// EGL surface) so a newly created replacement context never binds stale handles.
pub fn forget_gpu_resources() {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    guard.fbos = None;
    guard.programs = None;
    guard.captured_middle_frame = 0;
    guard.captured_fg_frame = 0;
    guard.last_drawn_frame = 0;
}

/// Render layer pass used to schedule backdrop capture in the exact right order:
/// - `Middle`: floating Player Bar capsule and collapsed Sidebar rail (captures Content Layer)
/// - `Foreground`: floating Overlay Sidebar, Queue Drawer, Popovers, Modals (re-captures Content + Middle)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassPass {
    Middle,
    Foreground,
}

/// Apple HIG Liquid Glass material variants (`materials.md › Liquid Glass`):
/// - `ClearCapsule`: high-clarity optical crystal floating over rich scrolling album art (Player Bar)
/// - `RegularPanel`: balanced frosted vibrancy for text-heavy floating panels (Sidebar, Popovers, Drawers)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassVariant {
    ClearCapsule,
    RegularPanel,
}

/// Computed offscreen FBO dimensions for a given physical screen size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FboDims {
    pub cap_w: u32,
    pub cap_h: u32,
    pub blur_a_w: u32,
    pub blur_a_h: u32,
    pub blur_b_w: u32,
    pub blur_b_h: u32,
}

impl FboDims {
    /// Total RGBA8 GPU texture bytes across capture + Dual Kawase ping-pong textures.
    #[cfg(test)]
    pub const fn estimated_vram_bytes(self) -> usize {
        let cap = (self.cap_w as usize) * (self.cap_h as usize) * 4;
        let a = (self.blur_a_w as usize) * (self.blur_a_h as usize) * 4;
        let b = (self.blur_b_w as usize) * (self.blur_b_h as usize) * 4;
        cap + a + b
    }
}

fn quantize_dim(val: u32, min_v: u32, max_v: u32) -> u32 {
    let clamped = val.clamp(min_v, max_v);
    let rounded = ((clamped + FBO_QUANTIZE_STEP / 2) / FBO_QUANTIZE_STEP) * FBO_QUANTIZE_STEP;
    rounded.clamp(min_v, max_v)
}

/// Computes quantized half-resolution FBO dimensions capped strictly at `<= 960×540`
/// (`<= 2.60 MiB` max RGBA8 VRAM even on 4K HiDPI monitors).
pub fn compute_fbo_dimensions(screen_px: [u32; 2]) -> FboDims {
    let sw = screen_px[0].max(1);
    let sh = screen_px[1].max(1);
    let half_w = (sw / 2).max(MIN_CAPTURE_DIM) as f32;
    let half_h = (sh / 2).max(MIN_CAPTURE_DIM) as f32;
    let scale = (MAX_CAPTURE_W as f32 / half_w)
        .min(MAX_CAPTURE_H as f32 / half_h)
        .min(1.0);
    let cap_w = quantize_dim(
        (half_w * scale).round() as u32,
        MIN_CAPTURE_DIM,
        MAX_CAPTURE_W,
    );
    let cap_h = quantize_dim(
        (half_h * scale).round() as u32,
        MIN_CAPTURE_DIM,
        MAX_CAPTURE_H,
    );
    let blur_a_w = (cap_w / 2).max(32);
    let blur_a_h = (cap_h / 2).max(32);
    let blur_b_w = (blur_a_w / 2).max(16);
    let blur_b_h = (blur_a_h / 2).max(16);
    FboDims {
        cap_w,
        cap_h,
        blur_a_w,
        blur_a_h,
        blur_b_w,
        blur_b_h,
    }
}

/// Optical parameters for a single floating Liquid Glass surface drawn via `egui::Shape::Callback`.
#[derive(Clone, Copy, Debug)]
pub struct GlassSurfaceSpec {
    pub pass: GlassPass,
    pub radius_pts: f32,
    pub refraction_pts: f32,
    pub frost: f32,
    pub opacity: f32,
    pub tint_rgb: [f32; 3],
    pub tint_strength: f32,
    pub saturation: f32,
    pub adaptive_dim: f32,
    pub magnify: f32,
    pub dispersion_pts: f32,
    pub rim_strength: f32,
    pub light_mode: bool,
    pub pointer_pts: Option<Pos2>,
    pub hover_intensity: f32,
}

impl GlassSurfaceSpec {
    pub fn for_surface(
        variant: GlassVariant,
        pass: GlassPass,
        radius_pts: f32,
        opacity_mul: f32,
        art_tint: Color32,
        pointer_pts: Option<Pos2>,
        hover_intensity: f32,
    ) -> Self {
        let theme = crate::ui::theme::active_theme();
        let light_mode = crate::ui::theme::is_light_theme();
        let art = [
            f32::from(art_tint.r()) / 255.0,
            f32::from(art_tint.g()) / 255.0,
            f32::from(art_tint.b()) / 255.0,
        ];

        let tint_rgb = if light_mode {
            // Luminous pearlescent studio white with a whisper of warm cover ambiance (PureTune Light).
            [
                0.965 * 0.94 + art[0] * 0.06,
                0.970 * 0.94 + art[1] * 0.06,
                0.985 * 0.94 + art[2] * 0.06,
            ]
        } else {
            // Cool violet-slate crystal base tint (avoids muddy gray plastic on dark UI).
            let base_rgb = match theme {
                crate::config::ThemePreset::MidnightBlue => {
                    [12.0 / 255.0, 20.0 / 255.0, 42.0 / 255.0]
                }
                crate::config::ThemePreset::RosePine => [30.0 / 255.0, 24.0 / 255.0, 46.0 / 255.0],
                crate::config::ThemePreset::AppleMusicDark => {
                    [20.0 / 255.0, 18.0 / 255.0, 24.0 / 255.0]
                }
                _ => [18.0 / 255.0, 17.0 / 255.0, 29.0 / 255.0],
            };
            [
                base_rgb[0] * 0.82 + art[0] * 0.18,
                base_rgb[1] * 0.82 + art[1] * 0.18,
                base_rgb[2] * 0.82 + art[2] * 0.18,
            ]
        };

        let (
            refraction_pts,
            frost,
            tint_strength,
            saturation,
            adaptive_dim,
            magnify,
            dispersion_pts,
            rim_strength,
        ) = if light_mode {
            match variant {
                // Crystal-clear luminous pill floating over colorful album art (Player Capsule).
                GlassVariant::ClearCapsule => (26.0, 0.32, 0.28, 1.34, 0.0, 0.019, 2.4, 1.18),
                // Molten-crystal pearlescent Liquid Glass for floating Sidebar, Queue & Popovers.
                // Equal tint across Middle/Foreground ensures an invisible handoff when Sidebar docks.
                GlassVariant::RegularPanel => (24.0, 0.38, 0.34, 1.34, 0.0, 0.016, 2.2, 1.16),
            }
        } else {
            match variant {
                // High-clarity convex glass lens floating over scrolling album covers & tracks.
                // Zero dimming on dark/mid backdrops (bg_luma <= 0.36); smoothly ramps a dark
                // obsidian veil up to 0.58 over bright white media to keep white icons >= 4.5:1.
                GlassVariant::ClearCapsule => (26.0, 0.26, 0.13, 1.30, 0.58, 0.019, 2.6, 1.20),
                // True molten-crystal Liquid Glass matching Player Bar optics for Sidebar & Queue.
                GlassVariant::RegularPanel => (24.0, 0.34, 0.17, 1.34, 0.62, 0.016, 2.4, 1.20),
            }
        };

        Self {
            pass,
            radius_pts,
            refraction_pts,
            frost,
            opacity: opacity_mul.clamp(0.0, 1.0),
            tint_rgb,
            tint_strength,
            saturation,
            adaptive_dim,
            magnify,
            dispersion_pts,
            rim_strength,
            light_mode,
            pointer_pts,
            hover_intensity: hover_intensity.clamp(0.0, 1.0),
        }
    }
}

/// Builds an `egui::Shape::Callback` that captures the framebuffer and runs Dual Kawase blur
/// at most once per `(pass, frame_id)`. Emit this strictly BEFORE a panel's drop shadow / aura
/// so the first panel in a `GlassPass` never bakes its own shadow into the shared refraction FBO.
pub fn glass_capture_shape(rect: Rect, pass: GlassPass) -> Option<Shape> {
    if !should_use_shader() || !rect.is_positive() {
        return None;
    }
    let cb = egui_glow::CallbackFn::new(move |info, glow_painter| {
        let frame_id = CURRENT_FRAME_ID.load(Ordering::Acquire);
        render_glass_capture_callback(info, glow_painter, pass, frame_id);
    });
    Some(Shape::Callback(PaintCallback {
        rect,
        callback: Arc::new(cb),
    }))
}

/// Schedules a pre-shadow framebuffer capture callback onto `painter`. Returns `true` if scheduled.
pub fn paint_glass_capture(painter: &Painter, rect: Rect, pass: GlassPass) -> bool {
    if let Some(shape) = glass_capture_shape(rect, pass) {
        painter.add(shape);
        true
    } else {
        false
    }
}

/// Builds an `egui::Shape::Callback` for a floating OpenGL Liquid Glass surface at `rect`.
/// Returns `None` when the shader is disabled/unsupported so callers fall back cleanly to 2D glass.
pub fn glass_surface_shape(rect: Rect, spec: GlassSurfaceSpec) -> Option<Shape> {
    if !should_use_shader() || !rect.is_positive() || spec.opacity <= 0.01 {
        return None;
    }
    let cb = egui_glow::CallbackFn::new(move |info, glow_painter| {
        let frame_id = CURRENT_FRAME_ID.load(Ordering::Acquire);
        render_glass_callback(info, glow_painter, spec, frame_id);
    });
    Some(Shape::Callback(PaintCallback {
        rect,
        callback: Arc::new(cb),
    }))
}

/// Schedules an `egui::Shape::Callback` onto `painter`. Returns `true` if scheduled.
pub fn paint_glass_surface(painter: &Painter, rect: Rect, spec: GlassSurfaceSpec) -> bool {
    if let Some(shape) = glass_surface_shape(rect, spec) {
        painter.add(shape);
        true
    } else {
        false
    }
}

struct BlurProgram {
    program: glow::Program,
    u_tex: Option<glow::UniformLocation>,
    u_texel_size: Option<glow::UniformLocation>,
    u_offset: Option<glow::UniformLocation>,
}

struct GlassProgram {
    program: glow::Program,
    u_capture_tex: Option<glow::UniformLocation>,
    u_blur_tex: Option<glow::UniformLocation>,
    u_screen_size: Option<glow::UniformLocation>,
    u_rect_px: Option<glow::UniformLocation>,
    u_params: Option<glow::UniformLocation>,
    u_tint: Option<glow::UniformLocation>,
    u_optics: Option<glow::UniformLocation>,
    u_misc: Option<glow::UniformLocation>,
    u_pointer_px: Option<glow::UniformLocation>,
}

struct GlassPrograms {
    vao: glow::VertexArray,
    kawase_down: BlurProgram,
    kawase_up: BlurProgram,
    glass: GlassProgram,
}

struct GlassFbos {
    dims: FboDims,
    capture_fbo: glow::Framebuffer,
    capture_tex: glow::Texture,
    blur_fbo_a: glow::Framebuffer,
    blur_tex_a: glow::Texture,
    blur_fbo_b: glow::Framebuffer,
    blur_tex_b: glow::Texture,
}

#[derive(Default)]
struct GlassEngine {
    programs: Option<GlassPrograms>,
    fbos: Option<GlassFbos>,
    captured_middle_frame: u64,
    captured_fg_frame: u64,
    last_drawn_frame: u64,
    failed: bool,
    warned: bool,
}

impl GlassEngine {
    fn needs_capture(&self, pass: GlassPass, frame_id: u64) -> bool {
        match pass {
            GlassPass::Middle => self.captured_middle_frame != frame_id,
            GlassPass::Foreground => self.captured_fg_frame != frame_id,
        }
    }

    fn mark_captured(&mut self, pass: GlassPass, frame_id: u64) {
        match pass {
            GlassPass::Middle => self.captured_middle_frame = frame_id,
            GlassPass::Foreground => self.captured_fg_frame = frame_id,
        }
    }

    fn mark_unsupported(&mut self, reason: &str) {
        self.failed = true;
        GPU_SUPPORTED.store(false, Ordering::Release);
        if !self.warned {
            self.warned = true;
            eprintln!("[MotlySCL] Real Liquid Glass GLSL unavailable ({reason}); falling back to 2D glass.");
        }
    }

    fn ensure_programs(&mut self, gl: &glow::Context) -> bool {
        if self.failed {
            return false;
        }
        if self.programs.is_some() {
            return true;
        }

        let Some(header) = resolve_glsl_header(gl) else {
            self.mark_unsupported("requires OpenGL 3.2+ or GLES 3.0+");
            return false;
        };

        unsafe {
            let Ok(vao) = gl.create_vertex_array() else {
                self.mark_unsupported("create_vertex_array failed");
                return false;
            };

            let down = match compile_blur_program(gl, header, KAWASE_DOWN_FRAG_BODY) {
                Ok(p) => p,
                Err(err) => {
                    gl.delete_vertex_array(vao);
                    self.mark_unsupported(&format!("kawase downsample shader: {err}"));
                    return false;
                }
            };
            let up = match compile_blur_program(gl, header, KAWASE_UP_FRAG_BODY) {
                Ok(p) => p,
                Err(err) => {
                    gl.delete_program(down.program);
                    gl.delete_vertex_array(vao);
                    self.mark_unsupported(&format!("kawase upsample shader: {err}"));
                    return false;
                }
            };
            let glass = match compile_glass_program(gl, header) {
                Ok(p) => p,
                Err(err) => {
                    gl.delete_program(down.program);
                    gl.delete_program(up.program);
                    gl.delete_vertex_array(vao);
                    self.mark_unsupported(&format!("liquid glass shader: {err}"));
                    return false;
                }
            };

            self.programs = Some(GlassPrograms {
                vao,
                kawase_down: down,
                kawase_up: up,
                glass,
            });
            GPU_SUPPORTED.store(true, Ordering::Release);
            true
        }
    }

    fn ensure_fbos(
        &mut self,
        gl: &glow::Context,
        screen_px: [u32; 2],
        restore_fbo: Option<glow::Framebuffer>,
    ) -> bool {
        let dims = compute_fbo_dimensions(screen_px);
        if self
            .fbos
            .as_ref()
            .is_some_and(|existing| existing.dims == dims)
        {
            return true;
        }
        self.release_fbos_no_finish(gl);

        unsafe {
            let created = (|| -> Result<GlassFbos, String> {
                let (capture_fbo, capture_tex) = create_rgba8_fbo(gl, dims.cap_w, dims.cap_h)?;
                let (blur_fbo_a, blur_tex_a) =
                    match create_rgba8_fbo(gl, dims.blur_a_w, dims.blur_a_h) {
                        Ok(pair) => pair,
                        Err(e) => {
                            gl.delete_framebuffer(capture_fbo);
                            gl.delete_texture(capture_tex);
                            return Err(e);
                        }
                    };
                let (blur_fbo_b, blur_tex_b) =
                    match create_rgba8_fbo(gl, dims.blur_b_w, dims.blur_b_h) {
                        Ok(pair) => pair,
                        Err(e) => {
                            gl.delete_framebuffer(capture_fbo);
                            gl.delete_texture(capture_tex);
                            gl.delete_framebuffer(blur_fbo_a);
                            gl.delete_texture(blur_tex_a);
                            return Err(e);
                        }
                    };
                Ok(GlassFbos {
                    dims,
                    capture_fbo,
                    capture_tex,
                    blur_fbo_a,
                    blur_tex_a,
                    blur_fbo_b,
                    blur_tex_b,
                })
            })();

            // Always restore the caller's framebuffer after FBO creation/completeness checks.
            gl.bind_framebuffer(glow::FRAMEBUFFER, restore_fbo);
            gl.bind_texture(glow::TEXTURE_2D, None);

            match created {
                Ok(fbos) => {
                    self.fbos = Some(fbos);
                    self.captured_middle_frame = 0;
                    self.captured_fg_frame = 0;
                    true
                }
                Err(err) => {
                    self.mark_unsupported(&format!("offscreen FBO init: {err}"));
                    false
                }
            }
        }
    }

    fn release_fbos_no_finish(&mut self, gl: &glow::Context) {
        if let Some(fbos) = self.fbos.take() {
            unsafe {
                gl.delete_framebuffer(fbos.capture_fbo);
                gl.delete_texture(fbos.capture_tex);
                gl.delete_framebuffer(fbos.blur_fbo_a);
                gl.delete_texture(fbos.blur_tex_a);
                gl.delete_framebuffer(fbos.blur_fbo_b);
                gl.delete_texture(fbos.blur_tex_b);
            }
        }
        self.captured_middle_frame = 0;
        self.captured_fg_frame = 0;
    }

    fn release_all_gpu(&mut self, gl: &glow::Context, finish: bool) -> bool {
        let had_any = self.fbos.is_some() || self.programs.is_some();
        self.release_fbos_no_finish(gl);
        if let Some(progs) = self.programs.take() {
            unsafe {
                gl.delete_program(progs.kawase_down.program);
                gl.delete_program(progs.kawase_up.program);
                gl.delete_program(progs.glass.program);
                gl.delete_vertex_array(progs.vao);
            }
        }
        if had_any {
            unsafe {
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.bind_vertex_array(None);
                gl.use_program(None);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if finish {
                    gl.finish();
                }
            }
        }
        had_any
    }
}

unsafe fn run_capture_and_blur(
    gl: &glow::Context,
    target_fbo: Option<glow::Framebuffer>,
    screen_w: u32,
    screen_h: u32,
    progs: &GlassPrograms,
    fbos: &GlassFbos,
) {
    // Lock #2: disable egui's widget scissor before blitting/blurring offscreen FBOs.
    gl.disable(glow::SCISSOR_TEST);
    gl.disable(glow::BLEND);
    gl.bind_vertex_array(Some(progs.vao));

    // Hardware linear downscale from current target framebuffer (FBO 0 / intermediate_fbo)
    // directly into the capped <= 960x540 Capture FBO (zero glCopyTexSubImage2D).
    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, target_fbo);
    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fbos.capture_fbo));
    gl.blit_framebuffer(
        0,
        0,
        screen_w as i32,
        screen_h as i32,
        0,
        0,
        fbos.dims.cap_w as i32,
        fbos.dims.cap_h as i32,
        glow::COLOR_BUFFER_BIT,
        glow::LINEAR,
    );

    // Kawase Downsample 1: capture_tex -> blur_fbo_a (W/2 x H/2)
    run_blur_pass(
        gl,
        &progs.kawase_down,
        fbos.capture_tex,
        fbos.blur_fbo_a,
        fbos.dims.cap_w,
        fbos.dims.cap_h,
        fbos.dims.blur_a_w,
        fbos.dims.blur_a_h,
        1.35,
    );
    // Kawase Downsample 2: blur_tex_a -> blur_fbo_b (W/4 x H/4)
    run_blur_pass(
        gl,
        &progs.kawase_down,
        fbos.blur_tex_a,
        fbos.blur_fbo_b,
        fbos.dims.blur_a_w,
        fbos.dims.blur_a_h,
        fbos.dims.blur_b_w,
        fbos.dims.blur_b_h,
        1.85,
    );
    // Kawase Upsample: blur_tex_b -> blur_fbo_a (W/2 x H/2, smooth 8-tap filter)
    run_blur_pass(
        gl,
        &progs.kawase_up,
        fbos.blur_tex_b,
        fbos.blur_fbo_a,
        fbos.dims.blur_b_w,
        fbos.dims.blur_b_h,
        fbos.dims.blur_a_w,
        fbos.dims.blur_a_h,
        1.15,
    );
}

fn render_glass_capture_callback(
    info: PaintCallbackInfo,
    painter: &egui_glow::Painter,
    pass: GlassPass,
    frame_id: u64,
) {
    let gl = painter.gl();
    let target_fbo = painter.intermediate_fbo();
    let screen_w = info.screen_size_px[0];
    let screen_h = info.screen_size_px[1];
    if screen_w == 0 || screen_h == 0 {
        return;
    }

    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.ensure_programs(gl) || !guard.ensure_fbos(gl, info.screen_size_px, target_fbo) {
        return;
    }
    if !guard.needs_capture(pass, frame_id) {
        return;
    }
    let (Some(progs), Some(fbos)) = (&guard.programs, &guard.fbos) else {
        return;
    };

    unsafe {
        run_capture_and_blur(gl, target_fbo, screen_w, screen_h, progs, fbos);
        // Restore target FBO, intersected scissor/viewport, premultiplied blend, and GL bindings.
        let _ = setup_egui_callback_pass(gl, &info, target_fbo);
        restore_egui_callback_state(gl, target_fbo);
    }

    guard.last_drawn_frame = frame_id;
    guard.mark_captured(pass, frame_id);
}

fn render_glass_callback(
    info: PaintCallbackInfo,
    painter: &egui_glow::Painter,
    spec: GlassSurfaceSpec,
    frame_id: u64,
) {
    let gl = painter.gl();
    let target_fbo = painter.intermediate_fbo();
    let screen_w = info.screen_size_px[0];
    let screen_h = info.screen_size_px[1];
    if screen_w == 0 || screen_h == 0 {
        return;
    }

    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.ensure_programs(gl) || !guard.ensure_fbos(gl, info.screen_size_px, target_fbo) {
        return;
    }

    let need_capture = guard.needs_capture(spec.pass, frame_id);
    let (Some(progs), Some(fbos)) = (&guard.programs, &guard.fbos) else {
        return;
    };

    unsafe {
        // ── Pass 1: Fallback capture-once-per-layer-pass + 2-stage Dual Kawase Blur ──
        // When `paint_glass_capture` ran before shadows, `need_capture` is already `false`.
        if need_capture {
            run_capture_and_blur(gl, target_fbo, screen_w, screen_h, progs, fbos);
        }

        // ── Pass 2: Composite Liquid Glass surface into painter target FBO ───
        // Lock #1, #2 & #4: bind target FBO, restore intersected scissor/viewport, and
        // configure premultiplied sRGB alpha blending matching egui_glow 0.33.3.
        let vp = setup_egui_callback_pass(gl, &info, target_fbo);

        gl.use_program(Some(progs.glass.program));
        gl.bind_vertex_array(Some(progs.vao));

        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(fbos.capture_tex));
        gl.uniform_1_i32(progs.glass.u_capture_tex.as_ref(), 0);

        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(fbos.blur_tex_a));
        gl.uniform_1_i32(progs.glass.u_blur_tex.as_ref(), 1);

        let ppp = info.pixels_per_point.max(0.5);
        gl.uniform_2_f32(
            progs.glass.u_screen_size.as_ref(),
            screen_w as f32,
            screen_h as f32,
        );
        gl.uniform_4_f32(
            progs.glass.u_rect_px.as_ref(),
            vp.left_px as f32,
            vp.from_bottom_px as f32,
            vp.width_px.max(1) as f32,
            vp.height_px.max(1) as f32,
        );
        gl.uniform_4_f32(
            progs.glass.u_params.as_ref(),
            spec.radius_pts * ppp,
            spec.refraction_pts * ppp,
            spec.frost,
            spec.opacity,
        );
        gl.uniform_4_f32(
            progs.glass.u_tint.as_ref(),
            spec.tint_rgb[0],
            spec.tint_rgb[1],
            spec.tint_rgb[2],
            spec.tint_strength,
        );
        gl.uniform_4_f32(
            progs.glass.u_optics.as_ref(),
            spec.saturation,
            spec.adaptive_dim,
            spec.magnify,
            spec.dispersion_pts * ppp,
        );
        gl.uniform_3_f32(
            progs.glass.u_misc.as_ref(),
            ppp,
            spec.rim_strength,
            if spec.light_mode { 1.0 } else { 0.0 },
        );

        let (ptr_x, ptr_y, ptr_intensity) = match spec.pointer_pts {
            Some(p) if spec.hover_intensity > 0.01 => (
                p.x * ppp,
                (screen_h as f32) - p.y * ppp,
                spec.hover_intensity * spec.rim_strength,
            ),
            _ => (-10_000.0, -10_000.0, 0.0),
        };
        gl.uniform_3_f32(
            progs.glass.u_pointer_px.as_ref(),
            ptr_x,
            ptr_y,
            ptr_intensity,
        );

        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        restore_egui_callback_state(gl, target_fbo);
    }

    guard.last_drawn_frame = frame_id;
    if need_capture {
        guard.mark_captured(spec.pass, frame_id);
    }
}

/// Configures framebuffer, HiDPI scissor/viewport, and premultiplied sRGB blending
/// matching `egui_glow 0.33.3` for any fullscreen `Shape::Callback` shader pass.
pub(crate) unsafe fn setup_egui_callback_pass(
    gl: &glow::Context,
    info: &PaintCallbackInfo,
    target_fbo: Option<glow::Framebuffer>,
) -> egui::epaint::ViewportInPixels {
    gl.bind_framebuffer(glow::FRAMEBUFFER, target_fbo);
    let clip = info.clip_rect_in_pixels();
    let vp = info.viewport_in_pixels();
    let sc_l = clip.left_px.max(vp.left_px);
    let sc_b = clip.from_bottom_px.max(vp.from_bottom_px);
    let sc_r = (clip.left_px + clip.width_px).min(vp.left_px + vp.width_px);
    let sc_t = (clip.from_bottom_px + clip.height_px).min(vp.from_bottom_px + vp.height_px);
    let sc_w = (sc_r - sc_l).max(0);
    let sc_h = (sc_t - sc_b).max(0);

    gl.enable(glow::SCISSOR_TEST);
    gl.scissor(sc_l, sc_b, sc_w, sc_h);
    gl.viewport(
        vp.left_px,
        vp.from_bottom_px,
        vp.width_px.max(1),
        vp.height_px.max(1),
    );
    gl.enable(glow::BLEND);
    gl.blend_equation_separate(glow::FUNC_ADD, glow::FUNC_ADD);
    gl.blend_func_separate(
        glow::ONE,
        glow::ONE_MINUS_SRC_ALPHA,
        glow::ONE_MINUS_DST_ALPHA,
        glow::ONE,
    );
    vp
}

/// Restores texture slots (`TEXTURE1`/`TEXTURE0`), VAO, shader program, and target framebuffer
/// cleanly at the end of a custom `egui_glow` `Shape::Callback`.
pub(crate) unsafe fn restore_egui_callback_state(
    gl: &glow::Context,
    target_fbo: Option<glow::Framebuffer>,
) {
    gl.active_texture(glow::TEXTURE1);
    gl.bind_texture(glow::TEXTURE_2D, None);
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, None);
    gl.bind_vertex_array(None);
    gl.use_program(None);
    gl.bind_framebuffer(glow::FRAMEBUFFER, target_fbo);
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_blur_pass(
    gl: &glow::Context,
    prog: &BlurProgram,
    src_tex: glow::Texture,
    dst_fbo: glow::Framebuffer,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    offset: f32,
) {
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(dst_fbo));
    gl.viewport(0, 0, dst_w as i32, dst_h as i32);
    gl.use_program(Some(prog.program));
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(src_tex));
    gl.uniform_1_i32(prog.u_tex.as_ref(), 0);
    gl.uniform_2_f32(
        prog.u_texel_size.as_ref(),
        1.0 / (src_w.max(1) as f32),
        1.0 / (src_h.max(1) as f32),
    );
    gl.uniform_1_f32(prog.u_offset.as_ref(), offset);
    gl.draw_arrays(glow::TRIANGLES, 0, 3);
}

pub(crate) unsafe fn create_rgba8_fbo(
    gl: &glow::Context,
    width: u32,
    height: u32,
) -> Result<(glow::Framebuffer, glow::Texture), String> {
    let tex = gl.create_texture().map_err(|e| e.to_string())?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_S,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA8 as i32,
        width as i32,
        height as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(None),
    );

    let fbo = match gl.create_framebuffer() {
        Ok(f) => f,
        Err(e) => {
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.delete_texture(tex);
            return Err(e);
        }
    };
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
    gl.framebuffer_texture_2d(
        glow::FRAMEBUFFER,
        glow::COLOR_ATTACHMENT0,
        glow::TEXTURE_2D,
        Some(tex),
        0,
    );
    let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
    gl.bind_framebuffer(glow::FRAMEBUFFER, None);
    gl.bind_texture(glow::TEXTURE_2D, None);
    if status != glow::FRAMEBUFFER_COMPLETE {
        gl.delete_framebuffer(fbo);
        gl.delete_texture(tex);
        return Err(format!("incomplete framebuffer status 0x{status:x}"));
    }
    Ok((fbo, tex))
}

/// Resolves the GLSL header for desktop OpenGL 3.2+ (`#version 150`) or GLES 3.0+
/// (`#version 300 es`). Returns `None` on legacy OpenGL < 3.2 or GLES 2.0 so we fall back cleanly.
pub(crate) fn resolve_glsl_header(gl: &glow::Context) -> Option<&'static str> {
    match ShaderVersion::get(gl) {
        ShaderVersion::Es300 => Some("#version 300 es\nprecision highp float;\n"),
        ShaderVersion::Gl140 => {
            let v = gl.version();
            if v.major > 3 || (v.major == 3 && v.minor >= 2) {
                Some("#version 150\n")
            } else {
                None
            }
        }
        ShaderVersion::Gl120 | ShaderVersion::Es100 => None,
    }
}

pub(crate) unsafe fn compile_and_link(
    gl: &glow::Context,
    header: &str,
    vert_body: &str,
    frag_body: &str,
) -> Result<glow::Program, String> {
    let vert_src = format!("{header}{vert_body}");
    let frag_src = format!("{header}{frag_body}");

    let vert = gl.create_shader(glow::VERTEX_SHADER)?;
    gl.shader_source(vert, &vert_src);
    gl.compile_shader(vert);
    if !gl.get_shader_compile_status(vert) {
        let log = gl.get_shader_info_log(vert);
        gl.delete_shader(vert);
        return Err(format!("vertex compile: {log}"));
    }

    let frag = gl.create_shader(glow::FRAGMENT_SHADER)?;
    gl.shader_source(frag, &frag_src);
    gl.compile_shader(frag);
    if !gl.get_shader_compile_status(frag) {
        let log = gl.get_shader_info_log(frag);
        gl.delete_shader(vert);
        gl.delete_shader(frag);
        return Err(format!("fragment compile: {log}"));
    }

    let program = match gl.create_program() {
        Ok(p) => p,
        Err(e) => {
            gl.delete_shader(vert);
            gl.delete_shader(frag);
            return Err(e);
        }
    };
    gl.attach_shader(program, vert);
    gl.attach_shader(program, frag);
    gl.link_program(program);
    gl.detach_shader(program, vert);
    gl.detach_shader(program, frag);
    gl.delete_shader(vert);
    gl.delete_shader(frag);

    if !gl.get_program_link_status(program) {
        let log = gl.get_program_info_log(program);
        gl.delete_program(program);
        return Err(format!("link: {log}"));
    }
    Ok(program)
}

unsafe fn compile_blur_program(
    gl: &glow::Context,
    header: &str,
    frag_body: &str,
) -> Result<BlurProgram, String> {
    let program = compile_and_link(gl, header, FULLSCREEN_VERT_BODY, frag_body)?;
    Ok(BlurProgram {
        u_tex: gl.get_uniform_location(program, "u_tex"),
        u_texel_size: gl.get_uniform_location(program, "u_texel_size"),
        u_offset: gl.get_uniform_location(program, "u_offset"),
        program,
    })
}

unsafe fn compile_glass_program(gl: &glow::Context, header: &str) -> Result<GlassProgram, String> {
    let program = compile_and_link(gl, header, FULLSCREEN_VERT_BODY, GLASS_FRAG_BODY)?;
    Ok(GlassProgram {
        u_capture_tex: gl.get_uniform_location(program, "u_capture_tex"),
        u_blur_tex: gl.get_uniform_location(program, "u_blur_tex"),
        u_screen_size: gl.get_uniform_location(program, "u_screen_size"),
        u_rect_px: gl.get_uniform_location(program, "u_rect_px"),
        u_params: gl.get_uniform_location(program, "u_params"),
        u_tint: gl.get_uniform_location(program, "u_tint"),
        u_optics: gl.get_uniform_location(program, "u_optics"),
        u_misc: gl.get_uniform_location(program, "u_misc"),
        u_pointer_px: gl.get_uniform_location(program, "u_pointer_px"),
        program,
    })
}

// Attribute-free fullscreen triangle using `gl_VertexID` (no VBO, no `layout(location=...)`).
pub(crate) const FULLSCREEN_VERT_BODY: &str = r#"
out vec2 v_uv;
void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const KAWASE_DOWN_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_tex;
uniform vec2 u_texel_size;
uniform float u_offset;

void main() {
    vec2 o = u_texel_size * u_offset;
    vec4 sum = texture(u_tex, v_uv) * 4.0;
    sum += texture(u_tex, v_uv - o);
    sum += texture(u_tex, v_uv + o);
    sum += texture(u_tex, v_uv + vec2(o.x, -o.y));
    sum += texture(u_tex, v_uv - vec2(o.x, -o.y));
    frag_color = vec4(sum.rgb * 0.125, 1.0);
}
"#;

const KAWASE_UP_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_tex;
uniform vec2 u_texel_size;
uniform float u_offset;

void main() {
    vec2 o = u_texel_size * u_offset;
    vec4 sum = vec4(0.0);
    sum += texture(u_tex, v_uv + vec2(-o.x * 2.0, 0.0));
    sum += texture(u_tex, v_uv + vec2(-o.x, o.y)) * 2.0;
    sum += texture(u_tex, v_uv + vec2(0.0, o.y * 2.0));
    sum += texture(u_tex, v_uv + vec2(o.x, o.y)) * 2.0;
    sum += texture(u_tex, v_uv + vec2(o.x * 2.0, 0.0));
    sum += texture(u_tex, v_uv + vec2(o.x, -o.y)) * 2.0;
    sum += texture(u_tex, v_uv + vec2(0.0, -o.y * 2.0));
    sum += texture(u_tex, v_uv + vec2(-o.x, -o.y)) * 2.0;
    frag_color = vec4(sum.rgb / 12.0, 1.0);
}
"#;

// Apple HIG Liquid Glass fragment shader:
// - Continuous squircle SDF (n = 3.8)
// - Circular convex meniscus rim with clamped slope (flat interior, curved refractive bezel)
// - Gentle interior lens magnification + strong edge Snell refraction + physical RGB rim dispersion
// - Crisp 5-tap micro-softened sharp layer blended with silky Dual Kawase blur
// - Apple HIG saturation boost + S-curve contrast restoration + adaptive luminance protection
// - Asymmetric dual-lobe specular rim highlight + top inner bevel + interactive pointer caustic
// - Premultiplied sRGB RGBA8 output matching egui_glow 0.33.3
const GLASS_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_capture_tex;
uniform sampler2D u_blur_tex;
uniform vec2 u_screen_size;
uniform vec4 u_rect_px;    // left_px, from_bottom_px, width_px, height_px
uniform vec4 u_params;     // radius_px, refraction_px, frost, opacity
uniform vec4 u_tint;       // tint_r, tint_g, tint_b, tint_strength
uniform vec4 u_optics;     // saturation, adaptive_dim, magnify, dispersion_px
uniform vec3 u_misc;       // pixels_per_point, rim_strength, light_mode
uniform vec3 u_pointer_px; // ptr_x_px, ptr_from_bottom_px, hover_intensity

float safe_pow(float base, float exp_v) {
    return (base > 0.0) ? pow(base, exp_v) : 0.0;
}

float sd_squircle(vec2 p, vec2 half_size, float r) {
    float rad = clamp(r, 1.0, min(half_size.x, half_size.y));
    vec2 q = abs(p) - (half_size - vec2(rad));
    vec2 pos_q = max(q, vec2(0.0));
    float lp = 0.0;
    if (pos_q.x > 0.0 || pos_q.y > 0.0) {
        float px = safe_pow(pos_q.x, 3.8);
        float py = safe_pow(pos_q.y, 3.8);
        lp = safe_pow(px + py, 1.0 / 3.8);
    }
    return lp + min(max(q.x, q.y), 0.0) - rad;
}

vec3 sample_micro_soft(vec2 uv, vec3 center_rgb, vec2 inv_screen, float step_px) {
    vec2 d = inv_screen * step_px;
    vec3 c = center_rgb * 0.44;
    c += texture(u_capture_tex, clamp(uv + vec2( d.x,  d.y), vec2(0.002), vec2(0.998))).rgb * 0.14;
    c += texture(u_capture_tex, clamp(uv + vec2(-d.x,  d.y), vec2(0.002), vec2(0.998))).rgb * 0.14;
    c += texture(u_capture_tex, clamp(uv + vec2( d.x, -d.y), vec2(0.002), vec2(0.998))).rgb * 0.14;
    c += texture(u_capture_tex, clamp(uv + vec2(-d.x, -d.y), vec2(0.002), vec2(0.998))).rgb * 0.14;
    return c;
}

void main() {
    vec2 half_size = u_rect_px.zw * 0.5;
    vec2 center = u_rect_px.xy + half_size;
    vec2 p = gl_FragCoord.xy - center;
    float min_half = min(half_size.x, half_size.y);
    float radius = clamp(u_params.x, 1.0, min_half);

    float sd = sd_squircle(p, half_size, radius);
    float edge_aa = 1.0 - smoothstep(-0.75, 0.75, sd);
    float alpha = edge_aa * u_params.w;
    if (alpha <= 0.001) {
        discard;
    }

    float ppp = max(u_misc.x, 0.5);
    float edge_dist = max(-sd, 0.0);
    float min_dim = min(u_rect_px.z, u_rect_px.w);
    float bezel = clamp(min(min_dim * 0.38, max(radius * 1.12, 16.0 * ppp)), 12.0 * ppp, 34.0 * ppp);

    // Circular meniscus profile: flat clear lens interior (t == 0.0), curved optical bezel at rim.
    float t = clamp(1.0 - edge_dist / bezel, 0.0, 1.0);
    float bend = smoothstep(0.0, 1.0, t);

    vec2 inv_screen = 1.0 / max(u_screen_size, vec2(1.0));
    vec2 base_uv = gl_FragCoord.xy * inv_screen;
    vec2 center_uv = center * inv_screen;
    // Subtle interior convex lens magnification + Snell meniscus rim refraction.
    vec2 mag_uv = center_uv + (base_uv - center_uv) * (1.0 - u_optics.z);

    vec2 n2 = vec2(0.0);
    vec3 N = vec3(0.0, 0.0, 1.0);
    vec2 refract_uv = clamp(mag_uv, vec2(0.002), vec2(0.998));
    vec2 blur_uv = refract_uv;
    vec3 center_rgb;
    vec3 crisp_rgb;

    if (t > 0.0) {
        float dome_z = sqrt(max(0.0, 1.0 - t * t));
        float slope = t / max(dome_z, 0.22);
        float bend_sq = bend * bend;

        // Smooth outward contour normal via central difference at +-1.5 px (prevents Retina ripple).
        float eps = 1.5;
        vec2 grad = vec2(
            sd_squircle(p + vec2(eps, 0.0), half_size, radius) - sd_squircle(p - vec2(eps, 0.0), half_size, radius),
            sd_squircle(p + vec2(0.0, eps), half_size, radius) - sd_squircle(p - vec2(0.0, eps), half_size, radius)
        );
        float g_len = length(grad);
        n2 = (g_len > 1e-4) ? (grad / g_len) : vec2(0.0, 1.0);
        N = normalize(vec3(n2 * slope * 0.50, 1.0));

        float refract_px = (bend_sq * 0.68 + slope * 0.15 * bend) * u_params.y;
        refract_uv = clamp(mag_uv - n2 * refract_px * inv_screen, vec2(0.002), vec2(0.998));
        blur_uv = clamp(mag_uv - n2 * (refract_px * 0.42) * inv_screen, vec2(0.002), vec2(0.998));

        // Physical prismatic RGB chromatic dispersion strictly on the curved meniscus edge.
        vec2 disp_uv = n2 * (bend_sq * u_optics.w) * inv_screen;
        vec2 uv_r = clamp(refract_uv + disp_uv, vec2(0.002), vec2(0.998));
        vec2 uv_b = clamp(refract_uv - disp_uv, vec2(0.002), vec2(0.998));

        center_rgb = texture(u_capture_tex, refract_uv).rgb;
        crisp_rgb = vec3(
            texture(u_capture_tex, uv_r).r,
            center_rgb.g,
            texture(u_capture_tex, uv_b).b
        );
    } else {
        // Flat lens interior: skip 4-probe SDF gradient & 3-tap RGB dispersion (single fetch).
        center_rgb = texture(u_capture_tex, refract_uv).rgb;
        crisp_rgb = center_rgb;
    }

    // Sharp optical refraction on the curved bezel + gentle micro-frost in clear glass interior.
    vec3 soft_sharp = sample_micro_soft(refract_uv, center_rgb, inv_screen, 2.0 * ppp);
    vec3 sharp_rgb = mix(soft_sharp, crisp_rgb, clamp(0.35 + 0.65 * bend, 0.0, 1.0));
    vec3 blur_rgb = texture(u_blur_tex, blur_uv).rgb;

    // Clear capsule & floating liquid panels keep crisp warped shapes on curved meniscus rim.
    float frost_mix = clamp(u_params.z * (1.0 - bend * 0.72), 0.04, 0.85);
    vec3 glass_rgb = mix(sharp_rgb, blur_rgb, frost_mix);

    // Apple HIG vibrancy saturation boost + S-curve contrast restoration (eliminates muddy gray blur).
    float lum = dot(glass_rgb, vec3(0.2126, 0.7152, 0.0722));
    glass_rgb = clamp(mix(vec3(lum), glass_rgb, u_optics.x), 0.0, 1.0);
    vec3 scurve = glass_rgb * glass_rgb * (3.0 - 2.0 * glass_rgb);
    glass_rgb = mix(glass_rgb, scurve, 0.16);
    float is_light = u_misc.z;
    // Keep Pearl Light luminous while removing milky white wash on Dark Mode glass.
    glass_rgb = mix(glass_rgb, vec3(1.0), 0.025 * is_light);

    // Adaptive luminance protection: dark glass stays crystal-clear over dark/mid backdrops
    // (bg_luma <= 0.36) and smoothly blends a dark obsidian veil over bright media so white
    // icons and text maintain >= 4.5:1 WCAG AA contrast even over pure white artwork.
    float bg_luma = dot(blur_rgb, vec3(0.2126, 0.7152, 0.0722));
    vec3 tinted = mix(glass_rgb, u_tint.rgb, clamp(u_tint.a, 0.06, 0.72));
    float dark_scrim = smoothstep(0.36, 0.85, bg_luma) * u_optics.y * (1.0 - is_light);
    tinted = mix(tinted, vec3(0.055, 0.058, 0.085), clamp(dark_scrim, 0.0, 0.68));

    // Subtle vertical dome lighting gradient (OpenGL Y is UP: ny = 1 at top, 0 at bottom).
    float ny = clamp((p.y + half_size.y) / max(u_rect_px.w, 1.0), 0.0, 1.0);
    tinted *= mix(0.94 + 0.09 * ny, 0.97 + 0.04 * ny, is_light);

    // Signature Apple asymmetric dual-lobe studio specular + grazing Fresnel edge reflection.
    vec3 L_key = normalize(vec3(-0.68, 0.72, 0.50));
    vec3 L_fill = normalize(vec3(0.74, -0.58, 0.42));
    float spec_key = safe_pow(max(dot(N, L_key), 0.0), 18.0) * 0.68;
    float spec_fill = safe_pow(max(dot(N, L_fill), 0.0), 14.0) * 0.28;
    float fresnel = safe_pow(clamp(1.0 - N.z, 0.0, 1.0), 2.2);

    float rim_w = max(1.25 * ppp, 1.25);
    float outer_rim = smoothstep(rim_w * 1.45, 0.0, edge_dist);
    float rim_band = exp(-edge_dist / max(3.8 * ppp, 3.0));
    float inner_bevel = smoothstep(bezel * 0.55, 0.0, edge_dist) * smoothstep(0.35, 1.0, ny) * 0.14;

    float diag_a = max(dot(n2, normalize(vec2(-0.65, 0.76))), 0.0);
    float diag_b = max(dot(n2, normalize(vec2(0.70, -0.71))), 0.0);
    float rim_glint = safe_pow(diag_a, 2.2) * 0.52 + safe_pow(diag_b, 2.6) * 0.28;

    float spec_total = outer_rim * (0.17 + rim_glint)
                     + rim_band * (0.06 + (spec_key + spec_fill) * 0.85 + fresnel * 0.24)
                     + inner_bevel;
    spec_total *= u_misc.y;

    // Interactive pointer hover caustic reflection gliding across the liquid glass rim.
    if (u_pointer_px.z > 0.001) {
        float dist_ptr = length(gl_FragCoord.xy - u_pointer_px.xy);
        float falloff_r = max(min_dim * 1.35, 110.0 * ppp);
        float ptr_glow = exp(-dist_ptr / falloff_r);
        spec_total += ptr_glow * (0.055 + 0.34 * outer_rim + 0.24 * rim_band) * u_pointer_px.z;
    }

    vec3 out_rgb = clamp(tinted + vec3(0.95, 0.97, 1.0) * spec_total, 0.0, 1.0);
    if (is_light > 0.5) {
        // Subtle crisp outer contour hairline so pearlescent glass edges read clearly on light canvas.
        float hairline = smoothstep(1.2 * ppp, 0.0, edge_dist);
        out_rgb = mix(out_rgb, out_rgb * 0.84, hairline * 0.55);
    }
    // Premultiplied sRGB RGBA8 matching egui_glow 0.33.3 blend state.
    frag_color = vec4(out_rgb * alpha, alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fbo_dimensions_respect_960x540_cap_and_vram_budget_even_at_4k() {
        let d_1280 = compute_fbo_dimensions([1280, 820]);
        assert!(d_1280.cap_w <= MAX_CAPTURE_W && d_1280.cap_h <= MAX_CAPTURE_H);
        assert_eq!(d_1280.cap_w % FBO_QUANTIZE_STEP, 0);
        assert_eq!(d_1280.cap_h % FBO_QUANTIZE_STEP, 0);
        assert!(d_1280.estimated_vram_bytes() < 2_000_000);

        let d_4k = compute_fbo_dimensions([3840, 2160]);
        assert!(d_4k.cap_w <= MAX_CAPTURE_W && d_4k.cap_h <= MAX_CAPTURE_H);
        assert!(d_4k.blur_a_w <= MAX_CAPTURE_W / 2 && d_4k.blur_a_h <= MAX_CAPTURE_H / 2);
        // Strictly under 2.60 MiB (2,721,600 bytes) even at 4K HiDPI.
        assert!(d_4k.estimated_vram_bytes() <= 2_750_000);
    }

    #[test]
    fn fbo_quantization_prevents_per_pixel_reallocation_during_window_drag() {
        let a = compute_fbo_dimensions([1280, 820]);
        let b = compute_fbo_dimensions([1282, 822]);
        let c = compute_fbo_dimensions([1288, 826]);
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn shader_sources_contain_no_pre_330_layout_qualifiers() {
        for src in [
            FULLSCREEN_VERT_BODY,
            KAWASE_DOWN_FRAG_BODY,
            KAWASE_UP_FRAG_BODY,
            GLASS_FRAG_BODY,
        ] {
            assert!(
                !src.contains("layout("),
                "GLSL 150 shaders must not use layout(location=...) for macOS Core 3.2 compatibility"
            );
        }
    }

    #[test]
    fn clear_capsule_variant_is_more_transparent_and_refractive_than_regular_panel() {
        let clear = GlassSurfaceSpec::for_surface(
            GlassVariant::ClearCapsule,
            GlassPass::Middle,
            28.0,
            1.0,
            Color32::from_rgb(255, 85, 0),
            None,
            0.4,
        );
        let regular = GlassSurfaceSpec::for_surface(
            GlassVariant::RegularPanel,
            GlassPass::Middle,
            22.0,
            1.0,
            Color32::from_rgb(255, 85, 0),
            None,
            0.4,
        );
        assert!(clear.frost < regular.frost);
        assert!(clear.tint_strength < regular.tint_strength);
        assert!(clear.refraction_pts > regular.refraction_pts);
        assert!(clear.magnify > regular.magnify);
        assert!(clear.adaptive_dim >= 0.55 && regular.adaptive_dim >= 0.60);
    }

    #[test]
    fn dark_glass_keeps_micro_frost_and_gates_white_wash_to_light_mode_only() {
        assert!(GLASS_FRAG_BODY.contains("vec3 soft_sharp = sample_micro_soft(refract_uv"));
        assert!(GLASS_FRAG_BODY.contains("0.025 * is_light"));
        assert!(!GLASS_FRAG_BODY.contains("vec3(1.0), 0.025)"));
    }

    #[test]
    fn theme_glass_eligibility_excludes_non_glass_themes() {
        use crate::config::ThemePreset;
        assert!(theme_supports_glass(ThemePreset::LiquidGlass));
        assert!(theme_supports_glass(ThemePreset::ApplePearlLight));
        assert!(theme_supports_glass(ThemePreset::AppleMusicDark));
        assert!(theme_supports_glass(ThemePreset::MidnightBlue));
        assert!(theme_supports_glass(ThemePreset::RosePine));
        assert!(!theme_supports_glass(ThemePreset::DeezerDark));
        assert!(!theme_supports_glass(ThemePreset::OledBlack));
        assert!(!theme_supports_glass(ThemePreset::FlatMinimal));
        assert!(!theme_supports_glass(ThemePreset::NordDark));
    }

    #[test]
    fn capture_once_per_pass_prevents_duplicate_blits_and_resets_next_frame() {
        let mut engine = GlassEngine::default();
        // Frame 1: both Middle and Foreground passes initially need capture.
        assert!(engine.needs_capture(GlassPass::Middle, 1));
        assert!(engine.needs_capture(GlassPass::Foreground, 1));

        // Pre-shadow capture for Middle marks Middle captured; composite & 2nd Middle panel skip blit.
        engine.mark_captured(GlassPass::Middle, 1);
        assert!(!engine.needs_capture(GlassPass::Middle, 1));
        // Foreground remains independent and still captures once on frame 1.
        assert!(engine.needs_capture(GlassPass::Foreground, 1));
        engine.mark_captured(GlassPass::Foreground, 1);
        assert!(!engine.needs_capture(GlassPass::Foreground, 1));

        // Next frame resets capture eligibility for both passes independently.
        assert!(engine.needs_capture(GlassPass::Middle, 2));
        assert!(engine.needs_capture(GlassPass::Foreground, 2));
    }

    #[test]
    fn glass_capture_shape_rejects_empty_rect() {
        assert!(glass_capture_shape(Rect::NOTHING, GlassPass::Middle).is_none());
        assert!(glass_capture_shape(
            Rect::from_min_size(Pos2::ZERO, egui::Vec2::ZERO),
            GlassPass::Foreground
        )
        .is_none());
    }

    #[test]
    fn forget_gpu_resources_resets_frame_tracking_without_gl_context() {
        {
            let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
            guard.captured_middle_frame = 7;
            guard.captured_fg_frame = 9;
            guard.last_drawn_frame = 11;
        }
        forget_gpu_resources();
        let guard = engine().lock().unwrap_or_else(|e| e.into_inner());
        assert!(guard.programs.is_none());
        assert!(guard.fbos.is_none());
        assert_eq!(guard.captured_middle_frame, 0);
        assert_eq!(guard.captured_fg_frame, 0);
        assert_eq!(guard.last_drawn_frame, 0);
    }
}
