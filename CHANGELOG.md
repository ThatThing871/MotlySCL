# Changelog

All notable changes to **MotlySCL** are summarized below. Detailed bilingual release notes, download tables, and SHA-256 checksums live in [`docs/releases/`](docs/releases/) and [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases).

## [Unreleased]

## [v1.9.0-rc.3] — 2026-12-18

Full bilingual notes & checksums: [`docs/releases/v1.9.0-rc.3.md`](docs/releases/v1.9.0-rc.3.md) · [GitHub Release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.9.0-rc.3)

- **Apple Music & PureTune Liquid Glass Overhaul (PR `#47`):**
  - Added a real OpenGL **Liquid Glass GLSL refraction shader** (`desktop/src/ui/glass_gl.rs`) with Dual Kawase blur (`<= 960x540` bounded FBOs), lens-dome UV refraction, and Fresnel rim highlights exclusively on floating chrome (Player Capsule, Floating Sidebar, Queue Drawer, Popovers, Miniplayer), with automatic 2D fallback on older drivers and an instant toggle in **Settings → Appearance / Performance**.
  - Added **Apple Music Living Light** (`desktop/src/ui/ambient_gl.rs`) — a vivid `32x32` cover-fluid ambient shader active strictly inside Now Playing (Cover Focus, Lyrics, Queue) using only `4 KB` VRAM and zero extra FBOs.
  - Added 3 new theme presets (**9 built-in themes** total): **Apple Pearl Light**, **Apple Music Velvet**, and **Deezer Dark**, plus a full-bleed Discover shelf layout and macOS System Settings-inspired configuration UI with clear RAM-impact notes.
  - Added critically-damped **spring physics** (`desktop/src/ui/spring.rs`) across Sidebar collapse, shared-element Now Playing cover zoom docking directly into the Player Bar's `44x44` mini-avatar, segmented tabs, and floating overlays.
- **Giant Synced & Karaoke Lyrics across 4 Zero-Auth Sources (PR `#47`, pre-release hardening):**
  - Redesigned Now Playing with **Cover Focus** and **Giant Apple Music-style Synced & Word-by-Word Karaoke Lyrics** (`desktop/src/ui/lyrics_view.rs`), smooth 60fps pacing, pure CPU distance opacity falloff (zero per-line GPU blur), and per-track manual sync offset (`lyrics_offsets`).
  - Expanded lyrics resolution (`desktop/src/api/lyrics.rs`) to 4 public zero-auth sources: **LRCLib** (`lrclib.net`), **NetEase Cloud Music** (`music.163.com`), **Lyrist** (`lyrist.vercel.app`), and **Lyrics.ovh** (`api.lyrics.ovh`).
  - Added a `12s` aggregate lookup timeout (`TOTAL_LYRICS_TIMEOUT`), `AbortHandle` cancellation on track changes, tray/minimize hiding, queue resets, or toggle-off, and deferred loading until the Lyrics view is visibly open.
- **In-App What's New, Changelog & Old-vs-New Version Comparison (PR `#47`):**
  - Added a zero-RAM compile-time static **What's New / Changelog** modal (`desktop/src/ui/changelog_modal.rs`) that automatically summarizes new features once after upgrading (with a **"Don't show automatically after updates"** checkbox and toggle in **Settings → About**), displays full release history, and lets users compare any older version against any newer version side by side.
- **GPU/VRAM, Tray & Background Playback Efficiency (PR `#47`, PR `#48`, pre-release hardening):**
  - Lowered System Tray and minimized Taskbar background playback RAM (`#48`) by cleanly releasing OpenGL surfaces/FBOs, idle UI caches, and CJK/heavy font atlases on sleep and coalescing background track-switch wakeups without triggering redundant repaints.
  - Added checked OpenGL `ensure_current()` return values with a 50ms retry path on transient context loss and panic-safe RAII `RepaintSuppressGuard` in `desktop/src/platform/runner.rs`.
  - Kept Wave & content cards on crisp **Standard Material 2D** (-33%–50% GPU load) and released OpenGL FBOs/textures/shaders/VAO on Tray hide, minimize, Now Playing cover mode, and shader toggle-off.
  - Updated `.github/workflows/signpath-test.yml` to accept prerelease SemVer strings in `desktop/Cargo.toml`.
- **Documentation & Showcase (`276f7d2`):**
  - Refreshed bilingual README hero showcase, Bento feature grid, and 12 Liquid Glass screenshots, and corrected the Lyrist endpoint path pattern in `SECURITY.md`.

## [v1.9.0-rc.2] — 2026-12-16

Full bilingual notes & checksums: [`docs/releases/v1.9.0-rc.2.md`](docs/releases/v1.9.0-rc.2.md) · [GitHub Release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.9.0-rc.2)

- **Better Liked Tracks & Seamless Go+ Playback (`#38`, PR `#41`):**
  - Added automatic **Infinite Scroll** for Liked Tracks across all three layouts (**List**, **Grid**, and **Wave**), prefetching the next page ~360px before the bottom with single-flight request deduplication while keeping the fallback **Load More Likes** button.
  - Added automatic **Go+ / unplayable track skipping** during Shuffle and Auto-advance (both open-window and headless/tray playback), bounded by a per-queue skip counter (`audio/skip.rs`) so queues consisting solely of unplayable tracks stop cleanly instead of looping infinitely.
- **Miniplayer Positioning & Main-Window Geometry Restore (`#39`, PR `#41`):**
  - Saves full main-window position, size, and `Maximized` state before entering Miniplayer and restores them accurately across Windows, Linux, and macOS on exit (plus persisted window size across restarts).
  - First-time Miniplayer activation snaps neatly to the bottom-right of the monitor's usable work area with a 20px margin clear of the Taskbar/Dock, while remembering any custom drag position chosen by the user.
- **Windows Taskbar Thumbnail Media Buttons & SMTC Hardening (`#40`, PR `#42`):**
  - Added native **Previous / Play-Pause / Next** media buttons directly inside the Windows Taskbar hover preview (`ITaskbarList3::ThumbBarAddButtons` / `ThumbBarUpdateButtons`, `THBN_CLICKED` & `TaskbarButtonCreated` handling) with live Play ↔ Pause icon updates.
  - Hardened Windows SMTC media-key initialization and seeded startup metadata cleanly for responsive hardware/taskbar media controls.
- **System Tray Window Restore Reliability (PR `#43`):**
  - Fixed an issue where hiding MotlySCL to the System Tray could prevent restoring the main window UI reliably: eliminated post-restore double-click bounce, used native Win32 hide/show without clobbering frameless window styles, prevented stale hide flags from hiding freshly restored windows, and guarded repaint wakeups with a bounded 120ms expiry.

## [v1.9.0-rc.1] — 2026-12-15 *(Pre-release)*

Full bilingual notes & checksums: [`docs/releases/v1.9.0-rc.1.md`](docs/releases/v1.9.0-rc.1.md) · [GitHub Pre-release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.9.0-rc.1)

- **Personalized Discover, Made For You & Dual-Auth Web Boost:**
  - Multi-shelf SoundCloud Web Discover experience (`Mixed for You` / `Made For You` personalized mixes, curated shelves, Charts, and full stub playlist hydration).
  - Direct `oauth_token` now supports both modern SoundCloud Web JWTs (`eyJ...`) and legacy tokens, with defensive null-safe JSON parsing.
  - Optional **Dual-Auth Web Boost** lets 1-click Browser OAuth users (`motlysuana.org`) pair a secondary read-only SoundCloud Web token for personalized Discover mixes & cross-device play history while keeping Official OAuth for reliable Likes and playback.
- **Wave Stream Layout, Borderless Grid & Artist Reposts:**
  - Global **List / Grid / Wave** layout switcher with borderless square cover Grid cards, buffered viewport artwork eviction, and lazy-loaded real SoundCloud audio waveforms (`https://wave.sndcdn.com/*.json`, bounded 32-entry LRU ≈ ~3 KB RAM).
  - Lazy-loaded, bounded (200-track cap) **Reposts** tab on Artist Profiles.
- **Track Bookmarks, Right-Drag A-B Loop & Library Controls:**
  - Local track timestamp bookmarks popover (`bookmarks.json`) with seekbar markers, plus right-click drag range selection on the seekbar with jitter guard and 1-click A-B loop toggle.
  - Option to **remove any song from any list** (Search, Queue, Recently Played, Popular, Playlists), with session-persistent removal guards so remote history syncs do not re-add removed items.
  - Accurate live Like counters (`favoritings_count` + `likes_count`), instant hover counts, and confirmed-only Likes/Profile synchronization via a zero-RAM read-time UI overlay.
  - Play history synchronization across devices and SoundCloud Playback reporting.
- **Performance, Memory & Audio Engine Overhaul:**
  - Virtualized `ScrollArea::show_rows` rendering across Likes, Grid, Queue, and Recently Played; zero-allocation ASCII Likes filtering; unified neutral `reqwest::Client` and shared `rustls::ClientConfig` across API, media, artwork, and waveforms.
  - Eliminated idle artwork, pitch DSP, and font thrashing; bounded HLS playlist (`4 MiB`), segment (`16 MiB`), and Range probe (`512 B`) reads; prevented duplicate Linux Noto Sans font loads; trimmed unused `vorbis`/`symphonia-ogg` decoders (Opus handled by `opus-decoder` + `ogg`); non-blocking writes for rebuildable caches while preserving durable `sync_all()` for user config, keystore, and bookmarks.
- **Security, Licensing & Supply-Chain Hardening:**
  - Removed the legacy Firefox `cookies.sqlite` browser scanner completely (zero browser profile or cookie DB access).
  - Added full SPDX `GPL-3.0-only` headers across all Rust sources (companion `motly-auth-api` upgraded to `AGPL-3.0-only`).
  - Added GitHub Build Provenance Attestations (`actions/attest-build-provenance`), automated VirusTotal scanning, CodeQL (`rust` + `actions`), Semgrep, RustSec, Gitleaks, SonarCloud Quality Gate, `https_only` transport enforcement, `O_NOFOLLOW` crash logging, Windows DLL `LOAD_LIBRARY_SEARCH_SYSTEM32`, and hardened Cast/Audio/Network bounds across two full-codebase audits.
  - Cleaned unused Cargo dependencies (`rustls-pki-types`, `tokio/process`, `getrandom 0.2`), migrated Linux Secret Service to `keyring-core` + `zbus-secret-service-keyring-store`, unified `tray-icon 0.28`, and bumped `windows-sys 0.61`, `souvlaki 0.9.3`, and `rustls 0.23.48`.
- **Community Standards:** Added `CODE_OF_CONDUCT.md`, `.github/CODEOWNERS`, `.github/ISSUE_TEMPLATE/config.yml`, and `CHANGELOG.md`.

## [v1.8.3] — 2026-12-10

Full bilingual notes & checksums: [`docs/releases/v1.8.3.md`](docs/releases/v1.8.3.md) · [GitHub Release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.3)

- Windows per-user Inno Setup installer (`MotlySCL-Setup-x64.exe`, no Admin/UAC required) alongside portable `motly-scl.exe`.
- Native Linux `.deb` and `.rpm` packages (`GLIBC <= 2.31`) alongside `AppImage`, plus Scoop & Winget manifest templates.
- Local **Motly Wrapped** (`1080×1350` PNG recap card), Playback Progress Resume enabled by default (16 performance toggles), full album/playlist track hydration beyond SoundCloud's 5-track inline preview, lower open-window RAM spikes, zero third-party OAuth fallback hosts, and built-in `--verify-sha256` CLI verification.

## [v1.8.2] — 2026-12-08

Full bilingual notes & checksums: [`docs/releases/v1.8.2.md`](docs/releases/v1.8.2.md) · [GitHub Release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.2)

- Opt-in YouTube-style **Playback Progress & Exact Resume** (`playback_progress.json`, bounded ~4.8 KB RAM), on-demand **Following Feed** (uploads + reposts), 6 native UI languages (`EN`, `VI`, `DE`, `RU`, `ES`, `zh-CN`) with Arabic RTL text rendering, and OAuth 401 credential cleanup fixes.

## [v1.8.1] — 2026-12-07

[GitHub Release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.1)

- Major pure-Rust memory optimization (read-only OS font `mmap`, disabled `egui` default fonts, minimal OpenGL framebuffer config, CJK font deduplication), YouTube & YouTube Music public playlist importer, leaner streaming disk cache, macOS App Nap playback assertion, persistent listening history & local library cache, Linux `ChaCha20-Poly1305` fallback keystore, and audio/Cast/Discord concurrency hardening.

## [v1.8.0] — 2026-12-06

[GitHub Release](https://github.com/motly-suana/MotlySCL/releases/tag/v1.8.0)

- Prebuilt **macOS 11+ Universal** (`arm64` + `x86_64`) `.dmg` and `.zip` builds, **Discord Rich Presence** over local IPC, 14 modular performance toggles, PipeWire idle poll suppression, and expanded AppImage runtime bundling.

## [v1.7.0 – v1.7.10] — 2026-12-04 to 2026-12-06

[GitHub Releases](https://github.com/motly-suana/MotlySCL/releases)

- Windows DPAPI & Linux Secret Service credential encryption (`v1.7.0`), Linux x86_64 `AppImage` port (`v1.7.5`), AutoMix / Crossfade / Loudness Normalization / one-shot update check (`v1.7.7`), Google Cast & DLNA/UPnP LAN Wi-Fi speaker streaming, and single-instance IPC lock hardening (`v1.7.10`).

## [v1.0.0 – v1.6.0] — 2026-12-02 to 2026-12-03

[GitHub Releases](https://github.com/motly-suana/MotlySCL/releases)

- Initial pure-Rust SoundCloud desktop client (`winit` + `glutin` + `egui_glow` + `rodio` + `rustls`), Liquid Glass multi-theme UI, 10-band EQ, WSOLA tempo/pitch DSP, zero-spin native runner, 1-click browser OAuth (`motlysuana.org`), and HLS AES-128 streaming playback.
