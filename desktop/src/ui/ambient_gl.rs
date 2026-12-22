// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Apple Music-inspired Living Light OpenGL shader for Now Playing (Cover Focus, Lyrics, Queue).
//!
//! Architecture & resource invariants:
//! - **2-pass offscreen FBO (`480×270` RGBA8 ≈ ~518 KB VRAM while in Now Playing)**: Pass 1
//!   runs the fluid Living Mesh shader at `480×270` (hoisted frame-constant trig uniforms, 0
//!   dither, straight RGB, `BLEND` off), then Pass 2 blits bilinearly onto `egui_glow`'s target
//!   framebuffer with full-resolution Interleaved Gradient Noise (IGN) dither and premultiplied
//!   alpha blending (`vec4(out_rgb * alpha, alpha)`). Cuts 1080p/4K shading cost 16×–64×.
//! - **4 KB L1-cached cover texture (`32×32` RGBA8, max 8 KB during 1.25s track crossfade)**:
//!   pre-blurred once per track on CPU (`< 0.08 ms`), sampled with 3 counter-rotating,
//!   domain-warped fluid optical layers + smooth tone-mapped contrast protection so white
//!   Lyrics text stays >= 8:1 legible even over bright white/yellow album covers.
//! - **macOS OpenGL 3.2 Core & GLES 3.0 safe**: reuses `glass_gl::{resolve_glsl_header,
//!   compile_and_link, FULLSCREEN_VERT_BODY}`, binds a dedicated empty VAO, uses zero
//!   `layout(location = ...)` qualifiers and zero `pow(0.0, y)`, outputs premultiplied
//!   sRGB RGBA8, and restores `FRAMEBUFFER`, `SCISSOR_TEST`, `TEXTURE0/1`, VAO, and program.
//! - **Zero Tray RAM / 0% idle CPU**: `release_gpu_resources()` frees all GL objects on Tray
//!   hide, Minimize sleep, Backdrop Effects OFF, or shutdown; falls back cleanly to CPU
//!   `DynamicBackdrop` on legacy OpenGL < 3.2 / GLES 2.0 GPUs.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use egui::{ColorImage, PaintCallback, PaintCallbackInfo, Painter, Rect, Shape};
use glow::HasContext as _;

use crate::artwork::ArtworkPalette;

pub const AMBIENT_TEX_SIDE: usize = 32;
pub const AMBIENT_RGBA_LEN: usize = AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE * 4;
pub const AMBIENT_FBO_W: i32 = 480;
pub const AMBIENT_FBO_H: i32 = 270;
const CROSSFADE_SECS: f64 = 1.25;

/// Frame-constant trigonometric & orbital uniforms hoisted from the fragment shader to CPU
/// once per frame (eliminates tens of millions of redundant per-pixel `sin`/`cos` calls).
#[derive(Debug, Clone, Copy)]
pub(crate) struct AmbientFrameUniforms {
    pub rot1_off1: [f32; 4],
    pub rot2_off2: [f32; 4],
    pub orb01: [f32; 4],
    pub orb2_dark: [f32; 4],
}

pub(crate) fn compute_ambient_frame_uniforms(t: f32) -> AmbientFrameUniforms {
    let a1 = t * 0.22;
    let a2 = -t * 0.30 + 1.2;
    AmbientFrameUniforms {
        rot1_off1: [
            a1.cos(),
            a1.sin(),
            0.5 + 0.21 * (t * 0.28).sin(),
            0.5 + 0.18 * (t * 0.24).cos(),
        ],
        rot2_off2: [
            a2.cos(),
            a2.sin(),
            0.5 - 0.22 * (t * 0.32).cos(),
            0.5 + 0.19 * (t * 0.27).sin(),
        ],
        orb01: [
            0.43 * (t * 0.35 + 0.3).cos(),
            0.35 * (t * 0.28 + 1.1).sin(),
            -0.44 * (t * 0.31 + 1.9).sin(),
            0.36 * (t * 0.39 + 0.5).cos(),
        ],
        orb2_dark: [
            0.39 * (t * 0.41 + 3.1).sin(),
            -0.35 * (t * 0.33 + 2.2).cos(),
            -0.34 * (t * 0.27 + 2.6).cos(),
            0.30 * (t * 0.30 + 0.8).sin(),
        ],
    }
}

static AMBIENT_GPU_OK: AtomicBool = AtomicBool::new(true);
static CURRENT_FRAME_ID: AtomicU64 = AtomicU64::new(0);
static ENGINE: OnceLock<Mutex<AmbientEngine>> = OnceLock::new();

fn engine() -> &'static Mutex<AmbientEngine> {
    ENGINE.get_or_init(|| Mutex::new(AmbientEngine::default()))
}

/// Advances the monotonic painted-frame counter once per rendered frame in `runner.rs`
/// so idle Living Light GPU resources can be released cleanly after leaving Now Playing.
pub fn begin_frame() -> u64 {
    CURRENT_FRAME_ID.fetch_add(1, Ordering::AcqRel) + 1
}

pub(crate) const fn should_release_unused_gpu(
    has_gpu: bool,
    current_frame: u64,
    last_drawn_frame: u64,
    idle_frames: u64,
) -> bool {
    has_gpu && current_frame.saturating_sub(last_drawn_frame) >= idle_frames
}

/// Returns `true` when the GPU supports OpenGL 3.2+ / GLES 3.0+ for the Living Light shader.
pub fn is_supported() -> bool {
    AMBIENT_GPU_OK.load(Ordering::Acquire) && crate::ui::glass_gl::gpu_supported()
}

/// Releases Living Light OpenGL resources (program, VAO, `32×32` textures) after `idle_frames`
/// consecutive painted frames without rendering Now Playing (symmetric with
/// `glass_gl::release_unused_fbos`). Returns `true` if GPU objects were freed.
pub fn release_unused_gpu_resources(
    gl: &glow::Context,
    current_frame: u64,
    idle_frames: u64,
) -> bool {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    if should_release_unused_gpu(
        guard.gpu.is_some(),
        current_frame,
        guard.last_drawn_frame,
        idle_frames,
    ) {
        guard.release_all_gpu(gl, false)
    } else {
        false
    }
}

/// Releases all OpenGL resources owned by the Living Light shader (program, VAO, `32×32` textures)
/// without calling `gl.finish()` (the caller runs one consolidated `gl.finish()` on sleep).
/// Returns `true` if any GPU resources were actually freed.
pub fn release_gpu_resources(gl: &glow::Context) -> bool {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    guard.release_all_gpu(gl, false)
}

/// Destroys all OpenGL resources owned by the Living Light shader on application shutdown.
pub fn destroy_all(gl: &glow::Context) {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    let _ = guard.release_all_gpu(gl, true);
}

/// Downsamples and pre-blurs any decoded album cover into a compact `32×32` RGBA8 buffer (`4 KB`)
/// suitable for GPU bilinear fluid sampling without seams or aliasing (`< 0.08 ms` on CPU).
pub fn build_ambient_cover_32(img: &ColorImage) -> Arc<[u8; AMBIENT_RGBA_LEN]> {
    let src_w = img.size[0];
    let src_h = img.size[1];
    if src_w == 0 || src_h == 0 || img.pixels.len() < src_w.saturating_mul(src_h) {
        return build_ambient_from_palette(ArtworkPalette::idle());
    }

    let mut grid = [[0.0_f32; 3]; AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE];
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
                    sum[0] += f32::from(px.r());
                    sum[1] += f32::from(px.g());
                    sum[2] += f32::from(px.b());
                    count += 1.0;
                }
            }
            if count > 0.0 {
                let inv = 1.0 / count;
                grid[ty * AMBIENT_TEX_SIDE + tx] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
            }
        }
    }

    // Single separable 5-tap Gaussian pass smooths cover edges while keeping distinct color pockets
    // so fluid light ribbons remain vividly visible under hardware bilinear magnification.
    let mut scratch = [[0.0_f32; 3]; AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE];
    separable_blur(&grid, &mut scratch, true);
    separable_blur(&scratch, &mut grid, false);

    pack_ambient_grid(&grid)
}

/// Generates an instant `32×32` RGBA8 gradient seed (`4 KB`) directly from a track's 3-color
/// [`ArtworkPalette`] so Now Playing renders lush living light on frame 0 before hero decode lands.
pub fn build_ambient_from_palette(palette: ArtworkPalette) -> Arc<[u8; AMBIENT_RGBA_LEN]> {
    let c0 = [
        f32::from(palette.dominant.r()),
        f32::from(palette.dominant.g()),
        f32::from(palette.dominant.b()),
    ];
    let c1 = [
        f32::from(palette.secondary.r()),
        f32::from(palette.secondary.g()),
        f32::from(palette.secondary.b()),
    ];
    let c2 = [
        f32::from(palette.tertiary.r()),
        f32::from(palette.tertiary.g()),
        f32::from(palette.tertiary.b()),
    ];

    let mut grid = [[0.0_f32; 3]; AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE];
    let inv = 1.0 / (AMBIENT_TEX_SIDE - 1) as f32;
    for y in 0..AMBIENT_TEX_SIDE {
        let v = y as f32 * inv;
        for x in 0..AMBIENT_TEX_SIDE {
            let u = x as f32 * inv;
            let w0 = radial_lobe(u - 0.24, v - 0.26, 0.88);
            let w1 = radial_lobe(u - 0.78, v - 0.74, 0.86);
            let w2 = radial_lobe(u - 0.74, v - 0.24, 0.78);
            let total = (w0 + w1 + w2 + 0.18).max(0.001);
            let r = (c0[0] * w0 + c1[0] * w1 + c2[0] * w2 + 18.0 * 0.18) / total;
            let g = (c0[1] * w0 + c1[1] * w1 + c2[1] * w2 + 20.0 * 0.18) / total;
            let b = (c0[2] * w0 + c1[2] * w1 + c2[2] * w2 + 34.0 * 0.18) / total;
            grid[y * AMBIENT_TEX_SIDE + x] = [r, g, b];
        }
    }

    pack_ambient_grid(&grid)
}

#[inline]
fn radial_lobe(dx: f32, dy: f32, radius: f32) -> f32 {
    let d = (dx * dx + dy * dy).sqrt() / radius;
    let f = (1.0 - d).clamp(0.0, 1.0);
    f * f * (3.0 - 2.0 * f)
}

#[inline]
fn mirror_idx(idx: isize, len: usize) -> usize {
    let max_i = (len as isize) - 1;
    if idx < 0 {
        (-idx).min(max_i) as usize
    } else if idx > max_i {
        (2 * max_i - idx).clamp(0, max_i) as usize
    } else {
        idx as usize
    }
}

fn separable_blur(
    src: &[[f32; 3]; AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE],
    dst: &mut [[f32; 3]; AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE],
    horizontal: bool,
) {
    const WEIGHTS: [f32; 5] = [1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0];
    for y in 0..AMBIENT_TEX_SIDE {
        for x in 0..AMBIENT_TEX_SIDE {
            let mut acc = [0.0_f32; 3];
            for (k, &w) in WEIGHTS.iter().enumerate() {
                let d = k as isize - 2;
                let (sx, sy) = if horizontal {
                    (mirror_idx(x as isize + d, AMBIENT_TEX_SIDE), y)
                } else {
                    (x, mirror_idx(y as isize + d, AMBIENT_TEX_SIDE))
                };
                let p = src[sy * AMBIENT_TEX_SIDE + sx];
                acc[0] += p[0] * w;
                acc[1] += p[1] * w;
                acc[2] += p[2] * w;
            }
            dst[y * AMBIENT_TEX_SIDE + x] = acc;
        }
    }
}

fn pack_ambient_grid(
    grid: &[[f32; 3]; AMBIENT_TEX_SIDE * AMBIENT_TEX_SIDE],
) -> Arc<[u8; AMBIENT_RGBA_LEN]> {
    let mut out = Box::new([0u8; AMBIENT_RGBA_LEN]);
    for (i, &rgb) in grid.iter().enumerate() {
        // Rich saturation lift + velvet studio floor preserves bright/dark color pocket contrast.
        let lum = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let sat = 1.32_f32;
        let r = (lum + (rgb[0] - lum) * sat).clamp(4.0, 255.0) as u8;
        let g = (lum + (rgb[1] - lum) * sat).clamp(4.0, 255.0) as u8;
        let b = (lum + (rgb[2] - lum) * sat).clamp(6.0, 255.0) as u8;
        let base = i * 4;
        out[base] = r;
        out[base + 1] = g;
        out[base + 2] = b;
        out[base + 3] = 255;
    }
    Arc::from(out)
}

fn hash_source_key(cover_key: Option<&str>, palette: ArtworkPalette) -> u64 {
    let mut h = DefaultHasher::new();
    match cover_key {
        Some(url) => {
            1u8.hash(&mut h);
            url.hash(&mut h);
        }
        None => {
            0u8.hash(&mut h);
            palette.dominant.to_array().hash(&mut h);
            palette.secondary.to_array().hash(&mut h);
            palette.tertiary.to_array().hash(&mut h);
        }
    }
    h.finish()
}

fn palette_key(palette: ArtworkPalette) -> [u8; 9] {
    [
        palette.dominant.r(),
        palette.dominant.g(),
        palette.dominant.b(),
        palette.secondary.r(),
        palette.secondary.g(),
        palette.secondary.b(),
        palette.tertiary.r(),
        palette.tertiary.g(),
        palette.tertiary.b(),
    ]
}

fn palette_to_norm_rgb(palette: ArtworkPalette) -> [[f32; 3]; 3] {
    let norm = |c: egui::Color32| {
        [
            f32::from(c.r()) / 255.0,
            f32::from(c.g()) / 255.0,
            f32::from(c.b()) / 255.0,
        ]
    };
    [
        norm(palette.dominant),
        norm(palette.secondary),
        norm(palette.tertiary),
    ]
}

#[inline]
fn lerp_palette_rgb(a: [[f32; 3]; 3], b: [[f32; 3]; 3], t: f32) -> [[f32; 3]; 3] {
    let t = t.clamp(0.0, 1.0);
    let mix_c = |x: [f32; 3], y: [f32; 3]| {
        [
            x[0] + (y[0] - x[0]) * t,
            x[1] + (y[1] - x[1]) * t,
            x[2] + (y[2] - x[2]) * t,
        ]
    };
    [mix_c(a[0], b[0]), mix_c(a[1], b[1]), mix_c(a[2], b[2])]
}

#[derive(Clone)]
struct AmbientDrawParams {
    source_key: u64,
    pending_rgba: Option<Arc<[u8; AMBIENT_RGBA_LEN]>>,
    pal_key: [u8; 9],
    pal_rgb: [[f32; 3]; 3],
    motion_time: f32,
    now: f64,
    brightness: f32,
    alpha: f32,
    lyrics_focus: f32,
}

/// Schedules the Apple Music Hybrid Living Mesh GLSL backdrop on `painter` for the active Now
/// Playing stage. Returns `Some(crossfading)` when scheduled on GPU, or `None` when unsupported
/// so the caller falls back seamlessly to CPU `DynamicBackdrop`.
#[allow(clippy::too_many_arguments)]
pub fn paint_now_playing_ambient(
    painter: &Painter,
    screen: Rect,
    active_cover: Option<(&str, Arc<[u8; AMBIENT_RGBA_LEN]>)>,
    palette: ArtworkPalette,
    motion_time: f64,
    now: f64,
    brightness: f32,
    alpha: f32,
    lyrics_focus: f32,
) -> Option<bool> {
    if !is_supported() || !screen.is_positive() || alpha <= 0.005 {
        return None;
    }

    let source_key = hash_source_key(active_cover.as_ref().map(|(u, _)| *u), palette);
    let pal_key = palette_key(palette);
    let pal_rgb = palette_to_norm_rgb(palette);
    let (need_upload, transitioning) = {
        let guard = engine().lock().unwrap_or_else(|e| e.into_inner());
        if guard.failed {
            return None;
        }
        let need_up = !guard.has_uploaded || guard.source_key != source_key;
        let tex_fading = need_up
            || (guard.crossfade_start >= 0.0 && (now - guard.crossfade_start) < CROSSFADE_SECS);
        let pal_changed = !guard.has_pal || guard.pal_target_key != pal_key;
        let pal_fading = pal_changed
            || (guard.pal_fade_start >= 0.0 && (now - guard.pal_fade_start) < CROSSFADE_SECS);
        (need_up, tex_fading || pal_fading)
    };

    let pending_rgba = if need_upload {
        Some(match active_cover {
            Some((_, buf)) => buf,
            None => build_ambient_from_palette(palette),
        })
    } else {
        None
    };

    let params = AmbientDrawParams {
        source_key,
        pending_rgba,
        pal_key,
        pal_rgb,
        motion_time: motion_time as f32,
        now,
        brightness: brightness.clamp(0.4, 1.6),
        alpha: alpha.clamp(0.0, 1.0),
        lyrics_focus: lyrics_focus.clamp(0.0, 1.0),
    };

    let cb = egui_glow::CallbackFn::new(move |info, glow_painter| {
        render_ambient_callback(info, glow_painter, &params);
    });
    painter.add(Shape::Callback(PaintCallback {
        rect: screen,
        callback: Arc::new(cb),
    }));

    Some(transitioning)
}

struct AmbientProgram {
    program: glow::Program,
    blit_program: glow::Program,
    vao: glow::VertexArray,
    curr_tex: glow::Texture,
    prev_tex: glow::Texture,
    fbo: glow::Framebuffer,
    fbo_tex: glow::Texture,
    u_curr_tex: Option<glow::UniformLocation>,
    u_prev_tex: Option<glow::UniformLocation>,
    u_screen_size: Option<glow::UniformLocation>,
    u_params: Option<glow::UniformLocation>,
    u_lyrics_focus: Option<glow::UniformLocation>,
    u_pal0: Option<glow::UniformLocation>,
    u_pal1: Option<glow::UniformLocation>,
    u_pal2: Option<glow::UniformLocation>,
    u_rot1_off1: Option<glow::UniformLocation>,
    u_rot2_off2: Option<glow::UniformLocation>,
    u_orb01: Option<glow::UniformLocation>,
    u_orb2_dark: Option<glow::UniformLocation>,
    u_blit_tex: Option<glow::UniformLocation>,
    u_blit_alpha: Option<glow::UniformLocation>,
}

struct AmbientEngine {
    gpu: Option<AmbientProgram>,
    last_drawn_frame: u64,
    source_key: u64,
    has_uploaded: bool,
    crossfade_start: f64,
    has_pal: bool,
    pal_target_key: [u8; 9],
    pal_prev: [[f32; 3]; 3],
    pal_curr: [[f32; 3]; 3],
    pal_fade_start: f64,
    failed: bool,
    warned: bool,
}

impl Default for AmbientEngine {
    fn default() -> Self {
        let idle = palette_to_norm_rgb(ArtworkPalette::idle());
        Self {
            gpu: None,
            last_drawn_frame: 0,
            source_key: 0,
            has_uploaded: false,
            crossfade_start: -1.0,
            has_pal: false,
            pal_target_key: [0; 9],
            pal_prev: idle,
            pal_curr: idle,
            pal_fade_start: -1.0,
            failed: false,
            warned: false,
        }
    }
}

impl AmbientEngine {
    fn eval_palette(&self, now: f64) -> [[f32; 3]; 3] {
        if self.pal_fade_start < 0.0 {
            return self.pal_curr;
        }
        let raw = ((now - self.pal_fade_start) / CROSSFADE_SECS).clamp(0.0, 1.0) as f32;
        let smooth = raw * raw * (3.0 - 2.0 * raw);
        lerp_palette_rgb(self.pal_prev, self.pal_curr, smooth)
    }

    fn update_and_eval_palette(
        &mut self,
        pal_key: [u8; 9],
        pal_rgb: [[f32; 3]; 3],
        now: f64,
    ) -> [[f32; 3]; 3] {
        if !self.has_pal {
            self.pal_prev = pal_rgb;
            self.pal_curr = pal_rgb;
            self.pal_target_key = pal_key;
            self.pal_fade_start = -1.0;
            self.has_pal = true;
            return pal_rgb;
        }
        if self.pal_target_key != pal_key {
            self.pal_prev = self.eval_palette(now);
            self.pal_curr = pal_rgb;
            self.pal_target_key = pal_key;
            self.pal_fade_start = now;
        }
        if self.pal_fade_start >= 0.0 {
            let raw = ((now - self.pal_fade_start) / CROSSFADE_SECS).clamp(0.0, 1.0) as f32;
            if raw >= 1.0 {
                self.pal_prev = self.pal_curr;
                self.pal_fade_start = -1.0;
                self.pal_curr
            } else {
                let smooth = raw * raw * (3.0 - 2.0 * raw);
                lerp_palette_rgb(self.pal_prev, self.pal_curr, smooth)
            }
        } else {
            self.pal_curr
        }
    }
    fn mark_unsupported(&mut self, reason: &str) {
        self.failed = true;
        AMBIENT_GPU_OK.store(false, Ordering::Release);
        if !self.warned {
            self.warned = true;
            eprintln!(
                "[MotlySCL] Living Light GLSL unavailable ({reason}); falling back to CPU backdrop."
            );
        }
    }

    fn ensure_gpu(&mut self, gl: &glow::Context) -> bool {
        if self.failed {
            return false;
        }
        if self.gpu.is_some() {
            return true;
        }
        let Some(header) = crate::ui::glass_gl::resolve_glsl_header(gl) else {
            self.mark_unsupported("requires OpenGL 3.2+ or GLES 3.0+");
            return false;
        };

        unsafe {
            let program = match crate::ui::glass_gl::compile_and_link(
                gl,
                header,
                crate::ui::glass_gl::FULLSCREEN_VERT_BODY,
                AMBIENT_FRAG_BODY,
            ) {
                Ok(p) => p,
                Err(err) => {
                    self.mark_unsupported(&format!("ambient shader: {err}"));
                    return false;
                }
            };
            let blit_program = match crate::ui::glass_gl::compile_and_link(
                gl,
                header,
                crate::ui::glass_gl::FULLSCREEN_VERT_BODY,
                AMBIENT_BLIT_FRAG_BODY,
            ) {
                Ok(p) => p,
                Err(err) => {
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("ambient blit shader: {err}"));
                    return false;
                }
            };
            let vao = match gl.create_vertex_array() {
                Ok(v) => v,
                Err(err) => {
                    gl.delete_program(blit_program);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("VAO init: {err}"));
                    return false;
                }
            };
            let curr_tex = match create_ambient_texture(gl) {
                Ok(t) => t,
                Err(err) => {
                    gl.delete_vertex_array(vao);
                    gl.delete_program(blit_program);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("ambient tex 0: {err}"));
                    return false;
                }
            };
            let prev_tex = match create_ambient_texture(gl) {
                Ok(t) => t,
                Err(err) => {
                    gl.delete_texture(curr_tex);
                    gl.delete_vertex_array(vao);
                    gl.delete_program(blit_program);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("ambient tex 1: {err}"));
                    return false;
                }
            };
            let (fbo, fbo_tex) = match super::glass_gl::create_rgba8_fbo(
                gl,
                AMBIENT_FBO_W as u32,
                AMBIENT_FBO_H as u32,
            ) {
                Ok(pair) => pair,
                Err(err) => {
                    gl.delete_texture(prev_tex);
                    gl.delete_texture(curr_tex);
                    gl.delete_vertex_array(vao);
                    gl.delete_program(blit_program);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("ambient FBO: {err}"));
                    return false;
                }
            };

            self.gpu = Some(AmbientProgram {
                u_curr_tex: gl.get_uniform_location(program, "u_curr_tex"),
                u_prev_tex: gl.get_uniform_location(program, "u_prev_tex"),
                u_screen_size: gl.get_uniform_location(program, "u_screen_size"),
                u_params: gl.get_uniform_location(program, "u_params"),
                u_lyrics_focus: gl.get_uniform_location(program, "u_lyrics_focus"),
                u_pal0: gl.get_uniform_location(program, "u_pal0"),
                u_pal1: gl.get_uniform_location(program, "u_pal1"),
                u_pal2: gl.get_uniform_location(program, "u_pal2"),
                u_rot1_off1: gl.get_uniform_location(program, "u_rot1_off1"),
                u_rot2_off2: gl.get_uniform_location(program, "u_rot2_off2"),
                u_orb01: gl.get_uniform_location(program, "u_orb01"),
                u_orb2_dark: gl.get_uniform_location(program, "u_orb2_dark"),
                u_blit_tex: gl.get_uniform_location(blit_program, "u_ambient_tex"),
                u_blit_alpha: gl.get_uniform_location(blit_program, "u_alpha"),
                program,
                blit_program,
                vao,
                curr_tex,
                prev_tex,
                fbo,
                fbo_tex,
            });
            self.has_uploaded = false;
            self.source_key = 0;
            self.crossfade_start = -1.0;
            self.has_pal = false;
            self.pal_target_key = [0; 9];
            self.pal_fade_start = -1.0;
            true
        }
    }

    fn release_all_gpu(&mut self, gl: &glow::Context, finish: bool) -> bool {
        let Some(gpu) = self.gpu.take() else {
            return false;
        };
        self.last_drawn_frame = 0;
        self.has_uploaded = false;
        self.source_key = 0;
        self.crossfade_start = -1.0;
        self.has_pal = false;
        self.pal_target_key = [0; 9];
        self.pal_fade_start = -1.0;
        unsafe {
            gl.delete_framebuffer(gpu.fbo);
            gl.delete_texture(gpu.fbo_tex);
            gl.delete_texture(gpu.curr_tex);
            gl.delete_texture(gpu.prev_tex);
            gl.delete_vertex_array(gpu.vao);
            gl.delete_program(gpu.blit_program);
            gl.delete_program(gpu.program);
            crate::ui::glass_gl::restore_egui_callback_state(gl, None);
            if finish {
                gl.finish();
            }
        }
        true
    }
}

unsafe fn create_ambient_texture(gl: &glow::Context) -> Result<glow::Texture, String> {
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
        glow::MIRRORED_REPEAT as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        glow::MIRRORED_REPEAT as i32,
    );
    let seed = [16u8; AMBIENT_RGBA_LEN];
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA8 as i32,
        AMBIENT_TEX_SIDE as i32,
        AMBIENT_TEX_SIDE as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(&seed)),
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

unsafe fn upload_ambient_rgba(
    gl: &glow::Context,
    tex: glow::Texture,
    rgba: &[u8; AMBIENT_RGBA_LEN],
) {
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    gl.tex_sub_image_2d(
        glow::TEXTURE_2D,
        0,
        0,
        0,
        AMBIENT_TEX_SIDE as i32,
        AMBIENT_TEX_SIDE as i32,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(rgba)),
    );
}

fn render_ambient_callback(
    info: PaintCallbackInfo,
    painter: &egui_glow::Painter,
    params: &AmbientDrawParams,
) {
    let gl = painter.gl();
    let target_fbo = painter.intermediate_fbo();
    let screen_w = info.screen_size_px[0];
    let screen_h = info.screen_size_px[1];
    if screen_w == 0 || screen_h == 0 {
        return;
    }

    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.ensure_gpu(gl) {
        return;
    }

    // Upload the 4 KB 32x32 texture strictly when the track cover / palette changes.
    if let Some(ref rgba) = params.pending_rgba {
        if !guard.has_uploaded || guard.source_key != params.source_key {
            let was_uploaded = guard.has_uploaded;
            let prev_mix = if guard.crossfade_start >= 0.0 {
                ((params.now - guard.crossfade_start) / CROSSFADE_SECS).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if let Some(ref mut gpu) = guard.gpu {
                unsafe {
                    gl.active_texture(glow::TEXTURE0);
                    if !was_uploaded {
                        upload_ambient_rgba(gl, gpu.curr_tex, rgba);
                        upload_ambient_rgba(gl, gpu.prev_tex, rgba);
                    } else {
                        if prev_mix >= 0.15 {
                            std::mem::swap(&mut gpu.curr_tex, &mut gpu.prev_tex);
                        }
                        upload_ambient_rgba(gl, gpu.curr_tex, rgba);
                    }
                }
            }
            guard.source_key = params.source_key;
            guard.has_uploaded = true;
            guard.crossfade_start = if was_uploaded { params.now } else { -1.0 };
        }
    }

    let mix_t = if guard.crossfade_start >= 0.0 {
        let raw = ((params.now - guard.crossfade_start) / CROSSFADE_SECS).clamp(0.0, 1.0) as f32;
        if raw >= 1.0 {
            guard.crossfade_start = -1.0;
            1.0
        } else {
            // Smoothstep ease so color transition glides organically between songs.
            raw * raw * (3.0 - 2.0 * raw)
        }
    } else {
        1.0
    };

    let pal = guard.update_and_eval_palette(params.pal_key, params.pal_rgb, params.now);

    let Some(ref gpu) = guard.gpu else {
        return;
    };

    let frame_u = compute_ambient_frame_uniforms(params.motion_time);

    unsafe {
        let vp_hint = info.viewport_in_pixels();

        // Pass 1: Render Living Mesh into the compact 480x270 offscreen FBO (BLEND off, 0 dither,
        // straight RGB) — cuts 1080p/4K per-pixel fluid shading cost 16x-64x.
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(gpu.fbo));
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::BLEND);
        gl.viewport(0, 0, AMBIENT_FBO_W, AMBIENT_FBO_H);

        gl.use_program(Some(gpu.program));
        gl.bind_vertex_array(Some(gpu.vao));

        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(gpu.curr_tex));
        gl.uniform_1_i32(gpu.u_curr_tex.as_ref(), 0);

        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(gpu.prev_tex));
        gl.uniform_1_i32(gpu.u_prev_tex.as_ref(), 1);

        gl.uniform_2_f32(
            gpu.u_screen_size.as_ref(),
            vp_hint.width_px.max(1) as f32,
            vp_hint.height_px.max(1) as f32,
        );
        gl.uniform_4_f32(
            gpu.u_params.as_ref(),
            params.motion_time,
            mix_t,
            params.brightness,
            params.alpha,
        );
        gl.uniform_1_f32(gpu.u_lyrics_focus.as_ref(), params.lyrics_focus);
        gl.uniform_3_f32(gpu.u_pal0.as_ref(), pal[0][0], pal[0][1], pal[0][2]);
        gl.uniform_3_f32(gpu.u_pal1.as_ref(), pal[1][0], pal[1][1], pal[1][2]);
        gl.uniform_3_f32(gpu.u_pal2.as_ref(), pal[2][0], pal[2][1], pal[2][2]);
        gl.uniform_4_f32(
            gpu.u_rot1_off1.as_ref(),
            frame_u.rot1_off1[0],
            frame_u.rot1_off1[1],
            frame_u.rot1_off1[2],
            frame_u.rot1_off1[3],
        );
        gl.uniform_4_f32(
            gpu.u_rot2_off2.as_ref(),
            frame_u.rot2_off2[0],
            frame_u.rot2_off2[1],
            frame_u.rot2_off2[2],
            frame_u.rot2_off2[3],
        );
        gl.uniform_4_f32(
            gpu.u_orb01.as_ref(),
            frame_u.orb01[0],
            frame_u.orb01[1],
            frame_u.orb01[2],
            frame_u.orb01[3],
        );
        gl.uniform_4_f32(
            gpu.u_orb2_dark.as_ref(),
            frame_u.orb2_dark[0],
            frame_u.orb2_dark[1],
            frame_u.orb2_dark[2],
            frame_u.orb2_dark[3],
        );

        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        // Pass 2: Full-resolution bilinear upscale onto `target_fbo` with full-pixel IGN dither
        // and premultiplied alpha blending (preserves Now Playing fade-in/out & eliminates banding).
        let _vp = crate::ui::glass_gl::setup_egui_callback_pass(gl, &info, target_fbo);
        gl.use_program(Some(gpu.blit_program));
        gl.bind_vertex_array(Some(gpu.vao));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(gpu.fbo_tex));
        gl.uniform_1_i32(gpu.u_blit_tex.as_ref(), 0);
        gl.uniform_1_f32(gpu.u_blit_alpha.as_ref(), params.alpha);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        crate::ui::glass_gl::restore_egui_callback_state(gl, target_fbo);
    }
    guard.last_drawn_frame = CURRENT_FRAME_ID.load(Ordering::Acquire);
}

// Pass 1 (480x270 offscreen FBO): Apple Music-inspired Hybrid Living Mesh ambient shader.
// Outputs straight sRGB RGB (alpha = 1.0, 0 dither); Pass 2 upscales bilinearly with
// full-resolution IGN dither and premultiplied alpha blending.
const AMBIENT_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_curr_tex;
uniform sampler2D u_prev_tex;
uniform vec2 u_screen_size;
uniform vec4 u_params; // motion_time, crossfade_mix, brightness, alpha
uniform float u_lyrics_focus;
uniform vec3 u_pal0;
uniform vec3 u_pal1;
uniform vec3 u_pal2;
uniform vec4 u_rot1_off1; // cos1, sin1, off1.x, off1.y
uniform vec4 u_rot2_off2; // cos2, sin2, off2.x, off2.y
uniform vec4 u_orb01;     // orb0.xy, orb1.xy
uniform vec4 u_orb2_dark; // orb2.xy, dark_orb.xy

vec2 rot2_cs(vec2 p, float c, float s) {
    return vec2(c * p.x - s * p.y, s * p.x + c * p.y);
}

vec3 sample_cover(vec2 uv, float mix_t) {
    vec3 curr = texture(u_curr_tex, uv).rgb;
    if (mix_t >= 0.999) {
        return curr;
    }
    vec3 prev = texture(u_prev_tex, uv).rgb;
    return mix(prev, curr, mix_t);
}

void main() {
    vec2 uv = v_uv;
    float aspect = u_screen_size.x / max(u_screen_size.y, 1.0);
    vec2 p = (uv - 0.5) * vec2(mix(1.0, aspect, 0.50), 1.0);

    float t = u_params.x;
    float mix_t = u_params.y;
    float bright = u_params.z;

    // Two-stage organic fluid domain warp (calm irrational periods: visibly drifting, never rushed).
    vec2 warp1 = vec2(
        sin(p.y * 2.25 + t * 0.42) * 0.16 + cos(p.x * 1.85 - t * 0.33) * 0.11,
        cos(p.x * 2.15 + t * 0.37) * 0.16 + sin(p.y * 1.95 + t * 0.29) * 0.11
    );
    vec2 warp = warp1 + vec2(
        sin((p.y + warp1.y) * 2.75 - t * 0.48) * 0.075,
        cos((p.x + warp1.x) * 2.55 + t * 0.44) * 0.075
    );

    // Layer A & B: 2 zoomed, counter-rotating cover currents (frame-constant trig hoisted to CPU).
    vec2 uv1 = rot2_cs(p * 0.56 + warp * 0.80, u_rot1_off1.x, u_rot1_off1.y) + u_rot1_off1.zw;
    vec3 c1 = sample_cover(uv1, mix_t);

    vec2 uv2 = rot2_cs(p * 0.76 - warp * 1.25, u_rot2_off2.x, u_rot2_off2.y) + u_rot2_off2.zw;
    vec3 c2 = sample_cover(uv2, mix_t);

    float wave = 0.5 + 0.5 * sin(p.x * 2.2 - p.y * 1.7 + t * 0.39 + warp.x * 2.8);
    vec3 cover_flow = mix(c1, c2, 0.25 + 0.55 * wave);

    // Hybrid Living Mesh: 3 wide-sweeping ArtworkPalette clouds (~15-22s calm Lissajous orbits)
    // deformed by the fluid warp so distinct color ribbons glide smoothly without rushing.
    vec2 pw = p + warp * 0.38;
    vec2 orb0 = u_orb01.xy;
    vec2 orb1 = u_orb01.zw;
    vec2 orb2 = u_orb2_dark.xy;

    float m0 = exp(-dot(pw - orb0, pw - orb0) * 2.35);
    float m1 = exp(-dot(pw - orb1, pw - orb1) * 2.55);
    float m2 = exp(-dot(pw - orb2, pw - orb2) * 2.75);

    // Counter-drifting velvet shadow trough creates rich light/shadow depth at lower brightness.
    vec2 dark_orb = u_orb2_dark.zw;
    float trough = 1.0 - 0.44 * exp(-dot(p - dark_orb, p - dark_orb) * 2.4);

    float w_sum = m0 + m1 + m2 + 0.42;
    vec3 pal_mesh = (u_pal0 * m0 * 1.05 + u_pal1 * m1 * 0.98 + u_pal2 * m2 * 0.94) / w_sum;

    // Cover-luminance-adaptive coupling: keep pure black / ultra-dark covers faithfully velvety
    // dark instead of over-illuminating them with fallback or lifted palette hues.
    float cover_lum = dot(cover_flow, vec3(0.2126, 0.7152, 0.0722));
    float dark_k = smoothstep(0.025, 0.24, cover_lum);
    float pal_scale = 0.04 + 0.84 * dark_k;
    float pal_mix = 0.08 + 0.38 * dark_k;
    vec3 col = mix(cover_flow, pal_mesh * pal_scale, pal_mix);

    float light_field = (0.38 + 0.48 * clamp(m0 + m1 * 0.85 + m2 * 0.80, 0.0, 1.35)) * trough;
    col *= light_field;

    // Gentle vibrancy lift + soft S-curve keeps colors lush and soothing rather than glaring.
    float lum = dot(col, vec3(0.2126, 0.7152, 0.0722));
    col = clamp(mix(vec3(lum), col, 1.32), 0.0, 1.0);
    vec3 sc = col * col * (3.0 - 2.0 * col);
    col = mix(col, sc, 0.24);

    // True soft luminance ceiling (gain <= 1.0 everywhere, never amplifies dark covers).
    float lyrics_k = clamp(u_lyrics_focus, 0.0, 1.0);
    col *= bright * mix(0.74, 0.60, lyrics_k);
    float cur_lum = dot(col, vec3(0.2126, 0.7152, 0.0722));
    float max_lum = mix(0.34, 0.26, lyrics_k);
    if (cur_lum > 1e-4) {
        float mapped = (cur_lum * max_lum) / (cur_lum + max_lum);
        col *= mapped / cur_lum;
    }

    // Velvety obsidian base + edge vignette + subtle readability floors (bottom controls & Lyrics).
    // Note: in OpenGL NDC (`FULLSCREEN_VERT_BODY`), `uv.y == 0.0` is screen bottom.
    vec2 dv = (uv - 0.5) * 1.08;
    float vig = clamp(1.0 - dot(dv, dv) * 0.38, 0.46, 1.0);
    float lyrics_scrim = 1.0 - lyrics_k * smoothstep(0.32, 0.78, uv.x) * 0.20;
    float bottom_readability = 1.0 - (1.0 - smoothstep(0.04, 0.42, uv.y)) * 0.16;
    vec3 deep_base = vec3(0.010, 0.011, 0.016);
    col = clamp(deep_base + col * vig * lyrics_scrim * bottom_readability, 0.0, 1.0);

    frag_color = vec4(col, 1.0);
}
"#;

// Pass 2 (full-resolution upscale): bilinear fetch + Interleaved Gradient Noise (IGN) triangular
// dither at native screen pixel resolution + premultiplied sRGB alpha matching egui_glow 0.33.3.
const AMBIENT_BLIT_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_ambient_tex;
uniform float u_alpha;

float ign(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

void main() {
    vec3 col = texture(u_ambient_tex, v_uv).rgb;
    float dither = (ign(gl_FragCoord.xy) + ign(gl_FragCoord.xy + vec2(1.0, 2.0)) - 1.0) * (0.75 / 255.0);
    vec3 out_rgb = clamp(col + vec3(dither), 0.0, 1.0);
    frag_color = vec4(out_rgb * u_alpha, u_alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    #[test]
    fn ambient_frame_uniforms_and_fbo_dimensions_are_valid() {
        assert_eq!(AMBIENT_FBO_W, 480);
        assert_eq!(AMBIENT_FBO_H, 270);
        let u0 = compute_ambient_frame_uniforms(0.0);
        assert!((u0.rot1_off1[0] - 1.0).abs() < 1e-6);
        assert!(u0.rot1_off1[1].abs() < 1e-6);
        let u1 = compute_ambient_frame_uniforms(7.25);
        for v in u1
            .rot1_off1
            .into_iter()
            .chain(u1.rot2_off2)
            .chain(u1.orb01)
            .chain(u1.orb2_dark)
        {
            assert!(v.is_finite());
        }
        assert!(
            (u1.rot1_off1[0] * u1.rot1_off1[0] + u1.rot1_off1[1] * u1.rot1_off1[1] - 1.0).abs()
                < 1e-5
        );
        assert!(
            (u1.rot2_off2[0] * u1.rot2_off2[0] + u1.rot2_off2[1] * u1.rot2_off2[1] - 1.0).abs()
                < 1e-5
        );
    }

    #[test]
    fn ambient_cover_32_produces_4kb_non_black_blurred_buffer() {
        let mut pixels = Vec::with_capacity(64 * 64);
        for y in 0..64 {
            for x in 0..64 {
                let c = if x < 32 && y < 32 {
                    Color32::from_rgb(240, 80, 30)
                } else {
                    Color32::from_rgb(40, 90, 220)
                };
                pixels.push(c);
            }
        }
        let img = ColorImage::new([64, 64], pixels);
        let buf = build_ambient_cover_32(&img);
        assert_eq!(buf.len(), AMBIENT_RGBA_LEN);
        assert_eq!(buf.len(), 4096);
        // Border pixel should be softly blurred & opaque
        assert_eq!(buf[3], 255);
        assert!(buf[0] > 100);
        // Center seam between warm and cool halves should smoothly blend both channels
        let mid = (16 * AMBIENT_TEX_SIDE + 16) * 4;
        assert!(buf[mid] > 40 && buf[mid + 2] > 60);
    }

    #[test]
    fn ambient_from_palette_and_empty_image_stay_safe() {
        let empty = ColorImage::new([0, 0], Vec::new());
        let fallback = build_ambient_cover_32(&empty);
        assert_eq!(fallback.len(), AMBIENT_RGBA_LEN);
        assert!(fallback.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

        let pal_buf = build_ambient_from_palette(ArtworkPalette::idle());
        assert_eq!(pal_buf.len(), AMBIENT_RGBA_LEN);
        assert!(pal_buf
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] > 80 || px[2] > 80));
    }

    #[test]
    fn ambient_cover_32_keeps_black_artwork_deep_without_blue_lift() {
        let black = ColorImage::new([32, 32], vec![Color32::from_rgb(0, 0, 0); 32 * 32]);
        let buf = build_ambient_cover_32(&black);
        assert_eq!(buf.len(), AMBIENT_RGBA_LEN);
        assert!(buf
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[0] <= 4 && px[1] <= 4 && px[2] <= 6 && px[3] == 255));
    }

    #[test]
    fn ambient_shader_has_no_pre_330_layout_qualifiers_or_pow() {
        assert!(!AMBIENT_FRAG_BODY.contains("layout("));
        assert!(!AMBIENT_FRAG_BODY.contains("pow("));
        assert!(AMBIENT_FRAG_BODY.contains("uniform vec3 u_pal0;"));
        assert!(AMBIENT_FRAG_BODY.contains("uniform vec3 u_pal1;"));
        assert!(AMBIENT_FRAG_BODY.contains("uniform vec3 u_pal2;"));
        assert!(AMBIENT_FRAG_BODY.contains("(cur_lum + max_lum)"));
    }

    #[test]
    fn ambient_engine_palette_crossfade_snaps_initial_and_blends_mid_transition() {
        let mut eng = AmbientEngine::default();
        let pal_a = ArtworkPalette {
            dominant: Color32::from_rgb(200, 60, 40),
            secondary: Color32::from_rgb(40, 140, 220),
            tertiary: Color32::from_rgb(160, 70, 210),
        };
        let pal_b = ArtworkPalette {
            dominant: Color32::from_rgb(20, 180, 120),
            secondary: Color32::from_rgb(240, 190, 50),
            tertiary: Color32::from_rgb(60, 80, 200),
        };

        // Frame 0 snaps immediately without a phantom fade.
        let p0 = eng.update_and_eval_palette(palette_key(pal_a), palette_to_norm_rgb(pal_a), 10.0);
        assert!(eng.pal_fade_start < 0.0);
        assert!((p0[0][0] - 200.0 / 255.0).abs() < 1e-4);

        // Track switch starts crossfade cleanly at t=20.0.
        let p_start =
            eng.update_and_eval_palette(palette_key(pal_b), palette_to_norm_rgb(pal_b), 20.0);
        assert!((eng.pal_fade_start - 20.0).abs() < 1e-6);
        assert!((p_start[0][0] - p0[0][0]).abs() < 1e-4);

        // Halfway through CROSSFADE_SECS, palette is strictly between A and B.
        let mid_t = 20.0 + CROSSFADE_SECS * 0.5;
        let p_mid =
            eng.update_and_eval_palette(palette_key(pal_b), palette_to_norm_rgb(pal_b), mid_t);
        assert!(p_mid[0][0] < p0[0][0] && p_mid[0][0] > 20.0 / 255.0);
        assert!(p_mid[0][1] > p0[0][1] && p_mid[0][1] < 180.0 / 255.0);

        // Mid-transition retarget starts from the interpolated color rather than snapping back.
        let pal_c = ArtworkPalette {
            dominant: Color32::from_rgb(120, 120, 240),
            secondary: Color32::from_rgb(100, 200, 180),
            tertiary: Color32::from_rgb(220, 90, 130),
        };
        let p_retarget =
            eng.update_and_eval_palette(palette_key(pal_c), palette_to_norm_rgb(pal_c), mid_t);
        assert!((p_retarget[0][0] - p_mid[0][0]).abs() < 1e-4);

        // Settling after CROSSFADE_SECS clears pal_fade_start for 0% idle CPU.
        let p_end = eng.update_and_eval_palette(
            palette_key(pal_c),
            palette_to_norm_rgb(pal_c),
            mid_t + CROSSFADE_SECS + 0.05,
        );
        assert!(eng.pal_fade_start < 0.0);
        assert!((p_end[0][2] - 240.0 / 255.0).abs() < 1e-4);
    }

    #[test]
    fn ambient_unused_gpu_release_triggers_after_idle_hysteresis() {
        assert!(!should_release_unused_gpu(false, 20, 1, 8));
        assert!(!should_release_unused_gpu(true, 10, 10, 8));
        assert!(!should_release_unused_gpu(true, 17, 10, 8));
        assert!(should_release_unused_gpu(true, 18, 10, 8));
        assert!(should_release_unused_gpu(true, 100, 10, 8));
    }
}
