// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use crate::i18n::Language;
use serde::{Deserialize, Serialize};

/// Authenticated SoundCloud user profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    pub username: String,
    pub avatar_url: Option<String>,
    pub permalink_url: Option<String>,
    pub subscription_plan: Option<String>,
    pub is_go_plus: bool,
}

/// Public artist / creator profile displayed in the clickable Profile View and People Search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: u64,
    pub urn: String,
    pub username: String,
    pub full_name: String,
    pub description: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    pub avatar_url: Option<String>,
    pub banner_url: Option<String>,
    pub permalink_url: Option<String>,
    pub followers_count: u64,
    pub followings_count: u64,
    pub track_count: u64,
    pub playlist_count: u64,
    pub likes_count: u64,
    pub verified: bool,
    pub is_following: bool,
}

/// Core track metadata displayed in track lists and the player bar.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub urn: String,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader_name: Option<String>,
    #[serde(default)]
    pub artist_id: Option<u64>,
    #[serde(default)]
    pub artist_urn: Option<String>,
    #[serde(default)]
    pub artist_avatar_url: Option<String>,
    pub duration_ms: u64,
    pub artwork_url: Option<String>,
    pub permalink_url: Option<String>,
    pub track_authorization: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub waveform_url: Option<String>,
    #[serde(default)]
    pub playback_count: u64,
    #[serde(default)]
    pub likes_count: u64,
    #[serde(default)]
    pub reposts_count: u64,
    #[serde(default)]
    pub comment_count: u64,
    pub is_go_plus: bool,
    pub liked: bool,
}

/// User or liked playlist summary + optionally loaded tracks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: u64,
    pub title: String,
    pub creator: String,
    #[serde(default)]
    pub creator_id: Option<u64>,
    #[serde(default)]
    pub is_album: bool,
    pub artwork_url: Option<String>,
    pub track_count: usize,
    pub tracks: Vec<Track>,
}

/// Sign-in method tabs inside Settings -> Account Login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginBrowserTab {
    #[default]
    ChromiumAndAll,
    ManualToken,
}

/// Search target filter inside the Search page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    #[default]
    Tracks,
    Users,
}

/// Sub-tabs inside a viewed artist / user profile page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileTab {
    #[default]
    Popular,
    Tracks,
    Reposts,
    Playlists,
    Likes,
}

/// Identifies which lazy-loaded paginated track sub-tab in Artist Profile completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileTrackListKind {
    Likes,
    Reposts,
}

/// Sub-tabs inside the Following Feed view (pure in-memory filter, zero extra requests).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeedFilter {
    #[default]
    All,
    UploadsOnly,
}

/// One track activity entry in the user's Following Feed (upload or repost).
/// Activity timestamp is stored directly on `track.created_at` to avoid duplicate Strings.
#[derive(Debug, Clone)]
pub struct FeedItem {
    pub track: Track,
    pub is_repost: bool,
    pub reposter: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FeedPage {
    pub items: Vec<FeedItem>,
    pub next_href: Option<String>,
}

/// Primary sidebar navigation destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Discover,
    Following,
    Search,
    Likes,
    Playlists,
    Queue,
    Settings,
}

/// Sections inside the Settings view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Audio,
    Equalizer,
    Appearance,
    Lyrics,
    Performance,
    Storage,
    Account,
    About,
}

/// Playback repeat cycle modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        match (lang, self) {
            (Language::English, Self::Off) => "Repeat: Off",
            (Language::English, Self::All) => "Repeat: All",
            (Language::English, Self::One) => "Repeat: One",
            (Language::Vietnamese, Self::Off) => "Lặp: Tắt",
            (Language::Vietnamese, Self::All) => "Lặp: Tất cả",
            (Language::Vietnamese, Self::One) => "Lặp: Một bài",
            (Language::German, Self::Off) => "Wiederholen: Aus",
            (Language::German, Self::All) => "Wiederholen: Alle",
            (Language::German, Self::One) => "Wiederholen: Eins",
            (Language::Russian, Self::Off) => "Повтор: Выкл",
            (Language::Russian, Self::All) => "Повтор: Все",
            (Language::Russian, Self::One) => "Повтор: Один",
            (Language::Spanish, Self::Off) => "Repetir: No",
            (Language::Spanish, Self::All) => "Repetir: Todo",
            (Language::Spanish, Self::One) => "Repetir: Una",
            (Language::ChineseSimplified, Self::Off) => "循环：关闭",
            (Language::ChineseSimplified, Self::All) => "循环：全部",
            (Language::ChineseSimplified, Self::One) => "循环：单曲",
        }
    }
}

/// Severity for floating glass toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

/// Transient floating toast displayed above the player bar.
#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub kind: ToastKind,
    pub created_at: f64,
}

/// Active audio stream quality tier reported to the player bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamQuality {
    Hq256,
    Hq160,
    SqMp3,
    SqOpus,
    Standard,
    Preview,
}

impl StreamQuality {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Hq256 => "256K AAC",
            Self::Hq160 => "160K AAC",
            Self::SqMp3 => "MP3 128",
            Self::SqOpus => "OPUS",
            Self::Standard => "SQ",
            Self::Preview => "PREVIEW 30S",
        }
    }

    pub fn is_hq(self) -> bool {
        matches!(self, Self::Hq256 | Self::Hq160)
    }

    pub fn is_preview(self) -> bool {
        matches!(self, Self::Preview)
    }
}

/// Asynchronous events emitted from background tasks to the UI thread.
#[derive(Debug)]
pub enum AppEvent {
    AuthVerified {
        auth_gen: u64,
        user: User,
        client_id: Option<String>,
    },
    AuthFailed {
        auth_gen: u64,
        error: String,
    },
    OAuthLoginUrlReady {
        auth_url: String,
        api_host: String,
        flow_gen: u64,
    },
    OAuthSessionCompleted {
        session_id: String,
        api_host: String,
        user: User,
        flow_gen: u64,
    },
    WebDiscoverTokenVerified {
        auth_gen: u64,
        boost_gen: u64,
        token: String,
    },
    WebDiscoverTokenFailed {
        auth_gen: u64,
        boost_gen: u64,
        error: String,
    },
    WebDiscoverTokenExpired {
        auth_gen: u64,
        boost_gen: u64,
    },
    SearchResults {
        gen: u64,
        query: String,
        tracks: Vec<Track>,
        has_more: bool,
        append: bool,
    },
    SearchFailed {
        gen: u64,
        error: String,
    },
    UserSearchResults {
        gen: u64,
        query: String,
        users: Vec<UserProfile>,
        has_more: bool,
        append: bool,
    },
    UserSearchFailed {
        gen: u64,
        error: String,
    },
    ProfileLoaded {
        gen: u64,
        confirmed_like_rev: u64,
        profile: Box<UserProfile>,
        popular: Vec<Track>,
        tracks: Vec<Track>,
        tracks_next: Option<String>,
        playlists: Vec<Playlist>,
    },
    OwnProfileLikesCountSynced {
        auth_gen: u64,
        confirmed_like_rev: u64,
        user_id: u64,
        likes_count: u64,
    },
    ProfileFailed {
        gen: u64,
        error: String,
    },
    ArtistLookupFallbackToSearch {
        gen: u64,
        query: String,
        users: Vec<UserProfile>,
        has_more: bool,
    },
    ProfileTracksPage {
        gen: u64,
        tracks: Vec<Track>,
        next_href: Option<String>,
    },
    ProfileTracksFailed {
        gen: u64,
        error: String,
    },
    ProfileTrackListPage {
        kind: ProfileTrackListKind,
        gen: u64,
        confirmed_like_rev: u64,
        user_id: u64,
        tracks: Vec<Track>,
        next_href: Option<String>,
        append: bool,
    },
    FollowToggleResult {
        user_id: u64,
        is_following: bool,
        error: Option<String>,
    },
    LikesLoaded {
        auth_gen: u64,
        confirmed_like_rev: u64,
        tracks: Vec<Track>,
        next_href: Option<String>,
        append: bool,
    },
    LikesFailed {
        auth_gen: u64,
        error: String,
    },
    PlaylistsLoaded {
        auth_gen: u64,
        playlists: Vec<Playlist>,
    },
    PlaylistsFailed {
        auth_gen: u64,
        error: String,
    },
    PlaylistTracksLoaded {
        auth_gen: u64,
        playlist_id: u64,
        tracks: Vec<Track>,
    },
    PlaylistTracksFailed {
        auth_gen: u64,
        error: String,
    },
    LikeToggleSucceeded {
        track_id: u64,
        req_gen: u64,
    },
    LikeToggleFailed {
        track_id: u64,
        req_gen: u64,
        error: String,
    },
    TrackBuffering {
        generation: u64,
        buffering: bool,
    },
    TrackLoadReady {
        generation: u64,
        quality: StreamQuality,
    },
    TrackLoadFailed {
        generation: u64,
        error: String,
    },
    DiscoverLoaded {
        gen: u64,
        tracks: Vec<Track>,
        playlists: Vec<Playlist>,
        system_shelves: Vec<crate::api::made_for_you::DiscoverShelf>,
    },
    DiscoverFailed {
        gen: u64,
        error: String,
    },
    MadeForYouLoaded {
        gen: u64,
        playlist: Playlist,
        autoplay: bool,
    },
    MadeForYouFailed {
        gen: u64,
        error: String,
    },
    PlayHistorySynced {
        auth_gen: u64,
        history_rev: u64,
        tracks: Vec<Track>,
    },
    FeedLoaded {
        gen: u64,
        append: bool,
        page: FeedPage,
    },
    FeedFailed {
        gen: u64,
        error: String,
    },
    RelatedTracksLoaded {
        gen: u64,
        seed_track_id: u64,
        tracks: Vec<Track>,
    },
    RelatedTracksFailed {
        gen: u64,
        seed_track_id: u64,
        error: String,
    },
    LyricsLoaded {
        gen: u64,
        lyrics: crate::api::lyrics::TrackLyrics,
    },
    LyricsFailed {
        gen: u64,
        track_id: u64,
        error: String,
    },
    ImportProgress {
        import_gen: u64,
        current: usize,
        total: usize,
    },
    ImportCompleted {
        auth_gen: u64,
        import_gen: u64,
        playlist: Playlist,
    },
    ImportFailed {
        auth_gen: u64,
        import_gen: u64,
        error: String,
    },
    TrackCrossfaded {
        queue_index: usize,
        track_id: u64,
        generation: u64,
        quality: StreamQuality,
    },
    UrlResolved {
        gen: u64,
        result: crate::api::catalog::ResolvedSoundCloudUrl,
    },
    UrlResolveFailed {
        gen: u64,
        error: String,
    },
    SleepTimerTriggered,
    UpdateCheckFinished {
        manual: bool,
        result: Result<Option<crate::updater::UpdateInfo>, String>,
    },
    CastDevicesDiscovered {
        scan_gen: u64,
        devices: Vec<crate::cast::CastDevice>,
    },
    CastConnected(crate::cast::CastDevice),
    CastConnectFailed {
        device_name: String,
        error: String,
    },
    CastDisconnected {
        reason: Option<String>,
    },
    CastFirewallHint,
    WrappedExported(Result<std::path::PathBuf, String>),
    OutputDevicesLoaded {
        gen: u64,
        devices: Vec<String>,
    },
    CacheStatsLoaded {
        gen: u64,
        bytes: u64,
        tracks: usize,
    },
    LyricsCacheStatsLoaded {
        gen: u64,
        bytes: u64,
        tracks: usize,
    },
    AudioOutputError(String),
    AudioEnded,
}
