// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod artist_names;
mod artwork;
mod audio;
mod bookmarks;
mod cast;
mod config;
mod history;
mod i18n;
mod library_cache;
mod migration;
mod models;
mod paths;
mod platform;
mod playback_progress;
mod presence;
mod queue;
mod time_fmt;
mod ui;
mod updater;
mod waveform;
mod wrapped;

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn load_window_icon() -> Option<(Vec<u8>, u32, u32)> {
    let decoded = image::load_from_memory(APP_ICON_PNG).ok()?;
    let small = image::imageops::resize(
        &decoded.to_rgba8(),
        64,
        64,
        image::imageops::FilterType::Triangle,
    );
    Some((small.into_raw(), 64, 64))
}

#[cfg(unix)]
const fn unix_o_nofollow() -> i32 {
    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x100
    }
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        )
    ))]
    {
        0x8000
    }
    #[cfg(all(
        target_os = "linux",
        not(any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        ))
    ))]
    {
        0x20000
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        0
    }
}

#[cfg(unix)]
fn open_private_append(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing unsafe crash.log path",
            ));
        }
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(unix_o_nofollow())
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing unsafe crash.log path",
        ));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_private_append(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn install_panic_logger(log_path: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let tname = thread.name().unwrap_or("unnamed");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = open_private_append(&log_path) {
            let _ = writeln!(file, "[{ts}] PANIC on thread '{tname}' at {loc}: {msg}");
        }
        prev(info);
    }));
}

#[cfg(target_os = "linux")]
fn restore_appimage_preload_env() {
    if std::env::var_os("MOTLY_APPIMAGE_ALSA_PRELOAD").is_some() {
        std::env::remove_var("MOTLY_APPIMAGE_ALSA_PRELOAD");
        match std::env::var_os("MOTLY_ORIG_LD_PRELOAD") {
            Some(orig) if !orig.is_empty() => std::env::set_var("LD_PRELOAD", orig),
            _ => std::env::remove_var("LD_PRELOAD"),
        }
        std::env::remove_var("MOTLY_ORIG_LD_PRELOAD");
    }
}

#[cfg(not(target_os = "linux"))]
fn restore_appimage_preload_env() {}

#[cfg(target_os = "linux")]
fn select_linux_window_backend() {
    let force_wayland = std::env::var("MOTLY_FORCE_WAYLAND").is_ok_and(|value| value == "1");
    let wayland_available = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let xwayland_available = std::env::var_os("DISPLAY").is_some();

    // Prefer XWayland when both backends exist. This avoids compositor-specific
    // Wayland resize/maximize hangs while retaining native Wayland-only support.
    if !force_wayland && wayland_available && xwayland_available {
        std::env::remove_var("WAYLAND_DISPLAY");
    }
}

#[cfg(not(target_os = "linux"))]
fn select_linux_window_backend() {}

#[cfg(target_os = "windows")]
fn harden_windows_dll_search_order() {
    // Portable motly-scl.exe ships zero side-by-side DLLs and often launches directly
    // from %USERPROFILE%\Downloads; restrict default DLL search strictly to System32.
    #[link(name = "kernel32")]
    extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    }
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

#[cfg(not(target_os = "windows"))]
fn harden_windows_dll_search_order() {}

#[cfg(target_os = "windows")]
fn attach_parent_console_for_cli() {
    // Release Windows builds use `windows_subsystem = "windows"`, so stdout/stderr are
    // detached unless we attach to the caller's console when running a CLI subcommand.
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_parent_console_for_cli() {}

fn try_run_verify_sha256_cli() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--verify-sha256")) {
        return None;
    }
    attach_parent_console_for_cli();
    let (Some(asset), Some(sums)) = (args.next(), args.next()) else {
        eprintln!("Usage: motly-scl --verify-sha256 <asset-file> <SHA256SUMS.txt>");
        return Some(2);
    };
    match updater::verify_downloaded_asset(
        std::path::Path::new(&asset),
        std::path::Path::new(&sums),
    ) {
        Ok(hash) => {
            println!("OK: {hash}");
            Some(0)
        }
        Err(err) => {
            eprintln!("ERROR: {err}");
            Some(1)
        }
    }
}

fn main() -> Result<(), String> {
    harden_windows_dll_search_order();
    if let Some(code) = try_run_verify_sha256_cli() {
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }
    restore_appimage_preload_env();
    select_linux_window_backend();
    // macOS: claim the display name and Dark Aqua chrome before AppKit builds
    // its default menu so the menu bar reads "MotlySCL" instead of "motly-scl".
    #[cfg(target_os = "macos")]
    platform::macos_app::install();

    let paths = match paths::resolve_and_validate_startup_paths() {
        Ok(p) => p,
        Err(err) => {
            paths::show_fatal_startup_error("MotlySCL", &err);
            std::process::exit(1);
        }
    };

    let activate_slot = platform::ActivateSlot::new();
    let demo_capture_active =
        cfg!(feature = "demo-capture") && std::env::var_os("MOTLY_DEMO_VIEW").is_some();
    let _instance_guard = if demo_capture_active {
        None
    } else {
        match platform::acquire_or_activate_with_key(
            &paths.scope_key,
            &paths.config_path,
            activate_slot.clone(),
        ) {
            Ok(platform::InstanceOutcome::Primary(guard)) => Some(guard),
            Ok(platform::InstanceOutcome::ActivatedExisting) => return Ok(()),
            Err(_) => None,
        }
    };

    let _installed_app_mutex = if !demo_capture_active && paths.targets_installed_data_dir() {
        platform::acquire_installed_app_mutex()
    } else {
        None
    };

    install_panic_logger(paths.crash_log_path.clone());
    let migration_outcome = migration::run_if_needed(&paths);
    let cfg = if matches!(migration_outcome, migration::MigrationOutcome::Failed { .. }) {
        // Keep failed-migration sessions strictly read-only on `paths.config_path` so defaults
        // or window geometry are never persisted over the destination before migration retries.
        let mut fallback = config::AppConfig::default();
        fallback.lock_read_only(paths.config_path.clone());
        fallback
    } else {
        config::AppConfig::load_from_with_mode(&paths.config_path, paths.mode)
    };

    // Compact Tokio pool (1 async worker + up to 4 short-lived blocking threads with 5s
    // keep-alive and 512 KB stacks) avoids blocking-pool starvation on disk/IPC/decode ops
    // while retiring idle threads promptly for minimal Tray RAM.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(4)
        .thread_keep_alive(std::time::Duration::from_secs(5))
        .thread_stack_size(512 * 1024)
        .enable_all()
        .build()
        .expect("failed to build Tokio runtime");

    let frameless_win = (cfg!(target_os = "windows") && cfg.frameless_titlebar)
        || (cfg!(feature = "demo-capture") && std::env::var_os("MOTLY_DEMO_VIEW").is_some());

    let initial_window_size = if demo_capture_active {
        platform::window_geometry::DEFAULT_WINDOW_SIZE
    } else {
        cfg.window_size
            .and_then(platform::window_geometry::sanitize_window_size)
            .unwrap_or(platform::window_geometry::DEFAULT_WINDOW_SIZE)
    };
    let initial_window_maximized = !demo_capture_active && cfg.window_maximized;

    let win_cfg = platform::NativeWindowConfig {
        title: "MotlySCL".to_string(),
        inner_size: initial_window_size,
        min_inner_size: platform::window_geometry::MIN_WINDOW_SIZE,
        maximized: initial_window_maximized,
        decorations: !frameless_win,
        icon_rgba: load_window_icon(),
    };

    let rt_handle = rt.handle().clone();
    let window_hidden = Arc::new(AtomicBool::new(false));
    let hidden_flag = window_hidden.clone();

    platform::run_native_app(
        win_cfg,
        window_hidden,
        Some(activate_slot),
        Box::new(move |egui_ctx, window, wake_tray, sync_tray| {
            Box::new(ui::MotlyApp::new(
                egui_ctx,
                window,
                hidden_flag,
                wake_tray,
                sync_tray,
                rt_handle,
                paths,
                migration_outcome,
                cfg,
            ))
        }),
    )
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::restore_appimage_preload_env;
    use std::ffi::OsString;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvSnapshot {
        flag: Option<OsString>,
        orig: Option<OsString>,
        preload: Option<OsString>,
    }

    impl EnvSnapshot {
        fn capture() -> Self {
            Self {
                flag: std::env::var_os("MOTLY_APPIMAGE_ALSA_PRELOAD"),
                orig: std::env::var_os("MOTLY_ORIG_LD_PRELOAD"),
                preload: std::env::var_os("LD_PRELOAD"),
            }
        }
    }

    impl Drop for EnvSnapshot {
        fn drop(&mut self) {
            restore_opt("MOTLY_APPIMAGE_ALSA_PRELOAD", self.flag.as_ref());
            restore_opt("MOTLY_ORIG_LD_PRELOAD", self.orig.as_ref());
            restore_opt("LD_PRELOAD", self.preload.as_ref());
        }
    }

    fn restore_opt(key: &str, val: Option<&OsString>) {
        match val {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    #[test]
    fn restore_appimage_preload_env_clears_when_orig_empty() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _snap = EnvSnapshot::capture();

        std::env::set_var("MOTLY_APPIMAGE_ALSA_PRELOAD", "1");
        std::env::set_var("MOTLY_ORIG_LD_PRELOAD", "");
        std::env::set_var("LD_PRELOAD", "/usr/lib64/libasound.so.2");

        restore_appimage_preload_env();

        assert!(std::env::var_os("LD_PRELOAD").is_none());
        assert!(std::env::var_os("MOTLY_APPIMAGE_ALSA_PRELOAD").is_none());
        assert!(std::env::var_os("MOTLY_ORIG_LD_PRELOAD").is_none());
    }

    #[test]
    fn restore_appimage_preload_env_preserves_prior_preload() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _snap = EnvSnapshot::capture();

        std::env::set_var("MOTLY_APPIMAGE_ALSA_PRELOAD", "1");
        std::env::set_var("MOTLY_ORIG_LD_PRELOAD", "/opt/custom.so");
        std::env::set_var("LD_PRELOAD", "/usr/lib64/libasound.so.2:/opt/custom.so");

        restore_appimage_preload_env();

        assert_eq!(
            std::env::var_os("LD_PRELOAD"),
            Some(OsString::from("/opt/custom.so"))
        );
        assert!(std::env::var_os("MOTLY_APPIMAGE_ALSA_PRELOAD").is_none());
        assert!(std::env::var_os("MOTLY_ORIG_LD_PRELOAD").is_none());
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::open_private_append;
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    #[test]
    fn open_private_append_creates_0600_and_tightens_existing_file() {
        let dir = std::env::temp_dir().join(format!("motly_crash_log_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("crash.log");

        {
            let mut f = open_private_append(&path).unwrap();
            writeln!(f, "line1").unwrap();
        }
        let mode1 = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode1, 0o600);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        {
            let mut f = open_private_append(&path).unwrap();
            writeln!(f, "line2").unwrap();
        }
        let mode2 = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode2, 0o600);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_private_append_refuses_symlink_without_modifying_target() {
        let dir = std::env::temp_dir().join(format!(
            "motly_crash_log_symlink_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.txt");
        std::fs::write(&target, b"original\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();

        let link = dir.join("crash.log");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let err = open_private_append(&link).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        // Also verify O_NOFOLLOW itself blocks symlink open even without pre-stat (TOCTOU guard).
        let raw_err = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(super::unix_o_nofollow())
            .open(&link)
            .unwrap_err();
        assert!(raw_err.raw_os_error().is_some());
        assert_eq!(std::fs::read(&target).unwrap(), b"original\n");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o644
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
