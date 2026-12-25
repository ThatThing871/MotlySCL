// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! 1-pass Vertex-Grid `64×64` Kawarp & Studio Mesh OpenGL backdrop renderer (0 offscreen FBOs).
//!
//! Architecture & resource invariants:
//! - **Zero offscreen FBOs (~-446 KB VRAM vs prior 480×270 2-pass FBO)**: computes 2 octaves
//!   of 2D Simplex Noise only on a static `64×64` vertex grid (`4,225` vertices, `48 KB` static
//!   `u16` IBO, `0` VBO via `gl_VertexID`), then shades in 1 single pass directly onto
//!   `egui_glow`'s target framebuffer with full-resolution IGN triangular dither and
//!   premultiplied sRGB alpha (`vec4(out_rgb * alpha, alpha)`).
//! - **Linear-Light `64×64` cover textures (`16 KB` × 2 = `32 KB` VRAM)** pre-blurred once per
//!   track on CPU (`artwork::ambient_color`), keeping greyscale covers strictly neutral and
//!   grading `prev`/`curr` with independent `p90` readability dimming (`dim_prev` / `dim_curr`)
//!   before mixing so bright-to-dark track crossfades never flash.
//! - **Library 0 Hz static / Now Playing fluid**: setting `intensity == 0.0` skips all vertex
//!   noise math cleanly; motion runs strictly while playing in Now Playing.
//! - **macOS OpenGL 3.2 Core & GLES 3.0 safe**: zero `layout(location = ...)` qualifiers, zero
//!   `pow(...)` calls, dedicated empty VAO owning the static IBO, full GL state restoration via
//!   `glass_gl::restore_egui_callback_state`.
//! - **Zero Tray RAM / 0 GL leaks**: `release_gpu_resources()`, `release_unused_gpu_resources()`,
//!   and `destroy_all()` delete `ibo`, `vao`, `curr_tex`, `prev_tex`, and `program` cleanly.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use egui::{PaintCallback, PaintCallbackInfo, Painter, Rect, Shape};
use glow::HasContext as _;

use crate::artwork::{
    build_studio_mesh_64, compute_readable_dim, AmbientCover64, ArtworkPalette, AMBIENT_RGBA_LEN,
    AMBIENT_TEX_SIDE,
};

const GRID: u32 = 64;
const GRID_INDEX_COUNT: i32 = (GRID * GRID * 6) as i32;
const CROSSFADE_SECS: f64 = 1.25;
const _: () = assert!((GRID + 1) * (GRID + 1) - 1 <= u16::MAX as u32);

static AMBIENT_GPU_OK: AtomicBool = AtomicBool::new(true);
static CURRENT_FRAME_ID: AtomicU64 = AtomicU64::new(0);
static ENGINE: OnceLock<Mutex<AmbientEngine>> = OnceLock::new();

fn engine() -> &'static Mutex<AmbientEngine> {
    ENGINE.get_or_init(|| Mutex::new(AmbientEngine::default()))
}

/// Advances the monotonic painted-frame counter once per rendered frame in `runner.rs`
/// so idle ambient GPU resources can be released cleanly on SolidDark / OLED modes.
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

/// Returns `true` when the GPU supports OpenGL 3.2+ / GLES 3.0+ for the 1-pass Kawarp shader.
pub fn is_supported() -> bool {
    AMBIENT_GPU_OK.load(Ordering::Acquire) && crate::ui::glass_gl::gpu_supported()
}

/// Releases ambient OpenGL resources (program, VAO, static IBO, `64×64` textures) after
/// `idle_frames` consecutive painted frames without drawing an ambient backdrop.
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

/// Releases all OpenGL resources owned by the ambient backdrop without calling `gl.finish()`
/// (the caller runs one consolidated `gl.finish()` on Tray/Minimize sleep).
pub fn release_gpu_resources(gl: &glow::Context) -> bool {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    guard.release_all_gpu(gl, false)
}

/// Destroys all OpenGL resources owned by the ambient backdrop on application shutdown.
pub fn destroy_all(gl: &glow::Context) {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    let _ = guard.release_all_gpu(gl, true);
}

/// Drops cached Rust-side GL object handles without issuing OpenGL delete calls.
/// Used only when tearing down a `GlContext` that could not be made current so a newly
/// created replacement context never binds stale handles from the destroyed context.
pub fn forget_gpu_resources() {
    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    guard.gpu = None;
    guard.last_drawn_frame = 0;
    guard.has_uploaded = false;
    guard.source_key = 0;
    guard.crossfade_start = -1.0;
}

/// Per-frame visual configuration for [`paint_ambient_backdrop`].
#[derive(Clone)]
pub struct AmbientBackdropParams<'a> {
    pub active_cover: Option<(&'a str, Arc<AmbientCover64>)>,
    pub palette: ArtworkPalette,
    /// When `true` (`BackdropStyle::AmbientGlow`), renders the Hue-Bucket 4-anchor Studio Mesh
    /// instead of raw blurred album cover pixels.
    pub use_studio_mesh: bool,
    pub motion_time: f64,
    pub now: f64,
    /// Vertex Simplex Warp amplitude (`0.0` on Library / StaticCover skips all noise math).
    pub intensity: f32,
    /// Base brightness multiplier before `p90` readability protection.
    pub base_dim: f32,
    /// Maximum perceptual 90th-percentile lightness allowed after dimming (`0.26..=0.46`).
    pub target_light: f32,
    /// User brightness slider (`0.4..=1.6`), also scales Apple Pearl Light tint strength.
    pub user_brightness: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub scale: f32,
    pub alpha: f32,
    /// `0.0` dark cinema; `1.0` luminous Apple Pearl Light watercolor wash.
    pub light_blend: f32,
    pub lyrics_focus: f32,
}

fn hash_source_key(
    cover_key: Option<&str>,
    palette: ArtworkPalette,
    use_studio_mesh: bool,
) -> u64 {
    let mut h = DefaultHasher::new();
    use_studio_mesh.hash(&mut h);
    if !use_studio_mesh {
        if let Some(url) = cover_key {
            1u8.hash(&mut h);
            url.hash(&mut h);
            return h.finish();
        }
    }
    0u8.hash(&mut h);
    palette.dominant.to_array().hash(&mut h);
    palette.secondary.to_array().hash(&mut h);
    palette.tertiary.to_array().hash(&mut h);
    palette.is_neutral.hash(&mut h);
    h.finish()
}

#[derive(Clone)]
struct DrawCmd {
    source_key: u64,
    pending_cover: Option<Arc<AmbientCover64>>,
    motion_time: f32,
    now: f64,
    intensity: f32,
    base_dim: f32,
    target_light: f32,
    user_brightness: f32,
    saturation: f32,
    contrast: f32,
    scale: f32,
    alpha: f32,
    light_blend: f32,
    lyrics_focus: f32,
}

/// Schedules the 1-pass Vertex-Grid `64×64` Kawarp / Studio Mesh GLSL backdrop on `painter`.
/// Returns `Some(crossfading)` when scheduled on GPU, or `None` when unsupported so the caller
/// falls back seamlessly to CPU `DynamicBackdrop`.
pub fn paint_ambient_backdrop(
    painter: &Painter,
    screen: Rect,
    params: AmbientBackdropParams<'_>,
) -> Option<bool> {
    if !is_supported() || !screen.is_positive() || params.alpha <= 0.005 {
        return None;
    }

    let cover_key = params.active_cover.as_ref().map(|(u, _)| *u);
    let source_key = hash_source_key(cover_key, params.palette, params.use_studio_mesh);

    let (need_upload, transitioning) = {
        let guard = engine().lock().unwrap_or_else(|e| e.into_inner());
        if guard.failed {
            return None;
        }
        let need_up = !guard.has_uploaded || guard.source_key != source_key;
        let fading = need_up
            || (guard.crossfade_start >= 0.0 && (params.now - guard.crossfade_start) < CROSSFADE_SECS);
        (need_up, fading)
    };

    let pending_cover = if need_upload {
        Some(if params.use_studio_mesh {
            Arc::new(build_studio_mesh_64(params.palette))
        } else {
            match params.active_cover {
                Some((_, cov)) => cov,
                None => Arc::new(build_studio_mesh_64(params.palette)),
            }
        })
    } else {
        None
    };

    let cmd = DrawCmd {
        source_key,
        pending_cover,
        motion_time: params.motion_time as f32,
        now: params.now,
        intensity: params.intensity.clamp(0.0, 0.55),
        base_dim: params.base_dim.clamp(0.05, 1.40),
        target_light: params.target_light.clamp(0.14, 0.70),
        user_brightness: params.user_brightness.clamp(0.4, 1.6),
        saturation: params.saturation.clamp(0.6, 1.8),
        contrast: params.contrast.clamp(1.0, 1.35),
        scale: params.scale.clamp(1.0, 1.6),
        alpha: params.alpha.clamp(0.0, 1.0),
        light_blend: params.light_blend.clamp(0.0, 1.0),
        lyrics_focus: params.lyrics_focus.clamp(0.0, 1.0),
    };

    let cb = egui_glow::CallbackFn::new(move |info, glow_painter| {
        render_ambient_callback(info, glow_painter, &cmd);
    });
    painter.add(Shape::Callback(PaintCallback {
        rect: screen,
        callback: Arc::new(cb),
    }));

    Some(transitioning)
}

fn build_grid_index_bytes() -> Vec<u8> {
    let row_width = GRID + 1;
    let mut bytes = Vec::with_capacity((GRID_INDEX_COUNT as usize) * 2);
    for y in 0..GRID {
        for x in 0..GRID {
            let tl = y * row_width + x;
            let tr = tl + 1;
            let bl = tl + row_width;
            let br = bl + 1;
            for idx in [tl, tr, bl, bl, tr, br] {
                bytes.extend_from_slice(&(idx as u16).to_ne_bytes());
            }
        }
    }
    bytes
}

struct AmbientProgram {
    program: glow::Program,
    vao: glow::VertexArray,
    ibo: glow::Buffer,
    curr_tex: glow::Texture,
    prev_tex: glow::Texture,
    u_curr_tex: Option<glow::UniformLocation>,
    u_prev_tex: Option<glow::UniformLocation>,
    u_motion: Option<glow::UniformLocation>,
    u_dims: Option<glow::UniformLocation>,
    u_grade: Option<glow::UniformLocation>,
    u_light_alpha: Option<glow::UniformLocation>,
}

struct AmbientEngine {
    gpu: Option<AmbientProgram>,
    last_drawn_frame: u64,
    source_key: u64,
    has_uploaded: bool,
    crossfade_start: f64,
    curr_light_p90: f32,
    prev_light_p90: f32,
    curr_is_neutral: bool,
    prev_is_neutral: bool,
    failed: bool,
    warned: bool,
}

impl Default for AmbientEngine {
    fn default() -> Self {
        Self {
            gpu: None,
            last_drawn_frame: 0,
            source_key: 0,
            has_uploaded: false,
            crossfade_start: -1.0,
            curr_light_p90: 0.35,
            prev_light_p90: 0.35,
            curr_is_neutral: false,
            prev_is_neutral: false,
            failed: false,
            warned: false,
        }
    }
}

impl AmbientEngine {
    fn mark_unsupported(&mut self, reason: &str) {
        self.failed = true;
        AMBIENT_GPU_OK.store(false, Ordering::Release);
        if !self.warned {
            self.warned = true;
            eprintln!(
                "[MotlySCL] Kawarp GLSL unavailable ({reason}); falling back to CPU backdrop."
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
                KAWARP_VERT_BODY,
                KAWARP_FRAG_BODY,
            ) {
                Ok(p) => p,
                Err(err) => {
                    self.mark_unsupported(&format!("kawarp shader: {err}"));
                    return false;
                }
            };
            let vao = match gl.create_vertex_array() {
                Ok(v) => v,
                Err(err) => {
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("VAO init: {err}"));
                    return false;
                }
            };
            let ibo = match gl.create_buffer() {
                Ok(b) => b,
                Err(err) => {
                    gl.delete_vertex_array(vao);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("IBO init: {err}"));
                    return false;
                }
            };
            let index_bytes = build_grid_index_bytes();
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &index_bytes, glow::STATIC_DRAW);
            gl.bind_vertex_array(None);

            let curr_tex = match create_ambient_texture(gl) {
                Ok(t) => t,
                Err(err) => {
                    gl.delete_buffer(ibo);
                    gl.delete_vertex_array(vao);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("ambient tex 0: {err}"));
                    return false;
                }
            };
            let prev_tex = match create_ambient_texture(gl) {
                Ok(t) => t,
                Err(err) => {
                    gl.delete_texture(curr_tex);
                    gl.delete_buffer(ibo);
                    gl.delete_vertex_array(vao);
                    gl.delete_program(program);
                    self.mark_unsupported(&format!("ambient tex 1: {err}"));
                    return false;
                }
            };

            self.gpu = Some(AmbientProgram {
                u_curr_tex: gl.get_uniform_location(program, "u_curr_tex"),
                u_prev_tex: gl.get_uniform_location(program, "u_prev_tex"),
                u_motion: gl.get_uniform_location(program, "u_motion"),
                u_dims: gl.get_uniform_location(program, "u_dims"),
                u_grade: gl.get_uniform_location(program, "u_grade"),
                u_light_alpha: gl.get_uniform_location(program, "u_light_alpha"),
                program,
                vao,
                ibo,
                curr_tex,
                prev_tex,
            });
            self.has_uploaded = false;
            self.source_key = 0;
            self.crossfade_start = -1.0;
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
        unsafe {
            gl.delete_texture(gpu.curr_tex);
            gl.delete_texture(gpu.prev_tex);
            gl.delete_buffer(gpu.ibo);
            gl.delete_vertex_array(gpu.vao);
            gl.delete_program(gpu.program);
            crate::ui::glass_gl::restore_egui_callback_state(gl, None);
            if finish {
                gl.finish();
            }
        }
        true
    }

    fn record_upload(
        &mut self,
        source_key: u64,
        light_p90: f32,
        is_neutral: bool,
        now: f64,
    ) -> bool {
        let was_uploaded = self.has_uploaded;
        let prev_mix = if self.crossfade_start >= 0.0 {
            ((now - self.crossfade_start) / CROSSFADE_SECS).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let swap_textures = was_uploaded && prev_mix >= 0.15;
        if !was_uploaded {
            self.curr_light_p90 = light_p90;
            self.prev_light_p90 = light_p90;
            self.curr_is_neutral = is_neutral;
            self.prev_is_neutral = is_neutral;
        } else {
            if swap_textures {
                self.prev_light_p90 = self.curr_light_p90;
                self.prev_is_neutral = self.curr_is_neutral;
            }
            self.curr_light_p90 = light_p90;
            self.curr_is_neutral = is_neutral;
        }
        self.source_key = source_key;
        self.has_uploaded = true;
        self.crossfade_start = if was_uploaded { now } else { -1.0 };
        swap_textures
    }

    fn eval_crossfade_mix(&mut self, now: f64) -> f32 {
        if self.crossfade_start < 0.0 {
            return 1.0;
        }
        let raw = ((now - self.crossfade_start) / CROSSFADE_SECS).clamp(0.0, 1.0) as f32;
        if raw >= 1.0 {
            self.crossfade_start = -1.0;
            self.prev_light_p90 = self.curr_light_p90;
            self.prev_is_neutral = self.curr_is_neutral;
            1.0
        } else {
            raw * raw * (3.0 - 2.0 * raw)
        }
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
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        glow::CLAMP_TO_EDGE as i32,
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
    cmd: &DrawCmd,
) {
    let gl = painter.gl();
    let target_fbo = painter.intermediate_fbo();
    if info.screen_size_px[0] == 0 || info.screen_size_px[1] == 0 {
        return;
    }

    let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.ensure_gpu(gl) {
        return;
    }

    if let Some(ref cov) = cmd.pending_cover {
        if !guard.has_uploaded || guard.source_key != cmd.source_key {
            let was_uploaded = guard.has_uploaded;
            let swap_textures =
                guard.record_upload(cmd.source_key, cov.light_p90, cov.is_neutral, cmd.now);
            if let Some(ref mut gpu) = guard.gpu {
                unsafe {
                    gl.active_texture(glow::TEXTURE0);
                    if !was_uploaded {
                        upload_ambient_rgba(gl, gpu.curr_tex, &cov.rgba);
                        upload_ambient_rgba(gl, gpu.prev_tex, &cov.rgba);
                    } else {
                        if swap_textures {
                            std::mem::swap(&mut gpu.curr_tex, &mut gpu.prev_tex);
                        }
                        upload_ambient_rgba(gl, gpu.curr_tex, &cov.rgba);
                    }
                }
            }
        }
    }

    let blend = guard.eval_crossfade_mix(cmd.now);
    let dim_curr = compute_readable_dim(cmd.base_dim, guard.curr_light_p90, cmd.target_light);
    let dim_prev = compute_readable_dim(cmd.base_dim, guard.prev_light_p90, cmd.target_light);
    // Keep monochrome/B&W covers strictly neutral (1.0x saturation, never amplifying JPEG tint)
    // independently on both curr and prev textures throughout every frame of a crossfade.
    let prev_sat = if guard.prev_is_neutral {
        1.0
    } else {
        cmd.saturation
    };
    let curr_sat = if guard.curr_is_neutral {
        1.0
    } else {
        cmd.saturation
    };

    let Some(ref gpu) = guard.gpu else {
        return;
    };

    unsafe {
        let _vp = crate::ui::glass_gl::setup_egui_callback_pass(gl, &info, target_fbo);

        gl.use_program(Some(gpu.program));
        gl.bind_vertex_array(Some(gpu.vao));

        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(gpu.curr_tex));
        gl.uniform_1_i32(gpu.u_curr_tex.as_ref(), 0);

        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(gpu.prev_tex));
        gl.uniform_1_i32(gpu.u_prev_tex.as_ref(), 1);

        gl.uniform_4_f32(
            gpu.u_motion.as_ref(),
            cmd.motion_time,
            cmd.intensity,
            cmd.scale,
            0.0,
        );
        gl.uniform_4_f32(
            gpu.u_dims.as_ref(),
            dim_curr,
            dim_prev,
            blend,
            cmd.scale,
        );
        gl.uniform_4_f32(
            gpu.u_grade.as_ref(),
            curr_sat,
            cmd.contrast,
            cmd.user_brightness,
            cmd.lyrics_focus,
        );
        gl.uniform_4_f32(
            gpu.u_light_alpha.as_ref(),
            cmd.light_blend,
            cmd.alpha,
            prev_sat,
            0.0,
        );

        gl.draw_elements(glow::TRIANGLES, GRID_INDEX_COUNT, glow::UNSIGNED_SHORT, 0);

        crate::ui::glass_gl::restore_egui_callback_state(gl, target_fbo);
    }
    guard.last_drawn_frame = CURRENT_FRAME_ID.load(Ordering::Acquire);
}

// 1-pass Vertex-Grid Kawarp vertex shader (64x64 grid, 4,225 vertices, 0 VBO, 0 pow()).
// Evaluates 2 octaves of 2D Simplex Noise per vertex only when u_motion.y (intensity) > 0.
const KAWARP_VERT_BODY: &str = r#"
uniform vec4 u_motion; // time, intensity, scale, unused
out vec2 v_uv;
out vec2 v_warp;

vec3 mod289_3(vec3 x) { return x - floor(x * (1.0 / 289.0)) * 289.0; }
vec2 mod289_2(vec2 x) { return x - floor(x * (1.0 / 289.0)) * 289.0; }
vec3 permute3(vec3 x) { return mod289_3(((x * 34.0) + 1.0) * x); }

float snoise(vec2 v) {
    const vec4 C = vec4(
        0.211324865405187,
        0.366025403784439,
        -0.577350269189626,
        0.024390243902439
    );
    vec2 i = floor(v + dot(v, C.yy));
    vec2 x0 = v - i + dot(i, C.xx);
    vec2 i1 = (x0.x > x0.y) ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
    vec4 x12 = x0.xyxy + C.xxzz;
    x12.xy -= i1;
    i = mod289_2(i);
    vec3 p = permute3(permute3(i.y + vec3(0.0, i1.y, 1.0)) + i.x + vec3(0.0, i1.x, 1.0));
    vec3 m = max(0.5 - vec3(dot(x0, x0), dot(x12.xy, x12.xy), dot(x12.zw, x12.zw)), 0.0);
    m = m * m;
    m = m * m;
    vec3 x = 2.0 * fract(p * C.www) - 1.0;
    vec3 h = abs(x) - 0.5;
    vec3 ox = floor(x + 0.5);
    vec3 a0 = x - ox;
    m *= 1.79284291400159 - 0.85373472095314 * (a0 * a0 + h * h);
    vec3 g;
    g.x = a0.x * x0.x + h.x * x0.y;
    g.yz = a0.yz * x12.xz + h.yz * x12.yw;
    return 130.0 * dot(m, g);
}

void main() {
    const int GRID_N = 64;
    int row_width = GRID_N + 1;
    vec2 p = vec2(float(gl_VertexID % row_width), float(gl_VertexID / row_width)) / float(GRID_N);
    v_uv = vec2(p.x, 1.0 - p.y);
    v_warp = vec2(0.0);
    if (u_motion.y > 0.0005) {
        vec2 uv = (v_uv - 0.5) / u_motion.z + 0.5;
        float t = u_motion.x * 0.055;
        float center_w = 1.0 - smoothstep(0.0, 0.72, length(uv - 0.5));
        float n1 = snoise(uv * 0.35 + vec2(t, t * 0.7));
        float n2 = snoise(uv * 0.35 + vec2(-t * 0.8, t * 0.5) + vec2(50.0, 50.0));
        float n3 = snoise(uv * 0.90 + vec2(t * 1.2, -t) + vec2(100.0, 0.0));
        float n4 = snoise(uv * 0.90 + vec2(-t, t * 1.1) + vec2(0.0, 100.0));
        v_warp = vec2(n1 * 0.65 + n3 * 0.35, n2 * 0.65 + n4 * 0.35) * center_w * u_motion.y;
    }
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

// 1-pass Kawarp fragment shader: single sample per texture + per-cover dim_prev/dim_curr
// crossfade + soft vignette + saturation/contrast + optional Pearl Light wash + IGN dither.
const KAWARP_FRAG_BODY: &str = r#"
in vec2 v_uv;
in vec2 v_warp;
out vec4 frag_color;

uniform sampler2D u_curr_tex;
uniform sampler2D u_prev_tex;
uniform vec4 u_dims;        // dim_curr, dim_prev, blend, scale
uniform vec4 u_grade;       // curr_saturation, contrast, user_brightness, lyrics_focus
uniform vec4 u_light_alpha; // light_blend, alpha, prev_saturation, unused

float ign(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

vec3 grade(vec3 rgb, float vig, float sat, float contrast) {
    vec3 col = rgb * vig;
    float gray = dot(col, vec3(0.299, 0.587, 0.114));
    col = mix(vec3(gray), col, sat);
    return clamp((col - 0.5) * contrast + 0.5, 0.0, 1.0);
}

void main() {
    vec2 uv = (v_uv - 0.5) / u_dims.w + 0.5;
    vec2 w = clamp(uv + v_warp, vec2(0.0), vec2(1.0));

    vec2 c = v_uv - 0.5;
    float vig = clamp(1.0 - dot(c, c) * 0.28, 0.64, 1.0);

    vec3 raw_curr = texture(u_curr_tex, w).rgb;
    vec3 curr_col = grade(raw_curr, vig, u_grade.x, u_grade.y) * u_dims.x;
    vec3 col = curr_col;
    vec3 raw_mix = raw_curr;
    if (u_dims.z < 0.999) {
        vec3 raw_prev = texture(u_prev_tex, w).rgb;
        vec3 prev_col = grade(raw_prev, vig, u_light_alpha.z, u_grade.y) * u_dims.y;
        col = mix(prev_col, curr_col, u_dims.z);
        raw_mix = mix(raw_prev, raw_curr, u_dims.z);
    }

    float lyrics_k = u_grade.w;
    float lyrics_scrim = 1.0 - lyrics_k * smoothstep(0.30, 0.78, v_uv.x) * 0.16;
    float bottom_scrim = 1.0 - smoothstep(0.62, 0.98, v_uv.y) * 0.10;
    vec3 dark_out = clamp(vec3(0.012, 0.013, 0.018) + col * lyrics_scrim * bottom_scrim, 0.0, 1.0);

    vec3 out_rgb = dark_out;
    if (u_light_alpha.x > 0.001) {
        float raw_luma = dot(raw_mix, vec3(0.299, 0.587, 0.114));
        vec3 pastel = clamp(mix(vec3(raw_luma), raw_mix, 1.16), 0.0, 1.0);
        float tint_k = clamp(0.18 * u_grade.z, 0.08, 0.28);
        vec3 pearl = mix(vec3(0.922, 0.929, 0.953), pastel, tint_k);
        out_rgb = mix(dark_out, pearl, u_light_alpha.x);
    }

    float dither = (ign(gl_FragCoord.xy) + ign(gl_FragCoord.xy + vec2(1.0, 2.0)) - 1.0) * (0.75 / 255.0);
    out_rgb = clamp(out_rgb + vec3(dither), 0.0, 1.0);
    float alpha = u_light_alpha.y;
    frag_color = vec4(out_rgb * alpha, alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_index_buffer_covers_64x64_cells_within_u16_bounds() {
        let bytes = build_grid_index_bytes();
        assert_eq!(bytes.len(), (GRID_INDEX_COUNT as usize) * 2);
        assert_eq!(bytes.len(), 64 * 64 * 6 * 2);
        let max_vert = ((GRID + 1) * (GRID + 1) - 1) as u16;
        for chunk in bytes.as_chunks::<2>().0 {
            let idx = u16::from_ne_bytes(*chunk);
            assert!(idx <= max_vert);
        }
    }

    #[test]
    fn kawarp_shaders_stay_opengl_32_core_and_gles_30_compliant() {
        assert!(!KAWARP_VERT_BODY.contains("layout("));
        assert!(!KAWARP_VERT_BODY.contains("pow("));
        assert!(!KAWARP_FRAG_BODY.contains("layout("));
        assert!(!KAWARP_FRAG_BODY.contains("pow("));
        assert!(KAWARP_VERT_BODY.contains("snoise("));
        assert!(KAWARP_FRAG_BODY.contains("ign("));
        assert!(KAWARP_FRAG_BODY.contains("grade(raw_prev, vig, u_light_alpha.z"));
    }

    #[test]
    fn crossfade_retains_independent_prev_and_curr_p90_lightness() {
        let mut eng = AmbientEngine::default();
        // First cover: bright white (`p90 = 0.96`, neutral), snaps with no fade.
        assert!(!eng.record_upload(100, 0.96, true, 10.0));
        assert!(eng.crossfade_start < 0.0);
        assert!(eng.curr_is_neutral && eng.prev_is_neutral);
        assert!((eng.eval_crossfade_mix(10.0) - 1.0).abs() < 1e-6);

        // Switch to dark colorful cover (`p90 = 0.14`): prev keeps 0.96 while curr uses 0.14!
        assert!(eng.record_upload(200, 0.14, false, 20.0));
        assert!(eng.prev_is_neutral && !eng.curr_is_neutral);
        assert!((eng.prev_light_p90 - 0.96).abs() < 1e-5);
        assert!((eng.curr_light_p90 - 0.14).abs() < 1e-5);
        let mid_blend = eng.eval_crossfade_mix(20.0 + CROSSFADE_SECS * 0.5);
        assert!(mid_blend > 0.45 && mid_blend < 0.55);

        let dim_prev = compute_readable_dim(0.78, eng.prev_light_p90, 0.44);
        let dim_curr = compute_readable_dim(0.78, eng.curr_light_p90, 0.44);
        assert!(dim_prev < 0.50 && dim_curr > 0.75);

        // After crossfade settles, prev aligns to curr for zero residual cost.
        assert!((eng.eval_crossfade_mix(20.0 + CROSSFADE_SECS + 0.05) - 1.0).abs() < 1e-6);
        assert!(eng.crossfade_start < 0.0);
        assert!(!eng.prev_is_neutral);
        assert!((eng.prev_light_p90 - 0.14).abs() < 1e-5);
    }

    #[test]
    fn ambient_unused_gpu_release_triggers_after_idle_hysteresis() {
        assert!(!should_release_unused_gpu(false, 20, 1, 8));
        assert!(!should_release_unused_gpu(true, 10, 10, 8));
        assert!(!should_release_unused_gpu(true, 17, 10, 8));
        assert!(should_release_unused_gpu(true, 18, 10, 8));
    }

    #[test]
    fn forget_gpu_resources_resets_upload_state_without_gl_context() {
        {
            let mut guard = engine().lock().unwrap_or_else(|e| e.into_inner());
            guard.last_drawn_frame = 42;
            guard.has_uploaded = true;
            guard.source_key = 12345;
            guard.crossfade_start = 5.0;
        }
        forget_gpu_resources();
        let guard = engine().lock().unwrap_or_else(|e| e.into_inner());
        assert!(guard.gpu.is_none());
        assert_eq!(guard.last_drawn_frame, 0);
        assert!(!guard.has_uploaded);
        assert_eq!(guard.source_key, 0);
        assert!(guard.crossfade_start < 0.0);
    }
}
