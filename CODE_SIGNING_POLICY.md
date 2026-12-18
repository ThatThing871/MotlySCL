# Code signing policy

[English README](README.md) · [Tiếng Việt README](README.vi.md) · [Privacy Policy](PRIVACY.md) · [Security Policy](SECURITY.md) · [Terms of Use](TERMS.md) · [GPL-3.0 License](LICENSE) · [Website (`motlysuana.org/code-signing`)](https://motlysuana.org/code-signing)

**Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).**

> **Current Status:** Application submitted / pending [SignPath Foundation](https://signpath.org/) approval. Windows binaries up to `v1.9.0-rc.3` are currently unsigned and verified via [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) and `motly-scl --verify-sha256`. Once approved, official Windows release builds published through GitHub Actions will be Authenticode-signed via SignPath.io with a certificate issued to **SignPath Foundation**.

---

## 1. Publisher Identity

- The free open-source code signing certificate is issued to **SignPath Foundation**, not to MotlySCL or its maintainer individually.
- Once active, Windows will display **SignPath Foundation** as the verified publisher on official signed Windows releases, while the binary identifies itself as **MotlySCL** via its native Windows PE version and product metadata (`desktop/build.rs`).

---

## 2. Scope — What Is Signed

Code signing via SignPath.io applies **exclusively** to official Windows release binaries built from this public repository (`https://github.com/motly-suana/MotlySCL`) via GitHub Actions (`.github/workflows/release.yml`):

- `MotlySCL-Setup-x64.exe` — Official Windows x64 per-user Inno Setup installer (and the `motly-scl.exe` binary bundled inside it)
- `motly-scl.exe` — Official Windows x64 portable executable

**Strict Exclusions:**
- Locally compiled developer binaries are **never** submitted for signing.
- Pull requests, forks, nightly/untagged commits, and third-party tools are **never** signed.
- Non-Windows packages (`MotlySCL-x86_64.AppImage`, `.deb`, `.rpm`, `MotlySCL-macos.dmg`, `MotlySCL-macos.zip`) are outside Authenticode scope and remain verified via [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) (plus ad-hoc macOS `codesign`).

---

## 3. Team Roles & Members

MotlySCL is an independent solo-maintained open-source project. All team roles below are documented transparently in accordance with [SignPath Foundation terms](https://signpath.org/terms):

| Role | Member(s) | Responsibilities |
| :--- | :--- | :--- |
| **Committers / Authors** | **Motlysuana** ([`@motly-suana`](https://github.com/motly-suana)) | Sole repository owner with direct commit access to `motly-suana/MotlySCL`. |
| **Reviewers** | **Motlysuana** ([`@motly-suana`](https://github.com/motly-suana)) | Reviews, verifies, and merges all external community pull requests before inclusion; external contributors do not hold direct commit or signing permissions. |
| **Approvers** | **Motlysuana** ([`@motly-suana`](https://github.com/motly-suana)) | Sole authorized approver who manually reviews and approves every release signing request inside SignPath before any signature is issued. |

- **Account Security:** Multi-Factor Authentication (MFA / 2FA) is enforced on both GitHub and SignPath accounts for all listed roles.
- **No Unattended Signing:** Every individual release signing request requires explicit manual approval by an authorized Approver in SignPath.

---

## 4. Build & Supply-Chain Integrity

- **Trusted Public CI Only:** Signed artifacts are compiled exclusively on clean, ephemeral GitHub-hosted runners (`windows-latest`) by the public workflow [`.github/workflows/release.yml`](.github/workflows/release.yml) triggered only from maintainer-pushed release tags (`v*`).
- **Locked Dependencies:** All Rust dependencies are pinned in [`desktop/Cargo.lock`](desktop/Cargo.lock), and every CI and release build enforces `cargo build --release --locked` and `cargo test --locked`.
- **HSM-Backed Keys:** Maintainers never possess or download the private signing key; signing keys remain isolated inside SignPath's Hardware Security Module (HSM).
- **Published Checksums:** Every GitHub Release publishes [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) alongside all binaries, verifiable offline via `motly-scl --verify-sha256` or OS SHA-256 tools.

---

## 5. Privacy Policy & Network Communication

Full details are documented in our **[Privacy Policy](PRIVACY.md)** ([`motlysuana.org/privacy`](https://motlysuana.org/privacy)) and **[Security Policy](SECURITY.md)**.

- MotlySCL contains **no telemetry, no analytics, no ad trackers, no crash uploaders, and no background auto-updaters**.
- This program will not transfer any information to other networked systems unless required for its core SoundCloud playback functionality or specifically requested by the user or the person installing or operating it:
  - **Core streaming:** Connects directly via pure-Rust TLS (`rustls`) to official SoundCloud endpoints (`soundcloud.com`, `api-v2.soundcloud.com`, and SoundCloud media/artwork CDNs).
  - **Optional 1-Click Browser OAuth:** Connects strictly to the open-source Go OAuth 2.1 PKCE gateway [`https://motlysuana.org`](https://motlysuana.org) ([`motly-suana/motly-auth-api`](https://github.com/motly-suana/motly-auth-api), AGPL-3.0) or a user-configured self-hosted HTTPS instance — with **zero** third-party fallback hosts and zero audio proxying (HTTP `302` direct to SoundCloud CDN). Direct token paste and Guest mode do not contact `motlysuana.org` at all, and MotlySCL never reads browser profile or cookie databases.
  - **Optional user-triggered modules:** Synced lyrics (`lrclib.net`), allowlisted public playlist importer, local LAN Wi-Fi Speakers (Google Cast/DLNA over RFC1918 LAN IPs), local Discord IPC Rich Presence, and a toggleable one-shot 0-byte `HEAD` update check to GitHub Releases. None of these ever receive SoundCloud credentials, and every optional module can be disabled independently in **Settings → Performance**.

---

## 6. Open-Source License & Eligibility Compliance

- **License:** 100% open source under the OSI-approved **[GNU General Public License v3.0 (GPL-3.0)](LICENSE)** with no commercial dual-licensing and no proprietary code components (only standard OS/toolchain system libraries are linked).
- **Free Distribution:** All releases are distributed free of charge on [GitHub Releases](https://github.com/motly-suana/MotlySCL/releases) and [`motlysuana.org`](https://motlysuana.org).
- **Clean Software:** MotlySCL contains no malware, potentially unwanted programs (PUPs), DRM bypasses (CENC DRM tracks play only SoundCloud's official 30-second preview), or security-control bypasses.
- **Conduct:** Project maintainers adhere to the [SignPath Foundation Code of Conduct](https://signpath.org/terms).

---

## 7. Verifying Signed & Published Binaries

**Verify Authenticode Signature (Windows — once SignPath signing is active):**
1. Right-click `MotlySCL-Setup-x64.exe` or `motly-scl.exe` → **Properties** → **Digital Signatures**.
2. Confirm the signer name is **SignPath Foundation** and the signature status is valid.
3. Or via PowerShell:
   ```powershell
   Get-AuthenticodeSignature .\MotlySCL-Setup-x64.exe
   ```

**Verify SHA-256 Checksum (All Releases & Platforms):**
```powershell
# Windows (PowerShell)
Get-FileHash .\MotlySCL-Setup-x64.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
```bash
# Built-in CLI verifier
motly-scl --verify-sha256 MotlySCL-Setup-x64.exe SHA256SUMS.txt
```

---

## Tóm tắt Tiếng Việt (Chính sách Ký số Mã nguồn)

**Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).**

- **Trạng thái hiện tại:** Dự án đang gửi hồ sơ đăng ký chữ ký số mã nguồn mở miễn phí từ **SignPath Foundation**. Các bản Windows tới `v1.9.0-rc.3` hiện xác thực qua [`SHA256SUMS.txt`](https://github.com/motly-suana/MotlySCL/releases/latest) và `motly-scl --verify-sha256`; ngay khi được phê duyệt, các bản phát hành Windows chính thức từ GitHub Actions (`MotlySCL-Setup-x64.exe` và `motly-scl.exe`) sẽ được ký Authenticode với tên nhà phát hành **SignPath Foundation**.
- **Phân quyền dự án:** Do là dự án mã nguồn mở cá nhân duy trì độc lập, [`@motly-suana`](https://github.com/motly-suana) đảm nhận cả 3 vai trò **Committers / Authors**, **Reviewers** và **Approvers** (bắt buộc bật bảo mật 2 lớp MFA/2FA trên GitHub & SignPath, duyệt thủ công từng yêu cầu ký).
- **Quy trình build sạch:** Chỉ ký tệp biên dịch trên GitHub Actions (`.github/workflows/release.yml`, khóa chặt `Cargo.lock` với `--locked`) từ thẻ tag phát hành chính thức; tuyệt đối không ký file build trên máy cá nhân hay pull request chưa duyệt.
- **Quyền riêng tư & Giấy phép:** 100% mã nguồn mở **GPL-3.0**, hoàn toàn miễn phí, không telemetry/quảng cáo (xem chi tiết tại [`PRIVACY.md`](PRIVACY.md) và [`SECURITY.md`](SECURITY.md)).
