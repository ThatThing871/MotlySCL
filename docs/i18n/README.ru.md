<div align="center">

<img src="../../desktop/assets/icon.png" alt="MotlySCL" width="84" height="84" />

# MotlySCL

**SoundCloud на вашем компьютере — без вкладки браузера.**

<sub>Неофициальный настольный клиент SoundCloud с открытым исходным кодом для Windows, Linux и macOS (GPL-3.0). Не связан с SoundCloud и не одобрен ею.</sub>

[English](../../README.md) · [Tiếng Việt](../../README.vi.md) · [Deutsch](README.de.md) · **Русский** · [Español](README.es.md) · [简体中文](README.zh-CN.md)

[Сайт](https://motlysuana.org) · [Скачать](https://github.com/motly-suana/MotlySCL/releases/latest) · [Changelog](../../CHANGELOG.md) · [Бенчмарки](../BENCHMARKS.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md) · [Приватность](../../PRIVACY.md) · [Безопасность](../../SECURITY.md) · [Код Auth-шлюза](https://github.com/motly-suana/motly-auth-api)

<p>
  <a href="https://motlysuana.org"><img src="https://img.shields.io/badge/Website-motlysuana.org-FF5C1A?style=for-the-badge&labelColor=1F2430&logo=googlechrome&logoColor=white" alt="Сайт" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="https://img.shields.io/github/v/release/motly-suana/MotlySCL?style=for-the-badge&label=Release&labelColor=1F2430&color=FF5C1A&logo=github&logoColor=white" alt="Последняя версия" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases"><img src="https://img.shields.io/github/downloads/motly-suana/MotlySCL/total?style=for-the-badge&label=Downloads&labelColor=1F2430&color=10B981&logo=github&logoColor=white" alt="Всего скачиваний" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="../badges/platforms.svg" alt="Windows, macOS, Linux" height="28" /></a>
</p>

<p>
  <a href="../../PRIVACY.md"><img src="https://img.shields.io/badge/Privacy-Zero%20Telemetry-16A34A?style=for-the-badge&labelColor=1F2430&logo=adguard&logoColor=white" alt="Без телеметрии" /></a>
  <a href="../../SECURITY.md"><img src="https://img.shields.io/badge/Integrity-SHA--256%20%2B%20SLSA%20Attestations-6366F1?style=for-the-badge&labelColor=1F2430&logo=letsencrypt&logoColor=white" alt="Проверено SHA-256 и Build Attestations" /></a>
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
  <img src="../showcase-hero.png" alt="Интерфейс MotlySCL" width="100%" />
</p>

MotlySCL — самостоятельный настольный плеер SoundCloud без Electron, Chromium и WebView. Он занимает около ~10 МиБ, сворачивается в трей до нескольких мегабайт при 0% CPU во время воспроизведения и позволяет искать и слушать публичные треки сразу без входа в аккаунт.

---

## Скачать (`v1.8.3`)

| Платформа | Прямая ссылка | Размер | Примечания |
| :--- | :--- | :--- | :--- |
| **Windows (x64)** | [`MotlySCL-Setup-x64.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-Setup-x64.exe) · [`motly-scl.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/motly-scl.exe) | `5.36 MiB` · `11.10 MiB` | Пользовательский установщик (без UAC) или портативный exe |
| **macOS (11+ Universal)** | [`MotlySCL-macos.dmg`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.dmg) · [`.zip`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.zip) | `11.73 MiB` · `10.91 MiB` | Apple Silicon (`arm64`) + Intel (`x86_64`) |
| **Linux (`x86_64`)** | [`AppImage`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.AppImage) · [`.deb`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.deb) · [`.rpm`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.rpm) | `9.22 MiB` · `5.22 MiB` · `5.30 MiB` | Портативный AppImage, Debian/Ubuntu `.deb`, Fedora/RHEL/openSUSE `.rpm` (`GLIBC >= 2.30`) |

Все сборки публикуются с [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/SHA256SUMS.txt) на [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases/latest). Подробности о проверке и подписи Windows — в **[Code signing policy](#code-signing-policy)** ([`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md)).

<details>
<summary>Предпочитаете установку через CLI? (скачивает с GitHub Releases и проверяет SHA256SUMS.txt)</summary>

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

## Память и ресурсы

<p align="center">
  <img src="../ram-comparison.png" alt="MotlySCL потребляет в 73× меньше RAM, чем вкладка браузера — 3.9 MB в трее / 34.9 MB с открытым окном против 246+ MB WebView2 и 286 MB в браузере" width="100%" />
</p>

| Показатель | **MotlySCL (`v1.8.3`)** | WebView2-клиент SoundCloud | SoundCloud Web (Вкладка браузера) |
| :--- | :--- | :--- | :--- |
| **Воспроизведение (Свёрнут в трей) — Private Working Set** | **3.9 МБ** (`0%` CPU) | **246+ МБ** *(только процессы WebView2)* | **286 МБ** |
| **Воспроизведение (Окно открыто) — Private Working Set** | **34.9 МБ** (`0%` CPU · менее `50 МБ`) | **246+ МБ** *(только процессы WebView2)* | **286 МБ** |
| **Размер загрузки / пакета** | **5.36 MiB** (Установщик) · **11.10 MiB** (`.exe`) · **5.22 MiB** (`.deb`) · **5.30 MiB** (`.rpm`) · **9.22 MiB** (AppImage) · **11.73 MiB** (`.dmg`) | **~43 МБ** portable · **~220 МБ** установщик | Полный браузер |
| **Встроенный движок браузера** | **Нет** | Да (WebView2 / Chromium) | Да |

| Состояние | Диспетчер задач Windows 11 (`v1.8.2` · Память / Private Working Set) |
| :--- | :--- |
| **Воспроизведение (Свёрнут в трей)** (`3.9 MB` · `0%` CPU) | <img src="../ram-tray.png" alt="Память MotlySCL при воспроизведении в трее: 3.9 MB, 0% CPU" width="713" /> |
| **Воспроизведение (Окно открыто)** (`34.9 MB` · `0%` CPU) | <img src="../ram-playing.png" alt="Память MotlySCL при воспроизведении с открытым окном: 34.9 MB, 0% CPU" width="723" /> |

> **Примечание о замере:** Значения выше сняты в Диспетчере задач Windows 11 (столбец *Память* = **Private Working Set**). Полная методика, сравнение Private Working Set и Private Commit, а также воспроизводимый скрипт сравнения с браузером находятся в [`docs/BENCHMARKS.md`](../BENCHMARKS.md) и [`scripts/bench-memory.ps1`](../../scripts/bench-memory.ps1).

---

## Возможности

- **Воспроизведение и потоки:** Воспроизводит MP3, Ogg Opus, AAC и HLS напрямую с серверов SoundCloud. Поддерживает Go+ HQ без DRM (`256kbps` / `160kbps`) при наличии подписки Go+. Треки с браузерным DRM SoundCloud (Widevine/PlayReady) корректно проигрывают официальный 30-секундный фрагмент с меткой `PREVIEW 30S`.
- **Управление звуком:** 10-полосный эквалайзер с пользовательскими пресетами, скорость (`0.5x–2.0x`) и тональность (`-12`..`+12` полутонов), Crossfade и AutoMix, нормализация громкости, повтор отрезка A–B, таймер сна, выбор устройства вывода и настраиваемый локальный кэш (`50 MB–5 GB`).
- **Поиск, библиотека и тексты:** Поиск треков и артистов, профили артистов, **Лента подписок** (релизы и репосты), чарты Discover и радио похожих треков, вставка ссылок SoundCloud (`Ctrl+V`), синхронизированные тексты из `LRCLib`, локальная история последних 50 треков (включая гостевой режим), опциональное **Запоминание позиции воспроизведения** в **Настройки → Производительность**, а также импорт публичных плейлистов из YouTube, YouTube Music, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso и CSV.
- **Wi-Fi колонки и Discord:** Трансляция прямо с панели плеера на локальные колонки Google Cast или DLNA/UPnP и опциональный статус в Discord Rich Presence.
- **Темы, языки и производительность:** 6 тем (Liquid Glass, OLED Pitch Black, Midnight Navy, Nord Arctic, Rosé Pine, Flat Minimal), 6 языков (English, Tiếng Việt, Deutsch, Русский, Español, 简体中文) с поддержкой арабского RTL и CJK, плавающий мини-плеер (`Ctrl+M`, включая компактный режим), локальный экспорт карточки **Motly Wrapped** в PNG и режим **Ultra-Lite** с 16 отдельными переключателями в **Настройки → Производительность**.
- **Интеграция с ОС:** Системный трей / строка меню macOS с фоновым воспроизведением, аппаратные медиа-клавиши (Windows SMTC, Linux MPRIS, macOS Now Playing), фокус единственного окна и опциональная разовая проверка обновлений (только один `HEAD`-запрос, без автоматической загрузки).

---

## Скриншоты

<p align="center">
  <img src="../showcase-features.png" alt="Экраны MotlySCL: Библиотека, Discover, Импорт, Тексты, Профиль артиста, Эквалайзер" width="100%" />
</p>

<details>
<summary>Скриншоты в полном разрешении (10 экранов)</summary>

- **Понравившиеся треки и волна:** [docs/preview-library.png](../preview-library.png)
- **Чарты Discover и рекомендации:** [docs/preview-discover.png](../preview-discover.png)
- **Плейлисты и импорт:** [docs/preview-import.png](../preview-import.png)
- **Сейчас играет и очередь:** [docs/preview-nowplaying.png](../preview-nowplaying.png)
- **Синхронизированные тексты (`LRCLib`):** [docs/preview-lyrics.png](../preview-lyrics.png)
- **Быстрые настройки звука:** [docs/preview-overlays.png](../preview-overlays.png)
- **Очередь и недавние треки:** [docs/preview-queue.png](../preview-queue.png)
- **Профиль артиста:** [docs/preview-profile.png](../preview-profile.png)
- **10-полосный эквалайзер:** [docs/preview-equalizer.png](../preview-equalizer.png)
- **Производительность и Ultra-Lite:** [docs/preview-performance.png](../preview-performance.png)

</details>

---

## Как работают вход и приватность

Публичные треки можно искать и слушать сразу без аккаунта. Для лайков, плейлистов и ленты подписок выберите подходящий вариант в **Настройки → Аккаунт**:

### Вариант A — Прямой режим (без шлюза)
Общается **напрямую** только с SoundCloud — `motlysuana.org` вообще не используется, а файлы cookie браузеров никогда не читаются:
- **Ручной токен (`F12`):** Вставьте `oauth_token` (или заголовок Cookie / фрагмент cURL) с [soundcloud.com](https://soundcloud.com).

### Вариант B — Вход в 1 клик через браузер (`motlysuana.org` или собственный сервер)
Поскольку OAuth 2.1 + PKCE в SoundCloud требует серверного `client_secret`, вход в 1 клик использует открытый Go-шлюз [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) (GPL-3.0):
1. **Пароль остаётся только в SoundCloud:** Браузер открывает официальную страницу входа и подтверждения SoundCloud.
2. **Шифрованный обмен сессией:** После нажатия **Allow** шлюз `motlysuana.org` завершает обмен OAuth и хранит сессию в зашифрованном виде (AES-256-GCM) за непрозрачным `session_id`.
3. **Аудио не проходит через шлюз:** Запросы потока возвращают HTTP `302` напрямую на CDN SoundCloud.
4. **Мгновенный отзыв и отсутствие сторонних резервных серверов:** Кнопка **Выйти** немедленно удаляет сессию на сервере. В MotlySCL **нет сторонних резервных OAuth-серверов** — клиент обращается только к `https://motlysuana.org` или вашему собственному HTTPS-шлюзу (`"custom_oauth_api_host": "https://your-gateway.example"` в `config.json` или `MOTLY_AUTH_API_HOST`).

### Гарантии приватности
Полная политика: [Приватность](../../PRIVACY.md) · [Условия использования](../../TERMS.md) · [Безопасность](../../SECURITY.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md)

- **Без телеметрии и аналитики:** Нет сбора статистики, отправки отчётов о сбоях или фоновых загрузчиков.
- **Шифрование локальных токенов:** Учётные данные никогда не записываются в `config.json` открытым текстом.
- **Изоляция опциональных модулей:** Тексты (`lrclib.net`), импорт плейлистов (строгий белый список публичных сайтов), Discord Rich Presence (локальный IPC) и LAN Cast/DLNA никогда не получают ваши токены SoundCloud.
- **Проверяемые сборки и автоаудит безопасности:** GitHub Build Provenance Attestations (`gh attestation verify`), автоматическое сканирование релизов в VirusTotal, CodeQL (`rust` + `actions`), RustSec, Gitleaks и Dependabot.

---

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> **Статус:** Заявка на рассмотрении SignPath Foundation. Сборки Windows до `v1.8.3` проверяются по [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) (`motly-scl --verify-sha256`); после одобрения официальные CI-сборки Windows (`MotlySCL-Setup-x64.exe` и `motly-scl.exe`) будут подписываться Authenticode-сертификатом **SignPath Foundation**.

- **Полная политика:** [`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md) · [`motlysuana.org/code-signing`](https://motlysuana.org/code-signing)
- **Роли команды (проект одного мейнтейнера, включена 2FA/MFA в GitHub и SignPath):** Committers / Authors, Reviewers и Approvers — Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
- **Приватность:** Без телеметрии и аналитики; сетевые запросы выполняются только для воспроизведения SoundCloud или явно запрошенных функций — см. [`PRIVACY.md`](../../PRIVACY.md) и [`SECURITY.md`](../../SECURITY.md).

---

## Горячие клавиши

| Сочетание | Действие |
| :--- | :--- |
| `Space` | Воспроизведение / Пауза |
| `Влево` / `Вправо` или `J` / `L` | Перемотка `-5с` / `+5с` |
| `Ctrl + Вправо` / `Ctrl + Влево` | Следующий / предыдущий трек |
| `M` | Выкл. / Вкл. звук |
| `Колесо мыши на громкости` | Громкость `±5%` |
| `Ctrl + V` | Открыть ссылку SoundCloud |
| `ПКМ по треку` | Следующим, Вверх/Вниз, Копировать ссылку, Артист, Лайк |
| `Ctrl + M` *(macOS: `⇧⌘M`)* | Показать / скрыть мини-плеер |
| `Ctrl + F` | Фокус на поиск |
| `Ctrl + +` / `-` / `0` | Масштаб интерфейса |
| `?` или `Ctrl + /` | Список горячих клавиш |
| `Esc` | Закрыть окно / Сейчас играет / Мини-плеер |
| Медиа-клавиши | Play, Pause, Next, Previous, Seek (работают в трее) |

*(В macOS вместо `Ctrl` используется `⌘`.)*

---

## План развития

- [x] **v1.7:** Хранение токенов в Windows DPAPI и Linux Secret Service, Linux AppImage (`MPRIS`, трей), Discover, радио, тексты песен, импорт плейлистов, 6 тем, мини-плеер, проверка обновлений.
- [x] **v1.8:** macOS Universal `.dmg`/`.zip` (Apple Silicon + Intel), Discord Rich Presence, Google Cast и DLNA, 16 переключателей производительности (включая запоминание позиции), локальный Wrapped PNG, установщик Windows + Scoop/Winget и пакеты Linux `.deb`/`.rpm`, сброс пиковой RAM после старта и полная загрузка альбомов, лента подписок по запросу, 6 языков + арабский RTL, импорт из YouTube, локальная история и кэш библиотеки, системные шрифты через `mmap`.
- [ ] **Далее:** Установщик Windows без прав администратора + Winget/Scoop, пакеты `.deb` / `.rpm`, опциональное обновление внутри приложения с проверкой `SHA256SUMS.txt`, настраиваемые глобальные клавиши, сортировка плейлистов перетаскиванием и карточка итогов / визуализатор.

---

## Под капотом (Under the Hood)

Для системных инженеров и контрибьюторов:

- **UI и цикл событий:** Написан на Rust поверх `winit`, `glutin` и `egui_glow` (собственный раннер `desktop/src/platform/runner.rs`, без `ControlFlow::Poll`) с минимальным OpenGL-буфером (`num_samples=0, depth=0, stencil=0`).
- **Аудио-конвейер:** `rodio`, `cpal`, `symphonia`, `ogg`, `opus-decoder`, 10-полосный RBJ-биквад эквалайзер с Auto-Headroom, WSOLA-модуль скорости/тональности и `panic = "unwind"` (`catch_unwind`) для изоляции сбоев декодера.
- **Сеть и TLS:** `reqwest` + `rustls` (без OpenSSL / `native-tls`). Расшифровка AES-128-CBC HLS на Rust (`api/hls_crypto.rs`).
- **Управление памятью:** Системные шрифты подключаются через read-only `mmap` (`platform/font_mmap.rs`); при сворачивании сбрасываются тяжёлые атласы шрифтов, GPU-текстуры и неактивные вкладки. Фоновое воспроизведение ведёт спящий поток `bg-playback` (`audio/headless.rs`).
- **Шифрование учётных данных:** Windows DPAPI (`CryptProtectData`), Linux Secret Service (`org.motlysuana.MotlySCL`) с резервом `ChaCha20-Poly1305` (`local:v1:` + `0600` `secrets.key`) и `ChaCha20-Poly1305` на macOS.
- **Пути конфигурации:**
  - **Windows:** `%APPDATA%\MotlySCL\MotlySCL\config\config.json`
  - **Linux:** `~/.config/MotlySCL/config.json` *(на Wayland по умолчанию используется XWayland; задайте `MOTLY_FORCE_WAYLAND=1` для нативного Wayland)*
  - **macOS:** `~/Library/Application Support/org.motlysuana.MotlySCL/config.json`
  - **Портативный режим:** Создайте пустой `config.json` рядом с исполняемым файлом.

### Сборка из исходников

Использует зафиксированный `desktop/Cargo.lock` с `--locked`:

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

**Кросс-компиляция Windows `.exe` из Linux:**
```bash
sudo apt-get install -y mingw-w64
rustup target add x86_64-pc-windows-gnu
cd desktop
cargo build --release --locked --target x86_64-pc-windows-gnu
```

**macOS (Universal `.app` / `.dmg`):**
```bash
# Требуются Rust toolchain + Xcode Command Line Tools
./scripts/build-macos.sh --universal --dmg
```

---

## Участники

- **[Motlysuana (`@motly-suana`)](https://github.com/motly-suana)** — Создатель и мейнтейнер
- **[minh.sys (`@bnhminh1010`)](https://github.com/bnhminh1010)** — Порт Linux AppImage, MPRIS D-Bus, трей, Secret Service, пользовательские пресеты EQ и исправления стабильности ([#1](https://github.com/motly-suana/MotlySCL/pull/1))
- **[Bui Huy Hoang (`@dusk2608-cyber`)](https://github.com/dusk2608-cyber)** — Discover и радио, 6 тем, DSP скорости/тона, тексты LRCLib, мини-плеер и импорт плейлистов ([#2](https://github.com/motly-suana/MotlySCL/pull/2))
- **[`@JVNECZKO`](https://github.com/JVNECZKO)** — Универсальный порт macOS `.app`, трей в строке меню, медиа-клавиши, фоновое воспроизведение и локальное хранилище ключей ([#5](https://github.com/motly-suana/MotlySCL/pull/5), [#7](https://github.com/motly-suana/MotlySCL/pull/7))
- **[`@ra1n08`](https://github.com/ra1n08)** — Отчёты по PipeWire в Fedora, восстановлению звука Chrome и single-instance ([#4](https://github.com/motly-suana/MotlySCL/issues/4))
- **[Taha Chelly (`@taha3313`)](https://github.com/taha3313)** — Арабский шейпинг текста, RTL/bidi-вёрстка и встроенное подмножество `Noto Sans Arabic` ([#10](https://github.com/motly-suana/MotlySCL/pull/10))

---

## Лицензия и благодарности

Распространяется по лицензии **[GPL-3.0](../../LICENSE)**. Базовая работа с API SoundCloud адаптирована из [`LazerProOk1/soundcloud_mod`](https://github.com/LazerProOk1/soundcloud_mod). Полный список уведомлений о сторонних компонентах — в [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md). Пользователи самостоятельно несут ответственность за соблюдение Условий использования SoundCloud.

---

## Star History

<a href="https://www.star-history.com/?repos=motly-suana%2Fmotlyscl&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
 </picture>
</a>
