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
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Icon, UserAttentionType, Window, WindowAttributes, WindowId};

#[cfg(target_os = "linux")]
use winit::platform::x11::WindowAttributesExtX11 as _;

#[cfg(target_os = "windows")]
use crate::platform::win_frameless;

#[derive(Debug, Clone)]
pub enum RunnerEvent {
    RequestRepaint(Instant),
    WakeFromTray,
    SyncTray {
        track: Option<(String, String)>,
        playing: bool,
    },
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
    fn on_exit(&mut self, window: &Window);
}

pub type TraySyncFn = Arc<dyn Fn(Option<(String, String)>, bool) + Send + Sync>;

pub type AppFactory = Box<
    dyn FnOnce(&egui::Context, &Window, Arc<dyn Fn() + Send + Sync>, TraySyncFn) -> Box<dyn NativeApp>,
>;

// Drop order matters: GL context & surface MUST be destroyed BEFORE the native Window!
struct GlState {
    gl_context: Option<PossiblyCurrentContext>,
    gl_surface: Surface<WindowSurface>,
    gl: Arc<glow::Context>,
    window: Window,
}

impl GlState {
    fn create(event_loop: &ActiveEventLoop, cfg: &NativeWindowConfig) -> Result<Self, String> {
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
            attrs = attrs.with_name("motly-scl", "motly-scl");
        }

        if let Some((rgba, w, h)) = &cfg.icon_rgba {
            if let Ok(icon) = Icon::from_rgba(rgba.clone(), *w, *h) {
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

        let _ = gl_surface.set_swap_interval(&gl_context, SwapInterval::Wait(NonZeroU32::MIN));

        let gl = unsafe {
            Arc::new(glow::Context::from_loader_function(|s| {
                let cstr = CString::new(s).expect("valid C proc name");
                gl_display.get_proc_address(&cstr)
            }))
        };

        Ok(Self {
            gl_context: Some(gl_context),
            gl_surface,
            gl,
            window,
        })
    }

    fn resize(&self, physical_size: winit::dpi::PhysicalSize<u32>) {
        if physical_size.width == 0 || physical_size.height == 0 {
            return;
        }
        if let Some(ref ctx) = self.gl_context {
            let w = NonZeroU32::new(physical_size.width).unwrap();
            let h = NonZeroU32::new(physical_size.height).unwrap();
            self.gl_surface.resize(ctx, w, h);
        }
    }

    fn swap_buffers(&self) {
        if let Some(ref ctx) = self.gl_context {
            let _ = self.gl_surface.swap_buffers(ctx);
        }
    }

    fn release_context(&mut self) {
        if let Some(ctx) = self.gl_context.take() {
            let _ = ctx.make_not_current();
        }
    }
}

const STARTUP_TRIM_DELAY: Duration = Duration::from_secs(4);
/// One-shot post-hide settle delay (`22s`, just past the `20s` HTTP idle pool timeout and
/// `20s` idle audio output suspend) to reclaim pages faulted in by finishing background tasks
/// while hidden/minimized and not playing audio, before parking in `ControlFlow::Wait` at 0 Hz.
const IDLE_SETTLE_TRIM_DELAY: Duration = Duration::from_secs(22);
/// Maximum time a queued `request_redraw()` can suppress subsequent redraw requests before
/// expiring. Prevents a dropped/coalesced redraw during tray-restore or window-map transitions
/// from ever permanently stalling UI repaints.
const REDRAW_QUEUE_TIMEOUT: Duration = Duration::from_millis(120);

fn is_redraw_pending(queued_at: Option<Instant>, now: Instant) -> bool {
    queued_at.is_some_and(|t| now.saturating_duration_since(t) < REDRAW_QUEUE_TIMEOUT)
}

fn compute_wait_deadline(
    next_repaint: Option<Instant>,
    startup_trim_at: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let earliest = match (next_repaint, startup_trim_at) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    earliest.map(|t| t.max(now + Duration::from_millis(8)))
}

struct ActiveRunner {
    // Declare `painter` BEFORE `gl_state` so Rust drops OpenGL resources before the GL context.
    painter: egui_glow::Painter,
    gl_state: GlState,
    egui_ctx: egui::Context,
    egui_winit: egui_winit::State,
    viewport_info: ViewportInfo,
    app: Box<dyn NativeApp>,
    next_repaint: Option<Instant>,
    /// One-shot post-startup working-set trim deadline (~4s after first frame) that evicts
    /// one-shot OpenGL shader compiler, TLS cert setup, and startup JSON pages from the OS
    /// working set without releasing visible textures or causing flicker.
    startup_trim_at: Option<Instant>,
    idle_settle_trim_at: Option<Instant>,
    redraw_queued_at: Option<Instant>,
    first_frame_shown: bool,
    is_maximized: bool,
    minimized_sleep: bool,
    occluded: bool,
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
    fn shutdown_once(st: &mut ActiveRunner) {
        if st.shutdown_done {
            return;
        }
        st.shutdown_done = true;
        st.app.on_exit(&st.gl_state.window);
        st.painter.destroy();
    }

    fn flush_and_trim_working_set(st: &mut ActiveRunner) {
        // Run one minimal empty egui pass so queued `set_fonts(...)` (from
        // `reset_heavy_script_fonts`) actually swaps & drops the old `epaint::Fonts`
        // and CPU glyph atlas BEFORE we free GL textures and trim OS memory.
        st.suppress_repaint_cb.store(true, Ordering::Release);
        let flush_out = st.egui_ctx.run(egui::RawInput::default(), |_| {});
        st.suppress_repaint_cb.store(false, Ordering::Release);
        for (id, image_delta) in &flush_out.textures_delta.set {
            st.painter.set_texture(*id, image_delta);
        }
        for id in flush_out.textures_delta.free {
            st.painter.free_texture(id);
        }

        let delta = {
            let tex_mgr = st.egui_ctx.tex_manager();
            let mut tm = tex_mgr.write();
            tm.take_delta()
        };
        for id in delta.free {
            st.painter.free_texture(id);
        }
        unsafe {
            st.gl_state.gl.flush();
        }
        crate::platform::trim_process_memory();
    }

    fn enter_tray_mode(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        if hidden.load(Ordering::Acquire) && !st.minimized_sleep {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        st.minimized_sleep = false;
        st.occluded = false;
        hidden.store(true, Ordering::Release);
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;

        // Hide window first, release caches & trim RAM before parking at 0% CPU.
        #[cfg(target_os = "windows")]
        if let Ok(wh) = st.gl_state.window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                win_frameless::hide_to_tray(h.hwnd.get() as *mut std::ffi::c_void);
            }
        }
        #[cfg(not(target_os = "windows"))]
        st.gl_state.window.set_visible(false);
        st.app.on_hide_to_tray(&st.egui_ctx, &st.gl_state.window);
        Self::flush_and_trim_working_set(st);
        let settle_at = Instant::now() + IDLE_SETTLE_TRIM_DELAY;
        st.idle_settle_trim_at = Some(settle_at);
        event_loop.set_control_flow(ControlFlow::WaitUntil(settle_at));
    }

    fn enter_minimized_sleep(
        st: &mut ActiveRunner,
        hidden: &Arc<AtomicBool>,
        event_loop: &ActiveEventLoop,
    ) {
        if !st.first_frame_shown || st.minimized_sleep || hidden.load(Ordering::Acquire) {
            return;
        }
        st.minimized_sleep = true;
        st.occluded = false;
        hidden.store(true, Ordering::Release);
        st.next_repaint = None;
        st.startup_trim_at = None;
        st.redraw_queued_at = None;

        // Release GPU textures, heavy CJK fonts, and trim working set while keeping
        // the Taskbar button intact and routing track changes via HeadlessController.
        st.app.on_minimize_to_taskbar(&st.egui_ctx);
        Self::flush_and_trim_working_set(st);
        let settle_at = Instant::now() + IDLE_SETTLE_TRIM_DELAY;
        st.idle_settle_trim_at = Some(settle_at);
        event_loop.set_control_flow(ControlFlow::WaitUntil(settle_at));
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

    fn wake_from_minimized(st: &mut ActiveRunner, hidden: &Arc<AtomicBool>) {
        if !st.minimized_sleep {
            return;
        }
        st.minimized_sleep = false;
        st.occluded = false;
        st.idle_settle_trim_at = None;
        hidden.store(false, Ordering::Release);
        st.app.on_restore_from_minimize();
        Self::raise_window_to_front(&st.gl_state.window);
        let now = Instant::now();
        st.next_repaint = Some(now);
        st.redraw_queued_at = Some(now);
        st.gl_state.window.request_redraw();
    }

    fn restore_from_tray(st: &mut ActiveRunner, hidden: &Arc<AtomicBool>) {
        st.minimized_sleep = false;
        st.occluded = false;
        st.idle_settle_trim_at = None;
        st.redraw_queued_at = None;
        // Clear `hidden` BEFORE showing the native window so Win32/X11/AppKit paint & focus
        // events delivered during show are never discarded.
        hidden.store(false, Ordering::Release);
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
        let now = Instant::now();
        st.next_repaint = Some(now);
        st.redraw_queued_at = Some(now);
        st.gl_state.window.request_redraw();
    }

    fn activate_and_focus_window(st: &mut ActiveRunner, hidden: &Arc<AtomicBool>) {
        if st.minimized_sleep {
            st.gl_state.window.set_minimized(false);
            Self::wake_from_minimized(st, hidden);
        } else if hidden.load(Ordering::Acquire) || st.gl_state.window.is_visible() == Some(false) {
            Self::restore_from_tray(st, hidden);
        } else {
            st.occluded = false;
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
            let now = Instant::now();
            st.next_repaint = Some(now);
            st.redraw_queued_at = Some(now);
            st.gl_state.window.request_redraw();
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
        st.viewport_info.maximized = Some(st.is_maximized);
        let mut raw_input = st.egui_winit.take_egui_input(win);
        raw_input
            .viewports
            .insert(ViewportId::ROOT, st.viewport_info.clone());

        // Suppress redundant UI-thread repaint proxy wakes during `egui_ctx.run`:
        // `full_output.viewport_output` already carries the authoritative `repaint_delay`,
        // while background threads (`thread::current().id() != ui_thread_id`) still wake normally.
        st.suppress_repaint_cb.store(true, Ordering::Release);
        let full_output = st.egui_ctx.run(raw_input, |ctx| {
            st.app.update(ctx, win);
        });
        st.suppress_repaint_cb.store(false, Ordering::Release);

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
        for (
            _,
            ViewportOutput {
                commands,
                repaint_delay,
                ..
            },
        ) in viewport_output
        {
            if !hidden.load(Ordering::Acquire) && !st.occluded && repaint_delay < Duration::MAX {
                let when = Instant::now() + repaint_delay;
                match st.next_repaint {
                    None => st.next_repaint = Some(when),
                    Some(prev) if when < prev => st.next_repaint = Some(when),
                    _ => {}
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
            for (id, image_delta) in &textures_delta.set {
                if *id == egui::TextureId::default() {
                    st.painter.set_texture(*id, image_delta);
                }
            }
            for &id in &textures_delta.free {
                st.painter.free_texture(id);
            }
            Self::enter_tray_mode(st, hidden, event_loop);
            return;
        }

        if close_cmd && !cancel_close {
            for &id in &textures_delta.free {
                st.painter.free_texture(id);
            }
            Self::shutdown_once(st);
            event_loop.exit();
            return;
        }

        let dims: [u32; 2] = win.inner_size().into();
        if !st.occluded && dims[0] > 0 && dims[1] > 0 && win.is_minimized() != Some(true) {
            let clipped = st.egui_ctx.tessellate(shapes, pixels_per_point);
            st.painter.clear(dims, [0.03, 0.03, 0.05, 1.0]);
            st.painter
                .paint_and_update_textures(dims, pixels_per_point, &clipped, &textures_delta);
            st.gl_state.swap_buffers();

            if !st.first_frame_shown {
                st.first_frame_shown = true;
                st.startup_trim_at = Some(Instant::now() + STARTUP_TRIM_DELAY);
                win.set_visible(true);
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
        } else {
            // Preserve texture uploads (artwork, font atlas updates) produced during
            // occluded non-GPU frames so un-occluding never renders missing textures/glyphs.
            for (id, image_delta) in &textures_delta.set {
                st.painter.set_texture(*id, image_delta);
            }
            for &id in &textures_delta.free {
                st.painter.free_texture(id);
            }
        }
    }
}

impl ApplicationHandler<RunnerEvent> for MotlyRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let gl_state = match GlState::create(event_loop, &self.cfg) {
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

        let egui_ctx = egui::Context::default();
        let max_tex = painter.max_texture_side();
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
        let wake_tray: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = tray_proxy.send_event(RunnerEvent::WakeFromTray);
        });
        let sync_proxy = self.proxy.clone();
        let sync_tray: TraySyncFn = Arc::new(move |track, playing| {
            let _ = sync_proxy.send_event(RunnerEvent::SyncTray { track, playing });
        });

        let factory = self.factory.take().expect("AppFactory called once");
        let app = factory(&egui_ctx, &gl_state.window, wake_tray, sync_tray);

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
            next_repaint: Some(Instant::now()),
            startup_trim_at: None,
            idle_settle_trim_at: None,
            redraw_queued_at: Some(Instant::now()),
            first_frame_shown: false,
            is_maximized: initial_maximized,
            minimized_sleep: false,
            occluded: false,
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
            let trim_only = st
                .startup_trim_at
                .is_some_and(|t| t <= now + Duration::from_millis(5))
                && st
                    .next_repaint
                    .is_none_or(|r| r > now + Duration::from_millis(5));
            if !trim_only {
                if st.occluded {
                    // macOS ignores/defers `window.request_redraw()` while occluded;
                    // arm an immediate non-GPU step for `about_to_wait` instead so
                    // background track auto-advance and async events never stall.
                    st.next_repaint = Some(now);
                } else {
                    st.next_repaint = None;
                    if !is_redraw_pending(st.redraw_queued_at, now) {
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
            RunnerEvent::WakeFromTray => {
                if st.app.explicit_quit_requested() {
                    Self::shutdown_once(st);
                    event_loop.exit();
                    return;
                }
                Self::activate_and_focus_window(st, &self.window_hidden);
            }
            RunnerEvent::SyncTray { track, playing } => {
                let meta = track.as_ref().map(|(t, a)| (t.as_str(), a.as_str()));
                st.app.on_headless_tray_sync(meta, playing);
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
        if st.minimized_sleep {
            let restoring = st.gl_state.window.is_minimized() != Some(true)
                && (matches!(event, WindowEvent::Resized(sz) if sz.width > 0 && sz.height > 0)
                    || matches!(
                        event,
                        WindowEvent::Focused(true)
                            | WindowEvent::RedrawRequested
                            | WindowEvent::Occluded(false)
                    ));
            if restoring {
                Self::wake_from_minimized(st, &self.window_hidden);
            } else {
                return;
            }
        }

        // Critical: while hidden in System Tray, ignore ALL focus/move/occlusion/redraw events!
        if self.window_hidden.load(Ordering::Acquire) {
            return;
        }

        if let WindowEvent::Occluded(occ) = event {
            st.occluded = occ;
            if occ {
                st.redraw_queued_at = None;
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
            let now = Instant::now();
            st.next_repaint = Some(now);
            st.redraw_queued_at = Some(now);
            st.gl_state.window.request_redraw();
        }

        if matches!(event, WindowEvent::Focused(true)) {
            st.gl_state.window.request_user_attention(None);
            st.redraw_queued_at = None;
            st.next_repaint = Some(Instant::now());
        }

        if let WindowEvent::Resized(size) = &event {
            if (size.width == 0 && size.height == 0)
                || st.gl_state.window.is_minimized() == Some(true)
            {
                Self::enter_minimized_sleep(st, &self.window_hidden, event_loop);
                return;
            }
            st.gl_state.resize(*size);
            #[cfg(target_os = "windows")]
            if let Ok(wh) = st.gl_state.window.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                    let max = win_frameless::is_maximized(h.hwnd.get() as *mut std::ffi::c_void);
                    if st.is_maximized != max {
                        st.is_maximized = max;
                        crate::ui::titlebar::set_window_maximized(max);
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let max = st.gl_state.window.is_maximized();
                if st.is_maximized != max {
                    st.is_maximized = max;
                    crate::ui::titlebar::set_window_maximized(max);
                }
            }
            if !st.occluded {
                st.redraw_queued_at = None;
                st.next_repaint = Some(Instant::now());
            }
        }

        if matches!(event, WindowEvent::RedrawRequested) {
            Self::paint_frame(st, &self.window_hidden, event_loop);
            return;
        }

        let resp = st.egui_winit.on_window_event(&st.gl_state.window, &event);
        if resp.repaint && !st.occluded && st.gl_state.window.is_minimized() != Some(true) {
            st.next_repaint = Some(Instant::now());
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
            if let Some(trim_at) = st.idle_settle_trim_at {
                let now = Instant::now();
                if now >= trim_at {
                    st.idle_settle_trim_at = None;
                    if !st.app.is_background_playback_active() {
                        crate::platform::trim_process_memory();
                    }
                    event_loop.set_control_flow(ControlFlow::Wait);
                } else {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(trim_at));
                }
            } else {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            return;
        }

        let now = Instant::now();
        if let Some(trim_at) = st.startup_trim_at {
            if now >= trim_at {
                st.startup_trim_at = None;
                crate::platform::trim_process_memory();
            }
        }

        if let Some(when) = st.next_repaint {
            if when <= now {
                st.next_repaint = None;
                if st.occluded {
                    // Occluded windows defer RedrawRequested on macOS: step non-GPU
                    // state (audio track advance, OAuth completion) and park again.
                    Self::paint_frame(st, &self.window_hidden, event_loop);
                } else if !is_redraw_pending(st.redraw_queued_at, now) {
                    st.redraw_queued_at = Some(now);
                    st.gl_state.window.request_redraw();
                }
                if !event_loop.exiting() {
                    if let Some(target) = compute_wait_deadline(None, st.startup_trim_at, now) {
                        event_loop.set_control_flow(ControlFlow::WaitUntil(target));
                    } else {
                        event_loop.set_control_flow(ControlFlow::Wait);
                    }
                }
                return;
            }
        }

        if let Some(target) = compute_wait_deadline(st.next_repaint, st.startup_trim_at, now) {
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
            let _ = act_proxy.send_event(RunnerEvent::WakeFromTray);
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
        assert_eq!(compute_wait_deadline(None, None, now), None);

        let trim = now + Duration::from_secs(4);
        assert_eq!(compute_wait_deadline(None, Some(trim), now), Some(trim));

        let repaint = now + Duration::from_millis(250);
        assert_eq!(
            compute_wait_deadline(Some(repaint), Some(trim), now),
            Some(repaint)
        );

        let trim_soon = now + Duration::from_millis(20);
        assert_eq!(
            compute_wait_deadline(Some(repaint), Some(trim_soon), now),
            Some(trim_soon)
        );

        // Tiny sub-8ms timer is clamped so the event loop never hot-spins.
        let tiny = now + Duration::from_millis(1);
        let clamped = compute_wait_deadline(Some(tiny), None, now).unwrap();
        assert!(clamped >= now + Duration::from_millis(8));
    }

    #[test]
    fn redraw_pending_expires_so_dropped_redraw_never_stalls_restore() {
        let now = Instant::now();
        assert!(!is_redraw_pending(None, now));
        assert!(is_redraw_pending(Some(now), now + Duration::from_millis(20)));
        assert!(!is_redraw_pending(
            Some(now),
            now + REDRAW_QUEUE_TIMEOUT + Duration::from_millis(1)
        ));
    }
}
