// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Unified application storage paths, Setup vs. Portable resolution, and allowlisted data reset.
//!
//! Storage layout contract:
//! - **Windows Setup**: consolidated under a single local root `%LOCALAPPDATA%\MotlySCL\`
//!   (`config.json` + user JSONs at root, `cache\audio\`, `cache\library_cache.json`,
//!   `logs\crash.log`), cleanly separated from binaries in `%LOCALAPPDATA%\Programs\MotlySCL\`.
//!   Deliberately uses LocalAppData (not Roaming AppData) to avoid domain roaming profile
//!   quotas on cache-heavy media data and allow single-folder uninstall cleanup.
//! - **Linux Setup**: follows XDG Base Directory (`~/.config/motlyscl` for user state,
//!   `~/.cache/motlyscl` for rebuildable audio & library cache, `$XDG_STATE_HOME/motlyscl/logs`
//!   for logs) so standard backup tools automatically skip `~/.cache`.
//! - **macOS Setup**: follows Apple guidelines (`~/Library/Application Support/org.motlysuana.MotlySCL`
//!   for user state + `secrets.key`, `~/Library/Caches/org.motlysuana.MotlySCL` so Time Machine
//!   automatically excludes multi-GB audio cache, `~/Library/Logs/org.motlysuana.MotlySCL` for logs).
//! - **Portable (all 3 OSes)**: 100% self-contained inside `<portable_root>/data/`
//!   (or legacy `<portable_root>/` if `config.json` already exists directly beside the executable),
//!   leaving zero files in host OS directories or OS keyrings.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use directories::{BaseDirs, ProjectDirs};

/// Marker file placed inside `data_dir` after Windows legacy migration completes (or is skipped)
/// so manually resetting/deleting `config.json` never resurrects ancient `%APPDATA%` state.
pub const MIGRATION_V2_MARKER: &str = ".migrated_v2";

/// Primary marker file enabling Portable mode next to the executable / `.AppImage` / `.app` bundle.
pub const PORTABLE_FLAG_NAME: &str = "portable.flag";
const ALT_PORTABLE_FLAG_NAME: &str = ".portable";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageMode {
    Installed,
    Portable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupPathOverrides {
    pub data_dir: Option<PathBuf>,
    pub force_portable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub mode: StorageMode,
    pub custom_override: bool,
    /// True when Portable mode was detected solely via a legacy `<exe_dir>/config.json`
    /// without `portable.flag`, `.portable`, or a `data/` directory. Factory Reset creates
    /// an empty `portable.flag` beside the executable so restarting stays Portable cleanly.
    pub legacy_unmarked_portable: bool,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub cache_dir: PathBuf,
    pub audio_cache_dir: PathBuf,
    pub lyrics_cache_dir: PathBuf,
    pub library_cache_path: PathBuf,
    pub logs_dir: PathBuf,
    pub crash_log_path: PathBuf,
    pub scope_key: String,
}

#[derive(Debug, Clone, Default)]
pub struct PurgeReport {
    pub removed_files: usize,
    pub errors: Vec<String>,
}

impl AppPaths {
    /// Builds an [`AppPaths`] layout rooted at one single directory (`data_dir`),
    /// placing `cache/` and `logs/` directly inside `data_dir`.
    pub fn unified_root(
        mode: StorageMode,
        custom_override: bool,
        data_dir: PathBuf,
        is_windows: bool,
    ) -> Self {
        Self::unified_root_opts(mode, custom_override, false, data_dir, is_windows)
    }

    pub fn unified_root_opts(
        mode: StorageMode,
        custom_override: bool,
        legacy_unmarked_portable: bool,
        data_dir: PathBuf,
        is_windows: bool,
    ) -> Self {
        let data_dir = lexical_normalize_path(&data_dir, is_windows);
        let config_path = data_dir.join("config.json");
        let cache_dir = data_dir.join("cache");
        let audio_cache_dir = cache_dir.join("audio");
        let lyrics_cache_dir = cache_dir.join("lyrics_cache");
        let library_cache_path = cache_dir.join("library_cache.json");
        let logs_dir = data_dir.join("logs");
        let crash_log_path = logs_dir.join("crash.log");
        let scope_key = compute_scope_key(&data_dir, is_windows);
        Self {
            mode,
            custom_override,
            legacy_unmarked_portable,
            data_dir,
            config_path,
            cache_dir,
            audio_cache_dir,
            lyrics_cache_dir,
            library_cache_path,
            logs_dir,
            crash_log_path,
            scope_key,
        }
    }

    /// Builds an [`AppPaths`] layout with OS-separated config, cache, and log directories
    /// (used for Linux XDG and macOS `Library/` Setup installs).
    pub fn split_roots(
        data_dir: PathBuf,
        cache_dir: PathBuf,
        logs_dir: PathBuf,
        is_windows: bool,
    ) -> Self {
        let data_dir = lexical_normalize_path(&data_dir, is_windows);
        let config_path = data_dir.join("config.json");
        let audio_cache_dir = cache_dir.join("audio");
        let lyrics_cache_dir = cache_dir.join("lyrics_cache");
        let library_cache_path = cache_dir.join("library_cache.json");
        let crash_log_path = logs_dir.join("crash.log");
        let scope_key = compute_scope_key(&data_dir, is_windows);
        Self {
            mode: StorageMode::Installed,
            custom_override: false,
            legacy_unmarked_portable: false,
            data_dir,
            config_path,
            cache_dir,
            audio_cache_dir,
            lyrics_cache_dir,
            library_cache_path,
            logs_dir,
            crash_log_path,
            scope_key,
        }
    }

    pub fn is_portable(&self) -> bool {
        self.mode == StorageMode::Portable
    }

    /// Returns `true` when this process targets the standard per-user Installed data directory
    /// (either via default Installed mode OR via `--data-dir` / `MOTLY_DATA_DIR` pointing at the
    /// exact same folder), so Windows holds `Local\MotlySCL_Setup_Running` for Inno `AppMutex`.
    pub fn targets_installed_data_dir(&self) -> bool {
        if self.mode == StorageMode::Installed && !self.custom_override {
            return true;
        }
        let installed =
            resolve_installed_paths(cfg!(target_os = "windows"), cfg!(target_os = "macos"));
        self.scope_key == installed.scope_key
    }

    pub fn migration_marker_path(&self) -> PathBuf {
        self.data_dir.join(MIGRATION_V2_MARKER)
    }

    pub fn migration_log_path(&self) -> PathBuf {
        self.logs_dir.join("migration.log")
    }
}

/// Parses `--data-dir <PATH>` / `--data-dir=<PATH>` / `--portable` CLI arguments
/// and `MOTLY_DATA_DIR` environment override.
pub fn parse_startup_overrides_from<I, S>(
    args: I,
    env_data_dir: Option<OsString>,
) -> Result<StartupPathOverrides, String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut out = StartupPathOverrides::default();
    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        if arg == OsStr::new("--portable") {
            out.force_portable = true;
            continue;
        }
        if arg == OsStr::new("--data-dir") {
            let Some(val) = iter.next().filter(|v| !v.is_empty()) else {
                return Err("--data-dir requires a non-empty directory path".to_string());
            };
            if val.to_str().is_some_and(|s| s.starts_with('-')) {
                return Err(format!(
                    "--data-dir expects a directory path, not option '{}' (use --data-dir=<PATH> for paths starting with '-')",
                    val.to_string_lossy()
                ));
            }
            out.data_dir = Some(PathBuf::from(val));
            continue;
        }
        if let Some(s) = arg.to_str() {
            if let Some(rest) = s.strip_prefix("--data-dir=") {
                if rest.trim().is_empty() {
                    return Err("--data-dir= requires a non-empty directory path".to_string());
                }
                out.data_dir = Some(PathBuf::from(rest));
            }
        }
    }

    if out.data_dir.is_none() {
        if let Some(env_val) = env_data_dir.filter(|v| !v.is_empty()) {
            out.data_dir = Some(PathBuf::from(env_val));
        }
    }
    Ok(out)
}

pub fn parse_startup_overrides() -> Result<StartupPathOverrides, String> {
    parse_startup_overrides_from(
        std::env::args_os().skip(1),
        std::env::var_os("MOTLY_DATA_DIR"),
    )
}

/// Resolves the anchor directory used to check Portable markers:
/// - Linux AppImage: parent directory of `$APPIMAGE` (never the read-only `/tmp/.mount_*` mount).
/// - macOS `.app` bundle: parent directory of `MotlySCL.app` (never inside `Contents/`).
/// - Windows & generic Unix binaries: parent directory of `current_exe()`.
pub fn resolve_anchor_dir(
    exe_path: Option<&Path>,
    appimage_env: Option<&OsStr>,
    is_macos: bool,
) -> Option<PathBuf> {
    if let Some(ai) = appimage_env.filter(|v| !v.is_empty()) {
        if let Some(parent) = Path::new(ai).parent() {
            if !parent.as_os_str().is_empty() {
                return Some(parent.to_path_buf());
            }
        }
    }
    let exe = exe_path?;
    if is_macos {
        // Walk up `Foo.app/Contents/MacOS/MotlySCL` -> parent of `Foo.app`.
        if let Some(macos_dir) = exe.parent() {
            if macos_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("MacOS"))
            {
                if let Some(contents_dir) = macos_dir.parent() {
                    if contents_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
                    {
                        if let Some(app_bundle) = contents_dir.parent() {
                            if app_bundle
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
                            {
                                return app_bundle.parent().map(Path::to_path_buf);
                            }
                        }
                    }
                }
            }
        }
    }
    exe.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

/// Returns `true` when `anchor` belongs to a managed Setup or system package install location,
/// preventing Setup installs from ever being misclassified as Portable.
pub fn is_managed_install_dir(
    anchor: &Path,
    has_inno_uninstaller: bool,
    is_windows: bool,
    is_macos: bool,
) -> bool {
    let norm = normalize_slashes_lower(anchor);
    if is_windows {
        if has_inno_uninstaller {
            return true;
        }
        return norm.contains("/appdata/local/programs/motlyscl")
            || norm.contains("/program files/")
            || norm.ends_with("/program files")
            || norm.contains("/program files (x86)/")
            || norm.ends_with("/program files (x86)")
            || norm.contains("/microsoft/winget/packages/")
            || norm.contains("/winget/links");
    }
    if is_macos {
        let is_user_applications = norm
            .strip_prefix("/users/")
            .and_then(|rest| rest.strip_suffix("/applications"))
            .is_some_and(|user| !user.is_empty() && !user.contains('/'));
        return norm == "/applications"
            || norm.starts_with("/applications/")
            || norm == "/system/applications"
            || norm.starts_with("/system/applications/")
            || is_user_applications;
    }
    norm == "/usr/bin"
        || norm.starts_with("/usr/bin/")
        || norm == "/usr/local/bin"
        || norm.starts_with("/usr/local/bin/")
        || norm == "/bin"
        || norm == "/sbin"
        || norm == "/usr/sbin"
        || norm.starts_with("/opt/")
}

fn normalize_slashes_lower(p: &Path) -> String {
    let raw = p.to_string_lossy().replace('\\', "/");
    let stripped = raw
        .strip_prefix("//?/unc/")
        .or_else(|| raw.strip_prefix("//?/UNC/"))
        .or_else(|| raw.strip_prefix("//?/"))
        .unwrap_or(&raw);
    stripped.trim_end_matches('/').to_ascii_lowercase()
}

#[cfg(not(target_os = "windows"))]
fn looks_like_windows_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    let has_drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    has_drive || raw.contains('\\')
}

/// Uses Windows path separators for real filesystem `PathBuf` normalization on actual Windows
/// hosts or when inspecting synthetic Windows paths (`C:\...`, `\\...`) in cross-platform tests,
/// while keeping native POSIX `/tmp/...` paths intact when tests pass `is_windows = true` on Unix.
fn use_windows_path_syntax(raw: &str, is_windows: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        let _ = raw;
        is_windows
    }
    #[cfg(not(target_os = "windows"))]
    {
        is_windows && looks_like_windows_path(raw)
    }
}

fn is_absolute_for_os(raw: &str, is_windows: bool) -> bool {
    if is_windows {
        let bytes = raw.as_bytes();
        let has_drive_root = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        has_drive_root || raw.starts_with(r"\\") || raw.starts_with("//")
    } else {
        raw.starts_with('/')
    }
}

/// Lexically normalizes `.` and `..` path segments without touching the filesystem so
/// relative and absolute paths produce an identical path both before and after `mkdir`.
fn lexical_normalize_str(raw: &str, is_windows: bool) -> String {
    if is_windows {
        let mut s = raw.replace('/', "\\");
        if let Some(rest) = s
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| s.strip_prefix(r"\\?\unc\"))
        {
            s = format!(r"\\{rest}");
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            s = rest.to_string();
        }

        let (prefix, is_rooted, rest) = if let Some(unc_rest) = s.strip_prefix(r"\\") {
            let mut parts = unc_rest.split('\\').filter(|p| !p.is_empty());
            match (parts.next(), parts.next()) {
                (Some(server), Some(share)) => {
                    let prefix_str = format!(r"\\{server}\{share}");
                    let tail: Vec<&str> = parts.collect();
                    (prefix_str, true, tail.join("\\"))
                }
                _ => (r"\\".to_string(), true, unc_rest.to_string()),
            }
        } else {
            let b = s.as_bytes();
            if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                let drive = &s[..2];
                let after = &s[2..];
                if let Some(stripped) = after.strip_prefix('\\') {
                    (drive.to_string(), true, stripped.to_string())
                } else {
                    (drive.to_string(), false, after.to_string())
                }
            } else if let Some(stripped) = s.strip_prefix('\\') {
                (String::new(), true, stripped.to_string())
            } else {
                (String::new(), false, s)
            }
        };

        let mut stack: Vec<&str> = Vec::new();
        for seg in rest.split('\\') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if let Some(&top) = stack.last() {
                    if top != ".." {
                        stack.pop();
                        continue;
                    }
                }
                if !is_rooted {
                    stack.push("..");
                }
            } else {
                stack.push(seg);
            }
        }

        let mut out = prefix;
        if is_rooted {
            if !out.ends_with('\\') {
                out.push('\\');
            }
            out.push_str(&stack.join("\\"));
        } else if stack.is_empty() {
            if out.is_empty() {
                out.push('.');
            }
        } else {
            out.push_str(&stack.join("\\"));
        }
        while out.len() > 1
            && out.ends_with('\\')
            && !(out.len() == 3 && out.as_bytes()[1] == b':')
            && !(out.starts_with(r"\\") && out.matches('\\').count() <= 3)
        {
            out.pop();
        }
        out
    } else {
        let is_rooted = raw.starts_with('/');
        let mut stack: Vec<&str> = Vec::new();
        for seg in raw.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if let Some(&top) = stack.last() {
                    if top != ".." {
                        stack.pop();
                        continue;
                    }
                }
                if !is_rooted {
                    stack.push("..");
                }
            } else {
                stack.push(seg);
            }
        }
        if is_rooted {
            format!("/{}", stack.join("/"))
        } else if stack.is_empty() {
            ".".to_string()
        } else {
            stack.join("/")
        }
    }
}

fn extract_windows_drive_or_unc_prefix(cwd: &str) -> Option<String> {
    let mut s = cwd.replace('/', "\\");
    if let Some(rest) = s
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| s.strip_prefix(r"\\?\unc\"))
    {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    if let Some(unc_rest) = s.strip_prefix(r"\\") {
        let mut parts = unc_rest.split('\\').filter(|p| !p.is_empty());
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            return Some(format!(r"\\{server}\{share}"));
        }
        return None;
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Some(s[..2].to_string());
    }
    None
}

fn is_windows_root_relative(raw: &str) -> bool {
    (raw.starts_with('\\') && !raw.starts_with(r"\\"))
        || (raw.starts_with('/') && !raw.starts_with("//"))
}

/// Lexically normalizes native POSIX `Path` components without converting through `to_string_lossy`,
/// preserving arbitrary non-UTF-8 `OsStr` bytes (e.g. `0xFF`) intact.
#[cfg(unix)]
fn lexical_normalize_native_unix(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut is_rooted = false;
    let mut stack: Vec<&OsStr> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => {
                is_rooted = true;
                stack.clear();
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.last().is_some_and(|&top| top != OsStr::new("..")) {
                    stack.pop();
                } else if !is_rooted {
                    stack.push(OsStr::new(".."));
                }
            }
            Component::Normal(seg) => stack.push(seg),
            Component::Prefix(p) => stack.push(p.as_os_str()),
        }
    }

    let mut out = PathBuf::new();
    if is_rooted {
        out.push(Path::new("/"));
    }
    for seg in stack {
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

pub fn lexical_normalize_path(path: &Path, is_windows: bool) -> PathBuf {
    let raw = path.to_string_lossy();
    let win_syntax = use_windows_path_syntax(&raw, is_windows);
    #[cfg(unix)]
    if !win_syntax {
        return lexical_normalize_native_unix(path);
    }
    PathBuf::from(lexical_normalize_str(&raw, win_syntax))
}

/// Resolves relative `--data-dir` / `MOTLY_DATA_DIR` values against `cwd` and lexically
/// normalizes `.` / `..` components before constructing `AppPaths` or deriving `scope_key`.
/// Preserves native non-UTF-8 Unix path bytes and honors Windows drive root-relative paths
/// (`cwd=C:\work`, `\profiles\music` -> `C:\profiles\music`).
pub fn resolve_effective_data_dir(raw: &Path, cwd: Option<&Path>, is_windows: bool) -> PathBuf {
    let raw_str = raw.to_string_lossy();
    let win_syntax = use_windows_path_syntax(&raw_str, is_windows)
        || cwd.is_some_and(|base| use_windows_path_syntax(&base.to_string_lossy(), is_windows));
    #[cfg(unix)]
    if !win_syntax {
        let joined = if raw.is_absolute() {
            raw.to_path_buf()
        } else if let Some(base) = cwd {
            base.join(raw)
        } else {
            raw.to_path_buf()
        };
        return lexical_normalize_native_unix(&joined);
    }

    let combined = if is_absolute_for_os(&raw_str, win_syntax) {
        raw_str.into_owned()
    } else if win_syntax && is_windows_root_relative(&raw_str) {
        match cwd.and_then(|base| extract_windows_drive_or_unc_prefix(&base.to_string_lossy())) {
            Some(prefix) => format!("{prefix}{raw_str}"),
            None => raw_str.into_owned(),
        }
    } else if let Some(base) = cwd {
        let base_str = base.to_string_lossy();
        let sep = if win_syntax { '\\' } else { '/' };
        if base_str.ends_with('/') || base_str.ends_with('\\') {
            format!("{base_str}{raw_str}")
        } else {
            format!("{base_str}{sep}{raw_str}")
        }
    } else {
        raw_str.into_owned()
    };
    PathBuf::from(lexical_normalize_str(&combined, win_syntax))
}

/// Pure, filesystem-independent path normalization for deterministic single-instance scope keys
/// before `data_dir` has even been created on disk.
pub fn normalize_scope_path(path: &Path, is_windows: bool) -> String {
    let normalized = lexical_normalize_str(&path.to_string_lossy(), is_windows);
    if is_windows {
        normalized.to_ascii_lowercase()
    } else {
        normalized
    }
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Canonicalizes the nearest existing ancestor of `path` on disk and re-attaches any
/// not-yet-created trailing path components so symlinked/junctioned parent directories
/// produce the exact same single-instance lock key both before and after `mkdir`.
fn canonicalize_with_existing_ancestor(path: &Path) -> PathBuf {
    if !path.is_absolute() {
        return path.to_path_buf();
    }
    let mut missing_tail: Vec<OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if cursor.as_os_str().is_empty() {
            return path.to_path_buf();
        }
        if let Ok(mut canon) = fs::canonicalize(cursor) {
            for seg in missing_tail.into_iter().rev() {
                canon.push(seg);
            }
            return canon;
        }
        let Some(name) = cursor.file_name() else {
            return path.to_path_buf();
        };
        missing_tail.push(name.to_os_string());
        match cursor.parent() {
            Some(parent) => cursor = parent,
            None => return path.to_path_buf(),
        }
    }
}

/// Computes a stable 64-bit FNV-1a hex scope key purely from the normalized effective `data_dir`
/// (independent of how the profile was selected, so auto-detected Portable and `--data-dir`
/// pointing to the same folder—even through symlinked/junctioned ancestors—always share one
/// single-instance lock).
pub fn compute_scope_key(data_dir: &Path, is_windows: bool) -> String {
    #[cfg(unix)]
    if !is_windows {
        use std::os::unix::ffi::OsStrExt;
        let norm = lexical_normalize_native_unix(data_dir);
        let resolved = canonicalize_with_existing_ancestor(&norm);
        return fnv1a_hex(resolved.as_os_str().as_bytes());
    }
    #[cfg(target_os = "windows")]
    if is_windows {
        let norm = lexical_normalize_path(data_dir, true);
        let resolved = canonicalize_with_existing_ancestor(&norm);
        let norm_str = normalize_scope_path(&resolved, true);
        return fnv1a_hex(norm_str.as_bytes());
    }
    let norm = normalize_scope_path(data_dir, is_windows);
    fnv1a_hex(norm.as_bytes())
}

/// Verifies that a Portable or custom data directory is a writable directory (not a regular
/// file, not on a read-only mount). Never falls back to host OS directories on failure.
pub fn verify_directory_writable(dir: &Path) -> Result<(), String> {
    static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);
    const MAX_PROBE_ATTEMPTS: usize = 32;

    match fs::metadata(dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!(
                "Data path '{}' exists as a file rather than a directory.",
                dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|err| {
                format!(
                    "Cannot create portable/custom data directory '{}': {err}",
                    dir.display()
                )
            })?;
        }
        Err(e) => {
            return Err(format!(
                "Cannot access data directory '{}': {e}",
                dir.display()
            ));
        }
    }

    for _ in 0..MAX_PROBE_ATTEMPTS {
        let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
        let probe = dir.join(format!(".motly_write_probe.{}.{seq}", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe);
                return Ok(());
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "Data directory '{}' is not writable ({err}). Copy the portable folder to a writable drive or use the standard installer instead.",
                    dir.display()
                ));
            }
        }
    }

    Err(format!(
        "Could not allocate write probe inside '{}' after {MAX_PROBE_ATTEMPTS} attempts.",
        dir.display()
    ))
}

/// Pure testable resolver for [`AppPaths`]. Does not touch disk except inspecting portable markers.
pub fn resolve_app_paths_with(
    overrides: &StartupPathOverrides,
    exe_path: Option<&Path>,
    appimage_env: Option<&OsStr>,
    has_inno_uninstaller: bool,
    is_windows: bool,
    is_macos: bool,
) -> Result<AppPaths, String> {
    let cwd = std::env::current_dir().ok();
    resolve_app_paths_with_cwd(
        overrides,
        cwd.as_deref(),
        exe_path,
        appimage_env,
        has_inno_uninstaller,
        is_windows,
        is_macos,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_app_paths_with_cwd(
    overrides: &StartupPathOverrides,
    cwd: Option<&Path>,
    exe_path: Option<&Path>,
    appimage_env: Option<&OsStr>,
    has_inno_uninstaller: bool,
    is_windows: bool,
    is_macos: bool,
) -> Result<AppPaths, String> {
    // 1. Explicit CLI / env override (`--data-dir` / `MOTLY_DATA_DIR`).
    //    Resolve relative paths against `cwd` and normalize before constructing `AppPaths` so
    //    `scope_key` matches absolute spellings and differs across distinct working directories.
    //    Always runs with `StorageMode::Portable` isolation so custom data directories use
    //    their own local `secrets.key` / `exports/` and never collide with or wipe the host
    //    Installed OS keyring.
    if let Some(ref custom_dir) = overrides.data_dir {
        let effective_dir = resolve_effective_data_dir(custom_dir, cwd, is_windows);
        return Ok(AppPaths::unified_root(
            StorageMode::Portable,
            true,
            effective_dir,
            is_windows,
        ));
    }

    let anchor = resolve_anchor_dir(exe_path, appimage_env, is_macos)
        .map(|p| resolve_effective_data_dir(&p, cwd, is_windows));

    // 2. Explicit `--portable` flag always uses `<anchor>/data` (unless anchor is unavailable).
    if overrides.force_portable {
        let Some(anchor_dir) = anchor else {
            return Err("Cannot resolve executable directory for --portable mode.".to_string());
        };
        return Ok(AppPaths::unified_root(
            StorageMode::Portable,
            false,
            anchor_dir.join("data"),
            is_windows,
        ));
    }

    // 3. Auto-detect Portable markers beside exe / .AppImage / .app — strictly blocked inside
    //    managed Setup/system directories so Setup installs are never misclassified as Portable.
    if let Some(ref anchor_dir) = anchor {
        if !is_managed_install_dir(anchor_dir, has_inno_uninstaller, is_windows, is_macos) {
            let has_flag = anchor_dir.join(PORTABLE_FLAG_NAME).is_file()
                || anchor_dir.join(ALT_PORTABLE_FLAG_NAME).is_file();
            let data_subdir = anchor_dir.join("data");
            let has_data_dir = data_subdir.is_dir();
            if has_data_dir {
                return Ok(AppPaths::unified_root(
                    StorageMode::Portable,
                    false,
                    data_subdir,
                    is_windows,
                ));
            }
            // Backward compatibility for legacy v1.8.x portable layout (`config.json` next to exe).
            // Checked BEFORE `has_flag` so if a legacy portable user resets and immediately saves
            // new settings in the same session (recreating `<anchor>/config.json` alongside the
            // newly dropped `portable.flag`), the next launch keeps the same `<anchor>` root and
            // `scope_key` instead of switching to `<anchor>/data` and stranding their new profile.
            if anchor_dir.join("config.json").is_file() {
                return Ok(AppPaths::unified_root_opts(
                    StorageMode::Portable,
                    false,
                    !has_flag,
                    anchor_dir.clone(),
                    is_windows,
                ));
            }
            if has_flag {
                return Ok(AppPaths::unified_root(
                    StorageMode::Portable,
                    false,
                    data_subdir,
                    is_windows,
                ));
            }
        }
    }

    // 4. Standard Installed (Setup) mode per OS.
    Ok(resolve_installed_paths(is_windows, is_macos))
}

fn resolve_installed_paths(is_windows: bool, is_macos: bool) -> AppPaths {
    if is_windows {
        if let Some(base) = BaseDirs::new() {
            let root = base.data_local_dir().join("MotlySCL");
            return AppPaths::unified_root(StorageMode::Installed, false, root, true);
        }
        return AppPaths::unified_root(
            StorageMode::Installed,
            false,
            std::env::temp_dir().join("MotlySCL"),
            true,
        );
    }

    if is_macos {
        if let Some(proj) = ProjectDirs::from("org", "motlysuana", "MotlySCL") {
            let logs_dir = BaseDirs::new()
                .map(|b| b.home_dir().join("Library/Logs/org.motlysuana.MotlySCL"))
                .unwrap_or_else(|| proj.config_dir().join("logs"));
            return AppPaths::split_roots(
                proj.config_dir().to_path_buf(),
                proj.cache_dir().to_path_buf(),
                logs_dir,
                false,
            );
        }
    } else if let Some(proj) = ProjectDirs::from("com", "MotlySCL", "MotlySCL") {
        let logs_dir = proj
            .state_dir()
            .map(|s| s.join("logs"))
            .unwrap_or_else(|| proj.config_dir().join("logs"));
        return AppPaths::split_roots(
            proj.config_dir().to_path_buf(),
            proj.cache_dir().to_path_buf(),
            logs_dir,
            false,
        );
    }

    AppPaths::unified_root(
        StorageMode::Installed,
        false,
        std::env::temp_dir().join("MotlySCL"),
        is_windows,
    )
}

/// Resolves and validates startup storage paths for the running MotlySCL process.
///
/// Fails closed (returns `Err`) if:
/// - `--data-dir` / `MOTLY_DATA_DIR` points to an unwritable path or existing regular file, OR
/// - Portable mode is active on a read-only folder/drive (never silently scatters to host OS).
pub fn resolve_and_validate_startup_paths() -> Result<AppPaths, String> {
    let overrides = parse_startup_overrides()?;
    let exe = std::env::current_exe().ok();
    let appimage = std::env::var_os("APPIMAGE");
    let has_inno_uninstaller = exe
        .as_deref()
        .and_then(Path::parent)
        .is_some_and(|dir| dir.join("unins000.exe").is_file());

    let paths = resolve_app_paths_with(
        &overrides,
        exe.as_deref(),
        appimage.as_deref(),
        has_inno_uninstaller,
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
    )?;

    if paths.is_portable() || paths.custom_override {
        verify_directory_writable(&paths.data_dir)?;
    }

    Ok(paths)
}

/// Resolves default paths without CLI parsing (used by fallback helpers & tests).
pub fn resolve_default_app_paths() -> AppPaths {
    let exe = std::env::current_exe().ok();
    let appimage = std::env::var_os("APPIMAGE");
    let has_inno_uninstaller = exe
        .as_deref()
        .and_then(Path::parent)
        .is_some_and(|dir| dir.join("unins000.exe").is_file());
    resolve_app_paths_with(
        &StartupPathOverrides::default(),
        exe.as_deref(),
        appimage.as_deref(),
        has_inno_uninstaller,
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
    )
    .unwrap_or_else(|_| {
        resolve_installed_paths(cfg!(target_os = "windows"), cfg!(target_os = "macos"))
    })
}

/// Inspects `path` without following symlinks: returns `true` if it is a real directory,
/// `false` if missing, and records an explicit error if `path` is a symlink (never traversed,
/// preventing silent false-success resets on symlinked data/cache/logs/exports roots) or on
/// unexpected metadata failures.
fn inspect_real_dir(path: &Path, report: &mut PurgeReport) -> bool {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            report.errors.push(format!(
                "Refusing to purge symbolic link '{}'",
                path.display()
            ));
            false
        }
        Ok(m) => m.is_dir(),
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => {
            report
                .errors
                .push(format!("Failed to inspect {}: {e}", path.display()));
            false
        }
    }
}

fn remove_file_if_exists(path: &Path, report: &mut PurgeReport) {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                return;
            }
            match fs::remove_file(path) {
                Ok(()) => report.removed_files += 1,
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => report
                    .errors
                    .push(format!("Failed to remove {}: {e}", path.display())),
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => report
            .errors
            .push(format!("Failed to inspect {}: {e}", path.display())),
    }
}

/// Matches ONLY MotlySCL-owned atomic temp/probe basenames so unrelated files such as
/// `notes.json.tmp.backup` inside a user-chosen `--data-dir` are never touched.
fn is_owned_temp_file(name: &str) -> bool {
    const OWNED_JSON_BASENAMES: &[&str] = &[
        "config.json",
        "recent_history.json",
        "bookmarks.json",
        "playback_progress.json",
        "listening_stats.json",
        "imported_playlists.json",
        "library_cache.json",
    ];

    if name.starts_with(".secrets.key.tmp.")
        || name.starts_with(".motly_write_probe.")
        || name.starts_with(".migrated_v2.tmp.")
        || name.starts_with(".migrated_v2.json.tmp.")
        || name.starts_with(".portable.flag.tmp.")
    {
        return true;
    }

    let candidate = name.strip_prefix('.').unwrap_or(name);
    for base in OWNED_JSON_BASENAMES {
        if let Some(rest) = candidate.strip_prefix(base) {
            if rest == ".tmp" || rest.starts_with(".tmp.") {
                return true;
            }
        }
    }
    false
}

/// Matches strictly MotlySCL-generated Wrapped PNG filenames (`MotlySCL-Wrapped-<digits>.png`
/// or `MotlySCL-Wrapped-<digits>-<digits>.png`, mirroring `wrapped::write_unique_png`) so
/// Portable Reset clears exported Wrapped cards without deleting user-named PNGs like dates.
fn is_motly_wrapped_png(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("MotlySCL-Wrapped-")
        .and_then(|s| s.strip_suffix(".png"))
    else {
        return false;
    };
    let is_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match rest.split_once('-') {
        Some((stamp, attempt)) => is_digits(stamp) && is_digits(attempt),
        None => is_digits(rest),
    }
}

fn is_motly_audio_cache_file(name: &str) -> bool {
    name.starts_with("track_")
        && (name.ends_with(".audio")
            || name.ends_with(".q")
            || name.ends_with(".part")
            || name.ends_with(".tmp"))
}

/// Matches strictly MotlySCL lyrics cache artifacts inside `lyrics_cache/` (`track_*.json`,
/// `track_*.tmp`, or atomic write temps `track_*.json.tmp.<pid>.<seq>`) so unrelated files
/// are never removed during cache clear or Factory Reset.
pub(crate) fn is_motly_lyrics_cache_file(name: &str) -> bool {
    if !name.starts_with("track_") {
        return false;
    }
    if name.ends_with(".json") || name.ends_with(".tmp") {
        return true;
    }
    name.split_once(".json.tmp.").is_some_and(|(_, tail)| {
        !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    })
}

/// Scans an already-verified non-symlink directory, removes only files whose UTF-8 basename
/// satisfies `should_remove`, and records every enumeration/removal error into `report`.
fn purge_matching_files_in_dir(
    dir: &Path,
    should_remove: fn(&str) -> bool,
    report: &mut PurgeReport,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => {
            report
                .errors
                .push(format!("Failed to enumerate {}: {e}", dir.display()));
            return;
        }
    };
    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                report.errors.push(format!(
                    "Failed to read directory entry in {}: {e}",
                    dir.display()
                ));
                continue;
            }
        };
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if should_remove(name) {
                remove_file_if_exists(&path, report);
            }
        }
    }
}

/// Removes only MotlySCL Wrapped PNG exports inside `<data_dir>/exports/` during Portable Reset,
/// preserving unrelated files, refusing symlinks, and recording all scan/delete errors.
fn purge_portable_exports_dir(exports_dir: &Path, report: &mut PurgeReport) {
    if !inspect_real_dir(exports_dir, report) {
        return;
    }
    purge_matching_files_in_dir(exports_dir, is_motly_wrapped_png, report);
    let _ = fs::remove_dir(exports_dir);
}

/// Removes only MotlySCL audio cache artifacts inside `audio_dir`, leaving any foreign files intact,
/// never traversing symlinked directories, and recording all enumeration errors honestly.
fn purge_audio_cache_dir(audio_dir: &Path, report: &mut PurgeReport) {
    if !inspect_real_dir(audio_dir, report) {
        return;
    }
    purge_matching_files_in_dir(audio_dir, is_motly_audio_cache_file, report);
    let _ = fs::remove_dir(audio_dir);
}

/// Removes only MotlySCL lyrics cache artifacts (`.json`/`.tmp`) inside `lyrics_dir`,
/// guarding against symlinks via `inspect_real_dir` and preserving unrelated files.
fn purge_lyrics_cache_dir(lyrics_dir: &Path, report: &mut PurgeReport) {
    if !inspect_real_dir(lyrics_dir, report) {
        return;
    }
    purge_matching_files_in_dir(lyrics_dir, is_motly_lyrics_cache_file, report);
    let _ = fs::remove_dir(lyrics_dir);
}

/// Deletes strictly allowlisted MotlySCL data files, caches, and logs without ever calling
/// blind `remove_dir_all` on `data_dir` (so unrelated files in a user-chosen `--data-dir` or
/// legacy portable folder are never touched).
///
/// - On Windows and macOS Setup (`Installed` without custom override), preserves/writes
///   `.migrated_v2` (without following symlinks) and reports write failures in `PurgeReport.errors`
///   so restarting after a factory reset does not resurrect legacy profiles.
/// - On legacy unmarked Portable profiles (detected solely via `<exe_dir>/config.json`), creates
///   an empty `portable.flag` beside the executable so restarting remains Portable cleanly.
pub fn purge_all_app_data(paths: &AppPaths) -> PurgeReport {
    purge_all_app_data_with_policy(
        paths,
        cfg!(any(target_os = "windows", target_os = "macos")),
        paths.targets_installed_data_dir(),
    )
}

fn purge_all_app_data_with_policy(
    paths: &AppPaths,
    preserve_legacy_migration_marker: bool,
    targets_installed_dir: bool,
) -> PurgeReport {
    let mut report = PurgeReport::default();

    // 1. Allowlisted MotlySCL files inside `data_dir` (never touches foreign files or `portable.flag`).
    const DATA_FILES: &[&str] = &[
        "config.json",
        "config.json.bak",
        "config.json.bad",
        "secrets.key",
        "recent_history.json",
        "recent_history.json.bak",
        "bookmarks.json",
        "bookmarks.json.bak",
        "playback_progress.json",
        "playback_progress.json.bak",
        "listening_stats.json",
        "listening_stats.json.bak",
        "imported_playlists.json",
        "imported_playlists.json.bak",
        "library_cache.json",
        "library_cache.json.bak",
        "crash.log",
    ];
    let data_dir_is_symlink =
        fs::symlink_metadata(&paths.data_dir).is_ok_and(|m| m.file_type().is_symlink());
    if inspect_real_dir(&paths.data_dir, &mut report) {
        for name in DATA_FILES {
            remove_file_if_exists(&paths.data_dir.join(name), &mut report);
        }

        // Clear only MotlySCL-owned atomic temp/probe files left by a past crash; record all scan errors.
        purge_matching_files_in_dir(&paths.data_dir, is_owned_temp_file, &mut report);

        // In Portable / custom `--data-dir` mode, also clean MotlySCL-owned Wrapped PNG exports
        // inside `<data_dir>/exports/` (preserving unrelated files and refusing symlinks).
        if paths.is_portable() {
            purge_portable_exports_dir(&paths.data_dir.join("exports"), &mut report);
        }
    }

    // 2. Cache directory: `library_cache.json` + owned temp snapshots + audio cache files + remove empty dirs.
    //    Never follow an intermediate symlink when `cache_dir` lives beneath a symlinked `data_dir`.
    if !(data_dir_is_symlink && paths.cache_dir.starts_with(&paths.data_dir))
        && inspect_real_dir(&paths.cache_dir, &mut report)
    {
        remove_file_if_exists(&paths.library_cache_path, &mut report);
        remove_file_if_exists(
            &paths.library_cache_path.with_extension("json.bak"),
            &mut report,
        );
        if paths.cache_dir != paths.data_dir {
            purge_matching_files_in_dir(&paths.cache_dir, is_owned_temp_file, &mut report);
        }
        purge_audio_cache_dir(&paths.audio_cache_dir, &mut report);
        purge_lyrics_cache_dir(&paths.lyrics_cache_dir, &mut report);
        if paths.cache_dir != paths.data_dir {
            let _ = fs::remove_dir(&paths.cache_dir);
        }
    }

    // 3. Logs directory: `crash.log` + `migration.log` + remove empty logs dir.
    if !(data_dir_is_symlink && paths.logs_dir.starts_with(&paths.data_dir))
        && inspect_real_dir(&paths.logs_dir, &mut report)
    {
        remove_file_if_exists(&paths.crash_log_path, &mut report);
        remove_file_if_exists(&paths.migration_log_path(), &mut report);
        if paths.logs_dir != paths.data_dir {
            let _ = fs::remove_dir(&paths.logs_dir);
        }
    }

    // 4. Preserve `.migrated_v2` whenever resetting the Installed data directory (including via
    //    `--data-dir` targeting the exact Installed folder) without following symlinks so a
    //    factory reset never resurrects legacy profiles on next launch.
    if preserve_legacy_migration_marker && targets_installed_dir && !data_dir_is_symlink {
        let marker = paths.migration_marker_path();
        match fs::symlink_metadata(&marker) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
            Ok(_) => report.errors.push(format!(
                "Migration marker path '{}' is a symlink or directory",
                marker.display()
            )),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Err(err) = crate::migration::write_new_private_file(&marker, b"reset\n") {
                    if err.kind() != ErrorKind::AlreadyExists {
                        report.errors.push(format!(
                            "Failed to persist migration marker '{}': {err}",
                            marker.display()
                        ));
                    }
                }
            }
            Err(e) => report.errors.push(format!(
                "Failed to inspect migration marker '{}': {e}",
                marker.display()
            )),
        }
    }

    // 5. Preserve Portable identity for legacy unmarked Portable installs (which only had
    //    `config.json` beside the exe): now that `config.json` is deleted, drop an empty
    //    `portable.flag` beside the exe so restarting stays cleanly Portable.
    if paths.legacy_unmarked_portable && !data_dir_is_symlink {
        let flag = paths.data_dir.join(PORTABLE_FLAG_NAME);
        match fs::symlink_metadata(&flag) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
            Ok(_) => report.errors.push(format!(
                "Portable flag path '{}' is a symlink or directory",
                flag.display()
            )),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Err(err) = crate::migration::write_new_private_file(&flag, b"") {
                    if err.kind() != ErrorKind::AlreadyExists {
                        report.errors.push(format!(
                            "Failed to write portable.flag '{}': {err}",
                            flag.display()
                        ));
                    }
                }
            }
            Err(e) => report.errors.push(format!(
                "Failed to inspect portable.flag '{}': {e}",
                flag.display()
            )),
        }
    }

    report
}

/// Shows a native startup error dialog when Portable/custom data directory is read-only or invalid.
pub fn show_fatal_startup_error(title: &str, message: &str) {
    eprintln!("{title}: {message}");

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let mut t: Vec<u16> = title.encode_utf16().collect();
        t.push(0);
        let mut m: Vec<u16> = message.encode_utf16().collect();
        m.push(0);
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                m.as_ptr(),
                t.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Best-effort GUI notice on Linux desktop environments without extra crate dependencies.
        let _ = std::process::Command::new("zenity")
            .args([
                "--error",
                "--no-markup",
                "--title",
                title,
                "--text",
                message,
            ])
            .status()
            .or_else(|_| {
                std::process::Command::new("kdialog")
                    .args(["--title", title, "--error", message])
                    .status()
            });
    }

    #[cfg(target_os = "macos")]
    {
        // Pass title & message via argv to `osascript` so no AppleScript injection is possible.
        let _ = std::process::Command::new("osascript")
            .args([
                "-e",
                "on run argv\ndisplay alert (item 1 of argv) message (item 2 of argv) as critical\nend run",
                "--",
                title,
                message,
            ])
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_paths_{tag}_{}_{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn cli_and_env_overrides_parse_correctly() {
        let parsed = parse_startup_overrides_from(
            ["--portable", "--data-dir", "/tmp/custom"],
            Some(OsString::from("/tmp/from-env")),
        )
        .expect("parse args");
        assert!(parsed.force_portable);
        assert_eq!(parsed.data_dir, Some(PathBuf::from("/tmp/custom")));

        let eq_form = parse_startup_overrides_from(["--data-dir=/tmp/eq"], None).expect("eq form");
        assert!(!eq_form.force_portable);
        assert_eq!(eq_form.data_dir, Some(PathBuf::from("/tmp/eq")));

        let env_only = parse_startup_overrides_from(
            std::iter::empty::<&str>(),
            Some(OsString::from("/tmp/from-env")),
        )
        .expect("env only");
        assert_eq!(env_only.data_dir, Some(PathBuf::from("/tmp/from-env")));

        assert!(parse_startup_overrides_from(["--data-dir"], None).is_err());
        assert!(parse_startup_overrides_from(["--data-dir="], None).is_err());

        // Custom `--data-dir` always runs with Portable isolation so it never touches host keyring.
        let custom_paths = resolve_app_paths_with(
            &eq_form,
            Some(Path::new("/usr/bin/motly-scl")),
            None,
            false,
            false,
            false,
        )
        .expect("resolve custom data-dir");
        assert_eq!(custom_paths.mode, StorageMode::Portable);
        assert!(custom_paths.custom_override);
        assert_eq!(custom_paths.data_dir, PathBuf::from("/tmp/eq"));
    }

    #[test]
    fn anchor_dir_handles_appimage_and_macos_bundle_outside_contents() {
        let ai_anchor = resolve_anchor_dir(
            Some(Path::new("/tmp/.mount_Motly123/usr/bin/motly-scl")),
            Some(OsStr::new("/media/usb/MotlySCL-x86_64.AppImage")),
            false,
        );
        assert_eq!(ai_anchor, Some(PathBuf::from("/media/usb")));

        let mac_anchor = resolve_anchor_dir(
            Some(Path::new(
                "/Volumes/USB/MotlySCL.app/Contents/MacOS/MotlySCL",
            )),
            None,
            true,
        );
        assert_eq!(mac_anchor, Some(PathBuf::from("/Volumes/USB")));
    }

    #[test]
    fn managed_install_dirs_never_auto_trigger_portable_mode() {
        let setup_dir = unique_temp_dir("managed_setup");
        fs::write(setup_dir.join(PORTABLE_FLAG_NAME), b"").expect("flag");
        fs::write(setup_dir.join("unins000.exe"), b"MZ").expect("unins");

        let paths = resolve_app_paths_with(
            &StartupPathOverrides::default(),
            Some(&setup_dir.join("motly-scl.exe")),
            None,
            true,
            true,
            false,
        )
        .expect("resolve");
        assert_eq!(paths.mode, StorageMode::Installed);
        assert!(is_managed_install_dir(
            Path::new(r"C:\Users\Alice\AppData\Local\Programs\MotlySCL"),
            false,
            true,
            false
        ));
        assert!(is_managed_install_dir(
            Path::new("/Applications"),
            false,
            false,
            true
        ));
        assert!(is_managed_install_dir(
            Path::new("/Users/alice/Applications"),
            false,
            false,
            true
        ));
        assert!(!is_managed_install_dir(
            Path::new("/Volumes/USB/Applications"),
            false,
            false,
            true
        ));
        assert!(parse_startup_overrides_from(["--data-dir", "--portable"], None).is_err());
        assert_eq!(
            parse_startup_overrides_from(["--data-dir=--dash-dir"], None)
                .expect("equals syntax accepts dash prefix")
                .data_dir,
            Some(PathBuf::from("--dash-dir"))
        );
        assert!(is_managed_install_dir(
            Path::new("/usr/bin"),
            false,
            false,
            false
        ));
        // Scoop dir is not blocked if user intentionally drops portable.flag.
        assert!(!is_managed_install_dir(
            Path::new(r"C:\Users\Alice\scoop\apps\motlyscl\current"),
            false,
            true,
            false
        ));

        let _ = fs::remove_dir_all(&setup_dir);
    }

    #[test]
    fn portable_markers_resolve_to_data_subdir_and_preserve_legacy_config_layout() {
        let usb = unique_temp_dir("portable_flag");
        fs::write(usb.join(PORTABLE_FLAG_NAME), b"").expect("write flag");
        let paths = resolve_app_paths_with(
            &StartupPathOverrides::default(),
            Some(&usb.join("motly-scl.exe")),
            None,
            false,
            true,
            false,
        )
        .expect("resolve");
        assert_eq!(paths.mode, StorageMode::Portable);
        assert_eq!(paths.data_dir, usb.join("data"));
        assert_eq!(paths.config_path, usb.join("data").join("config.json"));
        assert_eq!(
            paths.audio_cache_dir,
            usb.join("data").join("cache").join("audio")
        );
        assert_eq!(
            paths.library_cache_path,
            usb.join("data").join("cache").join("library_cache.json")
        );
        assert_eq!(
            paths.crash_log_path,
            usb.join("data").join("logs").join("crash.log")
        );
        let _ = fs::remove_dir_all(&usb);

        // Legacy v1.8 portable layout: config.json directly next to exe without portable.flag/data/.
        let legacy = unique_temp_dir("portable_legacy");
        fs::write(legacy.join("config.json"), b"{}").expect("write legacy config");
        let legacy_paths = resolve_app_paths_with(
            &StartupPathOverrides::default(),
            Some(&legacy.join("motly-scl.exe")),
            None,
            false,
            true,
            false,
        )
        .expect("resolve legacy");
        assert_eq!(legacy_paths.mode, StorageMode::Portable);
        assert_eq!(legacy_paths.data_dir, legacy);
        assert_eq!(legacy_paths.config_path, legacy.join("config.json"));
        let _ = fs::remove_dir_all(&legacy);
    }

    #[test]
    fn scope_key_is_pure_normalized_and_stable_before_and_after_mkdir() {
        let k1 = compute_scope_key(Path::new(r"C:\Portable\MotlySCL\data"), true);
        let k2 = compute_scope_key(Path::new(r"\\?\c:/portable//motlyscl/sub/../data\"), true);
        assert_eq!(k1, k2);
        assert_eq!(k1.len(), 16);

        // Auto-detected Portable and `--data-dir` targeting the exact same folder MUST share one lock.
        let auto_portable = AppPaths::unified_root(
            StorageMode::Portable,
            false,
            PathBuf::from(r"C:\Portable\MotlySCL\data"),
            true,
        );
        let custom_same = AppPaths::unified_root(
            StorageMode::Portable,
            true,
            PathBuf::from(r"c:/portable/motlyscl/./data/"),
            true,
        );
        assert_eq!(auto_portable.scope_key, custom_same.scope_key);

        // Distinct directories MUST stay independent.
        let other = compute_scope_key(Path::new(r"C:\Users\Alice\AppData\Local\MotlySCL"), true);
        assert_ne!(k1, other);
        assert_eq!(normalize_scope_path(Path::new(r"C:\"), true), r"c:\");
        assert_eq!(normalize_scope_path(Path::new(r"foo\"), true), "foo");

        // Relative `--data-dir data` resolves against CWD so distinct CWDs get distinct keys
        // while relative & absolute spellings of the same directory share one key.
        let rel_override = StartupPathOverrides {
            data_dir: Some(PathBuf::from("data")),
            force_portable: false,
        };
        let cwd_a = resolve_app_paths_with_cwd(
            &rel_override,
            Some(Path::new("/work/profile_a")),
            Some(Path::new("/usr/bin/motly-scl")),
            None,
            false,
            false,
            false,
        )
        .expect("cwd_a");
        let cwd_b = resolve_app_paths_with_cwd(
            &rel_override,
            Some(Path::new("/work/profile_b")),
            Some(Path::new("/usr/bin/motly-scl")),
            None,
            false,
            false,
            false,
        )
        .expect("cwd_b");
        let abs_a = resolve_app_paths_with_cwd(
            &StartupPathOverrides {
                data_dir: Some(PathBuf::from("/work/profile_a/./nested/../data/")),
                force_portable: false,
            },
            Some(Path::new("/tmp")),
            Some(Path::new("/usr/bin/motly-scl")),
            None,
            false,
            false,
            false,
        )
        .expect("abs_a");
        assert_eq!(cwd_a.data_dir, PathBuf::from("/work/profile_a/data"));
        assert_eq!(cwd_a.scope_key, abs_a.scope_key);
        assert_ne!(cwd_a.scope_key, cwd_b.scope_key);

        // Windows root-relative path `\profiles\music` from `C:\work\sub` resolves to `C:\profiles\music`.
        assert_eq!(
            resolve_effective_data_dir(
                Path::new(r"\profiles\music"),
                Some(Path::new(r"C:\work\sub")),
                true,
            ),
            PathBuf::from(r"C:\profiles\music")
        );

        // `--data-dir` pointing at the exact installed data directory still reports
        // `targets_installed_data_dir() == true` so Windows holds `AppMutex`.
        let installed =
            resolve_installed_paths(cfg!(target_os = "windows"), cfg!(target_os = "macos"));
        let custom_overlapping = AppPaths::unified_root(
            StorageMode::Portable,
            true,
            installed.data_dir.clone(),
            cfg!(target_os = "windows"),
        );
        assert!(custom_overlapping.targets_installed_data_dir());
        assert!(!cwd_a.targets_installed_data_dir());

        // Non-UTF-8 Unix path bytes must be preserved verbatim during lexical normalization
        // and produce distinct single-instance scope keys for distinct raw byte sequences.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw_bytes = b"/tmp/motly_\xff/sub/../data";
            let other_bytes = b"/tmp/motly_\xfe/data";
            let resolved = resolve_effective_data_dir(
                Path::new(OsStr::from_bytes(raw_bytes)),
                Some(Path::new("/home/user")),
                false,
            );
            assert_eq!(resolved.as_os_str().as_bytes(), b"/tmp/motly_\xff/data");
            assert_eq!(
                compute_scope_key(Path::new(OsStr::from_bytes(raw_bytes)), false),
                compute_scope_key(&resolved, false)
            );
            assert_ne!(
                compute_scope_key(&resolved, false),
                compute_scope_key(Path::new(OsStr::from_bytes(other_bytes)), false)
            );

            // Symlinked ancestor MUST produce the exact same `scope_key` as the real directory
            // both BEFORE and AFTER the leaf profile directory exists on disk.
            let sym_base = unique_temp_dir("scope_symlink_ancestor");
            let real_parent = sym_base.join("real_parent");
            let alias_parent = sym_base.join("alias_parent");
            fs::create_dir_all(&real_parent).expect("mkdir real_parent");
            std::os::unix::fs::symlink(&real_parent, &alias_parent).expect("symlink parent");

            let real_leaf = real_parent.join("not_created_yet").join("data");
            let alias_leaf = alias_parent.join("not_created_yet").join("data");
            let key_before_real = compute_scope_key(&real_leaf, false);
            let key_before_alias = compute_scope_key(&alias_leaf, false);
            assert_eq!(key_before_real, key_before_alias);

            fs::create_dir_all(&real_leaf).expect("mkdir leaf");
            assert_eq!(compute_scope_key(&real_leaf, false), key_before_real);
            assert_eq!(compute_scope_key(&alias_leaf, false), key_before_real);
            let _ = fs::remove_dir_all(&sym_base);
        }
    }

    #[test]
    fn verify_directory_writable_rejects_regular_file_and_readonly_dir() {
        let base = unique_temp_dir("writable_probe");
        let file_not_dir = base.join("actually_a_file");
        fs::write(&file_not_dir, b"x").expect("write file");
        assert!(verify_directory_writable(&file_not_dir).is_err());

        let writable = base.join("new_data");
        assert!(verify_directory_writable(&writable).is_ok());
        assert!(writable.is_dir());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro = base.join("ro_dir");
            fs::create_dir_all(&ro).expect("mkdir ro");
            fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).expect("chmod ro");
            // Root user in some containers ignores 0555; only assert failure for non-root UIDs.
            let is_root = fs::metadata("/proc/self")
                .ok()
                .map(|m| {
                    use std::os::unix::fs::MetadataExt;
                    m.uid() == 0
                })
                .unwrap_or(false);
            if !is_root {
                assert!(verify_directory_writable(&ro).is_err());
            }
            let _ = fs::set_permissions(&ro, fs::Permissions::from_mode(0o700));
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn purge_all_app_data_deletes_only_allowlisted_files_and_preserves_foreign_files() {
        let root = unique_temp_dir("purge_allowlist");
        let paths = AppPaths::unified_root(StorageMode::Portable, false, root.clone(), false);
        fs::create_dir_all(&paths.audio_cache_dir).expect("mkdir audio");
        fs::create_dir_all(&paths.logs_dir).expect("mkdir logs");

        // MotlySCL-owned files + owned temp files (in both data_dir and cache_dir) + Portable
        // Wrapped PNG exports that MUST be removed.
        fs::write(&paths.config_path, b"{}").expect("cfg");
        fs::write(root.join("config.json.bak"), b"{}").expect("bak");
        fs::write(root.join("config.json.tmp.999.0"), b"{}").expect("cfg tmp");
        fs::write(root.join(".bookmarks.json.tmp.999.1"), b"{}").expect("bm tmp");
        fs::write(root.join("listening_stats.json.tmp.999.2"), b"{}").expect("stats tmp");
        fs::write(root.join("secrets.key"), [7u8; 32]).expect("key");
        fs::write(root.join("bookmarks.json"), b"{}").expect("bm");
        fs::write(root.join("recent_history.json"), b"[]").expect("hist");
        fs::write(root.join("playback_progress.json"), b"{}").expect("prog");
        fs::write(root.join("listening_stats.json"), b"{}").expect("stats");
        fs::write(root.join("imported_playlists.json"), b"[]").expect("imp");
        fs::write(&paths.library_cache_path, b"{}").expect("libcache");
        fs::write(paths.cache_dir.join("library_cache.json.tmp.999.3"), b"{}").expect("lib tmp");
        fs::write(paths.cache_dir.join("foreign_cache.json.tmp.keep"), b"x").expect("foreign tmp");
        fs::write(paths.audio_cache_dir.join("track_42.audio"), b"audio").expect("track");
        fs::write(paths.audio_cache_dir.join("track_42.q"), b"hq256").expect("q");
        fs::write(&paths.crash_log_path, b"panic").expect("crash");
        fs::write(paths.migration_log_path(), b"migrated").expect("miglog");

        // Foreign user files (including foreign `.json.tmp.*`!) & portable marker MUST NOT be deleted.
        let foreign_file = root.join("my_important_notes.txt");
        let foreign_json_tmp = root.join("notes.json.tmp.backup");
        let portable_flag = root.join(PORTABLE_FLAG_NAME);
        let exports_subdir = root.join("exports");
        let wrapped_png = exports_subdir.join("MotlySCL-Wrapped-1734567890-1.png");
        let wrapped_png_plain = exports_subdir.join("MotlySCL-Wrapped-1734567890.png");
        let user_date_png = exports_subdir.join("MotlySCL-Wrapped-2026-12-21.png");
        let bad_dash_png = exports_subdir.join("MotlySCL-Wrapped--.png");
        let foreign_png = exports_subdir.join("my_vacation_photo.png");
        fs::write(&foreign_file, b"keep me").expect("foreign");
        fs::write(&foreign_json_tmp, b"keep foreign json tmp").expect("foreign json tmp");
        fs::write(&portable_flag, b"").expect("portable flag");
        fs::create_dir_all(&exports_subdir).expect("exports");
        fs::write(&wrapped_png, b"wrapped png").expect("wrapped png");
        fs::write(&wrapped_png_plain, b"wrapped png plain").expect("wrapped png plain");
        fs::write(&user_date_png, b"user date png").expect("user date png");
        fs::write(&bad_dash_png, b"bad dash png").expect("bad dash png");
        fs::write(&foreign_png, b"foreign png").expect("foreign png");

        let report = purge_all_app_data(&paths);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(report.removed_files >= 19);

        assert!(!paths.config_path.exists());
        assert!(!root.join("config.json.tmp.999.0").exists());
        assert!(!root.join(".bookmarks.json.tmp.999.1").exists());
        assert!(!root.join("listening_stats.json.tmp.999.2").exists());
        assert!(!root.join("secrets.key").exists());
        assert!(!root.join("bookmarks.json").exists());
        assert!(!paths.library_cache_path.exists());
        assert!(!paths
            .cache_dir
            .join("library_cache.json.tmp.999.3")
            .exists());
        assert!(!paths.audio_cache_dir.join("track_42.audio").exists());
        assert!(!paths.crash_log_path.exists());
        assert!(!paths.migration_log_path().exists());
        assert!(
            !wrapped_png.exists(),
            "Portable Reset must delete MotlySCL Wrapped PNGs"
        );
        assert!(
            !wrapped_png_plain.exists(),
            "Portable Reset must delete timestamp-only MotlySCL Wrapped PNGs"
        );

        // Foreign files (including `notes.json.tmp.backup`, foreign cache tmp, user date-named PNG,
        // malformed dash PNG, foreign export PNG) & portable marker remain untouched!
        assert!(foreign_file.exists());
        assert!(foreign_json_tmp.exists());
        assert!(paths.cache_dir.join("foreign_cache.json.tmp.keep").exists());
        assert!(portable_flag.exists());
        assert!(user_date_png.exists());
        assert!(bad_dash_png.exists());
        assert!(foreign_png.exists());

        // Windows/macOS Setup reset (including `--data-dir` targeting Installed root) preserves/writes
        // `.migrated_v2` so legacy profiles never resurrect.
        let win_root = unique_temp_dir("purge_win_marker");
        let win_paths =
            AppPaths::unified_root(StorageMode::Installed, false, win_root.clone(), true);
        fs::write(&win_paths.config_path, b"{}").expect("win cfg");
        let win_report = purge_all_app_data_with_policy(&win_paths, true, true);
        assert!(win_report.errors.is_empty());
        assert!(!win_paths.config_path.exists());
        assert!(win_paths.migration_marker_path().is_file());

        let custom_installed_root = unique_temp_dir("purge_custom_installed_marker");
        let custom_installed_paths = AppPaths::unified_root(
            StorageMode::Portable,
            true,
            custom_installed_root.clone(),
            true,
        );
        fs::write(&custom_installed_paths.config_path, b"{}").expect("custom installed cfg");
        let custom_installed_report =
            purge_all_app_data_with_policy(&custom_installed_paths, true, true);
        assert!(custom_installed_report.errors.is_empty());
        assert!(custom_installed_paths.migration_marker_path().is_file());
        let _ = fs::remove_dir_all(&custom_installed_root);

        // Legacy unmarked Portable (only `config.json` beside exe) drops `portable.flag` on Reset
        // so the next launch stays Portable cleanly instead of reverting to Installed.
        let legacy_usb = unique_temp_dir("purge_legacy_portable");
        fs::write(legacy_usb.join("config.json"), b"{}").expect("legacy cfg");
        let legacy_paths = resolve_app_paths_with(
            &StartupPathOverrides::default(),
            Some(&legacy_usb.join("motly-scl.exe")),
            None,
            false,
            true,
            false,
        )
        .expect("resolve legacy portable");
        assert!(legacy_paths.legacy_unmarked_portable);
        let legacy_report = purge_all_app_data(&legacy_paths);
        assert!(
            legacy_report.errors.is_empty(),
            "errors: {:?}",
            legacy_report.errors
        );
        assert!(!legacy_usb.join("config.json").exists());
        assert!(legacy_usb.join(PORTABLE_FLAG_NAME).is_file());
        let next_launch = resolve_app_paths_with(
            &StartupPathOverrides::default(),
            Some(&legacy_usb.join("motly-scl.exe")),
            None,
            false,
            true,
            false,
        )
        .expect("re-resolve after reset");
        assert_eq!(next_launch.mode, StorageMode::Portable);
        assert_eq!(next_launch.data_dir, legacy_usb.join("data"));

        // If the legacy portable user instead saves new settings in the SAME session before exit
        // (recreating `<anchor>/config.json` beside `portable.flag`), next launch must keep
        // the exact same `<anchor>` root and `scope_key` so post-reset data is never stranded.
        fs::write(legacy_usb.join("config.json"), b"{\"volume\":0.8}").expect("same-session save");
        let same_session_next = resolve_app_paths_with(
            &StartupPathOverrides::default(),
            Some(&legacy_usb.join("motly-scl.exe")),
            None,
            false,
            true,
            false,
        )
        .expect("re-resolve after same-session save");
        assert_eq!(same_session_next.mode, StorageMode::Portable);
        assert_eq!(same_session_next.data_dir, legacy_paths.data_dir);
        assert_eq!(same_session_next.scope_key, legacy_paths.scope_key);
        let _ = fs::remove_dir_all(&legacy_usb);

        // Symlinked cache/logs directories must NEVER be traversed during purge, and unreadable
        // directories MUST record errors into `PurgeReport.errors`.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let outside = unique_temp_dir("purge_symlink_target");
            let victim = outside.join("crash.log");
            fs::write(&victim, b"do not delete outside file").expect("victim");

            let sym_root = unique_temp_dir("purge_symlink_root");
            let sym_paths =
                AppPaths::unified_root(StorageMode::Portable, false, sym_root.clone(), false);
            std::os::unix::fs::symlink(&outside, &sym_paths.logs_dir).expect("symlink logs");

            let sym_report = purge_all_app_data(&sym_paths);
            assert!(
                victim.exists(),
                "purge must never traverse symlinked logs dir"
            );
            assert!(
                !sym_report.errors.is_empty(),
                "symlinked directory must be reported as an explicit error in PurgeReport.errors"
            );

            // Symlinked `data_dir` itself must also refuse traversal (including subdirs `cache/`
            // and `logs/` accessed through the symlinked parent) AND report an error so Reset
            // never reports false success while leaving the real profile intact.
            let real_profile = unique_temp_dir("purge_symlink_data_target");
            let real_cfg = real_profile.join("config.json");
            let real_cache = real_profile.join("cache").join("library_cache.json");
            let real_log = real_profile.join("logs").join("crash.log");
            fs::create_dir_all(real_cache.parent().unwrap()).expect("mkdir real cache");
            fs::create_dir_all(real_log.parent().unwrap()).expect("mkdir real logs");
            fs::write(&real_cfg, b"{}").expect("real cfg");
            fs::write(&real_cache, b"{}").expect("real cache");
            fs::write(&real_log, b"log").expect("real log");
            let alias_holder = unique_temp_dir("purge_symlink_data_alias");
            let alias_data_dir = alias_holder.join("data_link");
            std::os::unix::fs::symlink(&real_profile, &alias_data_dir).expect("symlink data_dir");
            let alias_paths =
                AppPaths::unified_root(StorageMode::Portable, true, alias_data_dir, false);
            let alias_report = purge_all_app_data(&alias_paths);
            assert!(
                real_cfg.exists(),
                "purge must not traverse symlinked data_dir"
            );
            assert!(
                real_cache.exists(),
                "purge must not follow intermediate symlinked data_dir into cache/"
            );
            assert!(
                real_log.exists(),
                "purge must not follow intermediate symlinked data_dir into logs/"
            );
            assert!(
                !alias_report.errors.is_empty(),
                "symlinked data_dir must record an explicit error"
            );
            let _ = fs::remove_dir_all(&alias_holder);
            let _ = fs::remove_dir_all(&real_profile);

            let _ = fs::remove_dir_all(&sym_root);
            let _ = fs::remove_dir_all(&outside);

            let is_root = fs::metadata("/proc/self")
                .ok()
                .map(|m| {
                    use std::os::unix::fs::MetadataExt;
                    m.uid() == 0
                })
                .unwrap_or(false);
            if !is_root {
                let err_root = unique_temp_dir("purge_enum_err");
                let err_paths =
                    AppPaths::unified_root(StorageMode::Portable, false, err_root.clone(), false);
                fs::create_dir_all(&err_paths.audio_cache_dir).expect("mkdir audio");
                fs::set_permissions(
                    &err_paths.audio_cache_dir,
                    fs::Permissions::from_mode(0o000),
                )
                .expect("chmod 000");
                let err_report = purge_all_app_data(&err_paths);
                assert!(
                    !err_report.errors.is_empty(),
                    "enumeration error must be reported in PurgeReport.errors"
                );
                let _ = fs::set_permissions(
                    &err_paths.audio_cache_dir,
                    fs::Permissions::from_mode(0o700),
                );
                let _ = fs::remove_dir_all(&err_root);
            }
        }

        let _ = fs::remove_dir_all(&win_root);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn purge_all_app_data_clears_lyrics_cache_in_setup_and_portable_and_refuses_symlink() {
        // 1. Portable mode: deletes allowlisted `track_*.json` & `.tmp` while preserving foreign files.
        let portable_root = unique_temp_dir("purge_lyrics_portable");
        let portable_paths =
            AppPaths::unified_root(StorageMode::Portable, false, portable_root.clone(), false);
        fs::create_dir_all(&portable_paths.lyrics_cache_dir).expect("mkdir portable lyrics");
        let p_json = portable_paths
            .lyrics_cache_dir
            .join("track_42_0123456789abcdef.json");
        let p_atomic_tmp = portable_paths
            .lyrics_cache_dir
            .join("track_42_0123456789abcdef.json.tmp.99.1");
        let p_tmp = portable_paths.lyrics_cache_dir.join("track_42.tmp");
        let p_foreign = portable_paths.lyrics_cache_dir.join("user_notes.txt");
        fs::write(&p_json, b"{}").expect("p_json");
        fs::write(&p_atomic_tmp, b"{}").expect("p_atomic_tmp");
        fs::write(&p_tmp, b"{}").expect("p_tmp");
        fs::write(&p_foreign, b"keep").expect("p_foreign");

        let p_report = purge_all_app_data(&portable_paths);
        assert!(p_report.errors.is_empty(), "errors: {:?}", p_report.errors);
        assert!(!p_json.exists());
        assert!(!p_atomic_tmp.exists());
        assert!(!p_tmp.exists());
        assert!(p_foreign.exists(), "foreign files must never be removed");
        let _ = fs::remove_dir_all(&portable_root);

        // 2. Setup mode (split roots like Linux/macOS AND unified Windows Setup): clears & removes dir.
        let setup_data = unique_temp_dir("purge_lyrics_setup_data");
        let setup_cache = unique_temp_dir("purge_lyrics_setup_cache");
        let setup_logs = unique_temp_dir("purge_lyrics_setup_logs");
        let setup_paths = AppPaths::split_roots(
            setup_data.clone(),
            setup_cache.clone(),
            setup_logs.clone(),
            false,
        );
        fs::create_dir_all(&setup_paths.lyrics_cache_dir).expect("mkdir setup lyrics");
        let s_json = setup_paths
            .lyrics_cache_dir
            .join("track_7_fedcba9876543210.json");
        let s_tmp = setup_paths
            .lyrics_cache_dir
            .join("track_7_fedcba9876543210.json.tmp.12.0");
        fs::write(&s_json, b"{}").expect("s_json");
        fs::write(&s_tmp, b"{}").expect("s_tmp");

        let s_report = purge_all_app_data_with_policy(&setup_paths, false, true);
        assert!(s_report.errors.is_empty(), "errors: {:?}", s_report.errors);
        assert!(!s_json.exists());
        assert!(!s_tmp.exists());
        assert!(!setup_paths.lyrics_cache_dir.exists());
        let _ = fs::remove_dir_all(&setup_data);
        let _ = fs::remove_dir_all(&setup_cache);
        let _ = fs::remove_dir_all(&setup_logs);

        let win_setup_root = unique_temp_dir("purge_lyrics_win_setup");
        let win_setup_paths =
            AppPaths::unified_root(StorageMode::Installed, false, win_setup_root.clone(), true);
        fs::create_dir_all(&win_setup_paths.lyrics_cache_dir).expect("mkdir win lyrics");
        let w_json = win_setup_paths
            .lyrics_cache_dir
            .join("track_8_0011223344556677.json");
        fs::write(&w_json, b"{}").expect("w_json");
        let w_report = purge_all_app_data_with_policy(&win_setup_paths, true, true);
        assert!(w_report.errors.is_empty(), "errors: {:?}", w_report.errors);
        assert!(!w_json.exists());
        assert!(!win_setup_paths.lyrics_cache_dir.exists());
        let _ = fs::remove_dir_all(&win_setup_root);

        // 3. Symlinked `lyrics_cache/` must NEVER be traversed and must record an error.
        #[cfg(unix)]
        {
            let outside = unique_temp_dir("purge_lyrics_symlink_outside");
            let victim = outside.join("track_99_0000000000000000.json");
            fs::write(&victim, b"do not delete").expect("victim");

            let sym_root = unique_temp_dir("purge_lyrics_symlink_root");
            let sym_paths =
                AppPaths::unified_root(StorageMode::Portable, false, sym_root.clone(), false);
            fs::create_dir_all(&sym_paths.cache_dir).expect("mkdir cache");
            std::os::unix::fs::symlink(&outside, &sym_paths.lyrics_cache_dir)
                .expect("symlink lyrics_cache");

            let sym_report = purge_all_app_data(&sym_paths);
            assert!(
                victim.exists(),
                "purge must never traverse symlinked lyrics_cache"
            );
            assert!(
                !sym_report.errors.is_empty(),
                "symlinked lyrics_cache must be reported in PurgeReport.errors"
            );
            let _ = fs::remove_dir_all(&sym_root);
            let _ = fs::remove_dir_all(&outside);
        }
    }
}
