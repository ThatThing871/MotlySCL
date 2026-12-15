// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! One-shot, zero-background-polling GitHub Release update checker and SHA-256 verifier.
//!
//! Policy:
//! - Updates are strictly user-initiated. MotlySCL never silently downloads or installs
//!   updates in the background.
//! - Checking for updates sends at most a single 0-byte `HEAD` request to GitHub's canonical
//!   `/releases/latest` redirect endpoint, then immediately drops the HTTP response and
//!   isolated `reqwest::Client` so no background threads, timers, or sockets remain.
//! - Package-manager installs (Scoop / Winget) are detected from the running executable path
//!   so the UI suggests the matching upgrade command instead of overwriting managed files.
//! - Any downloaded release binary or installer should be verified against `SHA256SUMS.txt`
//!   using [`parse_sha256_sums`], [`expected_sha256_for_asset`], and [`verify_sha256_file`].

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use ring::digest::{Context, SHA256};

const LATEST_RELEASE_URL: &str = "https://github.com/motly-suana/MotlySCL/releases/latest";
const TAG_URL_PREFIX: &str = "https://github.com/motly-suana/MotlySCL/releases/tag/";
const DOWNLOAD_URL_PREFIX: &str = "https://github.com/motly-suana/MotlySCL/releases/download/";
const ALLOWED_PATH_PREFIX: &str = "/motly-suana/MotlySCL/releases/tag/";

/// Verified metadata for a newer GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub tag: String,
    pub version: String,
    pub release_url: String,
    pub sha256_sums_url: String,
}

/// Detected distribution channel of the currently running MotlySCL binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallChannel {
    /// Installed via Scoop (`...\scoop\apps\motlyscl\...`).
    WindowsScoop,
    /// Installed via Winget (`...\Microsoft\WinGet\Packages\...` or `...\WinGet\Links\...`).
    WindowsWinget,
    /// Installed via the per-user Inno Setup installer (`%LOCALAPPDATA%\Programs\MotlySCL` or sibling `unins000.exe`).
    WindowsPerUserInstaller,
    /// Standalone Windows portable `.exe`.
    WindowsPortable,
    /// Linux x86_64 AppImage (`APPIMAGE` environment variable set).
    LinuxAppImage,
    /// Linux system package (`.deb` / `.rpm` installed under `/usr/bin` or `/usr/local/bin`).
    LinuxSystemPackage,
    /// macOS Universal `.app` bundle.
    MacAppBundle,
    /// Local developer build or generic portable Unix binary.
    GenericPortable,
}

impl InstallChannel {
    /// Returns the package-manager upgrade command when updates should be handled by
    /// Scoop or Winget rather than replacing the binary manually.
    pub fn package_manager_command(self) -> Option<&'static str> {
        match self {
            Self::WindowsScoop => Some("scoop update motlyscl"),
            Self::WindowsWinget => Some("winget upgrade Motlysuana.MotlySCL"),
            _ => None,
        }
    }

    /// Returns the expected GitHub Release artifact filename for this install channel.
    pub fn release_asset_name(self) -> Option<&'static str> {
        match self {
            Self::WindowsPerUserInstaller | Self::WindowsWinget => Some("MotlySCL-Setup-x64.exe"),
            Self::WindowsPortable | Self::WindowsScoop => Some("motly-scl.exe"),
            Self::LinuxAppImage => Some("MotlySCL-x86_64.AppImage"),
            Self::MacAppBundle => Some("MotlySCL-macos.dmg"),
            Self::LinuxSystemPackage | Self::GenericPortable => None,
        }
    }
}

/// Pure, testable classifier for [`InstallChannel`] from path and environment signals.
pub fn detect_install_channel_from_inputs(
    exe_path: Option<&Path>,
    has_inno_uninstaller: bool,
    is_appimage: bool,
    is_windows: bool,
    is_macos: bool,
) -> InstallChannel {
    let normalized = exe_path
        .map(|p| p.to_string_lossy().replace('\\', "/").to_ascii_lowercase())
        .unwrap_or_default();

    if is_windows {
        if normalized.contains("/scoop/apps/motlyscl/") || normalized.contains("/scoop/shims/") {
            return InstallChannel::WindowsScoop;
        }
        if normalized.contains("/microsoft/winget/packages/")
            || normalized.contains("/winget/links/")
        {
            return InstallChannel::WindowsWinget;
        }
        if has_inno_uninstaller || normalized.contains("/appdata/local/programs/motlyscl/") {
            return InstallChannel::WindowsPerUserInstaller;
        }
        return InstallChannel::WindowsPortable;
    }

    if is_macos {
        if normalized.contains(".app/contents/macos/") {
            return InstallChannel::MacAppBundle;
        }
        return InstallChannel::GenericPortable;
    }

    if is_appimage {
        return InstallChannel::LinuxAppImage;
    }
    if normalized.starts_with("/usr/bin/") || normalized.starts_with("/usr/local/bin/") {
        return InstallChannel::LinuxSystemPackage;
    }
    InstallChannel::GenericPortable
}

/// Detects the current installation channel once at startup (single lightweight check).
pub fn detect_install_channel() -> InstallChannel {
    let exe = std::env::current_exe().ok();
    let has_inno_uninstaller = exe
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join("unins000.exe").is_file())
        .unwrap_or(false);
    let is_appimage = std::env::var_os("APPIMAGE")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    detect_install_channel_from_inputs(
        exe.as_deref(),
        has_inno_uninstaller,
        is_appimage,
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
    )
}

/// Parses strict `v?MAJOR.MINOR.PATCH` version strings (rejects pre-release tags).
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut parts = stripped.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some()
        || major_s.is_empty()
        || minor_s.is_empty()
        || patch_s.is_empty()
        || !major_s.bytes().all(|b| b.is_ascii_digit())
        || !minor_s.bytes().all(|b| b.is_ascii_digit())
        || !patch_s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((
        major_s.parse().ok()?,
        minor_s.parse().ok()?,
        patch_s.parse().ok()?,
    ))
}

/// Parses a current app version string (`v?MAJOR.MINOR.PATCH` with an optional `-prerelease`
/// suffix) returning `(major, minor, patch, is_prerelease)`.
fn parse_current_semver(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw.trim();
    let (core, is_prerelease) = match trimmed.split_once('-') {
        Some((base, pre)) if !pre.is_empty() => (base, true),
        Some(_) => return None,
        None => (trimmed, false),
    };
    let (maj, min, pat) = parse_semver(core)?;
    Some((maj, min, pat, is_prerelease))
}

/// Returns `true` when `candidate` (a strict stable `v?MAJOR.MINOR.PATCH` release)
/// is strictly newer than `current` (allowing pre-release builds like `1.9.0-rc.1`
/// to upgrade cleanly to stable `v1.9.0` or newer).
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_current_semver(current), parse_semver(candidate)) {
        (Some((cmaj, cmin, cpat, is_pre)), Some(cand)) => {
            let cur = (cmaj, cmin, cpat);
            cand > cur || (is_pre && cand == cur)
        }
        _ => false,
    }
}

/// Extracts and validates a canonical `vX.Y.Z` release tag from a `Location` header
/// against `https://github.com/motly-suana/MotlySCL/releases/tag/<tag>`.
pub fn extract_release_tag_from_location(location: &str) -> Option<String> {
    let trimmed = location.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        return None;
    }
    let parsed = if trimmed.starts_with('/') {
        let base = url::Url::parse(LATEST_RELEASE_URL).ok()?;
        base.join(trimmed).ok()?
    } else {
        url::Url::parse(trimmed).ok()?
    };
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("github.com")
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let tag = parsed.path().strip_prefix(ALLOWED_PATH_PREFIX)?;
    if tag.is_empty() || tag.contains('/') || parse_semver(tag).is_none() {
        return None;
    }
    Some(tag.to_string())
}

/// Validates a release asset filename (strict basename only, no path traversal or URL metachars).
fn is_safe_asset_name(asset_name: &str) -> bool {
    !asset_name.is_empty()
        && !asset_name.contains('/')
        && !asset_name.contains('\\')
        && !asset_name.contains("..")
        && asset_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Builds the canonical GitHub Release download URL for an artifact under a verified semver tag.
pub fn release_asset_url(tag: &str, asset_name: &str) -> Option<String> {
    let tag = tag.trim();
    if tag.contains('/') || parse_semver(tag).is_none() || !is_safe_asset_name(asset_name) {
        return None;
    }
    Some(format!("{DOWNLOAD_URL_PREFIX}{tag}/{asset_name}"))
}

/// Builds the canonical `SHA256SUMS.txt` download URL for a verified semver tag.
pub fn sha256_sums_url(tag: &str) -> Option<String> {
    release_asset_url(tag, "SHA256SUMS.txt")
}

/// Parses GNU `sha256sum` / `sha256sum -b` output into `(asset_name, lowercase_hex)` pairs.
/// Strips a leading UTF-8 BOM if present and rejects malformed hashes or path-traversal names.
pub fn parse_sha256_sums(contents: &str) -> Vec<(String, String)> {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    let mut out = Vec::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(rest) = parts.next() else {
            continue;
        };
        if hash_raw.len() != 64 || !hash_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let filename = rest
            .trim_start()
            .strip_prefix('*')
            .unwrap_or(rest.trim_start())
            .trim();
        if !is_safe_asset_name(filename) {
            continue;
        }
        out.push((filename.to_string(), hash_raw.to_ascii_lowercase()));
    }
    out
}

/// Looks up the expected lowercase SHA-256 hex digest for `asset_name` inside `SHA256SUMS.txt`.
pub fn expected_sha256_for_asset(sums_contents: &str, asset_name: &str) -> Option<String> {
    if !is_safe_asset_name(asset_name) {
        return None;
    }
    parse_sha256_sums(sums_contents)
        .into_iter()
        .find_map(|(name, hash)| (name == asset_name).then_some(hash))
}

#[cfg(test)]
fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_sha256_hex(expected_hex: &str) -> Option<[u8; 32]> {
    let s = expected_hex.trim();
    if s.len() != 64 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn constant_time_eq_32(a: &[u8], b: &[u8; 32]) -> bool {
    if a.len() != 32 {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Computes the lowercase SHA-256 hex digest of an in-memory byte slice.
#[cfg(test)]
pub fn sha256_hex_bytes(data: &[u8]) -> String {
    let digest = ring::digest::digest(&SHA256, data);
    encode_hex_lower(digest.as_ref())
}

/// Verifies an in-memory payload against an expected 64-character SHA-256 hex digest.
#[cfg(test)]
pub fn verify_sha256_bytes(data: &[u8], expected_hex: &str) -> bool {
    let Some(expected) = decode_sha256_hex(expected_hex) else {
        return false;
    };
    let actual = ring::digest::digest(&SHA256, data);
    constant_time_eq_32(actual.as_ref(), &expected)
}

/// Streams a file in 64 KiB chunks and verifies its SHA-256 digest against `expected_hex`.
pub fn verify_sha256_file(path: &Path, expected_hex: &str) -> io::Result<bool> {
    let Some(expected) = decode_sha256_hex(expected_hex) else {
        return Ok(false);
    };
    let mut file = File::open(path)?;
    let mut ctx = Context::new(&SHA256);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let actual = ctx.finish();
    Ok(constant_time_eq_32(actual.as_ref(), &expected))
}

/// Maximum accepted `SHA256SUMS.txt` file size (1 MiB) to prevent unbounded allocation on swapped CLI args.
const MAX_SHA256_SUMS_BYTES: u64 = 1024 * 1024;

/// Verifies a user-downloaded release artifact against a local `SHA256SUMS.txt` file.
pub fn verify_downloaded_asset(asset_path: &Path, sums_path: &Path) -> Result<String, String> {
    let asset_name = asset_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "invalid asset filename".to_string())?;
    let meta = std::fs::metadata(sums_path)
        .map_err(|e| format!("failed to inspect {}: {e}", sums_path.display()))?;
    if meta.len() > MAX_SHA256_SUMS_BYTES {
        return Err(format!(
            "{} is too large ({} bytes); expected a SHA256SUMS.txt text file",
            sums_path.display(),
            meta.len()
        ));
    }
    let sums = std::fs::read_to_string(sums_path)
        .map_err(|e| format!("failed to read {}: {e}", sums_path.display()))?;
    let expected = expected_sha256_for_asset(&sums, asset_name).ok_or_else(|| {
        format!(
            "no valid SHA-256 entry for {asset_name} in {}",
            sums_path.display()
        )
    })?;
    let matched = verify_sha256_file(asset_path, &expected)
        .map_err(|e| format!("failed to hash {}: {e}", asset_path.display()))?;
    if matched {
        Ok(expected)
    } else {
        Err(format!("SHA-256 mismatch for {asset_name}"))
    }
}

/// Returns `Some(UpdateInfo)` if `location` resolves to a valid GitHub Release tag
/// strictly newer than `current_version`.
pub fn build_update_if_newer(current_version: &str, location: &str) -> Option<UpdateInfo> {
    let tag = extract_release_tag_from_location(location)?;
    if !is_newer_version(current_version, &tag) {
        return None;
    }
    let sums_url = sha256_sums_url(&tag)?;
    let version = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(&tag)
        .to_string();
    Some(UpdateInfo {
        release_url: format!("{TAG_URL_PREFIX}{tag}"),
        sha256_sums_url: sums_url,
        tag,
        version,
    })
}

/// Performs a single 0-byte `HEAD` request to check for a newer GitHub Release and drops
/// the isolated HTTP client immediately on completion.
pub async fn check_latest_release_once() -> Result<Option<UpdateInfo>, String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .use_preconfigured_tls(crate::api::shared_rustls_client_config().clone())
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .user_agent(concat!("MotlySCL/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("http client init failed: {e}"))?;

    let resp = client
        .head(LATEST_RELEASE_URL)
        .send()
        .await
        .map_err(|e| format!("release check failed: {e}"))?;

    let status = resp.status();
    let loc = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // Drop network response and transient connection pool before returning.
    drop(resp);
    drop(client);

    let Some(loc_str) = loc.filter(|_| status.is_redirection()) else {
        return Err(format!("unexpected release redirect status {status}"));
    };

    Ok(build_update_if_newer(env!("CARGO_PKG_VERSION"), &loc_str))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parser_and_comparison_work_cleanly() {
        assert_eq!(parse_semver("1.7.6"), Some((1, 7, 6)));
        assert_eq!(parse_semver("v1.8.0"), Some((1, 8, 0)));
        assert_eq!(parse_semver(" V2.0.10 "), Some((2, 0, 10)));
        assert_eq!(parse_semver("v1.8.0-beta.1"), None);
        assert_eq!(parse_semver("1.8"), None);
        assert_eq!(parse_semver("v1.a.0"), None);

        assert!(is_newer_version("1.7.6", "v1.7.7"));
        assert!(is_newer_version("1.7.6", "v1.8.0"));
        assert!(is_newer_version("1.7.6", "v2.0.0"));
        assert!(!is_newer_version("1.7.6", "v1.7.6"));
        assert!(!is_newer_version("1.8.0", "v1.7.9"));
        assert!(!is_newer_version("1.7.6", "v1.8.0-rc.1"));
        assert!(is_newer_version("1.9.0-rc.1", "v1.9.0"));
        assert!(is_newer_version("1.9.0-rc.1", "v1.9.1"));
        assert!(!is_newer_version("1.9.0-rc.1", "v1.8.3"));
        assert!(!is_newer_version("1.9.0-rc.1", "v1.9.0-rc.2"));
    }

    #[test]
    fn location_extractor_enforces_strict_github_origin_and_semver_tag() {
        assert_eq!(
            extract_release_tag_from_location(
                "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0"
            )
            .as_deref(),
            Some("v1.8.0")
        );
        assert_eq!(
            extract_release_tag_from_location("/motly-suana/MotlySCL/releases/tag/v1.9.2")
                .as_deref(),
            Some("v1.9.2")
        );

        let upd = build_update_if_newer(
            "1.7.6",
            "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0",
        )
        .expect("newer release should produce UpdateInfo");
        assert_eq!(upd.tag, "v1.8.0");
        assert_eq!(upd.version, "1.8.0");
        assert_eq!(
            upd.release_url,
            "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0"
        );
        assert_eq!(
            build_update_if_newer(
                "1.8.0",
                "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0"
            ),
            None
        );

        // Reject SSRF, protocol-relative, other repos, ports, queries, fragments, pre-releases
        for bad in [
            "http://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0",
            "//github.com/motly-suana/MotlySCL/releases/tag/v1.8.0",
            "https://evil.com/motly-suana/MotlySCL/releases/tag/v1.8.0",
            "https://github.com/other/MotlySCL/releases/tag/v1.8.0",
            "https://github.com:8443/motly-suana/MotlySCL/releases/tag/v1.8.0",
            "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0?x=1",
            "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0#hash",
            "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0/extra",
            "https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0-rc.1",
            "https://github.com/motly-suana/MotlySCL/releases",
        ] {
            assert_eq!(
                extract_release_tag_from_location(bad),
                None,
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn install_channel_detects_scoop_winget_per_user_portable_and_unix() {
        let scoop = detect_install_channel_from_inputs(
            Some(Path::new(
                r"C:\Users\alice\scoop\apps\motlyscl\current\motly-scl.exe",
            )),
            false,
            false,
            true,
            false,
        );
        assert_eq!(scoop, InstallChannel::WindowsScoop);
        assert_eq!(
            scoop.package_manager_command(),
            Some("scoop update motlyscl")
        );

        let winget = detect_install_channel_from_inputs(
            Some(Path::new(
                r"C:\Users\alice\AppData\Local\Microsoft\WinGet\Packages\Motlysuana.MotlySCL_Microsoft.Winget.Source_8wekyb3d8bbwe\motly-scl.exe",
            )),
            false,
            false,
            true,
            false,
        );
        assert_eq!(winget, InstallChannel::WindowsWinget);
        assert_eq!(
            winget.package_manager_command(),
            Some("winget upgrade Motlysuana.MotlySCL")
        );
        assert_eq!(winget.release_asset_name(), Some("MotlySCL-Setup-x64.exe"));

        let per_user_path = detect_install_channel_from_inputs(
            Some(Path::new(
                r"C:\Users\alice\AppData\Local\Programs\MotlySCL\motly-scl.exe",
            )),
            false,
            false,
            true,
            false,
        );
        assert_eq!(per_user_path, InstallChannel::WindowsPerUserInstaller);
        assert_eq!(
            per_user_path.release_asset_name(),
            Some("MotlySCL-Setup-x64.exe")
        );
        assert_eq!(per_user_path.package_manager_command(), None);

        let per_user_unins = detect_install_channel_from_inputs(
            Some(Path::new(r"D:\Apps\MotlySCL\motly-scl.exe")),
            true,
            false,
            true,
            false,
        );
        assert_eq!(per_user_unins, InstallChannel::WindowsPerUserInstaller);

        let portable = detect_install_channel_from_inputs(
            Some(Path::new(r"D:\Tools\motly-scl.exe")),
            false,
            false,
            true,
            false,
        );
        assert_eq!(portable, InstallChannel::WindowsPortable);
        assert_eq!(portable.release_asset_name(), Some("motly-scl.exe"));

        let appimage = detect_install_channel_from_inputs(
            Some(Path::new("/tmp/.mount_Motly/usr/bin/motly-scl")),
            false,
            true,
            false,
            false,
        );
        assert_eq!(appimage, InstallChannel::LinuxAppImage);
        assert_eq!(
            appimage.release_asset_name(),
            Some("MotlySCL-x86_64.AppImage")
        );

        let linux_pkg = detect_install_channel_from_inputs(
            Some(Path::new("/usr/bin/motly-scl")),
            false,
            false,
            false,
            false,
        );
        assert_eq!(linux_pkg, InstallChannel::LinuxSystemPackage);

        let mac_app = detect_install_channel_from_inputs(
            Some(Path::new(
                "/Applications/MotlySCL.app/Contents/MacOS/MotlySCL",
            )),
            false,
            false,
            false,
            true,
        );
        assert_eq!(mac_app, InstallChannel::MacAppBundle);
        assert_eq!(mac_app.release_asset_name(), Some("MotlySCL-macos.dmg"));
    }

    #[test]
    fn sha256_sums_parser_and_verification_reject_tampering_and_traversal() {
        let sample = "\u{feff}\
8205affe919589591a998c32e3b996a16ecbcbe911d80f28cc4f11231b0664cc *motly-scl.exe
AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA  MotlySCL-Setup-x64.exe
not-a-hash  bad.exe
8205affe919589591a998c32e3b996a16ecbcbe911d80f28cc4f11231b0664cc  ../escape.exe
";
        let parsed = parse_sha256_sums(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            expected_sha256_for_asset(sample, "motly-scl.exe").as_deref(),
            Some("8205affe919589591a998c32e3b996a16ecbcbe911d80f28cc4f11231b0664cc")
        );
        assert_eq!(
            expected_sha256_for_asset(sample, "MotlySCL-Setup-x64.exe").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(expected_sha256_for_asset(sample, "../escape.exe"), None);

        let digest = sha256_hex_bytes(b"motlyscl-verified-payload");
        assert!(verify_sha256_bytes(b"motlyscl-verified-payload", &digest));
        assert!(verify_sha256_bytes(
            b"motlyscl-verified-payload",
            &digest.to_ascii_uppercase()
        ));
        assert!(!verify_sha256_bytes(b"tampered-payload", &digest));
        assert!(!verify_sha256_bytes(b"motlyscl-verified-payload", "short"));

        // Verify streaming file check + end-to-end verify_downloaded_asset
        let tmp_dir =
            std::env::temp_dir().join(format!("motlyscl_sha256_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let tmp_path = tmp_dir.join("motly-scl.exe");
        let sums_path = tmp_dir.join("SHA256SUMS.txt");
        std::fs::write(&tmp_path, b"motlyscl-verified-payload").expect("write temp file");
        std::fs::write(&sums_path, format!("{digest} *motly-scl.exe\n")).expect("write sums file");
        assert!(verify_sha256_file(&tmp_path, &digest).expect("verify valid file"));
        assert!(!verify_sha256_file(
            &tmp_path,
            "0000000000000000000000000000000000000000000000000000000000000000"
        )
        .expect("verify tampered digest"));
        assert_eq!(
            verify_downloaded_asset(&tmp_path, &sums_path).as_deref(),
            Ok(digest.as_str())
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn release_asset_and_sums_urls_enforce_canonical_format() {
        assert_eq!(
            sha256_sums_url("v1.8.2").as_deref(),
            Some("https://github.com/motly-suana/MotlySCL/releases/download/v1.8.2/SHA256SUMS.txt")
        );
        assert_eq!(
            release_asset_url("v1.8.2", "MotlySCL-Setup-x64.exe").as_deref(),
            Some("https://github.com/motly-suana/MotlySCL/releases/download/v1.8.2/MotlySCL-Setup-x64.exe")
        );
        assert_eq!(release_asset_url("v1.8.2-rc.1", "motly-scl.exe"), None);
        assert_eq!(release_asset_url("v1.8.2", "../evil.exe"), None);
        assert_eq!(release_asset_url("v1.8.2", "a/b.exe"), None);
    }
}
