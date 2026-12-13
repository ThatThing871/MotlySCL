# Security Policy

[English README](README.md) · [Tiếng Việt README](README.vi.md) · [Code signing policy](CODE_SIGNING_POLICY.md) · [Privacy Policy](PRIVACY.md) · [Terms of Use](TERMS.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Changelog](CHANGELOG.md) · [Auth API (`motly-auth-api`)](https://github.com/motly-suana/motly-auth-api) · [GPL-3.0 License](LICENSE) · [Bản tóm tắt Tiếng Việt](#b%E1%BA%A3n-t%C3%B3m-t%E1%BA%AFt-ti%E1%BA%BFng-vi%E1%BB%87t)

MotlySCL takes security, credential isolation, and network transparency seriously across both the native Rust desktop client (`MotlySCL`) and its optional open-source Go OAuth 2.1 gateway (`motlysuana.org` / `motly-auth-api`).

> **Disclaimer:** MotlySCL is an independent open-source project and is **not affiliated with, endorsed, sponsored, or certified by SoundCloud Global Limited & Co. KG**. "SoundCloud" is used solely to describe service compatibility (see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for all bundled dependency notices).

---

## Supported Versions

Security fixes are backported to the latest release branch only. Always verify official release binaries against the `SHA256SUMS.txt` published on each GitHub Release.

| Version | Status | Notes |
| :--- | :--- | :--- |
| `1.8.x` | Supported | Current `v1.8.3` (`Windows DPAPI`, Linux `Secret Service` + `ChaCha20-Poly1305` fallback & macOS `ChaCha20-Poly1305` keystore, Discord Rich Presence, 17 modular performance toggles including `playback_progress.json` resume & `bookmarks.json` point/range markers, on-demand Made For You mixes & Following Feed, Global List/Grid layout with viewport artwork eviction, local-only `listening_stats.json` Wrapped PNG exporter, 6 UI languages + Arabic RTL, OS `mmap` fonts, macOS App Nap playback assertion & `NSLocalNetworkUsageDescription`, `0o600` atomic history/library cache & single-instance IPC, Windows per-user Inno Setup installer, native `.deb`/`.rpm` + AppImage, `--verify-sha256` CLI & `--locked` Cargo builds, `rustls-tls`, direct official SoundCloud playback) |
| `1.7.x` | End of life (Security Updates -> `1.8.x`) | Superseded by `v1.8.3` — upgrade to the [Latest Release](https://github.com/motly-suana/MotlySCL/releases/latest) |
| `< 1.7.0` | Unsupported | Older releases without DPAPI encryption — please upgrade to the [Latest Release](https://github.com/motly-suana/MotlySCL/releases/latest) |

---

## Reporting a Vulnerability

Please **do not** open a public GitHub issue, discussion, or Reddit comment for an unpatched security vulnerability (especially anything impacting OAuth session handling, credential storage, SSRF boundaries, or remote execution).

- **Preferred Channel (Private):** Submit a confidential report via **[GitHub Private Security Advisories](https://github.com/motly-suana/MotlySCL/security/advisories/new)** (`Security` tab -> `Report a vulnerability`).
- **Scope Covered:**
  - `motly-suana/MotlySCL` (Windows, Linux & macOS Rust desktop client, HLS/media parsers, config/cookie handling, IPC/local artifacts)
  - `motly-suana/motly-auth-api` & live gateway `https://motlysuana.org` (PKCE OAuth flow, AES-256-GCM session storage, proxy/stream SSRF & rate-limit boundaries)
- **What to Include:**
  1. Target repository / version (`motly-scl.exe` version or commit SHA) and OS version.
  2. Clear reproduction steps or proof of concept.
  3. Expected vs. actual security boundary behavior and impact assessment.
- **Response Target:** Acknowledgement within **48 hours**, followed by severity triage, a coordinated patch, and release attribution (if desired) once the fix is shipped.

---

## Architecture & Trust Boundaries

Every external interaction in MotlySCL is inspectable in source code:

### 1. Zero Telemetry & Pure-Rust TLS Transport
- MotlySCL contains **no analytics SDKs, no telemetry beacons, no remote crash uploaders, and no background auto-updaters or automatic binary downloaders**.
- Unhandled panic diagnostics (`crash.log`), local playback history (`recent_history.json`, `0o600` atomic private writes, capped at the last 50 tracks), local play-count stats for Wrapped PNG export (`listening_stats.json`, `0o600` atomic private writes, capped at 250 tracks, skipped in Ultra-Lite Mode, deleted when clearing listening history), per-track playback resume timestamps (`playback_progress.json`, ON by default and toggleable in **Settings → Performance** / Ultra-Lite, `0o600` atomic private writes, bounded to 200 tracks / ~4.8 KB RAM, separate from `config.json`), per-track timestamp bookmarks (`bookmarks.json`, ON by default and toggleable in **Settings → Performance** / Ultra-Lite, `0o600` atomic private writes, bounded to 200 tracks × 64 markers, 2 MiB read cap, separate from `config.json`), and the bounded local library snapshot (`library_cache.json`, `0o600`, purged immediately on Sign Out / account switch) stay strictly local inside the application configuration directory (`%APPDATA%\MotlySCL\MotlySCL\config\` on Windows, `~/.config/MotlySCL/` on Linux, `~/Library/Application Support/org.motlysuana.MotlySCL/` on macOS, or beside the binary in portable mode).
- The optional **One-Shot Update Checker** (`desktop/src/updater.rs`, toggleable via `check_updates_on_startup` in **Settings → About**) runs at most a single 0-byte `HEAD` request to `https://github.com/motly-suana/MotlySCL/releases/latest` using a transient `reqwest::Client` (`pool_max_idle_per_host(0)`, `redirect::Policy::none()`) that is dropped immediately upon completion — zero background timers/threads, zero SoundCloud auth/origin headers sent, strict `https://github.com/motly-suana/MotlySCL/releases/tag/vX.Y.Z` redirect validation, and never downloads executables (clicking **Update Now** simply opens the GitHub Release page in your browser).
- All HTTPS networking (`desktop/Cargo.toml`) uses `reqwest` with **`rustls-tls`** (pure-Rust TLS + system/WebPKI verification) — zero OpenSSL or `native-tls` C dependencies.
- `SoundCloudClient` (`desktop/src/api/mod.rs`, `catalog.rs`) isolates authenticated API requests (`http`) from media/CDN, synced lyrics, and playlist importer requests (`media_http`, lazy `no_redirect_http`), enforces strict HTTPS SoundCloud host validation on direct URL resolution (`is_soundcloud_url`) to prevent SSRF, and checks `is_trusted_soundcloud_auth_url()` before any `Authorization: OAuth` header is ever attached (`api/mod.rs`, `api/stream.rs`).

### 2. Authentication Modes & `motlysuana.org` (`motly-auth-api`) Threat Model

You have **full control** over whether MotlySCL ever contacts an OAuth gateway:

| Sign-In Mode | Talks to `motlysuana.org`? | Credential Stored Locally | How It Works |
| :--- | :--- | :--- | :--- |
| **Manual Token (`F12` / Smart Paste)** | **No** | `oauth_token` | Connects directly from your PC to `api-v2.soundcloud.com` & SoundCloud CDNs over TLS |
| **1-Click Browser Allow (`motlysuana.org`)** | **Yes** (or self-hosted) | `oauth_session_id` + `oauth_api_host` | Uses OAuth 2.1 Authorization Code + PKCE (`motly-auth-api` AGPL-3.0 open-source Go server) |

#### How `motlysuana.org` Handles Credentials
SoundCloud's OAuth 2.1 Authorization Code + PKCE grant requires `SC_CLIENT_SECRET` on the server during code exchange and single-use refresh token rotation so app secrets are never compiled into client binaries.

- **100% Open Source & Auditable:** Full Go source code (pure standard library `net/http`, zero external frameworks) is public at [`motly-suana/motly-auth-api`](https://github.com/motly-suana/motly-auth-api) under the AGPL-3.0-only License and can be self-hosted via Docker or Fly.io.
- **No Token or Query Logging (`internal/httpapi/middleware.go`):** Access tokens, refresh tokens, and URL query strings (which carry OAuth `code`/`state`) are never written to access logs. Only HTTP method, path, status code, and latency are logged.
- **Hardened HTTP Headers:** API endpoints enforce `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, and strict Content Security Policy (`default-src 'none'`).
- **Encrypted Token Storage & Instant Revocation (`internal/store/crypt.go`, `auth.go`):** OAuth access and single-use refresh tokens required to maintain sessions are sealed at rest with **AES-256-GCM** (random per-record nonce) and mapped to an opaque `session_id`. Signing out calls `POST /auth/logout` with `x-session-id` to delete the session server-side immediately.
- **Zero Audio Bandwidth Proxying & SSRF Guards (`internal/httpapi/stream.go`, `proxy.go`):** Track/user URNs are strictly regex-validated (`^soundcloud:(tracks|users):\d{1,20}$`), upstream hosts are locked to SoundCloud API endpoints, and `GET /tracks/{urn}/stream` responds with an HTTP `302 Found` directly to SoundCloud's signed CDN URL — audio bytes never transit `motlysuana.org`.
- **Host Pinning & Zero Third-Party Fallbacks (`desktop/src/config.rs`, `desktop/src/api/mod.rs`, `desktop/src/api/oauth_login.rs`):** `normalize_oauth_api_host`, `sanitize_pinned_oauth_host`, and `resolve_session_host` restrict browser OAuth strictly to `https://motlysuana.org` (or an explicitly configured self-hosted HTTPS gateway via `custom_oauth_api_host` / `MOTLY_AUTH_API_HOST`). No third-party fallback OAuth hosts are compiled into the client.

### 3. Complete Outbound Network Inventory

| Destination | When Used | Purpose |
| :--- | :--- | :--- |
| `soundcloud.com`, `api-v2.soundcloud.com`, `a-v2.sndcdn.com` | Always | Public track search, HTTPS-allowlisted `/resolve` links, `client_id` resolution, account library, likes/playlists, artist profiles, Made For You mixes (strictly allowlisted system-playlist URNs), and (for direct `oauth_token` only) on-demand `/me/play-history/tracks` sync & 30s cached-play `POST /me/play-history` |
| SoundCloud media & artwork CDNs (`*.sndcdn.com`, `*.soundcloud.cloud`, etc.) | Always | Audio streaming and album/avatar artwork fetching |
| `motlysuana.org` (or user-configured self-hosted HTTPS gateway) | Only in **1-Click Browser Allow** / active OAuth session mode | OAuth 2.1 + PKCE session setup, refresh, library wrapper, `302` CDN resolution (including 1 non-redirecting ~300-byte `302` ping after 30s of cached playback so repeated cached listens count toward SoundCloud Listening History; 0 audio bytes downloaded; zero third-party fallback hosts) |
| `https://github.com/motly-suana/MotlySCL/releases/latest` | Only once at launch (when enabled in **Settings → About**) or manually clicking **Check for updates** | Single 0-byte `HEAD` request via a transient client (`pool_max_idle_per_host(0)`, `redirect::Policy::none()`, immediately dropped) to compare release tags against `CARGO_PKG_VERSION`; zero SoundCloud headers/tokens sent, zero binary downloads |
| `https://lrclib.net` (`/api/get`, `/api/search`) | Only when opening **Lyrics** / playing with the Lyrics tab open | Fetches public time-synced or plain lyrics by track title, artist, and duration over `media_http` (no SoundCloud auth or `Origin`/`Referer` headers sent) |
| Public HTTPS playlist pages (`youtube.com`, `music.youtube.com`, `open.spotify.com`, `api.deezer.com`, `deezer.com`, `music.apple.com`, `tidal.com`, `music.amazon.*`, `resso.com` / `resso.app`) | Only when pasting a public URL into **Playlists -> Import Playlist** | Extracts track names/artists via lazy `no_redirect_http` to match locally on SoundCloud (strict HTTPS domain allowlist, hop-by-hop redirect validation `<= 5` hops before each request, `15s` timeout, `2 MiB` response cap, zero SoundCloud auth/`Origin`/`Referer` headers, zero external media downloaded) |
| Local LAN Wi-Fi Speakers (`224.0.0.251:5353` mDNS, `239.255.255.250:1900` SSDP, RFC1918 Cast TLS / DLNA SOAP endpoints, ephemeral LAN HTTP audio relay) | Strictly on-demand when opening the **Wi-Fi Speakers** popover or actively casting (when `enable_wifi_cast` is ON) | Discovers and streams audio to LAN Google Cast / DLNA speakers (`desktop/src/cast/*`). Rejects non-RFC1918 LAN IPs and cross-origin DLNA control URLs, binds the local relay with a random 128-bit path token, never forwards SoundCloud auth headers to speakers, and holds 0 sockets/tasks when idle or disabled |
| Discord Desktop Local IPC Socket / Named Pipe (`discord-ipc-0..9`) | Only when `enable_discord_rpc` is ON and actively playing | Publishes `"Listening to MotlySCL"` (`type: 2`, App ID `1579086432742678710` or custom ID), timestamps, links, and SoundCloud cover URL (or `motlyscl_logo` fallback; respects **Artwork Mode: Off**). Never sends SoundCloud auth tokens; cleanly clears activity and closes IPC on quit/pause idle |

> **Official Playback & Preview Policy:** Audio streaming connects strictly to SoundCloud's own official APIs and CDNs — with zero third-party audio sources or external media downloaders. Because native Rust intentionally includes no proprietary Widevine/PlayReady browser CDM, tracks encrypted with CENC DRM fall back solely to SoundCloud's own **official 30-second unencrypted preview** (`PREVIEW 30S` indicator, never cached permanently to disk).

---

## Security Controls & Architecture Guarantees

1. **Local Credential Protection (`desktop/src/platform/secrets.rs`, `config.rs`):**
   - **On Windows (`v1.7.0+`):** Both `oauth_token` and `oauth_session_id` written to `config.json` are encrypted at rest using **Windows DPAPI** (`CryptProtectData` with `CRYPTPROTECT_UI_FORBIDDEN`, serialized as `dpapi:v1:<base64>`) bound to the current Windows user account. Plaintext buffers decrypted into memory are explicitly zeroized via volatile writes before `LocalFree`, unencrypted token fields are automatically sealed into DPAPI format on startup, and unreadable DPAPI blobs clear cleanly rather than crashing.
   - **On macOS:** Both `oauth_token` and `oauth_session_id` are sealed with **ChaCha20-Poly1305** (`ring`) and written to `config.json` as `local:v1:<base64(nonce||ciphertext||tag)>`. The 32-byte key lives in `secrets.key` next to the config file with mode `0600`, created from the system CSPRNG on first use. Tampered or truncated envelopes fail AEAD verification and are dropped instead of being used. The login **Keychain is deliberately not used**: a Keychain item owned by an ad-hoc or Developer ID–signed build raises a system authorization dialog on every read and write, and the app rewrites credentials whenever settings are saved, so the Keychain produced an endless stream of prompts. Secrets therefore never appear in plaintext on disk, and no user interaction is required during playback.
   - **On Linux (`v1.7.5+` / `v1.8.1+`):** Both `oauth_token` and `oauth_session_id` are stored in the desktop **Secret Service** (GNOME Keyring / KWallet) under service `org.motlysuana.MotlySCL`, referenced in `config.json` as `secret-service:v1:<slot>`. When no unlocked Secret Service daemon is available (`v1.8.1+`), MotlySCL automatically seals credentials using the same **ChaCha20-Poly1305** (`ring`, `local:v1:`) keystore with a CSPRNG `0o600` `secrets.key` beside `config.json` so signed-in sessions survive restarts without ever writing plaintext tokens to disk. Signing out explicitly deletes the respective Secret Service entries (`delete_secret`), purges `library_cache.json`, and scrubs `config.json.bak`.
   - **OAuth Browser Launch Validation (`v1.8.1+`):** Browser OAuth login URLs returned by any gateway are strictly validated as `https://` before being passed to `webbrowser::open`.
   - **macOS Local Network Privacy (`v1.8.1+`):** `packaging/macos/Info.plist` declares `NSLocalNetworkUsageDescription` so macOS 15 Sequoia+ cleanly prompts only when the user opens LAN Wi-Fi Speakers (Google Cast / DLNA).
2. **Reproducible Dependency Locking (`desktop/Cargo.lock`, `--locked`):**
   - `desktop/Cargo.lock` is committed in git and enforced in both CI (`ci.yml`) and release builds (`release.yml`) via `--locked`.
3. **Supply-Chain Security, Automated Audits & Build Provenance:**
   - **SHA-Pinned CI & Minimal Permissions:** Every third-party GitHub Action across `.github/workflows/` is pinned to an immutable 40-character commit SHA with strict least-privilege job-level `permissions`.
   - **GitHub Build Provenance Attestations (`.github/workflows/release.yml`):** Every final release binary/installer/archive (`motly-scl.exe`, `MotlySCL-Setup-x64.exe`, `MotlySCL-x86_64.AppImage`, `.deb`, `.rpm`, `MotlySCL-macos.dmg`, `MotlySCL-macos.zip`) receives a signed SLSA build provenance attestation via `actions/attest-build-provenance`, independently verifiable offline/online via:
     ```bash
     gh attestation verify MotlySCL-Setup-x64.exe --owner motly-suana
     ```
   - **Automated VirusTotal Release Scanning (`.github/workflows/release.yml`):** Release workflows submit all final binaries/installers/archives to VirusTotal API v3 and append clickable SHA-256 report links under `### VirusTotal Reports` on each GitHub Release (preserved across note syncs in `.github/workflows/release-notes.yml`).
   - **Continuous Automated Security Scans:**
     - **RustSec Advisory Audit (`.github/workflows/security.yml`):** Runs `rustsec/audit-check` against `desktop/Cargo.lock` on Cargo manifest changes and weekly schedules.
     - **Gitleaks Secret Scanning (`.github/workflows/security.yml`):** Scans commits and pull requests for accidentally committed secrets or tokens.
     - **GitHub CodeQL (`.github/workflows/codeql.yml`):** Static analysis covering both GitHub Actions workflows (`actions`) and the native Rust codebase (`rust`).
     - **Dependabot (`.github/dependabot.yml`):** Weekly grouped minor/patch & security update PRs for Rust (`cargo`) and `github-actions` (major bumps intentionally ignored to avoid breaking-change PR churn).
4. **Media Codec & Playlist Isolation:**
   - Standard SoundCloud `cbc-encrypted-hls` streams are decrypted in pure Rust (`desktop/src/api/hls_crypto.rs`). All audio decoding runs with `panic = "unwind"` wrapped in `PanicSafeSource` (`catch_unwind`) to isolate malformed media frames.

---

## Release Integrity Verification & Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/) *(application pending approval — see [`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md) for team roles, build scope, and verification steps)*.

Every release publishes `SHA256SUMS.txt` alongside `MotlySCL-Setup-x64.exe`, `motly-scl.exe`, `MotlySCL-x86_64.AppImage`, `MotlySCL-x86_64.deb`, `MotlySCL-x86_64.rpm`, `MotlySCL-macos.dmg`, and `MotlySCL-macos.zip`. Verify locally before running:

```powershell
# Windows (PowerShell)
Get-FileHash .\motly-scl.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

```bash
# Linux
sha256sum -c SHA256SUMS.txt --ignore-missing

# macOS
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
```

- **Local Process Guard (`v1.7.10+`):** Single-instance detection locks per-user runtime state using kernel `flock` + a `0o600` Unix domain socket (`XDG_RUNTIME_DIR` / `/run/user/<uid>` on Linux, short per-user runtime socket `< 104` bytes on macOS) and a session-scoped `Local\` mutex + local named pipe (`PIPE_REJECT_REMOTE_CLIENTS`) on Windows.
- **Latest `v1.8.3` Verified Checksums ([Release `v1.8.3` & `SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.3)):**
  - `MotlySCL-Setup-x64.exe` (`5,624,750` bytes / `5.36 MiB` Windows x64 Per-User Inno Setup Installer, no UAC): `5b8cdc7b97ac140c35ff8d1db62eb259e851d462ca22bac3bb60207afa9831e8`
  - `motly-scl.exe` (`11,640,320` bytes / `11.10 MiB` Windows x64 MSVC Portable): `b1faaebaa24885e40ae3ad4f296783087910363f53d5426e7323e84b22bf7bba`
  - `MotlySCL-x86_64.AppImage` (`9,665,016` bytes / `9.22 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2`, `libdbus-1.so.3`, `libxkbcommon*`, `libXrandr.so.2`, `libX11-xcb.so.1`/X11/Wayland runtime libs & host PipeWire/ALSA `LD_PRELOAD` preference): `135b10e7dc40c29f8f8fd35d726af3ea3eb65cd21a9018ed35958e122dc5c470`
  - `MotlySCL-x86_64.deb` (`5,470,972` bytes / `5.22 MiB` Linux x86_64 Debian/Ubuntu package, `GLIBC <= 2.31`): `77e8fb20ad6db6219c2584c6c196c016d3578aaf35518667d91283294e30ebf1`
  - `MotlySCL-x86_64.rpm` (`5,557,097` bytes / `5.30 MiB` Linux x86_64 Fedora/RHEL/openSUSE package, `GLIBC <= 2.31`): `6fde32300760550b5aa4ec0198fc59a3db985f8c2999a57a25178d2aab902c91`
  - `MotlySCL-macos.dmg` (`12,304,906` bytes / `11.73 MiB` macOS 11+ Universal `arm64 + x86_64` UDZO disk image, ad-hoc signed): `55a5df77d5cc33f5068d974398c6fdc8fe28f6fc19b61b64afc1fdd17cb7c2bb`
  - `MotlySCL-macos.zip` (`11,437,531` bytes / `10.91 MiB` macOS 11+ Universal `MotlySCL.app` archive, ad-hoc signed): `a5021aa619de4b6b552f854a01a4166ee69df96464d0d678ee99e20af3dd468d`
- **Previous `v1.8.2` Verified Checksums ([Release `v1.8.2` & `SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.2)):**
  - `motly-scl.exe` (`11,465,216` bytes / `10.93 MiB` Windows x64 MSVC): `8205affe919589591a998c32e3b996a16ecbcbe911d80f28cc4f11231b0664cc`
  - `MotlySCL-x86_64.AppImage` (`9,628,152` bytes / `9.18 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2`, `libdbus-1.so.3`, `libxkbcommon*`, `libXrandr.so.2`, `libX11-xcb.so.1`/X11/Wayland runtime libs & host PipeWire/ALSA `LD_PRELOAD` preference): `d3e7e4b56dd463d95f21faa682a87840c610cf75c451ba0b2f25df83d14f23f7`
  - `MotlySCL-macos.dmg` (`12,187,824` bytes / `11.62 MiB` macOS 11+ Universal `arm64 + x86_64` UDZO disk image, ad-hoc signed): `67123b7e8b432dd53179f8cdcc86658f1de6b780989ab6b3e4f20d323aee4867`
  - `MotlySCL-macos.zip` (`11,329,452` bytes / `10.80 MiB` macOS 11+ Universal `MotlySCL.app` archive, ad-hoc signed): `b165fecdc7972e901fea553e86c71a47e831b6323caf6e1be7d4c9b7d5878e21`
- **Previous `v1.8.1` Verified Checksums ([Release `v1.8.1` & `SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.1)):**
  - `motly-scl.exe` (`10,979,840` bytes / `10.47 MiB` Windows x64 MSVC): `c13258d37d8378543f125dadcfe8d701e5db9a3149028ae3b6c4e9d81ef97c85`
  - `MotlySCL-x86_64.AppImage` (`9,460,216` bytes / `9.02 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2`, `libdbus-1.so.3`, `libxkbcommon*`, `libXrandr.so.2`, `libX11-xcb.so.1`/X11/Wayland runtime libs & host PipeWire/ALSA `LD_PRELOAD` preference): `766602951ba305c27a2fba8e5fe33ff80ba91f8332553f0035ce6967a38a988e`
  - `MotlySCL-macos.dmg` (`11,804,603` bytes / `11.26 MiB` macOS 11+ Universal `arm64 + x86_64` UDZO disk image, ad-hoc signed): `1b12f7c6f866f72307bdeef3b65431faee2ce484133792e2959e951bf5bda3a7`
  - `MotlySCL-macos.zip` (`10,981,715` bytes / `10.47 MiB` macOS 11+ Universal `MotlySCL.app` archive, ad-hoc signed): `497d2dbddb78f9d846219964e2a02d56a48debc0cb0ffc3e50544d8f556933ea`
- **Previous `v1.8.0` Verified Checksums ([Release `v1.8.0` & `SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0)):**
  - `motly-scl.exe` (`12,285,440` bytes / `11.72 MiB` Windows x64 MSVC): `071b33c11633191af94687339f282f8dd8da033e9b394e6d15b08b50cc988ed3` ([VirusTotal Report](https://www.virustotal.com/gui/file/071b33c11633191af94687339f282f8dd8da033e9b394e6d15b08b50cc988ed3))
  - `MotlySCL-x86_64.AppImage` (`10,168,824` bytes / `9.70 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2`, `libdbus-1.so.3`, `libxkbcommon*`, `libXrandr.so.2`, `libX11-xcb.so.1`/X11/Wayland runtime libs & host PipeWire/ALSA `LD_PRELOAD` preference): `7226685a73de5926992d95ea9b508f83decbd6993c968de0c79c0678d88f4944` ([VirusTotal Report](https://www.virustotal.com/gui/file/7226685a73de5926992d95ea9b508f83decbd6993c968de0c79c0678d88f4944?nocache=1))
  - `MotlySCL-macos.dmg` (`13,407,892` bytes / `12.79 MiB` macOS 11+ Universal `arm64 + x86_64` UDZO disk image, ad-hoc signed): `566ad6e38dd6b3ab62c7ee7922b6c08017be6fe632812b95b44b9159069645f4` ([VirusTotal Report](https://www.virustotal.com/gui/file/566ad6e38dd6b3ab62c7ee7922b6c08017be6fe632812b95b44b9159069645f4?nocache=1))
  - `MotlySCL-macos.zip` (`12,476,820` bytes / `11.90 MiB` macOS 11+ Universal `MotlySCL.app` archive, ad-hoc signed): `674c02476af0cba062d779f47813e63ecdb1183d72a01383fb5cc9d8c0d02e13`
- **Previous `v1.7.10` Verified Checksums ([Release `v1.7.10` & `SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.7.10)):**
  - `motly-scl.exe` (`12,106,752` bytes / `11.55 MiB` Windows x64 MSVC): `8b09b9b5dc1ff752531fa9d661c208a23af7d7acaf7f012430137d77dbc835e1`
  - `MotlySCL-x86_64.AppImage` (`10,095,096` bytes / `9.63 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2`, `libxkbcommon*`/X11/Wayland runtime libs & host PipeWire/ALSA `LD_PRELOAD` preference): `5597676b6391cf3a53f486dc86823439c6372d90ce5f8a0f44b6b6e5fec936c1`
- **Previous `v1.7.9` Verified Checksums ([Release `v1.7.9` & `SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.7.9)):**
  - `motly-scl.exe` (`12,102,144` bytes / `11.54 MiB` Windows x64 MSVC): `2f6e94a43b7b605043c5f593cdd901549dbca2af8f3c359f18bc472768fef088` ([VirusTotal Report](https://www.virustotal.com/gui/file/2f6e94a43b7b605043c5f593cdd901549dbca2af8f3c359f18bc472768fef088?nocache=1))
  - `MotlySCL-x86_64.AppImage` (`10,091,000` bytes / `9.62 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2` & `libxkbcommon*`/X11/Wayland runtime libs): `d09cf41fa5a46b6133e6b6bed18977471caaae92597216496ab2e8b1d8428560`
- **Previous `v1.7.8` Verified Checksums ([Release `v1.7.8`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.7.8)):**
  - `motly-scl.exe` (`11,519,488` bytes / `10.99 MiB` Windows x64 MSVC): `cbe22a7c36f0931fc71c7e6cc17fc81e3dba7f89e1634f232a03932e1b361843` ([VirusTotal Report](https://www.virustotal.com/gui/file/cbe22a7c36f0931fc71c7e6cc17fc81e3dba7f89e1634f232a03932e1b361843?nocache=1))
  - `MotlySCL-x86_64.AppImage` (`9,923,064` bytes / `9.46 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2` & `libxkbcommon*`/X11/Wayland runtime libs): `0c0255c6458911d17143bac9bc666a32fb33691faf3215ffec6e936210d09e68`
- **Previous `v1.7.7` Verified Checksums ([Release `v1.7.7`](https://github.com/motly-suana/MotlySCL/releases/tag/v1.7.7)):**
  - `motly-scl.exe` (`11,481,088` bytes / `10.95 MiB` Windows x64 MSVC): `7054a7487318e5d501bdc87912dc7ea29a9d274cd041c27f6868a9028f5a5795` ([VirusTotal Report](https://www.virustotal.com/gui/file/7054a7487318e5d501bdc87912dc7ea29a9d274cd041c27f6868a9028f5a5795?nocache=1))
  - `MotlySCL-x86_64.AppImage` (`9,914,872` bytes / `9.46 MiB` Linux x86_64, `ubuntu:20.04` / `GLIBC_2.30` with bundled `libasound.so.2` & `libxkbcommon*`/X11/Wayland runtime libs): `1353dc9aa0c454078330a7d5e4b68eb9fc9c764456846e10b5be5669625bca16`

---

<a id="bản-tóm-tắt-tiếng-việt"></a>
## Bản tóm tắt Tiếng Việt

- **Báo cáo lỗ hổng bảo mật riêng tư:** Vui lòng không mở Issue công khai. Hãy gửi báo cáo mật qua **[GitHub Private Security Advisories](https://github.com/motly-suana/MotlySCL/security/advisories/new)** (tab **Security → Report a vulnerability**), phản hồi trong vòng **48 giờ**.
- **Không Telemetry & Thuần `rustls` TLS:** MotlySCL không chứa analytics, không gửi báo cáo lỗi ngầm (`crash.log`, tối đa 50 bài `recent_history.json` và tối đa 250 bài thống kê Wrapped `listening_stats.json` chỉ lưu cục bộ trên máy, tự xóa `listening_stats.json` khi xóa lịch sử nghe), và không tự động cập nhật nền hay tự tải `.exe`. Bộ kiểm tra cập nhật 1 lần (`desktop/src/updater.rs`, có công tắc bật/tắt ở **Cài đặt → Giới thiệu**) chỉ gửi tối đa 1 request `HEAD` 0-byte tới `https://github.com/motly-suana/MotlySCL/releases/latest` qua `reqwest::Client` tạm dùng 1 lần rồi hủy ngay (chỉ mở trang tải trên trình duyệt, kèm công cụ kiểm tra `motly-scl --verify-sha256 <file> <SHA256SUMS.txt>`).
- **Minh bạch máy chủ `motlysuana.org` ([`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) AGPL-3.0 Open Source):**
  - Chỉ dùng khi đăng nhập 1-click **Browser Allow** (để giữ `SC_CLIENT_SECRET` phía server theo chuẩn OAuth 2.1 + PKCE). Gateway không ghi log token hay query string, trả header `Cache-Control: no-store` & `Referrer-Policy: no-referrer`, mã hóa token nghỉ bằng **AES-256-GCM**, chặn SSRF, xóa phiên ngay qua `POST /auth/logout` và trả HTTP `302` thẳng về CDN của SoundCloud.
  - Ứng dụng **không chứa bất kỳ máy chủ OAuth dự phòng bên thứ ba nào**: `resolve_session_host` và `sanitize_pinned_oauth_host` chỉ cho phép kết nối tới `https://motlysuana.org` (hoặc URL HTTPS tự host do bạn tự cấu hình qua `custom_oauth_api_host` / `MOTLY_AUTH_API_HOST`).
  - Các endpoint tùy chọn khác do người dùng chủ động kích hoạt (chạy qua `media_http` / `no_redirect_http` khởi tạo lười, không kèm token hay header `Origin`/`Referer` SoundCloud): `https://lrclib.net` (chỉ gọi khi mở tab **Lời bài hát / Lyrics**), link `/resolve` chỉ chấp nhận domain HTTPS chính chủ SoundCloud (`is_soundcloud_url`), và trang playlist HTTPS công khai thuộc allowlist (`youtube.com`, `music.youtube.com`, `open.spotify.com`, `api.deezer.com`, `music.apple.com`, `tidal.com`, `music.amazon.*`, `resso.com`/`resso.app` — kiểm tra URL từng chặng chuyển hướng `<= 5` bước, chặn SSRF/IP nội bộ, timeout `15s`, giới hạn `2 MiB`, chỉ đọc metadata không tải media ngoài). **Discord Rich Presence** chỉ mở IPC cục bộ (`discord-ipc-0..9`) khi bật, truyền URL ảnh bìa SoundCloud hoặc khóa asset `motlyscl_logo`, và xóa trạng thái gọn khi dừng/thoát. Tính năng **Loa Wi-Fi (Google Cast & DLNA/UPnP)** (`desktop/src/cast/*`) chỉ chạy quét `mDNS`/`SSDP` trong mạng LAN theo nhu cầu khi mở popup chọn loa (0 socket chạy ngầm khi đóng/tắt), chỉ chấp nhận IP LAN RFC1918 và control URL cùng origin, cấp phát relay HTTP nội bộ với path token ngẫu nhiên 128-bit và tuyệt đối không gửi header xác thực SoundCloud tới loa. Ngoài ra `is_trusted_soundcloud_auth_url()` bắt buộc HTTPS + đúng tên miền SoundCloud trước khi gắn header `Authorization: OAuth`.
- **Kiểm soát bảo mật (`v1.7.0`–`v1.8.3`):**
  - Cả `oauth_token` và `oauth_session_id` trên Windows được **mã hóa bằng Windows DPAPI** (`CryptProtectData`); trên Linux được lưu vào **Secret Service** (`org.motlysuana.MotlySCL`) và tự động chuyển sang kho **ChaCha20-Poly1305** (`local:v1:` kèm `secrets.key` quyền `0o600`, từ `v1.8.1`) nếu hệ thống không có Secret Service đang mở khóa — không bao giờ lưu plaintext ra ổ đĩa (đăng xuất xóa ngay Secret Service, `library_cache.json` và `.bak`); trên macOS được mã hóa **ChaCha20-Poly1305** (`local:v1:` kèm `secrets.key` `0o600` cạnh `config.json`, xóa đệm khóa/plaintext bằng volatile write, tránh hộp thoại Keychain lặp vô hạn); URL mở trình duyệt OAuth bắt buộc kiểm tra `https://` trước khi mở; ứng dụng không bao giờ đọc tệp cookie hay dữ liệu trình duyệt của người dùng; `config.json`, `recent_history.json`, `listening_stats.json` (tối đa 250 bài cục bộ, dừng ghi ở Ultra-Lite), `playback_progress.json` (bật mặc định và tắt được trong Cài đặt → Hiệu năng / Ultra-Lite, tách riêng khỏi `config.json`), `bookmarks.json` (bật mặc định và tắt được trong Cài đặt → Hiệu năng / Ultra-Lite, giới hạn 200 bài × 64 mốc, đọc tối đa 2 MiB, tách riêng khỏi `config.json`) và `library_cache.json` đều ghi nguyên tử `0o600`; khóa single-instance `v1.7.10` dùng `flock` + socket `0o600` trên Linux/macOS và pipe chặn kết nối từ xa (`PIPE_REJECT_REMOTE_CLIENTS`) trên Windows.
  - **Chuỗi cung ứng & Kiểm tra bảo mật tự động (CI/Release):** Toàn bộ GitHub Actions đều khóa cứng bằng commit SHA 40 ký tự với phân quyền tối thiểu; pipeline phát hành (`release.yml`) tự tạo **GitHub Build Provenance Attestations** (`gh attestation verify <file> --owner motly-suana`) và tự động quét **VirusTotal** gắn bảng báo cáo lên GitHub Release (được bảo toàn bởi `release-notes.yml`); repo tích hợp sẵn **RustSec `audit-check`** + **Gitleaks** (`security.yml`), **CodeQL** cho cả `actions` & `rust` (`codeql.yml`), và **Dependabot** hàng tuần (`dependabot.yml`, gom bản vá `minor`/`patch` + bảo mật).
  - **Phát trực tiếp từ nguồn SoundCloud chính thức:** Ứng dụng chỉ tải và phát âm thanh từ API và CDN chính thức của SoundCloud (các bài khóa Widevine/PlayReady CENC phát thử **bản 30s chính chủ** kèm nhãn `PREVIEW 30S` và không lưu vào cache vĩnh viễn).
  - `desktop/Cargo.lock` được commit trong repository và mọi pipeline CI / Release đều build với `--locked` (bản mới nhất `v1.8.3`: `MotlySCL-Setup-x64.exe` SHA-256 `5b8cdc7b97ac140c35ff8d1db62eb259e851d462ca22bac3bb60207afa9831e8`, `motly-scl.exe` SHA-256 `b1faaebaa24885e40ae3ad4f296783087910363f53d5426e7323e84b22bf7bba`, `MotlySCL-x86_64.AppImage` SHA-256 `135b10e7dc40c29f8f8fd35d726af3ea3eb65cd21a9018ed35958e122dc5c470`, `MotlySCL-x86_64.deb` SHA-256 `77e8fb20ad6db6219c2584c6c196c016d3578aaf35518667d91283294e30ebf1`, `MotlySCL-x86_64.rpm` SHA-256 `6fde32300760550b5aa4ec0198fc59a3db985f8c2999a57a25178d2aab902c91`, `MotlySCL-macos.dmg` SHA-256 `55a5df77d5cc33f5068d974398c6fdc8fe28f6fc19b61b64afc1fdd17cb7c2bb`, `MotlySCL-macos.zip` SHA-256 `a5021aa619de4b6b552f854a01a4166ee69df96464d0d678ee99e20af3dd468d` · [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/SHA256SUMS.txt); bản `v1.8.2` trước đó: `motly-scl.exe` SHA-256 `8205affe919589591a998c32e3b996a16ecbcbe911d80f28cc4f11231b0664cc`, `MotlySCL-x86_64.AppImage` SHA-256 `d3e7e4b56dd463d95f21faa682a87840c610cf75c451ba0b2f25df83d14f23f7`, `MotlySCL-macos.dmg` SHA-256 `67123b7e8b432dd53179f8cdcc86658f1de6b780989ab6b3e4f20d323aee4867`, `MotlySCL-macos.zip` SHA-256 `b165fecdc7972e901fea553e86c71a47e831b6323caf6e1be7d4c9b7d5878e21` · [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.2/SHA256SUMS.txt); bản `v1.8.1` trước đó: `motly-scl.exe` SHA-256 `c13258d37d8378543f125dadcfe8d701e5db9a3149028ae3b6c4e9d81ef97c85`, `MotlySCL-x86_64.AppImage` SHA-256 `766602951ba305c27a2fba8e5fe33ff80ba91f8332553f0035ce6967a38a988e`, `MotlySCL-macos.dmg` SHA-256 `1b12f7c6f866f72307bdeef3b65431faee2ce484133792e2959e951bf5bda3a7`, `MotlySCL-macos.zip` SHA-256 `497d2dbddb78f9d846219964e2a02d56a48debc0cb0ffc3e50544d8f556933ea` · [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.1/SHA256SUMS.txt); bản `v1.8.0` trước đó: `motly-scl.exe` SHA-256 `071b33c11633191af94687339f282f8dd8da033e9b394e6d15b08b50cc988ed3` · [VirusTotal](https://www.virustotal.com/gui/file/071b33c11633191af94687339f282f8dd8da033e9b394e6d15b08b50cc988ed3), `MotlySCL-x86_64.AppImage` SHA-256 `7226685a73de5926992d95ea9b508f83decbd6993c968de0c79c0678d88f4944` · [VirusTotal](https://www.virustotal.com/gui/file/7226685a73de5926992d95ea9b508f83decbd6993c968de0c79c0678d88f4944?nocache=1), `MotlySCL-macos.dmg` SHA-256 `566ad6e38dd6b3ab62c7ee7922b6c08017be6fe632812b95b44b9159069645f4` · [VirusTotal](https://www.virustotal.com/gui/file/566ad6e38dd6b3ab62c7ee7922b6c08017be6fe632812b95b44b9159069645f4?nocache=1), `MotlySCL-macos.zip` SHA-256 `674c02476af0cba062d779f47813e63ecdb1183d72a01383fb5cc9d8c0d02e13` · [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.0/SHA256SUMS.txt); bản `v1.7.10` trước đó: `motly-scl.exe` SHA-256 `8b09b9b5dc1ff752531fa9d661c208a23af7d7acaf7f012430137d77dbc835e1`, `MotlySCL-x86_64.AppImage` SHA-256 `5597676b6391cf3a53f486dc86823439c6372d90ce5f8a0f44b6b6e5fec936c1` · [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.7.10/SHA256SUMS.txt); bản `v1.7.9` trước đó: `motly-scl.exe` SHA-256 `2f6e94a43b7b605043c5f593cdd901549dbca2af8f3c359f18bc472768fef088` · [VirusTotal](https://www.virustotal.com/gui/file/2f6e94a43b7b605043c5f593cdd901549dbca2af8f3c359f18bc472768fef088?nocache=1), `MotlySCL-x86_64.AppImage` SHA-256 `d09cf41fa5a46b6133e6b6bed18977471caaae92597216496ab2e8b1d8428560` · [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.7.9/SHA256SUMS.txt); bản `v1.7.8` trước đó: `motly-scl.exe` SHA-256 `cbe22a7c36f0931fc71c7e6cc17fc81e3dba7f89e1634f232a03932e1b361843` · [VirusTotal](https://www.virustotal.com/gui/file/cbe22a7c36f0931fc71c7e6cc17fc81e3dba7f89e1634f232a03932e1b361843?nocache=1); `MotlySCL-x86_64.AppImage` SHA-256 `0c0255c6458911d17143bac9bc666a32fb33691faf3215ffec6e936210d09e68`; bản `v1.7.7` trước đó: `motly-scl.exe` SHA-256 `7054a7487318e5d501bdc87912dc7ea29a9d274cd041c27f6868a9028f5a5795` · [VirusTotal](https://www.virustotal.com/gui/file/7054a7487318e5d501bdc87912dc7ea29a9d274cd041c27f6868a9028f5a5795?nocache=1); `MotlySCL-x86_64.AppImage` SHA-256 `1353dc9aa0c454078330a7d5e4b68eb9fc9c764456846e10b5be5669625bca16`).
