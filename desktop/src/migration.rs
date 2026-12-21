// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Crash-safe, idempotent legacy storage migrations for MotlySCL.
//!
//! Covers:
//! - **Windows Setup (v1.8.x / v1.9.0-rc.x -> unified `%LOCALAPPDATA%\MotlySCL\`)**:
//!   copies small user JSONs from `%APPDATA%\MotlySCL\MotlySCL\config` atomically,
//!   commits `config.json` last (preserving `dpapi:v1:` tokens while scrubbing any v1.6
//!   plaintext credentials), moves `%LOCALAPPDATA%\MotlySCL\MotlySCL\cache\audio` in O(1)
//!   via same-volume `fs::rename`, writes `.migrated_v2`, and logs any partial failure
//!   loudly to `logs/migration.log`.
//! - **macOS Setup (pre-rename `com.MotlySCL.MotlySCL` -> `org.motlysuana.MotlySCL`)**:
//!   carries over `secrets.key` before `config.json` and sidecars cleanly.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::api::importer::MAX_IMPORTED_PLAYLISTS_BYTES;
use crate::config::{MAX_LARGE_JSON_BYTES, MAX_SMALL_JSON_BYTES};
use crate::paths::{AppPaths, StorageMode};

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn sidecar_max_bytes(name: &str) -> u64 {
    if name == "imported_playlists.json" {
        MAX_IMPORTED_PLAYLISTS_BYTES
    } else {
        MAX_SMALL_JSON_BYTES
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
const MARKER_DONE: &[u8] = b"migrated_v2\n";
#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
const MARKER_SCRUB_PENDING_PREFIX: &str = "migrated_v2_scrub_pending";
#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
const MARKER_SCRUB_PENDING_BYTES: &[u8] = b"migrated_v2_scrub_pending\n";

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    NotNeeded,
    Migrated {
        copied_files: usize,
        moved_audio_cache: bool,
    },
    SkippedTargetExists,
    Failed {
        legacy_dir: PathBuf,
        new_dir: PathBuf,
        log_path: PathBuf,
        reason: String,
    },
}

/// Runs platform legacy migration once at startup (strictly under the single-instance lock).
pub fn run_if_needed(paths: &AppPaths) -> MigrationOutcome {
    if paths.mode != StorageMode::Installed || paths.custom_override {
        return MigrationOutcome::NotNeeded;
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(proj) = directories::ProjectDirs::from("com", "MotlySCL", "MotlySCL") {
            let legacy_cfg_dir = proj.config_dir().to_path_buf();
            let legacy_cache_dir = proj.cache_dir().to_path_buf();
            migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, paths)
        } else {
            MigrationOutcome::NotNeeded
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(legacy_proj) = directories::ProjectDirs::from("com", "MotlySCL", "MotlySCL") {
            let legacy_cfg = legacy_proj.config_dir().join("config.json");
            run_macos_migration(&legacy_cfg, paths)
        } else {
            MigrationOutcome::NotNeeded
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        MigrationOutcome::NotNeeded
    }
}

/// Reads up to `max_bytes` from `path`, checking file size before allocating so corrupt
/// or oversized legacy files never trigger unbounded memory allocations.
#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn read_bounded_bytes(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let meta = fs::metadata(path)?;
    if meta.len() > max_bytes {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "file exceeds {max_bytes}-byte safety limit ({} bytes)",
                meta.len()
            ),
        ));
    }
    let file = fs::File::open(path)?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if (buf.len() as u64) > max_bytes {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!("file exceeds {max_bytes}-byte safety limit"),
        ));
    }
    Ok(buf)
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn marker_is_scrub_pending(marker_path: &Path) -> bool {
    read_bounded_bytes(marker_path, 128)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .is_some_and(|s| s.trim().starts_with(MARKER_SCRUB_PENDING_PREFIX))
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn retry_pending_plaintext_scrub(legacy_cfg: &Path, marker_path: &Path) {
    // Only update marker if it is a real regular file (never follow a symlink).
    if (!legacy_cfg.is_file() || scrub_plaintext_credentials_if_unprotected(legacy_cfg).is_ok())
        && fs::symlink_metadata(marker_path)
            .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
    {
        let _ = crate::config::write_atomic_private_opts(marker_path, MARKER_DONE, false, true);
    }
}

/// Core Windows legacy migration logic (platform-independent so unit tests run on all 3 OSes).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn migrate_windows_legacy_dirs(
    legacy_cfg_dir: &Path,
    legacy_cache_dir: &Path,
    target: &AppPaths,
) -> MigrationOutcome {
    let marker_path = target.migration_marker_path();
    let legacy_cfg = legacy_cfg_dir.join("config.json");
    if marker_path.exists() {
        if marker_is_scrub_pending(&marker_path) {
            retry_pending_plaintext_scrub(&legacy_cfg, &marker_path);
        }
        return MigrationOutcome::NotNeeded;
    }

    let legacy_audio = legacy_cache_dir.join("audio");
    const USER_SIDECARS: &[&str] = &[
        "recent_history.json",
        "bookmarks.json",
        "playback_progress.json",
        "listening_stats.json",
        "imported_playlists.json",
    ];

    let has_legacy_state = legacy_cfg.is_file()
        || USER_SIDECARS
            .iter()
            .any(|name| legacy_cfg_dir.join(name).is_file())
        || legacy_cfg_dir.join("library_cache.json").is_file()
        || legacy_audio.is_dir();

    if !has_legacy_state {
        write_marker_quiet(&marker_path, b"fresh\n");
        return MigrationOutcome::NotNeeded;
    }

    if target.config_path.exists() {
        // Even when the destination `config.json` already exists (e.g. a crash right between
        // publishing `config.json` and writing `.migrated_v2`), perform the idempotent legacy
        // plaintext scrub and optional O(1) audio-cache rename so credentials are never stranded.
        let scrub_pending = legacy_cfg.is_file()
            && scrub_plaintext_credentials_if_unprotected(&legacy_cfg).is_err();
        if legacy_audio.is_dir() && !target.audio_cache_dir.exists() {
            let _ = fs::create_dir_all(&target.cache_dir);
            let _ = fs::rename(&legacy_audio, &target.audio_cache_dir);
        }
        write_marker_quiet(
            &marker_path,
            if scrub_pending {
                MARKER_SCRUB_PENDING_BYTES
            } else {
                b"skipped_target_exists\n"
            },
        );
        return MigrationOutcome::SkippedTargetExists;
    }

    let mut log_lines: Vec<String> = vec![
        format!("legacy_cfg_dir={}", legacy_cfg_dir.display()),
        format!("legacy_cache_dir={}", legacy_cache_dir.display()),
        format!("target_data_dir={}", target.data_dir.display()),
    ];

    if let Err(err) = fs::create_dir_all(&target.data_dir)
        .and_then(|()| fs::create_dir_all(&target.cache_dir))
        .and_then(|()| fs::create_dir_all(&target.logs_dir))
    {
        let reason = format!("create target dirs failed: {err}");
        log_lines.push(format!("ERROR: {reason}"));
        let log_path = target.migration_log_path();
        write_migration_log(&log_path, &log_lines);
        return MigrationOutcome::Failed {
            legacy_dir: legacy_cfg_dir.to_path_buf(),
            new_dir: target.data_dir.clone(),
            log_path,
            reason,
        };
    }

    let mut copied_files = 0usize;

    // Step 1: Copy sidecar user files first (`create_new` semantics: never clobber existing,
    // honoring each store's supported size cap so valid imported playlists up to 8 MiB migrate
    // while oversized corrupt files fail clearly without OOM).
    for name in USER_SIDECARS {
        let src = legacy_cfg_dir.join(name);
        let dst = target.data_dir.join(name);
        if src.is_file() && !dst.exists() {
            match copy_file_new_atomic(&src, &dst, sidecar_max_bytes(name)) {
                Ok(true) => {
                    copied_files += 1;
                    log_lines.push(format!("copied: {name}"));
                }
                Ok(false) => {}
                Err(err) => {
                    let reason = format!("copy {name} failed: {err}");
                    log_lines.push(format!("ERROR: {reason}"));
                    let log_path = target.migration_log_path();
                    write_migration_log(&log_path, &log_lines);
                    return MigrationOutcome::Failed {
                        legacy_dir: legacy_cfg_dir.to_path_buf(),
                        new_dir: target.data_dir.clone(),
                        log_path,
                        reason,
                    };
                }
            }
        }
    }

    // Step 2: Copy rebuildable `library_cache.json` into `<cache_dir>` and `crash.log` into `<logs_dir>`.
    let legacy_lib_cache = legacy_cfg_dir.join("library_cache.json");
    if legacy_lib_cache.is_file() && !target.library_cache_path.exists() {
        match copy_file_new_atomic(
            &legacy_lib_cache,
            &target.library_cache_path,
            MAX_LARGE_JSON_BYTES,
        ) {
            Ok(true) => {
                copied_files += 1;
                log_lines.push("copied: library_cache.json -> cache/".to_string());
            }
            Ok(false) => {}
            Err(err) => log_lines.push(format!("WARN: library_cache.json skipped: {err}")),
        }
    }
    let legacy_crash = legacy_cfg_dir.join("crash.log");
    if legacy_crash.is_file() && !target.crash_log_path.exists() {
        match copy_file_new_atomic(&legacy_crash, &target.crash_log_path, MAX_LARGE_JSON_BYTES) {
            Ok(true) => {
                copied_files += 1;
                log_lines.push("copied: crash.log -> logs/".to_string());
            }
            Ok(false) => {}
            Err(err) => log_lines.push(format!("WARN: crash.log skipped: {err}")),
        }
    }

    // Step 3: Commit `config.json` LAST as the atomic migration commit point so a crash
    // before this step retries cleanly on the next launch.
    let mut scrub_pending = false;
    if legacy_cfg.is_file() {
        match copy_file_new_atomic(&legacy_cfg, &target.config_path, MAX_SMALL_JSON_BYTES) {
            Ok(true) => {
                copied_files += 1;
                log_lines.push("copied: config.json (commit point)".to_string());
                if let Err(err) = scrub_plaintext_credentials_if_unprotected(&legacy_cfg) {
                    scrub_pending = true;
                    log_lines.push(format!(
                        "WARN: legacy plaintext scrub deferred for retry: {err}"
                    ));
                }
            }
            Ok(false) => {}
            Err(err) => {
                let reason = format!("copy config.json failed: {err}");
                log_lines.push(format!("ERROR: {reason}"));
                let log_path = target.migration_log_path();
                write_migration_log(&log_path, &log_lines);
                return MigrationOutcome::Failed {
                    legacy_dir: legacy_cfg_dir.to_path_buf(),
                    new_dir: target.data_dir.clone(),
                    log_path,
                    reason,
                };
            }
        }
    }

    // Step 4: Fast O(1) same-volume rename of `cache/audio` inside `%LOCALAPPDATA%`.
    // Never blocks startup copying GBs if cross-volume or temporarily locked.
    let mut moved_audio_cache = false;
    if legacy_audio.is_dir() && !target.audio_cache_dir.exists() {
        match fs::rename(&legacy_audio, &target.audio_cache_dir) {
            Ok(()) => {
                moved_audio_cache = true;
                log_lines.push("moved: cache/audio (O(1) rename)".to_string());
                // Remove empty legacy wrapper directories only (`remove_dir` never deletes non-empty).
                let _ = fs::remove_dir(legacy_cache_dir);
                if let Some(parent) = legacy_cache_dir.parent() {
                    if parent != target.data_dir {
                        let _ = fs::remove_dir(parent);
                    }
                }
            }
            Err(err) => {
                log_lines.push(format!(
                    "WARN: skipped O(1) rename of legacy audio cache ({err}); cache will rebuild lazily"
                ));
            }
        }
    }

    let marker_bytes = if scrub_pending {
        MARKER_SCRUB_PENDING_BYTES
    } else {
        MARKER_DONE
    };
    write_marker_quiet(&marker_path, marker_bytes);
    log_lines.push(if scrub_pending {
        "status=OK_SCRUB_PENDING".to_string()
    } else {
        "status=OK".to_string()
    });
    write_migration_log(&target.migration_log_path(), &log_lines);

    MigrationOutcome::Migrated {
        copied_files,
        moved_audio_cache,
    }
}

/// Copies `src` to `dst` atomically via a private staging file without ever overwriting `dst`,
/// enforcing `max_bytes` before allocating memory.
/// Returns `Ok(true)` if created, `Ok(false)` if `dst` already existed.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn copy_file_new_atomic(src: &Path, dst: &Path, max_bytes: u64) -> std::io::Result<bool> {
    let bytes = read_bounded_bytes(src, max_bytes)?;
    match write_new_private_file(dst, &bytes) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err),
    }
}

/// Creates a private file atomically (`0o600` on Unix) without overwriting an existing target
/// or following a pre-existing symlink at `path`.
pub(crate) fn write_new_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    const MAX_STAGING_ATTEMPTS: usize = 32;
    static NEW_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir)?;
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let clean_name = file_name.strip_prefix('.').unwrap_or(file_name);

    let mut staged = None;
    for _ in 0..MAX_STAGING_ATTEMPTS {
        let seq = NEW_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{clean_name}.tmp.{}.{seq}", std::process::id());
        let tmp_path = match parent {
            Some(dir) => dir.join(tmp_name),
            None => PathBuf::from(tmp_name),
        };
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&tmp_path) {
            Ok(file) => {
                staged = Some((tmp_path, file));
                break;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    let Some((tmp_path, mut file)) = staged else {
        return Err(std::io::Error::other(format!(
            "failed to allocate unique staging file for {}",
            path.display()
        )));
    };

    let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let link_res = fs::hard_link(&tmp_path, path);
        let _ = fs::remove_file(&tmp_path);
        match link_res {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => Err(err),
            Err(_) => {
                // Fallback for filesystems without hard links (e.g. exFAT/FAT32 USB drives):
                // `create_new(true)` still guarantees non-overwrite and no symlink following.
                let mut direct = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
                let res = direct.write_all(bytes).and_then(|()| direct.sync_all());
                drop(direct);
                if res.is_err() {
                    let _ = fs::remove_file(path);
                }
                res
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS,
        };
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

        let mut src_w: Vec<u16> = tmp_path.as_os_str().encode_wide().collect();
        src_w.push(0);
        let mut dst_w: Vec<u16> = path.as_os_str().encode_wide().collect();
        dst_w.push(0);

        // Flags = 0 (no MOVEFILE_REPLACE_EXISTING): atomic non-overwrite publish that refuses
        // to clobber existing files or dangling symlinks/reparse points and works on NTFS + exFAT.
        let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) };
        if ok != 0 {
            return Ok(());
        }
        let code = unsafe { GetLastError() };
        let _ = fs::remove_file(&tmp_path);
        if code == ERROR_ALREADY_EXISTS || code == ERROR_FILE_EXISTS {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(std::io::Error::from_raw_os_error(code as i32))
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        if fs::symlink_metadata(path).is_ok() {
            let _ = fs::remove_file(&tmp_path);
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        let rename_res = fs::rename(&tmp_path, path);
        if rename_res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        rename_res
    }
}

/// Blanks any legacy **plaintext** `oauth_token` / `oauth_session_id` / `web_discover_token`
/// in a superseded config (CWE-312) while leaving already-encrypted (`dpapi:v1:` / `local:v1:` /
/// `secret-service:v1:`) envelopes untouched so rollback stays safe.
/// Enforces [`MAX_SMALL_JSON_BYTES`] before allocating and returns `Err` on I/O failures so
/// callers can retry scrubbing independently on the next launch.
#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn scrub_plaintext_credentials_if_unprotected(path: &Path) -> Result<bool, String> {
    let bytes = read_bounded_bytes(path, MAX_SMALL_JSON_BYTES)
        .map_err(|e| format!("read {} for scrub failed: {e}", path.display()))?;
    let raw = String::from_utf8(bytes)
        .map_err(|e| format!("legacy {} is not valid UTF-8: {e}", path.display()))?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(raw) else {
        // Non-JSON legacy file holds no structured credentials to scrub.
        return Ok(false);
    };
    let Some(object) = value.as_object_mut() else {
        return Ok(false);
    };
    let mut touched = false;
    for field in ["oauth_token", "oauth_session_id", "web_discover_token"] {
        if let Some(slot) = object.get_mut(field) {
            if let Some(s) = slot.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() && !crate::platform::secrets::is_protected_secret(trimmed) {
                    *slot = serde_json::Value::Null;
                    touched = true;
                }
            }
        }
    }
    if touched {
        let out_bytes = serde_json::to_vec_pretty(&value)
            .map_err(|e| format!("serialize scrubbed {}: {e}", path.display()))?;
        crate::config::write_atomic_private(path, &out_bytes, false)?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn write_marker_quiet(marker_path: &Path, content: &[u8]) {
    if matches!(fs::symlink_metadata(marker_path), Err(e) if e.kind() == ErrorKind::NotFound) {
        let _ = write_new_private_file(marker_path, content);
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", test)),
    allow(dead_code)
)]
fn write_migration_log(log_path: &Path, lines: &[String]) {
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body = lines.join("\n") + "\n";
    let _ = crate::config::write_atomic_private_opts(log_path, body.as_bytes(), false, false);
}

#[cfg(any(target_os = "macos", test))]
fn zeroize_secret_bytes(buf: &mut [u8]) {
    use std::sync::atomic::compiler_fence;
    for byte in buf.iter_mut() {
        // SAFETY: `byte` points to initialized, exclusively owned memory in `buf`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MacMigrationResult {
    Migrated { scrub_pending: bool },
    TargetAlreadyExists,
}

/// Carries a pre-rename macOS config directory (`com.MotlySCL.MotlySCL`) over to
/// `org.motlysuana.MotlySCL`, copying `secrets.key` and sidecars BEFORE committing `config.json`.
/// Returns `Err(reason)` on failure so the caller leaves `.migrated_v2` absent for retry.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn migrate_macos_legacy_config(
    legacy_cfg: &Path,
    new_cfg: &Path,
) -> Result<MacMigrationResult, String> {
    let raw = read_bounded_bytes(legacy_cfg, MAX_SMALL_JSON_BYTES)
        .map_err(|e| format!("read legacy config.json failed: {e}"))?;
    let (Some(legacy_dir), Some(new_dir)) = (legacy_cfg.parent(), new_cfg.parent()) else {
        return Err("invalid legacy or target config path".to_string());
    };

    let legacy_key = legacy_dir.join("secrets.key");
    let new_key = new_dir.join("secrets.key");
    if legacy_key.exists() && !new_key.exists() {
        let mut key = read_bounded_bytes(&legacy_key, 64)
            .map_err(|e| format!("read legacy secrets.key failed: {e}"))?;
        let copy_res = write_new_private_file(&new_key, &key);
        zeroize_secret_bytes(&mut key);
        if let Err(err) = copy_res {
            if err.kind() != ErrorKind::AlreadyExists {
                return Err(format!("copy secrets.key failed: {err}"));
            }
        }
    }

    // Copy sidecars BEFORE committing `config.json` so a crash mid-migration never skips
    // remaining sidecars on the next launch.
    for sidecar in [
        "recent_history.json",
        "imported_playlists.json",
        "bookmarks.json",
        "playback_progress.json",
        "listening_stats.json",
    ] {
        let src = legacy_dir.join(sidecar);
        let dst = new_dir.join(sidecar);
        if src.is_file() && !dst.exists() {
            let bytes = read_bounded_bytes(&src, sidecar_max_bytes(sidecar))
                .map_err(|e| format!("read legacy {sidecar} failed: {e}"))?;
            if let Err(err) = write_new_private_file(&dst, &bytes) {
                if err.kind() != ErrorKind::AlreadyExists {
                    return Err(format!("copy {sidecar} failed: {err}"));
                }
            }
        }
    }

    match write_new_private_file(new_cfg, &raw) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            return Ok(MacMigrationResult::TargetAlreadyExists);
        }
        Err(err) => return Err(format!("commit config.json failed: {err}")),
    }

    let scrub_pending = scrub_plaintext_credentials_if_unprotected(legacy_cfg).is_err();
    Ok(MacMigrationResult::Migrated { scrub_pending })
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn run_macos_migration(legacy_cfg: &Path, paths: &AppPaths) -> MigrationOutcome {
    let marker_path = paths.migration_marker_path();
    if marker_path.exists() {
        if marker_is_scrub_pending(&marker_path) {
            retry_pending_plaintext_scrub(legacy_cfg, &marker_path);
        }
        return MigrationOutcome::NotNeeded;
    }

    if !legacy_cfg.is_file() {
        write_marker_quiet(&marker_path, b"fresh\n");
        return MigrationOutcome::NotNeeded;
    }

    if paths.config_path.exists() {
        let scrub_pending = scrub_plaintext_credentials_if_unprotected(legacy_cfg).is_err();
        write_marker_quiet(
            &marker_path,
            if scrub_pending {
                MARKER_SCRUB_PENDING_BYTES
            } else {
                b"skipped_target_exists\n"
            },
        );
        return MigrationOutcome::SkippedTargetExists;
    }

    match migrate_macos_legacy_config(legacy_cfg, &paths.config_path) {
        Ok(MacMigrationResult::Migrated { scrub_pending }) => {
            write_marker_quiet(
                &marker_path,
                if scrub_pending {
                    MARKER_SCRUB_PENDING_BYTES
                } else {
                    MARKER_DONE
                },
            );
            MigrationOutcome::Migrated {
                copied_files: 1,
                moved_audio_cache: false,
            }
        }
        Ok(MacMigrationResult::TargetAlreadyExists) => {
            write_marker_quiet(&marker_path, b"skipped_target_exists\n");
            MigrationOutcome::SkippedTargetExists
        }
        Err(reason) => {
            let log_path = paths.migration_log_path();
            write_migration_log(
                &log_path,
                &[
                    format!("legacy_cfg={}", legacy_cfg.display()),
                    format!("target_cfg={}", paths.config_path.display()),
                    format!("ERROR: {reason}"),
                ],
            );
            MigrationOutcome::Failed {
                legacy_dir: legacy_cfg
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default(),
                new_dir: paths.data_dir.clone(),
                log_path,
                reason,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_root(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("motly_mig_{tag}_{}_{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp_root");
        dir
    }

    #[test]
    fn windows_migration_moves_user_data_audio_cache_and_scrubs_plaintext() {
        let base = temp_root("happy");
        let legacy_cfg_dir = base
            .join("roaming")
            .join("MotlySCL")
            .join("MotlySCL")
            .join("config");
        let legacy_cache_dir = base
            .join("local")
            .join("MotlySCL")
            .join("MotlySCL")
            .join("cache");
        let target_root = base.join("local").join("MotlySCL");

        fs::create_dir_all(&legacy_cfg_dir).expect("legacy cfg");
        fs::create_dir_all(legacy_cache_dir.join("audio")).expect("legacy audio");
        fs::write(
            legacy_cfg_dir.join("config.json"),
            r#"{"volume":0.65,"oauth_token":"2-legacy-plain-token","oauth_session_id":"dpapi:v1:AAAA"}"#,
        )
        .expect("cfg");
        fs::write(legacy_cfg_dir.join("bookmarks.json"), r#"{"entries":[]}"#).expect("bm");
        fs::write(legacy_cfg_dir.join("recent_history.json"), "[]").expect("hist");
        fs::write(legacy_cfg_dir.join("playback_progress.json"), "{}").expect("prog");
        fs::write(legacy_cfg_dir.join("listening_stats.json"), "{}").expect("stats");
        fs::write(legacy_cfg_dir.join("imported_playlists.json"), "[]").expect("imp");
        fs::write(legacy_cfg_dir.join("library_cache.json"), "{}").expect("lib");
        fs::write(
            legacy_cache_dir.join("audio").join("track_9.audio"),
            b"bytes",
        )
        .expect("audio");

        let target =
            AppPaths::unified_root(StorageMode::Installed, false, target_root.clone(), true);
        let outcome = migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, &target);
        assert!(matches!(
            outcome,
            MigrationOutcome::Migrated {
                copied_files: 7,
                moved_audio_cache: true
            }
        ));
        assert!(target.config_path.is_file());
        assert!(target.data_dir.join("bookmarks.json").is_file());
        assert!(target.library_cache_path.is_file());
        assert!(target.audio_cache_dir.join("track_9.audio").is_file());
        assert!(target.migration_marker_path().is_file());

        // Legacy plaintext token was scrubbed, while DPAPI ciphertext stayed intact for rollback.
        let legacy_after = fs::read_to_string(legacy_cfg_dir.join("config.json")).expect("read");
        assert!(!legacy_after.contains("2-legacy-plain-token"));
        assert!(legacy_after.contains("dpapi:v1:AAAA"));

        // Second run is a fast no-op thanks to `.migrated_v2`.
        let second = migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, &target);
        assert_eq!(second, MigrationOutcome::NotNeeded);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn windows_migration_never_clobbers_existing_target_config_and_survives_partial_crash() {
        let base = temp_root("existing_and_crash");
        let legacy_cfg_dir = base.join("legacy_cfg");
        let legacy_cache_dir = base.join("legacy_cache");
        let target_root = base.join("new_root");

        fs::create_dir_all(&legacy_cfg_dir).expect("mkdir");
        fs::write(legacy_cfg_dir.join("config.json"), r#"{"volume":0.2}"#).expect("old cfg");
        fs::write(legacy_cfg_dir.join("bookmarks.json"), r#"{"old":true}"#).expect("old bm");

        // Case A: target `config.json` already exists -> skip without overwriting target,
        // while still scrubbing any lingering plaintext credentials in the legacy config
        // (covers crash right between committing `config.json` and writing `.migrated_v2`).
        fs::write(
            legacy_cfg_dir.join("config.json"),
            r#"{"volume":0.2,"oauth_token":"2-999-888-plain-leak"}"#,
        )
        .expect("old cfg with plain token");
        let target_a =
            AppPaths::unified_root(StorageMode::Installed, false, target_root.clone(), true);
        fs::create_dir_all(&target_a.data_dir).expect("mkdir target");
        fs::write(&target_a.config_path, r#"{"volume":0.9}"#).expect("new cfg");
        let out_a = migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, &target_a);
        assert_eq!(out_a, MigrationOutcome::SkippedTargetExists);
        assert!(fs::read_to_string(&target_a.config_path)
            .expect("read")
            .contains("0.9"));
        let scrubbed_legacy = fs::read_to_string(legacy_cfg_dir.join("config.json")).expect("read");
        assert!(
            !scrubbed_legacy.contains("2-999-888-plain-leak"),
            "SkippedTargetExists must still scrub lingering legacy plaintext credentials"
        );

        // Case B: simulated mid-migration crash (bookmarks copied, config.json not yet copied, no marker).
        let target_b_root = base.join("partial_root");
        let target_b = AppPaths::unified_root(StorageMode::Installed, false, target_b_root, true);
        fs::create_dir_all(&target_b.data_dir).expect("mkdir partial");
        fs::write(target_b.data_dir.join("bookmarks.json"), r#"{"already":1}"#)
            .expect("partial bm");
        let out_b = migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, &target_b);
        assert!(matches!(
            out_b,
            MigrationOutcome::Migrated {
                copied_files: 1,
                moved_audio_cache: false
            }
        ));
        assert!(target_b.config_path.is_file());
        // Pre-copied sidecar was preserved, not overwritten.
        assert!(fs::read_to_string(target_b.data_dir.join("bookmarks.json"))
            .expect("bm")
            .contains("already"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn windows_migration_rejects_oversized_legacy_json_and_preserves_source() {
        let base = temp_root("oversized");
        let legacy_cfg_dir = base.join("legacy_cfg");
        let legacy_cache_dir = base.join("legacy_cache");
        let target_root = base.join("new_root");
        fs::create_dir_all(&legacy_cfg_dir).expect("mkdir");

        let oversized_len = (MAX_SMALL_JSON_BYTES as usize) + 128;
        let mut big = vec![b' '; oversized_len];
        big[0] = b'{';
        big[oversized_len - 1] = b'}';
        let legacy_cfg = legacy_cfg_dir.join("config.json");
        fs::write(&legacy_cfg, &big).expect("write oversized legacy cfg");

        let target = AppPaths::unified_root(StorageMode::Installed, false, target_root, true);
        let out = migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, &target);
        assert!(matches!(out, MigrationOutcome::Failed { .. }));
        assert!(!target.config_path.exists());
        assert!(!target.migration_marker_path().exists());
        assert_eq!(
            fs::metadata(&legacy_cfg).unwrap().len(),
            oversized_len as u64
        );

        // A valid `imported_playlists.json` above 2 MiB (within MAX_IMPORTED_PLAYLISTS_BYTES = 8 MiB)
        // MUST migrate cleanly instead of failing on the 2 MiB small-JSON cap.
        let big_pl_base = temp_root("large_imported_playlists");
        let pl_legacy_cfg = big_pl_base.join("legacy_cfg");
        let pl_legacy_cache = big_pl_base.join("legacy_cache");
        let pl_target_root = big_pl_base.join("new_root");
        fs::create_dir_all(&pl_legacy_cfg).expect("mkdir");
        fs::write(pl_legacy_cfg.join("config.json"), r#"{"volume":0.6}"#).expect("cfg");
        let valid_large_len = (MAX_SMALL_JSON_BYTES as usize) + 64 * 1024;
        let mut pl_bytes = vec![b' '; valid_large_len];
        pl_bytes[0] = b'[';
        pl_bytes[valid_large_len - 1] = b']';
        fs::write(pl_legacy_cfg.join("imported_playlists.json"), &pl_bytes).expect("large pl");
        let pl_target = AppPaths::unified_root(StorageMode::Installed, false, pl_target_root, true);
        let pl_out = migrate_windows_legacy_dirs(&pl_legacy_cfg, &pl_legacy_cache, &pl_target);
        assert!(matches!(
            pl_out,
            MigrationOutcome::Migrated {
                copied_files: 2,
                moved_audio_cache: false
            }
        ));
        assert_eq!(
            fs::metadata(pl_target.data_dir.join("imported_playlists.json"))
                .unwrap()
                .len(),
            valid_large_len as u64
        );
        let _ = fs::remove_dir_all(&big_pl_base);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pending_plaintext_scrub_retries_independently_on_next_launch() {
        let base = temp_root("scrub_retry");
        let legacy_cfg_dir = base.join("legacy_cfg");
        let legacy_cache_dir = base.join("legacy_cache");
        let target_root = base.join("new_root");
        fs::create_dir_all(&legacy_cfg_dir).expect("mkdir legacy");
        fs::create_dir_all(&target_root).expect("mkdir target");

        let legacy_cfg = legacy_cfg_dir.join("config.json");
        fs::write(
            &legacy_cfg,
            r#"{"volume":0.5,"oauth_token":"2-pending-scrub-token"}"#,
        )
        .expect("write legacy");

        let target = AppPaths::unified_root(StorageMode::Installed, false, target_root, true);
        fs::write(&target.config_path, r#"{"volume":0.5}"#).expect("write target");
        // Simulate a prior migration whose config.json committed but plaintext scrub failed.
        fs::write(target.migration_marker_path(), MARKER_SCRUB_PENDING_BYTES).expect("marker");

        let out = migrate_windows_legacy_dirs(&legacy_cfg_dir, &legacy_cache_dir, &target);
        assert_eq!(out, MigrationOutcome::NotNeeded);

        let scrubbed = fs::read_to_string(&legacy_cfg).expect("read scrubbed");
        assert!(!scrubbed.contains("2-pending-scrub-token"));
        let marker_after = fs::read_to_string(target.migration_marker_path()).expect("marker");
        assert_eq!(marker_after.trim(), "migrated_v2");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn macos_migration_only_writes_marker_on_success_and_retries_after_failure() {
        let base = temp_root("macos_retry");
        let legacy_dir = base.join("com.MotlySCL.MotlySCL");
        let new_dir = base.join("org.motlysuana.MotlySCL");
        fs::create_dir_all(&legacy_dir).expect("mkdir legacy");
        let legacy_cfg = legacy_dir.join("config.json");
        let legacy_key = legacy_dir.join("secrets.key");
        fs::write(&legacy_cfg, r#"{"volume":0.7,"oauth_token":"2-mac-plain"}"#).expect("cfg");
        // Oversized secrets.key (> 64 bytes) forces a deterministic cross-platform failure.
        fs::write(&legacy_key, [0x55u8; 128]).expect("oversized key");

        let target = AppPaths::split_roots(
            new_dir.clone(),
            base.join("caches"),
            base.join("logs"),
            false,
        );

        let failed = run_macos_migration(&legacy_cfg, &target);
        assert!(matches!(failed, MigrationOutcome::Failed { .. }));
        assert!(!target.migration_marker_path().exists());
        assert!(!target.config_path.exists());

        // Fix the legacy key and retry: migration must succeed and now write `.migrated_v2`.
        fs::write(&legacy_key, [0x33u8; 32]).expect("valid key");
        let ok = run_macos_migration(&legacy_cfg, &target);
        assert!(matches!(ok, MigrationOutcome::Migrated { .. }));
        assert!(target.migration_marker_path().is_file());
        assert!(target.config_path.is_file());
        assert_eq!(
            fs::read(new_dir.join("secrets.key")).unwrap(),
            vec![0x33u8; 32]
        );
        assert!(!fs::read_to_string(&legacy_cfg)
            .unwrap()
            .contains("2-mac-plain"));

        let _ = fs::remove_dir_all(&base);
    }
}
