// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure Wayland/GL sleep, non-blocking swap pacing, and windowless tray lifecycle helpers.
//!
//! Kept isolated from `runner.rs` so every platform transition invariant is small,
//! readable, and covered by deterministic cross-platform unit tests.

use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use glutin::surface::SwapInterval;
use winit::event::WindowEvent;
use winit::window::WindowId;

/// Minimum frame interval when swap interval is non-blocking (`SwapInterval::DontWait`
/// on Wayland) so animations cap smoothly at ~125 Hz instead of spinning without VSync.
pub(crate) const WAYLAND_NON_BLOCKING_MIN_FRAME_INTERVAL: Duration = Duration::from_millis(8);

/// Grace period after entering Wayland taskbar-minimize sleep during which stray
/// compositor `configure` resizes and pointer events are ignored.
pub(crate) const WAYLAND_MINIMIZE_SETTLE_GRACE: Duration = Duration::from_millis(350);

/// Selects the EGL/GLX/WGL swap interval.
///
/// On Wayland (e.g. KDE Plasma KWin), Mesa's `SwapInterval::Wait(1)` blocks inside
/// `eglSwapBuffers` waiting for a `wl_surface.frame` callback that compositors stop
/// emitting while a window is minimized or occluded, freezing the entire winit loop.
/// `winit`'s Wayland backend already paces `request_redraw()` via frame callbacks, so
/// `SwapInterval::DontWait` avoids deadlocks without unbounded spinning.
pub(crate) const fn preferred_swap_interval(is_wayland: bool) -> SwapInterval {
    if is_wayland {
        SwapInterval::DontWait
    } else {
        SwapInterval::Wait(NonZeroU32::MIN)
    }
}

/// Returns `true` when sleep suspension should shrink the swapchain to 1×1 and detach
/// the OpenGL context (`X11`/`Windows`/`macOS`). On Wayland taskbar-minimize, keeping
/// the EGL surface attached avoids Mesa/KWin surface desync on wake, while Tray Hide
/// tears down the entire window + GL session (`should_park_windowless_for_tray`) for
/// true ~3–5 MB RAM.
pub(crate) const fn should_shrink_and_detach_gl_on_sleep(is_wayland: bool) -> bool {
    !is_wayland
}

/// On Wayland, `Window::set_visible(false)` is a no-op in `winit 0.30`. Tearing down the
/// native `Window` + `GlSurface` + `GlContext` + `Painter` while keeping `App`, audio,
/// `egui::Context`, and `EGLDisplay` alive hides the app genuinely from both screen and
/// taskbar at ~3–5 MB RAM and 0% CPU.
pub(crate) const fn should_park_windowless_for_tray(is_wayland: bool) -> bool {
    is_wayland
}

/// Returns `true` when an explicit `ViewportCommand::Minimized(true)` (e.g. clicking
/// MotlySCL's custom titlebar minimize button) should transition directly into
/// `minimized_sleep` because Wayland `winit 0.30` never reports `is_minimized() == Some(true)`
/// or `Resized(0, 0)`.
pub(crate) const fn should_enter_minimized_sleep_on_command(is_wayland: bool) -> bool {
    is_wayland
}

/// Returns `true` when an incoming Tray Hide request is redundant and can park directly.
///
/// - On Wayland: redundant only once the window session has already been torn down
///   (so Minimized-on-Taskbar -> Hide-to-Tray still upgrades cleanly to windowless tray).
/// - On X11/Windows/macOS: redundant once hidden and not in taskbar-minimized sleep.
pub(crate) const fn should_skip_redundant_tray_hide(
    already_hidden: bool,
    minimized_sleep: bool,
    has_window_session: bool,
    is_wayland: bool,
) -> bool {
    if is_wayland {
        already_hidden && !has_window_session
    } else {
        already_hidden && !minimized_sleep
    }
}

/// Returns `true` when a `Tray -> Show` / Single-Instance activation on Wayland should
/// recreate the native window (with compositor-issued `XDG_ACTIVATION_TOKEN`).
///
/// Covers:
/// 1. Parked windowless tray sessions (`!has_window_session`),
/// 2. Wayland taskbar-minimized windows (`minimized_sleep`), and
/// 3. Live but unfocused Wayland windows receiving a compositor-issued activation token
///    (because `winit 0.30`'s `focus_window()` is a no-op on Wayland and only
///    `WindowAttributesExtStartupNotify::with_activation_token` applies the token).
///
/// Already-focused live windows never recreate needlessly.
pub(crate) const fn should_recreate_wayland_window_on_show(
    is_wayland: bool,
    has_window_session: bool,
    minimized_sleep: bool,
    window_focused: bool,
    has_activation_token: bool,
) -> bool {
    is_wayland
        && (!has_window_session || minimized_sleep || (has_activation_token && !window_focused))
}

/// Returns `true` when `WindowEvent::Destroyed` belongs to a window intentionally torn
/// down for Wayland windowless tray parking (or stale old window ID) and MUST NOT exit
/// the event loop.
pub(crate) fn should_ignore_destroyed_window(
    event_window_id: WindowId,
    active_window_id: Option<WindowId>,
    has_window_session: bool,
) -> bool {
    !has_window_session || active_window_id != Some(event_window_id)
}

pub(crate) fn clamp_non_blocking_swap_deadline(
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

pub(crate) fn merge_textures_delta(dst: &mut egui::TexturesDelta, src: egui::TexturesDelta) {
    dst.append(src);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowRestoreTrigger {
    None,
    RestoreAndRedraw,
    InputWhileParked,
}

pub(crate) fn classify_window_restore_event(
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

pub(crate) fn should_wake_from_minimized_sleep(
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

#[cfg(test)]
mod tests {
    use super::*;
    use winit::dpi::{PhysicalPosition, PhysicalSize};
    use winit::event::{DeviceId, MouseScrollDelta, TouchPhase};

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
        assert_eq!(
            clamp_non_blocking_swap_deadline(now, t0, now, true),
            t0 + WAYLAND_NON_BLOCKING_MIN_FRAME_INTERVAL
        );
        assert_eq!(clamp_non_blocking_swap_deadline(now, t0, now, false), now);
        let later = t0 + Duration::from_millis(25);
        assert_eq!(
            clamp_non_blocking_swap_deadline(later, t0, now, true),
            later
        );
    }

    #[test]
    fn wayland_windowless_tray_and_show_decisions_are_exact() {
        assert!(should_park_windowless_for_tray(true));
        assert!(!should_park_windowless_for_tray(false));
        assert!(should_enter_minimized_sleep_on_command(true));
        assert!(!should_enter_minimized_sleep_on_command(false));

        // Wayland: already parked windowless skips re-hide; minimized-on-taskbar (session=true)
        // still upgrades to windowless tray hide.
        assert!(should_skip_redundant_tray_hide(true, false, false, true));
        assert!(!should_skip_redundant_tray_hide(true, true, true, true));
        assert!(!should_skip_redundant_tray_hide(false, false, true, true));

        // Non-Wayland: minimized -> tray still transitions; already hidden in tray skips.
        assert!(!should_skip_redundant_tray_hide(true, true, true, false));
        assert!(should_skip_redundant_tray_hide(true, false, true, false));
        assert!(!should_skip_redundant_tray_hide(false, false, true, false));

        // Wayland Show recreates when windowless, minimized, or unfocused with a valid token,
        // but leaves an already-focused (or token-less visible) window untouched.
        assert!(should_recreate_wayland_window_on_show(
            true, false, false, false, false
        ));
        assert!(should_recreate_wayland_window_on_show(
            true, true, true, false, false
        ));
        assert!(should_recreate_wayland_window_on_show(
            true, true, false, false, true
        ));
        assert!(!should_recreate_wayland_window_on_show(
            true, true, false, true, true
        ));
        assert!(!should_recreate_wayland_window_on_show(
            true, true, false, false, false
        ));
        assert!(!should_recreate_wayland_window_on_show(
            false, false, false, false, true
        ));
        assert!(!should_recreate_wayland_window_on_show(
            false, true, true, false, true
        ));

        // Destroyed events for parked or stale window IDs must not terminate the event loop.
        let win_a = WindowId::dummy();
        assert!(should_ignore_destroyed_window(win_a, None, false));
        assert!(should_ignore_destroyed_window(win_a, Some(win_a), false));
        assert!(!should_ignore_destroyed_window(win_a, Some(win_a), true));
    }

    #[test]
    fn classify_window_restore_event_handles_wayland_unknown_minimize_state() {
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
            position: PhysicalPosition::new(10.0, 20.0),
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
            assert_eq!(
                classify_window_restore_event(&redraw, state),
                WindowRestoreTrigger::None
            );
        }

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
    fn wayland_minimized_sleep_filters_spurious_configure_wakes() {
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

        assert!(!should_wake_from_minimized_sleep(
            &redraw, None, true, early
        ));
        assert!(!should_wake_from_minimized_sleep(
            &redraw, None, true, long_later
        ));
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
