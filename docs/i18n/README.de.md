<div align="center">

<img src="../../desktop/assets/icon.png" alt="MotlySCL" width="84" height="84" />

# MotlySCL

**SoundCloud auf deinem Desktop — ganz ohne Browser-Tab.**

<sub>Inoffizieller Open-Source-SoundCloud-Client für Windows, Linux und macOS (GPL-3.0). Nicht mit SoundCloud verbunden oder von SoundCloud unterstützt.</sub>

[English](../../README.md) · [Tiếng Việt](../../README.vi.md) · **Deutsch** · [Русский](README.ru.md) · [Español](README.es.md) · [简体中文](README.zh-CN.md)

[Website](https://motlysuana.org) · [Downloads](https://github.com/motly-suana/MotlySCL/releases/latest) · [Changelog](../../CHANGELOG.md) · [Benchmarks](../BENCHMARKS.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md) · [Datenschutz](../../PRIVACY.md) · [Sicherheit](../../SECURITY.md) · [Auth-Gateway-Quellcode](https://github.com/motly-suana/motly-auth-api)

<p>
  <a href="https://motlysuana.org"><img src="https://img.shields.io/badge/Website-motlysuana.org-FF5C1A?style=for-the-badge&labelColor=1F2430&logo=googlechrome&logoColor=white" alt="Website" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="https://img.shields.io/github/v/release/motly-suana/MotlySCL?style=for-the-badge&label=Release&labelColor=1F2430&color=FF5C1A&logo=github&logoColor=white" alt="Aktuelle Version" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases"><img src="https://img.shields.io/github/downloads/motly-suana/MotlySCL/total?style=for-the-badge&label=Downloads&labelColor=1F2430&color=10B981&logo=github&logoColor=white" alt="Downloads gesamt" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="../badges/platforms.svg" alt="Windows, macOS, Linux" height="28" /></a>
</p>

<p>
  <a href="../../PRIVACY.md"><img src="https://img.shields.io/badge/Privacy-Zero%20Telemetry-16A34A?style=for-the-badge&labelColor=1F2430&logo=adguard&logoColor=white" alt="Keine Telemetrie" /></a>
  <a href="../../SECURITY.md"><img src="https://img.shields.io/badge/Integrity-SHA--256%20%2B%20SLSA%20Attestations-6366F1?style=for-the-badge&labelColor=1F2430&logo=letsencrypt&logoColor=white" alt="SHA-256 und Build Attestations" /></a>
  <a href="../../CODE_SIGNING_POLICY.md"><img src="https://img.shields.io/badge/Code%20Signing-SignPath%20Foundation%20(Pending)-0284C7?style=for-the-badge&labelColor=1F2430&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0id2hpdGUiPjxwYXRoIGQ9Ik0xMiAxTDMgNXY2YzAgNS41NSAzLjg0IDEwLjc0IDkgMTIgNS4xNi0xLjI2IDktNi40NSA5LTEyVjVsLTktNHptLTIgMTZsLTQtNCAxLjQxLTEuNDFMMTAgMTQuMTdsNi41OS02LjU5TDE4IDlsLTggOHoiLz48L3N2Zz4%3D" alt="SignPath Foundation Code Signing (Pending)" /></a>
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
  <img src="../showcase-hero.png" alt="MotlySCL Desktop-Oberfläche" width="100%" />
</p>

MotlySCL ist ein eigenständiger SoundCloud-Desktop-Player ohne Electron, Chromium oder WebView. Die Anwendung ist nur ~10 MiB groß, reduziert sich im System-Tray bei laufender Wiedergabe auf wenige Megabyte bei 0% CPU und lässt dich öffentliche Tracks sofort ohne Anmeldung suchen und abspielen.

---

## Download (`v1.8.3`)

| Plattform | Direkt-Download | Größe | Hinweise |
| :--- | :--- | :--- | :--- |
| **Windows (x64)** | [`MotlySCL-Setup-x64.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-Setup-x64.exe) · [`motly-scl.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/motly-scl.exe) | `5.36 MiB` · `11.10 MiB` | Benutzer-Installer (ohne Admin/UAC) oder eigenständige Portable-Datei |
| **macOS (11+ Universal)** | [`MotlySCL-macos.dmg`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.dmg) · [`.zip`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.zip) | `11.73 MiB` · `10.91 MiB` | Apple Silicon (`arm64`) + Intel (`x86_64`) |
| **Linux (`x86_64`)** | [`AppImage`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.AppImage) · [`.deb`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.deb) · [`.rpm`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.rpm) | `9.22 MiB` · `5.22 MiB` · `5.30 MiB` | Portables AppImage, Debian/Ubuntu `.deb`, Fedora/RHEL/openSUSE `.rpm` (`GLIBC >= 2.30`) |

Alle Release-Dateien erscheinen mit [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/SHA256SUMS.txt) unter [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases/latest). Siehe **[Code signing policy](#code-signing-policy)** ([`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md)) für Build-Integrität und Windows-Signaturdetails.

<details>
<summary>CLI-Installation bevorzugen? (lädt von GitHub Releases und prüft SHA256SUMS.txt)</summary>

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

## Speicherverbrauch & Footprint

<p align="center">
  <img src="../ram-comparison.png" alt="MotlySCL verbraucht 73× weniger RAM als ein Browser-Tab — 3.9 MB im Tray / 34.9 MB geöffnet vs. 246+ MB WebView2 und 286 MB Browser-Tab" width="100%" />
</p>

| Kennzahl | **MotlySCL (`v1.8.3`)** | WebView2-SoundCloud-Client | SoundCloud Web (Browser-Tab) |
| :--- | :--- | :--- | :--- |
| **Wiedergabe (Im System-Tray minimiert) — Private Working Set** | **3.9 MB** (`0%` CPU) | **246+ MB** *(nur WebView2-Prozesse)* | **286 MB** |
| **Wiedergabe (Fenster geöffnet) — Private Working Set** | **34.9 MB** (`0%` CPU · unter `50 MB`) | **246+ MB** *(nur WebView2-Prozesse)* | **286 MB** |
| **Download- / Paketgröße** | **5.36 MiB** (Installer) · **11.10 MiB** (`.exe`) · **5.22 MiB** (`.deb`) · **5.30 MiB** (`.rpm`) · **9.22 MiB** (AppImage) · **11.73 MiB** (`.dmg`) | **~43 MB** portabel · **~220 MB** Installer | Vollständiger Browser |
| **Eingebettete Browser-Engine** | **Nein** | Ja (WebView2 / Chromium) | Ja |

| Zustand | Windows 11 Task-Manager (`v1.8.2` · Arbeitsspeicher / Private Working Set) |
| :--- | :--- |
| **Wiedergabe (Im System-Tray minimiert)** (`3.9 MB` · `0%` CPU) | <img src="../ram-tray.png" alt="MotlySCL Task Manager RAM bei Wiedergabe im System-Tray: 3.9 MB, 0% CPU" width="713" /> |
| **Wiedergabe (Fenster geöffnet)** (`34.9 MB` · `0%` CPU) | <img src="../ram-playing.png" alt="MotlySCL Task Manager RAM bei Wiedergabe mit geöffnetem Fenster: 34.9 MB, 0% CPU" width="723" /> |

> **Hinweis zur Messung:** Die Werte stammen aus dem Windows 11 Task-Manager (*Arbeitsspeicher* = **Private Working Set**). Vollständige Methodik, die Unterscheidung zwischen Private Working Set und Private Commit sowie das reproduzierbare Vergleichsskript stehen in [`docs/BENCHMARKS.md`](../BENCHMARKS.md) und [`scripts/bench-memory.ps1`](../../scripts/bench-memory.ps1).

---

## Funktionen

- **Streaming & Wiedergabe:** Spielt MP3, Ogg Opus, AAC und HLS direkt von SoundCloud-Servern. Unterstützt DRM-freies Go+ HQ (`256kbps` / `160kbps`) mit Go+-Konto. Tracks mit SoundClouds Browser-DRM (Widevine/PlayReady) spielen sauber die offizielle 30-Sekunden-Vorschau mit `PREVIEW 30S`-Hinweis ab.
- **Audio-Steuerung:** 10-Band-Equalizer mit eigenen Presets, Geschwindigkeit (`0.5x–2.0x`) und Tonhöhe (`-12` bis `+12` Halbtöne), Crossfade & AutoMix, Lautstärke-Normalisierung, A–B-Loop, Sleep-Timer, Ausgabegeräte-Auswahl und konfigurierbarer lokaler Audio-Cache (`50 MB–5 GB`).
- **Entdecken, Bibliothek & Songtexte:** Suche nach Tracks und Künstlern, Künstlerprofile, **Following-Feed** (neue Uploads & Reposts), Discover-Charts und Radio für ähnliche Tracks, SoundCloud-Links direkt einfügen (`Ctrl+V`), synchronisierte Songtexte über `LRCLib`, lokaler Verlauf der letzten 50 Tracks (auch ohne Anmeldung), optionales **Wiedergabeposition merken** in **Einstellungen → Leistung** sowie Import öffentlicher Playlists von YouTube, YouTube Music, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso oder CSV.
- **WLAN-Lautsprecher & Discord:** Direktes Streaming an lokale Google-Cast- oder DLNA/UPnP-Lautsprecher im LAN sowie optionale Discord-Rich-Presence-Anzeige.
- **Themes, Sprachen & Leistungssteuerung:** 6 Themes (Liquid Glass, OLED Pitch Black, Midnight Navy, Nord Arctic, Rosé Pine, Flat Minimal), 6 Sprachen (English, Tiếng Việt, Deutsch, Русский, Español, 简体中文) mit arabischem RTL- und CJK-Support, schwebender Miniplayer (`Ctrl+M`, inklusive kompaktem Shade-Modus), lokaler **Motly Wrapped** PNG-Export und **Ultra-Lite-Modus** mit 16 Einzelschaltern unter **Einstellungen → Leistung**.
- **Desktop-Integration:** System-Tray / macOS-Menüleiste mit Hintergrundwiedergabe, Hardware-Medientasten (Windows SMTC, Linux MPRIS, macOS Now Playing), Single-Instance-Fokus und optionaler einmaliger Update-Prüfung (nur `HEAD`-Anfrage, niemals automatische Downloads).

---

## Screenshots

<p align="center">
  <img src="../showcase-features.png" alt="MotlySCL Ansichten: Bibliothek, Entdecken, Playlist-Import, Songtexte, Künstlerprofil, Equalizer" width="100%" />
</p>

<details>
<summary>Screenshots in voller Auflösung (10 Ansichten)</summary>

- **Gefällt mir & Wellenform-Fortschrittsleiste:** [docs/preview-library.png](../preview-library.png)
- **Discover-Charts & Empfohlene Playlists:** [docs/preview-discover.png](../preview-discover.png)
- **Playlists & Playlist-Importer:** [docs/preview-import.png](../preview-import.png)
- **Aktuelle Wiedergabe & Warteschlange:** [docs/preview-nowplaying.png](../preview-nowplaying.png)
- **Synchronisierte Songtexte (`LRCLib`):** [docs/preview-lyrics.png](../preview-lyrics.png)
- **Audio-Schnellsteuerung:** [docs/preview-overlays.png](../preview-overlays.png)
- **Warteschlange & Zuletzt gehört:** [docs/preview-queue.png](../preview-queue.png)
- **Künstlerprofil:** [docs/preview-profile.png](../preview-profile.png)
- **10-Band-Equalizer:** [docs/preview-equalizer.png](../preview-equalizer.png)
- **Leistung & Ultra-Lite-Schalter:** [docs/preview-performance.png](../preview-performance.png)

</details>

---

## Anmeldung & Datenschutz

Öffentliche Tracks kannst du sofort ohne Konto suchen und hören. Für Likes, Playlists und den Following-Feed wählst du in **Einstellungen → Konto** das gewünschte Vertrauensmodell:

### Option A — Direktmodus (ohne Gateway-Server)
Verbindet sich **ausschließlich** direkt mit SoundCloud — `motlysuana.org` wird niemals kontaktiert und Browser-Cookie-Dateien werden niemals gelesen:
- **Manueller Token (`F12`):** Füge deinen `oauth_token` (oder Cookie-Header / cURL) von [soundcloud.com](https://soundcloud.com) ein.

### Option B — 1-Klick-Browser-Anmeldung (`motlysuana.org` oder selbst gehostet)
Da SoundClouds OAuth-2.1-PKCE-Flow ein serverseitiges `client_secret` benötigt, nutzt die 1-Klick-Anmeldung das offene Go-Gateway [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) (GPL-3.0):
1. **Dein Passwort bleibt bei SoundCloud:** Dein Browser öffnet direkt die offizielle SoundCloud-Anmelde- und Freigabeseite.
2. **Verschlüsselte Sitzung:** Nach deinem Klick auf **Allow** tauscht `motlysuana.org` den OAuth-Code aus und speichert die Sitzung AES-256-GCM-verschlüsselt hinter einer zufälligen `session_id`.
3. **Kein Audio-Proxy:** Stream-Anfragen antworten mit HTTP `302` direkt auf SoundClouds CDN.
4. **Sofortige Löschung & keine Drittanbieter-Fallbacks:** Ein Klick auf **Abmelden** löscht die Server-Sitzung sofort. MotlySCL enthält **keine versteckten Drittanbieter-Fallback-Server** — es spricht ausschließlich mit `https://motlysuana.org` oder deiner eigenen selbst gehosteten HTTPS-Instanz (`"custom_oauth_api_host": "https://your-gateway.example"` in `config.json` oder `MOTLY_AUTH_API_HOST`).

### Datenschutz-Garantien
Vollständige Richtlinien: [Datenschutz](../../PRIVACY.md) · [Nutzungsbedingungen](../../TERMS.md) · [Sicherheit](../../SECURITY.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md)

- **Keine Telemetrie oder Analyse:** Kein Tracking, keine Absturzberichte an Server, keine stillen Auto-Downloader.
- **Verschlüsselte lokale Zugangsdaten:** Gespeicherte Tokens landen niemals im Klartext in `config.json`.
- **Isolierte Zusatzfunktionen:** Songtexte (`lrclib.net`), Playlist-Import (strikt erlaubte öffentliche Musik-Domains), Discord Rich Presence (lokales IPC) und LAN-Cast/DLNA erhalten niemals deine SoundCloud-Zugangsdaten.
- **Verifizierbare Builds & automatische Audits:** GitHub Build Provenance Attestations (`gh attestation verify`), automatische VirusTotal-Scans pro Release sowie CodeQL (`rust` + `actions`), RustSec, Gitleaks und Dependabot.

---

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> **Status:** Antrag bei SignPath Foundation eingereicht / ausstehend. Windows-Builds bis `v1.8.3` werden über [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) (`motly-scl --verify-sha256`) verifiziert; nach Freigabe werden offizielle Windows-CI-Releases (`MotlySCL-Setup-x64.exe` & `motly-scl.exe`) über SignPath.io mit einem Zertifikat der **SignPath Foundation** signiert.

- **Vollständige Richtlinie:** [`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md) · [`motlysuana.org/code-signing`](https://motlysuana.org/code-signing)
- **Teamrollen (Einzelprojekt, MFA auf GitHub & SignPath aktiv):** Committers / Authors, Reviewers und Approvers — Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
- **Datenschutz:** Keine Telemetrie oder Analysen; Netzwerkverbindungen erfolgen nur für SoundCloud-Wiedergabe oder ausdrücklich angeforderte Funktionen — siehe [`PRIVACY.md`](../../PRIVACY.md) und [`SECURITY.md`](../../SECURITY.md).

---

## Tastenkürzel

| Tastenkürzel | Aktion |
| :--- | :--- |
| `Space` | Wiedergabe / Pause |
| `Links` / `Rechts` oder `J` / `L` | Spulen `-5s` / `+5s` |
| `Ctrl + Rechts` / `Ctrl + Links` | Nächster / Vorheriger Track |
| `M` | Stummschalten |
| `Scrollen auf Lautstärke` | Lautstärke `±5%` |
| `Ctrl + V` | SoundCloud-URL öffnen |
| `Rechtsklick auf Track` | Als Nächstes, Hoch/Runter, Link kopieren, Künstler, Gefällt mir |
| `Ctrl + M` *(macOS: `⇧⌘M`)* | Schwebenden Miniplayer umschalten |
| `Ctrl + F` | Suche fokussieren |
| `Ctrl + +` / `-` / `0` | UI-Zoom |
| `?` oder `Ctrl + /` | Tastenkürzel-Übersicht |
| `Esc` | Overlay / Aktuelle Wiedergabe / Miniplayer schließen |
| Medientasten | Play, Pause, Weiter, Zurück, Spulen (auch im Tray) |

*(Auf macOS ersetzt `⌘` die Taste `Ctrl`.)*

---

## Roadmap

- [x] **v1.7:** Windows DPAPI & Linux Secret Service, Linux AppImage (`MPRIS`, Tray), Discover-Charts, Radio, synchronisierte Songtexte, Playlist-Importer, 6 Themes, Miniplayer, Update-Prüfung.
- [x] **v1.8:** macOS Universal `.dmg`/`.zip` (Apple Silicon + Intel), Discord Rich Presence, Google Cast & DLNA, 16 Leistungsschalter (inkl. Positions-Merken), lokaler Wrapped-PNG-Export, Windows-Installer/Scoop/Winget & Linux `.deb`/`.rpm`, Post-Startup-RAM-Trim & vollständige Album-Ladung, Following-Feed, 6 Sprachen + Arabisch RTL, YouTube-Playlist-Import, lokaler Verlauf & Bibliothekscache, `mmap`-Systemschriften.
- [ ] **Als Nächstes:** Windows-Per-User-Installer + Winget/Scoop, Linux-`.deb`/`.rpm`-Pakete, optionaler In-App-Updater mit `SHA256SUMS.txt`-Prüfung, anpassbare globale Hotkeys, Drag-and-Drop-Playlists & angeheftete Playlists sowie teilbare Hör-Rückblicke / Visualizer.

---

## Unter der Haube (Under the Hood)

Für Systementwickler und Mitwirkende:

- **UI & Event-Loop:** Geschrieben in Rust direkt auf `winit`, `glutin` und `egui_glow` (eigener Runner in `desktop/src/platform/runner.rs`, niemals `ControlFlow::Poll`) mit minimalem OpenGL-Framebuffer (`num_samples=0, depth=0, stencil=0`).
- **Audio-Pipeline:** `rodio`, `cpal`, `symphonia`, `ogg`, `opus-decoder`, 10-Band-RBJ-Biquad-EQ mit Auto-Headroom, WSOLA-Tempo-/Pitch-DSP und `panic = "unwind"` (`catch_unwind`) zur Decoder-Fehlerisolation.
- **Netzwerk & TLS:** `reqwest` + `rustls` (kein OpenSSL / `native-tls`). Reine Rust-AES-128-CBC-HLS-Entschlüsselung (`api/hls_crypto.rs`).
- **Speicherverwaltung:** Systemschriften über schreibgeschützte OS-Memory-Maps (`platform/font_mmap.rs`); schwere CJK-/Symbol-Atlanten, GPU-Texturen und inaktive Tab-Puffer werden beim Minimieren freigegeben. Die Hintergrundwiedergabe läuft im schlafenden `bg-playback`-Thread (`audio/headless.rs`).
- **Zugangsdaten-Verschlüsselung:** Windows DPAPI (`CryptProtectData`), Linux Secret Service (`org.motlysuana.MotlySCL`) mit `ChaCha20-Poly1305`-Fallback (`local:v1:` + `0600` `secrets.key`) und `ChaCha20-Poly1305` auf macOS.
- **Konfigurationspfade:**
  - **Windows:** `%APPDATA%\MotlySCL\MotlySCL\config\config.json`
  - **Linux:** `~/.config/MotlySCL/config.json` *(nutzt unter Wayland standardmäßig XWayland für sauberes Resizing; `MOTLY_FORCE_WAYLAND=1` erzwingt natives Wayland)*
  - **macOS:** `~/Library/Application Support/org.motlysuana.MotlySCL/config.json`
  - **Portable-Modus:** Leere `config.json` neben der ausführbaren Datei anlegen.

### Aus dem Quellcode bauen

Nutzt eine eingecheckte `desktop/Cargo.lock` mit `--locked`-Builds:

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

**Windows `.exe` unter Linux cross-kompilieren:**
```bash
sudo apt-get install -y mingw-w64
rustup target add x86_64-pc-windows-gnu
cd desktop
cargo build --release --locked --target x86_64-pc-windows-gnu
```

**macOS (Universal `.app` / `.dmg`):**
```bash
# Benötigt Rust-Toolchain + Xcode Command Line Tools
./scripts/build-macos.sh --universal --dmg
```

---

## Mitwirkende

- **[Motlysuana (`@motly-suana`)](https://github.com/motly-suana)** — Gründer & Maintainer
- **[minh.sys (`@bnhminh1010`)](https://github.com/bnhminh1010)** — Linux AppImage, MPRIS D-Bus, Tray, Secret Service, eigene EQ-Presets & Stabilitätsfixes ([#1](https://github.com/motly-suana/MotlySCL/pull/1))
- **[Bui Huy Hoang (`@dusk2608-cyber`)](https://github.com/dusk2608-cyber)** — Discover & Radio, 6 Themes, Speed/Pitch DSP, LRCLib-Songtexte, Miniplayer & Playlist-Importer ([#2](https://github.com/motly-suana/MotlySCL/pull/2))
- **[`@JVNECZKO`](https://github.com/JVNECZKO)** — macOS Universal `.app`, Menüleisten-Tray, Medientasten, Hintergrundwiedergabe & lokaler Keystore ([#5](https://github.com/motly-suana/MotlySCL/pull/5), [#7](https://github.com/motly-suana/MotlySCL/pull/7))
- **[`@ra1n08`](https://github.com/ra1n08)** — Fedora PipeWire-Audio, Chrome-Audio-Wiederherstellung & Single-Instance-Fehlerberichte ([#4](https://github.com/motly-suana/MotlySCL/issues/4))
- **[Taha Chelly (`@taha3313`)](https://github.com/taha3313)** — Arabisches Text-Shaping, RTL/Bidi-Layout & `Noto Sans Arabic`-Subset ([#10](https://github.com/motly-suana/MotlySCL/pull/10))

---

## Lizenz & Danksagung

Veröffentlicht unter **[GPL-3.0](../../LICENSE)**. SoundCloud-API-Grundlagen adaptiert von [`LazerProOk1/soundcloud_mod`](https://github.com/LazerProOk1/soundcloud_mod). Alle Drittanbieter-Hinweise stehen in [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md). Nutzer sind selbst für die Einhaltung der SoundCloud-Nutzungsbedingungen verantwortlich.

---

## Star History

<a href="https://www.star-history.com/?repos=motly-suana%2Fmotlyscl&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
 </picture>
</a>
