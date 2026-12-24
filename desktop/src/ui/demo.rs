// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Offline demo state injector compiled ONLY with `--features demo-capture` so we can
//! capture crisp OpenGL framebuffer screenshots of MotlySCL across every view, theme,
//! and visual showcase state (including Now Playing and Wrapped).

use egui::{Color32, ColorImage};
use image::imageops::FilterType;
use std::path::Path;

use crate::api::lyrics::{LyricLine, SyncPrecision, TrackLyrics};
use crate::artwork::{extract_accent_color, extract_artwork_palette, ArtworkCache};
use crate::audio::SleepTimerStatus;
use crate::config::{AccentMode, BackdropStyle, ThemePreset, TransitionMode};
use crate::i18n::Language;
use crate::models::{NavTab, Playlist, SettingsTab, StreamQuality, Track, User};

fn synth_cover(size: usize, c1: [f32; 3], c2: [f32; 3], c3: [f32; 3], seed: f32) -> ColorImage {
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let u = x as f32 / (size - 1) as f32;
            let v = y as f32 / (size - 1) as f32;
            let g1 =
                (1.0 - (((u - 0.25).powi(2) + (v - 0.25).powi(2)).sqrt() / 0.95).min(1.0)).powi(2);
            let g2 =
                (1.0 - (((u - 0.78).powi(2) + (v - 0.76).powi(2)).sqrt() / 0.92).min(1.0)).powi(2);
            let wave = (((u * 4.2 + v * 3.1 + seed).sin() * 0.5 + 0.5) * 0.28).clamp(0.0, 1.0);
            let dist = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt();
            let ring = (1.0 - ((dist - 0.28).abs() / 0.045).min(1.0)).powi(2) * 0.30;
            let r = (c1[0] * (1.0 - u * 0.45) + c2[0] * g1 + c3[0] * (g2 + wave) + 255.0 * ring)
                .clamp(0.0, 255.0) as u8;
            let g = (c1[1] * (1.0 - v * 0.40) + c2[1] * g1 + c3[1] * (g2 + wave) + 230.0 * ring)
                .clamp(0.0, 255.0) as u8;
            let b = (c1[2] * (1.0 - u * 0.35) + c2[2] * g1 + c3[2] * (g2 + wave) + 210.0 * ring)
                .clamp(0.0, 255.0) as u8;
            pixels.push(Color32::from_rgb(r, g, b));
        }
    }
    ColorImage::new([size, size], pixels)
}

fn load_disk_cover(dir: Option<&Path>, file: &str, px: u32) -> Option<ColorImage> {
    let path = dir?.join(file);
    let img = image::open(path).ok()?;
    let resized = img.resize_to_fill(px, px, FilterType::Lanczos3).to_rgba8();
    let size = [resized.width() as usize, resized.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, resized.as_raw()))
}

pub struct DemoSnapFields {
    pub position_secs: f64,
    pub duration_secs: f64,
    pub automix_badge: Option<(Option<u16>, bool)>,
    pub ab_loop: Option<(f64, Option<f64>)>,
    pub sleep_timer: Option<SleepTimerStatus>,
}

pub fn demo_snap_fields() -> Option<DemoSnapFields> {
    let view = std::env::var("MOTLY_DEMO_VIEW").ok()?;
    let (pos, dur) = match view.as_str() {
        "lyrics" | "hero" => (79.5, 217.0),
        "import" => (112.0, 235.0),
        "quickaudio" => (108.0, 251.0),
        "equalizer" => (246.0, 578.0),
        _ => (108.0, 217.0),
    };
    Some(DemoSnapFields {
        position_secs: pos,
        duration_secs: dur,
        automix_badge: Some((Some(126), true)),
        ab_loop: (view == "quickaudio" || view == "nowplaying").then_some((64.0, Some(128.0))),
        sleep_timer: (view == "quickaudio").then_some(SleepTimerStatus::RemainingSecs(900)),
    })
}

pub struct DemoBundle {
    pub user: User,
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub discover_tracks: Vec<Track>,
    pub discover_playlists: Vec<Playlist>,
    pub queue_index: usize,
    pub active_tab: NavTab,
    pub settings_tab: SettingsTab,
    pub now_playing_open: bool,
    pub show_lyrics: bool,
    pub lyrics: Option<TrackLyrics>,
    pub import_open: bool,
    pub import_name: String,
    pub import_input: String,
    pub quick_audio_open: bool,
    pub queue_drawer_open: bool,
    pub queue_drawer_recent_tab: bool,
    pub queue_page_recent_tab: bool,
    pub shortcuts_open: bool,
    pub profile: Option<crate::models::UserProfile>,
    pub profile_popular: Vec<Track>,
    pub profile_playlists: Vec<Playlist>,
    pub quality: StreamQuality,
    pub eq_enabled: bool,
    pub eq_gains: [f32; 10],
    pub transition_mode: TransitionMode,
    pub normalize_volume: bool,
    pub theme_preset: ThemePreset,
    pub backdrop_style: BackdropStyle,
    pub accent_mode: AccentMode,
    pub language: Language,
    pub output_devices: Vec<String>,
    pub cache_bytes: u64,
    pub cache_tracks: usize,
}

pub fn build_demo(ctx: &egui::Context, artwork: &mut ArtworkCache) -> Option<DemoBundle> {
    let view = std::env::var("MOTLY_DEMO_VIEW").ok()?;
    let covers_dir = std::env::var_os("MOTLY_DEMO_COVERS_DIR");
    let dir_path = covers_dir.as_deref().map(Path::new);

    type DemoArtSpec = (
        &'static str,
        &'static str,
        [f32; 3],
        [f32; 3],
        [f32; 3],
        Color32,
    );
    let artworks: &[DemoArtSpec] = &[
        (
            "https://demo.local/illenium-t500x500.jpg",
            "t1.jpg",
            [28.0, 16.0, 42.0],
            [255.0, 92.0, 24.0],
            [116.0, 56.0, 224.0],
            Color32::from_rgb(255, 96, 36),
        ),
        (
            "https://demo.local/odesza-t500x500.jpg",
            "t2.jpg",
            [14.0, 28.0, 46.0],
            [42.0, 194.0, 244.0],
            [92.0, 82.0, 232.0],
            Color32::from_rgb(56, 189, 248),
        ),
        (
            "https://demo.local/fredagain-t500x500.jpg",
            "t3.jpg",
            [38.0, 14.0, 24.0],
            [244.0, 63.0, 94.0],
            [251.0, 146.0, 60.0],
            Color32::from_rgb(244, 63, 94),
        ),
        (
            "https://demo.local/tame-t500x500.jpg",
            "t4.jpg",
            [12.0, 34.0, 28.0],
            [16.0, 185.0, 129.0],
            [56.0, 189.0, 248.0],
            Color32::from_rgb(52, 211, 153),
        ),
        (
            "https://demo.local/flume-t500x500.jpg",
            "t5.jpg",
            [28.0, 18.0, 48.0],
            [168.0, 85.0, 247.0],
            [236.0, 72.0, 153.0],
            Color32::from_rgb(168, 85, 247),
        ),
        (
            "https://demo.local/rufus-t500x500.jpg",
            "t6.jpg",
            [42.0, 26.0, 14.0],
            [245.0, 158.0, 11.0],
            [239.0, 68.0, 68.0],
            Color32::from_rgb(245, 158, 11),
        ),
        (
            "https://demo.local/porter-t500x500.jpg",
            "t7.jpg",
            [16.0, 20.0, 38.0],
            [99.0, 102.0, 241.0],
            [14.0, 165.0, 233.0],
            Color32::from_rgb(99, 102, 241),
        ),
        (
            "https://demo.local/wren-t500x500.jpg",
            "t8.jpg",
            [26.0, 14.0, 34.0],
            [244.0, 114.0, 182.0],
            [99.0, 102.0, 241.0],
            Color32::from_rgb(244, 114, 182),
        ),
        (
            "https://demo.local/odesza-avatar-t500x500.jpg",
            "odesza_avatar.jpg",
            [18.0, 26.0, 44.0],
            [245.0, 158.0, 11.0],
            [56.0, 189.0, 248.0],
            Color32::from_rgb(245, 158, 11),
        ),
        (
            "https://demo.local/pl1-t500x500.jpg",
            "pl1.jpg",
            [14.0, 28.0, 46.0],
            [42.0, 194.0, 244.0],
            [92.0, 82.0, 232.0],
            Color32::from_rgb(56, 189, 248),
        ),
        (
            "https://demo.local/pl2-t500x500.jpg",
            "pl2.jpg",
            [30.0, 18.0, 44.0],
            [168.0, 85.0, 247.0],
            [244.0, 114.0, 182.0],
            Color32::from_rgb(168, 85, 247),
        ),
        (
            "https://demo.local/pl3-t500x500.jpg",
            "pl3.jpg",
            [20.0, 24.0, 42.0],
            [99.0, 102.0, 241.0],
            [245.0, 158.0, 11.0],
            Color32::from_rgb(99, 102, 241),
        ),
        (
            "https://demo.local/disc-pl1-t500x500.jpg",
            "disc_pl1.jpg",
            [38.0, 14.0, 24.0],
            [244.0, 63.0, 94.0],
            [251.0, 146.0, 60.0],
            Color32::from_rgb(244, 63, 94),
        ),
        (
            "https://demo.local/disc-pl2-t500x500.jpg",
            "disc_pl2.jpg",
            [14.0, 32.0, 36.0],
            [34.0, 211.0, 238.0],
            [59.0, 130.0, 246.0],
            Color32::from_rgb(34, 211, 238),
        ),
        (
            "https://demo.local/disc-pl3-t500x500.jpg",
            "disc_pl3.jpg",
            [40.0, 24.0, 14.0],
            [251.0, 146.0, 60.0],
            [239.0, 68.0, 68.0],
            Color32::from_rgb(251, 146, 60),
        ),
        (
            "https://demo.local/disc-pl4-t500x500.jpg",
            "disc_pl4.jpg",
            [28.0, 16.0, 44.0],
            [236.0, 72.0, 153.0],
            [168.0, 85.0, 247.0],
            Color32::from_rgb(236, 72, 153),
        ),
    ];

    let active_art_idx = match view.as_str() {
        "discover" | "profile" => 1usize,
        "import" => 4usize,
        "quickaudio" => 2usize,
        "equalizer" => 5usize,
        _ => 0usize,
    };

    for (idx, &(url, file, c1, c2, c3, fallback_accent)) in artworks.iter().enumerate() {
        let thumb = load_disk_cover(dir_path, file, 96)
            .unwrap_or_else(|| synth_cover(96, c1, c2, c3, idx as f32 * 1.1));
        let hero = if idx == active_art_idx {
            Some(
                load_disk_cover(dir_path, file, 360)
                    .unwrap_or_else(|| synth_cover(360, c1, c2, c3, idx as f32 * 1.1)),
            )
        } else {
            None
        };
        let pal = extract_artwork_palette(&thumb);
        let accent = extract_accent_color(&thumb).unwrap_or(fallback_accent);
        artwork.insert_demo_cover(ctx, url, thumb, hero, pal, accent);
    }

    let make = |id: u64,
                title: &str,
                artist: &str,
                artist_id: u64,
                dur_ms: u64,
                art_idx: usize,
                go: bool,
                liked: bool| {
        Track {
            id,
            urn: format!("soundcloud:tracks:{id}"),
            title: title.to_string(),
            artist: artist.to_string(),
            uploader_name: None,
            artist_id: Some(artist_id),
            artist_urn: Some(format!("soundcloud:users:{artist_id}")),
            artist_avatar_url: Some(artworks[art_idx].0.to_string()),
            duration_ms: dur_ms,
            artwork_url: Some(artworks[art_idx].0.to_string()),
            permalink_url: Some(format!("https://soundcloud.com/motlyscl/track-{id}")),
            track_authorization: None,
            created_at: Some("2024-06-15T12:00:00Z".to_string()),
            genre: Some("Electronic".to_string()),
            waveform_url: None,
            playback_count: 42_500 + (id % 90_000),
            likes_count: 1_150 + (id % 4_500),
            reposts_count: 88 + (id % 320),
            comment_count: 14 + (id % 95),
            is_go_plus: go,
            liked,
        }
    };

    // Real SoundCloud tracks, verified artists & exact durations
    let tracks = vec![
        make(
            620_131_050,
            "Good Things Fall Apart (With Jon Bellion)",
            "ILLENIUM",
            27_111_815,
            216_714,
            0,
            true,
            true,
        ),
        make(
            1_208_411_017,
            "The Last Goodbye (feat. Bettye LaVette)",
            "ODESZA",
            18_604_897,
            359_006,
            1,
            true,
            true,
        ),
        make(
            1_343_788_699,
            "Delilah (pull me out of this)",
            "Fred again..",
            637_643_742,
            251_000,
            2,
            true,
            true,
        ),
        make(
            256_241_332,
            "The Less I Know The Better",
            "Tame Impala",
            5_807_211,
            216_000,
            3,
            true,
            true,
        ),
        make(
            242_136_202,
            "Never Be Like You feat. Kai",
            "Flume",
            2_976_616,
            235_017,
            4,
            false,
            true,
        ),
        make(
            233_770_380,
            "Innerbloom",
            "RÜFÜS DU SOL",
            1_431_736,
            578_086,
            5,
            false,
            true,
        ),
        make(
            971_474_752,
            "Look at the Sky",
            "Porter Robinson",
            1_250_904,
            310_000,
            6,
            true,
            true,
        ),
        make(
            1_650_044_466,
            "Từng Quen — Wren Evans",
            "Wren Evans",
            638_210_829,
            163_254,
            7,
            false,
            true,
        ),
    ];

    let playlists = vec![
        Playlist {
            id: 1_468_675_708,
            title: "The Last Goodbye".into(),
            creator: "ODESZA".into(),
            creator_id: Some(18_604_897),
            is_album: true,
            artwork_url: Some(artworks[9].0.to_string()),
            track_count: 13,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 653_013_441,
            title: "A Moment Apart (Deluxe Edition)".into(),
            creator: "ODESZA".into(),
            creator_id: Some(18_604_897),
            is_album: true,
            artwork_url: Some(artworks[11].0.to_string()),
            track_count: 25,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 709_672_677,
            title: "Electronic Go+ HQ (Spotify Import)".into(),
            creator: "Imported Playlist".into(),
            creator_id: None,
            is_album: false,
            artwork_url: Some(artworks[4].0.to_string()),
            track_count: 42,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 881_204_119,
            title: "LOI CHOI Acoustic (Apple Music)".into(),
            creator: "Imported Playlist".into(),
            creator_id: None,
            is_album: false,
            artwork_url: Some(artworks[7].0.to_string()),
            track_count: 16,
            tracks: tracks.clone(),
        },
    ];

    let discover_playlists = vec![
        Playlist {
            id: 1_780_168_491,
            title: "Buzzing Electronic".into(),
            creator: "New!".into(),
            creator_id: Some(18_604_897),
            is_album: false,
            artwork_url: Some(artworks[13].0.to_string()),
            track_count: 50,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 1_780_168_458,
            title: "Buzzing Pop".into(),
            creator: "New!".into(),
            creator_id: Some(27_111_815),
            is_album: false,
            artwork_url: Some(artworks[15].0.to_string()),
            track_count: 50,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 1_780_168_467,
            title: "Buzzing Hip Hop & Rap".into(),
            creator: "New!".into(),
            creator_id: Some(637_643_742),
            is_album: false,
            artwork_url: Some(artworks[14].0.to_string()),
            track_count: 50,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 1_988_906_940,
            title: "Buzzing Mexico".into(),
            creator: "New!".into(),
            creator_id: Some(1_431_736),
            is_album: false,
            artwork_url: Some(artworks[12].0.to_string()),
            track_count: 50,
            tracks: tracks.clone(),
        },
    ];

    let discover_tracks = vec![
        tracks[1].clone(),
        tracks[2].clone(),
        tracks[4].clone(),
        tracks[0].clone(),
        tracks[5].clone(),
        tracks[7].clone(),
    ];

    let profile_popular = vec![
        make(
            1_208_411_017,
            "The Last Goodbye (feat. Bettye LaVette)",
            "ODESZA",
            18_604_897,
            359_006,
            1,
            true,
            true,
        ),
        make(
            331_869_819,
            "Line Of Sight (feat. WYNNE & Mansionair)",
            "ODESZA",
            18_604_897,
            237_000,
            11,
            false,
            true,
        ),
        make(
            340_121_445,
            "A Moment Apart",
            "ODESZA",
            18_604_897,
            234_000,
            10,
            false,
            true,
        ),
        make(
            167_443_124,
            "Say My Name (feat. Zyra)",
            "ODESZA",
            18_604_897,
            262_000,
            9,
            false,
            true,
        ),
    ];

    let profile_playlists = vec![
        Playlist {
            id: 1_468_675_708,
            title: "The Last Goodbye".into(),
            creator: "ODESZA".into(),
            creator_id: Some(18_604_897),
            is_album: true,
            artwork_url: Some(artworks[9].0.to_string()),
            track_count: 13,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 709_672_677,
            title: "A Moment Apart Remixes".into(),
            creator: "ODESZA".into(),
            creator_id: Some(18_604_897),
            is_album: false,
            artwork_url: Some(artworks[10].0.to_string()),
            track_count: 6,
            tracks: tracks.clone(),
        },
        Playlist {
            id: 653_013_441,
            title: "A Moment Apart (Deluxe Edition)".into(),
            creator: "ODESZA".into(),
            creator_id: Some(18_604_897),
            is_album: true,
            artwork_url: Some(artworks[11].0.to_string()),
            track_count: 25,
            tracks: tracks.clone(),
        },
    ];

    // Real verified ODESZA SoundCloud profile stats
    let profile = (view == "profile").then(|| crate::models::UserProfile {
        id: 18_604_897,
        urn: "soundcloud:users:18604897".to_string(),
        username: "odesza".to_string(),
        full_name: "ODESZA".to_string(),
        description: Some(
            "Seattle electronic duo — The Last Goodbye, A Moment Apart, and Foreign Family Collective."
                .to_string(),
        ),
        city: Some("Seattle".to_string()),
        country_code: Some("US".to_string()),
        avatar_url: Some(artworks[8].0.to_string()),
        banner_url: None,
        permalink_url: Some("https://soundcloud.com/odesza".to_string()),
        followers_count: 784_192,
        followings_count: 853,
        track_count: 270,
        playlist_count: 53,
        likes_count: 1_120,
        verified: true,
        is_following: true,
    });

    // Real LRCLib synced lyrics for ILLENIUM - Good Things Fall Apart (With Jon Bellion)
    let demo_lyrics = matches!(view.as_str(), "lyrics" | "hero").then(|| TrackLyrics {
        track_id: 620_131_050,
        synced: vec![
            LyricLine {
                time_secs: 50.76,
                end_secs: None,
                text: "Tell me what you hate about me".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 54.06,
                end_secs: None,
                text: "Whatever it is, I'm sorry".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 64.02,
                end_secs: None,
                text: "I know I can be dramatic".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 67.29,
                end_secs: None,
                text: "But everybody said we had it".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 76.44,
                end_secs: None,
                text: "I'm coming to terms with a broken heart".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 79.48,
                end_secs: None,
                text: "I guess that sometimes good things fall apart".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 89.43,
                end_secs: None,
                text: "When you said it was real, guess I really did believe you".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
            LyricLine {
                time_secs: 92.82,
                end_secs: None,
                text: "Did you fake how you feel when we parked down by the river?".to_string(),
                words: Vec::new(),
                is_background: false,
                singer: None,
            },
        ],
        plain: None,
        instrumental: false,
        source: Some("LRCLib".to_string()),
        precision: SyncPrecision::Line,
    });

    let theme_preset = match std::env::var("MOTLY_DEMO_THEME").ok().as_deref() {
        Some("pearl") | Some("light") => ThemePreset::ApplePearlLight,
        Some("apple") => ThemePreset::AppleMusicDark,
        Some("deezer") => ThemePreset::DeezerDark,
        Some("oled") => ThemePreset::OledBlack,
        Some("midnight") => ThemePreset::MidnightBlue,
        Some("nord") => ThemePreset::NordDark,
        Some("rose") => ThemePreset::RosePine,
        Some("flat") => ThemePreset::FlatMinimal,
        _ => ThemePreset::LiquidGlass,
    };
    let backdrop_style = if theme_preset == ThemePreset::OledBlack {
        BackdropStyle::Oled
    } else if theme_preset == ThemePreset::DeezerDark {
        BackdropStyle::SolidDark
    } else {
        BackdropStyle::Kawarp
    };
    let accent_mode = match std::env::var("MOTLY_DEMO_ACCENT").ok().as_deref() {
        Some("orange") => AccentMode::SoundCloudOrange,
        Some("cyan") => AccentMode::Cyan,
        Some("violet") => AccentMode::Violet,
        Some("emerald") => AccentMode::Emerald,
        Some("rose") => AccentMode::Rose,
        _ => AccentMode::Dynamic,
    };
    let language = match std::env::var("MOTLY_DEMO_LANG").ok().as_deref() {
        Some("vi") => Language::Vietnamese,
        Some("de") => Language::German,
        Some("ru") => Language::Russian,
        Some("es") => Language::Spanish,
        Some("zh") | Some("zh-cn") | Some("zh_cn") => Language::ChineseSimplified,
        _ => Language::English,
    };

    let (active_tab, settings_tab, now_playing_open) = match view.as_str() {
        "discover" => (NavTab::Discover, SettingsTab::Audio, false),
        "import" => (NavTab::Playlists, SettingsTab::Audio, false),
        "nowplaying" | "lyrics" | "hero" => (NavTab::Likes, SettingsTab::Audio, true),
        "wrapped" => (NavTab::Queue, SettingsTab::Audio, false),
        "equalizer" => (NavTab::Settings, SettingsTab::Equalizer, false),
        "performance" => (NavTab::Settings, SettingsTab::Performance, false),
        "account" => (NavTab::Settings, SettingsTab::Account, false),
        "about" => (NavTab::Settings, SettingsTab::About, false),
        "settings" => (NavTab::Settings, SettingsTab::Audio, false),
        "profile" => (NavTab::Search, SettingsTab::Audio, false),
        _ => (NavTab::Likes, SettingsTab::Audio, false),
    };

    let queue_index = match view.as_str() {
        "discover" | "profile" => 1,
        "import" => 4,
        "quickaudio" => 2,
        "equalizer" => 5,
        _ => 0,
    };

    Some(DemoBundle {
        user: User {
            id: 777,
            urn: Some("soundcloud:users:777".to_string()),
            username: "Motlysuana".to_string(),
            avatar_url: None,
            permalink_url: Some("https://soundcloud.com/motlysuana".to_string()),
            subscription_plan: Some("SoundCloud Go+".to_string()),
            is_go_plus: true,
        },
        tracks,
        playlists,
        discover_tracks,
        discover_playlists,
        queue_index,
        active_tab,
        settings_tab,
        now_playing_open,
        show_lyrics: matches!(view.as_str(), "lyrics" | "hero"),
        lyrics: demo_lyrics,
        import_open: view == "import",
        import_name: "ILLENIUM & ODESZA Mix".to_string(),
        import_input: "https://open.spotify.com/playlist/37i9dQZF1DXdPec7aLTmlC".to_string(),
        quick_audio_open: view == "quickaudio",
        queue_drawer_open: view == "queuedrawer",
        queue_drawer_recent_tab: view == "queuedrawer",
        queue_page_recent_tab: view == "wrapped",
        shortcuts_open: view == "shortcuts",
        profile,
        profile_popular,
        profile_playlists,
        quality: StreamQuality::Hq256,
        eq_enabled: true,
        eq_gains: [5.0, 4.0, 1.0, 0.0, -2.0, 0.0, 1.5, 2.5, 4.0, 5.0],
        transition_mode: TransitionMode::AutoMix,
        normalize_volume: true,
        theme_preset,
        backdrop_style,
        accent_mode,
        language,
        output_devices: vec![
            "Speakers (Realtek High Definition Audio)".to_string(),
            "Headphones (Sony WH-1000XM5 Stereo)".to_string(),
            "USB DAC (Topping DX3 Pro+)".to_string(),
        ],
        cache_bytes: 148_500_000,
        cache_tracks: 29,
    })
}
