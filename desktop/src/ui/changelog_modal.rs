// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Zero-RAM in-app What's New, full release history, and Old-vs-New version comparison modal.
//!
//! All release notes live in compile-time static `.rodata` slices (`&'static`), allocating zero
//! heap memory and issuing zero network requests. When closed, the modal holds only a ~32-byte
//! `Copy` state struct and consumes 0 CPU / 0 VRAM.

use egui::{
    vec2, Align2, Area, Color32, CornerRadius, CursorIcon, Id, Order, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};

use crate::i18n::Language;
use crate::ui::icons::{paint_brand_mark, paint_lucide, LUCIDE_CHECK, LUCIDE_X};
use crate::ui::overlays::popover_circle_icon_btn;
use crate::ui::theme::{
    bold, glass, is_light_theme, regular, semibold, ui_text_muted, ui_text_primary,
    ui_text_secondary, with_alpha, ACCENT, GREEN_GO,
};
use crate::ui::widgets::{card_divider, chip_toggle, paint_floating_glass_panel, pill_button};

/// Release identifier paired with `CARGO_PKG_VERSION` so any package version bump OR new top
/// changelog entry triggers the post-update What's New dialog exactly once.
pub const CHANGELOG_HEAD_ID: &str = "1.9.0-rc.3";

/// Compile-time unique version stamp persisted in `config.json` (`last_seen_version`).
pub const EFFECTIVE_RELEASE_STAMP: &str = env!("CARGO_PKG_VERSION");

const GITHUB_RELEASES_URL: &str = "https://github.com/motly-suana/MotlySCL/releases";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeTag {
    New,
    Improved,
    Fixed,
    Security,
}

impl ChangeTag {
    fn label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::Vietnamese, Self::New) => "MỚI",
            (Language::Vietnamese, Self::Improved) => "NÂNG CẤP",
            (Language::Vietnamese, Self::Fixed) => "SỬA LỖI",
            (Language::Vietnamese, Self::Security) => "BẢO MẬT",
            (Language::German, Self::New) => "NEU",
            (Language::German, Self::Improved) => "VERBESSERT",
            (Language::German, Self::Fixed) => "BEHOBEN",
            (Language::German, Self::Security) => "SICHERHEIT",
            (Language::Russian, Self::New) => "НОВОЕ",
            (Language::Russian, Self::Improved) => "УЛУЧШЕНО",
            (Language::Russian, Self::Fixed) => "ИСПРАВЛЕНО",
            (Language::Russian, Self::Security) => "БЕЗОП.",
            (Language::Spanish, Self::New) => "NUEVO",
            (Language::Spanish, Self::Improved) => "MEJORA",
            (Language::Spanish, Self::Fixed) => "CORREGIDO",
            (Language::Spanish, Self::Security) => "SEGURIDAD",
            (Language::ChineseSimplified, Self::New) => "新增",
            (Language::ChineseSimplified, Self::Improved) => "优化",
            (Language::ChineseSimplified, Self::Fixed) => "修复",
            (Language::ChineseSimplified, Self::Security) => "安全",
            (_, Self::New) => "NEW",
            (_, Self::Improved) => "IMPROVED",
            (_, Self::Fixed) => "FIXED",
            (_, Self::Security) => "SECURITY",
        }
    }

    fn color(self, accent: Color32) -> Color32 {
        match self {
            Self::New => accent,
            Self::Improved => Color32::from_rgb(56, 189, 248),
            Self::Fixed => GREEN_GO,
            Self::Security => Color32::from_rgb(168, 85, 247),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ChangeItem {
    pub tag: ChangeTag,
    pub en: &'static str,
    pub vi: &'static str,
}

impl ChangeItem {
    const fn new(en: &'static str, vi: &'static str) -> Self {
        Self { tag: ChangeTag::New, en, vi }
    }

    const fn improved(en: &'static str, vi: &'static str) -> Self {
        Self { tag: ChangeTag::Improved, en, vi }
    }

    const fn fixed(en: &'static str, vi: &'static str) -> Self {
        Self { tag: ChangeTag::Fixed, en, vi }
    }

    fn text(self, lang: Language) -> &'static str {
        match lang {
            Language::Vietnamese => self.vi,
            _ => self.en,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ReleaseNote {
    pub version: &'static str,
    pub short_label_en: &'static str,
    pub short_label_vi: &'static str,
    pub date: &'static str,
    pub title_en: &'static str,
    pub title_vi: &'static str,
    pub summary_en: &'static str,
    pub summary_vi: &'static str,
    pub items: &'static [ChangeItem],
}

impl ReleaseNote {
    pub fn short_label(self, lang: Language) -> &'static str {
        match lang {
            Language::Vietnamese => self.short_label_vi,
            _ => self.short_label_en,
        }
    }

    fn title(self, lang: Language) -> &'static str {
        match lang {
            Language::Vietnamese => self.title_vi,
            _ => self.title_en,
        }
    }

    fn summary(self, lang: Language) -> &'static str {
        match lang {
            Language::Vietnamese => self.summary_vi,
            _ => self.summary_en,
        }
    }
}

const RC3_ITEMS: &[ChangeItem] = &[
    ChangeItem::new("Real OpenGL Liquid Glass GLSL shader (Dual Kawase blur, lens refraction, Fresnel rim highlights) exclusively on floating chrome (Player Capsule, Sidebar, Queue Drawer, Popovers, Miniplayer) with automatic 2D fallback.", "Shader kính lỏng OpenGL thật (làm mờ Dual Kawase, khúc xạ thấu kính, viền sáng Fresnel) cho các lớp nổi (Thanh nhạc, Sidebar, Hàng đợi, Popover, Miniplayer) kèm tự động dự phòng 2D."),
    ChangeItem::new("Apple Music Living Light 32x32 fluid cover shader in Now Playing (Cover Focus, Lyrics & Queue) using 4 KB VRAM and zero extra FBOs.", "Nền ánh sáng động kiểu Apple Music (32x32 từ ảnh bìa) trong Now Playing (Cover Focus, Lời bài hát, Hàng đợi), chỉ tốn 4 KB VRAM và 0 FBO phụ."),
    ChangeItem::new("Giant Apple Music-style Synced & Word-by-Word Karaoke Lyrics across 4 sources (LRCLib, NetEase, Lyrist, Lyrics.ovh) with 60fps pacing, 12s bounded lookup timeout, instant abort on skip/hide, and per-track sync offset.", "Lời bài hát phóng lớn kiểu Apple Music kèm chế độ Karaoke chạy từng chữ từ 4 nguồn (LRCLib, NetEase, Lyrist, Lyrics.ovh), cuộn mượt 60fps, giới hạn timeout 12 giây, hủy tìm ngay khi chuyển bài/ẩn cửa sổ và chỉnh độ lệch giây theo bài."),
    ChangeItem::new("3 new themes (9 total): Apple Pearl Light, Apple Music Velvet, and Deezer Dark, plus macOS-inspired Settings with clear RAM impact guidance.", "Thêm 3 chủ đề mới (tổng 9 theme): Apple Pearl Sáng, Apple Music Nhung tối và Deezer Đậm sắc nét, cùng trang Cài đặt mới gọn gàng kèm ghi chú mức RAM."),
    ChangeItem::new("In-app What's New, complete release history, and Old-vs-New version comparison modal (zero runtime heap RAM).", "Mục Có gì mới, lịch sử đầy đủ các bản cũ và công cụ so sánh Bản cũ vs Bản mới ngay trong app (0 KB RAM heap khi đóng)."),
    ChangeItem::improved("Critically-damped spring physics across Sidebar collapse, shared-element Now Playing cover zoom docking cleanly into the Player Bar avatar, segmented tabs, and overlays.", "Chuyển động lò xo mượt khi đóng mở Sidebar, thu phóng ảnh bìa Now Playing khớp đúng avatar trên thanh nhạc, thanh chuyển tab và các cửa sổ nổi."),
    ChangeItem::improved("Standard Material 2D on content & Wave cards (-33% to 50% GPU load), full GPU/VRAM and idle cache release in Tray and Now Playing, plus safer OpenGL context restore guards.", "Chuyển thẻ nội dung và Wave sang Standard Material 2D (giảm 33-50% tải GPU), xả sạch VRAM/cache nhàn rỗi khi ẩn Tray và vào Now Playing, cùng lớp bảo vệ khôi phục ngữ cảnh OpenGL an toàn hơn."),
    ChangeItem::fixed("Lower System Tray and minimized Taskbar background playback RAM by sleeping GPU/font atlases cleanly, keeping Tray updates headless, and dropping stale caches without starving audio (#48).", "Giảm đáng kể RAM khi phát nhạc nền ở System Tray và lúc thu nhỏ Taskbar bằng cách giải phóng font atlas/GPU khi ngủ, giữ cập nhật Tray nhẹ nhàng và dọn cache cũ mà không làm gián đoạn âm thanh (#48)."),
];

/// Complete compile-time release history ordered newest (`0`) to oldest (`len - 1`).
pub const RELEASES: &[ReleaseNote] = &[
    ReleaseNote {
        version: CHANGELOG_HEAD_ID,
        short_label_en: "v1.9.0-rc.3 (Latest)",
        short_label_vi: "v1.9.0-rc.3 (Mới nhất)",
        date: "2026-12-18",
        title_en: "Liquid Glass, Living Light, Karaoke Lyrics & Lower Background RAM",
        title_vi: "Liquid Glass, Nền Ánh Sáng, Karaoke & Tối ưu RAM nền",
        summary_en: "Real OpenGL Liquid Glass refraction on floating controls, vivid 32x32 cover-fluid Living Light in Now Playing, giant word-by-word Karaoke lyrics across 4 sources with responsive cancellation, and even lower open and background playback RAM.",
        summary_vi: "Kính lỏng OpenGL thật trên các thanh nổi, nền ánh sáng động 32x32 từ ảnh bìa trong Now Playing, lời Karaoke từng chữ từ 4 nguồn kèm hủy tác vụ mượt mà, và mức ăn RAM khi mở lẫn phát nhạc nền thấp hơn trước.",
        items: RC3_ITEMS,
    },
    ReleaseNote {
        version: "1.9.0-rc.2",
        short_label_en: "v1.9.0-rc.2",
        short_label_vi: "v1.9.0-rc.2",
        date: "2026-12-16",
        title_en: "Infinite Likes, Go+ Auto-Skip & Windows Taskbar Controls",
        title_vi: "Cuộn vô hạn Yêu thích, Tự bỏ qua Go+ & Nút Taskbar Windows",
        summary_en: "Seamless Liked Tracks browsing, resilient Shuffle playback, native Windows Taskbar hover controls, smart Miniplayer docking, and bulletproof System Tray restore.",
        summary_vi: "Cuộn vô hạn danh sách Yêu thích, tự bỏ qua bài Go+ lỗi khi phát ngẫu nhiên, nút điều khiển trên Taskbar Windows, nhớ vị trí Miniplayer và sửa triệt để lỗi khôi phục từ Tray.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Automatic Infinite Scroll for Liked Tracks across List, Grid, and Wave layouts with single-flight deduplication and fallback Load More button.",
                vi: "Tự động tải tiếp (Infinite Scroll) cho mục Yêu thích ở cả 3 chế độ List, Grid và Wave, chống gửi trùng request và giữ nút tải thêm dự phòng.",
            },
            ChangeItem {
                tag: ChangeTag::New,
                en: "Automatic Go+ / unplayable track skipping during Shuffle and Auto-advance with a bounded loop guard.",
                vi: "Tự động nhảy qua bài Go+ không phát được khi Shuffle / chuyển bài tự động (kèm bộ đếm chặn vòng lặp vô hạn).",
            },
            ChangeItem {
                tag: ChangeTag::New,
                en: "Native Windows Taskbar Thumbnail media buttons (Previous / Play-Pause / Next) with live Play/Pause icon updates.",
                vi: "Thêm 3 nút điều khiển nhạc (Trước / Phát-Dừng / Tiếp) trực tiếp trên khung xem trước Taskbar Windows, tự đổi icon Phát/Tạm dừng.",
            },
            ChangeItem {
                tag: ChangeTag::Improved,
                en: "Miniplayer auto-docks to bottom-right work area on first open, remembers custom drag position, and restores full main window geometry and Maximized state.",
                vi: "Miniplayer tự đặt gọn góc dưới bên phải lần đầu, ghi nhớ vị trí bạn kéo và khôi phục nguyên vẹn kích thước/vị trí/phóng to của cửa sổ chính khi thoát.",
            },
            ChangeItem {
                tag: ChangeTag::Fixed,
                en: "Reliable System Tray window restore without double-click bounce or frameless window style loss.",
                vi: "Sửa triệt để lỗi ẩn xuống khay hệ thống (System Tray) không mở lại được giao diện và loại bỏ hiện tượng giật nháy khi bấm đúp.",
            },
        ],
    },
    ReleaseNote {
        version: "1.9.0-rc.1",
        short_label_en: "v1.9.0-rc.1",
        short_label_vi: "v1.9.0-rc.1",
        date: "2026-12-15",
        title_en: "Personalized Discover, Wave Layout & Track Bookmarks",
        title_vi: "Khám phá cá nhân hóa, Giao diện Sóng âm & Mốc đánh dấu",
        summary_en: "Multi-shelf Made For You mixes, Dual-Auth Web Boost, real SoundCloud audio waveforms, Track Bookmarks with A-B Loop, virtualized scrolling, and major security hardening.",
        summary_vi: "Khám phá Made For You nhiều kệ, chế độ tăng cường Web Boost, sóng âm thật từ SoundCloud, đánh dấu mốc nhạc + lặp A-B, cuộn ảo hóa và siết chặt bảo mật.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Personalized SoundCloud Discover shelves (Made For You / Mixed for You), modern Web JWT auth support, and optional Dual-Auth Web Boost.",
                vi: "Trang Khám phá cá nhân hóa (Made For You / Mixed for You), hỗ trợ token JWT SoundCloud mới và tùy chọn ghép Dual-Auth Web Boost.",
            },
            ChangeItem {
                tag: ChangeTag::New,
                en: "Global List / Grid / Wave layouts with lazy real SoundCloud waveforms (wave.sndcdn.com, ~3 KB LRU) and Artist Profile Reposts tab.",
                vi: "Chuyển đổi toàn cục 3 kiểu hiển thị List / Grid / Wave với sóng âm thật (~3 KB LRU) và tab Reposts trong trang Nghệ sĩ.",
            },
            ChangeItem {
                tag: ChangeTag::New,
                en: "Local Track Timestamp Bookmarks (bookmarks.json), right-drag seekbar A-B Loop, remove-from-any-list controls, and cross-device Play History sync.",
                vi: "Đánh dấu mốc thời gian bài hát (bookmarks.json), kéo chuột phải trên thanh tua để lặp A-B, xóa bài khỏi mọi danh sách và đồng bộ lịch sử nghe.",
            },
            ChangeItem {
                tag: ChangeTag::Improved,
                en: "Virtualized track list rendering, unified neutral reqwest::Client + shared rustls config, and trimmed audio decoders.",
                vi: "Ảo hóa danh sách dài (show_rows), hợp nhất HTTP client trung lập dùng chung rustls và tinh gọn bộ giải mã âm thanh.",
            },
            ChangeItem {
                tag: ChangeTag::Security,
                en: "Removed legacy browser cookie scanner completely (zero browser profile/DB access), added Build Provenance Attestations, VirusTotal scanning, CodeQL, Semgrep, and SPDX GPL-3.0-only.",
                vi: "Gỡ bỏ hoàn toàn bộ quét cookie trình duyệt cũ, bổ sung chứng thực Build Provenance, quét VirusTotal, CodeQL, Semgrep và chuẩn giấy phép SPDX GPL-3.0-only.",
            },
        ],
    },
    ReleaseNote {
        version: "1.8.3",
        short_label_en: "v1.8.3",
        short_label_vi: "v1.8.3",
        date: "2026-12-10",
        title_en: "Motly Wrapped, Native Installers & Zero Fallback Hosts",
        title_vi: "Thẻ Motly Wrapped, Bộ cài chuẩn & Xóa mọi máy chủ phụ",
        summary_en: "Exportable local Motly Wrapped cards, per-user Windows installer, Linux .deb/.rpm packages, full playlist hydration, and strict OAuth host pinning.",
        summary_vi: "Xuất thẻ thống kê Motly Wrapped cục bộ, bộ cài Windows không cần quyền Admin, gói .deb/.rpm Linux, tải đủ toàn bộ playlist và khóa chặt host OAuth.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Local Motly Wrapped (1080x1350 PNG recap card), Windows per-user Inno Setup installer (no UAC), native Linux .deb/.rpm packages, and --verify-sha256 CLI.",
                vi: "Thẻ tổng kết Motly Wrapped cục bộ (ảnh PNG 1080x1350), bộ cài Windows không cần UAC, gói .deb/.rpm Linux và lệnh --verify-sha256.",
            },
            ChangeItem {
                tag: ChangeTag::Improved,
                en: "Full playlist/album track hydration beyond SoundCloud's 5-track inline preview and lower open-window RAM spikes.",
                vi: "Tải đầy đủ toàn bộ bài trong album/playlist (vượt giới hạn 5 bài mặc định của SoundCloud) và giảm đỉnh RAM khi mở cửa sổ.",
            },
            ChangeItem {
                tag: ChangeTag::Security,
                en: "Eliminated all third-party OAuth fallback hosts — browser OAuth connects strictly to motlysuana.org or your own self-hosted gateway.",
                vi: "Loại bỏ hoàn toàn máy chủ OAuth dự phòng bên thứ ba — chỉ kết nối motlysuana.org hoặc gateway tự host do bạn chỉ định.",
            },
        ],
    },
    ReleaseNote {
        version: "1.8.2",
        short_label_en: "v1.8.2",
        short_label_vi: "v1.8.2",
        date: "2026-12-08",
        title_en: "Playback Resume, Following Feed & 6 Languages",
        title_vi: "Nhớ giây nghe dở, Dòng thời gian & 6 ngôn ngữ",
        summary_en: "YouTube-style per-track resume timestamps, on-demand Following Feed, 6 native UI languages with Arabic RTL support, and expired-session cleanup.",
        summary_vi: "Nhớ chính xác giây đang nghe cho từng bài, tab Đang theo dõi tải theo yêu cầu, 6 ngôn ngữ giao diện kèm chữ phải-sang-trái (RTL).",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Playback Progress Resume (playback_progress.json, ~4.8 KB RAM cap) and on-demand Following Feed (uploads + reposts).",
                vi: "Tự nhớ mốc giây nghe dở (playback_progress.json, ~4.8 KB RAM) và tab Đang theo dõi tải theo nhu cầu.",
            },
            ChangeItem {
                tag: ChangeTag::New,
                en: "6 native UI languages (EN, VI, DE, RU, ES, zh-CN) plus Arabic RTL text shaping.",
                vi: "Hỗ trợ 6 ngôn ngữ giao diện (Anh, Việt, Đức, Nga, Tây Ban Nha, Trung giản thể) và hiển thị chữ Ả Rập RTL.",
            },
            ChangeItem {
                tag: ChangeTag::Fixed,
                en: "Automatic cleanup of expired HTTP 401 OAuth credentials instead of repeating failed sign-in loops.",
                vi: "Tự động dọn phiên OAuth hết hạn (HTTP 401) thay vì lặp lỗi đăng nhập mỗi lần mở app.",
            },
        ],
    },
    ReleaseNote {
        version: "1.8.1",
        short_label_en: "v1.8.1",
        short_label_vi: "v1.8.1",
        date: "2026-12-07",
        title_en: "Pure-Rust RAM Architecture & Playlist Importer",
        title_vi: "Tối ưu RAM thuần Rust & Nhập Playlist đa nền tảng",
        summary_en: "Major pure-Rust memory cuts via OS font mmap, YouTube/Spotify/Deezer/Apple playlist import, persistent local library cache, and Linux ChaCha20 fallback keystore.",
        summary_vi: "Cắt giảm RAM lớn bằng nạp font hệ thống mmap, nhập playlist từ YouTube/Spotify/Deezer/Apple Music, cache thư viện cục bộ và kho khóa dự phòng ChaCha20 trên Linux.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Public Playlist Importer (YouTube, YouTube Music, Spotify, Deezer, Apple Music, Tidal, Amazon, Resso) and persistent local history/library cache.",
                vi: "Trình nhập Playlist công khai (YouTube, Spotify, Deezer, Apple Music, Tidal, Amazon, Resso) và lưu bộ đệm lịch sử/thư viện cục bộ.",
            },
            ChangeItem {
                tag: ChangeTag::Improved,
                en: "Read-only OS font mmap, disabled bundled default fonts, CJK font deduplication, leaner streaming disk cache, and macOS App Nap playback assertion.",
                vi: "Nạp font hệ thống chỉ-đọc qua mmap, tắt font mặc định thừa, chống trùng font CJK, tinh gọn cache đĩa và giữ phát ổn định trước macOS App Nap.",
            },
            ChangeItem {
                tag: ChangeTag::Security,
                en: "Automatic ChaCha20-Poly1305 encrypted fallback keystore on Linux when no desktop Secret Service daemon is running.",
                vi: "Tự động mã hóa token bằng ChaCha20-Poly1305 dự phòng trên Linux khi không có Secret Service.",
            },
        ],
    },
    ReleaseNote {
        version: "1.8.0",
        short_label_en: "v1.8.0",
        short_label_vi: "v1.8.0",
        date: "2026-12-06",
        title_en: "macOS Universal, Discord RPC & Performance Toggles",
        title_vi: "macOS Universal, Discord RPC & Công tắc Hiệu năng",
        summary_en: "Prebuilt Apple Silicon + Intel macOS builds, local IPC Discord Rich Presence, and modular feature toggles for low-spec PCs.",
        summary_vi: "Hỗ trợ macOS Universal (Apple Silicon + Intel), Discord Rich Presence qua IPC cục bộ và bộ công tắc hiệu năng tắt/bật từng tính năng.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Prebuilt macOS 11+ Universal (arm64 + x86_64) .dmg/.zip releases, Discord Rich Presence over local IPC, and modular Performance toggles.",
                vi: "Bản phát hành macOS 11+ Universal (.dmg/.zip), Discord Rich Presence qua IPC cục bộ và mục Cài đặt Hiệu năng bật/tắt độc lập.",
            },
            ChangeItem {
                tag: ChangeTag::Improved,
                en: "PipeWire idle poll suppression on Linux and expanded AppImage runtime library bundling.",
                vi: "Giảm thức CPU khi rảnh trên Linux PipeWire và hoàn thiện thư viện đóng gói trong AppImage.",
            },
        ],
    },
    ReleaseNote {
        version: "1.7.0-1.7.10",
        short_label_en: "v1.7.x",
        short_label_vi: "v1.7.x",
        date: "2026-12-04",
        title_en: "AutoMix, Wi-Fi Speakers, DPAPI & Linux AppImage",
        title_vi: "AutoMix BPM, Loa Wi-Fi, Mã hóa DPAPI & AppImage",
        summary_en: "Encrypted OS credential storage, Linux AppImage port, BPM AutoMix & Loudness Normalization, LAN Google Cast/DLNA streaming, and one-shot update checking.",
        summary_vi: "Mã hóa thông tin đăng nhập chuẩn hệ điều hành, bản Linux AppImage, hòa âm AutoMix & cân bằng âm lượng, phát loa Wi-Fi LAN và kiểm tra cập nhật 1 lần.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Linux x86_64 AppImage port, AutoMix / Crossfade / -14 dBFS Loudness Normalization, Google Cast & DLNA/UPnP LAN speakers, and one-shot GitHub update check.",
                vi: "Bản Linux x86_64 AppImage, AutoMix / Crossfade / Cân bằng âm lượng -14 dBFS, phát loa Wi-Fi Google Cast / DLNA nội bộ và kiểm tra cập nhật 1 lần.",
            },
            ChangeItem {
                tag: ChangeTag::Security,
                en: "Windows DPAPI & Linux Secret Service token encryption plus hardened single-instance IPC lock.",
                vi: "Mã hóa token bằng Windows DPAPI & Linux Secret Service cùng khóa chạy đơn tiến trình an toàn.",
            },
        ],
    },
    ReleaseNote {
        version: "1.0.0-1.6.0",
        short_label_en: "v1.0-v1.6",
        short_label_vi: "v1.0-v1.6",
        date: "2026-12-02",
        title_en: "Pure-Rust Foundation, 10-Band EQ & 1-Click OAuth",
        title_vi: "Nền tảng thuần Rust, Equalizer 10 dải & OAuth 1 chạm",
        summary_en: "Initial pure-Rust SoundCloud desktop client with native audio DSP, zero-spin rendering, HLS AES-128 streaming, and 1-click browser OAuth.",
        summary_vi: "Phiên bản đầu tiên của ứng dụng SoundCloud thuần Rust với bộ xử lý EQ/Speed/Pitch, vẽ không lãng phí CPU, phát HLS AES-128 và đăng nhập OAuth 1 chạm.",
        items: &[
            ChangeItem {
                tag: ChangeTag::New,
                en: "Pure-Rust native desktop client (winit + glutin + egui_glow + rodio + rustls), 10-band Graphic EQ, WSOLA Speed/Pitch DSP, 1-click browser OAuth (motlysuana.org), and HLS AES-128 playback.",
                vi: "Ứng dụng desktop thuần Rust (winit + glutin + egui_glow + rodio + rustls), Equalizer 10 dải, chỉnh Speed/Pitch WSOLA, OAuth 1 chạm và phát HLS AES-128.",
            },
        ],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangelogTab {
    WhatsNew,
    Compare,
    History,
}

/// Compact ~32-byte `Copy` state for the in-app Changelog modal (zero heap allocations).
#[derive(Debug, Clone, Copy)]
pub struct ChangelogModalState {
    pub tab: ChangelogTab,
    /// Older version index in [`RELEASES`] (higher index = older release).
    pub compare_from_idx: usize,
    /// Newer version index in [`RELEASES`] (lower index = newer release, `0` = Latest).
    pub compare_to_idx: usize,
    /// Previously seen release index detected on startup after an update, if known.
    pub upgraded_from_idx: Option<usize>,
    /// True when opened automatically right after an upgrade.
    pub auto_opened_after_update: bool,
}

impl Default for ChangelogModalState {
    fn default() -> Self {
        Self {
            tab: ChangelogTab::WhatsNew,
            compare_from_idx: 1.min(RELEASES.len().saturating_sub(1)),
            compare_to_idx: 0,
            upgraded_from_idx: None,
            auto_opened_after_update: false,
        }
    }
}

impl ChangelogModalState {
    /// Initializes modal state when opening automatically after an upgrade from `last_seen`.
    pub fn for_post_update(last_seen: Option<&str>) -> Self {
        let max_old = RELEASES.len().saturating_sub(1);
        let detected = last_seen.and_then(find_release_index_from_stamp);
        let compare_from_idx = match detected {
            Some(idx) if idx > 0 => idx.min(max_old),
            _ => 1.min(max_old),
        };
        Self {
            tab: ChangelogTab::WhatsNew,
            compare_from_idx,
            compare_to_idx: 0,
            upgraded_from_idx: detected.filter(|&i| i > 0),
            auto_opened_after_update: true,
        }
    }

    /// Initializes modal state when opened manually from Settings -> About.
    pub fn for_manual_open(last_seen: Option<&str>) -> Self {
        let mut s = Self::for_post_update(last_seen);
        s.auto_opened_after_update = false;
        s
    }
}

/// Returns `true` when the What's New dialog should auto-open on startup.
pub fn should_auto_open_changelog(
    show_on_update: bool,
    last_seen_version: Option<&str>,
    is_demo: bool,
) -> bool {
    show_on_update && !is_demo && last_seen_version != Some(EFFECTIVE_RELEASE_STAMP)
}

/// Maps a persisted version string (either raw like `"1.8.3"` / `"v1.9.0-rc.2"` or stamped like
/// `"1.9.0-rc.2@2.0.0-liquid-glass"`) to its index in [`RELEASES`].
pub fn find_release_index_from_stamp(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (pkg_part, head_part) = match trimmed.split_once('@') {
        Some((pkg, head)) => (pkg.trim(), Some(head.trim())),
        None => (trimmed, None),
    };
    if let Some(head) = head_part {
        if let Some(idx) = RELEASES.iter().position(|r| r.version == head) {
            return Some(idx);
        }
    }
    let norm = pkg_part
        .strip_prefix('v')
        .or_else(|| pkg_part.strip_prefix('V'))
        .unwrap_or(pkg_part);
    if let Some(idx) = RELEASES.iter().position(|r| r.version == norm) {
        return Some(idx);
    }
    // Map earlier minor series (`1.7.x`, `1.0.x`–`1.6.x`) to their grouped entries.
    if norm.starts_with("1.7.") {
        return RELEASES.iter().position(|r| r.version == "1.7.0-1.7.10");
    }
    if norm.starts_with("1.0.")
        || norm.starts_with("1.1.")
        || norm.starts_with("1.2.")
        || norm.starts_with("1.3.")
        || norm.starts_with("1.4.")
        || norm.starts_with("1.5.")
        || norm.starts_with("1.6.")
    {
        return RELEASES.iter().position(|r| r.version == "1.0.0-1.6.0");
    }
    None
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiffSummaryCounts {
    pub releases: usize,
    pub new_count: usize,
    pub improved_count: usize,
    pub fixed_count: usize,
    pub security_count: usize,
}

/// Computes aggregate diff counts across all releases strictly newer than `from_idx` up to and
/// including `to_idx` (where `to_idx < from_idx`).
pub fn summarize_changes_between(from_idx: usize, to_idx: usize) -> DiffSummaryCounts {
    let mut counts = DiffSummaryCounts::default();
    if to_idx >= from_idx || from_idx >= RELEASES.len() {
        return counts;
    }
    counts.releases = from_idx - to_idx;
    for rel in &RELEASES[to_idx..from_idx] {
        for item in rel.items {
            match item.tag {
                ChangeTag::New => counts.new_count += 1,
                ChangeTag::Improved => counts.improved_count += 1,
                ChangeTag::Fixed => counts.fixed_count += 1,
                ChangeTag::Security => counts.security_count += 1,
            }
        }
    }
    counts
}

#[derive(Default)]
pub struct ChangelogModalAction {
    pub close: bool,
    pub config_changed: bool,
    pub open_external_url: Option<String>,
}

pub struct ChangelogModalProps<'a> {
    pub state: &'a mut ChangelogModalState,
    pub show_on_update: &'a mut bool,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub lang: Language,
    pub open_t: f32,
}

pub fn render_changelog_modal(
    ctx: &egui::Context,
    props: ChangelogModalProps<'_>,
) -> ChangelogModalAction {
    let mut act = ChangelogModalAction::default();
    let t = props.open_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return act;
    }
    let lang = props.lang;
    let screen = ctx.content_rect();
    let mw = (screen.width() - 48.0).clamp(360.0, 660.0);
    let mh = (screen.height() - 64.0).clamp(360.0, 580.0);
    let mrect = Rect::from_center_size(screen.center() + vec2(0.0, (1.0 - t) * 14.0), vec2(mw, mh));

    // Dimmed backdrop scrim + floating Liquid Glass card
    Area::new(Id::new("motly_changelog_scrim"))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                rect,
                0.0,
                Color32::from_black_alpha((145.0 * t).round() as u8),
            );
            paint_floating_glass_panel(
                ui.painter(),
                mrect,
                22,
                236,
                props.dominant_tint,
                true,
                crate::ui::glass_gl::GlassVariant::RegularPanel,
                crate::ui::glass_gl::GlassPass::Foreground,
                t,
            );
            if t > 0.5
                && resp.clicked()
                && !ctx.input(|i| i.pointer.interact_pos().is_some_and(|p| mrect.contains(p)))
            {
                act.close = true;
            }
        });

    let pad_x = 22.0;
    let pad_y = 18.0;
    let inner_w = (mw - pad_x * 2.0).max(240.0);
    let scroll_h = (mh - 196.0).max(160.0);

    Area::new(Id::new("motly_changelog_modal"))
        .order(Order::Foreground)
        .movable(false)
        .fade_in(false)
        .interactable(t > 0.5)
        .fixed_pos(mrect.min + vec2(pad_x, pad_y))
        .show(ctx, |ui| {
            if t < 0.995 {
                ui.multiply_opacity(t);
            }
            ui.set_width(inner_w);
            ui.set_max_height(mh - pad_y * 2.0);

            // ── Header ────────────────────────────────────────────────────────
            ui.horizontal(|ui| {
                let (mr, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
                ui.painter()
                    .rect_filled(mr, CornerRadius::same(10), with_alpha(ACCENT, 0.16));
                paint_brand_mark(ui.painter(), mr.center(), 12.0, props.accent);
                ui.add_space(10.0);

                ui.vertical(|ui| {
                    let heading = match lang {
                        Language::Vietnamese => "Có gì mới trên MotlySCL",
                        Language::German => "Neuigkeiten in MotlySCL",
                        Language::Russian => "Что нового в MotlySCL",
                        Language::Spanish => "Novedades de MotlySCL",
                        Language::ChineseSimplified => "MotlySCL 更新日志",
                        Language::English => "What's New in MotlySCL",
                    };
                    ui.label(
                        egui::RichText::new(heading)
                            .font(bold(17.5))
                            .color(ui_text_primary()),
                    );
                    let sub = if props.state.auto_opened_after_update {
                        if let Some(prev_idx) = props.state.upgraded_from_idx {
                            let prev_lbl = RELEASES[prev_idx].short_label(lang);
                            match lang {
                                Language::Vietnamese => format!(
                                    "Đã cập nhật từ {prev_lbl} -> v{} · {}",
                                    env!("CARGO_PKG_VERSION"),
                                    RELEASES[0].short_label(lang)
                                ),
                                _ => format!(
                                    "Updated from {prev_lbl} -> v{} · {}",
                                    env!("CARGO_PKG_VERSION"),
                                    RELEASES[0].short_label(lang)
                                ),
                            }
                        } else {
                            match lang {
                                Language::Vietnamese => format!(
                                    "Phiên bản hiện tại v{} · {}",
                                    env!("CARGO_PKG_VERSION"),
                                    RELEASES[0].short_label(lang)
                                ),
                                _ => format!(
                                    "Current build v{} · {}",
                                    env!("CARGO_PKG_VERSION"),
                                    RELEASES[0].short_label(lang)
                                ),
                            }
                        }
                    } else {
                        match lang {
                            Language::Vietnamese => format!(
                                "v{} · Xem thay đổi mới nhất và so sánh các phiên bản cũ",
                                env!("CARGO_PKG_VERSION")
                            ),
                            _ => format!(
                                "v{} · Explore new features and compare older versions",
                                env!("CARGO_PKG_VERSION")
                            ),
                        }
                    };
                    ui.label(
                        egui::RichText::new(sub)
                            .font(regular(12.0))
                            .color(ui_text_secondary()),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if popover_circle_icon_btn(
                        ui,
                        28.0,
                        LUCIDE_X,
                        14.0,
                        ui_text_secondary(),
                        0.14,
                        None,
                    ) {
                        act.close = true;
                    }
                });
            });

            ui.add_space(12.0);

            // ── Segmented Tab Switcher ────────────────────────────────────────
            render_tab_switcher(ui, &mut props.state.tab, props.accent, lang);
            ui.add_space(10.0);

            // ── Scrollable Content Body ───────────────────────────────────────
            ScrollArea::vertical()
                .id_salt("motly_changelog_scroll")
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((inner_w - 8.0).max(220.0));
                    match props.state.tab {
                        ChangelogTab::WhatsNew => {
                            render_whats_new_tab(ui, props.state, props.accent, lang);
                        }
                        ChangelogTab::Compare => {
                            render_compare_tab(ui, props.state, props.accent, lang);
                        }
                        ChangelogTab::History => {
                            render_history_tab(ui, props.state, props.accent, lang);
                        }
                    }
                    ui.add_space(6.0);
                });

            ui.add_space(8.0);
            card_divider(ui);

            // ── Sticky Footer: Don't Show Again Checkbox + Action Buttons ────
            let mut dont_show = !*props.show_on_update;
            let chk_lbl = match lang {
                Language::Vietnamese => "Không tự hiện lại sau khi cập nhật",
                Language::German => "Nach Updates nicht mehr automatisch zeigen",
                Language::Russian => "Не показывать автоматически после обновлений",
                Language::Spanish => "No volver a mostrar tras actualizar",
                Language::ChineseSimplified => "更新后不再自动弹出",
                Language::English => "Don't show automatically after updates",
            };
            let done_lbl = match lang {
                Language::Vietnamese => "Bắt đầu nghe",
                Language::German => "Verstanden",
                Language::Russian => "Понятно",
                Language::Spanish => "Entendido",
                Language::ChineseSimplified => "开始聆听",
                Language::English => "Got it",
            };
            let render_footer_buttons = |ui: &mut Ui, act: &mut ChangelogModalAction| {
                if pill_button(ui, done_lbl, true, props.accent).clicked() {
                    act.close = true;
                }
                ui.add_space(6.0);
                if pill_button(ui, "GitHub Releases", false, props.accent).clicked() {
                    act.open_external_url = Some(GITHUB_RELEASES_URL.to_string());
                }
            };
            if inner_w < 500.0 {
                if render_apple_checkbox(ui, &mut dont_show, chk_lbl, props.accent) {
                    *props.show_on_update = !dont_show;
                    act.config_changed = true;
                }
                ui.add_space(6.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_footer_buttons(ui, &mut act);
                });
            } else {
                ui.horizontal(|ui| {
                    if render_apple_checkbox(ui, &mut dont_show, chk_lbl, props.accent) {
                        *props.show_on_update = !dont_show;
                        act.config_changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        render_footer_buttons(ui, &mut act);
                    });
                });
            }
        });

    act
}

fn render_tab_switcher(ui: &mut Ui, active: &mut ChangelogTab, accent: Color32, lang: Language) {
    let tabs = [
        (
            ChangelogTab::WhatsNew,
            match lang {
                Language::Vietnamese => "Có gì mới",
                Language::German => "Neuigkeiten",
                Language::Russian => "Что нового",
                Language::Spanish => "Novedades",
                Language::ChineseSimplified => "最新亮点",
                Language::English => "What's New",
            },
        ),
        (
            ChangelogTab::Compare,
            match lang {
                Language::Vietnamese => "So sánh bản cũ & mới",
                Language::German => "Versionen vergleichen",
                Language::Russian => "Сравнить версии",
                Language::Spanish => "Comparar versiones",
                Language::ChineseSimplified => "新旧版本对比",
                Language::English => "Compare Old vs New",
            },
        ),
        (
            ChangelogTab::History,
            match lang {
                Language::Vietnamese => "Tất cả phiên bản",
                Language::German => "Alle Versionen",
                Language::Russian => "Все версии",
                Language::Spanish => "Historial completo",
                Language::ChineseSimplified => "全部历史版本",
                Language::English => "All Versions",
            },
        ),
    ];

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (tab, label) in tabs {
            if chip_toggle(ui, label, *active == tab, accent).clicked() {
                *active = tab;
            }
        }
    });
}

fn render_whats_new_tab(
    ui: &mut Ui,
    state: &mut ChangelogModalState,
    accent: Color32,
    lang: Language,
) {
    let latest = RELEASES[0];

    // Optional quick-compare banner showing upgrade delta vs previous version
    let old_idx = state
        .upgraded_from_idx
        .unwrap_or_else(|| 1.min(RELEASES.len().saturating_sub(1)));
    let diff = summarize_changes_between(old_idx, 0);
    if diff.releases > 0 {
        let old_lbl = RELEASES[old_idx].short_label(lang);
        let banner_bg = with_alpha(accent, if is_light_theme() { 0.11 } else { 0.15 });
        let banner_stroke = with_alpha(accent, 0.34);
        egui::Frame::NONE
            .fill(banner_bg)
            .stroke(Stroke::new(1.0_f32, banner_stroke))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(egui::Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let msg = match lang {
                        Language::Vietnamese => format!(
                            "So với {old_lbl}: +{} tính năng mới · {} nâng cấp · {} sửa lỗi · {} bảo mật",
                            diff.new_count, diff.improved_count, diff.fixed_count, diff.security_count
                        ),
                        _ => format!(
                            "Compared to {old_lbl}: +{} new · {} improved · {} fixed · {} security",
                            diff.new_count, diff.improved_count, diff.fixed_count, diff.security_count
                        ),
                    };
                    ui.label(
                        egui::RichText::new(msg)
                            .font(semibold(12.0))
                            .color(ui_text_primary()),
                    );
                    let cta = match lang {
                        Language::Vietnamese => "So sánh chi tiết ->",
                        _ => "Compare details ->",
                    };
                    if chip_toggle(ui, cta, false, accent).clicked() {
                        state.compare_from_idx = old_idx;
                        state.compare_to_idx = 0;
                        state.tab = ChangelogTab::Compare;
                    }
                });
            });
        ui.add_space(10.0);
    }

    render_release_card(ui, latest, accent, lang, true, None);
}

fn render_compare_tab(
    ui: &mut Ui,
    state: &mut ChangelogModalState,
    accent: Color32,
    lang: Language,
) {
    let max_idx = RELEASES.len().saturating_sub(1);
    if max_idx == 0 {
        return;
    }
    state.compare_to_idx = state.compare_to_idx.min(max_idx.saturating_sub(1));
    state.compare_from_idx = state
        .compare_from_idx
        .clamp(state.compare_to_idx + 1, max_idx);

    let (old_lbl, new_lbl) = match lang {
        Language::Vietnamese => ("Bản cũ:", "Bản mới:"),
        Language::German => ("Alt:", "Neu:"),
        Language::Russian => ("Старая:", "Новая:"),
        Language::Spanish => ("Anterior:", "Nueva:"),
        Language::ChineseSimplified => ("旧版本:", "新版本:"),
        Language::English => ("Old version:", "New version:"),
    };

    // Selector card (pure inline steppers + quick chips — zero popup z-order issues)
    let card_bg = if is_light_theme() {
        Color32::from_rgba_unmultiplied(15, 20, 34, 14)
    } else {
        glass(0.06)
    };
    egui::Frame::NONE
        .fill(card_bg)
        .stroke(Stroke::new(1.0_f32, glass(0.12)))
        .corner_radius(CornerRadius::same(13))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.label(
                    egui::RichText::new(old_lbl)
                        .font(semibold(12.0))
                        .color(ui_text_secondary()),
                );
                if compact_step_btn(ui, "<", state.compare_from_idx < max_idx) {
                    state.compare_from_idx = (state.compare_from_idx + 1).min(max_idx);
                }
                version_pill_tag(
                    ui,
                    RELEASES[state.compare_from_idx].short_label(lang),
                    ui_text_secondary(),
                    false,
                );
                if compact_step_btn(ui, ">", state.compare_from_idx > state.compare_to_idx + 1) {
                    state.compare_from_idx = state
                        .compare_from_idx
                        .saturating_sub(1)
                        .max(state.compare_to_idx + 1);
                }

                ui.add_space(6.0);
                ui.label(egui::RichText::new("->").font(bold(13.0)).color(accent));
                ui.add_space(6.0);

                ui.label(
                    egui::RichText::new(new_lbl)
                        .font(semibold(12.0))
                        .color(ui_text_secondary()),
                );
                if compact_step_btn(ui, "<", state.compare_to_idx + 1 < state.compare_from_idx) {
                    state.compare_to_idx =
                        (state.compare_to_idx + 1).min(state.compare_from_idx - 1);
                }
                version_pill_tag(
                    ui,
                    RELEASES[state.compare_to_idx].short_label(lang),
                    accent,
                    true,
                );
                if compact_step_btn(ui, ">", state.compare_to_idx > 0) {
                    state.compare_to_idx = state.compare_to_idx.saturating_sub(1);
                }
            });

            ui.add_space(8.0);
            // Quick-select chips for popular older versions
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                let quick_lbl = match lang {
                    Language::Vietnamese => "Chọn nhanh bản cũ:",
                    _ => "Quick old version:",
                };
                ui.label(
                    egui::RichText::new(quick_lbl)
                        .font(regular(11.0))
                        .color(ui_text_muted()),
                );
                for (idx, rel) in RELEASES.iter().enumerate().skip(1) {
                    let active = state.compare_from_idx == idx;
                    if chip_toggle(ui, rel.short_label(lang), active, accent).clicked() {
                        state.compare_from_idx = idx;
                        if state.compare_to_idx >= idx {
                            state.compare_to_idx = 0;
                        }
                    }
                }
            });
        });

    ui.add_space(10.0);

    // Aggregate diff summary badges
    let diff = summarize_changes_between(state.compare_from_idx, state.compare_to_idx);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        let span_txt = match lang {
            Language::Vietnamese => format!(
                "{} phiên bản nâng cấp ({} -> {})",
                diff.releases,
                RELEASES[state.compare_from_idx].short_label(lang),
                RELEASES[state.compare_to_idx].short_label(lang)
            ),
            _ => format!(
                "{} release(s) ahead ({} -> {})",
                diff.releases,
                RELEASES[state.compare_from_idx].short_label(lang),
                RELEASES[state.compare_to_idx].short_label(lang)
            ),
        };
        ui.label(
            egui::RichText::new(span_txt)
                .font(bold(13.0))
                .color(ui_text_primary()),
        );
        if diff.new_count > 0 {
            paint_count_pill(ui, ChangeTag::New, diff.new_count, accent, lang);
        }
        if diff.improved_count > 0 {
            paint_count_pill(ui, ChangeTag::Improved, diff.improved_count, accent, lang);
        }
        if diff.fixed_count > 0 {
            paint_count_pill(ui, ChangeTag::Fixed, diff.fixed_count, accent, lang);
        }
        if diff.security_count > 0 {
            paint_count_pill(ui, ChangeTag::Security, diff.security_count, accent, lang);
        }
    });

    ui.add_space(8.0);

    // List every change added between `compare_from_idx` (exclusive) and `compare_to_idx` (inclusive)
    for rel in &RELEASES[state.compare_to_idx..state.compare_from_idx] {
        render_release_card(ui, *rel, accent, lang, false, None);
        ui.add_space(8.0);
    }
}

fn render_history_tab(
    ui: &mut Ui,
    state: &mut ChangelogModalState,
    accent: Color32,
    lang: Language,
) {
    for (idx, rel) in RELEASES.iter().enumerate() {
        let mut compare_clicked = false;
        let cmp_target = (idx > 0).then_some(&mut compare_clicked);
        render_release_card(ui, *rel, accent, lang, idx == 0, cmp_target);
        if compare_clicked {
            state.compare_from_idx = idx;
            state.compare_to_idx = 0;
            state.tab = ChangelogTab::Compare;
        }
        ui.add_space(9.0);
    }
}

fn render_release_card(
    ui: &mut Ui,
    rel: ReleaseNote,
    accent: Color32,
    lang: Language,
    is_latest: bool,
    compare_out: Option<&mut bool>,
) {
    let card_bg = if is_light_theme() {
        Color32::from_rgba_unmultiplied(255, 255, 255, if is_latest { 195 } else { 155 })
    } else if is_latest {
        glass(0.08)
    } else {
        glass(0.05)
    };
    let card_border = if is_latest {
        with_alpha(accent, 0.36)
    } else if is_light_theme() {
        Color32::from_rgba_unmultiplied(15, 20, 34, 24)
    } else {
        glass(0.11)
    };

    egui::Frame::NONE
        .fill(card_bg)
        .stroke(Stroke::new(1.0_f32, card_border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                version_pill_tag(ui, rel.short_label(lang), accent, is_latest);
                ui.label(
                    egui::RichText::new(rel.date)
                        .font(regular(11.0))
                        .color(ui_text_muted()),
                );
                if let Some(clicked_flag) = compare_out {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cmp_lbl = match lang {
                            Language::Vietnamese => "So với bản mới nhất",
                            _ => "Compare with Latest",
                        };
                        if chip_toggle(ui, cmp_lbl, false, accent).clicked() {
                            *clicked_flag = true;
                        }
                    });
                }
            });

            ui.add_space(5.0);
            ui.label(
                egui::RichText::new(rel.title(lang))
                    .font(bold(14.5))
                    .color(ui_text_primary()),
            );
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(rel.summary(lang))
                        .font(regular(12.0))
                        .color(ui_text_secondary()),
                )
                .wrap(),
            );
            ui.add_space(8.0);

            for item in rel.items {
                render_change_item_row(ui, *item, accent, lang);
                ui.add_space(5.0);
            }
        });
}

fn render_change_item_row(ui: &mut Ui, item: ChangeItem, accent: Color32, lang: Language) {
    let tag_col = item.tag.color(accent);
    let tag_lbl = item.tag.label(lang);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let galley = ui
            .painter()
            .layout_no_wrap(tag_lbl.to_string(), semibold(9.5), tag_col);
        let badge_sz = vec2((galley.size().x + 12.0).max(58.0), 18.0);
        let (br, _) = ui.allocate_exact_size(badge_sz, Sense::hover());
        ui.painter()
            .rect_filled(br, CornerRadius::same(5), with_alpha(tag_col, 0.16));
        ui.painter().rect_stroke(
            br,
            CornerRadius::same(5),
            Stroke::new(1.0_f32, with_alpha(tag_col, 0.32)),
            StrokeKind::Inside,
        );
        ui.painter()
            .galley(br.center() - galley.size() * 0.5, galley, tag_col);

        ui.add(
            egui::Label::new(
                egui::RichText::new(item.text(lang))
                    .font(regular(12.2))
                    .color(ui_text_primary()),
            )
            .wrap(),
        );
    });
}

fn version_pill_tag(ui: &mut Ui, text: &str, accent: Color32, highlighted: bool) {
    let fg = if highlighted {
        Color32::WHITE
    } else {
        ui_text_primary()
    };
    let bg = if highlighted {
        accent
    } else if is_light_theme() {
        Color32::from_rgba_unmultiplied(15, 20, 34, 18)
    } else {
        glass(0.12)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), semibold(11.0), fg);
    let sz = galley.size() + vec2(14.0, 7.0);
    let (r, _) = ui.allocate_exact_size(sz, Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(7), bg);
    ui.painter()
        .galley(r.center() - galley.size() * 0.5, galley, fg);
}

fn paint_count_pill(ui: &mut Ui, tag: ChangeTag, count: usize, accent: Color32, lang: Language) {
    let col = tag.color(accent);
    let text = format!("+{count} {}", tag.label(lang));
    let galley = ui.painter().layout_no_wrap(text, semibold(10.0), col);
    let sz = galley.size() + vec2(12.0, 6.0);
    let (r, _) = ui.allocate_exact_size(sz, Sense::hover());
    ui.painter()
        .rect_filled(r, CornerRadius::same(6), with_alpha(col, 0.16));
    ui.painter()
        .galley(r.center() - galley.size() * 0.5, galley, col);
}

fn compact_step_btn(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let bg = if !enabled {
        glass(0.04)
    } else if resp.hovered() {
        glass(0.18)
    } else {
        glass(0.10)
    };
    let fg = if enabled {
        ui_text_primary()
    } else {
        ui_text_muted()
    };
    ui.painter().rect_filled(r, CornerRadius::same(6), bg);
    ui.painter()
        .text(r.center(), Align2::CENTER_CENTER, label, semibold(11.5), fg);
    enabled && resp.clicked()
}

fn render_apple_checkbox(ui: &mut Ui, checked: &mut bool, label: &str, accent: Color32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (box_r, box_resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
        let box_resp = box_resp.on_hover_cursor(CursorIcon::PointingHand);
        let bg = if *checked {
            accent
        } else if box_resp.hovered() {
            glass(0.14)
        } else {
            glass(0.08)
        };
        ui.painter().rect_filled(box_r, CornerRadius::same(5), bg);
        ui.painter().rect_stroke(
            box_r,
            CornerRadius::same(5),
            Stroke::new(
                1.0_f32,
                if *checked {
                    accent
                } else if is_light_theme() {
                    Color32::from_rgba_unmultiplied(24, 30, 44, 64)
                } else {
                    glass(0.28)
                },
            ),
            StrokeKind::Inside,
        );
        if *checked {
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_CHECK,
                box_r.center(),
                12.0,
                Color32::WHITE,
            );
        }
        let lbl_resp = ui
            .add(
                egui::Label::new(
                    egui::RichText::new(label)
                        .font(regular(12.0))
                        .color(ui_text_secondary()),
                )
                .sense(Sense::click()),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        if box_resp.clicked() || lbl_resp.clicked() {
            *checked = !*checked;
            changed = true;
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn releases_are_non_empty_unique_and_bilingual() {
        assert!(RELEASES.len() >= 8);
        let mut seen = HashSet::new();
        for rel in RELEASES {
            assert!(
                seen.insert(rel.version),
                "duplicate version entry: {}",
                rel.version
            );
            assert!(!rel.title_en.trim().is_empty());
            assert!(!rel.title_vi.trim().is_empty());
            assert!(!rel.summary_en.trim().is_empty());
            assert!(!rel.summary_vi.trim().is_empty());
            assert!(!rel.items.is_empty());
            for item in rel.items {
                assert!(!item.en.trim().is_empty());
                assert!(!item.vi.trim().is_empty());
            }
        }
    }

    #[test]
    fn stamp_resolution_matches_raw_prefixed_and_series_versions() {
        assert_eq!(
            find_release_index_from_stamp(EFFECTIVE_RELEASE_STAMP),
            Some(0)
        );
        assert_eq!(find_release_index_from_stamp("1.9.0-rc.2"), Some(1));
        assert_eq!(find_release_index_from_stamp("v1.9.0-rc.2"), Some(1));
        assert_eq!(find_release_index_from_stamp("1.8.3"), Some(3));
        assert_eq!(find_release_index_from_stamp("1.7.9"), Some(7));
        assert_eq!(find_release_index_from_stamp("1.4.2"), Some(8));
        assert_eq!(find_release_index_from_stamp(""), None);
    }

    #[test]
    fn compare_summary_aggregates_versions_accurately() {
        let diff_one = summarize_changes_between(1, 0);
        assert_eq!(diff_one.releases, 1);
        assert_eq!(
            diff_one.new_count
                + diff_one.improved_count
                + diff_one.fixed_count
                + diff_one.security_count,
            RELEASES[0].items.len()
        );

        let diff_multi = summarize_changes_between(3, 0);
        assert_eq!(diff_multi.releases, 3);
        assert!(diff_multi.new_count > diff_one.new_count);
        assert!(diff_multi.security_count >= 1);

        // Equal or reversed indices yield zero counts cleanly without panicking.
        assert_eq!(
            summarize_changes_between(2, 2),
            DiffSummaryCounts::default()
        );
        assert_eq!(
            summarize_changes_between(0, 2),
            DiffSummaryCounts::default()
        );
    }

    #[test]
    fn auto_open_respects_dont_show_again_and_demo_mode() {
        assert!(should_auto_open_changelog(true, None, false));
        assert!(should_auto_open_changelog(true, Some("1.9.0-rc.2"), false));
        assert!(!should_auto_open_changelog(
            true,
            Some(EFFECTIVE_RELEASE_STAMP),
            false
        ));
        assert!(!should_auto_open_changelog(false, None, false));
        assert!(!should_auto_open_changelog(true, None, true));
    }
}
