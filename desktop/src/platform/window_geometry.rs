// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Cross-platform window geometry helpers: monitor work-area bounds, bottom-right Miniplayer
//! placement, work-area clamping, and normal/maximized window state inspection.

use winit::window::Window;

/// Default logical inner size for the main application window.
pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [1180.0, 760.0];
/// Minimum logical inner size for the full application window.
pub const MIN_WINDOW_SIZE: [f32; 2] = [620.0, 400.0];
/// Upper sanity bound for persisted logical window size.
pub const MAX_SAVED_WINDOW_SIZE: [f32; 2] = [7680.0, 4320.0];
/// Logical margin (in points) inset from the bottom-right edges of the monitor work area.
pub const MINIPLAYER_WORK_AREA_MARGIN_PT: f32 = 20.0;

/// Usable desktop work area in physical pixels (`left..right`, `top..bottom`), excluding the
/// OS taskbar/dock where exposed by the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkAreaPx {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Validates and clamps a full-window logical size. Returns `None` if non-finite or smaller
/// than the minimum full-window dimensions (so Miniplayer sizes are never persisted as main size).
pub fn sanitize_window_size(size: [f32; 2]) -> Option<[f32; 2]> {
    let [w, h] = size;
    if !w.is_finite() || !h.is_finite() {
        return None;
    }
    if w < MIN_WINDOW_SIZE[0] || h < MIN_WINDOW_SIZE[1] {
        return None;
    }
    Some([
        w.clamp(MIN_WINDOW_SIZE[0], MAX_SAVED_WINDOW_SIZE[0]),
        h.clamp(MIN_WINDOW_SIZE[1], MAX_SAVED_WINDOW_SIZE[1]),
    ])
}

/// Computes the physical outer position `[x, y]` that places a `mini_size_px` window cleanly in
/// the bottom-right corner of `work`, inset by `margin_px` on both edges.
pub fn compute_miniplayer_corner_pos(
    work: WorkAreaPx,
    mini_size_px: [i32; 2],
    margin_px: i32,
) -> [i32; 2] {
    let margin = margin_px.max(0);
    let w = mini_size_px[0].max(1);
    let h = mini_size_px[1].max(1);
    let max_x = (work.right - w - margin).max(work.left);
    let max_y = (work.bottom - h - margin).max(work.top);
    let min_x = (work.left + margin).min(max_x);
    let min_y = (work.top + margin).min(max_y);
    [max_x.max(min_x), max_y.max(min_y)]
}

/// Computes `(ptMaxPosition, ptMaxSize)` for Win32 `WM_GETMINMAXINFO` relative to the monitor
/// currently hosting the window so maximizing on a secondary display larger than (or at a
/// different DPI from) the primary display fits `rc_work` cleanly without overflowing.
#[cfg(any(target_os = "windows", test))]
pub fn compute_maximized_minmax_bounds(
    rc_work: WorkAreaPx,
    rc_monitor: WorkAreaPx,
) -> ([i32; 2], [i32; 2]) {
    let pos_x = rc_work.left.saturating_sub(rc_monitor.left);
    let pos_y = rc_work.top.saturating_sub(rc_monitor.top);
    let width = rc_work.right.saturating_sub(rc_work.left).max(1);
    let mut height = rc_work.bottom.saturating_sub(rc_work.top).max(1);
    // Auto-hide taskbar spans the full monitor rect; reserve 1px at bottom so hover still reveals it.
    if rc_work == rc_monitor {
        height = height.saturating_sub(1).max(1);
    }
    ([pos_x, pos_y], [width, height])
}

/// Clamps a saved window outer position `[x, y]` so the window stays fully inside `work`
/// (e.g., after monitor disconnect or layout change).
pub fn clamp_pos_to_work_area(pos: [i32; 2], win_size_px: [i32; 2], work: WorkAreaPx) -> [i32; 2] {
    let w = win_size_px[0].max(1);
    let h = win_size_px[1].max(1);
    let max_x = (work.right - w).max(work.left);
    let max_y = (work.bottom - h).max(work.top);
    [pos[0].clamp(work.left, max_x), pos[1].clamp(work.top, max_y)]
}

/// Queries the active monitor's usable work area in physical pixels.
pub fn current_work_area_px(window: &Window) -> Option<WorkAreaPx> {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::HasWindowHandle as _;
        use windows_sys::Win32::Foundation::{HWND, RECT};
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };

        if let Ok(wh) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                let hwnd = h.hwnd.get() as HWND;
                let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                if !monitor.is_null() {
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        rcMonitor: RECT {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: 0,
                        },
                        rcWork: RECT {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: 0,
                        },
                        dwFlags: 0,
                    };
                    if unsafe { GetMonitorInfoW(monitor, &mut mi) != 0 } {
                        let work = WorkAreaPx {
                            left: mi.rcWork.left,
                            top: mi.rcWork.top,
                            right: mi.rcWork.right,
                            bottom: mi.rcWork.bottom,
                        };
                        if work.right > work.left && work.bottom > work.top {
                            return Some(work);
                        }
                    }
                }
            }
        }
    }

    let monitor = window
        .current_monitor()
        .or_else(|| window.primary_monitor())?;
    let pos = monitor.position();
    let size = monitor.size();
    let scale = monitor.scale_factor().max(1.0);
    // Reserve standard OS chrome on non-Windows where winit returns full monitor bounds.
    let top_inset = if cfg!(target_os = "macos") {
        (28.0 * scale).round() as i32
    } else {
        0
    };
    let bottom_inset = if cfg!(target_os = "macos") {
        (72.0 * scale).round() as i32
    } else if cfg!(target_os = "linux") {
        (48.0 * scale).round() as i32
    } else {
        0
    };
    let left = pos.x;
    let top = pos.y + top_inset;
    let right = pos.x + size.width as i32;
    let bottom = (pos.y + size.height as i32 - bottom_inset).max(top + 1);
    Some(WorkAreaPx {
        left,
        top,
        right,
        bottom,
    })
}

/// Authoritative maximized check across all platforms (handles Win32 frameless `IsZoomed`).
pub fn is_window_actually_maximized(window: &Window) -> bool {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::HasWindowHandle as _;
        if let Ok(wh) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                return crate::platform::win_frameless::is_maximized(
                    h.hwnd.get() as *mut std::ffi::c_void
                );
            }
        }
    }
    window.is_maximized()
}

/// Returns `true` if the window is currently maximized or minimized from a maximized state
/// (so quitting from the taskbar preserves `window_maximized = true`).
pub fn should_persist_maximized(window: &Window, was_maximized_before_minimize: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::HasWindowHandle as _;
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowPlacement, IsIconic, IsZoomed, SW_SHOWMAXIMIZED, WINDOWPLACEMENT,
            WPF_RESTORETOMAXIMIZED,
        };
        if let Ok(wh) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() {
                let hwnd = h.hwnd.get() as HWND;
                if unsafe { IsZoomed(hwnd) != 0 } {
                    return true;
                }
                if unsafe { IsIconic(hwnd) != 0 } {
                    let mut wp = WINDOWPLACEMENT {
                        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    if unsafe { GetWindowPlacement(hwnd, &mut wp) != 0 } {
                        return wp.showCmd == SW_SHOWMAXIMIZED as u32
                            || (wp.flags & WPF_RESTORETOMAXIMIZED) != 0;
                    }
                    return was_maximized_before_minimize;
                }
                return false;
            }
        }
    }

    if window.is_minimized() == Some(true) {
        was_maximized_before_minimize
    } else {
        window.is_maximized()
    }
}

/// On Windows, queries `GetWindowPlacement` for the OS-remembered unmaximized outer position
/// (`[x, y]` in physical pixels) when the window started maximized and has no recorded normal pos yet.
#[cfg(target_os = "windows")]
pub fn windows_normal_outer_pos_px(window: &Window) -> Option<[i32; 2]> {
    use raw_window_handle::HasWindowHandle as _;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};

    let wh = window.window_handle().ok()?;
    let raw_window_handle::RawWindowHandle::Win32(h) = wh.as_raw() else {
        return None;
    };
    let hwnd = h.hwnd.get() as HWND;
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut wp) != 0 } {
        let rc = wp.rcNormalPosition;
        if rc.right > rc.left && rc.bottom > rc.top {
            return Some([rc.left, rc.top]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_placement_insets_from_bottom_right_work_area() {
        // 1920x1080 screen with 40px bottom taskbar -> rcWork = (0, 0, 1920, 1040)
        let work = WorkAreaPx {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let pos = compute_miniplayer_corner_pos(work, [380, 134], 20);
        assert_eq!(pos, [1920 - 380 - 20, 1040 - 134 - 20]);

        // Secondary monitor to the left of primary (negative coordinates)
        let left_mon = WorkAreaPx {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        let pos_left = compute_miniplayer_corner_pos(left_mon, [380, 134], 20);
        assert_eq!(pos_left, [-400, 886]);
    }

    #[test]
    fn clamp_pos_keeps_dragged_miniplayer_on_screen() {
        let work = WorkAreaPx {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(
            clamp_pos_to_work_area([3000, 2000], [380, 134], work),
            [1540, 906]
        );
        assert_eq!(clamp_pos_to_work_area([-500, -100], [380, 134], work), [0, 0]);
        assert_eq!(
            clamp_pos_to_work_area([400, 300], [380, 134], work),
            [400, 300]
        );
    }

    #[test]
    fn sanitize_window_size_rejects_miniplayer_and_invalid_dimensions() {
        assert_eq!(sanitize_window_size([380.0, 134.0]), None);
        assert_eq!(sanitize_window_size([380.0, 56.0]), None);
        assert_eq!(sanitize_window_size([f32::NAN, 800.0]), None);
        assert_eq!(sanitize_window_size([1280.0, 820.0]), Some([1280.0, 820.0]));
        assert_eq!(
            sanitize_window_size([10_000.0, 9_000.0]),
            Some(MAX_SAVED_WINDOW_SIZE)
        );
    }

    #[test]
    fn maximized_minmax_bounds_fit_secondary_and_autohide_monitors() {
        // Primary 1080p with 40px bottom taskbar.
        let mon1 = WorkAreaPx {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work1 = WorkAreaPx {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(
            compute_maximized_minmax_bounds(work1, mon1),
            ([0, 0], [1920, 1040])
        );

        // Larger secondary 1440p monitor placed to the left (negative coordinates) with 48px top bar.
        let mon2 = WorkAreaPx {
            left: -2560,
            top: -180,
            right: 0,
            bottom: 1260,
        };
        let work2 = WorkAreaPx {
            left: -2560,
            top: -132,
            right: 0,
            bottom: 1260,
        };
        assert_eq!(
            compute_maximized_minmax_bounds(work2, mon2),
            ([0, 48], [2560, 1392])
        );

        // Auto-hide taskbar (`rc_work == rc_monitor`) reserves 1px at the bottom edge.
        assert_eq!(
            compute_maximized_minmax_bounds(mon1, mon1),
            ([0, 0], [1920, 1079])
        );
    }
}
