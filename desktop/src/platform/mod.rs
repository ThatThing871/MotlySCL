// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

pub mod font_mmap;
#[cfg(target_os = "macos")]
pub mod macos_app;
pub mod runner;
pub mod secrets;
pub mod single_instance;
pub mod tray;
pub mod wayland_lifecycle;
#[cfg(target_os = "windows")]
pub mod win_frameless;
#[cfg(target_os = "windows")]
pub mod win_taskbar;
pub mod window_geometry;

pub use runner::{run_native_app, HiddenTrimFn, NativeApp, NativeWindowConfig, TraySyncFn};
pub use single_instance::{
    acquire_installed_app_mutex, acquire_or_activate_with_key, ActivateSlot, InstanceOutcome,
};
pub use tray::{TrayAction, TrayController, TrayWakeFn};

/// Advises the OS allocator to release unused heap pages back to the kernel
/// when idling in tray/menu bar, minimizing to taskbar/Dock, or unloading heavy features.
pub fn trim_process_memory() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }

    #[cfg(target_os = "macos")]
    unsafe {
        extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize);
        }
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        let _ = malloc_trim(0);
    }
}
