// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::audio::{BassBoostConfig, SpaceReverbConfig};
use crate::i18n::Language;
use crate::paths::StorageMode;

const DEFAULT_VOLUME: f32 = 0.75;
const DEFAULT_CACHE_LIMIT_MB: u64 = 250;
pub const MIN_CACHE_LIMIT_MB: u64 = 50;
pub const MAX_CACHE_LIMIT_MB: u64 = 5120;
pub const CACHE_LIMIT_PRESETS_MB: &[u64] = &[50, 100, 250, 500, 1024, 2048, 5120];

/// Window backdrop rendering mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackdropStyle {
    /// Animated GPU Kawarp blurred album-art shader (matches ytm-rs).
    #[default]
    Kawarp,
    /// Static blurred album-art shader (near-zero idle GPU/CPU cost).
    StaticCover,
    /// Soft multi-point radial ambient color glow.
    AmbientGlow,
    /// Minimal solid deep charcoal background.
    SolidDark,
    /// Pure #000000 OLED true black background.
    Oled,
}

impl BackdropStyle {
    pub const ALL: [Self; 5] = [
        Self::Kawarp,
        Self::StaticCover,
        Self::AmbientGlow,
        Self::SolidDark,
        Self::Oled,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::English, Self::Kawarp) => "Animated Cover Blur",
            (Language::English, Self::StaticCover) => "Static Cover Blur",
            (Language::English, Self::AmbientGlow) => "Ambient Color Glow",
            (Language::English, Self::SolidDark) => "Solid Dark",
            (Language::English, Self::Oled) => "OLED True Black",
            (Language::Vietnamese, Self::Kawarp) => "Nền chuyển động ảnh bìa",
            (Language::Vietnamese, Self::StaticCover) => "Nền ảnh bìa mờ tĩnh",
            (Language::Vietnamese, Self::AmbientGlow) => "Ánh sáng màu tỏa nhẹ",
            (Language::Vietnamese, Self::SolidDark) => "Nền tối đơn giản",
            (Language::Vietnamese, Self::Oled) => "OLED Đen tuyệt đối",
            (Language::German, Self::Kawarp) => "Animierte Cover-Unschärfe",
            (Language::German, Self::StaticCover) => "Statische Cover-Unschärfe",
            (Language::German, Self::AmbientGlow) => "Umgebungsleuchten",
            (Language::German, Self::SolidDark) => "Einfach Dunkel",
            (Language::German, Self::Oled) => "OLED Tiefschwarz",
            (Language::Russian, Self::Kawarp) => "Анимация обложки",
            (Language::Russian, Self::StaticCover) => "Статичное размытие",
            (Language::Russian, Self::AmbientGlow) => "Мягкое свечение",
            (Language::Russian, Self::SolidDark) => "Тёмный фон",
            (Language::Russian, Self::Oled) => "OLED Чёрный",
            (Language::Spanish, Self::Kawarp) => "Portada animada",
            (Language::Spanish, Self::StaticCover) => "Portada estática",
            (Language::Spanish, Self::AmbientGlow) => "Brillo ambiental",
            (Language::Spanish, Self::SolidDark) => "Oscuro sólido",
            (Language::Spanish, Self::Oled) => "OLED Negro puro",
            (Language::ChineseSimplified, Self::Kawarp) => "动态封面模糊",
            (Language::ChineseSimplified, Self::StaticCover) => "静态封面模糊",
            (Language::ChineseSimplified, Self::AmbientGlow) => "氛围柔光",
            (Language::ChineseSimplified, Self::SolidDark) => "纯深色",
            (Language::ChineseSimplified, Self::Oled) => "OLED 纯黑",
        }
    }
}

/// Controls cover-art download & GPU texture memory footprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ArtworkMode {
    /// Downloads and caches covers across all track lists, playlists, and active player (`default`).
    #[default]
    Full,
    /// Skips list/row thumbnails; loads cover art ONLY for the active track in Player Bar / Now Playing.
    NowPlayingOnly,
    /// Disables all cover-art downloads and GPU artwork textures (lowest RAM/VRAM).
    Off,
}

impl ArtworkMode {
    pub const ALL: [Self; 3] = [Self::Full, Self::NowPlayingOnly, Self::Off];

    pub fn as_u8(self) -> u8 {
        match self {
            Self::Full => 0,
            Self::NowPlayingOnly => 1,
            Self::Off => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::NowPlayingOnly,
            2 => Self::Off,
            _ => Self::Full,
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::English, Self::Full) => "Full (All Lists)",
            (Language::English, Self::NowPlayingOnly) => "Now Playing Only",
            (Language::English, Self::Off) => "Off (Lowest RAM)",
            (Language::Vietnamese, Self::Full) => "Đầy đủ (Mọi danh sách)",
            (Language::Vietnamese, Self::NowPlayingOnly) => "Chỉ bài đang phát",
            (Language::Vietnamese, Self::Off) => "Tắt (Nhẹ RAM nhất)",
            (Language::German, Self::Full) => "Vollständig (Alle Listen)",
            (Language::German, Self::NowPlayingOnly) => "Nur aktueller Titel",
            (Language::German, Self::Off) => "Aus (Minimaler RAM)",
            (Language::Russian, Self::Full) => "Все обложки",
            (Language::Russian, Self::NowPlayingOnly) => "Только текущий трек",
            (Language::Russian, Self::Off) => "Выкл (Минимум ОЗУ)",
            (Language::Spanish, Self::Full) => "Completo (Todas las listas)",
            (Language::Spanish, Self::NowPlayingOnly) => "Solo pista actual",
            (Language::Spanish, Self::Off) => "Desactivado (Mínima RAM)",
            (Language::ChineseSimplified, Self::Full) => "全部（所有列表）",
            (Language::ChineseSimplified, Self::NowPlayingOnly) => "仅当前播放",
            (Language::ChineseSimplified, Self::Off) => "关闭（最低内存）",
        }
    }
}

/// Track list display layout across Discover, Likes, Search, Following, and Playlists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrackLayout {
    List,
    Grid,
    #[default]
    Wave,
}

/// Visual theme preset controlling panel surface colors, contrast, and layout feel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    #[default]
    LiquidGlass,
    OledBlack,
    MidnightBlue,
    NordDark,
    RosePine,
    FlatMinimal,
    DeezerDark,
    ApplePearlLight,
    AppleMusicDark,
}

impl ThemePreset {
    pub const ALL: [Self; 9] = [
        Self::LiquidGlass,
        Self::ApplePearlLight,
        Self::AppleMusicDark,
        Self::DeezerDark,
        Self::OledBlack,
        Self::MidnightBlue,
        Self::NordDark,
        Self::RosePine,
        Self::FlatMinimal,
    ];

    pub fn as_u8(self) -> u8 {
        match self {
            Self::LiquidGlass => 0,
            Self::OledBlack => 1,
            Self::MidnightBlue => 2,
            Self::NordDark => 3,
            Self::RosePine => 4,
            Self::FlatMinimal => 5,
            Self::DeezerDark => 6,
            Self::ApplePearlLight => 7,
            Self::AppleMusicDark => 8,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::OledBlack,
            2 => Self::MidnightBlue,
            3 => Self::NordDark,
            4 => Self::RosePine,
            5 => Self::FlatMinimal,
            6 => Self::DeezerDark,
            7 => Self::ApplePearlLight,
            8 => Self::AppleMusicDark,
            _ => Self::LiquidGlass,
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::Vietnamese, Self::LiquidGlass) => "Kính lỏng Tối (Mặc định)",
            (Language::Vietnamese, Self::ApplePearlLight) => "Apple Pearl Sáng (PureTune)",
            (Language::Vietnamese, Self::AppleMusicDark) => "Apple Music Nhung tối",
            (Language::Vietnamese, Self::DeezerDark) => "Deezer Đậm sắc nét",
            (Language::Vietnamese, Self::OledBlack) => "OLED Đen sâu",
            (Language::Vietnamese, Self::MidnightBlue) => "Xanh đêm Midnight",
            (Language::Vietnamese, Self::NordDark) => "Xám lạnh Nord",
            (Language::Vietnamese, Self::RosePine) => "Tím trầm Rosé Pine",
            (Language::Vietnamese, Self::FlatMinimal) => "Phẳng tối giản",
            (Language::German, Self::ApplePearlLight) => "Apple Pearl Hell",
            (Language::German, Self::OledBlack) => "OLED Tiefschwarz",
            (Language::German, Self::FlatMinimal) => "Flach Minimal",
            (Language::Russian, Self::ApplePearlLight) => "Apple Pearl Светлая",
            (Language::Russian, Self::OledBlack) => "OLED Чёрный",
            (Language::Russian, Self::FlatMinimal) => "Плоский минимализм",
            (Language::Spanish, Self::ApplePearlLight) => "Apple Pearl Claro",
            (Language::Spanish, Self::OledBlack) => "OLED Negro puro",
            (Language::Spanish, Self::FlatMinimal) => "Plano minimalista",
            (Language::ChineseSimplified, Self::LiquidGlass) => "液态玻璃 · 暗色",
            (Language::ChineseSimplified, Self::ApplePearlLight) => "液态玻璃 · 浅色 (PureTune)",
            (Language::ChineseSimplified, Self::AppleMusicDark) => "Apple Music 深绒",
            (Language::ChineseSimplified, Self::DeezerDark) => "Deezer 深邃暗黑",
            (Language::ChineseSimplified, Self::OledBlack) => "OLED 纯黑",
            (Language::ChineseSimplified, Self::MidnightBlue) => "午夜深蓝",
            (Language::ChineseSimplified, Self::NordDark) => "北欧极寒 Nord",
            (Language::ChineseSimplified, Self::RosePine) => "玫瑰松 Rosé Pine",
            (Language::ChineseSimplified, Self::FlatMinimal) => "极简扁平",
            (_, Self::LiquidGlass) => "Liquid Glass Dark",
            (_, Self::ApplePearlLight) => "Apple Pearl Light",
            (_, Self::AppleMusicDark) => "Apple Music Velvet",
            (_, Self::DeezerDark) => "Deezer Dark",
            (_, Self::OledBlack) => "OLED Pitch Black",
            (_, Self::MidnightBlue) => "Midnight Navy",
            (_, Self::NordDark) => "Nord Arctic",
            (_, Self::RosePine) => "Rosé Pine",
            (_, Self::FlatMinimal) => "Flat Minimal",
        }
    }
}

/// Accent color preference for controls, progress bar, and highlights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccentMode {
    /// Automatically extracts a vivid accent hue from the active track's cover art.
    #[default]
    Dynamic,
    SoundCloudOrange,
    Crimson,
    Violet,
    Emerald,
    Sky,
    Gold,
    Rose,
    Cyan,
    Monochrome,
}

impl AccentMode {
    pub const ALL: [Self; 10] = [
        Self::Dynamic,
        Self::SoundCloudOrange,
        Self::Crimson,
        Self::Violet,
        Self::Emerald,
        Self::Sky,
        Self::Gold,
        Self::Rose,
        Self::Cyan,
        Self::Monochrome,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::Vietnamese, Self::Dynamic) => "Tự động (Ảnh bìa)",
            (Language::Vietnamese, Self::SoundCloudOrange) => "Cam SoundCloud",
            (Language::Vietnamese, Self::Crimson) => "Đỏ thẫm",
            (Language::Vietnamese, Self::Violet) => "Tím",
            (Language::Vietnamese, Self::Emerald) => "Xanh ngọc",
            (Language::Vietnamese, Self::Sky) => "Xanh da trời",
            (Language::Vietnamese, Self::Gold) => "Vàng ấm",
            (Language::Vietnamese, Self::Rose) => "Hồng Neon",
            (Language::Vietnamese, Self::Cyan) => "Xanh Cyan",
            (Language::Vietnamese, Self::Monochrome) => "Trắng OLED",
            (Language::German, Self::Dynamic) => "Dynamisch (Cover)",
            (Language::German, Self::Monochrome) => "OLED Weiß",
            (Language::Russian, Self::Dynamic) => "Авто (Обложка)",
            (Language::Russian, Self::Monochrome) => "OLED Белый",
            (Language::Spanish, Self::Dynamic) => "Dinámico (Portada)",
            (Language::Spanish, Self::Monochrome) => "OLED Blanco",
            (Language::ChineseSimplified, Self::Dynamic) => "动态（跟随封面）",
            (Language::ChineseSimplified, Self::SoundCloudOrange) => "SoundCloud 橙",
            (Language::ChineseSimplified, Self::Crimson) => "绯红",
            (Language::ChineseSimplified, Self::Violet) => "紫罗兰",
            (Language::ChineseSimplified, Self::Emerald) => "翡翠绿",
            (Language::ChineseSimplified, Self::Sky) => "天空蓝",
            (Language::ChineseSimplified, Self::Gold) => "暖金",
            (Language::ChineseSimplified, Self::Rose) => "霓虹粉",
            (Language::ChineseSimplified, Self::Cyan) => "赛博青",
            (Language::ChineseSimplified, Self::Monochrome) => "OLED 纯白",
            (_, Self::Dynamic) => "Dynamic (Cover)",
            (_, Self::SoundCloudOrange) => "SoundCloud Orange",
            (_, Self::Crimson) => "Crimson",
            (_, Self::Violet) => "Violet",
            (_, Self::Emerald) => "Emerald",
            (_, Self::Sky) => "Sky Blue",
            (_, Self::Gold) => "Warm Gold",
            (_, Self::Rose) => "Neon Rose",
            (_, Self::Cyan) => "Cyber Cyan",
            (_, Self::Monochrome) => "OLED White",
        }
    }

    pub fn fixed_rgb(self) -> Option<[u8; 3]> {
        match self {
            Self::Dynamic => None,
            Self::SoundCloudOrange => Some([255, 85, 0]),
            Self::Crimson => Some([239, 68, 92]),
            Self::Violet => Some([168, 85, 247]),
            Self::Emerald => Some([52, 211, 153]),
            Self::Sky => Some([56, 189, 248]),
            Self::Gold => Some([245, 190, 56]),
            Self::Rose => Some([244, 114, 182]),
            Self::Cyan => Some([34, 211, 238]),
            Self::Monochrome => Some([238, 240, 246]),
        }
    }
}

/// How playback transitions from one track to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransitionMode {
    Off,
    Crossfade,
    #[default]
    AutoMix,
}

impl TransitionMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Crossfade, Self::AutoMix];

    pub fn as_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Crossfade => 1,
            Self::AutoMix => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Off,
            1 => Self::Crossfade,
            _ => Self::AutoMix,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_transition_secs() -> f32 {
    5.0
}

fn default_one() -> f32 {
    1.0
}

fn default_frameless() -> bool {
    cfg!(target_os = "windows")
}

fn default_close_to_tray() -> bool {
    cfg!(target_os = "windows")
}

/// A user-saved 10-band EQ preset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomEqPreset {
    pub name: String,
    #[serde(default)]
    pub gains: [f32; 10],
}

/// Maximum allowed `config.json` size on load (2 MiB) to prevent OOM on corrupt files.
pub(crate) const MAX_SMALL_JSON_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum allowed large library/playlist JSON cache size on load (8 MiB).
pub(crate) const MAX_LARGE_JSON_BYTES: u64 = 8 * 1024 * 1024;

/// Reads a UTF-8 text file safely up to `max_bytes`, checking metadata up front and
/// bounding the stream with `Read::take` to guard against TOCTOU growth.
pub(crate) fn read_file_to_string_bounded(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    let meta = fs::metadata(path)?;
    if meta.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes}-byte safety cap"),
        ));
    }
    let file = fs::File::open(path)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    let n = file.take(max_bytes.saturating_add(1)).read_to_end(&mut buf)?;
    if (n as u64) > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes}-byte safety cap"),
        ));
    }
    String::from_utf8(buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// In-memory digest cache of the last persisted protected envelopes for `AppConfig`.
/// Stores ONLY 32-byte SHA-256 digests of the plaintext (never extra plaintext copies)
/// alongside the already-encrypted envelope string, skipping redundant OS keystore/DPAPI/
/// D-Bus writes on trivial UI saves while guaranteeing ANY token add/update/refresh/clear
/// or directory change always re-persists cleanly.
#[derive(Debug, Default)]
struct PersistedSecretsCache {
    cfg_dir: Option<PathBuf>,
    oauth_token: Option<([u8; 32], String)>,
    oauth_session_id: Option<([u8; 32], String)>,
    web_discover_token: Option<([u8; 32], String)>,
    /// Protected credential envelopes that could not be decrypted in this session
    /// (e.g. DPAPI Portable USB opened on another PC, or temporarily locked Linux keyring).
    /// Re-emitted on unrelated config saves so original credentials are not destroyed;
    /// cleared on explicit logout (`clear_all`) or when a new credential is written.
    preserved_oauth_token: Option<String>,
    preserved_oauth_session_id: Option<String>,
    preserved_web_discover_token: Option<String>,
}

impl PersistedSecretsCache {
    fn reset_for_dir(&mut self, dir: Option<&Path>) {
        let target = dir.map(Path::to_path_buf);
        if self.cfg_dir != target {
            self.cfg_dir = target;
            self.clear_all();
        }
    }

    fn slot(&self, slot: &str) -> Option<&([u8; 32], String)> {
        match slot {
            "oauth_token" => self.oauth_token.as_ref(),
            "oauth_session_id" => self.oauth_session_id.as_ref(),
            "web_discover_token" => self.web_discover_token.as_ref(),
            _ => None,
        }
    }

    fn slot_mut(&mut self, slot: &str) -> Option<&mut Option<([u8; 32], String)>> {
        match slot {
            "oauth_token" => Some(&mut self.oauth_token),
            "oauth_session_id" => Some(&mut self.oauth_session_id),
            "web_discover_token" => Some(&mut self.web_discover_token),
            _ => None,
        }
    }

    fn preserved_slot(&self, slot: &str) -> Option<&str> {
        match slot {
            "oauth_token" => self.preserved_oauth_token.as_deref(),
            "oauth_session_id" => self.preserved_oauth_session_id.as_deref(),
            "web_discover_token" => self.preserved_web_discover_token.as_deref(),
            _ => None,
        }
    }

    fn preserved_slot_mut(&mut self, slot: &str) -> Option<&mut Option<String>> {
        match slot {
            "oauth_token" => Some(&mut self.preserved_oauth_token),
            "oauth_session_id" => Some(&mut self.preserved_oauth_session_id),
            "web_discover_token" => Some(&mut self.preserved_web_discover_token),
            _ => None,
        }
    }

    fn clear_all(&mut self) {
        self.oauth_token = None;
        self.oauth_session_id = None;
        self.web_discover_token = None;
        self.preserved_oauth_token = None;
        self.preserved_oauth_session_id = None;
        self.preserved_web_discover_token = None;
    }
}

fn secret_sha256(plain: &str) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, plain.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// Persistent application settings stored in `config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub oauth_token: Option<String>,
    #[serde(default)]
    pub oauth_session_id: Option<String>,
    /// Optional secondary SoundCloud Web `oauth_token` paired with an OAuth 1-click
    /// primary session ("Web Discover Boost") strictly for read-only personalized
    /// Discover shelves and cross-device Web play-history pull.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_discover_token: Option<String>,
    #[serde(skip)]
    persisted_secrets: Arc<Mutex<PersistedSecretsCache>>,
    /// Set when `load_from` rejected an oversized/unreadable existing `config.json`
    /// so later UI saves refuse to overwrite the original profile with defaults.
    #[serde(skip)]
    read_only_rejected_path: Option<PathBuf>,
    /// Set during `hydrate` when one or more persisted encrypted secrets (`dpapi:v1:` /
    /// `local:v1:` / `secret-service:v1:`) could not be unlocked (e.g., Portable USB moved
    /// to a different Windows machine), so the UI can notify the user cleanly while keeping
    /// every non-secret setting intact.
    #[serde(skip)]
    pub unreadable_secrets: bool,
    #[serde(default)]
    pub oauth_api_host: Option<String>,
    /// Optional user-configured self-hosted `motly-auth-api` HTTPS origin
    /// (e.g. `"https://auth.example.com"`). When unset, browser OAuth uses
    /// only `https://motlysuana.org` with zero third-party fallback hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_oauth_api_host: Option<String>,
    pub client_id: Option<String>,
    pub volume: f32,
    pub prefer_hq: bool,
    pub audio_cache_limit_mb: u64,

    // Audio & Equalizer
    pub output_device: Option<String>,
    #[serde(default = "default_one")]
    pub playback_speed: f32,
    #[serde(default)]
    pub playback_pitch: f32,
    pub eq_enabled: bool,
    pub eq_gains: [f32; 10],
    #[serde(default = "default_true")]
    pub eq_no_clip: bool,
    /// User-saved named EQ presets (in addition to the built-in ones).
    #[serde(default)]
    pub custom_eq_presets: Vec<CustomEqPreset>,
    #[serde(default)]
    pub transition_mode: TransitionMode,
    #[serde(default = "default_transition_secs")]
    pub transition_secs: f32,
    #[serde(default)]
    pub normalize_volume: bool,
    #[serde(default)]
    pub bass_boost: BassBoostConfig,
    #[serde(default)]
    pub space_reverb: SpaceReverbConfig,
    #[serde(default)]
    pub show_remaining_time: bool,
    #[serde(default = "default_true")]
    pub karaoke_lyrics: bool,
    /// Optional opt-in LyricsPlus (KPOE) karaoke source (OFF by default).
    #[serde(default)]
    pub enable_lyricsplus: bool,
    /// Optional custom HTTPS-only LyricsPlus mirror base URL (defaults to `https://lyricsplus.binimum.org`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lyricsplus_mirror: Option<String>,

    // Appearance & Language
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub theme_preset: ThemePreset,
    pub backdrop_style: BackdropStyle,
    #[serde(default = "default_one")]
    pub bg_brightness: f32,
    pub accent_mode: AccentMode,
    pub compact_rows: bool,
    #[serde(default)]
    pub track_layout: TrackLayout,
    #[serde(default = "default_frameless")]
    pub frameless_titlebar: bool,

    // Window & System
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub window_size: Option<[f32; 2]>,
    #[serde(default)]
    pub window_maximized: bool,
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,
    #[serde(default)]
    pub dismissed_update_tag: Option<String>,
    /// Show the zero-RAM What's New / Changelog comparison modal once after updating.
    #[serde(default = "default_true")]
    pub show_changelog_on_update: bool,
    /// Last seen release stamp (`<pkg>@<changelog_head>`) so What's New appears once per update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_version: Option<String>,

    // Modular Performance & Feature Toggles (all default ON; disabled features stay OFF across restarts)
    #[serde(default = "default_true")]
    pub enable_backdrop_effects: bool,
    /// Real OpenGL Apple HIG Liquid Glass backdrop refraction shader (<= 2.6 MiB VRAM; freed on Tray/OFF).
    #[serde(default = "default_true")]
    pub enable_liquid_glass_shader: bool,
    #[serde(default)]
    pub artwork_mode: ArtworkMode,
    #[serde(default = "default_true")]
    pub enable_cjk_fonts: bool,
    #[serde(default = "default_true")]
    pub enable_eq: bool,
    #[serde(default = "default_true")]
    pub enable_bass_boost: bool,
    #[serde(default = "default_true")]
    pub enable_space_reverb: bool,
    #[serde(default = "default_true")]
    pub enable_speed_pitch: bool,
    #[serde(default = "default_true")]
    pub enable_transitions: bool,
    #[serde(default = "default_true")]
    pub enable_normalization: bool,
    #[serde(default = "default_true")]
    pub enable_discover: bool,
    #[serde(default = "default_true")]
    pub enable_following_feed: bool,
    #[serde(default = "default_true")]
    pub enable_radio: bool,
    #[serde(default = "default_true")]
    pub enable_lyrics: bool,
    #[serde(default = "default_true")]
    pub enable_miniplayer: bool,
    #[serde(default = "default_true")]
    pub enable_playlist_import: bool,
    #[serde(default = "default_true")]
    pub enable_wifi_cast: bool,
    #[serde(default = "default_true")]
    pub enable_discord_rpc: bool,
    /// Per-track YouTube-style resume timestamps (~4.8 KB RAM max; ON by default, OFF in Ultra-Lite).
    #[serde(default = "default_true")]
    pub enable_playback_progress: bool,
    /// Per-track timestamp bookmarks / chapters for long mixes (stored in local bookmarks.json; ON by default, OFF in Ultra-Lite).
    #[serde(default = "default_true")]
    pub enable_bookmarks: bool,

    // Discord Rich Presence
    #[serde(default)]
    pub discord_client_id: Option<String>,

    /// Per-track manual lyrics sync offsets in seconds (LRU-capped at 128 tracks, ~2 KB max).
    /// Positive shifts lyrics earlier (when lyrics lag behind vocals); negative shifts later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lyrics_offsets: Vec<(u64, f32)>,

    /// When enabled, manually queued tracks ("Play Next" / "Add to Queue") carry over after the
    /// newly selected song whenever you start playing another playlist or track (OFF by default).
    #[serde(default)]
    pub keep_manual_queue_on_play: bool,

    /// Shows compact 1-2 line synced lyrics on the floating Miniplayer (OFF by default; 0 RAM when off).
    #[serde(default)]
    pub miniplayer_show_lyrics: bool,
}

pub const PERF_FEATURE_COUNT: usize = 20;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacyFeatureFlags {
    enable_dsp: Option<bool>,
    enable_miniplayer_and_import: Option<bool>,
    enable_discover: Option<bool>,
    enable_eq: Option<bool>,
    enable_bass_boost: Option<bool>,
    enable_space_reverb: Option<bool>,
    enable_speed_pitch: Option<bool>,
    enable_transitions: Option<bool>,
    enable_normalization: Option<bool>,
    enable_radio: Option<bool>,
    enable_miniplayer: Option<bool>,
    enable_playlist_import: Option<bool>,
}

impl AppConfig {
    pub fn apply_ultra_lite(&mut self) {
        self.enable_backdrop_effects = false;
        self.enable_liquid_glass_shader = false;
        self.artwork_mode = ArtworkMode::NowPlayingOnly;
        self.enable_cjk_fonts = false;
        self.enable_eq = false;
        self.enable_bass_boost = false;
        self.enable_space_reverb = false;
        self.enable_speed_pitch = false;
        self.enable_transitions = false;
        self.enable_normalization = false;
        self.enable_discover = false;
        self.enable_following_feed = false;
        self.enable_radio = false;
        self.enable_lyrics = false;
        self.enable_miniplayer = false;
        self.enable_playlist_import = false;
        self.enable_wifi_cast = false;
        self.enable_discord_rpc = false;
        self.enable_playback_progress = false;
        self.enable_bookmarks = false;
    }

    pub fn restore_all_features(&mut self) {
        self.enable_backdrop_effects = true;
        self.enable_liquid_glass_shader = true;
        self.artwork_mode = ArtworkMode::Full;
        self.enable_cjk_fonts = true;
        self.enable_eq = true;
        self.enable_bass_boost = true;
        self.enable_space_reverb = true;
        self.enable_speed_pitch = true;
        self.enable_transitions = true;
        self.enable_normalization = true;
        self.enable_discover = true;
        self.enable_following_feed = true;
        self.enable_radio = true;
        self.enable_lyrics = true;
        self.enable_miniplayer = true;
        self.enable_playlist_import = true;
        self.enable_wifi_cast = true;
        self.enable_discord_rpc = true;
        self.enable_playback_progress = true;
        self.enable_bookmarks = true;
    }

    pub fn disabled_feature_count(&self) -> usize {
        [
            !self.enable_backdrop_effects,
            !self.enable_liquid_glass_shader,
            self.artwork_mode != ArtworkMode::Full,
            !self.enable_cjk_fonts,
            !self.enable_eq,
            !self.enable_bass_boost,
            !self.enable_space_reverb,
            !self.enable_speed_pitch,
            !self.enable_transitions,
            !self.enable_normalization,
            !self.enable_discover,
            !self.enable_following_feed,
            !self.enable_radio,
            !self.enable_lyrics,
            !self.enable_miniplayer,
            !self.enable_playlist_import,
            !self.enable_wifi_cast,
            !self.enable_discord_rpc,
            !self.enable_playback_progress,
            !self.enable_bookmarks,
        ]
        .into_iter()
        .filter(|&off| off)
        .count()
    }

    pub fn is_ultra_lite(&self) -> bool {
        self.disabled_feature_count() == PERF_FEATURE_COUNT
    }

    pub fn lyrics_offset_for(&self, track_id: u64) -> f32 {
        self.lyrics_offsets
            .iter()
            .rev()
            .find(|&&(id, _)| id == track_id)
            .map(|&(_, off)| off.clamp(-30.0, 30.0))
            .unwrap_or(0.0)
    }

    pub fn set_lyrics_offset(&mut self, track_id: u64, offset_secs: f32) {
        self.lyrics_offsets.retain(|&(id, _)| id != track_id);
        let clean = if offset_secs.is_finite() {
            (offset_secs.clamp(-30.0, 30.0) * 100.0).round() / 100.0
        } else {
            0.0
        };
        if clean.abs() >= 0.01 {
            self.lyrics_offsets.push((track_id, clean));
            const MAX_OFFSETS: usize = 128;
            if self.lyrics_offsets.len() > MAX_OFFSETS {
                let excess = self.lyrics_offsets.len() - MAX_OFFSETS;
                self.lyrics_offsets.drain(0..excess);
            }
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            oauth_token: None,
            oauth_session_id: None,
            web_discover_token: None,
            persisted_secrets: Arc::new(Mutex::new(PersistedSecretsCache::default())),
            read_only_rejected_path: None,
            unreadable_secrets: false,
            oauth_api_host: None,
            custom_oauth_api_host: None,
            client_id: None,
            volume: DEFAULT_VOLUME,
            prefer_hq: true,
            audio_cache_limit_mb: DEFAULT_CACHE_LIMIT_MB,
            output_device: None,
            playback_speed: 1.0,
            playback_pitch: 0.0,
            eq_enabled: false,
            eq_gains: [0.0; 10],
            eq_no_clip: true,
            custom_eq_presets: Vec::new(),
            transition_mode: TransitionMode::AutoMix,
            transition_secs: 5.0,
            normalize_volume: false,
            bass_boost: BassBoostConfig::default(),
            space_reverb: SpaceReverbConfig::default(),
            show_remaining_time: false,
            karaoke_lyrics: true,
            enable_lyricsplus: false,
            lyricsplus_mirror: None,
            language: Language::default(),
            theme_preset: ThemePreset::LiquidGlass,
            backdrop_style: BackdropStyle::Kawarp,
            bg_brightness: 1.0,
            accent_mode: AccentMode::Dynamic,
            compact_rows: false,
            track_layout: TrackLayout::Wave,
            frameless_titlebar: default_frameless(),
            close_to_tray: default_close_to_tray(),
            sidebar_collapsed: true,
            window_size: None,
            window_maximized: false,
            check_updates_on_startup: true,
            dismissed_update_tag: None,
            show_changelog_on_update: true,
            last_seen_version: None,
            enable_backdrop_effects: true,
            enable_liquid_glass_shader: true,
            artwork_mode: ArtworkMode::Full,
            enable_cjk_fonts: true,
            enable_eq: true,
            enable_bass_boost: true,
            enable_space_reverb: true,
            enable_speed_pitch: true,
            enable_transitions: true,
            enable_normalization: true,
            enable_discover: true,
            enable_following_feed: true,
            enable_radio: true,
            enable_lyrics: true,
            enable_miniplayer: true,
            enable_playlist_import: true,
            enable_wifi_cast: true,
            enable_discord_rpc: true,
            enable_playback_progress: true,
            enable_bookmarks: true,
            discord_client_id: None,
            lyrics_offsets: Vec::new(),
            keep_manual_queue_on_play: false,
            miniplayer_show_lyrics: false,
        }
    }
}

pub fn normalize_discord_client_id(raw: &str) -> Option<String> {
    let t = raw.trim();
    if crate::presence::discord::is_valid_client_id(t) {
        Some(t.to_string())
    } else {
        None
    }
}

/// Validates and canonicalizes an OAuth gateway origin (`https://<domain>[:port]`).
///
/// Enforces HTTPS, rejects IP literals, userinfo, paths, queries, fragments, and malformed
/// hostnames so `x-session-id` credentials can only be sent to `https://motlysuana.org` or
/// an explicitly configured self-hosted `motly-auth-api` HTTPS origin.
pub fn normalize_oauth_api_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let path = parsed.path();
    if !path.is_empty() && path != "/" {
        return None;
    }
    let url::Host::Domain(domain_raw) = parsed.host()? else {
        return None;
    };
    let domain = domain_raw.trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty()
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.starts_with('-')
        || domain.ends_with('-')
        || domain.contains("..")
    {
        return None;
    }
    match parsed.port() {
        Some(port) => Some(format!("https://{domain}:{port}")),
        None => Some(format!("https://{domain}")),
    }
}

/// Validates a persisted session's pinned OAuth host against the official gateway
/// (`https://motlysuana.org`) or the user's explicitly configured `custom_oauth_api_host`.
pub fn sanitize_pinned_oauth_host(
    pinned: Option<&str>,
    custom_host: Option<&str>,
) -> Option<String> {
    let candidate = pinned.and_then(normalize_oauth_api_host)?;
    if candidate == crate::api::MOTLY_AUTH_API_HOST {
        return Some(candidate);
    }
    let custom = custom_host.and_then(normalize_oauth_api_host)?;
    (candidate == custom).then_some(candidate)
}

/// Scans arbitrary text (cURL, Authorization header, Cookie, JSON, or raw paste) for a
/// 3-segment SoundCloud Web JWT (`eyJ<header>.<payload>.<sig>`).
fn find_jwt_token(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for (idx, _) in text.match_indices("eyJ") {
        if idx > 0 {
            let prev = bytes[idx - 1];
            if prev.is_ascii_alphanumeric() || matches!(prev, b'-' | b'_' | b'.') {
                continue;
            }
        }
        let cand: String = text[idx..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        if cand.len() > 4096 {
            continue;
        }
        let mut parts = cand.split('.');
        let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if h.len() >= 10 && p.len() >= 10 && s.len() >= 16 {
            return Some(cand);
        }
    }
    None
}

/// Smart extractor that pulls a SoundCloud `oauth_token` (both modern Web JWT `eyJ...`
/// and legacy `2-<uid>-<aid>-<secret>`) out of raw tokens, `OAuth ...` / `Bearer ...`
/// headers, `document.cookie`, JSON payloads, or DevTools cURL text.
pub fn extract_smart_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Key-value cookie/JSON extraction first (`oauth_token=...` or `"oauth_token":"..."`)
    //    so pasting a full Cookie header picks `oauth_token` even when other JWT cookies exist.
    for key in ["oauth_token=", "oauth_token\":", "access_token\":"] {
        if let Some(pos) = trimmed.find(key) {
            let rest = trimmed[pos + key.len()..].trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ':' | '=')
            });
            let val: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && !matches!(c, ';' | '"' | '\'' | ',' | '}'))
                .collect();
            if let Some(tok) = normalize_oauth_token(&val) {
                return Some(tok);
            }
        }
    }

    // 2. Scan for legacy SoundCloud oauth_token pattern (`2-<uid>-<aid>-<secret>`) anywhere in text.
    let bytes = trimmed.as_bytes();
    for (idx, _) in trimmed.match_indices("2-") {
        if idx > 0 {
            let prev = bytes[idx - 1];
            if prev.is_ascii_alphanumeric() || prev == b'-' || prev == b'_' {
                continue;
            }
        }
        let cand: String = trimmed[idx..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        let parts: Vec<&str> = cand.split('-').collect();
        if parts.len() >= 4
            && parts[0] == "2"
            && parts[1].chars().all(|c| c.is_ascii_digit())
            && parts[2].chars().all(|c| c.is_ascii_digit())
            && parts[3].len() >= 6
        {
            return Some(cand);
        }
    }

    // 3. Scan for modern SoundCloud Web JWT (`eyJ<hdr>.<payload>.<sig>`) in raw paste,
    //    `Authorization: OAuth eyJ...`, or cURL snippets.
    if let Some(jwt) = find_jwt_token(trimmed) {
        return Some(jwt);
    }

    normalize_oauth_token(trimmed)
}

/// Normalizes a pasted SoundCloud `oauth_token` by trimming whitespace and
/// stripping an optional `OAuth` or `Bearer` scheme prefix.
pub fn normalize_oauth_token(raw: &str) -> Option<String> {
    let mut cleaned = raw.trim().trim_matches('"').trim_matches('\'').trim();
    for prefix in ["OAuth", "oauth", "Bearer", "bearer"] {
        if let Some(rest) = cleaned.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                cleaned = rest.trim();
                break;
            }
        }
    }
    let cleaned = cleaned.trim_matches('"').trim_matches('\'').trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

/// Resolves the config file path and audio cache directory (compatibility wrapper over
/// [`crate::paths::resolve_default_app_paths`]).
#[allow(dead_code)]
pub fn resolve_app_paths() -> (PathBuf, PathBuf) {
    let paths = crate::paths::resolve_default_app_paths();
    (paths.config_path, paths.audio_cache_dir)
}

#[cfg(all(test, target_os = "macos"))]
fn migrate_legacy_config(legacy_cfg: &Path, new_cfg: &Path) {
    let _ = crate::migration::migrate_macos_legacy_config(legacy_cfg, new_cfg);
}

/// Path of the per-user key that protects credentials at rest on macOS (and on Linux
/// when Portable mode is active or no unlocked Secret Service daemon is available).
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn secret_key_path() -> PathBuf {
    let paths = crate::paths::resolve_default_app_paths();
    paths.data_dir.join("secrets.key")
}

#[allow(clippy::too_many_arguments)]
fn unprotect_optional_secret<F>(
    mode: StorageMode,
    slot: &str,
    raw: Option<String>,
    normalize: F,
    needs_migration: &mut bool,
    unreadable_secrets: &mut bool,
    cfg_dir: Option<&Path>,
    cache: &Mutex<PersistedSecretsCache>,
) -> Option<String>
where
    F: FnOnce(&str) -> Option<String>,
{
    let raw = raw?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if crate::platform::secrets::is_protected_secret(trimmed) {
        let Ok(plain) = crate::platform::secrets::unprotect_secret_for(mode, trimmed, cfg_dir)
        else {
            *unreadable_secrets = true;
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.reset_for_dir(cfg_dir);
            if let Some(preserved) = guard.preserved_slot_mut(slot) {
                *preserved = Some(trimmed.to_string());
            }
            return None;
        };
        let normalized = normalize(&plain)?;
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.reset_for_dir(cfg_dir);
        if let Some(entry) = guard.slot_mut(slot) {
            *entry = Some((secret_sha256(&normalized), trimmed.to_string()));
        }
        if let Some(preserved) = guard.preserved_slot_mut(slot) {
            *preserved = None;
        }
        Some(normalized)
    } else {
        let normalized = normalize(trimmed)?;
        if cfg!(any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos"
        )) {
            *needs_migration = true;
        }
        Some(normalized)
    }
}

fn protect_optional_secret(
    mode: StorageMode,
    slot: &str,
    val: &mut Option<String>,
    cfg_dir: Option<&Path>,
    cache: &Mutex<PersistedSecretsCache>,
    wrote_secret: &mut bool,
) -> Result<Option<String>, String> {
    protect_optional_secret_with(
        mode,
        slot,
        val,
        cfg_dir,
        cache,
        wrote_secret,
        crate::platform::secrets::protect_secret_for,
    )
}

fn protect_optional_secret_with<F>(
    mode: StorageMode,
    slot: &str,
    val: &mut Option<String>,
    cfg_dir: Option<&Path>,
    cache: &Mutex<PersistedSecretsCache>,
    wrote_secret: &mut bool,
    protect_fn: F,
) -> Result<Option<String>, String>
where
    F: FnOnce(StorageMode, &str, &str, Option<&Path>) -> Result<String, String>,
{
    if let Some(plain) = val.as_deref() {
        if !plain.is_empty() {
            let digest = secret_sha256(plain);
            {
                let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                if guard.cfg_dir.as_deref() == cfg_dir {
                    if let Some((cached_digest, cached_env)) = guard.slot(slot) {
                        if *cached_digest == digest
                            && crate::platform::secrets::is_protected_secret(cached_env)
                        {
                            *val = Some(cached_env.clone());
                            return Ok(None);
                        }
                    }
                }
            }
            *wrote_secret = true;
            match protect_fn(mode, slot, plain, cfg_dir) {
                Ok(envelope) => {
                    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    guard.reset_for_dir(cfg_dir);
                    if let Some(entry) = guard.slot_mut(slot) {
                        if crate::platform::secrets::is_protected_secret(&envelope) {
                            *entry = Some((digest, envelope.clone()));
                        } else {
                            *entry = None;
                        }
                    }
                    if let Some(preserved) = guard.preserved_slot_mut(slot) {
                        *preserved = None;
                    }
                    *val = Some(envelope);
                    return Ok(None);
                }
                Err(err) => {
                    // NEVER leave raw plaintext in `*val` (would leak credentials into
                    // `config.json`). Instead, if an existing encrypted envelope for this
                    // directory/slot is already cached or preserved, keep it intact in the
                    // cache and re-emit that encrypted envelope so a temporarily locked
                    // Linux Secret Service / Keychain never wipes stored credentials.
                    let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    let existing_envelope = if guard.cfg_dir.as_deref() == cfg_dir {
                        guard
                            .slot(slot)
                            .map(|(_, env)| env.as_str())
                            .or_else(|| guard.preserved_slot(slot))
                            .filter(|&env| crate::platform::secrets::is_protected_secret(env))
                            .map(str::to_string)
                    } else {
                        None
                    };
                    *val = existing_envelope;
                    return Ok(Some(format!("{slot}: {err}")));
                }
            }
        }
    }
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.slot_mut(slot) {
        *entry = None;
    }
    if guard.cfg_dir.as_deref() == cfg_dir {
        if let Some(preserved) = guard.preserved_slot(slot) {
            if crate::platform::secrets::is_protected_secret(preserved) {
                *val = Some(preserved.to_string());
            }
        }
    }
    Ok(None)
}

impl AppConfig {
    pub fn parse_from_str(raw: &str) -> Result<Self, serde_json::Error> {
        let mut cfg = serde_json::from_str::<Self>(raw)?;
        if let Ok(legacy) = serde_json::from_str::<LegacyFeatureFlags>(raw) {
            if legacy.enable_dsp == Some(false) {
                if legacy.enable_eq.is_none() {
                    cfg.enable_eq = false;
                }
                if legacy.enable_bass_boost.is_none() {
                    cfg.enable_bass_boost = false;
                }
                if legacy.enable_space_reverb.is_none() {
                    cfg.enable_space_reverb = false;
                }
                if legacy.enable_speed_pitch.is_none() {
                    cfg.enable_speed_pitch = false;
                }
                if legacy.enable_transitions.is_none() {
                    cfg.enable_transitions = false;
                }
                if legacy.enable_normalization.is_none() {
                    cfg.enable_normalization = false;
                }
            }
            if legacy.enable_discover == Some(false) && legacy.enable_radio.is_none() {
                cfg.enable_radio = false;
            }
            if legacy.enable_miniplayer_and_import == Some(false) {
                if legacy.enable_miniplayer.is_none() {
                    cfg.enable_miniplayer = false;
                }
                if legacy.enable_playlist_import.is_none() {
                    cfg.enable_playlist_import = false;
                }
            }
        }
        Ok(cfg)
    }

    #[allow(dead_code)]
    pub fn load_from(path: &Path) -> Self {
        Self::load_from_with_mode(path, StorageMode::Installed)
    }

    fn load_rejected_fallback(path: &Path, mode: StorageMode, backup_bad: bool) -> Self {
        if backup_bad {
            let bad = path.with_extension("json.bad");
            let _ = copy_rejected_backup_once(path, &bad);
        }
        let mut fallback = Self::hydrate(Self::default(), path, mode);
        fallback.read_only_rejected_path = Some(path.to_path_buf());
        fallback
    }

    pub fn load_from_with_mode(path: &Path, mode: StorageMode) -> Self {
        let raw = match read_file_to_string_bounded(path, MAX_SMALL_JSON_BYTES) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                // Keep a recovery copy of an oversized or non-UTF-8 existing config and
                // refuse to overwrite `path` with defaults on later saves.
                return Self::load_rejected_fallback(path, mode, true);
            }
            Err(_) => {
                // Transient I/O / file-lock / permission failure: lock `path` read-only
                // so later autosaves never overwrite the unreadable config with defaults.
                return Self::load_rejected_fallback(path, mode, false);
            }
        };
        // Strip a UTF-8 BOM: Notepad/manual edits add one and it made the
        // whole config parse-fail back to defaults.
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        match Self::parse_from_str(raw) {
            Ok(cfg) => Self::hydrate(cfg, path, mode),
            Err(_) => {
                // Keep the damaged file (without overwriting an existing `.json.bad`)
                // and lock `path` read-only so later saves never destroy the original.
                Self::load_rejected_fallback(path, mode, true)
            }
        }
    }

    /// Locks `path` as read-only for this session (used when startup migration fails so
    /// defaults/window-geometry saves never overwrite the destination and block future retries).
    pub fn lock_read_only(&mut self, path: PathBuf) {
        self.read_only_rejected_path = Some(path);
    }

    /// Returns `true` when `path` is locked read-only for this session (load rejection or
    /// failed startup migration) so callers avoid deleting backups or OS keyring entries.
    pub fn is_read_only_for(&self, path: &Path) -> bool {
        self.read_only_rejected_path.as_deref() == Some(path)
    }

    /// Returns `true` if any cached persisted credential envelope uses Linux Secret Service
    /// (`secret-service:v1:`), helping Factory Reset distinguish an unused/absent daemon
    /// (minimal WM fallback to `local:v1:`) from a genuine Secret Service cleanup failure.
    pub fn any_persisted_secret_uses_secret_service(&self) -> bool {
        let g = self
            .persisted_secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let is_ss = |entry: &Option<([u8; 32], String)>| {
            entry
                .as_ref()
                .is_some_and(|(_, env)| env.starts_with("secret-service:v1:"))
        };
        let is_preserved_ss = |entry: &Option<String>| {
            entry
                .as_deref()
                .is_some_and(|env| env.starts_with("secret-service:v1:"))
        };
        is_ss(&g.oauth_token)
            || is_ss(&g.oauth_session_id)
            || is_ss(&g.web_discover_token)
            || is_preserved_ss(&g.preserved_oauth_token)
            || is_preserved_ss(&g.preserved_oauth_session_id)
            || is_preserved_ss(&g.preserved_web_discover_token)
    }

    /// Forces the next `save_to()` call to re-protect every non-empty credential slot.
    pub fn invalidate_secrets_cache(&self) {
        self.persisted_secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_all();
    }

    fn hydrate(mut cfg: Self, path: &Path, mode: StorageMode) -> Self {
        let mut needs_secret_migration = false;
        let mut unreadable_secrets = false;
        let cfg_dir = path.parent();
        cfg.oauth_token = unprotect_optional_secret(
            mode,
            "oauth_token",
            cfg.oauth_token.take(),
            normalize_oauth_token,
            &mut needs_secret_migration,
            &mut unreadable_secrets,
            cfg_dir,
            &cfg.persisted_secrets,
        );
        cfg.oauth_session_id = unprotect_optional_secret(
            mode,
            "oauth_session_id",
            cfg.oauth_session_id.take(),
            |s| {
                let s = s.trim();
                if s.is_empty() || s == "undefined" || s == "null" {
                    None
                } else {
                    Some(s.to_string())
                }
            },
            &mut needs_secret_migration,
            &mut unreadable_secrets,
            cfg_dir,
            &cfg.persisted_secrets,
        );
        cfg.web_discover_token = unprotect_optional_secret(
            mode,
            "web_discover_token",
            cfg.web_discover_token.take(),
            normalize_oauth_token,
            &mut needs_secret_migration,
            &mut unreadable_secrets,
            cfg_dir,
            &cfg.persisted_secrets,
        );
        cfg.unreadable_secrets = unreadable_secrets;
        cfg.custom_oauth_api_host = cfg
            .custom_oauth_api_host
            .as_deref()
            .and_then(normalize_oauth_api_host);
        cfg.oauth_api_host = sanitize_pinned_oauth_host(
            cfg.oauth_api_host.as_deref(),
            cfg.custom_oauth_api_host.as_deref(),
        );
        cfg.discord_client_id = cfg
            .discord_client_id
            .as_deref()
            .and_then(normalize_discord_client_id);
        cfg.lyricsplus_mirror = cfg
            .lyricsplus_mirror
            .as_deref()
            .and_then(|raw| crate::api::lyrics::validate_lyricsplus_mirror_url(raw).ok());
        cfg.volume = if cfg.volume.is_finite() {
            cfg.volume.clamp(0.0, 1.0)
        } else {
            DEFAULT_VOLUME
        };
        cfg.audio_cache_limit_mb = match cfg.audio_cache_limit_mb {
            0 => DEFAULT_CACHE_LIMIT_MB,
            1000 => 1024,
            v => v.clamp(MIN_CACHE_LIMIT_MB, MAX_CACHE_LIMIT_MB),
        };
        cfg.playback_speed = if cfg.playback_speed.is_finite() {
            cfg.playback_speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        cfg.playback_pitch = if cfg.playback_pitch.is_finite() {
            cfg.playback_pitch.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        cfg.bg_brightness = if cfg.bg_brightness.is_finite() {
            cfg.bg_brightness.clamp(0.4, 1.6)
        } else {
            1.0
        };
        cfg.transition_secs = if cfg.transition_secs.is_finite() {
            cfg.transition_secs.clamp(1.5, 12.0)
        } else {
            5.0
        };
        cfg.bass_boost = cfg.bass_boost.sanitized();
        cfg.space_reverb = cfg.space_reverb.sanitized();
        cfg.space_reverb.freeze = false;
        for g in &mut cfg.eq_gains {
            *g = if g.is_finite() {
                g.clamp(-12.0, 12.0)
            } else {
                0.0
            };
        }
        cfg.custom_eq_presets.retain(|preset| {
            !preset.name.trim().is_empty() && preset.name.len() <= 64
        });
        for preset in &mut cfg.custom_eq_presets {
            preset.name = preset.name.trim().to_string();
            for g in &mut preset.gains {
                *g = if g.is_finite() {
                    g.clamp(-12.0, 12.0)
                } else {
                    0.0
                };
            }
        }
        if needs_secret_migration {
            // Never copy plaintext credentials into `config.json.bak` during migration.
            if cfg.save_to_inner(path, false, mode).is_err() && cfg!(target_os = "linux") {
                // Keep the active in-memory session, but never leave a legacy plaintext token
                // on disk when Secret Service is unavailable during migration.
                let mut sanitized = cfg.clone();
                sanitized.oauth_token = None;
                sanitized.oauth_session_id = None;
                sanitized.web_discover_token = None;
                let _ = sanitized.save_to_inner(path, false, mode);
            }
            let _ = fs::remove_file(path.with_extension("json.bak"));
        }
        // Release Linux Secret Service D-Bus connection immediately after startup load.
        crate::platform::secrets::release_cached_store();
        cfg
    }

    /// Writes configuration atomically via `.tmp` + rename so crashes never corrupt state.
    /// Sensitive credentials are protected by the platform credential store on a cloned payload
    /// so in-memory tokens remain usable for the active session.
    ///
    /// Returns:
    /// - `Ok(None)` when everything (including credentials) was persisted.
    /// - `Ok(Some(warning))` when the config file was written, but one or more
    ///   credentials could not be protected (e.g. no Secret Service on Linux),
    ///   so they were left out and the user will be signed out next launch.
    /// - `Err` when the config file itself could not be written.
    #[allow(dead_code)]
    pub fn save_to(&self, path: &Path) -> Result<Option<String>, String> {
        self.save_to_with_mode(path, StorageMode::Installed)
    }

    pub fn save_to_with_mode(
        &self,
        path: &Path,
        mode: StorageMode,
    ) -> Result<Option<String>, String> {
        self.save_to_inner(path, true, mode)
    }

    fn save_to_inner(
        &self,
        path: &Path,
        keep_backup: bool,
        mode: StorageMode,
    ) -> Result<Option<String>, String> {
        if self.read_only_rejected_path.as_deref() == Some(path) {
            return Err(format!(
                "Existing {} was rejected on load (corrupt JSON, unreadable I/O error, invalid UTF-8, or exceeds {MAX_SMALL_JSON_BYTES}-byte safety cap); preserving file without overwriting",
                path.display()
            ));
        }
        if let Some(existing_len) = fs::metadata(path)
            .ok()
            .map(|m| m.len())
            .filter(|&len| len > MAX_SMALL_JSON_BYTES)
        {
            return Err(format!(
                "Existing config.json ({existing_len} bytes) exceeds {MAX_SMALL_JSON_BYTES}-byte safety cap; preserving file without overwriting"
            ));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create config directory: {e}"))?;
            }
        }
        let cfg_dir = path.parent();
        let mut persisted = self.clone();
        let mut warnings: Vec<String> = Vec::new();
        let mut wrote_secret = false;
        if let Some(warning) = protect_optional_secret(
            mode,
            "oauth_token",
            &mut persisted.oauth_token,
            cfg_dir,
            &self.persisted_secrets,
            &mut wrote_secret,
        )? {
            warnings.push(warning);
        }
        if let Some(warning) = protect_optional_secret(
            mode,
            "oauth_session_id",
            &mut persisted.oauth_session_id,
            cfg_dir,
            &self.persisted_secrets,
            &mut wrote_secret,
        )? {
            warnings.push(warning);
        }
        if let Some(warning) = protect_optional_secret(
            mode,
            "web_discover_token",
            &mut persisted.web_discover_token,
            cfg_dir,
            &self.persisted_secrets,
            &mut wrote_secret,
        )? {
            warnings.push(warning);
        }
        if wrote_secret {
            crate::platform::secrets::release_cached_store();
        }

        let json = serde_json::to_vec_pretty(&persisted)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        if (json.len() as u64) > MAX_SMALL_JSON_BYTES {
            return Err(format!(
                "Serialized config ({} bytes) exceeds {MAX_SMALL_JSON_BYTES}-byte safety cap",
                json.len()
            ));
        }

        write_atomic_private(path, &json, keep_backup)?;
        if warnings.is_empty() {
            Ok(None)
        } else {
            Ok(Some(warnings.join("; ")))
        }
    }
}

/// Atomically persists a JSON/state file via temp write (`0o600` on Unix) + optional `.bak` + rename.
pub(crate) fn write_atomic_private(
    path: &Path,
    bytes: &[u8],
    keep_backup: bool,
) -> Result<(), String> {
    write_atomic_private_opts(path, bytes, keep_backup, true)
}

pub(crate) fn write_atomic_private_opts(
    path: &Path,
    bytes: &[u8],
    keep_backup: bool,
    durable_fsync: bool,
) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create parent directory: {e}"))?;
        }
    }

    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{}", std::process::id(), seq));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        if durable_fsync {
            file.sync_all()?;
        }
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed to write temp file: {e}"));
    }

    if keep_backup && path.exists() {
        let _ = copy_private_file_opts(path, &path.with_extension("json.bak"), false);
    }
    if fs::rename(&tmp, path).is_err() {
        // Second chance on filesystems where cross-rename fails.
        if copy_private_file_opts(&tmp, path, durable_fsync).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err("Failed to commit file".to_string());
        }
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

const MAX_REJECTED_BACKUP_BYTES: u64 = 4 * 1024 * 1024;

/// Atomically creates a one-time `.json.bad` recovery backup (`create_new(true)` so an
/// existing backup is never clobbered and dangling symlinks are never followed), enforcing
/// `0o600` permissions on Unix and skipping unbounded copies above `MAX_REJECTED_BACKUP_BYTES`.
fn copy_rejected_backup_once(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = fs::metadata(src)?;
    if meta.len() > MAX_REJECTED_BACKUP_BYTES {
        return Ok(());
    }
    let reader = fs::File::open(src)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut writer = match opts.open(dst) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = writer.set_permissions(fs::Permissions::from_mode(0o600));
    }
    let mut limited = reader.take(MAX_REJECTED_BACKUP_BYTES);
    if let Err(err) = std::io::copy(&mut limited, &mut writer) {
        drop(writer);
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

/// Copies `src` to `dst` while enforcing `0o600` permissions on Unix BEFORE writing bytes
/// so private config backups/fallbacks never momentarily expose wide permissions.
fn copy_private_file_opts(src: &Path, dst: &Path, durable_fsync: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut reader = fs::File::open(src)?;
        let mut opts = fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true).mode(0o600);
        let mut writer = opts.open(dst)?;
        writer.set_permissions(fs::Permissions::from_mode(0o600))?;
        std::io::copy(&mut reader, &mut writer)?;
        if durable_fsync {
            writer.sync_all()?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::copy(src, dst)?;
        if durable_fsync {
            if let Ok(file) = fs::OpenOptions::new().write(true).open(dst) {
                let _ = file.sync_all();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    // Linux test credentials are stored in one process-wide mock Secret Service,
    // so serialize config tests that write the same credential slots.
    static SECRET_CONFIG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(target_os = "macos")]
    #[test]
    fn legacy_migration_carries_the_key_and_scrubs_plaintext_credentials() {
        use std::os::unix::fs::PermissionsExt;

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let base =
            std::env::temp_dir().join(format!("motly_legacy_mig_{}_{}", std::process::id(), seq));
        let legacy_dir = base.join("com.MotlySCL.MotlySCL");
        let new_dir = base.join("org.motlysuana.MotlySCL");
        fs::create_dir_all(&legacy_dir).unwrap();

        // BOM-prefixed legacy config with plaintext credentials, plus its key.
        let legacy_cfg = legacy_dir.join("config.json");
        fs::write(
            &legacy_cfg,
            "\u{feff}{\"oauth_token\":\"2-plaintext-token\",\"oauth_session_id\":\"2-session\",\"volume\":0.31}",
        )
        .unwrap();
        let legacy_key = legacy_dir.join("secrets.key");
        fs::write(&legacy_key, [7u8; 32]).unwrap();

        // Do not pre-create `new_dir`: the first migration must create it on demand.
        let new_cfg = new_dir.join("config.json");
        let legacy_bytes = fs::read(&legacy_cfg).unwrap();
        migrate_legacy_config(&legacy_cfg, &new_cfg);
        assert!(new_dir.is_dir());

        // The migrated config is a byte-for-byte copy, key carried over and locked
        // down; the legacy file is scrubbed afterwards.
        assert_eq!(fs::read(&new_cfg).unwrap(), legacy_bytes);
        let migrated_key = new_dir.join("secrets.key");
        assert_eq!(fs::read(&migrated_key).unwrap(), vec![7u8; 32]);
        assert_eq!(
            fs::metadata(&migrated_key).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // The legacy file keeps settings but no longer holds credentials.
        let legacy_raw = fs::read_to_string(&legacy_cfg).unwrap();
        let legacy_after: serde_json::Value =
            serde_json::from_str(legacy_raw.trim_start_matches('\u{feff}')).unwrap();
        assert!(legacy_after["oauth_token"].is_null());
        assert!(legacy_after["oauth_session_id"].is_null());
        assert!((legacy_after["volume"].as_f64().unwrap() - 0.31).abs() < 1e-6);

        // An existing destination config is never replaced.
        let sentinel_cfg = br#"{"volume":0.99}"#;
        fs::write(&new_cfg, sentinel_cfg).unwrap();
        migrate_legacy_config(&legacy_cfg, &new_cfg);
        assert_eq!(fs::read(&new_cfg).unwrap(), sentinel_cfg);

        // An existing destination key is never replaced.
        fs::write(&migrated_key, [9u8; 32]).unwrap();
        let other_cfg = new_dir.join("other.json");
        migrate_legacy_config(&legacy_cfg, &other_cfg);
        assert_eq!(fs::read(&migrated_key).unwrap(), vec![9u8; 32]);

        // An unreadable legacy key aborts the migration before anything is
        // written, so the next launch can retry.
        fs::remove_file(&other_cfg).unwrap();
        fs::remove_file(&migrated_key).unwrap();
        fs::set_permissions(&legacy_key, fs::Permissions::from_mode(0o000)).unwrap();
        let retry_cfg = new_dir.join("retry.json");
        migrate_legacy_config(&legacy_cfg, &retry_cfg);
        assert!(!retry_cfg.exists());
        fs::set_permissions(&legacy_key, fs::Permissions::from_mode(0o600)).unwrap();

        // Pre-existing stale staging files must be retried rather than mistaken
        // for an already-installed destination key.
        let collide_dir = base.join("collide_dest");
        fs::create_dir_all(&collide_dir).unwrap();
        for n in 0..=10u64 {
            fs::write(
                collide_dir.join(format!(".secrets.key.tmp.{}.{}", std::process::id(), n)),
                b"stale",
            )
            .unwrap();
        }
        migrate_legacy_config(&legacy_cfg, &collide_dir.join("config.json"));
        assert_eq!(fs::read(collide_dir.join("secrets.key")).unwrap(), vec![7u8; 32]);
        assert!(collide_dir.join("config.json").is_file());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn normalize_oauth_token_handles_prefixes_quotes_and_whitespace() {
        assert_eq!(normalize_oauth_token("   "), None);
        assert_eq!(normalize_oauth_token("OAuth  "), None);
        assert_eq!(
            normalize_oauth_token("  OAuth 2-12345-67890-abcdef  "),
            Some("2-12345-67890-abcdef".to_string())
        );
        assert_eq!(
            normalize_oauth_token("Bearer \"2-999-abc\""),
            Some("2-999-abc".to_string())
        );
        assert_eq!(
            normalize_oauth_token("2-raw-token"),
            Some("2-raw-token".to_string())
        );
    }

    #[test]
    fn extract_smart_token_parses_cookies_curl_and_json() {
        assert_eq!(
            extract_smart_token("sc_session=abc; oauth_token=2-298612-123456-AbCdEfGh; theme=dark")
                .as_deref(),
            Some("2-298612-123456-AbCdEfGh")
        );
        assert_eq!(
            extract_smart_token(
                r#"curl -H "Authorization: OAuth 2-111-222-Xyz12345" https://api-v2.soundcloud.com"#
            )
            .as_deref(),
            Some("2-111-222-Xyz12345")
        );
        assert_eq!(
            extract_smart_token(r#"{"oauth_token": "2-999-888-TokEn999"}"#).as_deref(),
            Some("2-999-888-TokEn999")
        );
    }

    #[test]
    fn config_roundtrip_save_and_load_atomic() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("motly_cfg_{}_{}", std::process::id(), seq));
        let path = dir.join("config.json");

        let cfg = AppConfig {
            oauth_token: Some("2-test-token".to_string()),
            client_id: Some("cid123".to_string()),
            volume: 0.42,
            prefer_hq: true,
            audio_cache_limit_mb: 300,
            playback_speed: 1.25,
            eq_enabled: true,
            eq_gains: [4.0, 3.0, 1.0, 0.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0],
            backdrop_style: BackdropStyle::StaticCover,
            accent_mode: AccentMode::Violet,
            close_to_tray: false,
            ..AppConfig::default()
        };
        cfg.save_to(&path).expect("save_to must succeed");

        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.oauth_token.as_deref(), Some("2-test-token"));
        assert_eq!(loaded.client_id.as_deref(), Some("cid123"));
        assert!((loaded.volume - 0.42).abs() < 1e-5);
        assert!((loaded.playback_speed - 1.25).abs() < 1e-5);
        assert!(loaded.eq_enabled);
        assert_eq!(loaded.eq_gains[0], 4.0);
        assert_eq!(loaded.backdrop_style, BackdropStyle::StaticCover);
        assert_eq!(loaded.accent_mode, AccentMode::Violet);
        assert!(!loaded.close_to_tray);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v1_config_deserializes_with_safe_defaults() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_cfg_old_{}_{}", std::process::id(), seq));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(
            &path,
            r#"{"oauth_token":"2-legacy","volume":0.8,"prefer_hq":true,"audio_cache_limit_mb":250}"#,
        )
        .unwrap();

        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.oauth_token.as_deref(), Some("2-legacy"));
        assert_eq!(loaded.playback_speed, 1.0);
        assert_eq!(loaded.close_to_tray, default_close_to_tray());
        assert!(loaded.eq_no_clip);
        assert_eq!(loaded.backdrop_style, BackdropStyle::Kawarp);
        assert_eq!(loaded.language, Language::English);
        assert_eq!(loaded.oauth_api_host, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn legacy_plaintext_is_removed_if_secret_service_migration_fails() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_cfg_keyring_fail_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(
            &path,
            r#"{"oauth_token":"2-secret-service-fail","volume":0.8}"#,
        )
        .unwrap();

        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.oauth_token.as_deref(), Some("2-secret-service-fail"));
        let persisted = fs::read_to_string(&path).unwrap();
        assert!(!persisted.contains("2-secret-service-fail"));
        assert!(persisted.contains("\"oauth_token\": null"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn save_survives_secret_service_outage_and_persists_other_settings() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_cfg_outage_{}_{}",
            std::process::id(),
            seq
        ));
        let path = dir.join("config.json");

        let cfg = AppConfig {
            oauth_token: Some("2-secret-service-fail".to_string()),
            volume: 0.31,
            eq_enabled: true,
            language: Language::Vietnamese,
            close_to_tray: true,
            ..AppConfig::default()
        };
        // The mock Secret Service reports an outage for this token; the config
        // file must still be written (minus credentials) instead of failing.
        let warning = cfg.save_to(&path).expect("save_to must still succeed");
        assert!(warning.is_some(), "outage must surface a warning");

        let persisted = fs::read_to_string(&path).unwrap();
        assert!(persisted.contains("\"oauth_token\": null"));
        assert!((serde_json::from_str::<AppConfig>(&persisted).unwrap().volume - 0.31).abs() < 1e-5);

        let reloaded = AppConfig::load_from(&path);
        assert_eq!(reloaded.oauth_token, None);
        assert_eq!(reloaded.language, Language::Vietnamese);
        assert!(reloaded.close_to_tray);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_eq_presets_roundtrip_and_clamp() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_cfg_eq_{}_{}", std::process::id(), seq));
        let path = dir.join("config.json");

        let cfg = AppConfig {
            eq_gains: [2.0; 10],
            custom_eq_presets: vec![
                CustomEqPreset {
                    name: "My Night".to_string(),
                    gains: [5.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 3.0],
                },
                CustomEqPreset {
                    name: "  ".to_string(),
                    gains: [99.0; 10],
                },
            ],
            ..AppConfig::default()
        };
        cfg.save_to(&path).expect("save_to must succeed");

        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.custom_eq_presets.len(), 1, "blank names dropped");
        let preset = &loaded.custom_eq_presets[0];
        assert_eq!(preset.name, "My Night");
        assert_eq!(preset.gains[0], 5.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_oauth_api_host_accepts_https_origins_and_rejects_unsafe_urls() {
        assert_eq!(
            normalize_oauth_api_host("  https://motlysuana.org/  ").as_deref(),
            Some("https://motlysuana.org")
        );
        assert_eq!(
            normalize_oauth_api_host("HTTPS://Auth.Example.COM:8443/").as_deref(),
            Some("https://auth.example.com:8443")
        );
        assert_eq!(
            normalize_oauth_api_host("https://auth.example.com:443").as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(normalize_oauth_api_host("http://motlysuana.org"), None);
        assert_eq!(normalize_oauth_api_host("https://127.0.0.1:8443"), None);
        assert_eq!(normalize_oauth_api_host("https://localhost"), None);
        assert_eq!(
            normalize_oauth_api_host("https://user:pass@auth.example.com"),
            None
        );
        assert_eq!(
            normalize_oauth_api_host("https://auth.example.com/extra"),
            None
        );
        assert_eq!(
            normalize_oauth_api_host("https://auth.example.com?x=1"),
            None
        );
        assert_eq!(
            normalize_oauth_api_host("https://auth.example.com#frag"),
            None
        );

        // Pinned session hosts without an explicit custom_oauth_api_host are restricted
        // strictly to motlysuana.org so legacy third-party hosts can never remain active.
        assert_eq!(
            sanitize_pinned_oauth_host(Some("https://motlysuana.org"), None).as_deref(),
            Some("https://motlysuana.org")
        );
        assert_eq!(
            sanitize_pinned_oauth_host(Some("https://api.scdinternal.site"), None),
            None
        );
        assert_eq!(
            sanitize_pinned_oauth_host(Some("https://api.scnative.space"), None),
            None
        );
        assert_eq!(
            sanitize_pinned_oauth_host(
                Some("https://auth.example.com"),
                Some("https://auth.example.com/")
            )
            .as_deref(),
            Some("https://auth.example.com")
        );
        assert_eq!(
            sanitize_pinned_oauth_host(
                Some("https://other.example.com"),
                Some("https://auth.example.com")
            ),
            None
        );
    }

    #[test]
    fn config_persists_language_and_oauth_api_host_atomically() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_cfg_i18n_{}_{}", std::process::id(), seq));
        let path = dir.join("config.json");

        let cfg = AppConfig {
            oauth_session_id: Some("sid_motly_1".to_string()),
            oauth_api_host: Some("https://motlysuana.org".to_string()),
            language: Language::Vietnamese,
            ..AppConfig::default()
        };
        cfg.save_to(&path).expect("save_to must succeed");

        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.oauth_session_id.as_deref(), Some("sid_motly_1"));
        assert_eq!(
            loaded.oauth_api_host.as_deref(),
            Some("https://motlysuana.org")
        );
        assert_eq!(loaded.language, Language::Vietnamese);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v16_plaintext_and_corrupted_dpapi_tokens_load_gracefully() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_cfg_dpapi_{}_{}", std::process::id(), seq));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // Legacy v1.6.0 config with plaintext credentials and removed enable_drm_fallback flag
        fs::write(
            &path,
            r#"{"oauth_token":"OAuth 2-v16-plain","oauth_session_id":"sid_v16","enable_drm_fallback":true}"#,
        )
        .unwrap();
        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.oauth_token.as_deref(), Some("2-v16-plain"));
        assert_eq!(loaded.oauth_session_id.as_deref(), Some("sid_v16"));

        // Corrupted or non-decryptable DPAPI token falls back to signed-out rather than failing
        fs::write(
            &path,
            r#"{"oauth_token":"dpapi:v1:!!!","oauth_session_id":"dpapi:v1:bad"}"#,
        )
        .unwrap();
        let recovered = AppConfig::load_from(&path);
        assert_eq!(recovered.oauth_token, None);
        assert_eq!(recovered.oauth_session_id, None);
        // Existing legacy configs default to all features enabled
        assert!(recovered.enable_backdrop_effects);
        assert!(recovered.enable_liquid_glass_shader);
        assert_eq!(recovered.artwork_mode, ArtworkMode::Full);
        assert!(recovered.enable_cjk_fonts);
        assert!(recovered.enable_eq);
        assert!(recovered.enable_speed_pitch);
        assert!(recovered.enable_transitions);
        assert!(recovered.enable_normalization);
        assert!(recovered.enable_discover);
        assert!(recovered.enable_radio);
        assert!(recovered.enable_lyrics);
        assert!(recovered.enable_miniplayer);
        assert!(recovered.enable_playlist_import);
        assert!(recovered.enable_wifi_cast);
        assert!(recovered.enable_discord_rpc);
        assert_eq!(recovered.disabled_feature_count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_performance_toggles_stay_off_across_save_and_reload() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_cfg_perf_{}_{}", std::process::id(), seq));
        let path = dir.join("config.json");

        let mut cfg = AppConfig::default();
        cfg.apply_ultra_lite();
        cfg.artwork_mode = ArtworkMode::Off;
        assert!(cfg.is_ultra_lite());
        assert_eq!(cfg.disabled_feature_count(), PERF_FEATURE_COUNT);
        cfg.save_to(&path).expect("save_to must succeed");

        let reloaded = AppConfig::load_from(&path);
        assert!(!reloaded.enable_backdrop_effects);
        assert!(!reloaded.enable_liquid_glass_shader);
        assert_eq!(reloaded.artwork_mode, ArtworkMode::Off);
        assert!(!reloaded.enable_cjk_fonts);
        assert!(!reloaded.enable_eq);
        assert!(!reloaded.enable_bass_boost);
        assert!(!reloaded.enable_space_reverb);
        assert!(!reloaded.enable_speed_pitch);
        assert!(!reloaded.enable_transitions);
        assert!(!reloaded.enable_normalization);
        assert!(!reloaded.enable_discover);
        assert!(!reloaded.enable_following_feed);
        assert!(!reloaded.enable_radio);
        assert!(!reloaded.enable_lyrics);
        assert!(!reloaded.enable_miniplayer);
        assert!(!reloaded.enable_playlist_import);
        assert!(!reloaded.enable_wifi_cast);
        assert!(!reloaded.enable_discord_rpc);
        assert!(!reloaded.enable_bookmarks);
        assert!(reloaded.is_ultra_lite());

        let id_22 = "1234567890123456789012";
        assert_eq!(normalize_discord_client_id(id_22).as_deref(), Some(id_22));
        let rpc_cfg = AppConfig {
            discord_client_id: Some("1579086432742678710".to_string()),
            ..AppConfig::default()
        };
        rpc_cfg.save_to(&path).expect("save discord id");
        let loaded_rpc = AppConfig::load_from(&path);
        assert_eq!(loaded_rpc.discord_client_id.as_deref(), Some("1579086432742678710"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_bundled_feature_flags_migrate_to_granular_flags() {
        let json = r#"{
            "enable_dsp": false,
            "enable_discover": false,
            "enable_miniplayer_and_import": false,
            "enable_transitions": true
        }"#;
        let cfg = AppConfig::parse_from_str(json).expect("legacy JSON must parse");
        assert!(!cfg.enable_eq);
        assert!(!cfg.enable_bass_boost);
        assert!(!cfg.enable_space_reverb);
        assert!(!cfg.enable_speed_pitch);
        assert!(cfg.enable_transitions, "explicit granular flag overrides legacy enable_dsp");
        assert!(!cfg.enable_normalization);
        assert!(!cfg.enable_discover);
        assert!(!cfg.enable_radio);
        assert!(!cfg.enable_miniplayer);
        assert!(!cfg.enable_playlist_import);
        assert!(cfg.enable_lyrics);
        assert_eq!(cfg.window_size, None);
        assert!(!cfg.window_maximized);
    }

    #[test]
    fn window_geometry_persists_across_config_roundtrip() {
        let cfg = AppConfig {
            window_size: Some([1440.0, 900.0]),
            window_maximized: true,
            ..AppConfig::default()
        };
        let raw = serde_json::to_string(&cfg).expect("serialize config");
        let parsed = AppConfig::parse_from_str(&raw).expect("parse config");
        assert_eq!(parsed.window_size, Some([1440.0, 900.0]));
        assert!(parsed.window_maximized);
    }

    #[test]
    fn granular_audio_toggles_allow_eq_off_with_automix_on() {
        let cfg = AppConfig {
            enable_eq: false,
            enable_transitions: true,
            ..AppConfig::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed = AppConfig::parse_from_str(&json).unwrap();
        assert!(!parsed.enable_eq);
        assert!(parsed.enable_transitions);
        assert_eq!(parsed.disabled_feature_count(), 1);
        assert!(!parsed.is_ultra_lite());
    }

    #[test]
    fn playback_progress_defaults_on_turns_off_in_ultra_lite_and_ignores_legacy_spectrum_key() {
        let mut cfg = AppConfig::default();
        assert!(cfg.enable_playback_progress);
        assert_eq!(cfg.disabled_feature_count(), 0);

        cfg.enable_playback_progress = false;
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed = AppConfig::parse_from_str(&json).unwrap();
        assert!(!parsed.enable_playback_progress);
        assert_eq!(parsed.disabled_feature_count(), 1);

        // Legacy v1.8.3 configs containing `"enable_audio_spectrum"` must still load cleanly.
        let legacy = AppConfig::parse_from_str(
            r#"{"enable_audio_spectrum": true, "enable_playback_progress": true}"#,
        )
        .expect("legacy config with removed enable_audio_spectrum key must deserialize");
        assert!(legacy.enable_playback_progress);
        assert_eq!(legacy.disabled_feature_count(), 0);

        cfg.apply_ultra_lite();
        assert!(!cfg.enable_playback_progress);
        assert!(cfg.is_ultra_lite());

        cfg.restore_all_features();
        assert!(cfg.enable_playback_progress);
        assert!(cfg.enable_bookmarks);
        assert!(cfg.enable_bass_boost);
        assert!(cfg.enable_space_reverb);
        assert_eq!(cfg.disabled_feature_count(), 0);
    }

    #[test]
    fn bass_boost_and_space_reverb_config_roundtrip_sanitizes_and_resets_freeze() {
        let mut cfg = AppConfig::default();
        assert!(!cfg.bass_boost.enabled);
        assert!(!cfg.space_reverb.enabled);
        assert!(cfg.enable_bass_boost);
        assert!(cfg.enable_space_reverb);

        let expected_club = crate::audio::BassBoostPreset::Club.default_config();
        cfg.bass_boost = expected_club;
        cfg.space_reverb = crate::audio::SpaceReverbPreset::VocalPlate.default_config();
        cfg.space_reverb.freeze = true;
        cfg.enable_eq = true;
        cfg.enable_space_reverb = false;

        let json = serde_json::to_string(&cfg).unwrap();
        let parsed = AppConfig::parse_from_str(&json).unwrap();
        assert!(parsed.bass_boost.enabled);
        assert!((parsed.bass_boost.intensity - expected_club.intensity).abs() < 1e-4);
        assert!(parsed.space_reverb.enabled);
        assert!(!parsed.space_reverb.freeze, "freeze must never persist enabled on disk");
        assert!(parsed.enable_eq);
        assert!(parsed.enable_bass_boost);
        assert!(!parsed.enable_space_reverb);

        // Legacy config missing bass_boost / space_reverb deserializes cleanly to Off.
        let legacy = AppConfig::parse_from_str(r#"{"volume": 0.5}"#).unwrap();
        assert!(!legacy.bass_boost.enabled);
        assert!(!legacy.space_reverb.enabled);
        assert!(legacy.enable_bass_boost);
        assert!(legacy.enable_space_reverb);

        // Out-of-range values clamp cleanly when sanitized.
        let dirty_bass = BassBoostConfig {
            enabled: true,
            intensity: 9.0,
            freq_hz: 10.0,
            punch: -5.0,
            warmth: f32::NAN,
            mono_bass: f32::INFINITY,
        }
        .sanitized();
        assert!((dirty_bass.intensity - 1.0).abs() < 1e-6);
        assert!((dirty_bass.freq_hz - 50.0).abs() < 1e-6);
        assert!(dirty_bass.punch.abs() < 1e-6);
        assert!(dirty_bass.warmth.abs() < 1e-6);
        assert!(dirty_bass.mono_bass.abs() < 1e-6);
    }

    #[test]
    fn bookmarks_toggle_defaults_on_turns_off_in_ultra_lite_and_persists() {
        let mut cfg = AppConfig::default();
        assert!(cfg.enable_bookmarks);
        assert_eq!(cfg.disabled_feature_count(), 0);

        cfg.enable_bookmarks = false;
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed = AppConfig::parse_from_str(&json).unwrap();
        assert!(!parsed.enable_bookmarks);
        assert_eq!(parsed.disabled_feature_count(), 1);

        cfg.apply_ultra_lite();
        assert!(!cfg.enable_bookmarks);
        assert!(cfg.is_ultra_lite());

        cfg.restore_all_features();
        assert!(cfg.enable_bookmarks);
        assert_eq!(cfg.disabled_feature_count(), 0);
    }

    #[test]
    fn track_layout_defaults_to_wave_and_round_trips_list_and_grid() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.track_layout, TrackLayout::Wave);
        for layout in [TrackLayout::List, TrackLayout::Grid] {
            cfg.track_layout = layout;
            let json = serde_json::to_string(&cfg).unwrap();
            let parsed = AppConfig::parse_from_str(&json).unwrap();
            assert_eq!(parsed.track_layout, layout);
        }
    }

    #[test]
    fn extract_smart_token_handles_jwt_and_legacy_tokens_in_cookies_and_curl() {
        let mk_test_token = |tag: &str| {
            format!(
                "{}.{}.{tag}_sig_0123456789",
                ["eyJ", "0ZXN0aGVhZGVy"].concat(),
                ["eyJ", "0ZXN0cGF5bG9hZA"].concat()
            )
        };
        let jwt = mk_test_token("primary");
        let decoy = mk_test_token("decoy");
        assert_eq!(extract_smart_token(&jwt).as_deref(), Some(jwt.as_str()));
        assert_eq!(
            extract_smart_token(&format!("OAuth {jwt}")).as_deref(),
            Some(jwt.as_str())
        );
        let cookie = format!("other_jwt={decoy}; oauth_token={jwt}; theme=dark");
        assert_eq!(extract_smart_token(&cookie).as_deref(), Some(jwt.as_str()));
        let curl = format!("curl 'https://api-v2.soundcloud.com/me' -H 'authorization: OAuth {jwt}'");
        assert_eq!(extract_smart_token(&curl).as_deref(), Some(jwt.as_str()));

        let legacy = "2-299999-536756905-AbCdEf123456";
        assert_eq!(
            extract_smart_token(&format!("Cookie: a=1; oauth_token={legacy}; b=2")).as_deref(),
            Some(legacy)
        );
    }

    #[test]
    fn transition_settings_default_to_automix_and_clamp_on_load() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_cfg_transition_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        fs::write(&path, r#"{"prefer_hq":true}"#).unwrap();
        let defaults = AppConfig::load_from(&path);
        assert_eq!(defaults.transition_mode, TransitionMode::AutoMix);
        assert!((defaults.transition_secs - 5.0).abs() < 1e-4);

        fs::write(
            &path,
            r#"{"transition_mode":"crossfade","transition_secs":99.0}"#,
        )
        .unwrap();
        let clamped = AppConfig::load_from(&path);
        assert_eq!(clamped.transition_mode, TransitionMode::Crossfade);
        assert!((clamped.transition_secs - 12.0).abs() < 1e-4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    #[test]
    fn plaintext_migration_never_leaves_plaintext_in_config_or_backup() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_cfg_mig_bak_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let bak_path = path.with_extension("json.bak");
        fs::write(&bak_path, r#"{"oauth_token":"2-stale-plain-bak"}"#).unwrap();
        fs::write(
            &path,
            r#"{"oauth_token":"2-mig-plain-secret","oauth_session_id":"sid_mig_plain"}"#,
        )
        .unwrap();

        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.oauth_token.as_deref(), Some("2-mig-plain-secret"));
        assert_eq!(loaded.oauth_session_id.as_deref(), Some("sid_mig_plain"));

        let persisted = fs::read_to_string(&path).unwrap();
        assert!(!persisted.contains("2-mig-plain-secret"));
        assert!(!persisted.contains("sid_mig_plain"));
        assert!(!bak_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_limit_clamps_to_50mb_through_5gb_and_migrates_legacy_1000() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_cfg_cache_lim_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        fs::write(&path, r#"{"audio_cache_limit_mb":1000}"#).unwrap();
        assert_eq!(AppConfig::load_from(&path).audio_cache_limit_mb, 1024);

        fs::write(&path, r#"{"audio_cache_limit_mb":10}"#).unwrap();
        assert_eq!(AppConfig::load_from(&path).audio_cache_limit_mb, MIN_CACHE_LIMIT_MB);

        fs::write(&path, r#"{"audio_cache_limit_mb":99999}"#).unwrap();
        assert_eq!(AppConfig::load_from(&path).audio_cache_limit_mb, MAX_CACHE_LIMIT_MB);

        fs::write(&path, r#"{"audio_cache_limit_mb":5120}"#).unwrap();
        assert_eq!(AppConfig::load_from(&path).audio_cache_limit_mb, 5120);

        fs::write(&path, r#"{"audio_cache_limit_mb":0}"#).unwrap();
        assert_eq!(AppConfig::load_from(&path).audio_cache_limit_mb, DEFAULT_CACHE_LIMIT_MB);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn bad_config_backup_and_private_copy_enforce_0600_mode() {
        use std::os::unix::fs::PermissionsExt;

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_priv_copy_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        fs::write(&cfg_path, "{broken json").unwrap();
        fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o644)).unwrap();

        let _ = AppConfig::load_from(&cfg_path);
        let bad_path = cfg_path.with_extension("json.bad");
        assert!(bad_path.exists());
        assert_eq!(
            fs::metadata(&bad_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let copy_dst = dir.join("copied.json");
        fs::write(&copy_dst, "old").unwrap();
        fs::set_permissions(&copy_dst, fs::Permissions::from_mode(0o644)).unwrap();
        copy_private_file_opts(&cfg_path, &copy_dst, true).unwrap();
        assert_eq!(
            fs::metadata(&copy_dst).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_discover_token_persists_separately_and_never_plaintext_on_disk() {
        let _secret_guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_web_boost_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let synthetic_tok = ["2-295100-", "111222333-", "WebBoostSecretTok99"].concat();

        let cfg = AppConfig {
            oauth_session_id: Some("sess-primary-123".to_string()),
            web_discover_token: Some(synthetic_tok.clone()),
            ..Default::default()
        };
        let _ = cfg.save_to(&cfg_path).unwrap();

        let on_disk = fs::read_to_string(&cfg_path).unwrap();
        assert!(
            !on_disk.contains(&synthetic_tok),
            "web_discover_token must never appear in plaintext inside config.json"
        );
        assert!(
            !on_disk.contains("sess-primary-123"),
            "oauth_session_id must never appear in plaintext inside config.json"
        );

        let loaded = AppConfig::load_from(&cfg_path);
        assert_eq!(loaded.oauth_token, None);
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            assert_eq!(
                loaded.oauth_session_id.as_deref(),
                Some("sess-primary-123")
            );
            assert_eq!(
                loaded.web_discover_token.as_deref(),
                Some(synthetic_tok.as_str())
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyrics_offsets_clamps_clears_zero_and_caps_lru() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.lyrics_offset_for(42), 0.0);

        cfg.set_lyrics_offset(42, 1.75);
        assert!((cfg.lyrics_offset_for(42) - 1.75).abs() < 1e-4);

        cfg.set_lyrics_offset(42, 0.0);
        assert_eq!(cfg.lyrics_offset_for(42), 0.0);
        assert!(cfg.lyrics_offsets.is_empty());

        for id in 1..=140u64 {
            cfg.set_lyrics_offset(id, 0.5);
        }
        assert_eq!(cfg.lyrics_offsets.len(), 128);
        assert_eq!(cfg.lyrics_offset_for(1), 0.0);
        assert!((cfg.lyrics_offset_for(140) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn secrets_cache_preserves_tokens_across_trivial_saves_updates_logout_and_relogin() {
        let _guard = SECRET_CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_secrets_dirty_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let tok_v1 = ["2-295100-", "111222333-", "TokV1Synthetic"].concat();
        let tok_v2 = ["2-295100-", "111222333-", "TokV2Refreshed"].concat();

        // 1. Initial login + save
        let mut cfg = AppConfig {
            oauth_token: Some(tok_v1.clone()),
            oauth_session_id: Some("sess-initial-1".to_string()),
            web_discover_token: Some(tok_v1.clone()),
            ..Default::default()
        };
        assert!(cfg.save_to(&cfg_path).unwrap().is_none());

        // 2. Trivial UI setting change reuses cached protected envelopes without dropping login
        cfg.volume = 0.42;
        assert!(cfg.save_to(&cfg_path).unwrap().is_none());
        let after_trivial = AppConfig::load_from(&cfg_path);
        assert!((after_trivial.volume - 0.42).abs() < 1e-4);
        assert_eq!(after_trivial.oauth_token.as_deref(), Some(tok_v1.as_str()));
        assert_eq!(
            after_trivial.oauth_session_id.as_deref(),
            Some("sess-initial-1")
        );
        assert_eq!(
            after_trivial.web_discover_token.as_deref(),
            Some(tok_v1.as_str())
        );

        // 3. Token refresh / update MUST invalidate digest match and persist the new values
        let mut refreshed = after_trivial;
        refreshed.oauth_token = Some(tok_v2.clone());
        refreshed.oauth_session_id = Some("sess-refreshed-2".to_string());
        refreshed.web_discover_token = Some(tok_v2.clone());
        assert!(refreshed.save_to(&cfg_path).unwrap().is_none());
        let after_refresh = AppConfig::load_from(&cfg_path);
        assert_eq!(after_refresh.oauth_token.as_deref(), Some(tok_v2.as_str()));
        assert_eq!(
            after_refresh.oauth_session_id.as_deref(),
            Some("sess-refreshed-2")
        );
        assert_eq!(
            after_refresh.web_discover_token.as_deref(),
            Some(tok_v2.as_str())
        );

        // 4. Explicit logout clears disk & cache, and re-login with the same token persists cleanly
        let mut logged_out = after_refresh;
        logged_out.oauth_token = None;
        logged_out.oauth_session_id = None;
        logged_out.web_discover_token = None;
        logged_out.invalidate_secrets_cache();
        assert!(logged_out.save_to(&cfg_path).unwrap().is_none());
        let after_logout = AppConfig::load_from(&cfg_path);
        assert_eq!(after_logout.oauth_token, None);
        assert_eq!(after_logout.oauth_session_id, None);
        assert_eq!(after_logout.web_discover_token, None);

        let mut relogin = after_logout;
        relogin.oauth_token = Some(tok_v2.clone());
        assert!(relogin.save_to(&cfg_path).unwrap().is_none());
        let after_relogin = AppConfig::load_from(&cfg_path);
        assert_eq!(after_relogin.oauth_token.as_deref(), Some(tok_v2.as_str()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_to_string_bounded_enforces_size_limit() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_bounded_read_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.json");
        fs::write(&file, "0123456789").unwrap();

        assert_eq!(read_file_to_string_bounded(&file, 10).unwrap(), "0123456789");
        let err = read_file_to_string_bounded(&file, 9).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_existing_config_is_backed_up_and_never_overwritten_with_defaults() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_oversized_cfg_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let bad_path = cfg_path.with_extension("json.bad");

        let oversized_len = (MAX_SMALL_JSON_BYTES as usize) + 128;
        let mut oversized_bytes = vec![b' '; oversized_len];
        oversized_bytes[0] = b'{';
        oversized_bytes[oversized_len - 1] = b'}';
        fs::write(&cfg_path, &oversized_bytes).unwrap();

        let mut loaded = AppConfig::load_from(&cfg_path);
        assert!(
            bad_path.exists(),
            "oversized config.json must be backed up to config.json.bad"
        );
        assert_eq!(fs::metadata(&bad_path).unwrap().len(), oversized_len as u64);

        // Routine UI save (e.g. dismissing changelog or changing volume) MUST refuse to
        // overwrite the oversized config.json with defaults.
        loaded.volume = 0.25;
        assert!(loaded.save_to(&cfg_path).is_err());
        assert_eq!(fs::metadata(&cfg_path).unwrap().len(), oversized_len as u64);

        // Even a fresh AppConfig::default() must not clobber an existing oversized config.json.
        assert!(AppConfig::default().save_to(&cfg_path).is_err());
        assert_eq!(fs::metadata(&cfg_path).unwrap().len(), oversized_len as u64);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_mode_roundtrip_and_unreadable_secret_flag_preserve_settings() {
        use crate::paths::StorageMode;

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_portable_cfg_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");

        // 1. Portable save + reload roundtrip preserves token & settings cleanly.
        let cfg = AppConfig {
            volume: 0.42,
            language: Language::Vietnamese,
            oauth_token: Some("2-portable-roundtrip-token".to_string()),
            ..AppConfig::default()
        };
        let warn = cfg
            .save_to_with_mode(&cfg_path, StorageMode::Portable)
            .expect("portable save");
        assert!(warn.is_none());

        let reloaded = AppConfig::load_from_with_mode(&cfg_path, StorageMode::Portable);
        assert!(!reloaded.unreadable_secrets);
        assert_eq!(
            reloaded.oauth_token.as_deref(),
            Some("2-portable-roundtrip-token")
        );
        assert!((reloaded.volume - 0.42).abs() < 1e-4);
        assert_eq!(reloaded.language, Language::Vietnamese);

        // 2. Foreign/corrupt protected envelope (e.g. DPAPI token moved to another Windows PC)
        //    sets `unreadable_secrets = true`, preserves the original envelope across unrelated
        //    saves (e.g. volume / window geometry on exit), and removes it only on explicit logout.
        fs::write(
            &cfg_path,
            r#"{"volume":0.33,"language":"german","oauth_token":"dpapi:v1:!!!not-valid-on-this-pc!!!"}"#,
        )
        .unwrap();
        let mut foreign = AppConfig::load_from_with_mode(&cfg_path, StorageMode::Portable);
        assert!(foreign.unreadable_secrets);
        assert!(foreign.oauth_token.is_none());
        assert!((foreign.volume - 0.33).abs() < 1e-4);
        assert_eq!(foreign.language, Language::German);

        foreign.volume = 0.77;
        foreign
            .save_to_with_mode(&cfg_path, StorageMode::Portable)
            .expect("save unrelated settings");
        let after_save = fs::read_to_string(&cfg_path).unwrap();
        assert!(
            after_save.contains("dpapi:v1:!!!not-valid-on-this-pc!!!"),
            "unrelated save must preserve unreadable protected envelope"
        );
        assert!(after_save.contains("0.77"));

        // Replacing credentials via a fresh browser OAuth login (`invalidate_secrets_cache` +
        // setting `oauth_session_id`) drops the old unreadable `oauth_token` envelope instead of
        // resurrecting it alongside the new session.
        foreign.invalidate_secrets_cache();
        foreign.oauth_token = None;
        foreign.oauth_session_id = Some("new-browser-session-id".to_string());
        foreign
            .save_to_with_mode(&cfg_path, StorageMode::Portable)
            .expect("save after browser login");
        let after_browser_login = fs::read_to_string(&cfg_path).unwrap();
        assert!(!after_browser_login.contains("dpapi:v1:!!!not-valid-on-this-pc!!!"));
        assert!(after_browser_login.contains("oauth_session_id"));

        // Unreadable `secret-service:v1:` envelope is also detected by reset check.
        fs::write(
            &cfg_path,
            r#"{"volume":0.5,"oauth_token":"secret-service:v1:oauth_token"}"#,
        )
        .unwrap();
        let locked_ss = AppConfig::load_from_with_mode(&cfg_path, StorageMode::Portable);
        assert!(locked_ss.unreadable_secrets);
        assert!(locked_ss.any_persisted_secret_uses_secret_service());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_json_locks_read_only_and_preserves_existing_bad_backup() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_corrupt_ro_{}_{}", std::process::id(), seq));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let bad_path = cfg_path.with_extension("json.bad");

        fs::write(&cfg_path, "{broken json v1").unwrap();
        let mut loaded = AppConfig::load_from(&cfg_path);
        assert!(loaded.is_read_only_for(&cfg_path));
        assert!(!loaded.is_read_only_for(&dir.join("other.json")));
        assert_eq!(fs::read_to_string(&bad_path).unwrap(), "{broken json v1");

        // Later autosave MUST refuse to overwrite the corrupt original with defaults.
        loaded.volume = 0.22;
        assert!(loaded.save_to(&cfg_path).is_err());
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "{broken json v1");

        // A second failed load MUST NOT clobber the first preserved `.json.bad` backup.
        fs::write(&cfg_path, "{broken json v2").unwrap();
        let mut loaded2 = AppConfig::load_from(&cfg_path);
        assert!(loaded2.is_read_only_for(&cfg_path));
        assert_eq!(fs::read_to_string(&bad_path).unwrap(), "{broken json v1");
        loaded2.volume = 0.33;
        assert!(loaded2.save_to(&cfg_path).is_err());
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "{broken json v2");

        #[cfg(unix)]
        {
            // A dangling symlink at `config.json.bad` MUST NOT be followed by `create_new(true)`.
            let symlink_dir = std::env::temp_dir().join(format!(
                "motly_corrupt_symlink_{}_{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&symlink_dir).unwrap();
            let sym_cfg = symlink_dir.join("config.json");
            let sym_bad = sym_cfg.with_extension("json.bad");
            let dangling_target = symlink_dir.join("outside_target.txt");
            fs::write(&sym_cfg, "{broken symlink test").unwrap();
            std::os::unix::fs::symlink(&dangling_target, &sym_bad).unwrap();

            let loaded_sym = AppConfig::load_from(&sym_cfg);
            assert!(loaded_sym.is_read_only_for(&sym_cfg));
            assert!(
                !dangling_target.exists(),
                "atomic create_new(true) must never follow a dangling .json.bad symlink"
            );
            let _ = fs::remove_dir_all(&symlink_dir);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejected_backup_skips_files_exceeding_4mib_cap_and_locks_read_only() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "motly_huge_cfg_cap_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let bad_path = cfg_path.with_extension("json.bad");

        let huge_bytes = vec![b'x'; (MAX_REJECTED_BACKUP_BYTES as usize) + 1024];
        fs::write(&cfg_path, &huge_bytes).unwrap();

        let mut loaded = AppConfig::load_from(&cfg_path);
        assert!(loaded.is_read_only_for(&cfg_path));
        assert!(
            !bad_path.exists(),
            "files larger than the 4 MiB safety cap must skip synchronous .json.bad copy"
        );
        loaded.volume = 0.1;
        assert!(loaded.save_to(&cfg_path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_io_error_locks_config_read_only() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motly_io_err_ro_{}_{}", std::process::id(), seq));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let bad_path = cfg_path.with_extension("json.bad");

        // Creating a directory at `cfg_path` deterministically yields a non-NotFound,
        // non-InvalidData I/O error across Linux, macOS, and Windows (even as root).
        fs::create_dir_all(&cfg_path).unwrap();
        let mut loaded = AppConfig::load_from(&cfg_path);
        assert!(!bad_path.exists());

        // Simulate the transient lock/unavailability clearing: a real config file is
        // present again, and the rejected session MUST NOT overwrite it with defaults.
        fs::remove_dir(&cfg_path).unwrap();
        fs::write(&cfg_path, r#"{"volume":0.88}"#).unwrap();

        loaded.volume = 0.15;
        assert!(loaded.save_to(&cfg_path).is_err());
        assert!(
            fs::read_to_string(&cfg_path).unwrap().contains("0.88"),
            "rejected session after I/O error must preserve the real config.json"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn protect_optional_secret_preserves_existing_envelope_on_keyring_failure_without_leaking_plaintext(
    ) {
        let dir_a = std::env::temp_dir().join("motly_secret_preserve_a");
        let dir_b = std::env::temp_dir().join("motly_secret_preserve_b");
        let tok_v1 = ["2-295100-", "111222333-", "TokV1Synthetic"].concat();
        let tok_v2 = ["2-295100-", "111222333-", "TokV2Refreshed"].concat();

        // 1. Seed cache with an existing protected envelope for `dir_a`.
        let cache = Mutex::new(PersistedSecretsCache::default());
        let mut val = Some(tok_v1);
        let mut wrote = false;
        let warn = protect_optional_secret_with(
            StorageMode::Installed,
            "oauth_token",
            &mut val,
            Some(dir_a.as_path()),
            &cache,
            &mut wrote,
            |_, _, _, _| Ok("secret-service:v1:oauth_token".to_string()),
        )
        .unwrap();
        assert!(warn.is_none());
        assert_eq!(val.as_deref(), Some("secret-service:v1:oauth_token"));

        // 2. Mid-session keyring lock while saving a refreshed token: MUST return a warning,
        //    re-emit the existing encrypted envelope (never wiping it AND never leaking `tok_v2`
        //    in plaintext), and remain intact across repeated failed saves.
        for _ in 0..2 {
            let mut refreshed = Some(tok_v2.clone());
            let mut wrote_fail = false;
            let warn = protect_optional_secret_with(
                StorageMode::Installed,
                "oauth_token",
                &mut refreshed,
                Some(dir_a.as_path()),
                &cache,
                &mut wrote_fail,
                |_, _, _, _| Err("Secret Service collection is locked".to_string()),
            )
            .unwrap();
            assert!(warn.as_deref().is_some_and(|w| w.contains("oauth_token")));
            assert_eq!(refreshed.as_deref(), Some("secret-service:v1:oauth_token"));
            assert_ne!(refreshed.as_deref(), Some(tok_v2.as_str()));
        }

        // 3. Different config directory with keyring failure MUST NOT reuse `dir_a`'s envelope
        //    and MUST clear to `None` instead of leaking plaintext.
        let mut other_dir_val = Some(tok_v2.clone());
        let mut wrote_other = false;
        let warn = protect_optional_secret_with(
            StorageMode::Installed,
            "oauth_token",
            &mut other_dir_val,
            Some(dir_b.as_path()),
            &cache,
            &mut wrote_other,
            |_, _, _, _| Err("Keyring unavailable".to_string()),
        )
        .unwrap();
        assert!(warn.is_some());
        assert_eq!(other_dir_val, None);

        // 4. Fresh cache with NO prior envelope MUST clear to `None` (never plaintext).
        let fresh_cache = Mutex::new(PersistedSecretsCache::default());
        let mut brand_new = Some(tok_v2.clone());
        let mut wrote_new = false;
        let warn = protect_optional_secret_with(
            StorageMode::Installed,
            "oauth_token",
            &mut brand_new,
            Some(dir_a.as_path()),
            &fresh_cache,
            &mut wrote_new,
            |_, _, _, _| Err("Keyring locked".to_string()),
        )
        .unwrap();
        assert!(warn.is_some());
        assert_eq!(brand_new, None);

        // 5. Existing unreadable preserved envelope (e.g., DPAPI from another machine) is also
        //    kept instead of wiped or replaced with plaintext if keyring write fails.
        {
            let mut g = fresh_cache.lock().unwrap_or_else(|e| e.into_inner());
            g.reset_for_dir(Some(dir_a.as_path()));
            g.preserved_oauth_token = Some("dpapi:v1:existing-envelope".to_string());
        }
        let mut with_preserved = Some(tok_v2);
        let mut wrote_pres = false;
        let warn = protect_optional_secret_with(
            StorageMode::Portable,
            "oauth_token",
            &mut with_preserved,
            Some(dir_a.as_path()),
            &fresh_cache,
            &mut wrote_pres,
            |_, _, _, _| Err("DPAPI unavailable".to_string()),
        )
        .unwrap();
        assert!(warn.is_some());
        assert_eq!(
            with_preserved.as_deref(),
            Some("dpapi:v1:existing-envelope")
        );
    }
}
