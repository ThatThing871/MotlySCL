<div align="center">

<img src="../../desktop/assets/icon.png" alt="MotlySCL" width="84" height="84" />

# MotlySCL

**SoundCloud en tu escritorio — sin la pestaña del navegador.**

<sub>Cliente de escritorio no oficial y de código abierto para SoundCloud en Windows, Linux y macOS (GPL-3.0). No está afiliado ni respaldado por SoundCloud.</sub>

[English](../../README.md) · [Tiếng Việt](../../README.vi.md) · [Deutsch](README.de.md) · [Русский](README.ru.md) · **Español** · [简体中文](README.zh-CN.md)

[Sitio web](https://motlysuana.org) · [Descargas](https://github.com/motly-suana/MotlySCL/releases/latest) · [Changelog](../../CHANGELOG.md) · [Benchmarks](../BENCHMARKS.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md) · [Privacidad](../../PRIVACY.md) · [Seguridad](../../SECURITY.md) · [Código de Auth Gateway](https://github.com/motly-suana/motly-auth-api)

<p>
  <a href="https://motlysuana.org"><img src="https://img.shields.io/badge/Website-motlysuana.org-FF5C1A?style=for-the-badge&labelColor=1F2430&logo=googlechrome&logoColor=white" alt="Sitio web" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="https://img.shields.io/github/v/release/motly-suana/MotlySCL?style=for-the-badge&label=Release&labelColor=1F2430&color=FF5C1A&logo=github&logoColor=white" alt="Última versión" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases"><img src="https://img.shields.io/github/downloads/motly-suana/MotlySCL/total?style=for-the-badge&label=Downloads&labelColor=1F2430&color=10B981&logo=github&logoColor=white" alt="Descargas totales" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="../badges/platforms.svg" alt="Windows, macOS, Linux" height="28" /></a>
</p>

<p>
  <a href="../../PRIVACY.md"><img src="https://img.shields.io/badge/Privacy-Zero%20Telemetry-16A34A?style=for-the-badge&labelColor=1F2430&logo=adguard&logoColor=white" alt="Sin telemetría" /></a>
  <a href="../../SECURITY.md"><img src="https://img.shields.io/badge/Integrity-SHA--256%20%2B%20SLSA%20Attestations-6366F1?style=for-the-badge&labelColor=1F2430&logo=letsencrypt&logoColor=white" alt="Verificado con SHA-256 y Build Attestations" /></a>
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
  <img src="../showcase-hero.png" alt="Interfaz de escritorio de MotlySCL" width="100%" />
</p>

MotlySCL es un reproductor independiente de SoundCloud para escritorio, sin Electron, Chromium ni WebView. Pesa alrededor de ~10 MiB, se reduce a unos pocos megabytes en la bandeja del sistema con 0% de CPU mientras reproduces música, y te permite buscar y escuchar pistas públicas al instante sin iniciar sesión.

---

## Descarga (`v1.8.3`)

| Plataforma | Descarga directa | Tamaño | Notas |
| :--- | :--- | :--- | :--- |
| **Windows (x64)** | [`MotlySCL-Setup-x64.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-Setup-x64.exe) · [`motly-scl.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/motly-scl.exe) | `5.36 MiB` · `11.10 MiB` | Instalador por usuario (sin Admin/UAC) o ejecutable portátil independiente |
| **macOS (11+ Universal)** | [`MotlySCL-macos.dmg`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.dmg) · [`.zip`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.zip) | `11.73 MiB` · `10.91 MiB` | Apple Silicon (`arm64`) + Intel (`x86_64`) |
| **Linux (`x86_64`)** | [`AppImage`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.AppImage) · [`.deb`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.deb) · [`.rpm`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.rpm) | `9.22 MiB` · `5.22 MiB` · `5.30 MiB` | AppImage portátil, Debian/Ubuntu `.deb`, Fedora/RHEL/openSUSE `.rpm` (`GLIBC >= 2.30`) |

Todos los lanzamientos incluyen [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/SHA256SUMS.txt) en [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases/latest). Consulta nuestra **[Code signing policy](#code-signing-policy)** ([`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md)) para detalles de integridad y firma en Windows.

<details>
<summary>¿Prefieres instalar por CLI? (descarga desde GitHub Releases y verifica SHA256SUMS.txt)</summary>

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

## Memoria y consumo

<p align="center">
  <img src="../ram-comparison.png" alt="MotlySCL usa 73× menos RAM que una pestaña del navegador — 3.9 MB en bandeja / 34.9 MB abierta frente a 246+ MB WebView2 y 286 MB en navegador" width="100%" />
</p>

| Métrica | **MotlySCL (`v1.8.3`)** | Cliente SoundCloud WebView2 | SoundCloud Web (Pestaña navegador) |
| :--- | :--- | :--- | :--- |
| **Reproduciendo (Minimizado en bandeja) — Private Working Set** | **3.9 MB** (`0%` CPU) | **246+ MB** *(solo procesos WebView2)* | **286 MB** |
| **Reproduciendo (Ventana abierta) — Private Working Set** | **34.9 MB** (`0%` CPU · menos de `50 MB`) | **246+ MB** *(solo procesos WebView2)* | **286 MB** |
| **Tamaño de descarga / paquete** | **5.36 MiB** (Instalador) · **11.10 MiB** (`.exe`) · **5.22 MiB** (`.deb`) · **5.30 MiB** (`.rpm`) · **9.22 MiB** (AppImage) · **11.73 MiB** (`.dmg`) | **~43 MB** portátil · **~220 MB** instalador | Navegador completo |
| **Motor de navegador embebido** | **No** | Sí (WebView2 / Chromium) | Sí |

| Estado | Administrador de tareas de Windows 11 (`v1.8.2` · Memoria / Private Working Set) |
| :--- | :--- |
| **Reproduciendo (Minimizado en bandeja)** (`3.9 MB` · `0%` CPU) | <img src="../ram-tray.png" alt="Uso de RAM de MotlySCL reproduciendo minimizado en bandeja: 3.9 MB, 0% CPU" width="713" /> |
| **Reproduciendo (Ventana abierta)** (`34.9 MB` · `0%` CPU) | <img src="../ram-playing.png" alt="Uso de RAM de MotlySCL reproduciendo con ventana abierta: 34.9 MB, 0% CPU" width="723" /> |

> **Nota sobre la medición:** Las cifras provienen del Administrador de tareas de Windows 11 (*Memoria* = **Private Working Set**). La metodología completa, la diferencia entre Private Working Set y Private Commit y el script reproducible frente a navegadores están en [`docs/BENCHMARKS.md`](../BENCHMARKS.md) y [`scripts/bench-memory.ps1`](../../scripts/bench-memory.ps1).

---

## Características

- **Streaming y reproducción:** Reproduce MP3, Ogg Opus, AAC y HLS directamente desde los servidores de SoundCloud. Compatible con Go+ HQ sin DRM (`256kbps` / `160kbps`) si tu cuenta tiene Go+. Las pistas protegidas por DRM de navegador de SoundCloud (Widevine/PlayReady) reproducen la vista previa oficial de 30 segundos con insignia `PREVIEW 30S`.
- **Controles de audio:** Ecualizador de 10 bandas con ajustes personalizados, velocidad (`0.5x–2.0x`) y tono (`-12` a `+12` semitonos), Crossfade y AutoMix, normalización de volumen, bucle A–B, temporizador de apagado, selector de dispositivo de salida y caché local configurable (`50 MB–5 GB`).
- **Descubrimiento, biblioteca y letras:** Busca pistas y artistas, abre perfiles de artistas, explora tu **Feed de seguidos** (subidas y reposts), listas de Discover y radio de pistas relacionadas, pega enlaces de SoundCloud directamente (`Ctrl+V`), sigue letras sincronizadas desde `LRCLib`, conserva historial local de las últimas 50 pistas (incluso sin cuenta), activa opcionalmente **Reanudar posición de reproducción** en **Ajustes → Rendimiento** e importa listas públicas desde YouTube, YouTube Music, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso o CSV.
- **Altavoces Wi-Fi y Discord:** Envía audio directamente desde la barra de reproducción a altavoces Google Cast o DLNA/UPnP en tu red local, y muestra opcionalmente lo que escuchas en Discord Rich Presence.
- **Temas, idiomas y rendimiento:** 6 temas incluidos (Liquid Glass, OLED Pitch Black, Midnight Navy, Nord Arctic, Rosé Pine, Flat Minimal), 6 idiomas (English, Tiếng Việt, Deutsch, Русский, Español, 简体中文) con soporte RTL árabe y CJK, minireproductor flotante (`Ctrl+M`, incluido modo compacto), exportación local de tarjeta **Motly Wrapped** en PNG y **Modo Ultra-Lite** con 16 interruptores individuales en **Ajustes → Rendimiento**.
- **Integración de escritorio:** Bandeja del sistema / barra de menús de macOS con reproducción en segundo plano, teclas multimedia (Windows SMTC, Linux MPRIS, macOS Now Playing), enfoque de instancia única y comprobación opcional de actualizaciones (una sola solicitud `HEAD`, sin descargas automáticas).

---

## Capturas de pantalla

<p align="center">
  <img src="../showcase-features.png" alt="Vistas de MotlySCL: Biblioteca, Discover, Importador, Letras sincronizadas, Perfil de artista, Ecualizador" width="100%" />
</p>

<details>
<summary>Capturas en resolución completa (10 vistas)</summary>

- **Me gusta y barra de forma de onda:** [docs/preview-library.png](../preview-library.png)
- **Listas de Discover y recomendaciones:** [docs/preview-discover.png](../preview-discover.png)
- **Playlists e importador:** [docs/preview-import.png](../preview-import.png)
- **Reproduciendo ahora y cola:** [docs/preview-nowplaying.png](../preview-nowplaying.png)
- **Letras sincronizadas (`LRCLib`):** [docs/preview-lyrics.png](../preview-lyrics.png)
- **Controles rápidos de audio:** [docs/preview-overlays.png](../preview-overlays.png)
- **Cola e historial reciente:** [docs/preview-queue.png](../preview-queue.png)
- **Perfil de artista:** [docs/preview-profile.png](../preview-profile.png)
- **Ecualizador de 10 bandas:** [docs/preview-equalizer.png](../preview-equalizer.png)
- **Rendimiento y modo Ultra-Lite:** [docs/preview-performance.png](../preview-performance.png)

</details>

---

## Cómo funcionan el inicio de sesión y la privacidad

Puedes buscar y reproducir pistas públicas de inmediato sin cuenta. Para tus Me gusta, listas y Feed de seguidos, elige el modo que prefieras en **Ajustes → Cuenta**:

### Opción A — Modo directo (sin servidor intermedio)
Se comunica **únicamente** con SoundCloud desde tu equipo — nunca contacta con `motlysuana.org` ni lee bases de datos de cookies del navegador:
- **Token manual (`F12`):** Pega tu `oauth_token` (o cabecera Cookie / comando cURL) desde [soundcloud.com](https://soundcloud.com).

### Opción B — Inicio de sesión en 1 clic (`motlysuana.org` o autoalojado)
Como el flujo OAuth 2.1 + PKCE de SoundCloud exige un `client_secret` en servidor, el acceso en 1 clic usa la puerta de enlace Go de código abierto [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) (GPL-3.0):
1. **Tu contraseña nunca sale de SoundCloud:** Tu navegador abre directamente la página oficial de acceso y autorización de SoundCloud.
2. **Intercambio cifrado de sesión:** Al pulsar **Allow**, `motlysuana.org` completa el intercambio OAuth y guarda tu sesión cifrada con AES-256-GCM tras un `session_id` opaco.
3. **El audio nunca pasa por el gateway:** Las solicitudes de reproducción devuelven una redirección HTTP `302` directa al CDN de SoundCloud.
4. **Revocación inmediata y cero servidores de terceros:** Al cerrar sesión se elimina al instante del servidor. MotlySCL **no incluye servidores OAuth de respaldo de terceros** — solo se conecta a `https://motlysuana.org` o a tu propia instancia HTTPS autoalojada (`"custom_oauth_api_host": "https://your-gateway.example"` en `config.json` o `MOTLY_AUTH_API_HOST`).

### Garantías de privacidad
Política completa: [Privacidad](../../PRIVACY.md) · [Términos de uso](../../TERMS.md) · [Seguridad](../../SECURITY.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md)

- **Sin telemetría ni analíticas:** Sin rastreadores, sin envío de volcados de fallo ni descargas automáticas en segundo plano.
- **Credenciales locales cifradas:** Los tokens nunca se escriben en texto plano en `config.json`.
- **Funciones opcionales aisladas:** Letras (`lrclib.net`), importación de playlists (solo dominios públicos permitidos), Discord Rich Presence (IPC local) y Cast/DLNA en LAN nunca reciben tus credenciales de SoundCloud.
- **Compilaciones verificables y auditorías automáticas:** GitHub Build Provenance Attestations (`gh attestation verify`), escaneos automáticos de VirusTotal en cada release, CodeQL (`rust` + `actions`), RustSec, Gitleaks y Dependabot.

---

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> **Estado:** Solicitud pendiente de aprobación por SignPath Foundation. Los binarios de Windows hasta `v1.8.3` se verifican mediante [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) (`motly-scl --verify-sha256`); una vez aprobada, las compilaciones oficiales de CI para Windows (`MotlySCL-Setup-x64.exe` y `motly-scl.exe`) llevarán firma Authenticode emitida a **SignPath Foundation**.

- **Política completa:** [`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md) · [`motlysuana.org/code-signing`](https://motlysuana.org/code-signing)
- **Roles del equipo (mantenedor único, MFA activo en GitHub y SignPath):** Committers / Authors, Reviewers y Approvers — Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
- **Privacidad:** Sin telemetría ni analíticas; el programa solo transfiere datos de red para reproducir SoundCloud o funciones solicitadas por el usuario — ver [`PRIVACY.md`](../../PRIVACY.md) y [`SECURITY.md`](../../SECURITY.md).

---

## Atajos de teclado

| Atajo | Acción |
| :--- | :--- |
| `Space` | Reproducir / Pausar |
| `Izquierda` / `Derecha` o `J` / `L` | Avanzar / retroceder `-5s` / `+5s` |
| `Ctrl + Derecha` / `Ctrl + Izquierda` | Pista siguiente / anterior |
| `M` | Silenciar / Activar sonido |
| `Rueda sobre volumen` | Volumen `±5%` |
| `Ctrl + V` | Abrir URL de SoundCloud |
| `Clic derecho en pista` | Reproducir siguiente, Mover, Copiar enlace, Ver artista, Me gusta |
| `Ctrl + M` *(macOS: `⇧⌘M`)* | Alternar minireproductor flotante |
| `Ctrl + F` | Enfocar búsqueda |
| `Ctrl + +` / `-` / `0` | Zoom de interfaz |
| `?` o `Ctrl + /` | Ventana de atajos |
| `Esc` | Cerrar ventana emergente / Reproduciendo / Minireproductor |
| Teclas multimedia | Reproducir, Pausar, Siguiente, Anterior, Buscar (funciona en bandeja) |

*(En macOS, `Ctrl` corresponde a `⌘`.)*

---

## Hoja de ruta

- [x] **v1.7:** Almacenamiento seguro con Windows DPAPI y Linux Secret Service, AppImage (`MPRIS`, bandeja), Discover, Radio, letras sincronizadas, importador, 6 temas, minireproductor y comprobador de actualizaciones.
- [x] **v1.8:** macOS Universal `.dmg`/`.zip` (Apple Silicon + Intel), Discord Rich Presence, Google Cast y DLNA, 16 interruptores de rendimiento (incluida reanudación de progreso), tarjeta local Wrapped PNG, instalador Windows + Scoop/Winget y paquetes Linux `.deb`/`.rpm`, recorte RAM post-inicio y carga completa de álbumes, Feed de seguidos bajo demanda, 6 idiomas + árabe RTL, importación desde YouTube, historial y caché local, fuentes del sistema por `mmap`.
- [ ] **Próximamente:** Instalador por usuario para Windows + Winget/Scoop, paquetes Linux `.deb` / `.rpm`, actualizador opcional integrado con verificación `SHA256SUMS.txt`, atajos globales configurables, reordenación de playlists por arrastre y resumen compartible / visualizador.

---

## Bajo el capó (Under the Hood)

Para ingenieros de sistemas y colaboradores:

- **Interfaz y bucle de eventos:** Escrito en Rust directamente sobre `winit`, `glutin` y `egui_glow` (runner propio en `desktop/src/platform/runner.rs`, sin `ControlFlow::Poll`) con framebuffer OpenGL mínimo (`num_samples=0, depth=0, stencil=0`).
- **Motor de audio:** `rodio`, `cpal`, `symphonia`, `ogg`, `opus-decoder`, ecualizador RBJ biquad de 10 bandas con Auto-Headroom, DSP WSOLA de velocidad/tono y `panic = "unwind"` (`catch_unwind`) para aislar fallos de decodificación.
- **Red y TLS:** `reqwest` + `rustls` (sin OpenSSL ni `native-tls`). Descifrado HLS AES-128-CBC en Rust (`api/hls_crypto.rs`).
- **Gestión de memoria:** Fuentes del sistema mapeadas en solo lectura (`platform/font_mmap.rs`); al ocultar en la bandeja se liberan atlas de fuentes, texturas GPU y pestañas inactivas. La reproducción en segundo plano corre en el hilo dormido `bg-playback` (`audio/headless.rs`).
- **Cifrado de credenciales:** Windows DPAPI (`CryptProtectData`), Linux Secret Service (`org.motlysuana.MotlySCL`) con respaldo `ChaCha20-Poly1305` (`local:v1:` + `secrets.key` `0600`) y `ChaCha20-Poly1305` en macOS.
- **Rutas de configuración:**
  - **Windows:** `%APPDATA%\MotlySCL\MotlySCL\config\config.json`
  - **Linux:** `~/.config/MotlySCL/config.json` *(usa XWayland por defecto para redimensionar; define `MOTLY_FORCE_WAYLAND=1` para Wayland nativo)*
  - **macOS:** `~/Library/Application Support/org.motlysuana.MotlySCL/config.json`
  - **Modo portátil:** Crea un archivo `config.json` vacío junto al binario.

### Compilar desde el código fuente

Usa `desktop/Cargo.lock` incluido con compilaciones `--locked`:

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

**Compilación cruzada de Windows `.exe` desde Linux:**
```bash
sudo apt-get install -y mingw-w64
rustup target add x86_64-pc-windows-gnu
cd desktop
cargo build --release --locked --target x86_64-pc-windows-gnu
```

**macOS (Universal `.app` / `.dmg`):**
```bash
# Requiere toolchain de Rust + Xcode Command Line Tools
./scripts/build-macos.sh --universal --dmg
```

---

## Colaboradores

- **[Motlysuana (`@motly-suana`)](https://github.com/motly-suana)** — Creador y mantenedor
- **[minh.sys (`@bnhminh1010`)](https://github.com/bnhminh1010)** — AppImage para Linux, MPRIS D-Bus, bandeja, Secret Service, presets de EQ y mejoras de estabilidad ([#1](https://github.com/motly-suana/MotlySCL/pull/1))
- **[Bui Huy Hoang (`@dusk2608-cyber`)](https://github.com/dusk2608-cyber)** — Discover y Radio, 6 temas, DSP velocidad/tono, letras LRCLib, minireproductor e importador ([#2](https://github.com/motly-suana/MotlySCL/pull/2))
- **[`@JVNECZKO`](https://github.com/JVNECZKO)** — Port universal de macOS `.app`, barra de menús, teclas multimedia, reproducción en segundo plano y almacén local ([#5](https://github.com/motly-suana/MotlySCL/pull/5), [#7](https://github.com/motly-suana/MotlySCL/pull/7))
- **[`@ra1n08`](https://github.com/ra1n08)** — Reportes de PipeWire en Fedora, recuperación de audio con Chrome e instancia única ([#4](https://github.com/motly-suana/MotlySCL/issues/4))
- **[Taha Chelly (`@taha3313`)](https://github.com/taha3313)** — Moldeado de texto árabe, diseño RTL/bidi y subconjunto `Noto Sans Arabic` ([#10](https://github.com/motly-suana/MotlySCL/pull/10))

---

## Licencia y atribuciones

Publicado bajo **[GPL-3.0](../../LICENSE)**. Bases de API de SoundCloud adaptadas de [`LazerProOk1/soundcloud_mod`](https://github.com/LazerProOk1/soundcloud_mod). Los avisos completos de terceros están en [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md). Los usuarios son responsables de cumplir los Términos de uso de SoundCloud.

---

## Star History

<a href="https://www.star-history.com/?repos=motly-suana%2Fmotlyscl&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
 </picture>
</a>
