<div align="center">

<img src="desktop/assets/icon.png" alt="MotlySCL" width="84" height="84" />

# MotlySCL

**Nghe SoundCloud trên máy tính — không cần mở tab trình duyệt.**

<sub>Ứng dụng SoundCloud desktop mã nguồn mở không chính thức cho Windows, Linux và macOS (GPL-3.0). Không trực thuộc hay được bảo trợ bởi SoundCloud.</sub>

[English](README.md) · **Tiếng Việt** · [Deutsch](docs/i18n/README.de.md) · [Русский](docs/i18n/README.ru.md) · [Español](docs/i18n/README.es.md) · [简体中文](docs/i18n/README.zh-CN.md)

[Trang chủ](https://motlysuana.org) · [Tải xuống](https://github.com/motly-suana/MotlySCL/releases/latest) · [Nhật ký phiên bản](CHANGELOG.md) · [Đo hiệu năng](docs/BENCHMARKS.md) · [Code signing policy](CODE_SIGNING_POLICY.md) · [Quyền riêng tư](PRIVACY.md) · [Bảo mật](SECURITY.md) · [Quy tắc ứng xử](CODE_OF_CONDUCT.md) · [Mã nguồn cổng Auth](https://github.com/motly-suana/motly-auth-api)

<p>
  <a href="https://motlysuana.org"><img src="https://img.shields.io/badge/Website-motlysuana.org-FF5C1A?style=for-the-badge&labelColor=1F2430&logo=googlechrome&logoColor=white" alt="Website" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="https://img.shields.io/github/v/release/motly-suana/MotlySCL?style=for-the-badge&label=Ph%C3%A1t%20h%C3%A0nh&labelColor=1F2430&color=FF5C1A&logo=github&logoColor=white" alt="Phiên bản mới nhất" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases"><img src="https://img.shields.io/github/downloads/motly-suana/MotlySCL/total?style=for-the-badge&label=L%C6%B0%E1%BB%A3t%20t%E1%BA%A3i&labelColor=1F2430&color=10B981&logo=github&logoColor=white" alt="Tổng lượt tải" /></a>
  <a href="https://github.com/motly-suana/MotlySCL/releases/latest"><img src="docs/badges/platforms.svg" alt="Windows, macOS, Linux" height="28" /></a>
</p>

<p>
  <a href="PRIVACY.md"><img src="https://img.shields.io/badge/Ri%C3%AAng%20t%C6%B0-0%25%20Telemetry-16A34A?style=for-the-badge&labelColor=1F2430&logo=adguard&logoColor=white" alt="Không Telemetry" /></a>
  <a href="SECURITY.md"><img src="https://img.shields.io/badge/To%C3%A0n%20v%E1%BA%B9n-SHA--256%20%2B%20SLSA%20Attestations-6366F1?style=for-the-badge&labelColor=1F2430&logo=letsencrypt&logoColor=white" alt="Xác thực SHA-256 và GitHub Build Attestations" /></a>
  <a href="CODE_SIGNING_POLICY.md"><img src="https://img.shields.io/badge/Code%20Signing-SignPath%20Foundation%20(Pending)-0284C7?style=for-the-badge&labelColor=1F2430&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0id2hpdGUiPjxwYXRoIGQ9Ik0xMiAxTDMgNXY2YzAgNS41NSAzLjg0IDEwLjc0IDkgMTIgNS4xNi0xLjI2IDktNi40NSA5LTEyVjVsLTktNHptLTIgMTZsLTQtNCAxLjQxLTEuNDFMMTAgMTQuMTdsNi41OS02LjU5TDE4IDlsLTggOHoiLz48L3N2Zz4%3D" alt="SignPath Foundation Code Signing (Đang chờ duyệt)" /></a>
  <!-- Khi chứng chỉ SignPath Foundation được kích hoạt, thay badge trên bằng:
  <a href="CODE_SIGNING_POLICY.md"><img src="https://img.shields.io/badge/Signed%20by-SignPath%20Foundation-10B981?style=for-the-badge&labelColor=1F2430&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0id2hpdGUiPjxwYXRoIGQ9Ik0xMiAxTDMgNXY2YzAgNS41NSAzLjg0IDEwLjc0IDkgMTIgNS4xNi0xLjI2IDktNi40NSA5LTEyVjVsLTktNHptLTIgMTZsLTQtNCAxLjQxLTEuNDFMMTAgMTQuMTdsNi41OS02LjU5TDE4IDlsLTggOHoiLz48L3N2Zz4%3D" alt="Đã ký số bởi SignPath Foundation" /></a>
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
  <img src="docs/showcase-hero.png" alt="Giao diện máy tính MotlySCL" width="100%" />
</p>

MotlySCL là trình phát SoundCloud độc lập cho máy tính — không nhúng Electron, Chromium hay WebView. Toàn bộ ứng dụng chỉ nặng ~10 MiB, rút về vài megabyte ở khay hệ thống (0% CPU) khi nghe nhạc nền, và cho phép tìm kiếm, phát bài công khai ngay lập tức mà không cần đăng nhập.

---

## Tải xuống (`v1.9.0-rc.3`)

| Hệ điều hành | Tải trực tiếp | Dung lượng | Ghi chú |
| :--- | :--- | :--- | :--- |
| **Windows (x64)** | [`MotlySCL-Setup-x64.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-Setup-x64.exe) · [`motly-scl.exe`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/motly-scl.exe) | `5.76 MiB` · `12.27 MiB` | Bộ cài per-user (không cần Admin/UAC) hoặc bản Portable chạy trực tiếp |
| **macOS (11+ Universal)** | [`MotlySCL-macos.dmg`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-macos.dmg) · [`.zip`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-macos.zip) | `12.45 MiB` · `11.57 MiB` | Hỗ trợ cả Apple Silicon (`arm64`) và Intel (`x86_64`) |
| **Linux (`x86_64`)** | [`AppImage`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-x86_64.AppImage) · [`.deb`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-x86_64.deb) · [`.rpm`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/MotlySCL-x86_64.rpm) | `9.21 MiB` · `5.21 MiB` · `5.30 MiB` | AppImage di động, Debian/Ubuntu `.deb`, Fedora/RHEL/openSUSE `.rpm` (`GLIBC >= 2.31`) |

Mọi bản phát hành đều đính kèm [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/download/v1.9.0-rc.3/SHA256SUMS.txt) tại [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases/latest). Xem **[Code signing policy](#code-signing-policy)** ([`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md)) để biết quy trình xác thực và ký số bản Windows.

<details>
<summary>Muốn cài nhanh qua dòng lệnh? (tải từ GitHub Releases và tự kiểm tra SHA256SUMS.txt)</summary>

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

## Bộ nhớ & Hiệu năng

<p align="center">
  <img src="docs/ram-comparison.png" alt="MotlySCL dùng ít hơn 73 lần RAM so với tab trình duyệt — 3.9 MB ở khay / 34.9 MB mở cửa sổ so với 246+ MB WebView2 và 286 MB tab trình duyệt" width="100%" />
</p>

| Chỉ số | **MotlySCL (`v1.9.0-rc.3`)** | Ứng dụng SoundCloud WebView2 | SoundCloud Web (Tab trình duyệt) |
| :--- | :--- | :--- | :--- |
| **Đang phát nhạc (Thu gọn xuống Tray) — Private Working Set** | **3.9 MB** (`0%` CPU) | **246+ MB** *(riêng tiến trình WebView2)* | **286 MB** |
| **Đang phát nhạc (Mở cửa sổ) — Private Working Set** | **34.9 MB** (`0%` CPU · dưới `50 MB`) | **246+ MB** *(riêng tiến trình WebView2)* | **286 MB** |
| **Dung lượng tải về / gói cài** | **5.76 MiB** (Installer) · **12.27 MiB** (`.exe`) · **5.21 MiB** (`.deb`) · **5.30 MiB** (`.rpm`) · **9.21 MiB** (AppImage) · **12.45 MiB** (`.dmg`) | **~43 MB** portable · **~220 MB** bộ cài | Cần cả trình duyệt |
| **Chạy nhân trình duyệt bên trong** | **Không** | Có (WebView2 / Chromium) | Có |

| Trạng thái | Windows 11 Task Manager (`v1.8.2` · cột Memory / Private Working Set) |
| :--- | :--- |
| **Đang phát nhạc (Thu gọn xuống Tray)** (`3.9 MB` · `0%` CPU) | <img src="docs/ram-tray.png" alt="MotlySCL Task Manager RAM khi đang phát nhạc (thu gọn xuống Tray): 3.9 MB, 0% CPU" width="713" /> |
| **Đang phát nhạc (Mở cửa sổ)** (`34.9 MB` · `0%` CPU) | <img src="docs/ram-playing.png" alt="MotlySCL Task Manager RAM khi đang phát nhạc (mở cửa sổ): 34.9 MB, 0% CPU" width="723" /> |

> **Ghi chú cách đo:** Số liệu trên đo trực tiếp bằng Windows 11 Task Manager (cột *Memory* = **Private Working Set**). Phương pháp đo đầy đủ, phân biệt Private Working Set với Private Commit và script so sánh với trình duyệt nằm tại [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) và [`scripts/bench-memory.ps1`](scripts/bench-memory.ps1).

---

## Tính năng chính

- **Phát nhạc & Chất lượng:** Phát trực tiếp luồng MP3, Ogg Opus, AAC và HLS từ máy chủ SoundCloud. Hỗ trợ Go+ HQ không DRM (`256kbps` / `160kbps`) nếu tài khoản có Go+. Các bài bị SoundCloud khóa DRM trình duyệt (Widevine/PlayReady) sẽ phát bản nghe thử 30 giây chính thức của SoundCloud kèm nhãn `PREVIEW 30S`, và khi Shuffle hoặc Auto-advance gặp bài Go+ không phát được, ứng dụng tự động bỏ qua sang bài hợp lệ kế tiếp (có chặn lặp vô hạn).
- **Điều khiển âm thanh & Đánh dấu mốc nhạc:** Equalizer 10 dải tần kèm preset tùy chỉnh, đổi tốc độ (`0.5x–2.0x`) và cao độ (`-12` đến `+12` bán cung), chuyển bài mượt (Crossfade & AutoMix), cân bằng âm lượng, lặp đoạn A–B, **Đánh dấu mốc & Khoảng nhạc bằng chuột phải** (chuột phải hoặc kéo chuột phải trên thanh sóng âm, phím tắt nhanh `B`/`Ctrl+B`, dán tracklist từ clipboard và bật lặp A–B 1 chạm lưu cục bộ trong `bookmarks.json`), hẹn giờ tắt nhạc, chọn thiết bị âm thanh đầu ra và bộ nhớ đệm đĩa tùy chỉnh (`50 MB–5 GB`).
- **Khám phá, Thư viện & Lời bài hát:** Tìm kiếm bài hát/nghệ sĩ, xem trang nghệ sĩ (kèm tab **Reposts** tải theo nhu cầu), duyệt bảng tin **Đang theo dõi** (bài mới & repost), **Cuộn vô hạn (Infinite Scroll)** trong Đã thích, Khám phá đa kệ tràn viền chuẩn SoundCloud Web & mix cá nhân hóa **Dành cho bạn** (**Daily**, **Weekly** và **Hợp gu bạn**), Radio bài liên quan, nút chuyển toàn cục **Danh sách / Lưới không viền / Sóng nhạc (Wave)** với sóng nhạc thật tải lười (LRU 32 bài ≈ ~3 KB RAM, tự xả ảnh bìa ngoài khung nhìn), xóa bài khỏi mọi danh sách, đồng bộ số lượt thích trực tiếp, dán thẳng link SoundCloud (`Ctrl+V`), hát theo **Lời bài hát phóng lớn & Karaoke chạy từng từ/âm tiết kiểu Apple Music** (tìm kiếm đa tầng thông minh qua các nguồn mặc định `LRCLIB v2` hỗ trợ `lyricsfile` từng từ, `NetEase` YRC/LRC, `Lyrist`, `Lyrics.ovh`, kèm tùy chọn bật 1 chạm **LyricsPlus (KPOE)** trong **Cài đặt → Lời bài hát** hỗ trợ mirror HTTPS tùy chỉnh, giọng bè, căn lề song ca, chấm nhạc dạo, tự giảm nhịp khung hình khi tắt Karaoke, chỉnh lệch giây theo bài và bộ nhớ đệm đĩa `0 B` RAM khi đóng/ẩn), lưu cục bộ 50 bài vừa nghe (đồng bộ lịch sử nghe SoundCloud và ghi nhận lượt nghe cache) với **Nhớ mốc nghe tiếp** bật mặc định, và nhập playlist công khai từ YouTube, YouTube Music, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso hoặc CSV.
- **Loa Wi-Fi & Discord:** Truyền nhạc trực tiếp từ thanh phát tới loa Google Cast hoặc DLNA/UPnP trong mạng LAN, và tùy chọn hiển thị bài đang nghe qua Discord Rich Presence.
- **Liquid Glass, Giao diện, Ngôn ngữ & Tối ưu hiệu năng:** **Kính lỏng OpenGL (Liquid Glass GLSL)** khúc xạ thật & làm mờ Dual Kawase trên các thanh nổi (tự dự phòng 2D & xả sạch VRAM khi thu gọn), **Nền ánh sáng động Apple Music `32×32`** trong Now Playing (`4 KB` VRAM), chuyển động lò xo mượt (gồm thu phóng ảnh bìa khớp đúng avatar trên thanh nhạc), **9 chủ đề dựng sẵn** (Kính lỏng Tối, Apple Pearl Sáng, Apple Music Nhung tối, Deezer Đậm sắc nét, OLED Đen sâu, Midnight Navy, Nord Arctic, Rosé Pine, Phẳng tối giản), 6 ngôn ngữ (English, Tiếng Việt, Deutsch, Русский, Español, 简体中文) hỗ trợ đầy đủ chữ Ả Rập RTL & CJK, trình phát thu gọn nổi (`Ctrl+M`, tự đặt gọn góc dưới bên phải vùng làm việc, ghi nhớ vị trí kéo tùy chỉnh và khôi phục trọn vẹn vị trí/kích thước/maximized cửa sổ chính khi thoát), cửa sổ **Có gì mới & So sánh Bản cũ vs Bản mới** ngay trong app (0 KB RAM heap khi đóng), xuất thẻ **Motly Wrapped** PNG cục bộ, và **Chế độ Siêu nhẹ (Ultra-Lite)** với **18 công tắc** bật/tắt riêng từng tính năng trong **Cài đặt → Hiệu năng**.
- **Tích hợp hệ điều hành:** Khay hệ thống / thanh menu macOS phát nhạc nền và bật lại cửa sổ ổn định, **nút điều khiển nhạc trên khung xem trước Taskbar Windows** (Trước / Phát-Tạm dừng / Kế tiếp bằng `ITaskbarList3`), phím media bàn phím (Windows SMTC, Linux MPRIS, macOS Now Playing), tự đưa cửa sổ cũ lên khi mở lại app, và tùy chọn kiểm tra cập nhật 1 lần (chỉ gửi 1 yêu cầu `HEAD`, không bao giờ tự tải file thực thi).

---

## Hình ảnh giao diện

<p align="center">
  <img src="docs/showcase-features.png" alt="Tổng hợp tính năng MotlySCL: Apple Pearl Sáng, Cover Focus Living Light, 9 Theme GLSL, Sóng nhạc Wave, Equalizer 10 dải, Hàng đợi AutoMix, Discord Rich Presence, So sánh Changelog và Miniplayer nổi" width="100%" />
</p>

<details>
<summary>Ảnh chụp độ phân giải gốc (12 màn hình)</summary>

- **Trang chủ Discover & Kính lỏng Liquid Glass:** [docs/preview-discover.png](docs/preview-discover.png)
- **Now Playing — Lời Karaoke phóng lớn (`Living Light 32×32`):** [docs/preview-lyrics.png](docs/preview-lyrics.png)
- **Now Playing — Cover Focus (`Living Light 32×32`):** [docs/preview-nowplaying.png](docs/preview-nowplaying.png)
- **Bài hát đã thích (Chế độ Wave & Cuộn vô hạn):** [docs/preview-library.png](docs/preview-library.png)
- **Trang nghệ sĩ (`Apple Pearl Light`):** [docs/preview-profile.png](docs/preview-profile.png)
- **9 Chủ đề & Shader Kính lỏng quang học (GLSL):** [docs/preview-appearance.png](docs/preview-appearance.png)
- **Equalizer 10 dải tần (RBJ):** [docs/preview-equalizer.png](docs/preview-equalizer.png)
- **Hàng đợi Up Next & AutoMix BPM:** [docs/preview-queue.png](docs/preview-queue.png)
- **Bảng điều chỉnh âm thanh nhanh (Quick Audio):** [docs/preview-overlays.png](docs/preview-overlays.png)
- **Playlist & Trình nhập Playlist đa nền tảng:** [docs/preview-import.png](docs/preview-import.png)
- **Cài đặt Hiệu năng & 18 công tắc Siêu nhẹ:** [docs/preview-performance.png](docs/preview-performance.png)
- **Hộp thoại Có gì mới & So sánh Bản cũ vs Bản mới:** [docs/preview-changelog.png](docs/preview-changelog.png)

</details>

---

## Đăng nhập & Quyền riêng tư hoạt động như thế nào

Bạn có thể tìm kiếm và nghe nhạc công khai ngay mà không cần tài khoản. Khi muốn đồng bộ bài đã thích, playlist và bảng tin Đang theo dõi, hãy chọn mô hình phù hợp nhất với bạn trong **Cài đặt → Tài khoản**:

### Cách A — Kết nối trực tiếp (Không qua bất kỳ máy chủ trung gian nào)
Ứng dụng chỉ kết nối thẳng từ máy bạn tới SoundCloud — không bao giờ liên hệ `motlysuana.org` và không bao giờ đọc tệp cookie hay dữ liệu trình duyệt:
- **Dán token thủ công (`F12`):** Dán `oauth_token` (hỗ trợ cả token JWT SoundCloud Web hiện đại `eyJ...` lẫn token cũ, hoặc Cookie header / cURL) lấy từ [soundcloud.com](https://soundcloud.com).

### Cách B — Đăng nhập 1 chạm trên trình duyệt (`motlysuana.org` hoặc tự host) & Chế độ kết hợp Web Boost
Do quy trình OAuth 2.1 + PKCE của SoundCloud yêu cầu `client_secret` phía máy chủ, đăng nhập 1 chạm sử dụng cổng Go mã nguồn mở [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) (AGPL-3.0):
1. **Mật khẩu nằm hoàn toàn ở SoundCloud:** Trình duyệt mở thẳng trang đăng nhập và cấp quyền chính thức của SoundCloud.
2. **Trao đổi & mã hóa phiên:** Sau khi bạn bấm **Allow**, `motlysuana.org` đổi mã OAuth và lưu phiên đã mã hóa bằng AES-256-GCM sau một `session_id` ngẫu nhiên.
3. **Âm thanh không đi qua cổng trung gian:** Mọi yêu cầu phát nhạc trả về chuyển hướng HTTP `302` thẳng tới CDN của SoundCloud.
4. **Tùy chọn Web Boost (Dual-Auth):** Cho phép ghép thêm một token Web chỉ đọc (`web_discover_token`, mã hóa tách biệt) phục vụ riêng cho các mix Discover cá nhân hóa & lịch sử nghe đa thiết bị, trong khi vẫn giữ OAuth chính thức cho Like, Theo dõi và phát nhạc ổn định.
5. **Xóa tức thì & không có máy chủ dự phòng bên thứ ba:** Bấm **Đăng xuất** sẽ xóa phiên trên máy chủ ngay lập tức. MotlySCL **không cài sẵn bất kỳ máy chủ OAuth dự phòng bên thứ ba nào** — chỉ kết nối `https://motlysuana.org` hoặc máy chủ HTTPS tự host do bạn khai báo (`"custom_oauth_api_host": "https://your-gateway.example"` trong `config.json` hoặc biến môi trường `MOTLY_AUTH_API_HOST`).

### Cam kết quyền riêng tư & bảo mật chuỗi cung ứng
Chi tiết đầy đủ: [Chính sách Quyền riêng tư](PRIVACY.md) · [Điều khoản sử dụng](TERMS.md) · [Chính sách Bảo mật](SECURITY.md) · [Code signing policy](CODE_SIGNING_POLICY.md) · [Quy tắc ứng xử](CODE_OF_CONDUCT.md)

- **Không telemetry, không quảng cáo:** Không SDK theo dõi, không tự gửi crash dump, không tự tải bản cập nhật ngầm.
- **Bảo vệ thông tin đăng nhập trên máy:** Token không bao giờ được lưu dạng văn bản thuần trong `config.json`.
- **Tách biệt hoàn toàn các tích hợp tùy chọn:** Lời bài hát & Karaoke (mặc định: `lrclib.net`, `music.163.com`, `lyrist.vercel.app`, `api.lyrics.ovh`; tùy chọn tắt sẵn trong **Cài đặt → Lời bài hát**: LyricsPlus KPOE `lyricsplus.binimum.org` hoặc mirror `https://` công khai do người dùng cấu hình), nhập playlist (chỉ các tên miền nhạc công khai trong allowlist), Discord Rich Presence (IPC cục bộ) và Cast/DLNA mạng LAN không bao giờ nhận thông tin xác thực SoundCloud của bạn.
- **Bản dựng kiểm chứng được & quét bảo mật tự động:** Toàn bộ bản phát hành build với `--locked` trên GitHub Actions khóa cứng SHA, có **GitHub Build Provenance Attestations** (`gh attestation verify <file> --owner motly-suana`), tự động quét **VirusTotal**, cùng **CodeQL** (`rust` + `actions`), **RustSec**, **Gitleaks** và **Dependabot** hàng tuần.

---

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> **Trạng thái:** Hồ sơ đăng ký đang chờ SignPath Foundation phê duyệt. Các bản Windows tới `v1.9.0-rc.3` hiện xác thực qua [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) (`motly-scl --verify-sha256`); sau khi được duyệt, các bản phát hành Windows từ GitHub Actions (`MotlySCL-Setup-x64.exe` và `motly-scl.exe`) sẽ được ký Authenticode với chứng chỉ cấp cho **SignPath Foundation**.

- **Chính sách đầy đủ:** [`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md) · [`motlysuana.org/code-signing`](https://motlysuana.org/code-signing)
- **Phân quyền thành viên (dự án cá nhân duy trì độc lập, bật MFA/2FA trên GitHub & SignPath):**
  - **Committers / Authors:** Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
  - **Reviewers:** Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
  - **Approvers:** Motlysuana ([`@motly-suana`](https://github.com/motly-suana))
- **Toàn vẹn build & ký số:** Chỉ ký file Windows biên dịch trên GitHub Actions ([`.github/workflows/release.yml`](.github/workflows/release.yml)) từ tag phát hành với `--locked`; không bao giờ ký bản build cục bộ hay PR, mọi yêu cầu ký đều được duyệt thủ công.
- **Chính sách quyền riêng tư:** Ứng dụng không thu thập telemetry/analytics và không gửi dữ liệu ra mạng ngoài phạm vi phát nhạc SoundCloud hoặc tính năng người dùng chủ động kích hoạt — xem [`PRIVACY.md`](PRIVACY.md) và [`SECURITY.md`](SECURITY.md).

---

## Phím tắt

| Phím tắt | Chức năng |
| :--- | :--- |
| `Space` | Phát / Tạm dừng |
| `Trái` / `Phải` hoặc `J` / `L` | Tua `-5s` / `+5s` |
| `Ctrl + Phải` / `Ctrl + Trái` | Bài tiếp theo / Bài trước |
| `M` | Tắt / Bật tiếng |
| `Cuộn chuột trên loa` | Tăng / giảm âm lượng `±5%` |
| `Ctrl + V` | Mở nhanh link SoundCloud |
| `Chuột phải vào bài hát` | Phát tiếp theo, Di chuyển Lên/Xuống, Sao chép link, Xem nghệ sĩ, Thích |
| `Ctrl + M` *(macOS: `⇧⌘M`)* | Bật / Tắt trình phát thu gọn nổi |
| `Ctrl + F` | Tập trung ô tìm kiếm |
| `Ctrl + +` / `-` / `0` | Phóng to / Thu nhỏ giao diện |
| `?` hoặc `Ctrl + /` | Mở bảng phím tắt |
| `Esc` | Đóng hộp thoại / Đang phát / Miniplayer |
| Phím Media | Phát, Tạm dừng, Chuyển bài, Tua (hoạt động cả khi ẩn khay) |

*(Trên macOS, phím `Ctrl` tương ứng với `⌘`.)*

---

## Lộ trình phát triển

- [x] **v1.7:** Mã hóa Windows DPAPI & Linux Secret Service, Linux AppImage (`MPRIS`, tray), Discover, Radio, lời bài hát đồng bộ, nhập playlist, 6 giao diện, Miniplayer, kiểm tra cập nhật.
- [x] **v1.8:** macOS Universal `.dmg`/`.zip` (Apple Silicon + Intel), Discord Rich Presence, loa Google Cast & DLNA, 16 công tắc Hiệu năng (gồm nhớ mốc nghe tiếp), xuất thẻ Motly Wrapped PNG cục bộ, đóng gói Windows Inno Setup per-user + Scoop/Winget & Linux `.deb`/`.rpm`, tối ưu đỉnh RAM khởi động & nạp đủ bài trong Album, bảng tin Đang theo dõi theo nhu cầu, 6 ngôn ngữ + chữ Ả Rập RTL, nhập playlist YouTube, lịch sử & bộ đệm thư viện cục bộ, nạp font hệ thống bằng `mmap`, GitHub Build Attestations, tự động quét VirusTotal và CI bảo mật CodeQL/RustSec/Gitleaks.
- [x] **v1.9 (`v1.9.0-rc.2`):** Khám phá đa kệ chuẩn SoundCloud Web & mix Made For You, Dual-Auth Web Boost & hỗ trợ JWT Web mới, 3 chế độ List / Grid / Wave với sóng nhạc thật tải lười, tab Reposts trang Nghệ sĩ, đánh dấu mốc thời gian & kéo chuột phải lặp A–B, xóa bài khỏi mọi danh sách, đồng bộ số lượt thích chuẩn xác, cuộn vô hạn cho Đã thích, tự bỏ qua bài Go+ không phát được, đặt vị trí Miniplayer thông minh & khôi phục trọn vẹn cửa sổ chính, nút điều khiển nhạc trên Taskbar Thumbnail Windows (`ITaskbarList3`), sửa triệt để khôi phục từ System Tray, ảo hóa danh sách/lưới và bỏ hoàn toàn quét cookie trình duyệt.
- [x] **v1.9 (`v1.9.0-rc.3`) — Đại tu Liquid Glass:** Shader kính lỏng OpenGL thật trên thanh nổi kèm dự phòng 2D, nền ánh sáng động Apple Music `32×32` trong Now Playing (`4 KB` VRAM), lời bài hát phóng lớn & Karaoke chạy từng chữ từ 4 nguồn công khai (giới hạn timeout 12 giây, hủy tìm tức thì & chỉnh lệch giây theo bài), 9 chủ đề (thêm Apple Pearl Sáng, Apple Music Nhung tối, Deezer Đậm sắc nét), chuyển động lò xo mượt cho Sidebar/overlay & thu phóng ảnh bìa khớp avatar Player Bar, thẻ Standard Material 2D, giảm RAM phát nhạc nền ở Tray & khi thu nhỏ (`#48`), bảo vệ khôi phục ngữ cảnh OpenGL, cùng hộp thoại Có gì mới & So sánh Bản cũ vs Bản mới không tốn RAM.
- [ ] **Tiếp theo:** Phím tắt toàn cục tùy chỉnh, kéo thả sắp xếp & ghim playlist, phát file nhạc cục bộ + đánh dấu cue cho mixset, và phân phối qua Homebrew Cask / AUR.

---

## Kiến trúc bên dưới (Under the Hood)

Dành cho lập trình viên và cộng tác viên quan tâm đến chi tiết kỹ thuật:

- **Giao diện & Vòng lặp sự kiện:** Viết bằng Rust với `winit`, `glutin` và `egui_glow` trực tiếp (runner tùy biến tại `desktop/src/platform/runner.rs`, không dùng `ControlFlow::Poll`). Chọn cấu hình OpenGL tối giản (`num_samples=0, depth=0, stencil=0`).
- **Xử lý âm thanh:** `rodio`, `cpal`, `symphonia`, `ogg`, `opus-decoder`, bộ lọc Equalizer 10 dải RBJ biquad kèm Auto-Headroom, WSOLA chỉnh tốc độ/cao độ, và `panic = "unwind"` (`catch_unwind`) cô lập lỗi giải mã.
- **Mạng & TLS:** `reqwest` + `rustls` (không phụ thuộc OpenSSL / `native-tls`). Giải mã HLS AES-128-CBC bằng Rust (`api/hls_crypto.rs`).
- **Quản lý bộ nhớ:** Ánh xạ font hệ thống chỉ đọc qua OS `mmap` (`platform/font_mmap.rs`); xả toàn bộ font atlas nặng, texture GPU và dữ liệu tab nền khi thu nhỏ. Phát nhạc nền chạy trên luồng `bg-playback` ngủ chờ sự kiện (`audio/headless.rs`).
- **Mã hóa thông tin đăng nhập:** Windows DPAPI (`CryptProtectData`), Linux Secret Service (`org.motlysuana.MotlySCL`) có dự phòng `ChaCha20-Poly1305` (`local:v1:` + `secrets.key` quyền `0600`), và `ChaCha20-Poly1305` trên macOS.
- **Đường dẫn tệp cấu hình:**
  - **Windows:** `%APPDATA%\MotlySCL\MotlySCL\config\config.json`
  - **Linux:** `~/.config/MotlySCL/config.json` *(mặc định chạy XWayland để đổi kích thước mượt; đặt `MOTLY_FORCE_WAYLAND=1` để dùng Wayland gốc)*
  - **macOS:** `~/Library/Application Support/org.motlysuana.MotlySCL/config.json`
  - **Chế độ Portable:** Tạo tệp `config.json` trống cạnh tệp thực thi.

### Biên dịch từ mã nguồn

Sử dụng `desktop/Cargo.lock` đã khóa sẵn với cờ `--locked`:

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

**Biên dịch chéo Windows `.exe` từ Linux:**
```bash
sudo apt-get install -y mingw-w64
rustup target add x86_64-pc-windows-gnu
cd desktop
cargo build --release --locked --target x86_64-pc-windows-gnu
```

**macOS (Universal `.app` / `.dmg`):**
```bash
# Yêu cầu Rust toolchain + Xcode Command Line Tools
./scripts/build-macos.sh --universal --dmg
```

---

## Đóng góp

- **[Motlysuana (`@motly-suana`)](https://github.com/motly-suana)** — Tác giả & Duy trì dự án
- **[minh.sys (`@bnhminh1010`)](https://github.com/bnhminh1010)** — Bản Linux AppImage, MPRIS D-Bus, khay hệ thống, Secret Service, preset EQ & sửa lỗi ổn định ([#1](https://github.com/motly-suana/MotlySCL/pull/1))
- **[Bui Huy Hoang (`@dusk2608-cyber`)](https://github.com/dusk2608-cyber)** — Discover & Radio, 6 giao diện, Speed/Pitch DSP, lời bài hát LRCLib, Miniplayer nổi & Trình nhập Playlist ([#2](https://github.com/motly-suana/MotlySCL/pull/2))
- **[`@JVNECZKO`](https://github.com/JVNECZKO)** — Bản macOS Universal `.app`, menu bar tray, phím media, phát nền & kho khóa cục bộ ([#5](https://github.com/motly-suana/MotlySCL/pull/5), [#7](https://github.com/motly-suana/MotlySCL/pull/7))
- **[`@ra1n08`](https://github.com/ra1n08)** — Báo lỗi định tuyến âm thanh Fedora PipeWire, khôi phục âm thanh Chrome & single-instance ([#4](https://github.com/motly-suana/MotlySCL/issues/4))
- **[Taha Chelly (`@taha3313`)](https://github.com/taha3313)** — Hiển thị chữ Ả Rập, bố cục RTL/bidi & gói font `Noto Sans Arabic` rút gọn ([#10](https://github.com/motly-suana/MotlySCL/pull/10))

---

## Giấy phép & Ghi nhận

Phát hành theo giấy phép **[GPL-3.0](LICENSE)**. Phần nền tảng giao tiếp SoundCloud API được kế thừa và điều chỉnh từ [`LazerProOk1/soundcloud_mod`](https://github.com/LazerProOk1/soundcloud_mod). Toàn bộ ghi nhận bên thứ ba nằm tại [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md). Người dùng tự chịu trách nhiệm tuân thủ Điều khoản sử dụng của SoundCloud.

---

## Lịch sử Sao (Star History)

<a href="https://www.star-history.com/?repos=motly-suana%2Fmotlyscl&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=motly-suana/motlyscl&type=date&legend=bottom-right" />
 </picture>
</a>
