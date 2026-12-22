<div align="center">

<img src="../../desktop/assets/icon.png" alt="MotlySCL" width="84" height="84" />

# MotlySCL

**在桌面畅听 SoundCloud —— 无需打开浏览器标签页。**

<sub>适用于 Windows、Linux 和 macOS 的非官方开源 SoundCloud 桌面客户端（GPL-3.0）。与 SoundCloud 官方无关联，也未获其背书。</sub>

[English](../../README.md) · [Tiếng Việt](../../README.vi.md) · [Deutsch](README.de.md) · [Русский](README.ru.md) · [Español](README.es.md) · **简体中文**

[官网](https://motlysuana.org) · [下载](https://github.com/motly-suana/MotlySCL/releases/latest) · [更新日志](../../CHANGELOG.md) · [内存测试](../BENCHMARKS.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md) · [隐私政策](../../PRIVACY.md) · [安全策略](../../SECURITY.md) · [认证网关源码](https://github.com/motly-suana/motly-auth-api)

<p>
  <a href="https://motlysuana.org"><img src="https://img.shields.io/badge/Website-motlysuana.org-FF5C1A?style=for-the-badge&labelColor=1F2430&logo=googlechrome&logoColor=white" alt="官网" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="https://img.shields.io/github/v/release/motly-suana/MotlySCL?style=for-the-badge&label=Release&labelColor=1F2430&color=FF5C1A&logo=github&logoColor=white" alt="最新版本" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases"><img src="https://img.shields.io/github/downloads/motly-suana/MotlySCL/total?style=for-the-badge&label=Downloads&labelColor=1F2430&color=10B981&logo=github&logoColor=white" alt="总下载量" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="../badges/platforms.svg" alt="Windows, macOS, Linux" height="28" /></a>
</p>

<p>
  <a href="../../PRIVACY.md"><img src="https://img.shields.io/badge/Privacy-Zero%20Telemetry-16A34A?style=for-the-badge&labelColor=1F2430&logo=adguard&logoColor=white" alt="零遥测" /></a>
  <a href="../../SECURITY.md"><img src="https://img.shields.io/badge/Integrity-SHA--256%20%2B%20SLSA%20Attestations-6366F1?style=for-the-badge&labelColor=1F2430&logo=letsencrypt&logoColor=white" alt="SHA-256 与构建来源证明" /></a>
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
  <img src="../showcase-hero.png" alt="MotlySCL 桌面界面" width="100%" />
</p>

MotlySCL 是一款独立的 SoundCloud 桌面播放器，不包含 Electron、Chromium 或 WebView。整体仅约 ~10 MiB，最小化到系统托盘后台播放时仅占几 MB 内存和 0% CPU，无需登录即可直接搜索并播放公开曲目。

---

## 下载 (`v1.8.3`)

| 平台 | 直接下载 | 大小 | 说明 |
| :--- | :--- | :--- | :--- |
| **Windows (x64)** | [`MotlySCL-Setup-x64.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-Setup-x64.exe) · [`motly-scl.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/motly-scl.exe) | `5.36 MiB` · `11.10 MiB` | 单用户安装程序（无需管理员/UAC）或独立便携可执行文件 |
| **macOS (11+ Universal)** | [`MotlySCL-macos.dmg`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.dmg) · [`.zip`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-macos.zip) | `11.73 MiB` · `10.91 MiB` | 同时支持 Apple Silicon (`arm64`) 与 Intel (`x86_64`) |
| **Linux (`x86_64`)** | [`AppImage`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.AppImage) · [`.deb`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.deb) · [`.rpm`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/MotlySCL-x86_64.rpm) | `9.22 MiB` · `5.22 MiB` · `5.30 MiB` | 便携 AppImage、Debian/Ubuntu `.deb`、Fedora/RHEL/openSUSE `.rpm` (`GLIBC >= 2.30`) |

所有版本均在 [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases/latest) 随附 [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.8.3/SHA256SUMS.txt)。有关构建完整性与 Windows 代码签名，请参阅 **[Code signing policy](#code-signing-policy)**（[`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md)）。

<details>
<summary>更喜欢命令行安装？（从 GitHub Releases 下载并校验 SHA256SUMS.txt）</summary>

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

## 内存与资源占用

<p align="center">
  <img src="../ram-comparison.png" alt="MotlySCL 内存占用比浏览器标签页低 73 倍 — 托盘播放 3.9 MB / 窗口播放 34.9 MB，对比 WebView2 客户端 246+ MB 与浏览器标签页 286 MB" width="100%" />
</p>

| 指标 | **MotlySCL (`v1.8.3`)** | WebView2 SoundCloud 客户端 | SoundCloud Web（浏览器标签页） |
| :--- | :--- | :--- | :--- |
| **正在播放（最小化至托盘）— Private Working Set** | **3.9 MB** (`0%` CPU) | **246+ MB** *（仅计 WebView2 进程）* | **286 MB** |
| **正在播放（窗口打开）— Private Working Set** | **34.9 MB** (`0%` CPU · 低于 `50 MB`) | **246+ MB** *（仅计 WebView2 进程）* | **286 MB** |
| **下载 / 安装包体积** | **5.36 MiB** (安装程序) · **11.10 MiB** (`.exe`) · **5.22 MiB** (`.deb`) · **5.30 MiB** (`.rpm`) · **9.22 MiB** (AppImage) · **11.73 MiB** (`.dmg`) | **~43 MB** 便携版 · **~220 MB** 安装包 | 完整浏览器 |
| **内嵌浏览器内核** | **否** | 是（WebView2 / Chromium） | 是 |

| 状态 | Windows 11 任务管理器（`v1.8.2` · 内存列 / Private Working Set） |
| :--- | :--- |
| **正在播放（最小化至托盘）** (`3.9 MB` · `0%` CPU) | <img src="../ram-tray.png" alt="MotlySCL 正在播放（最小化至托盘）内存占用：3.9 MB，0% CPU" width="713" /> |
| **正在播放（窗口打开）** (`34.9 MB` · `0%` CPU) | <img src="../ram-playing.png" alt="MotlySCL 正在播放（窗口打开）内存占用：34.9 MB，0% CPU" width="723" /> |

> **测量说明：** 以上数据均来自 Windows 11 任务管理器（*内存*列 = **Private Working Set**）。完整测试方法、Private Working Set 与 Private Commit 对比说明以及与浏览器的可复现对比脚本见 [`docs/BENCHMARKS.md`](../BENCHMARKS.md) 和 [`scripts/bench-memory.ps1`](../../scripts/bench-memory.ps1)。

---

## 核心功能

- **流媒体播放：** 直接从 SoundCloud 服务器播放 MP3、Ogg Opus、AAC 和 HLS 音频流。拥有 Go+ 订阅时支持无 DRM 的 Go+ HQ（`256kbps` / `160kbps`）；受 SoundCloud 浏览器 DRM（Widevine/PlayReady）保护的曲目会回退至 SoundCloud 官方 30 秒试听并标注 `PREVIEW 30S`。
- **音频控制：** 10 段均衡器与自定义预设、倍速（`0.5x–2.0x`）与变调（`-12` 至 `+12` 半音）、淡入淡出与 AutoMix、音量标准化、A–B 区间循环、定时关闭、音频输出设备切换以及可自定义的本地音频缓存（`50 MB–5 GB`）。
- **发现、曲库与歌词：** 搜索曲目与艺人、浏览艺人主页、按需查看**关注动态**（新上传与转发）、Discover 榜单与相关曲目电台、直接粘贴 SoundCloud 链接（`Ctrl+V`）、通过 `LRCLib` 查看同步歌词、本地保留最近播放的 50 首曲目（访客模式也可用）、可在**设置 → 性能**中按需开启**播放进度续播**，并支持从 YouTube、YouTube Music、Spotify、Apple Music、Deezer、Tidal、Amazon Music、Resso 或 CSV 导入公开歌单。
- **Wi-Fi 音箱与 Discord：** 从播放栏直接投射到局域网内的 Google Cast 或 DLNA/UPnP 音箱，并可选择通过 Discord Rich Presence 展示正在听的曲目。
- **主题、语言与性能开关：** 内置 6 套主题（Liquid Glass、OLED Pitch Black、Midnight Navy、Nord Arctic、Rosé Pine、Flat Minimal）、6 种界面语言（English、Tiếng Việt、Deutsch、Русский、Español、简体中文），支持阿拉伯语 RTL 与 CJK 文字、悬浮迷你播放器（`Ctrl+M`，含紧凑精简条模式）、本地 **Motly Wrapped** PNG 卡片导出，以及**设置 → 性能**中内置的**极简模式（Ultra-Lite）**与 16 项独立功能开关。
- **系统集成：** 系统托盘 / macOS 菜单栏后台播放、硬件媒体键（Windows SMTC、Linux MPRIS、macOS Now Playing）、单实例窗口置顶，以及可选的单次更新检查（仅发送一次 `HEAD` 请求，绝不自动下载程序）。

---

## 界面截图

<p align="center">
  <img src="../showcase-features.png" alt="MotlySCL 界面一览：曲库、发现、歌单导入、同步歌词、艺人主页、均衡器" width="100%" />
</p>

<details>
<summary>查看全分辨率截图（10 个界面）</summary>

- **喜欢的曲目与波形进度条：** [docs/preview-library.png](../preview-library.png)
- **Discover 榜单与推荐歌单：** [docs/preview-discover.png](../preview-discover.png)
- **歌单与歌单导入器：** [docs/preview-import.png](../preview-import.png)
- **正在播放与播放队列：** [docs/preview-nowplaying.png](../preview-nowplaying.png)
- **同步歌词 (`LRCLib`)：** [docs/preview-lyrics.png](../preview-lyrics.png)
- **快捷音频控制：** [docs/preview-overlays.png](../preview-overlays.png)
- **队列与最近播放抽屉：** [docs/preview-queue.png](../preview-queue.png)
- **艺人主页：** [docs/preview-profile.png](../preview-profile.png)
- **10 段均衡器：** [docs/preview-equalizer.png](../preview-equalizer.png)
- **性能与极简模式开关：** [docs/preview-performance.png](../preview-performance.png)

</details>

---

## 登录与隐私机制

无需账号即可直接搜索和播放公开曲目。如需同步喜欢、歌单与关注动态，可在**设置 → 账号**中自由选择信任模式：

### 方式 A —— 直连模式（不经过任何中转服务器）
客户端仅与 SoundCloud 直接通信 —— 绝不连接 `motlysuana.org`，也绝不读取任何浏览器的 Cookie 文件：
- **手动令牌 (`F12`)：** 从 [soundcloud.com](https://soundcloud.com) 复制并粘贴 `oauth_token`（或 Cookie 请求头 / cURL 片段）。

### 方式 B —— 浏览器一键登录（`motlysuana.org` 或自托管）
由于 SoundCloud 的 OAuth 2.1 + PKCE 流程需要在服务端保管 `client_secret`，一键登录通过开源 Go 网关 [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api)（GPL-3.0）完成：
1. **密码仅提交给 SoundCloud：** 浏览器直接打开 SoundCloud 官方登录与授权页面。
2. **加密会话交换：** 您点击 **Allow** 后，`motlysuana.org` 完成 OAuth 换取流程，并以 AES-256-GCM 加密存储会话，仅返回随机 `session_id`。
3. **音频不经过网关：** 播放请求返回 HTTP `302` 重定向，直接连接 SoundCloud 官方 CDN。
4. **即时撤销且无第三方备用域名：** 点击**退出登录**立即删除服务端会话。MotlySCL **不内置任何第三方备用 OAuth 服务器** —— 仅连接 `https://motlysuana.org` 或您自行配置的自托管 HTTPS 地址（在 `config.json` 设置 `"custom_oauth_api_host": "https://your-gateway.example"` 或环境变量 `MOTLY_AUTH_API_HOST`）。

### 隐私承诺
完整条款：[隐私政策](../../PRIVACY.md) · [使用条款](../../TERMS.md) · [安全策略](../../SECURITY.md) · [Code signing policy](../../CODE_SIGNING_POLICY.md)

- **无遥测、无分析：** 不采集使用数据，不上传崩溃日志，不后台静默下载更新。
- **本地凭据加密：** 令牌绝不会以明文形式写入 `config.json`。
- **可选功能完全隔离：** 歌词（`lrclib.net`）、歌单导入（仅限公开音乐域名白名单）、Discord Rich Presence（本地 IPC）和局域网 Cast/DLNA 绝不接收您的 SoundCloud 凭据。
- **可验证构建与自动安全审计：** 发行版均附带 GitHub Build Provenance Attestations（`gh attestation verify`）和自动 VirusTotal 扫描报告，CI 持续运行 CodeQL（`rust` + `actions`）、RustSec、Gitleaks 与 Dependabot。

---

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> **状态：** 正在等待 SignPath Foundation 审批。`v1.8.3` 及之前的 Windows 安装包均通过 [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest)（`motly-scl --verify-sha256`）校验；获批后，GitHub Actions 构建的官方 Windows 发行版（`MotlySCL-Setup-x64.exe` 与 `motly-scl.exe`）将使用签发给 **SignPath Foundation** 的 Authenticode 证书签名。

- **完整政策：** [`CODE_SIGNING_POLICY.md`](../../CODE_SIGNING_POLICY.md) · [`motlysuana.org/code-signing`](https://motlysuana.org/code-signing)
- **团队角色（个人维护项目，GitHub 与 SignPath 均已开启 MFA/2FA）：** Committers / Authors、Reviewers 与 Approvers — Motlysuana（[`@motly-suana`](https://github.com/motly-suana)）
- **隐私政策：** 本程序无任何遥测或分析，除 SoundCloud 播放核心需求及用户主动启用的功能外不向网络传输数据 —— 详见 [`PRIVACY.md`](../../PRIVACY.md) 与 [`SECURITY.md`](../../SECURITY.md)。

---

## 快捷键

| 快捷键 | 功能 |
| :--- | :--- |
| `Space` | 播放 / 暂停 |
| `左` / `右` 或 `J` / `L` | 快退 `-5s` / 快进 `+5s` |
| `Ctrl + 右` / `Ctrl + 左` | 下一首 / 上一首 |
| `M` | 静音 / 取消静音 |
| `音量图标上滚轮` | 调节音量 `±5%` |
| `Ctrl + V` | 直接打开 SoundCloud 链接 |
| `右键点击曲目` | 下一首播放、上移/下移、复制链接、查看艺人、喜欢 |
| `Ctrl + M` *（macOS：`⇧⌘M`）* | 切换悬浮迷你播放器 |
| `Ctrl + F` | 聚焦搜索框 |
| `Ctrl + +` / `-` / `0` | 缩放界面 |
| `?` 或 `Ctrl + /` | 打开快捷键面板 |
| `Esc` | 关闭浮层 / 正在播放 / 迷你播放器 |
| 媒体键 | 播放、暂停、切歌、跳转（托盘后台可用） |

*（在 macOS 上，`Ctrl` 对应 `⌘`。）*

---

## 开发路线图

- [x] **v1.7：** Windows DPAPI 与 Linux Secret Service 凭据保护、Linux AppImage（`MPRIS`、托盘）、Discover 榜单、电台、同步歌词、歌单导入器、6 套主题、悬浮迷你播放器、更新检查。
- [x] **v1.8：** macOS Universal `.dmg`/`.zip`（Apple Silicon + Intel）、Discord Rich Presence、Google Cast 与 DLNA 音箱、16 项性能开关（含播放进度续播）、本地 Wrapped PNG 导出、Windows 安装包/Scoop/Winget 与 Linux `.deb`/`.rpm`、启动后自动工作集内存回收与完整专辑曲目加载、按需关注动态、6 种界面语言与阿拉伯语 RTL、YouTube 歌单导入、本地历史与曲库缓存、`mmap` 系统字体加载。
- [ ] **下一步：** Windows 用户级安装程序与 Winget/Scoop、Linux `.deb` / `.rpm` 安装包、支持 `SHA256SUMS.txt` 校验的可选应用内更新器、可自定义全局热键、拖拽排序与置顶歌单，以及可分享的听歌年度/月度卡片或音频可视化。

---

## 技术架构（Under the Hood）

供系统开发者与贡献者参考：

- **界面与事件循环：** 使用 Rust 直接基于 `winit`、`glutin` 与 `egui_glow` 构建（自定义运行器位于 `desktop/src/platform/runner.rs`，绝不使用 `ControlFlow::Poll`），选用最小 OpenGL 帧缓冲配置（`num_samples=0, depth=0, stencil=0`）。
- **音频管线：** `rodio`、`cpal`、`symphonia`、`ogg`、`opus-decoder`、带自动余量保护的 10 段 RBJ 双二阶均衡器、WSOLA 变速变调 DSP，以及 `panic = "unwind"`（`catch_unwind`）解码故障隔离。
- **网络与 TLS：** `reqwest` + `rustls`（不依赖 OpenSSL / `native-tls`），使用 Rust 实现 AES-128-CBC HLS 解密（`api/hls_crypto.rs`）。
- **内存管理：** 系统字体通过只读 OS 内存映射加载（`platform/font_mmap.rs`）；隐藏至托盘或最小化时卸载重型 CJK/符号字库图集、GPU 纹理与非活动标签页缓存。后台播放由休眠的 `bg-playback` 线程驱动（`audio/headless.rs`）。
- **凭据加密：** Windows DPAPI（`CryptProtectData`）、Linux Secret Service（`org.motlysuana.MotlySCL`）配合 `ChaCha20-Poly1305`（`local:v1:` + `0600` `secrets.key`）回退方案，以及 macOS 上的 `ChaCha20-Poly1305`。
- **配置文件路径：**
  - **Windows：** `%APPDATA%\MotlySCL\MotlySCL\config\config.json`
  - **Linux：** `~/.config/MotlySCL/config.json` *（Wayland 下默认使用 XWayland 以便顺畅调整窗口大小；设置 `MOTLY_FORCE_WAYLAND=1` 可强制原生 Wayland）*
  - **macOS：** `~/Library/Application Support/org.motlysuana.MotlySCL/config.json`
  - **便携模式：** 在程序同目录下创建空白 `config.json`。

### 从源码构建

使用已提交的 `desktop/Cargo.lock` 并开启 `--locked` 构建：

**Windows (MSVC)：**
```powershell
cd desktop
cargo test --locked
cargo build --release --locked
```

**Linux：**
```bash
sudo apt-get install -y pkg-config libasound2-dev libdbus-1-dev
cd desktop
cargo test --locked
cargo build --release --locked
```

**从 Linux 交叉编译 Windows `.exe`：**
```bash
sudo apt-get install -y mingw-w64
rustup target add x86_64-pc-windows-gnu
cd desktop
cargo build --release --locked --target x86_64-pc-windows-gnu
```

**macOS (Universal `.app` / `.dmg`)：**
```bash
# 需要 Rust 工具链 + Xcode Command Line Tools
./scripts/build-macos.sh --universal --dmg
```

---

## 贡献者

- **[Motlysuana (`@motly-suana`)](https://github.com/motly-suana)** — 创建者与维护者
- **[minh.sys (`@bnhminh1010`)](https://github.com/bnhminh1010)** — Linux AppImage 移植、MPRIS D-Bus、系统托盘、Secret Service、自定义 EQ 预设与稳定性修复（[#1](https://github.com/motly-suana/MotlySCL/pull/1)）
- **[Bui Huy Hoang (`@dusk2608-cyber`)](https://github.com/dusk2608-cyber)** — Discover 与电台、6 套主题、变速变调 DSP、LRCLib 歌词、悬浮迷你播放器与歌单导入器（[#2](https://github.com/motly-suana/MotlySCL/pull/2)）
- **[`@JVNECZKO`](https://github.com/JVNECZKO)** — macOS Universal `.app` 移植、菜单栏托盘、媒体键、后台播放与本地密钥库（[#5](https://github.com/motly-suana/MotlySCL/pull/5)、[#7](https://github.com/motly-suana/MotlySCL/pull/7)）
- **[`@ra1n08`](https://github.com/ra1n08)** — Fedora PipeWire 音频路由、Chrome 音频恢复与单实例问题反馈（[#4](https://github.com/motly-suana/MotlySCL/issues/4)）
- **[Taha Chelly (`@taha3313`)](https://github.com/taha3313)** — 阿拉伯语字形连写、RTL/双向排版与内置 `Noto Sans Arabic` 子集（[#10](https://github.com/motly-suana/MotlySCL/pull/10)）

---

## 许可证与致谢

本项目基于 **[GPL-3.0](../../LICENSE)** 协议发布。核心 SoundCloud API 交互基础参考并改编自 [`LazerProOk1/soundcloud_mod`](https://github.com/LazerProOk1/soundcloud_mod)。完整第三方声明见 [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md)。使用本软件需自行遵守 SoundCloud 服务条款。

---

## Star History

<a href="https://www.star-history.com/?repos=motly-suana%2Fmotlyscl&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
 </picture>
</a>
