// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Native Windows borderless DWM animation & aero-snap window framing.
//!
//! Preserves standard overlapped window styles (`WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX |
//! WS_MAXIMIZEBOX | WS_SYSMENU`) while stripping the non-client chrome via `WM_NCCALCSIZE` and a
//! 1px `DwmExtendFrameIntoClientArea` top margin so Maximize / Restore / Minimize play native
//! smooth DWM transitions, Windows 11 rounded corners work, and `WM_NCHITTEST` provides
//! hardware-smooth 8-way edge resizing without manual `SetWindowPos` polling.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallWindowProcW, DefWindowProcW, GetDesktopWindow, GetForegroundWindow,
    GetShellWindow, GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect, IsIconic,
    IsWindowVisible, IsZoomed, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_WNDPROC, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
    HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, MINMAXINFO, NCCALCSIZE_PARAMS,
    SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WNDPROC,
    WS_CAPTION, WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU, WS_THICKFRAME,
};

use crate::platform::window_geometry::{compute_maximized_minmax_bounds, WorkAreaPx};

#[derive(Clone, Copy)]
struct WindowProcEntry {
    orig_proc: isize,
    frameless: bool,
}

fn window_procs() -> &'static Mutex<HashMap<isize, WindowProcEntry>> {
    static MAP: OnceLock<Mutex<HashMap<isize, WindowProcEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ensures our shared `GWLP_WNDPROC` hook is installed on `hwnd` (without enabling frameless
/// chrome stripping if not already requested), so taskbar thumbnail messages can be routed
/// without importing `comctl32` `SetWindowSubclass`.
pub fn ensure_window_proc(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    install_window_proc_inner(hwnd as HWND, false)
}

fn install_window_proc_inner(hw: HWND, enable_frameless: bool) -> bool {
    let key = hw as isize;
    {
        let mut guard = window_procs().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            if enable_frameless {
                entry.frameless = true;
            }
            return true;
        }
    }
    let proc_addr = frameless_wndproc as *const () as usize as isize;
    let prev = unsafe { SetWindowLongPtrW(hw, GWLP_WNDPROC, proc_addr) };
    if prev == 0 || prev == proc_addr {
        return prev == proc_addr;
    }
    let mut guard = window_procs().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(
        key,
        WindowProcEntry {
            orig_proc: prev,
            frameless: enable_frameless,
        },
    );
    true
}

pub fn install_frameless_window(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }
    let hw = hwnd as HWND;
    unsafe {
        let style = GetWindowLongPtrW(hw, GWL_STYLE);
        let new_style = (style & !(WS_POPUP as isize))
            | ((WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU)
                as isize);
        if new_style != style {
            SetWindowLongPtrW(hw, GWL_STYLE, new_style);
        }

        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hw, &margins);

        let corner_pref = DWMWCP_ROUND as u32;
        let _ = DwmSetWindowAttribute(
            hw,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corner_pref as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );

        let _ = install_window_proc_inner(hw, true);

        SetWindowPos(
            hw,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn set_maximized(hwnd: *mut c_void, want_max: bool) {
    if hwnd.is_null() {
        return;
    }
    let hw = hwnd as HWND;
    unsafe {
        let currently_max = IsZoomed(hw) != 0;
        if currently_max == want_max {
            return;
        }
        ShowWindow(hw, if want_max { SW_MAXIMIZE } else { SW_RESTORE });
    }
}

pub fn minimize(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        ShowWindow(hwnd as HWND, SW_MINIMIZE);
    }
}

pub fn is_maximized(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe { IsZoomed(hwnd as HWND) != 0 }
}

/// Authoritative Win32 foreground check (avoids `winit` `WM_NCACTIVATE` / `WM_SETFOCUS`
/// focus-state desync after an elevated window such as Task Manager closes).
pub fn is_foreground_window(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe { std::ptr::eq(GetForegroundWindow(), hwnd) }
}

unsafe fn visible_frame_rect(hw: HWND) -> Option<RECT> {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let hr = DwmGetWindowAttribute(
        hw,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        &mut rc as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    );
    if hr == 0 && rc.right > rc.left && rc.bottom > rc.top {
        return Some(rc);
    }
    if GetWindowRect(hw, &mut rc) != 0 && rc.right > rc.left && rc.bottom > rc.top {
        Some(rc)
    } else {
        None
    }
}

/// Returns `true` only when another opaque, visible, non-cloaked foreground window sits
/// strictly above `hwnd` in Z-order and completely covers `hwnd`'s visible frame bounds
/// (e.g. a maximized browser or fullscreen game). Side-by-side windows, overlays, Desktop,
/// and Taskbar always return `false`.
pub fn is_fully_covered_by_foreground(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let hw = hwnd as HWND;
    unsafe {
        if IsWindowVisible(hw) == 0 || IsIconic(hw) != 0 {
            return true;
        }
        let fg = GetForegroundWindow();
        if fg.is_null()
            || std::ptr::eq(fg, hw)
            || std::ptr::eq(fg, GetShellWindow())
            || std::ptr::eq(fg, GetDesktopWindow())
        {
            return false;
        }
        if IsWindowVisible(fg) == 0 || IsIconic(fg) != 0 {
            return false;
        }
        let ex_style = GetWindowLongPtrW(fg, GWL_EXSTYLE);
        if (ex_style & ((WS_EX_LAYERED | WS_EX_TRANSPARENT) as isize)) != 0 {
            return false;
        }
        let mut cloaked: u32 = 0;
        let hr_cloak = DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if hr_cloak == 0 && cloaked != 0 {
            return false;
        }

        // Confirm `fg` is strictly above `hw` in Z-order (Desktop/WorkerW sit below `hw`).
        let mut fg_above = false;
        let mut cur = GetWindow(hw, GW_HWNDPREV);
        for _ in 0..64 {
            if cur.is_null() {
                break;
            }
            if std::ptr::eq(cur, fg) {
                fg_above = true;
                break;
            }
            cur = GetWindow(cur, GW_HWNDPREV);
        }
        if !fg_above {
            return false;
        }

        let (Some(our_rc), Some(fg_rc)) = (visible_frame_rect(hw), visible_frame_rect(fg)) else {
            return false;
        };
        fg_rc.left <= our_rc.left + 2
            && fg_rc.top <= our_rc.top + 2
            && fg_rc.right >= our_rc.right - 2
            && fg_rc.bottom >= our_rc.bottom - 2
    }
}

pub fn hide_to_tray(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }
    // Hide directly via Win32 `ShowWindow(SW_HIDE)` instead of `winit::Window::set_visible(false)`
    // so winit does not overwrite our frameless DWM `GWL_STYLE` back to `WS_POPUP`.
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
}

pub fn show_from_tray(hwnd: *mut c_void, want_maximized: bool) {
    if hwnd.is_null() {
        return;
    }
    let hw = hwnd as HWND;
    unsafe {
        if IsIconic(hw) != 0 {
            ShowWindow(hw, SW_RESTORE);
        }
        ShowWindow(
            hw,
            if want_maximized {
                SW_SHOWMAXIMIZED
            } else {
                SW_SHOW
            },
        );
        let _ = BringWindowToTop(hw);
        let _ = SetForegroundWindow(hw);
    }
}

pub fn restore_and_focus(hwnd: *mut c_void) {
    if hwnd.is_null() {
        return;
    }
    let hw = hwnd as HWND;
    unsafe {
        ShowWindow(
            hw,
            if IsIconic(hw) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        let _ = BringWindowToTop(hw);
        let _ = SetForegroundWindow(hw);
    }
}

fn lookup_entry(hwnd: HWND) -> Option<WindowProcEntry> {
    window_procs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(hwnd as isize))
        .copied()
}

unsafe fn monitor_info_for_window(hwnd: HWND) -> Option<MONITORINFO> {
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    if monitor.is_null() {
        return None;
    }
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
    if GetMonitorInfoW(monitor, &mut mi) != 0 {
        Some(mi)
    } else {
        None
    }
}

unsafe fn call_orig(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let prev = lookup_entry(hwnd).map(|e| e.orig_proc).unwrap_or(0);
    if prev != 0 {
        let proc_fn: WNDPROC = std::mem::transmute::<isize, WNDPROC>(prev);
        CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe extern "system" fn frameless_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        crate::platform::win_taskbar::on_window_destroy(hwnd);
        let res = call_orig(hwnd, msg, wparam, lparam);
        window_procs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(hwnd as isize));
        return res;
    }

    if let Some(res) = crate::platform::win_taskbar::handle_window_message(hwnd, msg, wparam) {
        return res;
    }

    let is_frameless = lookup_entry(hwnd).is_some_and(|e| e.frameless);
    if !is_frameless {
        return call_orig(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_GETMINMAXINFO => {
            // Let winit / DefWindowProc populate `ptMinTrackSize` / `ptMaxTrackSize` first.
            let res = call_orig(hwnd, msg, wparam, lparam);
            if lparam == 0 {
                return res;
            }
            let Some(mi) = monitor_info_for_window(hwnd) else {
                return res;
            };
            let rc_work = WorkAreaPx {
                left: mi.rcWork.left,
                top: mi.rcWork.top,
                right: mi.rcWork.right,
                bottom: mi.rcWork.bottom,
            };
            let rc_monitor = WorkAreaPx {
                left: mi.rcMonitor.left,
                top: mi.rcMonitor.top,
                right: mi.rcMonitor.right,
                bottom: mi.rcMonitor.bottom,
            };
            let ([px, py], [sx, sy]) = compute_maximized_minmax_bounds(rc_work, rc_monitor);
            let mmi = &mut *(lparam as *mut MINMAXINFO);
            mmi.ptMaxPosition = POINT { x: px, y: py };
            mmi.ptMaxSize = POINT { x: sx, y: sy };
            0
        }
        WM_NCCALCSIZE => {
            if wparam != 0 && lparam != 0 {
                let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                if IsZoomed(hwnd) != 0 {
                    let Some(mi) = monitor_info_for_window(hwnd) else {
                        return 0;
                    };
                    params.rgrc[0] = mi.rcWork;
                    if mi.rcWork.left == mi.rcMonitor.left
                        && mi.rcWork.top == mi.rcMonitor.top
                        && mi.rcWork.right == mi.rcMonitor.right
                        && mi.rcWork.bottom == mi.rcMonitor.bottom
                    {
                        params.rgrc[0].bottom -= 1;
                    }
                }
                return 0;
            }
            call_orig(hwnd, msg, wparam, lparam)
        }
        WM_NCHITTEST => {
            let hit = call_orig(hwnd, msg, wparam, lparam);
            if hit == HTCLIENT as isize && IsZoomed(hwnd) == 0 {
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if GetWindowRect(hwnd, &mut rc) != 0 {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let border = (GetSystemMetrics(SM_CXSIZEFRAME)
                        + GetSystemMetrics(SM_CXPADDEDBORDER))
                    .clamp(6, 10);
                    let corner = border * 2;
                    let left = x >= rc.left && x < rc.left + border;
                    let right = x <= rc.right && x >= rc.right - border;
                    let top = y >= rc.top && y < rc.top + border;
                    let bottom = y <= rc.bottom && y >= rc.bottom - border;
                    let near_left = x < rc.left + corner;
                    let near_right = x >= rc.right - corner;
                    let near_top = y < rc.top + corner;
                    let near_bottom = y >= rc.bottom - corner;

                    return match (left, right, top, bottom) {
                        (true, _, true, _) => HTTOPLEFT as isize,
                        (_, true, true, _) => HTTOPRIGHT as isize,
                        (true, _, _, true) => HTBOTTOMLEFT as isize,
                        (_, true, _, true) => HTBOTTOMRIGHT as isize,
                        (true, _, _, _) if near_top => HTTOPLEFT as isize,
                        (true, _, _, _) if near_bottom => HTBOTTOMLEFT as isize,
                        (_, true, _, _) if near_top => HTTOPRIGHT as isize,
                        (_, true, _, _) if near_bottom => HTBOTTOMRIGHT as isize,
                        (_, _, true, _) if near_left => HTTOPLEFT as isize,
                        (_, _, true, _) if near_right => HTTOPRIGHT as isize,
                        (_, _, _, true) if near_left => HTBOTTOMLEFT as isize,
                        (_, _, _, true) if near_right => HTBOTTOMRIGHT as isize,
                        (true, _, _, _) => HTLEFT as isize,
                        (_, true, _, _) => HTRIGHT as isize,
                        (_, _, true, _) => HTTOP as isize,
                        (_, _, _, true) => HTBOTTOM as isize,
                        _ => hit,
                    };
                }
            }
            hit
        }
        WM_ERASEBKGND => 1,
        _ => call_orig(hwnd, msg, wparam, lparam),
    }
}
