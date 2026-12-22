# Privacy Policy

[English](#english) · [Tiếng Việt](#tiếng-việt) · [Code signing policy](CODE_SIGNING_POLICY.md) · [Terms of Use](TERMS.md) · [Security Policy](SECURITY.md) · [Website (`motlysuana.org/privacy`)](https://motlysuana.org/privacy)

**Last Updated:** December 18, 2026  
**Project:** MotlySCL (Desktop App, GPL-3.0) & Motly Auth API (`motlysuana.org`, AGPL-3.0)  
**Maintainer:** Motlysuana (Open Source)

MotlySCL is an independent open-source desktop SoundCloud client. We built MotlySCL and its optional OAuth gateway (`motly-auth-api`) around data minimization: **zero analytics, zero telemetry, zero ads, and full source-code transparency**.

---

<a id="english"></a>
## 1. Summary — What We Never Collect

- **No telemetry, analytics, or crash uploaders:** MotlySCL never phones home with usage metrics, listening habits, search history, hardware fingerprints, or crash dumps.
- **No ad trackers or tracking cookies:** Neither the desktop app nor [`motlysuana.org`](https://motlysuana.org) sets advertising or behavioral cookies. (`motlysuana.org` only stores your display language preference — `en`, `vi`, `de`, `ru`, `es`, or `zh-CN` — in browser `localStorage` under `motly_lang` when selected.)
- **No password collection:** Authentication happens via your browser directly with SoundCloud (OAuth 2.1 + PKCE) or using a session token you supply locally.
- **No audio proxying:** When streaming via `motlysuana.org`, audio bytes never pass through `motlysuana.org` — `/tracks/{urn}/stream` responds with an HTTP `302 Found` directly to SoundCloud's official CDN.

## 2. Information Processed by Feature

Because software cannot work without network requests, below is the exact data processed only when you use each feature:

### A. SoundCloud Playback & Library Access
- **Direct Mode (`oauth_token` or Guest mode):** Requests go directly from your PC over pure-Rust TLS (`rustls`) to SoundCloud (`soundcloud.com`, `api-v2.soundcloud.com`, and official SoundCloud CDNs). No `motlysuana.org` gateway server is contacted. When signed in with a direct `oauth_token`, MotlySCL also fetches your last 50 SoundCloud plays (`GET /me/play-history/tracks`) on sign-in/refresh to merge into local `recent_history.json` for personalized **Made For You** mixes, and reports a single lightweight `POST /me/play-history` (~300 bytes) after 30s of active playback from local disk cache (never in Guest mode).
- **1-Click Browser OAuth Mode (`motlysuana.org` or self-hosted `motly-auth-api`):**
  - During sign-in, the gateway creates a temporary PKCE login request (`code_verifier`, `state`) expiring in `LOGIN_TTL_MINUTES` (default `10` minutes).
  - Once you click **Allow** on SoundCloud, the gateway stores your SoundCloud OAuth `access_token` and single-use `refresh_token` encrypted at rest using **AES-256-GCM** inside `/data/sessions.enc` (and optionally encrypted inside Upstash Redis over HTTPS when the server operator sets `UPSTASH_REDIS_REST_URL`), bound to an opaque random `session_id` sent strictly to `https://motlysuana.org` (or your own configured self-hosted HTTPS gateway via `custom_oauth_api_host` / `MOTLY_AUTH_API_HOST`).
  - When replaying a signed-in track from your local disk cache, MotlySCL sends one ~300-byte `GET /tracks/{urn}/stream?quality=sq` request after 30s of active playback using a non-redirecting client (`302 Redirect` only, **0 audio bytes downloaded**) so repeated cached listens still count toward your SoundCloud Listening History & Playback.
  - MotlySCL ships **zero third-party OAuth fallback hosts**. If `motlysuana.org` is unreachable, the app never silently redirects your login to another domain — you can sign in directly via manual token paste or your own self-hosted `motly-auth-api` instance.

### B. Server Logs & Rate Limiting (`motlysuana.org`)
- **Access logs (`internal/httpapi/middleware.go`):** Logs record **only** the HTTP method, URL path, status code, and latency in milliseconds. **OAuth tokens, `x-session-id` headers, and URL query strings (which carry OAuth `code` / `state`) are never written to logs.**
- **Rate limiters:** Client IP addresses are processed ephemerally in server memory strictly to prevent abuse and DDoS bursts (`/auth/login`, `/auth/login/status`), not stored as permanent user profiles.

### C. Local Data Stored on Your Computer
Everything below stays strictly on your own machine inside your config/cache directory (`%APPDATA%\MotlySCL\MotlySCL\` on Windows, `~/.config/MotlySCL/` or `~/.cache/MotlySCL/` on Linux, `~/Library/Application Support/org.motlysuana.MotlySCL/` or `~/Library/Caches/org.motlysuana.MotlySCL/` on macOS, or next to the binary in portable mode):
- **Protected Credentials (`desktop/src/platform/secrets.rs`):**
  - On **Windows**, `oauth_token` and `oauth_session_id` in `config.json` are encrypted using **Windows DPAPI** (`CryptProtectData`, tied to your Windows user account).
  - On **Linux**, credentials are stored in your desktop **Secret Service** (GNOME Keyring / KWallet under `org.motlysuana.MotlySCL`). When no unlocked Secret Service daemon is available (e.g., minimal WMs or headless sessions), MotlySCL automatically falls back to sealing credentials with **ChaCha20-Poly1305** (`ring`, `local:v1:` format) using a CSPRNG `0o600` `secrets.key` beside `config.json` rather than dropping sessions or writing plaintext to disk.
  - On **macOS**, credentials persisted in `config.json` are sealed with **ChaCha20-Poly1305** (`ring`, `local:v1:` format) using a 32-byte key stored in `secrets.key` (`0o600`) beside `config.json` and generated from the OS CSPRNG on first use, with temporary key/plaintext buffers volatile-zeroized in RAM. The macOS login Keychain is deliberately skipped so ad-hoc signed builds never prompt with repeated authorization dialogs.
- **Playback History, Resume Progress, Local Wrapped Stats, Library Cache & Media Cache:** Recent track history (`recent_history.json`, `0o600` atomic writes, capped at the last 50 tracks — works in Guest and signed-in modes), local play-count stats for on-demand Wrapped PNG export (`listening_stats.json`, `0o600` atomic writes, capped at 250 tracks, skipped in Ultra-Lite Mode, cleared when you clear listening history, and never uploaded — exported PNGs are written locally only when you click **Export Wrapped Card**), per-track playback timestamps (`playback_progress.json`, ON by default in **Settings → Performance**, disabled in Ultra-Lite Mode, `0o600` atomic writes, bounded to 200 tracks / ~4.8 KB RAM, never touches `config.json`), per-track timestamp bookmarks/chapters (`bookmarks.json`, ON by default in **Settings → Performance**, disabled in Ultra-Lite Mode, `0o600` atomic writes, bounded to 200 tracks × 64 markers, 2 MiB read cap, never synced to any server), local signed-in library snapshot (`library_cache.json`, `0o600` atomic writes, purged immediately on Sign Out or account switch), settings (`config.json`), non-DRM audio cache (configurable LRU disk cap `50 MB`–`5 GB`, default `250 MB`; 30-second CENC DRM previews are never cached permanently), optional local lyrics disk cache (`lyrics_cache/`, `0o600` atomic writes, capped at 128 tracks / `4 MiB`, `0 B` resident RAM when Lyrics is closed or hidden in Tray, cleared via **Settings → Lyrics** or **Factory Reset**), and local crash diagnostics (`crash.log`).

### D. Optional User-Triggered Integrations (Zero SoundCloud Auth Sent)
- **Synced & Karaoke Lyrics (Built-in: `https://lrclib.net`, `https://music.163.com`, `https://lyrist.vercel.app`, `https://api.lyrics.ovh`; Optional Opt-in: LyricsPlus KPOE `https://lyricsplus.binimum.org` or user-configured public `https://` mirror):** Triggered only when viewing Lyrics (and 100% disableable in **Settings → Performance**). **LyricsPlus (KPOE)** is **OFF by default** and only queried if you explicitly enable it in **Settings → Lyrics** (strictly `https://` public hosts, no redirects, `4s` timeout, `512 KiB` cap). All lyrics lookups send only public track title, artist, and duration over an isolated neutral no-redirect HTTP client — never your SoundCloud account token, cookies, or SoundCloud headers.
- **Playlist Importer:** Triggered only when pasting a URL from allowlisted services (`youtube.com`, `music.youtube.com`, `open.spotify.com`, `api.deezer.com`, `deezer.com`, `music.apple.com`, `tidal.com`, `music.amazon.*`, `resso.com` / `resso.app`), capped at 2 MiB and 5 validated HTTPS redirects, with zero SoundCloud credentials sent and zero third-party media downloaded.
- **Wi-Fi Speakers (Google Cast & DLNA/UPnP):** Runs local LAN `mDNS`/`SSDP` discovery only when opened; connects only to verified RFC1918 private LAN IPs via an ephemeral HTTP audio relay protected by a 128-bit random token. Zero SoundCloud tokens are sent to speakers.
- **Discord Rich Presence (`desktop/src/presence/discord.rs`):** Toggleable (enabled by default; holds zero sockets/tasks when idle or disabled); communicates only over Discord's local IPC socket/named pipe using App ID `1579086432742678710` (or user-configured custom ID) and passes the SoundCloud artwork HTTPS URL (or `motlyscl_logo` fallback), track title, artist, timestamps, and links locally to the Discord client on your PC (respecting **Artwork Mode: Off**). Zero SoundCloud auth headers are ever sent to Discord.
- **One-Shot Update Check:** Sends at most a single 0-byte `HEAD` request to GitHub Releases (`github.com/motly-suana/MotlySCL/releases/latest`) on startup (disableable in **Settings → About**) or manual click; never downloads executables automatically.

## 3. Data Retention, Deletion & Your Choices

- **Instant Server-Side Deletion (`POST /auth/logout`):** Clicking **Sign Out** in MotlySCL deletes your session and encrypted OAuth tokens immediately from `motlysuana.org` (disk + Redis if enabled) and wipes your local Secret Service entry / config tokens (including `.bak`).
- **Inactive Session Expiry:** Server sessions expire automatically after `SESSION_TTL_DAYS` of inactivity (`90` days default on `motlysuana.org`, refreshed on active use).
- **Upstream Revocation:** You can also revoke third-party app authorization at any time directly inside your [SoundCloud Connected Apps Settings](https://soundcloud.com/settings/connections).
- **Self-Hosting & Zero-Gateway Mode:** You may self-host [`motly-auth-api`](https://github.com/motly-suana/motly-auth-api) on your own hardware or use MotlySCL without any gateway via direct token / guest mode.

## 4. Children's Privacy

MotlySCL and `motlysuana.org` are not directed at children under the minimum age required to hold a SoundCloud account under applicable law (including GDPR/COPPA) and do not knowingly collect personal profiles for advertising.

## 5. Security & Contact

For full trust boundaries, code signing governance, and release checksum verification, see [`SECURITY.md`](SECURITY.md) and [`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md). To privately report a security or privacy issue, submit a confidential report via **[GitHub Private Security Advisories](https://github.com/motly-suana/MotlySCL/security/advisories/new)**.

---

<a id="tiếng-việt"></a>
## Tóm tắt Tiếng Việt (Chính sách Quyền riêng tư)

**MotlySCL** (GPL-3.0) và cổng đăng nhập mở **Motly Auth API (`motlysuana.org`, AGPL-3.0)** là phần mềm mã nguồn mở độc lập, vận hành theo nguyên tắc **thu thập dữ liệu tối thiểu**:

1. **Không Telemetry, Không Quảng cáo, Không Cookie theo dõi:**
   - Ứng dụng desktop không gắn SDK phân tích hành vi, không tự gửi báo cáo lỗi (`crash.log` và tối đa 50 bài lịch sử `recent_history.json` chỉ nằm cục bộ trên máy bạn).
   - Trang web `motlysuana.org` không đặt cookie quảng cáo/theo dõi (chỉ lưu lựa chọn ngôn ngữ `EN`/`VI`/`DE`/`RU`/`ES`/`简体中文` tại `localStorage` trình duyệt khi bạn bấm đổi ngôn ngữ).
2. **Dữ liệu xử lý khi bạn sử dụng từng tính năng:**
   - **Nghe nhạc & Đăng nhập 1-Click OAuth (`motlysuana.org` hoặc server tự host):** Trong lúc đăng nhập trên trình duyệt, server tạo mã PKCE tạm thời (tự hết hạn mặc định sau 10 phút). Sau khi bạn bấm *Allow* trên SoundCloud, server chỉ lưu `access_token` và `refresh_token` được **mã hóa AES-256-GCM** (trong file `/data/sessions.enc`, và tùy chọn Upstash Redis mã hóa nếu người vận hành cấu hình) gắn với `session_id` ngẫu nhiên (tự hết hạn sau `SESSION_TTL_DAYS = 90` ngày không hoạt động nếu không đăng xuất). Âm thanh **không** đi qua `motlysuana.org` — mọi yêu cầu phát trả HTTP `302` trực tiếp tới CDN SoundCloud. Khi nghe lại bài đã lưu trong cache đĩa (ở tài khoản đã đăng nhập), sau 30 giây phát thực tế ứng dụng gửi 1 tín hiệu ~300 byte (dừng ngay tại `302 Redirect`, tải 0 byte âm thanh với OAuth 1 chạm; hoặc `POST /me/play-history` với token trực tiếp; chế độ Khách không gửi gì) để lượt nghe lặp vẫn ghi nhận vào SoundCloud Listening History & Playback. Tài khoản dùng token trực tiếp cũng tự kéo 50 bài lịch sử gần nhất từ `GET /me/play-history/tracks` gộp vào `recent_history.json` để gợi ý **Dành cho bạn (Made For You)** chuẩn hơn. MotlySCL **không chứa bất kỳ máy chủ OAuth dự phòng bên thứ ba nào**; mặc định chỉ kết nối `https://motlysuana.org` (hoặc URL HTTPS tự host do bạn tự cấu hình qua `custom_oauth_api_host` / `MOTLY_AUTH_API_HOST`).
   - **Không ghi log nhạy cảm:** Nhật ký truy cập trên `motlysuana.org` chỉ ghi phương thức HTTP, đường dẫn, mã trạng thái và độ trễ; **tuyệt đối không ghi token, `x-session-id` hay query string (`code`/`state`)**. Giới hạn tốc độ (rate-limit) IP chỉ giữ tạm trong RAM để chống spam/DDoS.
   - **Bảo vệ token trên máy bạn:** Windows mã hóa bằng **Windows DPAPI**; Linux lưu vào **Secret Service** (`GNOME Keyring` / `KWallet`) và tự động chuyển dự phòng sang mã hóa **ChaCha20-Poly1305** (`local:v1:` với khóa `0o600` tại `secrets.key` cạnh `config.json`) khi desktop không có dịch vụ Secret Service — không bao giờ lưu plaintext ra ổ đĩa; macOS mã hóa **ChaCha20-Poly1305** (`ring`, định dạng `local:v1:`) bằng khóa 32-byte trong `secrets.key` (`0o600`, cạnh `config.json`, xóa vùng nhớ nhạy cảm sau khi dùng và không kích hoạt hộp thoại Keychain lặp lại trên bản ký ad-hoc). Áp dụng đồng bộ cho cả `oauth_token` và `oauth_session_id`. Lịch sử nghe (`recent_history.json`, dùng được cả khi chưa đăng nhập), thống kê lượt nghe cục bộ cho thẻ Wrapped PNG (`listening_stats.json`, giới hạn 250 bài, dừng ghi ở Ultra-Lite, tự xóa khi bạn bấm Xóa lịch sử, không gửi lên mạng), mốc nghe tiếp theo giây (`playback_progress.json`, mặc định bật và tắt được trong **Cài đặt → Hiệu năng** / Ultra-Lite, giới hạn 200 bài / ~4.8 KB RAM, không chạm `config.json`), mốc đánh dấu thời gian theo bài (`bookmarks.json`, mặc định bật và tắt được trong **Cài đặt → Hiệu năng** / Ultra-Lite, giới hạn 200 bài × 64 mốc, đọc tối đa 2 MiB, lưu cục bộ không đồng bộ lên mạng) và bản đệm thư viện (`library_cache.json`, tự xóa ngay khi đăng xuất/đổi tài khoản) đều ghi nguyên tử quyền riêng tư `0o600` hoàn toàn cục bộ trên máy.
   - **Các tính năng tùy chọn & bật/tắt độc lập:** Lời bài hát & Karaoke (nguồn mặc định: `lrclib.net` v2, `music.163.com`, `lyrist.vercel.app`, `api.lyrics.ovh`; nguồn tùy chọn **tắt mặc định** trong **Cài đặt → Lời bài hát**: LyricsPlus KPOE `lyricsplus.binimum.org` hoặc mirror `https://` công khai do bạn cấu hình — tất cả chỉ gửi tên bài/nghệ sĩ/thời lượng qua client trung lập không chuyển hướng, đệm đĩa `lyrics_cache/` `0o600` tối đa 128 bài / `4 MiB` tự xóa khi Reset, tắt hẳn được trong Cài đặt → Hiệu năng), Nhập Playlist (YouTube/YouTube Music/Spotify/Apple/Deezer/Tidal/Amazon/Resso), Loa Wi-Fi LAN (Google Cast/DLNA qua IP nội bộ RFC1918), **Discord Rich Presence** (bật mặc định nhưng tắt được bất kỳ lúc nào; IPC cục bộ, gửi URL bìa khi bật Ảnh bìa, 0 socket/tác vụ khi rảnh hoặc tắt), và Kiểm tra cập nhật 1 lần (1 request `HEAD` 0-byte tới GitHub, tắt được trong Settings). Ứng dụng **không bao giờ** đọc tệp cookie hay hồ sơ trình duyệt trên máy bạn, và các tính năng tùy chọn không bao giờ gửi token SoundCloud ra ngoài hệ thống SoundCloud.
3. **Quyền kiểm soát & Xóa dữ liệu của bạn:**
   - Bấm **Sign Out** sẽ gọi `POST /auth/logout` xóa ngay phiên và token trên `motlysuana.org`, đồng thời xóa token cục bộ và Secret Service trên máy.
   - Bạn có thể thu hồi quyền ứng dụng bất kỳ lúc nào tại [Cài đặt Kết nối SoundCloud](https://soundcloud.com/settings/connections), xóa thư mục cấu hình/cache trên máy, dùng chế độ kết nối thẳng không qua gateway, hoặc tự host `motly-auth-api`.
4. **Liên hệ bảo mật & quyền riêng tư:** Báo cáo lỗ hổng mật qua **[GitHub Private Security Advisories](https://github.com/motly-suana/MotlySCL/security/advisories/new)** (chi tiết tại [`SECURITY.md`](SECURITY.md)).
