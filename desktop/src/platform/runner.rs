// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-spin native OpenGL + winit runner replacing `eframe`.
//!
//! Why this exists:
//! `eframe 0.33` forces `winit::event_loop::ControlFlow::Poll` whenever a repaint is pending.
//! When hiding a Windows HWND with `ShowWindow(SW_HIDE)`, Win32 synchronously dispatches
//! focus/move messages whose `egui_winit` responses schedule a repaint on a hidden HWND that
//! never receives `WM_PAINT`, trapping the main thread in a permanent 100% single-core CPU spin
//! (~8-10% total CPU).
//!
//! This runner maintains two hard invariants:
//! 1. `ControlFlow::Poll` is NEVER used anywhere (`Wait` or `WaitUntil` only).
//! 2. While `window_hidden == true`, all UI repaints are suppressed, GPU caches/textures are
//!    freed on transition to tray, the Win32 working set is trimmed once while parked, and
//!    the UI thread sleeps in kernel `WaitMessage()` at 0.0% CPU.

use std::ffi::CString;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{ViewportCommand, ViewportId, ViewportInfo, ViewportOutput};
use egui_winit::ActionRequested;
use glow::HasContext as _;
use glutin::config::{ConfigTemplateBuilder, GlConfig as _};
use glutin::context::{
    ContextApi, ContextAttributesBuilder, NotCurrentGlContext as _, PossiblyCurrentContext,
    PossiblyCurrentGlContext as _,
};
use glutin::display::{GetGlDisplay as _, GlDisplay as _};
use glutin::surface::{
    GlSurface as _, Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface,
};
use glutin_winit::{ApiPreference, DisplayBuilder};
use raw_window_handle::HasWindowHandle as _;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
#[cfg(any(target_os = "linux", test))]
use winit::dpi::PhysicalPosition;
#[cfg(any(target_os = "linux", test))]
use winit::event::MouseScrollDelta;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Icon, UserAttentionType, Window, WindowAttributes, WindowId};

#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
#[cfg(target_os = "linux")]
use winit::platform::x11::WindowAttributesExtX11;

use crate::platform::tray::{TrayWakeFn, TrayWakeIntent};
#[cfg(target_os = "windows")]
use crate::platform::win_frameless;

/// Touchpad pixel-scroll multiplier on Linux (Wayland/X11) to match GTK 4 feel without
/// over-amplifying discrete mouse-wheel `LineDelta` detents.
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_TOUCHPAD_SCROLL_MULTIPLIER: f64 = 2.5;

#[cfg(any(target_os = "linux", test))]
pub(crate) fn scale_mouse_scroll_delta(
    delta: MouseScrollDelta,
    is_linux: bool,
) -> MouseScrollDelta {
    if !is_linux {
        return delta;
    }
    match delta {
        MouseScrollDelta::PixelDelta(pos) => {
            let sx = pos.x * LINUX_TOUCHPAD_SCROLL_MULTIPLIER;
            let sx = if sx.is_finite() { sx } else { 0.0 };
            let sy = pos.y * LINUX_TOUCHPAD_SCROLL_MULTIPLIER;
            let sy = if sy.is_finite() { sy } else { 0.0 };
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(sx, sy))
        }
        line @ MouseScrollDelta::LineDelta(_, _) => line,
    }
}

#[derive(Debug, Clone)]
pub enum RunnerEvent {
    RequestRepaint(Instant),
    WakeFromTray(TrayWakeIntent),
    SyncTray {
        track: Option<(String, String)>,
        playing: bool,
    },
    ScheduleHiddenTrim(Duration),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayWakeOutcome {
    Quit,
    HideToTray,
    ShowWindow,
    PumpVisibleUi,
    Ignore,
}

fn classify_tray_wake(
    intent: TrayWakeIntent,
    explicit_quit: bool,
    currently_hidden: bool,
) -> TrayWakeOutcome {
    if explicit_quit {
        return TrayWakeOutcome::Quit;
    }
    match intent {
        TrayWakeIntent::Hide => {
            if currently_hidden {
                TrayWakeOutcome::Ignore
            } else {
                TrayWakeOutcome::HideToTray
            }
        }
        TrayWakeIntent::Show => TrayWakeOutcome::ShowWindow,
        TrayWakeIntent::Action => {
            if currently_hidden {
                TrayWakeOutcome::Ignore
            } else {
                TrayWakeOutcome::PumpVisibleUi
            }
        }
    }
}

pub struct NativeWindowConfig {
    pub title: String,
    pub inner_size: [f32; 2],
    pub min_inner_size: [f32; 2],
    pub maximized: bool,
    pub decorations: bool,
    pub icon_rgba: Option<(Vec<u8>, u32, u32)>,
}

pub trait NativeApp {
    fn update(&mut self, ctx: &egui::Context, window: &Window);
    fn take_hide_request(&mut self) -> bool;
    fn should_close_to_tray(&self) -> bool;
    fn explicit_quit_requested(&self) -> bool;
    fn on_hide_to_tray(&mut self, ctx: &egui::Context, window: &Window);
    fn on_restore_from_tray(&mut self);
    fn on_minimize_to_taskbar(&mut self, ctx: &egui::Context);
    fn on_restore_from_minimize(&mut self);
    fn on_headless_tray_sync(&mut self, _track: Option<(&str, &str)>, _playing: bool) {}
    fn is_background_playback_active(&self) -> bool {
        false
    }
    /// Mirrors UI playback queue/state into `HeadlessController` right BEFORE
    /// `window_hidden` flips to `true` so Tray/Minimize background playback is
    /// 100% race-free without holding a duplicate queue clone while the window is open.
    fn sync_headless_for_sleep(&self) {}
    /// Returns `true` ONLY while the visible Lyrics view is actively playing so the
    /// runner maintains native VSync frame cadence even when the mouse is completely still
    /// or another small window (e.g. Task Manager) opens/closes without returning focus
    /// (never using `ControlFlow::Poll`). Always `false` in other tabs, paused,
    /// minimized, or hidden in System Tray.
    fn wants_smooth_lyrics_pacing(&self) -> bool {
        false
    }
    /// Returns `true` while any UI spring or sidebar/sheet transition is actively animating
    /// so the runner keeps native VSync fluidity even while the pointer moves, without
    /// disabling the 60 Hz free-hover cap or 0% CPU idle sleep once settled.
    fn wants_smooth_ui_animation(&self) -> bool {
        false
    }
    /// Returns `true` once after a discrete UI/GPU cache eviction or tab leave so the
    /// runner can reclaim freed pages AFTER `paint_and_update_textures` + `swap_buffers`
    /// have released evicted OpenGL textures and FBOs (never during smooth 60fps animations).
    fn take_post_paint_trim_request(&mut self) -> bool {
        false
    }
    /// Registers a coalesced callback allowing background audio/network workers to schedule
    /// a debounced hidden memory settle once a stream download, play report, or prefetch ends.
    fn attach_hidden_trim(&mut self, _notify: HiddenTrimFn) {}
    fn on_exit(&mut self, window: &Window);
}

pub type TraySyncFn = Arc<dyn Fn(Option<(String, String)>, bool) + Send + Sync>;
pub type HiddenTrimFn = Arc<dyn Fn(Duration) + Send + Sync>;

pub type AppFactory =
    Box<dyn FnOnce(&egui::Context, &Window, TrayWakeFn, TraySyncFn) -> Box<dyn NativeApp>>;

// Drop order matters: GL context & surface MUST be destroyed BEFORE the native Window!
struct GlState {
    gl_context: Option<PossiblyCurrentContext>,
    gl_surface: Surface<WindowSurface>,
    surface_size: (u32, u32),
    context_current: bool,
    is_wayland: bool,
    gl: Arc<glow::Context>,
    window: Window,
}

const fn preferred_swap_interval(is_wayland: bool) -> SwapInterval {
    if is_wayland {
        // On Wayland (e.g. KDE Plasma KWin), Mesa's `SwapInterval::Wait(1)` registers a
        // `wl_surface.frame` callback inside `eglSwapBuffers` that can block the entire
        // winit event loop thread while the surface is suspended/minimized.
        SwapInterval::DontWait
    } else {
        SwapInterval::Wait(NonZeroU32::MIN)
    }
}

const fn should_shrink_and_detach_gl_on_sleep(is_wayland: bool) -> bool {
    !is_wayland
}

impl GlState {
    fn create(event_loop: &ActiveEventLoop, cfg: &mut NativeWindowConfig) -> Result<Self, String> {
        let mut attrs = WindowAttributes::default()
            .with_title(cfg.title.clone())
            .with_decorations(cfg.decorations)
            .with_resizable(true)
            .with_inner_size(LogicalSize::new(
                f64::from(cfg.inner_size[0]),
                f64::from(cfg.inner_size[1]),
            ))
            .with_min_inner_size(LogicalSize::new(
                f64::from(cfg.min_inner_size[0]),
                f64::from(cfg.min_inner_size[1]),
            ))
            .with_visible(false);

        #[cfg(not(target_os = "windows"))]
        if cfg.maximized {
            attrs = attrs.with_maximized(true);
        }

        #[cfg(target_os = "linux")]
        {
            attrs = WindowAttributesExtX11::with_name(attrs, "motly-scl", "motly-scl");
            attrs = WindowAttributesExtWayland::with_name(attrs, "motly-scl", "motly-scl");
        }

        if let Some((rgba, w, h)) = cfg.icon_rgba.take() {
            if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }

        let template = ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(false);

        let (window, gl_config) = DisplayBuilder::new()
            .with_preference(ApiPreference::FallbackEgl)
            .with_window_attributes(Some(attrs.clone()))
            .build(event_loop, template, |configs| {
                // egui performs its own 2D feathering anti-aliasing and needs zero MSAA,
                // depth, or stencil buffers. Picking the minimal config avoids 15-35 MB
                // of unused driver framebuffer/MSAA overhead on discrete GPUs & HiDPI displays.
                configs
                    .reduce(|best, cand| {
                        let best_key = (best.num_samples(), best.depth_size(), best.stencil_size());
                        let cand_key = (cand.num_samples(), cand.depth_size(), cand.stencil_size());
                        if cand_key < best_key {
                            cand
                        } else {
                            best
                        }
                    })
                    .expect("No compatible OpenGL configuration available")
            })
            .map_err(|e| format!("DisplayBuilder failed: {e}"))?;

        let window = match window {
            Some(w) => w,
            None => glutin_winit::finalize_window(event_loop, attrs, &gl_config)
                .map_err(|e| format!("finalize_window failed: {e}"))?,
        };

        // Install native DWM frameless window styling, 1px glass frame shadow, Win11 rounded corners,
        // `WM_NCCALCSIZE` chrome stripping, and smooth `WM_NCHITTEST` border resizing.
        #[cfg(target_os = "windows")]
        if !cfg.decorations {
            if let Ok(wh) = window.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    win_frameless::install_frameless_window(h.hwnd.get() as *mut std::ffi::c_void);
                }
            }
        }

        let raw_wh = window
            .window_handle()
            .map_err(|e| format!("window_handle failed: {e}"))?
            .as_raw();
        let is_wayland = matches!(raw_wh, raw_window_handle::RawWindowHandle::Wayland(_));

        let primary_ctx = ContextAttributesBuilder::new().build(Some(raw_wh));
        let fallback_ctx = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(None))
            .build(Some(raw_wh));

        let gl_display = gl_config.display();
        let not_current = unsafe {
            gl_display
                .create_context(&gl_config, &primary_ctx)
                .or_else(|_| gl_display.create_context(&gl_config, &fallback_ctx))
                .map_err(|e| format!("GL create_context failed: {e}"))?
        };

        let (w_px, h_px): (u32, u32) = window.inner_size().into();
        let surf_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw_wh,
            NonZeroU32::new(w_px.max(1)).unwrap(),
            NonZeroU32::new(h_px.max(1)).unwrap(),
        );
        let gl_surface = unsafe {
            gl_display
                .create_window_surface(&gl_config, &surf_attrs)
                .map_err(|e| format!("create_window_surface failed: {e}"))?
        };
        let gl_context = not_current
            .make_current(&gl_surface)
            .map_err(|e| format!("make_current failed: {e}"))?;

        let gl = unsafe {
            Arc::new(glow::Context::from_loader_function(|s| {
                let cstr = CString::new(s).expect("valid C proc name");
                gl_display.get_proc_address(&cstr)
            }))
        };

        let state = Self {
            gl_context: Some(gl_context),
            gl_surface,
            surface_size: (w_px.max(1), h_px.max(1)),
            context_current: true,
            is_wayland,
            gl,
            window,
        };
        state.apply_swap_interval();
        Ok(state)
    }

    fn apply_swap_interval(&self) {
        if let Some(ref ctx) = self.gl_context {
            let interval = preferred_swap_interval(self.is_wayland);
            if let Err(err) = self.gl_surface.set_swap_interval(ctx, interval) {
                eprintln!("[gl] set_swap_interval({interval:?}) failed: {err}");
            }
        }
    }

    fn ensure_current(&mut self) -> bool {
        if self.context_current {
            return true;
        }
        if let Some(ref ctx) = self.gl_context {
            match ctx.make_current(&self.gl_surface) {
                Ok(()) => {
                    self.context_current = true;
                    self.apply_swap_interval();
                    unsafe {
                        self.gl.viewport(
                            0,
                            0,
                            self.surface_size.0 as i32,
                            self.surface_size.1 as i32,
                        );
                    }
                    return true;
                }
                Err(err) => {
                    eprintln!("[gl] Failed to make OpenGL context current: {err}");
                    return false;
                }
            }
        }
        false
    }

    fn resize(&mut self, physical_size: winit::dpi::PhysicalSize<u32>) {
        if physical_size.width == 0
            || physical_size.height == 0
            || self.surface_size == (physical_size.width, physical_size.height)
        {
            return;
        }
        if !self.ensure_current() {
            return;
        }
        if let Some(ref ctx) = self.gl_context {
            let w = NonZeroU32::new(physical_size.width).unwrap();
            let h = NonZeroU32::new(physical_size.height).unwrap();
            self.gl_surface.resize(ctx, w, h);
            self.surface_size = (physical_size.width, physical_size.height);
            unsafe {
                self.gl.viewport(
                    0,
                    0,
                    physical_size.width as i32,
                    physical_size.height as i32,
                );
            }
        }
    }

    fn ensure_surface_size(&mut self, physical_size: winit::dpi::PhysicalSize<u32>) {
        if physical_size.width == 0 || physical_size.height == 0 {
            return;
        }
        if !self.ensure_current() {
            return;
        }
        if self.surface_size != (physical_size.width, physical_size.height) {
            self.resize(physical_size);
        }
    }

    /// Shrinks the OpenGL swapchain backbuffer to 1×1, unbinds all GPU state, runs a single
    /// consolidated `gl.finish()`, and detaches the context from the UI thread so WDDM /
    /// Intel / NVIDIA / AMD / Mesa drivers release full-screen backbuffers and stay completely
    /// idle while hidden in System Tray or minimized to Taskbar.
    fn suspend_for_sleep(&mut self) {
        if !self.context_current {
            return;
        }
        if let Some(ref ctx) = self.gl_context {
            let shrink_and_detach = should_shrink_and_detach_gl_on_sleep(self.is_wayland);
            if shrink_and_detach && self.surface_size != (1, 1) {
                let one = NonZeroU32::MIN;
                self.gl_surface.resize(ctx, one, one);
                self.surface_size = (1, 1);
            }
            unsafe {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if shrink_and_detach {
                    self.gl.viewport(0, 0, 1, 1);
                }
                self.gl.active_texture(glow::TEXTURE1);
                self.gl.bind_texture(glow::TEXTURE_2D, None);
                self.gl.active_texture(glow::TEXTURE0);
                self.gl.bind_texture(glow::TEXTURE_2D, None);
                self.gl.bind_vertex_array(None);
                self.gl.bind_buffer(glow::ARRAY_BUFFER, None);
                self.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
                self.gl.use_program(None);
                self.gl.finish();
            }
            if shrink_and_detach && ctx.make_not_current_in_place().is_ok() {
                self.context_current = false;
            }
        }
    }

    fn swap_buffers(&mut self) {
        if !self.ensure_current() {
            return;
        }
        if let Some(ref ctx) = self.gl_context {
            if let Err(err) = self.gl_surface.swap_buffers(ctx) {
                eprintln!("[gl] swap_buffers failed: {err}");
            }
        }
    }

    fn release_context(&mut self) {
        if let Some(ctx) = self.gl_context.take() {
            if self.context_current {
                let _ = ctx.make_not_current();
                self.context_current = false;
            }
        }
    }
}

/// Minimum interval between free-hover `CursorMoved` repaints (~60 Hz) when no mouse
/// button is held, preventing 144–240 Hz displays from triggering full-rate Liquid
/// Glass blurs on idle cursor movement while always scheduling the final cursor position.
const CURSOR_MOVE_MIN_INTERVAL: Duration = Duration::from_millis(16);
/// Minimum frame interval when swap interval is non-blocking (`SwapInterval::DontWait`
/// on Wayland) so animations cap smoothly at ~125 Hz instead of spinning without VSync.
const WAYLAND_NON_BLOCKING_MIN_FRAME_INTERVAL: Duration = Duration::from_millis(8);

fn clamp_non_blocking_swap_deadline(
    deadline: Instant,
    pass_start: Instant,
    now: Instant,
    non_blocking_swap: bool,
) -> Instant {
    if non_blocking_swap {
        deadline.max((pass_start + WAYLAND_NON_BLOCKING_MIN_FRAME_INTERVAL).max(now))
    } else {
        deadline
    }
}

fn merge_textures_delta(dst: &mut egui::TexturesDelta, src: egui::TexturesDelta) {
    dst.append(src);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowRestoreTrigger {
    None,
    RestoreAndRedraw,
    InputWhileParked,
}

const WAYLAND_MINIMIZE_SETTLE_GRACE: Duration = Duration::from_millis(350);

const fn should_use_minimized_sleep_for_tray(is_wayland: bool) -> bool {
    is_wayland
}

const fn should_skip_redundant_tray_hide(
    already_hidden: bool,
    minimized_sleep: bool,
    is_wayland: bool,
) -> bool {
    already_hidden && (!minimized_sleep || is_wayland)
}

fn should_wake_from_minimized_sleep(
    event: &WindowEvent,
    is_minimized: Option<bool>,
    is_wayland: bool,
    elapsed_since_sleep: Duration,
) -> bool {
    if is_minimized == Some(true) {
        return false;
    }
    if !is_wayland {
        return matches!(
            classify_window_restore_event(event, is_minimized),
            WindowRestoreTrigger::RestoreAndRedraw | WindowRestoreTrigger::InputWhileParked
        ) || matches!(event, WindowEvent::RedrawRequested);
    }
    match event {
        // winit's Wayland backend sets `redraw_requested = true` on every `xdg_toplevel.configure`,
        // including the configure emitted right after `set_minimized(true)`.
        WindowEvent::RedrawRequested => false,
        WindowEvent::Focused(true)
        | WindowEvent::Occluded(false)
        | WindowEvent::MouseInput { .. }
        | WindowEvent::MouseWheel { .. }
        | WindowEvent::KeyboardInput { .. } => true,
        WindowEvent::CursorEntered { .. }
        | WindowEvent::CursorMoved { .. }
        | WindowEvent::ScaleFactorChanged { .. } => {
            elapsed_since_sleep >= WAYLAND_MINIMIZE_SETTLE_GRACE
        }
        WindowEvent::Resized(sz) if sz.width > 0 && sz.height > 0 => {
            elapsed_since_sleep >= WAYLAND_MINIMIZE_SETTLE_GRACE
        }
        _ => false,
    }
}

fn classify_window_restore_event(
    event: &WindowEvent,
    is_minimized: Option<bool>,
) -> WindowRestoreTrigger {
    if is_minimized == Some(true) {
        return WindowRestoreTrigger::None;
    }
    match event {
        WindowEvent::Focused(true)
        | WindowEvent::Occluded(false)
        | WindowEvent::ScaleFactorChanged { .. } => WindowRestoreTrigger::RestoreAndRedraw,
        WindowEvent::Resized(sz) if sz.width > 0 && sz.height > 0 => {
            WindowRestoreTrigger::RestoreAndRedraw
        }
        WindowEvent::CursorEntered { .. }
        | WindowEvent::CursorMoved { .. }
        | WindowEvent::MouseInput { .. }
        | WindowEvent::MouseWheel { .. }
        | WindowEvent::KeyboardInput { .. } => WindowRestoreTrigger::InputWhileParked,
        _ => WindowRestoreTrigger::None,
    }
}

fn mouse_button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1 << 0,
        MouseButton::Right => 1 << 1,
        MouseButton::Middle => 1 << 2,
        MouseButton::Back => 1 << 3,
        MouseButton::Forward => 1 << 4,
        MouseButton::Other(_) => 1 << 5,
    }
}

fn update_held_mouse_buttons(mask: u8, button: MouseButton, state: ElementState) -> u8 {
    let bit = mouse_button_bit(button);
    match state {
        ElementState::Pressed => mask | bit,
        ElementState::Released => mask & !bit,
    }
}

fn cursor_move_repaint_deadline(
    last_paint_at: Option<Instant>,
    any_button_down: bool,
    now: Instant,
) -> Instant {
    if any_button_down {
        return now;
    }
    last_paint_at.map_or(now, |last| (last + CURSOR_MOVE_MIN_INTERVAL).max(now))
}

/// Computes the next repaint deadline from `egui`'s reported `repaint_delay`.
///
/// `egui` returns `Duration::ZERO` on every pass whose `raw_input.events` is non-empty,
/// including free-hover `PointerMoved` passes. Without clamping that zero delay on
/// hover-only frames (`!any_button_down && !active_ui_animation`), `next_repaint` resets
/// to `now` and falls down to the 8 ms wait floor (~125 Hz) instead of honoring the
/// ~60 Hz (`16 ms`) hover cap. While a UI spring animation is active, zero-delay repaints
/// pass straight through so moving the cursor never drops animations to 30 FPS.
fn viewport_repaint_deadline(
    delay: Duration,
    hover_only_input: bool,
    active_ui_animation: bool,
    pass_start: Instant,
    now: Instant,
) -> Instant {
    if hover_only_input && !active_ui_animation && delay.is_zero() {
        (pass_start + CURSOR_MOVE_MIN_INTERVAL).max(now)
    } else {
        now + delay
    }
}

/// Cap `egui`'s reported `max_texture_side` at `2048` (`2048×2048` = 4.19M px).
/// Modern GPUs report `16384`–`32768`, which makes `epaint::FontsImpl` allocate a huge
/// glyph atlas on both CPU (`ColorImage`) and GPU. Every non-atlas texture in MotlySCL is
/// `<= 320×320`, while `2048×2048` still holds ~4,600 UI glyphs or ~1,330 giant 2× HiDPI
/// Lyrics glyphs and halves every font atlas tier (`256 KiB` empty vs `512 KiB` at 4096).
const MAX_UI_TEXTURE_SIDE: usize = 2048;

#[inline]
fn cap_ui_texture_side(gl_max_texture_side: usize) -> usize {
    gl_max_texture_side.min(MAX_UI_TEXTURE_SIDE)
}

const STARTUP_TRIM_DELAY: Duration = Duration::from_secs(4);
/// One-shot post-hide settle delay (`22s`, just past the `20s` HTTP idle pool timeout and
/// `20s` idle audio output suspend) to reclaim pages faulted in by finishing background tasks
/// while hidden/minimized and not playing audio, before parking in `ControlFlow::Wait` at 0 Hz.
const IDLE_SETTLE_TRIM_DELAY: Duration = Duration::from_secs(22);
/// Fast Stage-1 settle delay while background audio playback is active (`5s`) to reclaim
/// immediate post-hide progress saves, cancelled artwork/lyrics futures, and driver teardown.
const PLAYBACK_FAST_SETTLE_DELAY: Duration = Duration::from_secs(5);
/// Fast post-track-transition settle delay (`6s`) after a headless track switch / resume.
const PLAYBACK_TRACK_CHANGE_SETTLE_DELAY: Duration = Duration::from_secs(6);
/// Stage-2 settle delay (`35s`) capturing post-hide stream completion, `20s` HTTP idle pool
/// expiry, and `30s` play-history reporting before parking at 0 Hz.
const PLAYBACK_POST_BURST_SETTLE_DELAY: Duration = Duration::from_secs(35);
/// Minimum cooldown between consecutive hidden memory reclaims to prevent page-fault thrash.
const HIDDEN_TRIM_MIN_COOLDOWN: Duration = Duration::from_secs(12);

/// Coalesced, strictly debounced hidden-window memory settle scheduler.
///
/// Parks completely at `0 Hz` (`ControlFlow::Wait`) during steady background playback and only
/// schedules bounded wakeups after entering Tray/Minimize sleep, headless track transitions,
/// or completed network/decoder bursts — with zero OpenGL calls while hidden.
#[derive(Default)]
struct HiddenTrimSchedule {
    next_at: Option<Instant>,
    followup_at: Option<Instant>,
    last_trimmed_at: Option<Instant>,
}

impl HiddenTrimSchedule {
    fn on_enter_sleep(&mut self, now: Instant, playback_active: bool) {
        self.last_trimmed_at = Some(now);
        if playback_active {
            self.next_at = Some(now + PLAYBACK_FAST_SETTLE_DELAY);
            self.followup_at = Some(now + PLAYBACK_POST_BURST_SETTLE_DELAY);
        } else {
            self.next_at = Some(now + IDLE_SETTLE_TRIM_DELAY);
            self.followup_at = None;
        }
    }

    fn on_tray_sync(&mut self, now: Instant, playing: bool) {
        if playing {
            self.schedule_after_burst(now, PLAYBACK_TRACK_CHANGE_SETTLE_DELAY);
            self.schedule_after_burst(now, PLAYBACK_POST_BURST_SETTLE_DELAY);
        } else {
            self.followup_at = None;
            let earliest = self
                .last_trimmed_at
                .map_or(now, |last| last + HIDDEN_TRIM_MIN_COOLDOWN);
            self.next_at = Some((now + IDLE_SETTLE_TRIM_DELAY).max(earliest));
        }
    }

    fn schedule_after_burst(&mut self, now: Instant, delay: Duration) {
        let earliest = self
            .last_trimmed_at
            .map_or(now, |last| last + HIDDEN_TRIM_MIN_COOLDOWN);
        let target = (now + delay).max(earliest);
        match self.next_at {
            None => self.next_at = Some(target),
            Some(cur) => {
                if target + HIDDEN_TRIM_MIN_COOLDOWN <= cur {
                    self.followup_at = Some(self.followup_at.map_or(cur, |f| f.max(cur)));
                    self.next_at = Some(target);
                } else if target <= cur + HIDDEN_TRIM_MIN_COOLDOWN {
                    self.next_at = Some(cur.max(target));
                } else {
                    self.followup_at = Some(self.followup_at.map_or(target, |f| f.max(target)));
                }
            }
        }
    }

    fn poll_due(&mut self, now: Instant) -> bool {
        if self.next_at.is_some_and(|t| now >= t) {
            self.last_trimmed_at = Some(now);
            self.next_at = self
                .followup_at
                .take()
                .map(|f| f.max(now + HIDDEN_TRIM_MIN_COOLDOWN));
            true
        } else {
            false
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.next_at
    }

    fn clear(&mut self) {
        self.next_at = None;
        self.followup_at = None;
    }
}
/// Maximum time a queued `request_redraw()` can suppress subsequent redraw requests before
/// expiring. Prevents a dropped/coalesced redraw during tray-restore, Task Manager close,
/// or window-map transitions from ever permanently stalling UI repaints.
const REDRAW_QUEUE_TIMEOUT: Duration = Duration::from_millis(120);
/// Tighter redraw watchdog strictly while synced Lyrics playback is actively animating,
/// healing dropped DWM/compositor frames after ~2 missed 60 Hz ticks without spinning
/// at 125 Hz when VSync is already delivering frames normally.
const SMOOTH_LYRICS_WATCHDOG: Duration = Duration::from_millis(32);
/// Hysteresis (in frames) before releasing idle Liquid Glass FBOs so a single transient
/// glass-free frame never causes destroy/recreate thrashing.
const GLASS_FBO_IDLE_RELEASE_FRAMES: u64 = 8;
/// Symmetric hysteresis (in frames) before releasing idle Living Light (`ambient_gl`) GPU
/// objects after closing Now Playing back to Library.
const AMBIENT_GPU_IDLE_RELEASE_FRAMES: u64 = 8;
/// Smooth Lyrics / Karaoke frame pacing caps: 13 ms focused (fits strictly inside one
/// Windows 15.625 ms timer tick so 120–240 Hz displays never quantize down to 32 FPS while
/// 60 Hz displays lock natively to hardware 60.0 FPS VSync via `SwapInterval::Wait(1)`)
/// and 33 ms (~30 FPS) when unfocused.
const SMOOTH_LYRICS_FOCUSED_INTERVAL: Duration = Duration::from_millis(13);
const SMOOTH_LYRICS_UNFOCUSED_INTERVAL: Duration = Duration::from_millis(33);
/// Interval for checking whether a maximized/fullscreen foreground window still completely
/// covers MotlySCL on Windows (low-power ~3 Hz check; 0% GPU while covered).
#[cfg(target_os = "windows")]
const COVER_RECHECK_INTERVAL: Duration = Duration::from_millis(300);

const fn smooth_lyrics_frame_interval(window_focused: bool) -> Duration {
    if window_focused {
        SMOOTH_LYRICS_FOCUSED_INTERVAL
    } else {
        SMOOTH_LYRICS_UNFOCUSED_INTERVAL
    }
}

fn smooth_lyrics_next_due(
    last_paint: Option<Instant>,
    window_focused: bool,
    now: Instant,
) -> Instant {
    last_paint.map_or(now, |last| {
        last + smooth_lyrics_frame_interval(window_focused)
    })
}

/// Returns `true` when Windows foreground-occlusion polling should run:
/// strictly while unfocused AND the runner would otherwise schedule GPU frames
/// (smooth Lyrics, a pending periodic repaint, or already covered). Never polls while
/// focused or while parked idle with no pending repaints (`0 Hz`).
const fn should_poll_windows_cover_state(
    window_focused: bool,
    wants_smooth_lyrics: bool,
    has_pending_repaint: bool,
    currently_covered: bool,
) -> bool {
    !window_focused && (wants_smooth_lyrics || has_pending_repaint || currently_covered)
}

/// Computes the effective repaint delay recorded after `paint_frame`:
/// - Visible frames preserve egui's exact `repaint_delay`.
/// - Windows foreground-covered frames (`!occluded`) keep a lightweight `>= 1s` non-GPU
///   heartbeat while active (`repaint_delay < Duration::MAX`) so track/tray sync and uncover
///   polling stay alive, while paused/idle windows (`Duration::MAX`) drop to `0 Hz`.
/// - OS-occluded frames (`st.occluded`) never schedule periodic GPU repaints.
fn covered_aware_repaint_delay(
    repaint_delay: Duration,
    occluded: bool,
    covered_by_foreground: bool,
) -> Option<Duration> {
    if repaint_delay >= Duration::MAX {
        return None;
    }
    if !occluded && !covered_by_foreground {
        Some(repaint_delay)
    } else if covered_by_foreground && !occluded {
        Some(repaint_delay.max(Duration::from_secs(1)))
    } else {
        None
    }
}

fn compute_aux_deadline(
    redraw_watchdog: Option<Instant>,
    covered_by_foreground: bool,
    has_next_repaint: bool,
    now: Instant,
) -> Option<Instant> {
    #[cfg(target_os = "windows")]
    let cover_tick =
        (covered_by_foreground && has_next_repaint).then_some(now + COVER_RECHECK_INTERVAL);
    #[cfg(not(target_os = "windows"))]
    let cover_tick: Option<Instant> = {
        let _ = (covered_by_foreground, has_next_repaint, now);
        None
    };
    match (redraw_watchdog, cover_tick) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn is_redraw_pending_within(queued_at: Option<Instant>, now: Instant, timeout: Duration) -> bool {
    queued_at.is_some_and(|t| now.saturating_duration_since(t) < timeout)
}

#[cfg(test)]
fn is_redraw_pending(queued_at: Option<Instant>, now: Instant) -> bool {
    is_redraw_pending_within(queued_at, now, REDRAW_QUEUE_TIMEOUT)
}

fn compute_wait_deadline(
    next_repaint: Option<Instant>,
    startup_trim_at: Option<Instant>,
    redraw_watchdog_at: Option<Instant>,
    active_ui_animation: bool,
    now: Instant,
) -> Option<Instant> {
    let earliest = [next_repaint, startup_trim_at, redraw_watchdog_at]
        .into_iter()
        .flatten()
        .min();
    if active_ui_animation {
        earliest.map(|t| t.max(now))
    } else {
        earliest.map(|t| t.max(now + Duration::from_millis(8)))
    }
}

#[must_use]
struct RepaintSuppressGuard<'a> {
    flag: &'a AtomicBool,
}

impl<'a> RepaintSuppressGuard<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self { flag }
    }
}

impl Drop for RepaintSuppressGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

struct ActiveRunner {
    // Declare `painter` BEFORE `gl_state` so Rust drops OpenGL resources before the GL context.
    painter: egui_glow::Painter,
    gl_state: GlState,
    egui_ctx: egui::Context,
    egui_winit: egui_winit::State,
    viewport_info: ViewportInfo,
    app: Box<dyn NativeApp>,
    pending_textures_delta: egui::TexturesDelta,
    next_repaint: Option<Instant>,
    /// One-shot post-startup working-set trim deadline (~4s after first frame) that evicts
    /// one-shot OpenGL shader compiler, TLS cert setup, and startup JSON pages from the OS
    /// working set without releasing visible textures or causing flicker.
    startup_trim_at: Option<Instant>,
    hidden_trim: HiddenTrimSchedule,
    redraw_queued_at: Option<Instant>,
    last_paint_at: Option<Instant>,
    last_smooth_lyrics_paint: Option<Instant>,
    held_mouse_buttons: u8,
    first_frame_shown: bool,
    is_maximized: bool,
    minimized_sleep: bool,
    minimized_sleep_since: Option<Instant>,
    occluded: bool,
    covered_by_foreground: bool,
    #[cfg(target_os = "windows")]
    last_cover_check: Instant,
    shutdown_done: bool,
    suppress_repaint_cb: Arc<AtomicBool>,
    #[cfg(feature = "demo-capture")]
    frame_count: u64,
    #[cfg(feature = "demo-capture")]
    screenshot_saved: bool,
}

pub struct MotlyRunner {
    cfg: NativeWindowConfig,
    factory: Option<AppFactory>,
    proxy: EventLoopProxy<RunnerEvent>,
    window_hidden: Arc<AtomicBool>,
    state: Option<ActiveRunner>,
    startup_error: Option<String>,
}

impl MotlyRunner {
    #[inline]
    fn is_gpu_occluded(st: &ActiveRunner) -> bool {
        st.occluded || st.covered_by_foreground
    }

    /// On Windows, detects when another opaque foreground window completely covers
    /// MotlySCL (e.g. maximized browser or fullscreen game) so GPU rendering pauses
    /// cleanly (0% GPU) and resumes automatically as soon as that window closes or uncovers us.
    #[cfg(target_os = "windows")]
    fn refresh_windows_cover_state_inner(st: &mut ActiveRunner, now: Instant, force: bool) -> bool {
        if !force && now.saturating_duration_since(st.last_cover_check) < COVER_RECHECK_INTERVAL {
            return false;
        }
        st.last_cover_check = now;
        let covered = st
            .gl_state
            .window
            .window_handle()
            .ok()
            .and_then(|wh| match wh.as_raw() {
                raw_window_handle::RawWindowHandle::Win32(h) => {
                    Some(win_frameless::is_fully_covered_by_foreground(
                        h.hwnd.get() as *mut std::ffi::c_void
                    ))
                }
                _ => None,
            })
            .unwrap_or(false);
        let uncovered_now = st.covered_by_foreground && !covered;
        st.covered_by_foreground = covered;
        uncovered_now
    }

    #[cfg(target_os = "windows")]
    fn refresh_windows_cover_state(st: &mut ActiveRunner, now: Instant) -> bool {
        Self::refresh_windows_cover_state_inner(st, now, false)
    }

    #[cfg(target_os = "windows")]
    fn refresh_windows_cover_state_force(st: &mut ActiveRunner, now: Instant) -> bool {
        Self::refresh_windows_cover_state_inner(st, now, true)
    }

    #[cfg(not(target_os = "windows"))]
    fn refresh_windows_cover_state(_st: &mut ActiveRunner, _now: Instant) -> bool {
        false
    }

    #[cfg(not(target_os = "windows"))]
    fn refresh_windows_cover_state_force(_st: &mut ActiveRunner, _now: Instant) -> bool {
        false
    }

    fn shutdown_once(st: &mut ActiveRunner) {
        if st.shutdown_done {
            return;
        }
        st.shutdown_done = true;
        st.app.on_exit(&st.gl_state.window);
        if st.gl_state.ensure_current() {
            crate::ui::glass_gl::destroy_all(&st.gl_state.gl);
            crate::ui::ambient_gl::destroy_all(&st.gl_state.gl);
            st.painter.destroy();
        }
    }

    fn sleep_flush_input(st: &ActiveRunner) -> egui::RawInput {
        let now_time = st.egui_ctx.input(|i| i.time);
        let mut raw = egui::RawInput {
            time: Some(now_time),
            focused: false,
            system_theme: st.egui_ctx.system_theme(),
            ..Default::default()
        };
        raw.viewports
            .insert(ViewportId::ROOT, st.viewport_info.clone());
        raw
    }

    fn flush_pending_textures(st: &mut ActiveRunner) {
        if st.pending_textures_delta.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut st.pending_textures_delta);
        for (id, image_delta) in &pending.set {
            st.painter.set_texture(*id, image_delta);
        }
        for id in pending.free {
            st.painter.free_texture(id);
        }
    }

    fn flush_and_trim_working_set(st: &mut ActiveRunner) {
        // Drop any cached frame computations before running one metadata-preserving empty
        // egui pass so queued `set_fonts(...)` (from `reset_fonts_for_sleep`) actually swaps
        // & drops the old `epaint::Fonts` and CPU glyph atlas without skewing `input.time`
        // or clobbering HiDPI `native_pixels_per_point`.
        st.egui_ctx.memory_mut(|m| m.caches = Default::default());
        let flush_input = Self::sleep_flush_input(st);
        let flush_out = {
            let _suppress = RepaintSuppressGuard::new(&st.suppress_repaint_cb);
            st.egui_ctx.run(flush_input, |_| {})
        };

        let delta = {
            let tex_mgr = st.egui_ctx.tex_manager();
            let mut tm = tex_mgr.write();
            tm.take_delta()
        };
        let has_tex_work = !flush_out.textures_delta.is_empty() || !delta.is_empty();

        // Only touch OpenGL if the context is currently active or pending texture frees exist
        // (avoids waking the GPU driver when transitioning Minimized -> Tray).
        if (st.gl_state.context_current || has_tex_work || !st.pending_textures_delta.is_empty())
            && st.gl_state.ensure_current()
        {
            Self::flush_pending_textures(st);
            for (id, image_delta) in &flush_out.textures_delta.set {
                st.painter.set_texture(*id, image_delta);
            }
            for id in flush_out.textures_delta.free {
                st.painter.free_texture(id);
            }
            for (id, image_delta) in &delta.set {
                st.painter.set_texture(*id, image_delta);
            }
            for id in delta.free {
                st.painter.free_texture(id);
            }
            let _ = crate::ui::glass_gl::release_gpu_resources(&st.gl_state.gl);
            let _ = crate::ui::ambient_gl::release_gpu_resources(&st.gl_state.gl);
            st.gl_state.suspend_for_sleep();
        } else if has_tex_work {
            merge_textures_delta(&mut st.pending_textures_delta, flush_out.textures_delta);
            merge_textures_delta(&mut st.pending_textures_delta, delta);
        }
        crate::platform::trim_process_memory();
    }

    fn enter_tray_mode(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        if should_skip_redundant_tray_hide(
            hidden.load(Ordering::Acquire),
            st.minimized_sleep,
            st.gl_state.is_wayland,
        ) {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        st.app.sync_headless_for_sleep();
        // On Wayland, `Window::set_visible(false)` is a no-op; minimizing the window
        // keeps it off-screen and lets compositor focus/resize events wake `minimized_sleep`
        // cleanly instead of leaving a visible window frozen with `window_hidden = true`.
        st.minimized_sleep = should_use_minimized_sleep_for_tray(st.gl_state.is_wayland);
        st.minimized_sleep_since = st.minimized_sleep.then(Instant::now);
        st.occluded = false;
        st.covered_by_foreground = false;
        hidden.store(true, Ordering::Release);
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;

        // Hide window first, release caches & trim RAM before parking at 0% CPU.
        #[cfg(target_os = "windows")]
        if let Ok(wh) = st.gl_state.window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                win_frameless::hide_to_tray(h.hwnd.get() as *mut std::ffi::c_void);
            }
        }
        #[cfg(not(target_os = "windows"))]
        if st.gl_state.is_wayland {
            st.gl_state.window.set_minimized(true);
        } else {
            st.gl_state.window.set_visible(false);
        }
        st.app.on_hide_to_tray(&st.egui_ctx, &st.gl_state.window);
        Self::flush_and_trim_working_set(st);
        let now = Instant::now();
        st.hidden_trim
            .on_enter_sleep(now, st.app.is_background_playback_active());
        if let Some(deadline) = st.hidden_trim.next_deadline() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn enter_minimized_sleep(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        if !st.first_frame_shown || st.minimized_sleep || hidden.load(Ordering::Acquire) {
            return;
        }
        st.app.sync_headless_for_sleep();
        st.minimized_sleep = true;
        st.minimized_sleep_since = Some(Instant::now());
        st.occluded = false;
        st.covered_by_foreground = false;
        hidden.store(true, Ordering::Release);
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;

        // Release GPU textures, heavy CJK fonts, and trim working set while keeping
        // the Taskbar button intact and routing track changes via HeadlessController.
        st.app.on_minimize_to_taskbar(&st.egui_ctx);
        Self::flush_and_trim_working_set(st);
        let now = Instant::now();
        st.hidden_trim
            .on_enter_sleep(now, st.app.is_background_playback_active());
        if let Some(deadline) = st.hidden_trim.next_deadline() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn raise_window_to_front(window: &Window) {
        #[cfg(target_os = "windows")]
        if let Ok(wh) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                win_frameless::restore_and_focus(h.hwnd.get() as *mut std::ffi::c_void);
            }
        }
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos_app::set_dock_icon_visible(true);
            crate::platform::macos_app::activate();
        }
        window.focus_window();
        window.request_user_attention(Some(UserAttentionType::Informational));
    }

    fn schedule_immediate_redraw(st: &mut ActiveRunner, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        st.next_repaint = Some(now);
        st.redraw_queued_at = Some(now);
        st.gl_state.window.request_redraw();
        if !event_loop.exiting() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + REDRAW_QUEUE_TIMEOUT));
        }
    }

    fn resume_visible_rendering(st: &mut ActiveRunner, event_loop: &ActiveEventLoop) {
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.hidden_trim.clear();
        if st.gl_state.ensure_current() {
            Self::flush_pending_textures(st);
            st.gl_state
                .ensure_surface_size(st.gl_state.window.inner_size());
        }
        Self::schedule_immediate_redraw(st, event_loop);
    }

    fn wake_from_minimized(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
        raise_window: bool,
    ) {
        if !st.minimized_sleep {
            return;
        }
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.hidden_trim.clear();
        st.last_smooth_lyrics_paint = None;
        hidden.store(false, Ordering::Release);
        if st.gl_state.ensure_current() {
            Self::flush_pending_textures(st);
        } else {
            eprintln!("[gl] Deferring surface resize until redraw after minimize wake");
        }
        st.app.on_restore_from_minimize();
        st.gl_state
            .ensure_surface_size(st.gl_state.window.inner_size());
        if raise_window {
            Self::raise_window_to_front(&st.gl_state.window);
        }
        Self::schedule_immediate_redraw(st, event_loop);
    }

    fn sync_maximized_state(st: &mut ActiveRunner) {
        let max =
            crate::platform::window_geometry::is_window_actually_maximized(&st.gl_state.window);
        if st.is_maximized != max {
            st.is_maximized = max;
            crate::ui::titlebar::set_window_maximized(max);
        }
    }

    fn restore_from_tray(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.hidden_trim.clear();
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;
        // Clear `hidden` and re-attach GL context BEFORE showing the native window so
        // Win32/X11/AppKit paint & focus events delivered during show never discard or miss GL.
        hidden.store(false, Ordering::Release);
        if st.gl_state.ensure_current() {
            Self::flush_pending_textures(st);
        } else {
            eprintln!("[gl] Deferring surface resize until redraw after tray restore");
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(wh) = st.gl_state.window.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    win_frameless::show_from_tray(
                        h.hwnd.get() as *mut std::ffi::c_void,
                        st.is_maximized,
                    );
                }
            }
            st.gl_state.window.focus_window();
        }
        #[cfg(not(target_os = "windows"))]
        {
            st.gl_state.window.set_visible(true);
            st.gl_state.window.set_minimized(false);
            if st.is_maximized {
                st.gl_state.window.set_maximized(true);
            }
            Self::raise_window_to_front(&st.gl_state.window);
        }
        st.app.on_restore_from_tray();
        st.gl_state
            .ensure_surface_size(st.gl_state.window.inner_size());
        Self::schedule_immediate_redraw(st, event_loop);
    }

    fn activate_and_focus_window(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        if st.minimized_sleep {
            st.gl_state.window.set_minimized(false);
            Self::wake_from_minimized(st, hidden, event_loop, true);
        } else if hidden.load(Ordering::Acquire) || st.gl_state.window.is_visible() == Some(false) {
            Self::restore_from_tray(st, hidden, event_loop);
        } else {
            #[cfg(target_os = "windows")]
            if let Ok(wh) = st.gl_state.window.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    win_frameless::show_from_tray(
                        h.hwnd.get() as *mut std::ffi::c_void,
                        st.is_maximized,
                    );
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                st.gl_state.window.set_visible(true);
                st.gl_state.window.set_minimized(false);
                Self::raise_window_to_front(&st.gl_state.window);
            }
            st.gl_state.window.focus_window();
            st.last_smooth_lyrics_paint = None;
            Self::resume_visible_rendering(st, event_loop);
        }
    }

    fn paint_frame(st: &mut ActiveRunner, hidden: &Arc<AtomicBool>, event_loop: &ActiveEventLoop) {
        st.redraw_queued_at = None;
        if hidden.load(Ordering::Acquire) {
            return;
        }
        if st.app.explicit_quit_requested() {
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }
        let gl_ready = st.gl_state.ensure_current();
        if gl_ready {
            Self::flush_pending_textures(st);
        }

        let win = &st.gl_state.window;
        #[cfg(target_os = "windows")]
        if let Ok(wh) = win.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
                let hwnd = h.hwnd.get() as *mut std::ffi::c_void;
                if unsafe { IsZoomed(hwnd) != 0 } && !st.is_maximized {
                    st.is_maximized = true;
                    crate::ui::titlebar::set_window_maximized(true);
                }
            }
        }
        egui_winit::update_viewport_info(&mut st.viewport_info, &st.egui_ctx, win, false);
        #[cfg(target_os = "windows")]
        if let Ok(wh) = win.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                if win_frameless::is_foreground_window(h.hwnd.get() as *mut std::ffi::c_void) {
                    st.viewport_info.focused = Some(true);
                    st.covered_by_foreground = false;
                }
            }
        }
        st.viewport_info.maximized = Some(st.is_maximized);
        let pass_start = Instant::now();
        // Any already-due repaint deadline is being serviced by this exact pass; clearing it
        // prevents a `CursorMoved` queued between `request_redraw()` and `RedrawRequested`
        // from retaining a stale `<= pass_start` timestamp that bypasses the 60 Hz hover cap.
        if st.next_repaint.is_some_and(|prev| prev <= pass_start) {
            st.next_repaint = None;
        }
        let mut raw_input = st.egui_winit.take_egui_input(win);
        let hover_only_input = st.held_mouse_buttons == 0
            && !raw_input.events.is_empty()
            && raw_input
                .events
                .iter()
                .all(|ev| matches!(ev, egui::Event::PointerMoved(_)));
        raw_input
            .viewports
            .insert(ViewportId::ROOT, st.viewport_info.clone());

        // Suppress redundant UI-thread repaint proxy wakes during `egui_ctx.run`:
        // `full_output.viewport_output` already carries the authoritative `repaint_delay`,
        // while background threads (`thread::current().id() != ui_thread_id`) still wake normally.
        let full_output = {
            let _suppress = RepaintSuppressGuard::new(&st.suppress_repaint_cb);
            st.egui_ctx.run(raw_input, |ctx| {
                st.app.update(ctx, win);
            })
        };

        let egui::FullOutput {
            platform_output,
            textures_delta,
            shapes,
            pixels_per_point,
            viewport_output,
        } = full_output;

        st.egui_winit.handle_platform_output(win, platform_output);

        let mut close_cmd = false;
        let mut cancel_close = false;
        let mut actions_requested: Vec<ActionRequested> = Vec::new();
        let gpu_occluded = Self::is_gpu_occluded(st);
        let active_ui_anim = st.app.wants_smooth_ui_animation();
        for (
            _,
            ViewportOutput {
                commands,
                repaint_delay,
                ..
            },
        ) in viewport_output
        {
            if !hidden.load(Ordering::Acquire) {
                if let Some(delay) = covered_aware_repaint_delay(
                    repaint_delay,
                    st.occluded,
                    st.covered_by_foreground,
                ) {
                    let now = Instant::now();
                    let when = clamp_non_blocking_swap_deadline(
                        viewport_repaint_deadline(
                            delay,
                            hover_only_input,
                            active_ui_anim,
                            pass_start,
                            now,
                        ),
                        pass_start,
                        now,
                        st.gl_state.is_wayland,
                    );
                    match st.next_repaint {
                        None => st.next_repaint = Some(when),
                        Some(prev) if when < prev => st.next_repaint = Some(when),
                        _ => {}
                    }
                }
            }
            // Flush pending standard commands BEFORE each Minimized/Maximized transition so
            // command sequences stay strictly FIFO (e.g., Miniplayer enter runs Maximized(false)
            // before InnerSize/OuterPosition, while Miniplayer exit runs InnerSize/OuterPosition
            // on the original monitor BEFORE Maximized(true)).
            let mut pending = Vec::with_capacity(commands.len());
            for cmd in commands {
                match cmd {
                    ViewportCommand::Close => close_cmd = true,
                    ViewportCommand::CancelClose => cancel_close = true,
                    ViewportCommand::Minimized(true) => {
                        if !pending.is_empty() {
                            egui_winit::process_viewport_commands(
                                &st.egui_ctx,
                                &mut st.viewport_info,
                                std::mem::take(&mut pending),
                                win,
                                &mut actions_requested,
                            );
                        }
                        #[cfg(target_os = "windows")]
                        {
                            if let Ok(wh) = win.window_handle() {
                                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                                    win_frameless::minimize(h.hwnd.get() as *mut std::ffi::c_void);
                                }
                            }
                        }
                        #[cfg(not(target_os = "windows"))]
                        win.set_minimized(true);
                    }
                    ViewportCommand::Maximized(want_max) => {
                        if !pending.is_empty() {
                            egui_winit::process_viewport_commands(
                                &st.egui_ctx,
                                &mut st.viewport_info,
                                std::mem::take(&mut pending),
                                win,
                                &mut actions_requested,
                            );
                        }
                        #[cfg(target_os = "windows")]
                        if let Ok(wh) = win.window_handle() {
                            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                                let hwnd = h.hwnd.get() as *mut std::ffi::c_void;
                                win_frameless::set_maximized(hwnd, want_max);
                                let actual_max = win_frameless::is_maximized(hwnd);
                                st.is_maximized = actual_max;
                                crate::ui::titlebar::set_window_maximized(actual_max);
                                st.next_repaint = Some(Instant::now());
                            }
                        }
                        #[cfg(not(target_os = "windows"))]
                        {
                            win.set_maximized(want_max);
                            st.is_maximized = want_max;
                            crate::ui::titlebar::set_window_maximized(want_max);
                        }
                    }
                    other => pending.push(other),
                }
            }
            if !pending.is_empty() {
                egui_winit::process_viewport_commands(
                    &st.egui_ctx,
                    &mut st.viewport_info,
                    pending,
                    win,
                    &mut actions_requested,
                );
            }
            st.viewport_info.maximized = Some(st.is_maximized);
        }
        st.viewport_info.events.clear();

        for action in actions_requested {
            match action {
                ActionRequested::Cut => {
                    st.egui_winit.egui_input_mut().events.push(egui::Event::Cut);
                }
                ActionRequested::Copy => {
                    st.egui_winit
                        .egui_input_mut()
                        .events
                        .push(egui::Event::Copy);
                }
                ActionRequested::Paste => {
                    if let Some(text) = st.egui_winit.clipboard_text() {
                        let norm = text.replace("\r\n", "\n");
                        if !norm.is_empty() {
                            st.egui_winit
                                .egui_input_mut()
                                .events
                                .push(egui::Event::Paste(norm));
                        }
                    }
                }
                ActionRequested::Screenshot(user_data) => {
                    let dims: [u32; 2] = win.inner_size().into();
                    let image = st.painter.read_screen_rgba(dims);
                    st.egui_winit
                        .egui_input_mut()
                        .events
                        .push(egui::Event::Screenshot {
                            viewport_id: ViewportId::ROOT,
                            user_data,
                            image: Arc::new(image),
                        });
                }
            }
        }

        if st.app.take_hide_request()
            || (close_cmd
                && !cancel_close
                && st.app.should_close_to_tray()
                && !st.app.explicit_quit_requested())
        {
            // Commit only the primary font-atlas delta before hiding so egui's
            // glyph cache stays in sync after tray restore without uploading
            // transient artwork/icon textures that `on_hide_to_tray` immediately frees.
            if gl_ready {
                for (id, image_delta) in &textures_delta.set {
                    if *id == egui::TextureId::default() {
                        st.painter.set_texture(*id, image_delta);
                    }
                }
                for &id in &textures_delta.free {
                    st.painter.free_texture(id);
                }
            } else {
                let mut preserved = egui::TexturesDelta::default();
                for (id, image_delta) in textures_delta.set {
                    if id == egui::TextureId::default() {
                        preserved.set.push((id, image_delta));
                    }
                }
                preserved.free = textures_delta.free;
                if !preserved.is_empty() {
                    merge_textures_delta(&mut st.pending_textures_delta, preserved);
                }
            }
            Self::enter_tray_mode(st, hidden, event_loop);
            return;
        }

        if close_cmd && !cancel_close {
            if gl_ready {
                for &id in &textures_delta.free {
                    st.painter.free_texture(id);
                }
            }
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        let phys_size = win.inner_size();
        let is_minimized = win.is_minimized() == Some(true);
        let dims: [u32; 2] = phys_size.into();
        if gl_ready && !gpu_occluded && dims[0] > 0 && dims[1] > 0 && !is_minimized {
            // Capture frame start BEFORE tessellation/swap so blocking VSync swaps on 60 Hz
            // displays never miss the next refresh (16.67ms >= 16ms -> stays at full 60 FPS),
            // while high-refresh displays (144-240 Hz, 4-7ms swaps) still wait until 16ms/33ms.
            let frame_start = Instant::now();
            st.last_paint_at = Some(frame_start);
            st.gl_state.ensure_surface_size(phys_size);
            let mut released_disabled_gl = false;
            let glass_frame_id = if crate::ui::glass_gl::should_use_shader() {
                Some(crate::ui::glass_gl::begin_frame())
            } else {
                released_disabled_gl |= crate::ui::glass_gl::release_gpu_resources(&st.gl_state.gl);
                None
            };
            let ambient_frame_id = crate::ui::ambient_gl::begin_frame();
            if !crate::ui::theme::backdrop_effects_enabled() {
                released_disabled_gl |=
                    crate::ui::ambient_gl::release_gpu_resources(&st.gl_state.gl);
            }
            if released_disabled_gl {
                unsafe {
                    st.gl_state.gl.finish();
                }
                crate::platform::trim_process_memory();
            }
            let clipped = st.egui_ctx.tessellate(shapes, pixels_per_point);
            st.painter.clear(dims, [0.03, 0.03, 0.05, 1.0]);
            st.painter
                .paint_and_update_textures(dims, pixels_per_point, &clipped, &textures_delta);
            let fbos_released = glass_frame_id.is_some_and(|fid| {
                crate::ui::glass_gl::release_unused_fbos(
                    &st.gl_state.gl,
                    fid,
                    GLASS_FBO_IDLE_RELEASE_FRAMES,
                )
            });
            let ambient_released = crate::ui::ambient_gl::release_unused_gpu_resources(
                &st.gl_state.gl,
                ambient_frame_id,
                AMBIENT_GPU_IDLE_RELEASE_FRAMES,
            );
            st.gl_state.swap_buffers();
            let gpu_released = fbos_released || ambient_released;
            let app_trim = st.app.take_post_paint_trim_request();
            if (gpu_released || app_trim) && !st.app.wants_smooth_lyrics_pacing() && !active_ui_anim
            {
                crate::platform::trim_process_memory();
            } else if gpu_released {
                // Retain GPU-release cleanup until active animations settle instead of dropping it.
                let deferred = Instant::now() + Duration::from_millis(250);
                st.startup_trim_at = Some(
                    st.startup_trim_at
                        .map_or(deferred, |prev| prev.min(deferred)),
                );
            }

            if !hidden.load(Ordering::Acquire)
                && !gpu_occluded
                && !is_minimized
                && st.app.wants_smooth_lyrics_pacing()
            {
                st.last_smooth_lyrics_paint = Some(frame_start);
            } else {
                st.last_smooth_lyrics_paint = None;
            }

            if !st.first_frame_shown {
                st.first_frame_shown = true;
                st.startup_trim_at = Some(Instant::now() + STARTUP_TRIM_DELAY);
                st.gl_state.window.set_visible(true);
            }

            #[cfg(feature = "demo-capture")]
            {
                st.frame_count += 1;
                if !st.screenshot_saved && st.frame_count >= 4 {
                    if let Ok(path) = std::env::var("EFRAME_SCREENSHOT_TO") {
                        st.screenshot_saved = true;
                        let img = st.painter.read_screen_rgba(dims);
                        let mut raw = Vec::with_capacity(img.pixels.len() * 4);
                        for px in img.pixels {
                            raw.push(px.r());
                            raw.push(px.g());
                            raw.push(px.b());
                            raw.push(px.a());
                        }
                        let _ = image::save_buffer(
                            &path,
                            &raw,
                            img.size[0] as u32,
                            img.size[1] as u32,
                            image::ColorType::Rgba8,
                        );
                        Self::shutdown_once(st);
                        st.gl_state.release_context();
                        event_loop.exit();
                    }
                }
            }
        } else if gl_ready {
            // Preserve texture uploads (artwork, font atlas updates) produced during
            // occluded non-GPU frames so un-occluding never renders missing textures/glyphs.
            for (id, image_delta) in &textures_delta.set {
                st.painter.set_texture(*id, image_delta);
            }
            for &id in &textures_delta.free {
                st.painter.free_texture(id);
            }
        } else {
            if !textures_delta.is_empty() {
                merge_textures_delta(&mut st.pending_textures_delta, textures_delta);
            }
            if !hidden.load(Ordering::Acquire)
                && !gpu_occluded
                && dims[0] > 0
                && dims[1] > 0
                && !is_minimized
            {
                let retry_at = Instant::now() + Duration::from_millis(50);
                st.next_repaint = Some(st.next_repaint.map_or(retry_at, |prev| prev.min(retry_at)));
            }
        }
    }
}

impl ApplicationHandler<RunnerEvent> for MotlyRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let mut gl_state = match GlState::create(event_loop, &mut self.cfg) {
            Ok(s) => s,
            Err(err) => {
                self.startup_error = Some(err);
                event_loop.exit();
                return;
            }
        };

        let painter = match egui_glow::Painter::new(gl_state.gl.clone(), "", None, true) {
            Ok(p) => p,
            Err(err) => {
                self.startup_error = Some(format!("egui_glow::Painter::new failed: {err}"));
                event_loop.exit();
                return;
            }
        };
        let _ = crate::ui::glass_gl::probe_gpu_support(&gl_state.gl);

        let egui_ctx = egui::Context::default();
        let max_tex = cap_ui_texture_side(painter.max_texture_side());
        let egui_winit = egui_winit::State::new(
            egui_ctx.clone(),
            ViewportId::ROOT,
            event_loop,
            Some(gl_state.window.scale_factor() as f32),
            event_loop.system_theme(),
            Some(max_tex),
        );

        let mut viewport_info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut viewport_info, &egui_ctx, &gl_state.window, true);
        let ppp = egui_winit::pixels_per_point(&egui_ctx, &gl_state.window);
        egui_ctx.input_mut(|i| {
            i.pixels_per_point = ppp;
            i.raw
                .viewports
                .insert(ViewportId::ROOT, viewport_info.clone());
        });

        let proxy_repaint = self.proxy.clone();
        let hidden_repaint = self.window_hidden.clone();
        let suppress_repaint_cb = Arc::new(AtomicBool::new(false));
        let suppress_cb = suppress_repaint_cb.clone();
        let ui_thread_id = std::thread::current().id();
        egui_ctx.set_request_repaint_callback(move |info| {
            if !hidden_repaint.load(Ordering::Acquire)
                && !(std::thread::current().id() == ui_thread_id
                    && suppress_cb.load(Ordering::Acquire))
            {
                let when = Instant::now() + info.delay;
                let _ = proxy_repaint.send_event(RunnerEvent::RequestRepaint(when));
            }
        });

        let tray_proxy = self.proxy.clone();
        let wake_tray: TrayWakeFn = Arc::new(move |intent| {
            let _ = tray_proxy.send_event(RunnerEvent::WakeFromTray(intent));
        });
        let sync_proxy = self.proxy.clone();
        let sync_tray: TraySyncFn = Arc::new(move |track, playing| {
            let _ = sync_proxy.send_event(RunnerEvent::SyncTray { track, playing });
        });
        let trim_proxy = self.proxy.clone();
        let trim_hidden = self.window_hidden.clone();
        let schedule_hidden_trim: HiddenTrimFn = Arc::new(move |delay| {
            if trim_hidden.load(Ordering::Acquire) {
                let _ = trim_proxy.send_event(RunnerEvent::ScheduleHiddenTrim(delay));
            }
        });

        let factory = self.factory.take().expect("AppFactory called once");
        let mut app = factory(&egui_ctx, &gl_state.window, wake_tray, sync_tray);
        app.attach_hidden_trim(schedule_hidden_trim);

        // Clear framebuffer to dark obsidian and swap once BEFORE showing to eliminate white flash.
        let init_dims: [u32; 2] = gl_state.window.inner_size().into();
        if init_dims[0] > 0 && init_dims[1] > 0 {
            painter.clear(init_dims, [0.03, 0.03, 0.05, 1.0]);
            gl_state.swap_buffers();
        }
        gl_state.window.set_visible(true);
        let mut initial_maximized = false;
        #[cfg(target_os = "windows")]
        if self.cfg.maximized {
            if let Ok(wh) = gl_state.window.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    let hwnd = h.hwnd.get() as *mut std::ffi::c_void;
                    win_frameless::set_maximized(hwnd, true);
                    initial_maximized = win_frameless::is_maximized(hwnd);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        if self.cfg.maximized || gl_state.window.is_maximized() {
            initial_maximized = true;
        }
        if initial_maximized {
            crate::ui::titlebar::set_window_maximized(true);
        }
        gl_state.window.request_redraw();

        self.state = Some(ActiveRunner {
            painter,
            gl_state,
            egui_ctx,
            egui_winit,
            viewport_info,
            app,
            pending_textures_delta: egui::TexturesDelta::default(),
            next_repaint: Some(Instant::now()),
            startup_trim_at: None,
            hidden_trim: HiddenTrimSchedule::default(),
            redraw_queued_at: Some(Instant::now()),
            last_paint_at: None,
            last_smooth_lyrics_paint: None,
            held_mouse_buttons: 0,
            first_frame_shown: false,
            is_maximized: initial_maximized,
            minimized_sleep: false,
            minimized_sleep_since: None,
            occluded: false,
            covered_by_foreground: false,
            #[cfg(target_os = "windows")]
            last_cover_check: Instant::now(),
            shutdown_done: false,
            suppress_repaint_cb,
            #[cfg(feature = "demo-capture")]
            frame_count: 0,
            #[cfg(feature = "demo-capture")]
            screenshot_saved: false,
        });
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        if self.window_hidden.load(Ordering::Acquire) {
            st.next_repaint = None;
            st.redraw_queued_at = None;
            return;
        }
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            let now = Instant::now();
            let focused = st.gl_state.window.has_focus();
            if focused {
                st.covered_by_foreground = false;
                if st.occluded {
                    st.occluded = false;
                    st.redraw_queued_at = None;
                    st.next_repaint = Some(now);
                }
            } else if should_poll_windows_cover_state(
                focused,
                st.app.wants_smooth_lyrics_pacing(),
                st.next_repaint.is_some(),
                st.covered_by_foreground,
            ) && Self::refresh_windows_cover_state(st, now)
            {
                st.next_repaint = Some(now);
                st.redraw_queued_at = None;
            }
            let trim_only = st
                .startup_trim_at
                .is_some_and(|t| t <= now + Duration::from_millis(5))
                && st
                    .next_repaint
                    .is_none_or(|r| r > now + Duration::from_millis(5))
                && st.redraw_queued_at.is_none()
                && !st.app.wants_smooth_lyrics_pacing();
            if !trim_only {
                if Self::is_gpu_occluded(st) {
                    // Occluded / fully covered windows skip GPU frames: only step non-GPU
                    // state if a repaint was explicitly armed (e.g. audio auto-advance).
                    if st.occluded && st.next_repaint.is_none() {
                        st.next_repaint = Some(now);
                    }
                } else if st.app.wants_smooth_lyrics_pacing() {
                    let due_at = smooth_lyrics_next_due(st.last_smooth_lyrics_paint, focused, now);
                    if now >= due_at
                        && !is_redraw_pending_within(
                            st.redraw_queued_at,
                            now,
                            SMOOTH_LYRICS_WATCHDOG,
                        )
                    {
                        st.next_repaint = None;
                        st.redraw_queued_at = Some(now);
                        st.gl_state.window.request_redraw();
                    }
                } else {
                    st.next_repaint = None;
                    if !is_redraw_pending_within(st.redraw_queued_at, now, REDRAW_QUEUE_TIMEOUT) {
                        st.redraw_queued_at = Some(now);
                        st.gl_state.window.request_redraw();
                    }
                }
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: RunnerEvent) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        match event {
            RunnerEvent::RequestRepaint(when) => {
                if self.window_hidden.load(Ordering::Acquire) {
                    return;
                }
                match st.next_repaint {
                    None => st.next_repaint = Some(when),
                    Some(prev) if when < prev => st.next_repaint = Some(when),
                    _ => {}
                }
            }
            RunnerEvent::WakeFromTray(intent) => {
                let currently_hidden = self.window_hidden.load(Ordering::Acquire);
                match classify_tray_wake(intent, st.app.explicit_quit_requested(), currently_hidden)
                {
                    TrayWakeOutcome::Quit => {
                        Self::shutdown_once(st);
                        event_loop.exit();
                    }
                    TrayWakeOutcome::HideToTray => {
                        Self::enter_tray_mode(st, &self.window_hidden, event_loop);
                    }
                    TrayWakeOutcome::ShowWindow => {
                        Self::activate_and_focus_window(st, &self.window_hidden, event_loop);
                    }
                    TrayWakeOutcome::PumpVisibleUi => {
                        if st.gl_state.is_wayland || !Self::is_gpu_occluded(st) {
                            Self::resume_visible_rendering(st, event_loop);
                        } else {
                            st.next_repaint = Some(Instant::now());
                        }
                    }
                    TrayWakeOutcome::Ignore => {}
                }
            }
            RunnerEvent::SyncTray { track, playing } => {
                let meta = track.as_ref().map(|(t, a)| (t.as_str(), a.as_str()));
                st.app.on_headless_tray_sync(meta, playing);
                if self.window_hidden.load(Ordering::Acquire) {
                    st.hidden_trim.on_tray_sync(Instant::now(), playing);
                }
            }
            RunnerEvent::ScheduleHiddenTrim(delay) => {
                if self.window_hidden.load(Ordering::Acquire) {
                    st.hidden_trim.schedule_after_burst(Instant::now(), delay);
                }
            }
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if self.window_hidden.load(Ordering::Acquire) {
            return;
        }
        if let DeviceEvent::MouseMotion { delta } = event {
            if let Some(st) = self.state.as_mut() {
                if st.gl_state.window.has_focus() {
                    st.egui_winit.on_mouse_motion(delta);
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(st) = self.state.as_mut() else {
            return;
        };

        if matches!(event, WindowEvent::Destroyed) {
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        if matches!(event, WindowEvent::CloseRequested) {
            if st.app.should_close_to_tray() && !st.app.explicit_quit_requested() {
                Self::enter_tray_mode(st, &self.window_hidden, event_loop);
            } else {
                Self::shutdown_once(st);
                event_loop.exit();
            }
            return;
        }

        // Wake smoothly from taskbar minimize before checking `window_hidden`.
        let is_minimized = st.gl_state.window.is_minimized();
        let restore_trigger = classify_window_restore_event(&event, is_minimized);
        if st.minimized_sleep {
            let elapsed = st
                .minimized_sleep_since
                .map_or(WAYLAND_MINIMIZE_SETTLE_GRACE, |t| t.elapsed());
            let wake = should_wake_from_minimized_sleep(
                &event,
                is_minimized,
                st.gl_state.is_wayland,
                elapsed,
            );
            if wake {
                let raise_window = !matches!(event, WindowEvent::Focused(true));
                Self::wake_from_minimized(st, &self.window_hidden, event_loop, raise_window);
            } else {
                return;
            }
        }

        // Critical: while hidden in System Tray, ignore ALL focus/move/occlusion/redraw events!
        if self.window_hidden.load(Ordering::Acquire) {
            return;
        }

        if let WindowEvent::Occluded(occ) = event {
            if occ {
                st.occluded = true;
                st.redraw_queued_at = None;
                st.last_smooth_lyrics_paint = None;
                // Drop future periodic animation timers while occluded, but preserve
                // any already-due non-GPU wakeup (e.g. `AudioEnded` just arrived).
                if st.next_repaint.is_some_and(|t| t > Instant::now()) {
                    st.next_repaint = None;
                }
                if st.next_repaint.is_none() {
                    event_loop.set_control_flow(ControlFlow::Wait);
                }
                return;
            }
            Self::resume_visible_rendering(st, event_loop);
            return;
        }

        if matches!(event, WindowEvent::Focused(true)) {
            st.gl_state.window.request_user_attention(None);
            if is_minimized != Some(true) {
                Self::resume_visible_rendering(st, event_loop);
            }
        } else if matches!(restore_trigger, WindowRestoreTrigger::InputWhileParked)
            && (st.occluded || st.covered_by_foreground)
        {
            Self::resume_visible_rendering(st, event_loop);
        }

        #[cfg(target_os = "linux")]
        let event = match event {
            WindowEvent::MouseWheel {
                device_id,
                delta,
                phase,
            } => WindowEvent::MouseWheel {
                device_id,
                delta: scale_mouse_scroll_delta(delta, true),
                phase,
            },
            other => other,
        };

        if let WindowEvent::Resized(size) = &event {
            if (size.width == 0 && size.height == 0) || is_minimized == Some(true) {
                Self::enter_minimized_sleep(st, &self.window_hidden, event_loop);
                return;
            }
            if size.width > 0 && size.height > 0 {
                st.minimized_sleep = false;
                st.minimized_sleep_since = None;
                st.occluded = false;
                st.covered_by_foreground = false;
                st.hidden_trim.clear();
                if st.gl_state.ensure_current() {
                    Self::flush_pending_textures(st);
                }
                st.gl_state.resize(*size);
                Self::sync_maximized_state(st);
                Self::schedule_immediate_redraw(st, event_loop);
            }
        }

        if matches!(event, WindowEvent::RedrawRequested) {
            if st.covered_by_foreground {
                let _ = Self::refresh_windows_cover_state_force(st, Instant::now());
            }
            Self::paint_frame(st, &self.window_hidden, event_loop);
            return;
        }

        match &event {
            WindowEvent::MouseInput { button, state, .. } => {
                st.held_mouse_buttons =
                    update_held_mouse_buttons(st.held_mouse_buttons, *button, *state);
            }
            WindowEvent::Focused(false) => {
                st.held_mouse_buttons = 0;
            }
            _ => {}
        }

        let is_scale_changed = matches!(event, WindowEvent::ScaleFactorChanged { .. });
        let is_cursor_moved = matches!(event, WindowEvent::CursorMoved { .. });
        let resp = st.egui_winit.on_window_event(&st.gl_state.window, &event);
        if is_scale_changed {
            let inner = st.gl_state.window.inner_size();
            Self::sync_maximized_state(st);
            if inner.width > 0 && inner.height > 0 && is_minimized != Some(true) {
                Self::resume_visible_rendering(st, event_loop);
            }
        } else if resp.repaint && !st.occluded && is_minimized != Some(true) {
            let now = Instant::now();
            let due = if is_cursor_moved {
                cursor_move_repaint_deadline(
                    st.last_paint_at,
                    st.held_mouse_buttons != 0 || st.app.wants_smooth_ui_animation(),
                    now,
                )
            } else {
                now
            };
            st.next_repaint = Some(st.next_repaint.map_or(due, |cur| cur.min(due)));
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(st) = self.state.as_mut() else {
            return;
        };

        if st.app.explicit_quit_requested() {
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        if !self.window_hidden.load(Ordering::Acquire)
            && st.gl_state.window.is_minimized() == Some(true)
        {
            Self::enter_minimized_sleep(st, &self.window_hidden, event_loop);
            return;
        }

        if self.window_hidden.load(Ordering::Acquire)
            || st.gl_state.window.is_minimized() == Some(true)
        {
            st.next_repaint = None;
            st.redraw_queued_at = None;
            let now = Instant::now();
            if st.hidden_trim.poll_due(now) {
                // Zero OpenGL calls while hidden/minimized (context stays detached so the GPU
                // driver never re-enters or faults private pages back into RAM).
                crate::platform::trim_process_memory();
            }
            if let Some(deadline) = st.hidden_trim.next_deadline() {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            } else {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            return;
        }

        let now = Instant::now();
        let occluded = Self::is_gpu_occluded(st);
        let active_ui_anim = st.app.wants_smooth_ui_animation() && !occluded;
        let smooth_lyrics_visible = st.app.wants_smooth_lyrics_pacing() && !occluded;
        if let Some(trim_at) = st.startup_trim_at {
            if now >= trim_at {
                if active_ui_anim || smooth_lyrics_visible {
                    // Defer past active visible animations so we never stall mid-slide
                    // AND never leave an expired `<= now` deadline in `compute_wait_deadline`.
                    st.startup_trim_at = Some(now + Duration::from_millis(250));
                } else {
                    st.startup_trim_at = None;
                    crate::platform::trim_process_memory();
                }
            }
        }

        let focused = st.gl_state.window.has_focus();
        if st.app.wants_smooth_lyrics_pacing() {
            if focused {
                st.covered_by_foreground = false;
                if st.occluded {
                    st.occluded = false;
                    st.redraw_queued_at = None;
                    st.next_repaint = Some(now);
                }
            } else {
                let _ = Self::refresh_windows_cover_state(st, now);
            }
            if !Self::is_gpu_occluded(st) {
                st.next_repaint = None;
                let due_at = smooth_lyrics_next_due(st.last_smooth_lyrics_paint, focused, now);
                if now >= due_at {
                    if !is_redraw_pending_within(st.redraw_queued_at, now, SMOOTH_LYRICS_WATCHDOG) {
                        st.redraw_queued_at = Some(now);
                        st.gl_state.window.request_redraw();
                    }
                    if !event_loop.exiting() {
                        // Self-healing watchdog (never `ControlFlow::Poll`) capped at 60 FPS
                        // focused / 30 FPS unfocused while synced Lyrics playback is visible.
                        let watchdog = st
                            .redraw_queued_at
                            .map_or(now + SMOOTH_LYRICS_WATCHDOG, |t| t + SMOOTH_LYRICS_WATCHDOG);
                        event_loop.set_control_flow(ControlFlow::WaitUntil(
                            watchdog.max(now + Duration::from_millis(8)),
                        ));
                    }
                } else if !event_loop.exiting() {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(due_at));
                }
                return;
            }
            // Fully covered / occluded while playing Lyrics: skip GPU work and wake lightly
            // (~3 Hz) so closing a maximized window (e.g. Task Manager) resumes immediately.
            st.redraw_queued_at = None;
            st.last_smooth_lyrics_paint = None;
            if st.next_repaint.is_some_and(|w| w <= now) {
                st.next_repaint = None;
                Self::paint_frame(st, &self.window_hidden, event_loop);
            }
            if !event_loop.exiting() {
                #[cfg(target_os = "windows")]
                let cover_tick = Some(now + COVER_RECHECK_INTERVAL);
                #[cfg(not(target_os = "windows"))]
                let cover_tick: Option<Instant> = None;
                let target = compute_wait_deadline(
                    st.next_repaint,
                    st.startup_trim_at,
                    cover_tick,
                    false,
                    now,
                );
                if let Some(deadline) = target {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                } else {
                    event_loop.set_control_flow(ControlFlow::Wait);
                }
            }
            return;
        }
        st.last_smooth_lyrics_paint = None;
        if focused {
            st.covered_by_foreground = false;
            if st.occluded {
                st.occluded = false;
                st.redraw_queued_at = None;
                st.next_repaint = Some(now);
            }
        } else if should_poll_windows_cover_state(
            focused,
            false,
            st.next_repaint.is_some(),
            st.covered_by_foreground,
        ) && Self::refresh_windows_cover_state(st, now)
        {
            st.next_repaint = Some(now);
            st.redraw_queued_at = None;
        }

        let redraw_timeout = if active_ui_anim {
            SMOOTH_LYRICS_WATCHDOG
        } else {
            REDRAW_QUEUE_TIMEOUT
        };

        // Self-heal any dropped/coalesced `RDW_INTERNALPAINT` after DWM / elevated window teardown.
        if let Some(queued_at) = st.redraw_queued_at {
            if !Self::is_gpu_occluded(st)
                && !is_redraw_pending_within(Some(queued_at), now, redraw_timeout)
            {
                st.redraw_queued_at = Some(now);
                st.gl_state.window.request_redraw();
            }
        }

        if let Some(when) = st.next_repaint {
            if when <= now {
                st.next_repaint = None;
                if Self::is_gpu_occluded(st) {
                    // Occluded or fully covered windows skip GPU work: step non-GPU
                    // state (audio track advance, OAuth completion, tray sync) and park again.
                    st.redraw_queued_at = None;
                    Self::paint_frame(st, &self.window_hidden, event_loop);
                } else if !is_redraw_pending_within(st.redraw_queued_at, now, redraw_timeout) {
                    st.redraw_queued_at = Some(now);
                    st.gl_state.window.request_redraw();
                }
                if !event_loop.exiting() {
                    let redraw_watchdog = st.redraw_queued_at.map(|t| t + redraw_timeout);
                    let aux = compute_aux_deadline(
                        redraw_watchdog,
                        st.covered_by_foreground,
                        st.next_repaint.is_some(),
                        now,
                    );
                    if let Some(target) = compute_wait_deadline(
                        st.next_repaint,
                        st.startup_trim_at,
                        aux,
                        active_ui_anim && !st.gl_state.is_wayland,
                        now,
                    ) {
                        event_loop.set_control_flow(ControlFlow::WaitUntil(target));
                    } else {
                        event_loop.set_control_flow(ControlFlow::Wait);
                    }
                }
                return;
            }
        }

        let redraw_watchdog = st.redraw_queued_at.map(|t| t + redraw_timeout);
        let aux = compute_aux_deadline(
            redraw_watchdog,
            st.covered_by_foreground,
            st.next_repaint.is_some(),
            now,
        );
        if let Some(target) = compute_wait_deadline(
            st.next_repaint,
            st.startup_trim_at,
            aux,
            active_ui_anim && !st.gl_state.is_wayland,
            now,
        ) {
            event_loop.set_control_flow(ControlFlow::WaitUntil(target));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(mut st) = self.state.take() {
            Self::shutdown_once(&mut st);
            st.gl_state.release_context();
        }
    }
}

pub fn run_native_app(
    cfg: NativeWindowConfig,
    window_hidden: Arc<AtomicBool>,
    activate_slot: Option<crate::platform::ActivateSlot>,
    factory: AppFactory,
) -> Result<(), String> {
    let event_loop = EventLoop::<RunnerEvent>::with_user_event()
        .build()
        .map_err(|e| format!("Failed to create event loop: {e}"))?;
    let proxy = event_loop.create_proxy();
    if let Some(slot) = activate_slot {
        let act_proxy = proxy.clone();
        slot.attach(Arc::new(move || {
            let _ = act_proxy.send_event(RunnerEvent::WakeFromTray(TrayWakeIntent::Show));
        }));
    }

    let mut runner = MotlyRunner {
        cfg,
        factory: Some(factory),
        proxy,
        window_hidden,
        state: None,
        startup_error: None,
    };

    event_loop
        .run_app(&mut runner)
        .map_err(|e| format!("Event loop error: {e}"))?;

    if let Some(err) = runner.startup_error {
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_deadline_picks_earliest_and_clamps_minimum_gap() {
        let now = Instant::now();
        assert_eq!(compute_wait_deadline(None, None, None, false, now), None);

        let trim = now + Duration::from_secs(4);
        assert_eq!(
            compute_wait_deadline(None, Some(trim), None, false, now),
            Some(trim)
        );

        let repaint = now + Duration::from_millis(250);
        assert_eq!(
            compute_wait_deadline(Some(repaint), Some(trim), None, false, now),
            Some(repaint)
        );

        let trim_soon = now + Duration::from_millis(20);
        assert_eq!(
            compute_wait_deadline(Some(repaint), Some(trim_soon), None, false, now),
            Some(trim_soon)
        );

        // Pending redraw watchdog prevents infinite Wait if a WM_PAINT is dropped
        let watchdog = now + REDRAW_QUEUE_TIMEOUT;
        assert_eq!(
            compute_wait_deadline(None, Some(trim), Some(watchdog), false, now),
            Some(watchdog)
        );

        // Idle mode preserves the 8ms sleep floor; active UI animation honors exact short deadlines.
        let near = now + Duration::from_millis(2);
        assert_eq!(
            compute_wait_deadline(Some(near), None, None, false, now),
            Some(now + Duration::from_millis(8))
        );
        assert_eq!(
            compute_wait_deadline(Some(near), None, None, true, now),
            Some(near)
        );

        // Tiny sub-8ms timer is clamped so the event loop never hot-spins.
        let tiny = now + Duration::from_millis(1);
        let clamped = compute_wait_deadline(Some(tiny), None, None, false, now).unwrap();
        assert!(clamped >= now + Duration::from_millis(8));
    }

    #[test]
    fn redraw_pending_expires_so_dropped_redraw_never_stalls_restore() {
        let now = Instant::now();
        assert!(!is_redraw_pending(None, now));
        assert!(is_redraw_pending(
            Some(now),
            now + Duration::from_millis(20)
        ));
        assert!(!is_redraw_pending(
            Some(now),
            now + REDRAW_QUEUE_TIMEOUT + Duration::from_millis(1)
        ));
    }

    #[test]
    fn smooth_lyrics_watchdog_coalesces_duplicate_redraws_until_timeout() {
        let now = Instant::now();
        assert!(!is_redraw_pending_within(None, now, SMOOTH_LYRICS_WATCHDOG));
        assert!(is_redraw_pending_within(
            Some(now),
            now + Duration::from_millis(16),
            SMOOTH_LYRICS_WATCHDOG
        ));
        assert!(!is_redraw_pending_within(
            Some(now),
            now + SMOOTH_LYRICS_WATCHDOG + Duration::from_millis(1),
            SMOOTH_LYRICS_WATCHDOG
        ));
    }

    #[test]
    fn ui_texture_side_caps_16k_gpus_to_2048_while_preserving_smaller_limits() {
        assert_eq!(cap_ui_texture_side(32_768), 2048);
        assert_eq!(cap_ui_texture_side(16_384), 2048);
        assert_eq!(cap_ui_texture_side(4096), 2048);
        assert_eq!(cap_ui_texture_side(2048), 2048);
        assert_eq!(cap_ui_texture_side(1024), 1024);
    }

    #[test]
    fn hidden_trim_schedule_arms_two_stage_settle_for_playback_and_single_for_idle() {
        let t0 = Instant::now();
        let mut sched = HiddenTrimSchedule::default();

        // Active playback arms fast Stage-1 (5s) + post-HTTP/play-report Stage-2 (35s).
        sched.on_enter_sleep(t0, true);
        assert_eq!(sched.next_deadline(), Some(t0 + PLAYBACK_FAST_SETTLE_DELAY));
        assert!(!sched.poll_due(t0 + Duration::from_secs(4)));
        assert!(sched.poll_due(t0 + PLAYBACK_FAST_SETTLE_DELAY));
        assert_eq!(
            sched.next_deadline(),
            Some(t0 + PLAYBACK_POST_BURST_SETTLE_DELAY)
        );
        assert!(sched.poll_due(t0 + PLAYBACK_POST_BURST_SETTLE_DELAY));
        assert_eq!(sched.next_deadline(), None);

        // Idle sleep arms a single 22s settle and then parks indefinitely.
        sched.on_enter_sleep(t0, false);
        assert_eq!(sched.next_deadline(), Some(t0 + IDLE_SETTLE_TRIM_DELAY));
        assert!(sched.poll_due(t0 + IDLE_SETTLE_TRIM_DELAY));
        assert_eq!(sched.next_deadline(), None);
    }

    #[test]
    fn hidden_trim_schedule_coalesces_bursts_enforces_cooldown_and_clears_on_wake() {
        let t0 = Instant::now();
        let mut sched = HiddenTrimSchedule::default();
        sched.on_enter_sleep(t0, true);
        assert!(sched.poll_due(t0 + PLAYBACK_FAST_SETTLE_DELAY));

        // Stream finishing at t=8s (+22s -> 30s) falls inside the 12s window of Stage-2 (35s),
        // so it coalesces into the single 35s trim without thrashing.
        sched.schedule_after_burst(t0 + Duration::from_secs(8), Duration::from_secs(22));
        assert_eq!(
            sched.next_deadline(),
            Some(t0 + PLAYBACK_POST_BURST_SETTLE_DELAY)
        );

        // Play-report finishing at t=30s (+22s -> 52s) lands past the 35s window -> queued as followup.
        sched.schedule_after_burst(t0 + Duration::from_secs(30), Duration::from_secs(22));
        assert!(sched.poll_due(t0 + PLAYBACK_POST_BURST_SETTLE_DELAY));
        assert_eq!(sched.next_deadline(), Some(t0 + Duration::from_secs(52)));
        assert!(sched.poll_due(t0 + Duration::from_secs(52)));
        assert_eq!(sched.next_deadline(), None);

        // Headless track transition re-arms fast settle (respecting cooldown) + 35s followup.
        let t_next = t0 + Duration::from_secs(54);
        sched.on_tray_sync(t_next, true);
        assert_eq!(
            sched.next_deadline(),
            Some(t0 + Duration::from_secs(52) + HIDDEN_TRIM_MIN_COOLDOWN)
        );

        // Waking window clears all pending hidden deadlines immediately.
        sched.clear();
        assert_eq!(sched.next_deadline(), None);
    }

    #[test]
    fn tray_wake_intent_preserves_hide_show_and_action_across_queued_events() {
        // Two queued Hide events while visible: first hides, second is ignored (never restores!).
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Hide, false, false),
            TrayWakeOutcome::HideToTray
        );
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Hide, false, true),
            TrayWakeOutcome::Ignore
        );

        // Action (e.g. PlayPause while visible) followed by Hide: Action pumps UI without
        // stealing Hide intent, then Hide transitions cleanly to Tray.
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Action, false, false),
            TrayWakeOutcome::PumpVisibleUi
        );
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Hide, false, false),
            TrayWakeOutcome::HideToTray
        );

        // Stale Action arriving after window is already hidden never flashes/restores window.
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Action, false, true),
            TrayWakeOutcome::Ignore
        );

        // Explicit Show always restores/focuses.
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Show, false, true),
            TrayWakeOutcome::ShowWindow
        );
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Show, false, false),
            TrayWakeOutcome::ShowWindow
        );

        // Explicit quit always wins regardless of intent or hidden state.
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Action, true, true),
            TrayWakeOutcome::Quit
        );
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Hide, true, false),
            TrayWakeOutcome::Quit
        );
    }

    #[test]
    fn smooth_lyrics_pacing_caps_to_60fps_focused_and_30fps_unfocused() {
        assert_eq!(
            smooth_lyrics_frame_interval(true),
            Duration::from_millis(13)
        );
        assert_eq!(
            smooth_lyrics_frame_interval(false),
            Duration::from_millis(33)
        );

        let t0 = Instant::now();
        assert_eq!(smooth_lyrics_next_due(None, true, t0), t0);
        // High-refresh display (e.g. 144 Hz, ~7ms swap): next frame waits until t0 + 13ms
        // (<= 15.625ms Windows OS tick so it never double-ticks down to 32 FPS).
        let after_fast_swap = t0 + Duration::from_millis(7);
        assert_eq!(
            smooth_lyrics_next_due(Some(t0), true, after_fast_swap),
            t0 + Duration::from_millis(13)
        );
        assert!(after_fast_swap < smooth_lyrics_next_due(Some(t0), true, after_fast_swap));
        // Blocking 60 Hz VSync swap (~16.7ms since frame_start): next frame is due immediately
        // so focused 60 Hz displays stay locked to exact 60.0 FPS VSync.
        let after_60hz_swap = t0 + Duration::from_millis(17);
        assert!(after_60hz_swap >= smooth_lyrics_next_due(Some(t0), true, after_60hz_swap));
        // Unfocused stays capped to <= 30 FPS (33ms) even after a 60 Hz swap.
        assert_eq!(
            smooth_lyrics_next_due(Some(t0), false, after_60hz_swap),
            t0 + Duration::from_millis(33)
        );
        assert!(after_60hz_swap < smooth_lyrics_next_due(Some(t0), false, after_60hz_swap));
    }

    #[test]
    fn windows_cover_polling_runs_for_all_unfocused_active_modes_and_never_when_focused_or_idle() {
        // Focused windows are never covered by another foreground window -> never poll.
        assert!(!should_poll_windows_cover_state(true, true, true, true));
        // Unfocused & completely idle (no lyrics, no pending repaint, not covered) -> 0 Hz.
        assert!(!should_poll_windows_cover_state(false, false, false, false));
        // Unfocused with periodic Library/Cover playback repaint -> poll so covered window hits 0% GPU.
        assert!(should_poll_windows_cover_state(false, false, true, false));
        // Unfocused with smooth Lyrics -> poll.
        assert!(should_poll_windows_cover_state(false, true, false, false));
        // Unfocused and already marked covered -> keep polling on wakeup to detect uncover.
        assert!(should_poll_windows_cover_state(false, false, false, true));

        // Covered non-GPU heartbeat stays >= 1s while active and drops to None when idle/occluded.
        assert_eq!(
            covered_aware_repaint_delay(Duration::from_millis(120), false, false),
            Some(Duration::from_millis(120))
        );
        assert_eq!(
            covered_aware_repaint_delay(Duration::from_millis(120), false, true),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            covered_aware_repaint_delay(Duration::MAX, false, true),
            None
        );
        assert_eq!(
            covered_aware_repaint_delay(Duration::from_millis(120), true, true),
            None
        );
    }

    #[test]
    fn linux_touchpad_scroll_scales_pixel_delta_only_and_leaves_line_delta_untouched() {
        let px = MouseScrollDelta::PixelDelta(PhysicalPosition::new(2.0, -4.0));
        assert_eq!(
            scale_mouse_scroll_delta(px, true),
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(5.0, -10.0))
        );
        // Non-Linux platforms keep PixelDelta 1:1.
        assert_eq!(scale_mouse_scroll_delta(px, false), px);

        // Discrete mouse wheel detents (LineDelta) must stay untouched on Linux.
        let line = MouseScrollDelta::LineDelta(0.0, -3.0);
        assert_eq!(scale_mouse_scroll_delta(line, true), line);
        assert_eq!(scale_mouse_scroll_delta(line, false), line);

        // Non-finite inputs and post-multiplication overflows sanitize safely to 0.0.
        let bad = MouseScrollDelta::PixelDelta(PhysicalPosition::new(f64::NAN, f64::INFINITY));
        assert_eq!(
            scale_mouse_scroll_delta(bad, true),
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 0.0))
        );
        let overflow = MouseScrollDelta::PixelDelta(PhysicalPosition::new(f64::MAX, -f64::MAX));
        assert_eq!(
            scale_mouse_scroll_delta(overflow, true),
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 0.0))
        );
    }

    #[test]
    fn cursor_move_throttle_caps_free_hover_at_60hz_and_keeps_drag_immediate() {
        let t0 = Instant::now();
        // Free hover 4ms after last paint schedules deadline at t0 + 16ms (never drops final pos).
        assert_eq!(
            cursor_move_repaint_deadline(Some(t0), false, t0 + Duration::from_millis(4)),
            t0 + CURSOR_MOVE_MIN_INTERVAL
        );
        // Once >= 16ms elapsed, paints immediately.
        let t_later = t0 + Duration::from_millis(20);
        assert_eq!(
            cursor_move_repaint_deadline(Some(t0), false, t_later),
            t_later
        );
        // Dragging / scrubbing with primary button held stays full refresh rate.
        let t_drag = t0 + Duration::from_millis(2);
        assert_eq!(cursor_move_repaint_deadline(Some(t0), true, t_drag), t_drag);

        // Hover-only passes clamp egui's zero-delay repaint to pass_start + 16ms so
        // free-hover cadence stays ~60 Hz instead of dropping to the 8ms wait floor.
        let now_after_pass = t0 + Duration::from_millis(2);
        assert_eq!(
            viewport_repaint_deadline(Duration::ZERO, true, false, t0, now_after_pass),
            t0 + CURSOR_MOVE_MIN_INTERVAL
        );
        // While a UI spring animation is running, hover-only passes keep immediate cadence
        // so moving the cursor during Sidebar/sheet slides never drops frames to 30 FPS.
        assert_eq!(
            viewport_repaint_deadline(Duration::ZERO, true, true, t0, now_after_pass),
            now_after_pass
        );
        // Non-hover passes (clicks, keys, drags, scroll) keep zero-delay immediate repaints.
        assert_eq!(
            viewport_repaint_deadline(Duration::ZERO, false, false, t0, now_after_pass),
            now_after_pass
        );
        // Explicit non-zero delays (e.g. 33ms animation or 333ms idle drift) stay untouched.
        let anim_delay = Duration::from_millis(33);
        assert_eq!(
            viewport_repaint_deadline(anim_delay, true, false, t0, now_after_pass),
            now_after_pass + anim_delay
        );

        // Held-button bitmask tracks both left and right drags independently (e.g. right-click
        // bookmark range drag on player_bar) and clears cleanly on release.
        let m1 = update_held_mouse_buttons(0, MouseButton::Right, ElementState::Pressed);
        assert_ne!(m1, 0);
        let m2 = update_held_mouse_buttons(m1, MouseButton::Left, ElementState::Pressed);
        let m3 = update_held_mouse_buttons(m2, MouseButton::Left, ElementState::Released);
        assert_ne!(m3, 0, "releasing left button must keep right drag active");
        let m4 = update_held_mouse_buttons(m3, MouseButton::Right, ElementState::Released);
        assert_eq!(m4, 0);
    }

    #[test]
    fn preferred_swap_interval_avoids_blocking_vsync_on_wayland() {
        assert!(matches!(
            preferred_swap_interval(true),
            SwapInterval::DontWait
        ));
        assert!(matches!(
            preferred_swap_interval(false),
            SwapInterval::Wait(n) if n == NonZeroU32::MIN
        ));
    }

    #[test]
    fn clamp_non_blocking_swap_deadline_enforces_floor_only_when_enabled() {
        let t0 = Instant::now();
        let now = t0 + Duration::from_millis(1);
        let immediate = now;
        assert_eq!(
            clamp_non_blocking_swap_deadline(immediate, t0, now, true),
            t0 + WAYLAND_NON_BLOCKING_MIN_FRAME_INTERVAL
        );
        assert_eq!(
            clamp_non_blocking_swap_deadline(immediate, t0, now, false),
            immediate
        );
        let later = t0 + Duration::from_millis(25);
        assert_eq!(
            clamp_non_blocking_swap_deadline(later, t0, now, true),
            later
        );
    }

    #[test]
    fn classify_window_restore_event_handles_wayland_unknown_minimize_state() {
        use winit::dpi::PhysicalSize;
        use winit::event::{DeviceId, MouseScrollDelta, TouchPhase};

        let dev = DeviceId::dummy();
        let focused_true = WindowEvent::Focused(true);
        let focused_false = WindowEvent::Focused(false);
        let occluded_false = WindowEvent::Occluded(false);
        let occluded_true = WindowEvent::Occluded(true);
        let resized_ok = WindowEvent::Resized(PhysicalSize::new(1280, 720));
        let resized_zero = WindowEvent::Resized(PhysicalSize::new(0, 0));
        let cursor_entered = WindowEvent::CursorEntered { device_id: dev };
        let cursor_moved = WindowEvent::CursorMoved {
            device_id: dev,
            position: winit::dpi::PhysicalPosition::new(10.0, 20.0),
        };
        let mouse_wheel = WindowEvent::MouseWheel {
            device_id: dev,
            delta: MouseScrollDelta::LineDelta(0.0, 1.0),
            phase: TouchPhase::Moved,
        };
        let redraw = WindowEvent::RedrawRequested;

        for state in [None, Some(false)] {
            assert_eq!(
                classify_window_restore_event(&focused_true, state),
                WindowRestoreTrigger::RestoreAndRedraw
            );
            assert_eq!(
                classify_window_restore_event(&focused_false, state),
                WindowRestoreTrigger::None
            );
            assert_eq!(
                classify_window_restore_event(&occluded_false, state),
                WindowRestoreTrigger::RestoreAndRedraw
            );
            assert_eq!(
                classify_window_restore_event(&occluded_true, state),
                WindowRestoreTrigger::None
            );
            assert_eq!(
                classify_window_restore_event(&resized_ok, state),
                WindowRestoreTrigger::RestoreAndRedraw
            );
            assert_eq!(
                classify_window_restore_event(&resized_zero, state),
                WindowRestoreTrigger::None
            );
            assert_eq!(
                classify_window_restore_event(&cursor_entered, state),
                WindowRestoreTrigger::InputWhileParked
            );
            assert_eq!(
                classify_window_restore_event(&cursor_moved, state),
                WindowRestoreTrigger::InputWhileParked
            );
            assert_eq!(
                classify_window_restore_event(&mouse_wheel, state),
                WindowRestoreTrigger::InputWhileParked
            );
            // RedrawRequested alone must never clear occlusion.
            assert_eq!(
                classify_window_restore_event(&redraw, state),
                WindowRestoreTrigger::None
            );
        }

        // Explicitly minimized windows never wake from focus/occlusion/input/resize events.
        for ev in [
            &focused_true,
            &occluded_false,
            &resized_ok,
            &cursor_entered,
            &cursor_moved,
            &mouse_wheel,
            &redraw,
        ] {
            assert_eq!(
                classify_window_restore_event(ev, Some(true)),
                WindowRestoreTrigger::None
            );
        }
    }

    #[test]
    fn merge_textures_delta_preserves_font_atlas_uploads_and_frees() {
        let mut dst = egui::TexturesDelta::default();
        let mut first = egui::TexturesDelta::default();
        first.set.push((
            egui::TextureId::default(),
            egui::epaint::ImageDelta::full(
                egui::ColorImage::new([2, 2], vec![egui::Color32::WHITE; 4]),
                egui::TextureOptions::LINEAR,
            ),
        ));
        first.free.push(egui::TextureId::Managed(42));

        let mut second = egui::TexturesDelta::default();
        second.free.push(egui::TextureId::Managed(99));

        merge_textures_delta(&mut dst, first);
        merge_textures_delta(&mut dst, second);

        assert_eq!(dst.set.len(), 1);
        assert_eq!(dst.set[0].0, egui::TextureId::default());
        assert_eq!(
            dst.free,
            vec![egui::TextureId::Managed(42), egui::TextureId::Managed(99)]
        );
    }

    #[test]
    fn wayland_tray_hide_uses_minimized_sleep_and_skips_redundant_rehide() {
        assert!(should_use_minimized_sleep_for_tray(true));
        assert!(!should_use_minimized_sleep_for_tray(false));

        // On Wayland, already hidden in tray (with minimized_sleep = true) skips redundant hide.
        assert!(should_skip_redundant_tray_hide(true, true, true));
        assert!(should_skip_redundant_tray_hide(true, false, true));
        assert!(!should_skip_redundant_tray_hide(false, false, true));

        // On X11/Windows/macOS, minimized -> tray transition still runs full tray hide.
        assert!(!should_skip_redundant_tray_hide(true, true, false));
        assert!(should_skip_redundant_tray_hide(true, false, false));
        assert!(!should_skip_redundant_tray_hide(false, false, false));
    }

    #[test]
    fn wayland_sleep_keeps_egl_surface_attached_and_filters_spurious_configure_wakes() {
        use winit::dpi::{PhysicalPosition, PhysicalSize};
        use winit::event::{DeviceId, MouseScrollDelta, TouchPhase};

        assert!(!should_shrink_and_detach_gl_on_sleep(true));
        assert!(should_shrink_and_detach_gl_on_sleep(false));

        let dev = DeviceId::dummy();
        let redraw = WindowEvent::RedrawRequested;
        let focused_true = WindowEvent::Focused(true);
        let focused_false = WindowEvent::Focused(false);
        let occluded_false = WindowEvent::Occluded(false);
        let occluded_true = WindowEvent::Occluded(true);
        let resized_ok = WindowEvent::Resized(PhysicalSize::new(1280, 720));
        let resized_zero = WindowEvent::Resized(PhysicalSize::new(0, 0));
        let cursor_entered = WindowEvent::CursorEntered { device_id: dev };
        let cursor_moved = WindowEvent::CursorMoved {
            device_id: dev,
            position: PhysicalPosition::new(12.0, 34.0),
        };
        let mouse_wheel = WindowEvent::MouseWheel {
            device_id: dev,
            delta: MouseScrollDelta::LineDelta(0.0, 1.0),
            phase: TouchPhase::Moved,
        };

        let early = Duration::from_millis(10);
        let settled = WAYLAND_MINIMIZE_SETTLE_GRACE;
        let long_later = Duration::from_secs(10);

        // Wayland: RedrawRequested never wakes minimized_sleep even long after minimize.
        assert!(!should_wake_from_minimized_sleep(
            &redraw, None, true, early
        ));
        assert!(!should_wake_from_minimized_sleep(
            &redraw, None, true, long_later
        ));

        // Wayland: configure resize and stray pointer events are suppressed during grace window.
        assert!(!should_wake_from_minimized_sleep(
            &resized_ok,
            None,
            true,
            early
        ));
        assert!(!should_wake_from_minimized_sleep(
            &cursor_entered,
            None,
            true,
            early
        ));
        assert!(!should_wake_from_minimized_sleep(
            &cursor_moved,
            None,
            true,
            early
        ));
        assert!(should_wake_from_minimized_sleep(
            &resized_ok,
            None,
            true,
            settled
        ));
        assert!(should_wake_from_minimized_sleep(
            &cursor_entered,
            None,
            true,
            settled
        ));
        assert!(should_wake_from_minimized_sleep(
            &cursor_moved,
            None,
            true,
            settled
        ));

        // Wayland: explicit focus/un-occlude/wheel wake immediately.
        assert!(should_wake_from_minimized_sleep(
            &focused_true,
            None,
            true,
            Duration::ZERO
        ));
        assert!(should_wake_from_minimized_sleep(
            &occluded_false,
            None,
            true,
            Duration::ZERO
        ));
        assert!(should_wake_from_minimized_sleep(
            &mouse_wheel,
            None,
            true,
            Duration::ZERO
        ));

        // Non-waking events never wake.
        assert!(!should_wake_from_minimized_sleep(
            &focused_false,
            None,
            true,
            long_later
        ));
        assert!(!should_wake_from_minimized_sleep(
            &occluded_true,
            None,
            true,
            long_later
        ));
        assert!(!should_wake_from_minimized_sleep(
            &resized_zero,
            None,
            true,
            long_later
        ));

        // Non-Wayland preserves RedrawRequested wake when not explicitly minimized.
        assert!(should_wake_from_minimized_sleep(
            &redraw,
            Some(false),
            false,
            Duration::ZERO
        ));
        assert!(!should_wake_from_minimized_sleep(
            &redraw,
            Some(true),
            false,
            long_later
        ));
    }
}
