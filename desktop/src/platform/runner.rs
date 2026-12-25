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
use glutin::surface::{GlSurface as _, Surface, SurfaceAttributesBuilder, WindowSurface};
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
#[cfg(target_os = "linux")]
use winit::platform::startup_notify::WindowAttributesExtStartupNotify;
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
#[cfg(target_os = "linux")]
use winit::platform::x11::WindowAttributesExtX11;
#[cfg(target_os = "linux")]
use winit::window::ActivationToken;
use winit::window::{Icon, UserAttentionType, Window, WindowAttributes, WindowId, WindowLevel};

use crate::platform::tray::{TrayWakeFn, TrayWakeIntent};
use crate::platform::wayland_lifecycle::{
    clamp_non_blocking_swap_deadline, classify_window_restore_event, merge_textures_delta,
    preferred_swap_interval, should_enter_minimized_sleep_on_command,
    should_ignore_destroyed_window, should_park_windowless_for_tray,
    should_recreate_wayland_window_on_show, should_shrink_and_detach_gl_on_sleep,
    should_skip_redundant_tray_hide, should_wake_from_minimized_sleep, WindowRestoreTrigger,
    WAYLAND_MINIMIZE_SETTLE_GRACE,
};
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum TrayWakeOutcome {
    Quit,
    HideToTray,
    ShowWindow(Option<String>),
    PumpVisibleUi,
    ForwardHiddenActions,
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
        TrayWakeIntent::Show { activation_token } => TrayWakeOutcome::ShowWindow(activation_token),
        TrayWakeIntent::Action => {
            if currently_hidden {
                TrayWakeOutcome::ForwardHiddenActions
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
    fn on_minimize_to_taskbar(&mut self, ctx: &egui::Context, window: &Window);
    fn on_restore_from_minimize(&mut self);
    /// Drains any straggler tray playback/quit actions that arrived in the visible-UI
    /// channel right across a hide/minimize transition, forwarding them to headless audio
    /// without waking GPU rendering.
    fn forward_pending_tray_actions_while_hidden(&mut self) {}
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
    /// Returns `true` while Floating Miniplayer mode is active so a recreated Wayland
    /// window restores borderless always-on-top attributes cleanly.
    fn is_miniplayer_active(&self) -> bool {
        false
    }
    /// Minimum logical window size to apply when recreating a parked Wayland window
    /// (e.g. compact miniplayer bounds instead of full-window defaults).
    fn recreate_min_inner_size(&self) -> Option<[f32; 2]> {
        None
    }
    /// Preferred unmaximized logical window size to apply when recreating a normal
    /// (non-miniplayer) Wayland window from tray.
    fn recreate_normal_inner_size(&self) -> Option<[f32; 2]> {
        None
    }
    /// Called immediately before destroying a live OpenGL `WindowSession` during Wayland
    /// window recreation so retained `egui::TextureHandle` caches (artwork, backdrop, icons)
    /// are invalidated for the replacement painter and live window geometry is snapshotted.
    fn on_before_window_recreate(&mut self, _ctx: &egui::Context, _live_window: Option<&Window>) {}
    /// Called when Wayland window recreation fails after tearing down the previous session,
    /// ensuring headless tray controls stay active and a later Show request can retry cleanly.
    fn on_windowless_recreate_failed(&mut self, _ctx: &egui::Context) {}
    fn on_exit(&mut self, window: Option<&Window>);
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

fn build_window_attributes(
    cfg: &NativeWindowConfig,
    icon_rgba: Option<(Vec<u8>, u32, u32)>,
    always_on_top: bool,
    activation_token: Option<String>,
) -> WindowAttributes {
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

    if always_on_top {
        attrs = attrs.with_window_level(WindowLevel::AlwaysOnTop);
    }

    #[cfg(not(target_os = "windows"))]
    if cfg.maximized && !always_on_top {
        attrs = attrs.with_maximized(true);
    }

    #[cfg(target_os = "linux")]
    {
        attrs = WindowAttributesExtX11::with_name(attrs, "motly-scl", "motly-scl");
        attrs = WindowAttributesExtWayland::with_name(attrs, "motly-scl", "motly-scl");
        if let Some(token) = activation_token {
            attrs = attrs.with_activation_token(ActivationToken::from_raw(token));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = activation_token;

    if let Some((rgba, w, h)) = icon_rgba {
        if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
            attrs = attrs.with_window_icon(Some(icon));
        }
    }
    attrs
}

impl GlState {
    fn from_window_and_config(
        window: Window,
        gl_config: &glutin::config::Config,
    ) -> Result<Self, String> {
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
                .create_context(gl_config, &primary_ctx)
                .or_else(|_| gl_display.create_context(gl_config, &fallback_ctx))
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
                .create_window_surface(gl_config, &surf_attrs)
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

    fn create_initial(
        event_loop: &ActiveEventLoop,
        cfg: &mut NativeWindowConfig,
    ) -> Result<(glutin::config::Config, Self), String> {
        let icon_rgba = cfg.icon_rgba.take();
        let attrs = build_window_attributes(cfg, icon_rgba, false, None);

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

        let state = Self::from_window_and_config(window, &gl_config)?;
        Ok((gl_config, state))
    }

    fn recreate_from_config(
        event_loop: &ActiveEventLoop,
        gl_config: &glutin::config::Config,
        cfg: &NativeWindowConfig,
        always_on_top: bool,
        activation_token: Option<String>,
    ) -> Result<Self, String> {
        let attrs = build_window_attributes(cfg, None, always_on_top, activation_token);
        let window = glutin_winit::finalize_window(event_loop, attrs, gl_config)
            .map_err(|e| format!("finalize_window failed: {e}"))?;
        Self::from_window_and_config(window, gl_config)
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

impl Drop for GlState {
    fn drop(&mut self) {
        self.release_context();
    }
}

/// Minimum interval between free-hover `CursorMoved` repaints (~60 Hz) when no mouse
/// button is held, preventing 144–240 Hz displays from triggering full-rate Liquid
/// Glass blurs on idle cursor movement while always scheduling the final cursor position.
const CURSOR_MOVE_MIN_INTERVAL: Duration = Duration::from_millis(16);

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

// Drop order is critical: `painter` drops OpenGL objects BEFORE `gl_state` drops
// `gl_context` -> `gl_surface` -> native `window` (`wl_surface`).
struct WindowSession {
    painter: egui_glow::Painter,
    gl_state: GlState,
    egui_winit: egui_winit::State,
    viewport_info: ViewportInfo,
    window_id: WindowId,
}

impl WindowSession {
    fn from_gl(
        event_loop: &ActiveEventLoop,
        gl_state: GlState,
        egui_ctx: &egui::Context,
    ) -> Result<Self, String> {
        let painter = egui_glow::Painter::new(gl_state.gl.clone(), "", None, true)
            .map_err(|err| format!("egui_glow::Painter::new failed: {err}"))?;
        let _ = crate::ui::glass_gl::probe_gpu_support(&gl_state.gl);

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
        egui_winit::update_viewport_info(&mut viewport_info, egui_ctx, &gl_state.window, true);
        let ppp = egui_winit::pixels_per_point(egui_ctx, &gl_state.window);
        egui_ctx.input_mut(|i| {
            i.pixels_per_point = ppp;
            i.raw
                .viewports
                .insert(ViewportId::ROOT, viewport_info.clone());
        });
        let window_id = gl_state.window.id();

        Ok(Self {
            painter,
            gl_state,
            egui_winit,
            viewport_info,
            window_id,
        })
    }

    fn present_dark_initial_frame(&mut self) {
        let init_dims: [u32; 2] = self.gl_state.window.inner_size().into();
        if init_dims[0] > 0 && init_dims[1] > 0 {
            self.painter.clear(init_dims, [0.03, 0.03, 0.05, 1.0]);
            self.gl_state.swap_buffers();
        }
        self.gl_state.window.set_visible(true);
    }
}

struct ActiveRunner {
    /// Active native window + GL context + `egui_glow::Painter`.
    /// `None` while parked in Windowless Headless Tray mode on Wayland (~3–5 MB RAM,
    /// 0 B EGL/Mesa backbuffers, 0% CPU, genuinely absent from the taskbar).
    session: Option<WindowSession>,
    /// Persistent GL config holding the process-wide `GlDisplay` (`EGLDisplay`), kept
    /// alive across Wayland windowless tray cycles so `eglInitialize`/`eglTerminate`
    /// never re-runs.
    gl_config: glutin::config::Config,
    is_wayland: bool,
    window_cfg: NativeWindowConfig,
    base_decorations: bool,
    base_min_inner_size: [f32; 2],
    miniplayer_inner_size: Option<[f32; 2]>,
    egui_ctx: egui::Context,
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
        let Some(ref sess) = st.session else {
            return false;
        };
        if !force && now.saturating_duration_since(st.last_cover_check) < COVER_RECHECK_INTERVAL {
            return false;
        }
        st.last_cover_check = now;
        let covered = sess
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

    fn tear_down_window_session(st: &mut ActiveRunner) -> Option<[f32; 2]> {
        let mut sess = st.session.take()?;
        let scale = sess.gl_state.window.scale_factor().max(1.0) as f32;
        let inner = sess.gl_state.window.inner_size();
        let miniplayer = st.app.is_miniplayer_active();
        let mut captured_normal_size = None;
        if inner.width > 0 && inner.height > 0 {
            let logical = [inner.width as f32 / scale, inner.height as f32 / scale];
            if miniplayer {
                if logical[0].is_finite()
                    && logical[1].is_finite()
                    && logical[0] >= 120.0
                    && logical[1] >= 48.0
                {
                    st.miniplayer_inner_size = Some(logical);
                }
            } else if !st.is_maximized {
                if let Some(sz) = crate::platform::window_geometry::sanitize_window_size(logical) {
                    st.window_cfg.inner_size = sz;
                    captured_normal_size = Some(sz);
                }
            }
        }
        if !miniplayer {
            st.window_cfg.maximized = st.is_maximized;
        }

        if sess.gl_state.ensure_current() {
            crate::ui::glass_gl::destroy_all(&sess.gl_state.gl);
            crate::ui::ambient_gl::destroy_all(&sess.gl_state.gl);
            sess.painter.destroy();
        } else {
            crate::ui::glass_gl::forget_gpu_resources();
            crate::ui::ambient_gl::forget_gpu_resources();
        }
        sess.gl_state.release_context();
        drop(sess);
        st.pending_textures_delta = egui::TexturesDelta::default();
        captured_normal_size
    }

    fn shutdown_once(st: &mut ActiveRunner) {
        if st.shutdown_done {
            return;
        }
        st.shutdown_done = true;
        st.app
            .on_exit(st.session.as_ref().map(|s| &s.gl_state.window));
        Self::tear_down_window_session(st);
    }

    fn sleep_flush_input(st: &ActiveRunner) -> egui::RawInput {
        let now_time = st.egui_ctx.input(|i| i.time);
        let mut raw = egui::RawInput {
            time: Some(now_time),
            focused: false,
            system_theme: st.egui_ctx.system_theme(),
            ..Default::default()
        };
        let vp = st
            .session
            .as_ref()
            .map(|s| s.viewport_info.clone())
            .unwrap_or_default();
        raw.viewports.insert(ViewportId::ROOT, vp);
        raw
    }

    fn flush_pending_textures_into(
        pending_delta: &mut egui::TexturesDelta,
        painter: &mut egui_glow::Painter,
    ) {
        if pending_delta.is_empty() {
            return;
        }
        let pending = std::mem::take(pending_delta);
        for (id, image_delta) in &pending.set {
            painter.set_texture(*id, image_delta);
        }
        for id in pending.free {
            painter.free_texture(id);
        }
    }

    /// Commits or preserves only the primary font-atlas delta (`TextureId::default()`)
    /// plus texture frees right before entering Tray or Taskbar-Minimize sleep on backends
    /// that retain `egui_glow::Painter` across sleep.
    fn commit_sleep_textures_delta(
        st: &mut ActiveRunner,
        gl_ready: bool,
        textures_delta: egui::TexturesDelta,
    ) {
        if gl_ready {
            if let Some(ref mut sess) = st.session {
                for (id, image_delta) in &textures_delta.set {
                    if *id == egui::TextureId::default() {
                        sess.painter.set_texture(*id, image_delta);
                    }
                }
                for &id in &textures_delta.free {
                    sess.painter.free_texture(id);
                }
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
    }

    fn drain_egui_sleep_pass(st: &mut ActiveRunner) -> (egui::TexturesDelta, egui::TexturesDelta) {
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
        (flush_out.textures_delta, delta)
    }

    fn flush_and_trim_working_set(st: &mut ActiveRunner) {
        let (flush_delta, delta) = Self::drain_egui_sleep_pass(st);
        let has_tex_work = !flush_delta.is_empty() || !delta.is_empty();

        // Only touch OpenGL if the context is currently active or pending texture frees exist
        // (avoids waking the GPU driver when transitioning Minimized -> Tray).
        if let Some(ref mut sess) = st.session {
            if (sess.gl_state.context_current
                || has_tex_work
                || !st.pending_textures_delta.is_empty())
                && sess.gl_state.ensure_current()
            {
                Self::flush_pending_textures_into(
                    &mut st.pending_textures_delta,
                    &mut sess.painter,
                );
                for (id, image_delta) in &flush_delta.set {
                    sess.painter.set_texture(*id, image_delta);
                }
                for id in flush_delta.free {
                    sess.painter.free_texture(id);
                }
                for (id, image_delta) in &delta.set {
                    sess.painter.set_texture(*id, image_delta);
                }
                for id in delta.free {
                    sess.painter.free_texture(id);
                }
                let _ = crate::ui::glass_gl::release_gpu_resources(&sess.gl_state.gl);
                let _ = crate::ui::ambient_gl::release_gpu_resources(&sess.gl_state.gl);
                sess.gl_state.suspend_for_sleep();
            } else if has_tex_work {
                merge_textures_delta(&mut st.pending_textures_delta, flush_delta);
                merge_textures_delta(&mut st.pending_textures_delta, delta);
            }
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
            st.session.is_some(),
            st.is_wayland,
        ) {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        st.app.sync_headless_for_sleep();
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.held_mouse_buttons = 0;
        hidden.store(true, Ordering::Release);
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;

        if should_park_windowless_for_tray(st.is_wayland) {
            // Wayland true Windowless Headless Tray:
            // `Window::set_visible(false)` is a no-op and `set_minimized(true)` leaves
            // the window on the taskbar while pinning Mesa EGL backbuffers. Tearing down
            // `WindowSession` genuinely hides the app from both screen and taskbar at
            // ~3–5 MB RAM, 0% CPU, and 0 EGL deadlock risk.
            if let Some(ref sess) = st.session {
                st.app.on_hide_to_tray(&st.egui_ctx, &sess.gl_state.window);
            }
            let _ = Self::drain_egui_sleep_pass(st);
            Self::tear_down_window_session(st);
            crate::platform::trim_process_memory();
        } else {
            // Hide window first, release caches & trim RAM before parking at 0% CPU.
            if let Some(ref sess) = st.session {
                #[cfg(target_os = "windows")]
                if let Ok(wh) = sess.gl_state.window.window_handle() {
                    if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                        win_frameless::hide_to_tray(h.hwnd.get() as *mut std::ffi::c_void);
                    }
                }
                #[cfg(not(target_os = "windows"))]
                sess.gl_state.window.set_visible(false);
                st.app.on_hide_to_tray(&st.egui_ctx, &sess.gl_state.window);
            }
            Self::flush_and_trim_working_set(st);
        }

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
        if !st.first_frame_shown
            || st.session.is_none()
            || st.minimized_sleep
            || hidden.load(Ordering::Acquire)
        {
            return;
        }
        st.app.sync_headless_for_sleep();
        st.minimized_sleep = true;
        st.minimized_sleep_since = Some(Instant::now());
        st.occluded = false;
        st.covered_by_foreground = false;
        st.held_mouse_buttons = 0;
        hidden.store(true, Ordering::Release);
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;

        // Release GPU textures, heavy CJK fonts, and trim working set while keeping
        // the Taskbar button intact and routing track changes via HeadlessController.
        if let Some(ref sess) = st.session {
            st.app
                .on_minimize_to_taskbar(&st.egui_ctx, &sess.gl_state.window);
        }
        if st.app.explicit_quit_requested() {
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }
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
        let Some(ref sess) = st.session else {
            return;
        };
        let now = Instant::now();
        st.next_repaint = Some(now);
        st.redraw_queued_at = Some(now);
        sess.gl_state.window.request_redraw();
        if !event_loop.exiting() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + REDRAW_QUEUE_TIMEOUT));
        }
    }

    fn resume_visible_rendering(st: &mut ActiveRunner, event_loop: &ActiveEventLoop) {
        let Some(ref mut sess) = st.session else {
            return;
        };
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.hidden_trim.clear();
        if sess.gl_state.ensure_current() {
            Self::flush_pending_textures_into(&mut st.pending_textures_delta, &mut sess.painter);
            let inner = sess.gl_state.window.inner_size();
            sess.gl_state.ensure_surface_size(inner);
        }
        Self::schedule_immediate_redraw(st, event_loop);
    }

    fn park_headless_after_recreate_failure(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        st.app.sync_headless_for_sleep();
        hidden.store(true, Ordering::Release);
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;
        st.held_mouse_buttons = 0;
        st.app.on_windowless_recreate_failed(&st.egui_ctx);
        if st.app.explicit_quit_requested() {
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }
        let _ = Self::drain_egui_sleep_pass(st);
        crate::platform::trim_process_memory();
        let now = Instant::now();
        st.hidden_trim
            .on_enter_sleep(now, st.app.is_background_playback_active());
        if let Some(deadline) = st.hidden_trim.next_deadline() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn recreate_window_session(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
        activation_token: Option<String>,
    ) -> bool {
        let live_normal_size = if st.session.is_some() {
            if let Some(ref sess) = st.session {
                let live_window = (!st.minimized_sleep).then_some(&sess.gl_state.window);
                st.app.on_before_window_recreate(&st.egui_ctx, live_window);
            }
            let _ = Self::drain_egui_sleep_pass(st);
            Self::tear_down_window_session(st)
        } else {
            None
        };
        let miniplayer = st.app.is_miniplayer_active();
        let create_cfg = if miniplayer {
            let min_inner_size = st.app.recreate_min_inner_size().unwrap_or([260.0, 72.0]);
            NativeWindowConfig {
                title: st.window_cfg.title.clone(),
                inner_size: st.miniplayer_inner_size.unwrap_or(min_inner_size),
                min_inner_size,
                maximized: false,
                decorations: false,
                icon_rgba: None,
            }
        } else {
            NativeWindowConfig {
                title: st.window_cfg.title.clone(),
                inner_size: live_normal_size
                    .or_else(|| st.app.recreate_normal_inner_size())
                    .unwrap_or(st.window_cfg.inner_size),
                min_inner_size: st.base_min_inner_size,
                maximized: st.is_maximized,
                decorations: st.base_decorations,
                icon_rgba: None,
            }
        };
        let gl_state = match GlState::recreate_from_config(
            event_loop,
            &st.gl_config,
            &create_cfg,
            miniplayer,
            activation_token,
        ) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("[wayland] Failed to recreate window from tray: {err}");
                Self::park_headless_after_recreate_failure(st, hidden, event_loop);
                return false;
            }
        };
        let mut sess = match WindowSession::from_gl(event_loop, gl_state, &st.egui_ctx) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("[wayland] Failed to recreate egui painter from tray: {err}");
                Self::park_headless_after_recreate_failure(st, hidden, event_loop);
                return false;
            }
        };

        st.pending_textures_delta = egui::TexturesDelta::default();
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.hidden_trim.clear();
        st.redraw_queued_at = None;
        st.last_smooth_lyrics_paint = None;
        st.held_mouse_buttons = 0;
        st.startup_trim_at = Some(Instant::now() + STARTUP_TRIM_DELAY);
        hidden.store(false, Ordering::Release);

        sess.present_dark_initial_frame();
        st.session = Some(sess);
        let font_epoch_before = crate::ui::theme::queued_font_defs_epoch();
        st.app.on_restore_from_tray();
        // Guarantee the fresh `egui_glow::Painter` receives a full font atlas upload
        // (`TextureId::Managed(0)`) on frame 1 without rebuilding `FontDefinitions` twice
        // if `on_restore_from_tray()` already queued script fonts.
        if crate::ui::theme::queued_font_defs_epoch() == font_epoch_before {
            crate::ui::theme::force_reupload_font_atlas(&st.egui_ctx);
        }
        Self::schedule_immediate_redraw(st, event_loop);
        true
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
        let Some(ref mut sess) = st.session else {
            return;
        };
        st.minimized_sleep = false;
        st.minimized_sleep_since = None;
        st.occluded = false;
        st.covered_by_foreground = false;
        st.hidden_trim.clear();
        st.last_smooth_lyrics_paint = None;
        st.held_mouse_buttons = 0;
        hidden.store(false, Ordering::Release);
        if sess.gl_state.ensure_current() {
            Self::flush_pending_textures_into(&mut st.pending_textures_delta, &mut sess.painter);
        } else {
            eprintln!("[gl] Deferring surface resize until redraw after minimize wake");
        }
        st.app.on_restore_from_minimize();
        let inner = sess.gl_state.window.inner_size();
        sess.gl_state.ensure_surface_size(inner);
        if raise_window {
            Self::raise_window_to_front(&sess.gl_state.window);
        }
        Self::schedule_immediate_redraw(st, event_loop);
    }

    fn sync_maximized_state(st: &mut ActiveRunner) {
        let Some(ref sess) = st.session else {
            return;
        };
        let max =
            crate::platform::window_geometry::is_window_actually_maximized(&sess.gl_state.window);
        if st.is_maximized != max {
            st.is_maximized = max;
            crate::ui::titlebar::set_window_maximized(max);
        }
    }

    fn restore_from_tray(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
        activation_token: Option<String>,
    ) {
        if should_park_windowless_for_tray(st.is_wayland) || st.session.is_none() {
            let _ = Self::recreate_window_session(st, hidden, event_loop, activation_token);
            return;
        }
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
        if let Some(ref mut sess) = st.session {
            if sess.gl_state.ensure_current() {
                Self::flush_pending_textures_into(
                    &mut st.pending_textures_delta,
                    &mut sess.painter,
                );
            } else {
                eprintln!("[gl] Deferring surface resize until redraw after tray restore");
            }
            #[cfg(target_os = "windows")]
            {
                if let Ok(wh) = sess.gl_state.window.window_handle() {
                    if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                        win_frameless::show_from_tray(
                            h.hwnd.get() as *mut std::ffi::c_void,
                            st.is_maximized,
                        );
                    }
                }
                sess.gl_state.window.focus_window();
            }
            #[cfg(not(target_os = "windows"))]
            {
                sess.gl_state.window.set_visible(true);
                sess.gl_state.window.set_minimized(false);
                if st.is_maximized {
                    sess.gl_state.window.set_maximized(true);
                }
                Self::raise_window_to_front(&sess.gl_state.window);
            }
            st.app.on_restore_from_tray();
            let inner = sess.gl_state.window.inner_size();
            sess.gl_state.ensure_surface_size(inner);
        }
        Self::schedule_immediate_redraw(st, event_loop);
    }

    fn activate_and_focus_window(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
        activation_token: Option<String>,
    ) {
        let window_focused = st
            .session
            .as_ref()
            .is_some_and(|s| s.gl_state.window.has_focus());
        if should_recreate_wayland_window_on_show(
            st.is_wayland,
            st.session.is_some(),
            st.minimized_sleep,
            window_focused,
            activation_token.is_some(),
        ) {
            let _ = Self::recreate_window_session(st, hidden, event_loop, activation_token);
            return;
        }
        if st.minimized_sleep {
            if let Some(ref sess) = st.session {
                sess.gl_state.window.set_minimized(false);
            }
            Self::wake_from_minimized(st, hidden, event_loop, true);
        } else if hidden.load(Ordering::Acquire)
            || st
                .session
                .as_ref()
                .is_none_or(|s| s.gl_state.window.is_visible() == Some(false))
        {
            Self::restore_from_tray(st, hidden, event_loop, activation_token);
        } else {
            if let Some(ref sess) = st.session {
                #[cfg(target_os = "windows")]
                if let Ok(wh) = sess.gl_state.window.window_handle() {
                    if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                        win_frameless::show_from_tray(
                            h.hwnd.get() as *mut std::ffi::c_void,
                            st.is_maximized,
                        );
                    }
                }
                #[cfg(not(target_os = "windows"))]
                {
                    sess.gl_state.window.set_visible(true);
                    sess.gl_state.window.set_minimized(false);
                    Self::raise_window_to_front(&sess.gl_state.window);
                }
                sess.gl_state.window.focus_window();
            }
            st.last_smooth_lyrics_paint = None;
            Self::resume_visible_rendering(st, event_loop);
        }
    }

    fn paint_frame(st: &mut ActiveRunner, hidden: &Arc<AtomicBool>, event_loop: &ActiveEventLoop) {
        st.redraw_queued_at = None;
        if hidden.load(Ordering::Acquire) || st.session.is_none() {
            return;
        }
        if st.app.explicit_quit_requested() {
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        let gpu_occluded = Self::is_gpu_occluded(st);
        let is_wayland = st.is_wayland;
        let (
            gl_ready,
            textures_delta,
            shapes,
            pixels_per_point,
            close_cmd,
            cancel_close,
            minimize_cmd,
            active_ui_anim,
        ) = {
            let Some(ref mut sess) = st.session else {
                return;
            };
            let gl_ready = sess.gl_state.ensure_current();
            if gl_ready {
                Self::flush_pending_textures_into(
                    &mut st.pending_textures_delta,
                    &mut sess.painter,
                );
            }

            let win = &sess.gl_state.window;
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
            egui_winit::update_viewport_info(&mut sess.viewport_info, &st.egui_ctx, win, false);
            #[cfg(target_os = "windows")]
            if let Ok(wh) = win.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    if win_frameless::is_foreground_window(h.hwnd.get() as *mut std::ffi::c_void) {
                        sess.viewport_info.focused = Some(true);
                        st.covered_by_foreground = false;
                    }
                }
            }
            sess.viewport_info.maximized = Some(st.is_maximized);
            let pass_start = Instant::now();
            // Any already-due repaint deadline is being serviced by this exact pass; clearing it
            // prevents a `CursorMoved` queued between `request_redraw()` and `RedrawRequested`
            // from retaining a stale `<= pass_start` timestamp that bypasses the 60 Hz hover cap.
            if st.next_repaint.is_some_and(|prev| prev <= pass_start) {
                st.next_repaint = None;
            }
            let mut raw_input = sess.egui_winit.take_egui_input(win);
            let hover_only_input = st.held_mouse_buttons == 0
                && !raw_input.events.is_empty()
                && raw_input
                    .events
                    .iter()
                    .all(|ev| matches!(ev, egui::Event::PointerMoved(_)));
            raw_input
                .viewports
                .insert(ViewportId::ROOT, sess.viewport_info.clone());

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

            sess.egui_winit.handle_platform_output(win, platform_output);

            let mut close_cmd = false;
            let mut cancel_close = false;
            let mut minimize_cmd = false;
            let mut actions_requested: Vec<ActionRequested> = Vec::new();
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
                            is_wayland,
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
                            minimize_cmd = true;
                            if !pending.is_empty() {
                                egui_winit::process_viewport_commands(
                                    &st.egui_ctx,
                                    &mut sess.viewport_info,
                                    std::mem::take(&mut pending),
                                    win,
                                    &mut actions_requested,
                                );
                            }
                            #[cfg(target_os = "windows")]
                            {
                                if let Ok(wh) = win.window_handle() {
                                    if let raw_window_handle::RawWindowHandle::Win32(h) =
                                        wh.as_raw()
                                    {
                                        win_frameless::minimize(
                                            h.hwnd.get() as *mut std::ffi::c_void
                                        );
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
                                    &mut sess.viewport_info,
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
                        &mut sess.viewport_info,
                        pending,
                        win,
                        &mut actions_requested,
                    );
                }
                sess.viewport_info.maximized = Some(st.is_maximized);
            }
            sess.viewport_info.events.clear();

            for action in actions_requested {
                match action {
                    ActionRequested::Cut => {
                        sess.egui_winit
                            .egui_input_mut()
                            .events
                            .push(egui::Event::Cut);
                    }
                    ActionRequested::Copy => {
                        sess.egui_winit
                            .egui_input_mut()
                            .events
                            .push(egui::Event::Copy);
                    }
                    ActionRequested::Paste => {
                        if let Some(text) = sess.egui_winit.clipboard_text() {
                            let norm = text.replace("\r\n", "\n");
                            if !norm.is_empty() {
                                sess.egui_winit
                                    .egui_input_mut()
                                    .events
                                    .push(egui::Event::Paste(norm));
                            }
                        }
                    }
                    ActionRequested::Screenshot(user_data) => {
                        let dims: [u32; 2] = win.inner_size().into();
                        let image = sess.painter.read_screen_rgba(dims);
                        sess.egui_winit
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

            (
                gl_ready,
                textures_delta,
                shapes,
                pixels_per_point,
                close_cmd,
                cancel_close,
                minimize_cmd,
                active_ui_anim,
            )
        };

        if st.app.take_hide_request()
            || (close_cmd
                && !cancel_close
                && st.app.should_close_to_tray()
                && !st.app.explicit_quit_requested())
        {
            // Commit only the primary font-atlas delta before hiding (non-Wayland keeps
            // the painter alive; Wayland tears it down cleanly in `enter_tray_mode`).
            if !should_park_windowless_for_tray(is_wayland) {
                Self::commit_sleep_textures_delta(st, gl_ready, textures_delta);
            }
            Self::enter_tray_mode(st, hidden, event_loop);
            return;
        }

        if close_cmd && !cancel_close {
            if gl_ready {
                if let Some(ref mut sess) = st.session {
                    for &id in &textures_delta.free {
                        sess.painter.free_texture(id);
                    }
                }
            }
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        if minimize_cmd && should_enter_minimized_sleep_on_command(is_wayland) {
            Self::commit_sleep_textures_delta(st, gl_ready, textures_delta);
            Self::enter_minimized_sleep(st, hidden, event_loop);
            return;
        }

        #[cfg(feature = "demo-capture")]
        let mut demo_capture_exit = false;

        {
            let Some(ref mut sess) = st.session else {
                return;
            };
            let phys_size = sess.gl_state.window.inner_size();
            let is_minimized = sess.gl_state.window.is_minimized() == Some(true);
            let dims: [u32; 2] = phys_size.into();
            if gl_ready && !gpu_occluded && dims[0] > 0 && dims[1] > 0 && !is_minimized {
                // Capture frame start BEFORE tessellation/swap so blocking VSync swaps on 60 Hz
                // displays never miss the next refresh (16.67ms >= 16ms -> stays at full 60 FPS),
                // while high-refresh displays (144-240 Hz, 4-7ms swaps) still wait until 16ms/33ms.
                let frame_start = Instant::now();
                st.last_paint_at = Some(frame_start);
                sess.gl_state.ensure_surface_size(phys_size);
                let mut released_disabled_gl = false;
                let glass_frame_id = if crate::ui::glass_gl::should_use_shader() {
                    Some(crate::ui::glass_gl::begin_frame())
                } else {
                    released_disabled_gl |=
                        crate::ui::glass_gl::release_gpu_resources(&sess.gl_state.gl);
                    None
                };
                let ambient_frame_id = crate::ui::ambient_gl::begin_frame();
                if !crate::ui::theme::backdrop_effects_enabled() {
                    released_disabled_gl |=
                        crate::ui::ambient_gl::release_gpu_resources(&sess.gl_state.gl);
                }
                if released_disabled_gl {
                    unsafe {
                        sess.gl_state.gl.finish();
                    }
                    crate::platform::trim_process_memory();
                }
                let clipped = st.egui_ctx.tessellate(shapes, pixels_per_point);
                sess.painter.clear(dims, [0.03, 0.03, 0.05, 1.0]);
                sess.painter.paint_and_update_textures(
                    dims,
                    pixels_per_point,
                    &clipped,
                    &textures_delta,
                );
                let fbos_released = glass_frame_id.is_some_and(|fid| {
                    crate::ui::glass_gl::release_unused_fbos(
                        &sess.gl_state.gl,
                        fid,
                        GLASS_FBO_IDLE_RELEASE_FRAMES,
                    )
                });
                let ambient_released = crate::ui::ambient_gl::release_unused_gpu_resources(
                    &sess.gl_state.gl,
                    ambient_frame_id,
                    AMBIENT_GPU_IDLE_RELEASE_FRAMES,
                );
                sess.gl_state.swap_buffers();
                let gpu_released = fbos_released || ambient_released;
                let app_trim = st.app.take_post_paint_trim_request();
                if (gpu_released || app_trim)
                    && !st.app.wants_smooth_lyrics_pacing()
                    && !active_ui_anim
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
                    sess.gl_state.window.set_visible(true);
                }

                #[cfg(feature = "demo-capture")]
                {
                    st.frame_count += 1;
                    if !st.screenshot_saved && st.frame_count >= 4 {
                        if let Ok(path) = std::env::var("EFRAME_SCREENSHOT_TO") {
                            st.screenshot_saved = true;
                            let img = sess.painter.read_screen_rgba(dims);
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
                            demo_capture_exit = true;
                        }
                    }
                }
            } else if gl_ready {
                // Preserve texture uploads (artwork, font atlas updates) produced during
                // occluded non-GPU frames so un-occluding never renders missing textures/glyphs.
                for (id, image_delta) in &textures_delta.set {
                    sess.painter.set_texture(*id, image_delta);
                }
                for &id in &textures_delta.free {
                    sess.painter.free_texture(id);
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
                    st.next_repaint =
                        Some(st.next_repaint.map_or(retry_at, |prev| prev.min(retry_at)));
                }
            }
        }

        #[cfg(feature = "demo-capture")]
        if demo_capture_exit {
            Self::shutdown_once(st);
            event_loop.exit();
        }
    }
}

impl ApplicationHandler<RunnerEvent> for MotlyRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let (gl_config, gl_state) = match GlState::create_initial(event_loop, &mut self.cfg) {
            Ok(pair) => pair,
            Err(err) => {
                self.startup_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        let is_wayland = gl_state.is_wayland;

        let egui_ctx = egui::Context::default();
        let mut sess = match WindowSession::from_gl(event_loop, gl_state, &egui_ctx) {
            Ok(s) => s,
            Err(err) => {
                self.startup_error = Some(err);
                event_loop.exit();
                return;
            }
        };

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
        let mut app = factory(&egui_ctx, &sess.gl_state.window, wake_tray, sync_tray);
        app.attach_hidden_trim(schedule_hidden_trim);

        // Clear framebuffer to dark obsidian and swap once BEFORE showing to eliminate white flash.
        sess.present_dark_initial_frame();
        let mut initial_maximized = false;
        #[cfg(target_os = "windows")]
        if self.cfg.maximized {
            if let Ok(wh) = sess.gl_state.window.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    let hwnd = h.hwnd.get() as *mut std::ffi::c_void;
                    win_frameless::set_maximized(hwnd, true);
                    initial_maximized = win_frameless::is_maximized(hwnd);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        if self.cfg.maximized || sess.gl_state.window.is_maximized() {
            initial_maximized = true;
        }
        if initial_maximized {
            crate::ui::titlebar::set_window_maximized(true);
        }
        sess.gl_state.window.request_redraw();

        let window_cfg = NativeWindowConfig {
            title: self.cfg.title.clone(),
            inner_size: self.cfg.inner_size,
            min_inner_size: self.cfg.min_inner_size,
            maximized: initial_maximized,
            decorations: self.cfg.decorations,
            icon_rgba: None,
        };

        self.state = Some(ActiveRunner {
            session: Some(sess),
            gl_config,
            is_wayland,
            base_decorations: self.cfg.decorations,
            base_min_inner_size: self.cfg.min_inner_size,
            miniplayer_inner_size: None,
            window_cfg,
            egui_ctx,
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
        if self.window_hidden.load(Ordering::Acquire) || st.session.is_none() {
            st.next_repaint = None;
            st.redraw_queued_at = None;
            return;
        }
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            let now = Instant::now();
            let focused = st
                .session
                .as_ref()
                .is_some_and(|s| s.gl_state.window.has_focus());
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
                        if let Some(ref sess) = st.session {
                            sess.gl_state.window.request_redraw();
                        }
                    }
                } else {
                    st.next_repaint = None;
                    if !is_redraw_pending_within(st.redraw_queued_at, now, REDRAW_QUEUE_TIMEOUT) {
                        st.redraw_queued_at = Some(now);
                        if let Some(ref sess) = st.session {
                            sess.gl_state.window.request_redraw();
                        }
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
                    TrayWakeOutcome::ShowWindow(activation_token) => {
                        Self::activate_and_focus_window(
                            st,
                            &self.window_hidden,
                            event_loop,
                            activation_token,
                        );
                    }
                    TrayWakeOutcome::PumpVisibleUi => {
                        if st.is_wayland || !Self::is_gpu_occluded(st) {
                            Self::resume_visible_rendering(st, event_loop);
                        } else {
                            st.next_repaint = Some(Instant::now());
                        }
                    }
                    TrayWakeOutcome::ForwardHiddenActions => {
                        st.app.forward_pending_tray_actions_while_hidden();
                        if st.app.explicit_quit_requested() {
                            Self::shutdown_once(st);
                            event_loop.exit();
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
                if let Some(ref mut sess) = st.session {
                    if sess.gl_state.window.has_focus() {
                        sess.egui_winit.on_mouse_motion(delta);
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(st) = self.state.as_mut() else {
            return;
        };

        if matches!(event, WindowEvent::Destroyed) {
            if should_ignore_destroyed_window(
                window_id,
                st.session.as_ref().map(|s| s.window_id),
                st.session.is_some(),
            ) {
                return;
            }
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        if st.session.as_ref().is_none_or(|s| s.window_id != window_id) {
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
        let is_minimized = st
            .session
            .as_ref()
            .and_then(|s| s.gl_state.window.is_minimized());
        let restore_trigger = classify_window_restore_event(&event, is_minimized);
        if st.minimized_sleep {
            let elapsed = st
                .minimized_sleep_since
                .map_or(WAYLAND_MINIMIZE_SETTLE_GRACE, |t| t.elapsed());
            let wake =
                should_wake_from_minimized_sleep(&event, is_minimized, st.is_wayland, elapsed);
            if wake {
                Self::wake_from_minimized(st, &self.window_hidden, event_loop, false);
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
            if let Some(ref sess) = st.session {
                sess.gl_state.window.request_user_attention(None);
            }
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
                if let Some(ref mut sess) = st.session {
                    if sess.gl_state.ensure_current() {
                        Self::flush_pending_textures_into(
                            &mut st.pending_textures_delta,
                            &mut sess.painter,
                        );
                    }
                    sess.gl_state.resize(*size);
                }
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
        let Some((resp_repaint, inner)) = st.session.as_mut().map(|sess| {
            let resp = sess
                .egui_winit
                .on_window_event(&sess.gl_state.window, &event);
            (resp.repaint, sess.gl_state.window.inner_size())
        }) else {
            return;
        };
        if is_scale_changed {
            Self::sync_maximized_state(st);
            if inner.width > 0 && inner.height > 0 && is_minimized != Some(true) {
                Self::resume_visible_rendering(st, event_loop);
            }
        } else if resp_repaint && !st.occluded && is_minimized != Some(true) {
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

        let is_minimized = st
            .session
            .as_ref()
            .is_some_and(|s| s.gl_state.window.is_minimized() == Some(true));
        if !self.window_hidden.load(Ordering::Acquire) && is_minimized {
            Self::enter_minimized_sleep(st, &self.window_hidden, event_loop);
            return;
        }

        if self.window_hidden.load(Ordering::Acquire) || st.session.is_none() || is_minimized {
            st.next_repaint = None;
            st.redraw_queued_at = None;
            let now = Instant::now();
            if st.hidden_trim.poll_due(now) {
                // Zero OpenGL calls while hidden/minimized (context is detached or destroyed
                // so the GPU driver never re-enters or faults private pages back into RAM).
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

        let focused = st
            .session
            .as_ref()
            .is_some_and(|s| s.gl_state.window.has_focus());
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
                        if let Some(ref sess) = st.session {
                            sess.gl_state.window.request_redraw();
                        }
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
                if let Some(ref sess) = st.session {
                    sess.gl_state.window.request_redraw();
                }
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
                    if let Some(ref sess) = st.session {
                        sess.gl_state.window.request_redraw();
                    }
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
                        active_ui_anim && !st.is_wayland,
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
            active_ui_anim && !st.is_wayland,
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
        slot.attach(Arc::new(move |token| {
            let _ = act_proxy.send_event(RunnerEvent::WakeFromTray(
                TrayWakeIntent::show_with_token(token),
            ));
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

        // Straggler Action arriving after window is hidden forwards to headless audio
        // without flashing or restoring the window.
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::Action, false, true),
            TrayWakeOutcome::ForwardHiddenActions
        );

        // Explicit Show always restores/focuses and preserves sanitized activation token.
        assert_eq!(
            classify_tray_wake(TrayWakeIntent::show(), false, true),
            TrayWakeOutcome::ShowWindow(None)
        );
        assert_eq!(
            classify_tray_wake(
                TrayWakeIntent::show_with_token(Some("kwin-tok".into())),
                false,
                false
            ),
            TrayWakeOutcome::ShowWindow(Some("kwin-tok".into()))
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
}
