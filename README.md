<div align="center">

<img src="desktop/assets/icon.png" alt="MotlySCL" width="84" height="84" />

# MotlySCL

**SoundCloud on your desktop — without the browser tab.**

<sub>Unofficial open-source SoundCloud desktop client for Windows, Linux, and macOS (GPL-3.0). Not affiliated with or endorsed by SoundCloud.</sub>

**English** · [Tiếng Việt](README.vi.md) · [Deutsch](docs/i18n/README.de.md) · [Русский](docs/i18n/README.ru.md) · [Español](docs/i18n/README.es.md) · [简体中文](docs/i18n/README.zh-CN.md)

[Website](https://motlysuana.org) · [Downloads](https://github.com/motly-suana/MotlySCL/releases/latest) · [Changelog](CHANGELOG.md) · [Benchmarks](docs/BENCHMARKS.md) · [Code signing policy](CODE_SIGNING_POLICY.md) · [Privacy](PRIVACY.md) · [Security](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Auth Gateway Source](https://github.com/motly-suana/motly-auth-api)

<p>
  <a href="https://motlysuana.org"><img src="https://img.shields.io/badge/Website-motlysuana.org-FF5C1A?style=for-the-badge&labelColor=1F2430&logo=googlechrome&logoColor=white" alt="Website" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="https://img.shields.io/github/v/release/motly-suana/MotlySCL?style=for-the-badge&label=Release&labelColor=1F2430&color=FF5C1A&logo=github&logoColor=white" alt="Latest Release" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases"><img src="https://img.shields.io/github/downloads/motly-suana/MotlySCL/total?style=for-the-badge&label=Downloads&labelColor=1F2430&color=10B981&logo=github&logoColor=white" alt="Total Downloads" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="docs/badges/platforms.svg" alt="Windows, macOS, Linux" height="28" /></a>
</p>

<p>
  <a href="PRIVACY.md"><img src="https://img.shields.io/badge/Privacy-Zero%20Telemetry-16A34A?style=for-the-badge&labelColor=1F2430&logo=adguard&logoColor=white" alt="Zero Telemetry" /></a>
  <a href="SECURITY.md"><img src="https://img.shields.io/badge/Integrity-SHA--256%20%2B%20SLSA%20Attestations-6366F1?style=for-the-badge&labelColor=1F2430&logo=letsencrypt&logoColor=white" alt="SHA-256 and GitHub Build Attestations" /></a>
  <a href="CODE_SIGNING_POLICY.md"><img src="https://img.shields.io/badge/Code%20Signing-SignPath%20Foundation%20(Pending)-0284C7?style=for-the-badge&labelColor=1F2430&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0id2hpdGUiPjxwYXRoIGQ9Ik0xMiAxTDMgNXY2YzAgNS41NSAzLjg0IDEwLjc0IDkgMTIgNS4xNi0xLjI2IDktNi40NSA5LTEyVjVsLTktNHptLTIgMTZsLTQtNCAxLjQxLTEuNDFMMTAgMTQuMTdsNi41OS02LjU5TDE4IDlsLTggOHoiLz48L3N2Zz4%3D" alt="SignPath Foundation Code Signing (Pending)" /></a>
  <!-- Once SignPath Foundation cert is active, swap the badge above to:
  <a href="CODE_SIGNING_POLICY.md"><img src="https://img.shields.io/badge/Signed%20by-SignPath%20Foundation-10B981?style=for-the-badge&labelColor=1F2430&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0id2hpdGUiPjxwYXRoIGQ9Ik0xMiAxTDMgNXY2YzAgNS41NSAzLjg0IDEwLjc0IDkgMTIgNS4xNi0xLjI2IDktNi40NSA5LTEyVjVsLTktNHptLTIgMTZsLTQtNCAxLjQxLTEuNDFMMTAgMTQuMTdsNi41OS02LjU5TDE4IDlsLTggOHoiLz48L3N2Zz4%3D" alt="Signed by SignPath Foundation" /></a>
  -->
</p>

<p>
  <a href="https://www.opensourcealternatives.to"><img src="https://www.opensourcealternatives.to/badge-osa.svg" alt="As seen on Open Source Alternatives" /></a>
  <a href="https://sonarcloud.io/summary/new_code?id=motly-suana_MotlySCL"><img src="https://sonarcloud.io/api/project_badges/measure?project=motly-suana_MotlySCL&metric=security_rating" alt="Security Rating" height="28" /></a>
  <a href="https://app.codspeed.io/motly-suana/MotlySCL?utm_source=badge"><img src="https://img.shields.io/endpoint?url=https://codspeed.io/badge.json" alt="CodSpeed" height="28" /></a>
</p>

<p>
  <a href="https://sonarcloud.io/summary/new_code?id=motly-suana_MotlySCL"><img src="https://sonarcloud.io/api/project_badges/quality_gate?project=motly-suana_MotlySCL" alt="Quality gate" /></a>
</p>

</div>

---

<p align="center">
  <img src="docs/showcase-hero.png" alt="MotlySCL desktop interface" width="100%" />
</p>

MotlySCL is a standalone desktop SoundCloud player with no Electron, Chromium, or WebView bundled inside. It ships as a ~10 MiB executable, drops to a few megabytes in the system tray at 0% CPU while playing, and lets you search and listen to public tracks immediately without signing in.

---

## Download (`v1.9.0-rc.3`)

| Platform | Direct Download | Size | Notes |
| :--- | :--- | :--- | :--- |
| **Windows (x64)** | [`MotlySCL-Setup-x64.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-Setup-x64.exe) · [`motly-scl.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/motly-scl.exe) | `5.76 MiB` · `12.27 MiB` | Per-user installer (no Admin/UAC) or standalone portable executable |
| **macOS (11+ Universal)** | [`MotlySCL-macos.dmg`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-macos.dmg) · [`.zip`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-macos.zip) | `12.45 MiB` · `11.57 MiB` | Apple Silicon (`arm64`) + Intel (`x86_64`) |
| **Linux (`x86_64`)** | [`AppImage`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-x86_64.AppImage) · [`.deb`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-x86_64.deb) · [`.rpm`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-x86_64.rpm) | `9.21 MiB` · `5.21 MiB` · `5.30 MiB` | Portable AppImage, Debian/Ubuntu `.deb`, Fedora/RHEL/openSUSE `.rpm` (`GLIBC >= 2.31`) |

All release files are published with [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/SHA256SUMS.txt) on [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases/latest). See our **[Code signing policy](#code-signing-policy)** ([`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md)) for build integrity, verification, and Windows signing details.

<details>
<summary>Prefer CLI install? (downloads from GitHub Releases and verifies SHA256SUMS.txt)</summary>

```bash
# Linux / macOS
curl -fsSL https://motlysuana.org/install.sh | sh
```

```powershell
# Windows PowerShell
irm https://motlysuana.org/install.ps1 | iex
```

</details>

---

## Memory & Footprint

<p align="center">
  <img src="docs/ram-comparison.png" alt="MotlySCL uses 73x less RAM than a browser tab — 3.9 MB tray / 34.9 MB open vs 246+ MB WebView2 and 286 MB browser tab" width="100%" />
</p>

| Metric | **MotlySCL (`v1.9.0-rc.3`)** | WebView2 SoundCloud Client | SoundCloud Web (Browser Tab) |
| :--- | :--- | :--- | :--- |
| **Playing (Minimized to Tray) — Private Working Set** | **3.9 MB** (`0%` CPU) | **246+ MB** *(WebView2 renderer only)* | **286 MB** |
| **Playing (Window Open) — Private Working Set** | **34.9 MB** (`0%` CPU · under `50 MB`) | **246+ MB** *(WebView2 renderer only)* | **286 MB** |
| **Download / Package Size** | **5.76 MiB** (Installer) · **12.27 MiB** (`.exe`) · **5.21 MiB** (`.deb`) · **5.30 MiB** (`.rpm`) · **9.21 MiB** (AppImage) · **12.45 MiB** (`.dmg`) | **~43 MB** portable · **~220 MB** installer | Full browser |
| **Embedded Browser Engine** | **No** | Yes (WebView2 / Chromium) | Yes |

| State | Windows 11 Task Manager (`v1.8.2` · Memory / Private Working Set) |
| :--- | :--- |
| **Playing (Minimized to Tray)** (`3.9 MB` · `0%` CPU) | <img src="docs/ram-tray.png" alt="MotlySCL Task Manager RAM while playing minimized to tray: 3.9 MB, 0% CPU" width="713" /> |
| **Playing (Window Open)** (`34.9 MB` · `0%` CPU) | <img src="docs/ram-playing.png" alt="MotlySCL Task Manager RAM while playing with window open: 34.9 MB, 0% CPU" width="723" /> |

> **Methodology note:** Figures above are measured in Windows 11 Task Manager (*Memory* column = **Private Working Set**). Full methodology, Private Working Set vs. Private Commit breakdown, and the reproducible side-by-side browser benchmark harness live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) and [`scripts/bench-memory.ps1`](scripts/bench-memory.ps1).

---

## Features

- **Streaming & Playback:** Plays SoundCloud MP3, Ogg Opus, AAC, and HLS streams directly from SoundCloud's servers. Supports non-DRM Go+ HQ (`256kbps` / `160kbps`) when your account has Go+. Tracks locked with SoundCloud's browser DRM (Widevine/PlayReady) fall back cleanly to SoundCloud's official 30-second preview with a `PREVIEW 30S` badge, and unplayable Go+ tracks encountered during Shuffle or Auto-advance are skipped automatically with loop protection.
- **Audio Controls & Bookmarks:** 10-band equalizer with custom presets, speed (`0.5x–2.0x`) and pitch (`-12` to `+12` semitones) adjustment, crossfade & AutoMix, volume normalization, A–B section loop, **Track Bookmarks & Right-Drag Ranges** (right-click or right-drag on the seekbar, quick `B`/`Ctrl+B` shortcut, tracklist clipboard import, and 1-click A–B loop per range stored locally in `bookmarks.json`), sleep timer, output device switching, and a configurable local audio cache (`50 MB–5 GB`).
- **Discovery, Library & Lyrics:** Search tracks and artists, open artist profiles (with lazy-loaded **Reposts** tab), browse your **Following Feed** (recent uploads and reposts), enjoy **Infinite Scroll** on Liked Tracks, explore full-bleed multi-shelf Discover charts, **Made For You** personalized mixes (**Daily**, **Weekly**, and **Matches Your Taste**), and Related Tracks radio, switch globally between **List**, borderless square **Grid**, and lazy-loaded real-waveform **Wave** views (with buffered viewport artwork eviction & 32-entry waveform LRU), remove any track from any list, see live synced Like counts, paste SoundCloud links directly (`Ctrl+V`), sing along with **Giant Apple Music-style Synced & Word/Syllable Karaoke Lyrics** (smart staggered lookup across built-in `LRCLIB v2` word-synced `lyricsfile`, `NetEase` YRC/LRC, `Lyrist`, and `Lyrics.ovh`, plus an optional opt-in **LyricsPlus (KPOE)** toggle in **Settings → Lyrics** with custom HTTPS mirror support, backing vocals, duet alignment, interlude dots, event-driven low-CPU frame pacing, per-track sync offset, and a `0 B` idle-RAM disk cache cleared on Reset), keep a local history of your last 50 played tracks (merged with your SoundCloud web play history, plus cached-play sync pings so repeated cached listens still count toward SoundCloud Listening History & Playback) with **Playback Progress Resume** enabled by default, and import public playlists from YouTube, YouTube Music, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso, or CSV.
- **Wi-Fi Speakers & Discord:** Cast directly from the player bar to local Google Cast or DLNA/UPnP speakers on your LAN, and optionally display your active track in Discord Rich Presence.
- **Liquid Glass, Themes, Languages & Performance Controls:** Real OpenGL **Liquid Glass GLSL** optical refraction & Dual Kawase blur on floating controls (with automatic 2D fallback & full GPU/VRAM release when hidden), **Apple Music `32×32` Living Light** fluid cover backdrop in Now Playing (`4 KB` VRAM), spring-physics transitions (including shared-element cover zoom into the Player Bar avatar), **9 built-in themes** (Liquid Glass Dark, Apple Pearl Light, Apple Music Velvet, Deezer Dark, OLED Pitch Black, Midnight Navy, Nord Arctic, Rosé Pine, Flat Minimal), 6 UI languages (English, Tiếng Việt, Deutsch, Русский, Español, 简体中文) with Arabic RTL and CJK text support, a floating miniplayer (`Ctrl+M`, smart bottom-right work-area snapping, remembers custom drag position, and restores full main-window geometry & maximized state on exit), in-app **What's New & Old-vs-New Version Comparison** modal (zero runtime heap RAM), local **Motly Wrapped** PNG receipt export, and **Ultra-Lite Mode** with **18 individual toggles** in **Settings → Performance**.
- **Desktop Integration:** Reliable System Tray / macOS menu bar background playback, **Windows Taskbar Thumbnail media controls** (Previous / Play-Pause / Next right inside the taskbar hover preview), hardware media keys (Windows SMTC, Linux MPRIS, macOS Now Playing), single-instance window focus, and an optional one-shot update check (`HEAD` request only, never downloads binaries automatically).

---

## Screenshots

<p align="center">
  <img src="docs/showcase-features.png" alt="MotlySCL feature showcase: Apple Pearl Light, Cover Focus Living Light, 9 Themes GLSL, Wave Stream, 10-Band EQ, Up Next AutoMix, Discord Rich Presence, In-App Changelog Compare, and Floating Miniplayer" width="100%" />
</p>

<details>
<summary>Full-resolution screenshots (12 views)</summary>

- **Discover & Liquid Glass Home:** [docs/preview-discover.png](docs/preview-discover.png)
- **Now Playing — Giant Karaoke Lyrics (`32×32` Living Light):** [docs/preview-lyrics.png](docs/preview-lyrics.png)
- **Now Playing — Cover Focus (`32×32` Living Light):** [docs/preview-nowplaying.png](docs/preview-nowplaying.png)
- **Liked Tracks (Wave Layout & Infinite Scroll):** [docs/preview-library.png](docs/preview-library.png)
- **Artist Profile (`Apple Pearl Light`):** [docs/preview-profile.png](docs/preview-profile.png)
- **9 Native Themes & Liquid Glass Optical Shader:** [docs/preview-appearance.png](docs/preview-appearance.png)
- **10-Band RBJ Equalizer:** [docs/preview-equalizer.png](docs/preview-equalizer.png)
- **Up Next Queue & AutoMix:** [docs/preview-queue.png](docs/preview-queue.png)
- **Quick Audio Controls Popover:** [docs/preview-overlays.png](docs/preview-overlays.png)
- **Playlists & Multi-Platform Importer:** [docs/preview-import.png](docs/preview-import.png)
- **Performance & 18 Ultra-Lite Toggles:** [docs/preview-performance.png](docs/preview-performance.png)
- **In-App What's New & Version Comparison:** [docs/preview-changelog.png](docs/preview-changelog.png)

</details>

---

## How Sign-In & Privacy Work

You can search and play public SoundCloud tracks right away with no account. When you want your likes, playlists, and Following Feed, choose whichever trust model you prefer in **Settings → Account**:

### Option A — Direct Mode (No Gateway Server)
Talks **only** to SoundCloud directly from your PC — `motlysuana.org` is never contacted and browser profile/cookie files are never read:
- **Manual Token (`F12`):** Paste your SoundCloud `oauth_token` (supports both modern SoundCloud Web JWTs `eyJ...` and legacy tokens, or a Cookie header / cURL snippet) from [soundcloud.com](https://soundcloud.com).

### Option B — 1-Click Browser Sign-In (`motlysuana.org` or Self-Hosted) & Optional Dual-Auth Web Boost
Because SoundCloud's OAuth 2.1 + PKCE flow requires a server-side `client_secret`, one-click sign-in uses the open-source Go gateway [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) (AGPL-3.0):
1. **Your password stays with SoundCloud:** Your browser opens SoundCloud's official login and permission page directly.
2. **Encrypted session exchange:** After you click **Allow**, `motlysuana.org` completes the OAuth code exchange and stores your session encrypted with AES-256-GCM behind an opaque `session_id`.
3. **Audio never transits the gateway:** Playback requests return an HTTP `302` redirect straight to SoundCloud's CDN.
4. **Optional Web Boost (Dual-Auth):** You can optionally pair a secondary read-only SoundCloud Web token (`web_discover_token`, stored encrypted separately) strictly for personalized Discover mixes & cross-device play history while keeping Official OAuth for reliable Likes, Follows, and playback.
5. **Immediate revocation & no third-party fallbacks:** Clicking **Sign Out** deletes the server session immediately. MotlySCL ships **zero third-party fallback OAuth hosts** — it only connects to `https://motlysuana.org` or your own self-hosted HTTPS instance (set `"custom_oauth_api_host": "https://your-gateway.example"` in `config.json` or `MOTLY_AUTH_API_HOST`).

### Privacy & Supply-Chain Guarantees
Full policy: [Privacy Policy](PRIVACY.md) · [Terms of Use](TERMS.md) · [Security Policy](SECURITY.md) · [Code signing policy](CODE_SIGNING_POLICY.md) · [Code of Conduct](CODE_OF_CONDUCT.md)

- **No telemetry or analytics:** No usage tracking, no crash uploaders, no background auto-downloaders.
- **Encrypted local credentials:** Saved credentials are never written to `config.json` in plaintext.
- **Isolated optional features:** Synced & karaoke lyrics (built-in `lrclib.net`, `music.163.com`, `lyrist.vercel.app`, `api.lyrics.ovh`, plus optional opt-in LyricsPlus KPOE `lyricsplus.binimum.org` or user-configured public `https://` mirror — OFF by default in **Settings → Lyrics**), playlist import (strictly allowlisted public music URLs), Discord Rich Presence (local IPC), and LAN Cast/DLNA never receive your SoundCloud credentials.
- **Verifiable builds & continuous audits:** Release binaries are built with `--locked` dependencies and SHA-pinned GitHub Actions, backed by **GitHub Build Provenance Attestations** (`gh attestation verify <file> --owner motly-suana`), automated **VirusTotal** scans on release artifacts, **CodeQL** (`rust` + `actions`), **RustSec** advisory checks, **Gitleaks**, and weekly **Dependabot** updates.

---

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> **Status:** Application pending SignPath Foundation approval. Official Windows builds up to `v1.9.0-rc.3` are currently verified via [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) (`motly-scl --verify-sha256`); once approved, official Windows CI releases (`MotlySCL-Setup-x64.exe` and `motly-scl.exe`) will be Authenticode-signed with a certificate issued to **SignPath Foundation**.

- **Full policy:** [`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md) · [`motlysuana.org/code-signing`](https://motlysuana.org/code-signing)
- **Team roles (solo-maintained, MFA enforced on GitHub & SignPath):**
  - **Committers / Authors:** Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
  - **Reviewers:** Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
  - **Approvers:** Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
- **Build & signing integrity:** Signed Windows binaries are built exclusively on public GitHub Actions runners ([`.github/workflows/release.yml`](.github/workflows/release.yml)) from tagged commits with locked dependencies (`--locked`); local builds and PRs are never signed, and every release signing request requires manual approval.
- **Privacy policy:** This program does not collect telemetry or analytics and will not transfer any information to other networked systems unless required for SoundCloud playback or specifically requested by the user — see [`PRIVACY.md`](PRIVACY.md) and [`SECURITY.md`](SECURITY.md).

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Space` | Play / Pause |
| `Left` / `Right` or `J` / `L` | Seek `-5s` / `+5s` |
| `Ctrl + Right` / `Ctrl + Left` | Next / Previous track |
| `M` | Mute / Unmute |
| `Scroll on Volume` | Volume `±5%` |
| `Ctrl + V` | Open SoundCloud URL |
| `Right-click track` | Play Next, Move Up/Down, Copy Link, View Artist, Like |
| `Ctrl + M` *(macOS: `⇧⌘M`)* | Toggle Floating Miniplayer |
| `Ctrl + F` | Focus search |
| `Ctrl + +` / `-` / `0` | Zoom UI |
| `?` or `Ctrl + /` | Shortcuts overlay |
| `Esc` | Close overlay / Now Playing / Miniplayer |
| Media Keys | Play, Pause, Next, Previous, Seek (works in tray) |

*(On macOS, `Ctrl` shortcuts use `⌘`.)*

---

## Roadmap

- [x] **v1.7:** Windows DPAPI & Linux Secret Service credential storage, Linux AppImage (`MPRIS`, tray), Discover charts, Radio, synced lyrics, playlist importer, 6 themes, Floating Miniplayer, update checker.
- [x] **v1.8:** macOS Universal `.dmg`/`.zip` (Apple Silicon + Intel), Discord Rich Presence, Google Cast & DLNA speakers, 16 Performance toggles (including Playback Progress Resume), local Motly Wrapped PNG receipt export, Windows per-user Inno Setup + Scoop/Winget & Linux `.deb`/`.rpm` packaging, lower startup & open-window RAM footprint, full album hydration, on-demand Following Feed, 6 UI languages + Arabic RTL shaping, YouTube playlist import, local history & library cache, `mmap` system fonts, GitHub Build Attestations, automated VirusTotal & CodeQL/RustSec/Gitleaks CI.
- [x] **v1.9 (`v1.9.0-rc.2`):** Multi-shelf SoundCloud Web Discover & Made For You mixes, Dual-Auth Web Boost & modern Web JWT support, Global List / Grid / Wave layouts with lazy SoundCloud waveforms, Artist Profile Reposts tab, local track bookmarks & right-drag A–B loop, remove-from-any-list, synced live Like counters, Liked Tracks Infinite Scroll, Go+ auto-skip with loop protection, Miniplayer smart work-area positioning & full window restore, Windows Taskbar Thumbnail media buttons (`ITaskbarList3`), reliable System Tray restore, virtualized list/grid rendering, and zero browser cookie scanning.
- [x] **v1.9 (`v1.9.0-rc.3`) — Liquid Glass Overhaul:** Real OpenGL Liquid Glass GLSL shader on floating chrome with automatic 2D fallback, Apple Music `32×32` Living Light in Now Playing (`4 KB` VRAM), Giant Word-by-Word Karaoke Synced Lyrics across 4 public sources (`12s` bounded lookup timeout + instant cancellation + per-track sync offset), 9 built-in themes (Apple Pearl Light, Apple Music Velvet, Deezer Dark), spring-physics Sidebar/overlays & shared-element Player Bar cover zoom, Standard Material 2D cards, lower Tray & minimized background playback memory (`#48`), safer OpenGL context restore guards, and zero-RAM in-app What's New & Old-vs-New Version Comparison.
- [ ] **Next:** Remappable global hotkeys, drag-and-drop playlist ordering & pinned playlists, local audio files + mixset cue points, and Homebrew Cask / AUR distribution.

---

## Under the Hood

For systems engineers and contributors curious about the internals:

- **UI & Event Loop:** Written in Rust using `winit`, `glutin`, and `egui_glow` directly (custom runner in `desktop/src/platform/runner.rs`, never using `ControlFlow::Poll`). Picks a minimal OpenGL framebuffer (`num_samples=0, depth=0, stencil=0`).
- **Audio Pipeline:** `rodio`, `cpal`, `symphonia`, `ogg`, `opus-decoder`, a 10-band RBJ biquad equalizer with Auto-Headroom, WSOLA pitch/speed DSP, and `panic = "unwind"` (`catch_unwind`) decoder fault isolation.
- **Networking & TLS:** `reqwest` + `rustls` (no OpenSSL / `native-tls` C dependency). Pure-Rust AES-128-CBC HLS decryption (`api/hls_crypto.rs`).
- **Memory Management:** System fonts loaded via read-only OS memory maps (`platform/font_mmap.rs`); heavy CJK/symbol atlases, GPU textures, and inactive tab buffers are evicted on tray/minimize. Background playback runs on a sleeping `bg-playback` thread (`audio/headless.rs`).
- **Credential Encryption:** Windows DPAPI (`CryptProtectData`), Linux Secret Service (`org.motlysuana.MotlySCL`) with `ChaCha20-Poly1305` (`local:v1:` + `0600` `secrets.key`) fallback, and `ChaCha20-Poly1305` on macOS.
- **Config Locations:**
  - **Windows:** `%APPDATA%\MotlySCL\MotlySCL\config\config.json`
  - **Linux:** `~/.config/MotlySCL/config.json` *(defaults to XWayland for resizing; set `MOTLY_FORCE_WAYLAND=1` for native Wayland)*
  - **macOS:** `~/Library/Application Support/org.motlysuana.MotlySCL/config.json`
  - **Portable mode:** Create an empty `config.json` next to the binary.

### Building from Source

Uses a committed `desktop/Cargo.lock` with `--locked` builds:

**Windows (MSVC):**
```powershell
cd desktop
cargo test --locked
cargo build --release --locked
```

**Linux:**
```bash
sudo apt-get install -y pkg-config libasound2-dev libdbus-1-dev
cd desktop
cargo test --locked
cargo build --release --locked
```

**Cross-compile Windows `.exe` from Linux:**
```bash
sudo apt-get install -y mingw-w64
rustup target add x86_64-pc-windows-gnu
cd desktop
cargo build --release --locked --target x86_64-pc-windows-gnu
```

**macOS (Universal `.app` / `.dmg`):**
```bash
# Requires Rust toolchain + Xcode Command Line Tools
./scripts/build-macos.sh --universal --dmg
```

---

## Contributors

- **[Motlysuana (`@motly-suana`)](https://github.com/motly-suana)** — Creator & Maintainer
- **[minh.sys (`@bnhminh1010`)](https://github.com/bnhminh1010)** — Linux AppImage port, MPRIS D-Bus, tray, Secret Service, custom EQ presets & stability fixes ([#1](https://github.com/motly-suana/MotlySCL/pull/1))
- **[Bui Huy Hoang (`@dusk2608-cyber`)](https://github.com/dusk2608-cyber)** — Discover & Radio, 6 themes, Speed/Pitch DSP, LRCLib lyrics, Floating Miniplayer & Playlist Importer ([#2](https://github.com/motly-suana/MotlySCL/pull/2))
- **[`@JVNECZKO`](https://github.com/JVNECZKO)** — macOS Universal `.app` port, menu bar tray, media keys, background playback & local keystore ([#5](https://github.com/motly-suana/MotlySCL/pull/5), [#7](https://github.com/motly-suana/MotlySCL/pull/7))
- **[`@ra1n08`](https://github.com/ra1n08)** — Fedora PipeWire audio routing, Chrome audio recovery & single-instance bug reports ([#4](https://github.com/motly-suana/MotlySCL/issues/4))
- **[Taha Chelly (`@taha3313`)](https://github.com/taha3313)** — Arabic text shaping, RTL/bidi layout & bundled `Noto Sans Arabic` subset ([#10](https://github.com/motly-suana/MotlySCL/pull/10))

---

## License & Attributions

Released under **[GPL-3.0](LICENSE)**. Core SoundCloud API foundations adapted from [`LazerProOk1/soundcloud_mod`](https://github.com/LazerProOk1/soundcloud_mod). Full third-party notices live in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md). Users are responsible for complying with SoundCloud's Terms of Use.

---

## Star History

<a href="https://www.star-history.com/?repos=motly-suana%2Fmotlyscl&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
 </picture>
</a>
