# Terms of Use & Service

[English](#english) · [Tiếng Việt](#tiếng-việt) · [Privacy Policy](PRIVACY.md) · [Security Policy](SECURITY.md) · [License (GPL-3.0)](LICENSE) · [Website (`motlysuana.org/terms`)](https://motlysuana.org/terms)

**Last Updated:** December 7, 2026  
**Scope:** `MotlySCL` desktop client (`github.com/motly-suana/MotlySCL`) and public gateway `https://motlysuana.org` (`github.com/motly-suana/motly-auth-api`).

By downloading, running, or accessing `MotlySCL` or `https://motlysuana.org`, you agree to these Terms of Use and our [Privacy Policy](PRIVACY.md).

---

<a id="english"></a>
## 1. Open-Source License & Attribution

- **MotlySCL** is free, open-source software released under the **[GNU General Public License v3.0 (GPL-3.0-only)](LICENSE)**, and the companion OAuth gateway **motly-auth-api** is released under the **[GNU Affero General Public License v3.0 (AGPL-3.0-only)](https://github.com/motly-suana/motly-auth-api/blob/main/LICENSE)**. Your rights to inspect, copy, modify, and redistribute source code are governed strictly by those licenses.
- Original MIT notices for foundational components adapted from `LazerProOk1/soundcloud_mod` and all bundled third-party dependency notices are preserved in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

## 2. Independent Project & Trademark Disclaimer

- **MotlySCL** and **Motly Auth API (`motlysuana.org`)** are independent community-built tools and are **NOT affiliated with, endorsed, sponsored, maintained, or certified by SoundCloud Global Limited & Co. KG ("SoundCloud")**.
- "SoundCloud", "SoundCloud Go+", and other third-party platform names remain trademarks of their respective owners and are used strictly to indicate compatibility.

## 3. Lawful Use, DRM Respect & Third-Party Terms

- **Third-Party Terms:** When accessing SoundCloud (or optional metadata services such as LRCLib or public Spotify/Apple/Deezer/Tidal/Amazon/Resso playlist URLs), **you are solely responsible** for complying with their respective Terms of Service and applicable copyright laws in your jurisdiction.
- **No DRM Bypass & No Offline Piracy Tools:** MotlySCL contains **no Widevine/PlayReady CDM bypasses, no DRM circumvention, and no media rippers/downloaders**. DRM-restricted Go+ tracks fall back solely to SoundCloud's official 30-second preview (`PREVIEW 30S`), and non-DRM local audio caches follow standard player streaming behavior strictly for personal playback.
- **Prohibited Conduct:** You agree NOT to use MotlySCL or `motlysuana.org` to scrape bulk datasets, redistribute copyrighted media, evade API quotas/rate limits, launch denial-of-service traffic, or attack other users or hosts.

## 4. Public OAuth Gateway (`motlysuana.org`) Terms

- **Best-Effort Public Service (Zero SLA):** `https://motlysuana.org` is provided free of charge for 1-click OAuth 2.1 + PKCE convenience without any uptime guarantee or Service Level Agreement.
- **Rate Limits & Suspension:** The gateway enforces per-IP and per-session rate limits (`AuthLimiter`, `StatusLimiter`, `SessionLimiter`). The operator reserves the right to throttle abusive clients, purge inactive sessions (default `SESSION_TTL_DAYS = 90`), rotate keys, or shut down/modify the hosted service at any time without prior notice.
- **Alternatives Always Available:** Because `motly-auth-api` is open source (AGPL-3.0-only), you can self-host your own OAuth gateway (via `custom_oauth_api_host` or `MOTLY_AUTH_API_HOST`) or use MotlySCL without any hosted gateway via Direct Mode. MotlySCL ships zero third-party fallback OAuth hosts.

## 5. No Warranty (GPL-3.0 Sections 15–16)

THERE IS NO WARRANTY FOR THE PROGRAM OR HOSTED GATEWAY, TO THE EXTENT PERMITTED BY APPLICABLE LAW. BOTH ARE PROVIDED **"AS IS"** WITHOUT WARRANTY OF ANY KIND, EITHER EXPRESSED OR IMPLIED, INCLUDING WITHOUT LIMITATION THE IMPLIED WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE, NON-INFRINGEMENT, OR CONTINUOUS COMPATIBILITY WITH UPSTREAM APIS (SOUNDCLOUD OR THIRD-PARTY ENDPOINTS MAY CHANGE WITHOUT NOTICE).

## 6. Limitation of Liability

IN NO EVENT SHALL THE AUTHORS, MAINTAINERS, OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING LOSS OF DATA, ACCOUNT RESTRICTIONS IMPOSED BY UPSTREAM PLATFORMS, OR BUSINESS INTERRUPTION) ARISING IN ANY WAY OUT OF THE USE OF OR INABILITY TO USE THIS SOFTWARE OR GATEWAY.

## 7. Updates to These Terms & Contact

We may update these Terms and [`PRIVACY.md`](PRIVACY.md) as features evolve; all revisions are transparently recorded in public Git history. For legal/privacy inquiries or confidential vulnerability reports, see [`SECURITY.md`](SECURITY.md) / **[GitHub Private Security Advisories](https://github.com/motly-suana/MotlySCL/security/advisories/new)**.

---

<a id="tiếng-việt"></a>
## Tóm tắt Tiếng Việt (Điều khoản Sử dụng)

Khi tải về hoặc sử dụng ứng dụng **MotlySCL** hay cổng OAuth **`motlysuana.org`**, bạn đồng ý với các điều khoản sau cùng [Chính sách Quyền riêng tư](PRIVACY.md):

1. **Giấy phép Mã nguồn mở (GPL-3.0 & AGPL-3.0):** `MotlySCL` được phát hành miễn phí theo **GNU GPL v3.0 (`GPL-3.0-only`)** ([LICENSE](LICENSE)), giữ nguyên các thông báo bản quyền bên thứ ba trong [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md); cổng OAuth `motly-auth-api` phát hành theo **GNU Affero GPL v3.0 (`AGPL-3.0-only`)** ([motly-auth-api LICENSE](https://github.com/motly-suana/motly-auth-api/blob/main/LICENSE)).
2. **Dự án Độc lập & Nhãn hiệu:** MotlySCL là dự án cộng đồng **không liên kết, không đại diện và không được bảo trợ bởi SoundCloud**. Mọi tên gọi/nhãn hiệu thuộc về chủ sở hữu tương ứng.
3. **Trách nhiệm người dùng & Tôn trọng DRM:**
   - Bạn tự chịu trách nhiệm tuân thủ Điều khoản Sử dụng của SoundCloud (và các dịch vụ bạn chủ động mở như LRCLib hoặc URL playlist công khai) cũng như luật bản quyền tại nơi cư trú.
   - MotlySCL **không phá khóa DRM** (bài khóa Widevine/PlayReady chỉ phát bản nghe thử 30s chính thức `PREVIEW 30S`), **không tích hợp công cụ tải lậu**, và cấm lợi dụng app/gateway để cào dữ liệu hàng loạt, vượt giới hạn rate-limit hoặc phá hoại hệ thống.
4. **Dịch vụ cổng OAuth công cộng `motlysuana.org`:**
   - Cung cấp miễn phí theo khả năng tốt nhất (**không cam kết SLA / uptime 100%**), có áp dụng giới hạn tốc độ chống spam. Người vận hành có quyền giới hạn IP lạm dụng, dọn phiên hết hạn, hoặc ngừng máy chủ công cộng bất cứ lúc nào (bạn luôn có thể tự host `motly-auth-api` hoặc kết nối trực tiếp không qua gateway).
5. **Miễn trừ Bảo đảm & Trách nhiệm ("AS IS" theo GPL-3.0):**
   - Phần mềm và gateway được cung cấp **"nguyên trạng" (AS IS)**, không bảo đảm hoạt động liên tục nếu SoundCloud hay dịch vụ ngoài thay đổi API, và tác giả/người đóng góp không chịu trách nhiệm pháp lý đối với thiệt hại gián tiếp, mất dữ liệu hay hạn chế tài khoản từ phía dịch vụ gốc.
6. **Cập nhật & Liên hệ:** Mọi chỉnh sửa điều khoản đều được công khai trong lịch sử Git và tại [`motlysuana.org/terms`](https://motlysuana.org/terms). Liên hệ bảo mật riêng tư qua [`SECURITY.md`](SECURITY.md).
