// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

pub mod ambient_gl;
pub mod artist_links;
pub mod audio_fx_view;
mod auth_actions;
pub mod backdrop;
pub mod changelog_modal;
mod chrome;
#[cfg(feature = "demo-capture")]
pub mod demo;
pub mod discover_shelf;
mod display_text;
mod events;
pub mod feed_view;
pub mod glass_gl;
pub mod icons;
mod library_actions;
pub mod login_view;
pub mod lyrics_view;
pub mod main_view;
pub mod miniplayer;
pub mod now_playing;
pub mod overlays;
pub mod performance_view;
mod playback_actions;
pub mod player_bar;
pub mod profile_view;
pub mod settings_view;
pub mod sidebar;
pub mod spring;
pub mod theme;
pub mod titlebar;
pub mod track_anim;
pub mod wave_card;
pub mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::api::auth::is_unauthorized_auth_error;
use crate::api::catalog::{
    extract_soundcloud_url, playlist_needs_full_fetch, ResolvedSoundCloudUrl,
};
use crate::api::feed::{append_dedup_capped, MAX_FEED_ITEMS};
use crate::api::importer::{
    extract_playlist_seeds, load_imported_playlists, match_seeds_on_soundcloud,
    save_imported_playlists,
};
use crate::api::lyrics::{
    clear_lyrics_cache_dir, fetch_lyrics_for_track_with_options, lyrics_cache_stats,
    quiesce_and_drain_lyrics_cache_writes, reset_circuit_breakers, reset_provider,
    validate_lyricsplus_mirror_url, LyricsProviderId, TrackLyrics, DEFAULT_LYRICSPLUS_MIRROR,
};
use crate::api::made_for_you::DiscoverShelf;
use crate::api::oauth_login::run_browser_oauth_flow;
use crate::api::{SoundCloudClient, MOTLY_AUTH_API_HOST};
use crate::artwork::{ArtworkCache, ArtworkPalette, THUMB_SIZE_GRID_PX, THUMB_SIZE_LIST_PX};
use crate::audio::headless::{compute_next_track_hint, BgAction};
use crate::audio::{
    list_output_devices, AudioEngine, EqParams, HeadlessController, MediaAction, MediaController,
    PlayTrackRequest,
};
use crate::bookmarks::{
    format_tracklist_text, parse_timestamp_range_secs, parse_tracklist_text, BookmarkStore,
};
use crate::cast::{CastConnectionState, CastDevice, CastManager};
use crate::config::{
    extract_smart_token, normalize_oauth_token, AppConfig, ArtworkMode, BackdropStyle, TrackLayout,
    TransitionMode,
};
use crate::history::{
    load_recent_history, merge_remote_history, record_recent_track, save_recent_history,
};
use crate::i18n::{
    added_to_queue_toast, audio_output_toast, bookmarks_imported_toast, cast_connect_failed_toast,
    cast_connected_toast, cleared_cache_toast, imported_playlist_toast, play_next_toast,
    playback_failed_toast, signed_in_oauth_toast, signed_in_toast, skipped_unplayable_track_toast,
    tr, update_available_label, wrapped_export_failed_toast, wrapped_export_saved_toast,
};
use crate::library_cache::{
    clear_library_cache_at, load_library_cache_at, save_library_cache_refs_at,
};
use crate::migration::MigrationOutcome;
use crate::models::{
    AppEvent, LoginBrowserTab, NavTab, Playlist, ProfileTab, ProfileTrackListKind, RepeatMode,
    SearchMode, SettingsTab, StreamQuality, Toast, ToastKind, Track, User, UserProfile,
};
use crate::paths::AppPaths;
use crate::platform::{NativeApp, TrayAction, TrayController};
use crate::playback_progress::{
    PlaybackProgressStore, ProgressDiskSaver, MIN_SAVE_POSITION_SECS,
    PERIODIC_CHECKPOINT_MIN_DELTA_SECS, PERIODIC_CHECKPOINT_SECS,
};
use crate::presence::discord::{
    is_valid_client_id as is_valid_discord_id, normalize_client_id as normalize_discord_id,
    DEFAULT_DISCORD_APP_ID,
};
use crate::presence::PresenceController;
use crate::ui::backdrop::DynamicBackdrop;
use crate::ui::main_view::{
    render_main_view, DiscoverShelvesCache, LikesFilterCache, MainViewProps,
};
use crate::ui::miniplayer::{render_miniplayer, MiniplayerLayout, MiniplayerProps};
use crate::ui::overlays::{
    render_bookmarks_popover, render_cast_popover, render_queue_drawer, render_quick_audio_popover,
    render_reset_data_modal, render_shortcuts_modal, BookmarksPopoverProps, BookmarksPopoverState,
    CastPopoverProps, QueueDrawerProps, QuickAudioProps, ResetDataModalAction,
};
use crate::ui::player_bar::{render_player_bar, PlayerBarProps};
use crate::ui::sidebar::{render_sidebar, SidebarProps};
use crate::ui::theme::{
    apply_theme, detect_script_mask, ensure_script_fonts, lerp_color,
    reclaim_bloated_font_atlas_if_needed, reset_fonts_for_sleep, reset_heavy_script_fonts,
    resolve_accent, restore_ui_fonts, semibold, set_active_theme, set_backdrop_effects_enabled,
    sync_egui_theme, sync_script_fonts, with_alpha, BG_BASE, ERROR_RED, GLASS_MODAL, GREEN_GO,
    TEXT_PRIMARY,
};
use crate::ui::titlebar::{handle_resize_edges, render_window_controls};
use crate::ui::widgets::{
    soft_shadow, FrameLikeOverlayGuard, FrameProgressGuard,
};
use crate::updater::{
    check_latest_release_once, detect_install_channel, InstallChannel, UpdateInfo,
};
use crate::waveform::WaveformCache;

const SEARCH_PAGE_SIZE: usize = 25;
const HIDDEN_LIST_EVICT_DELAY: Duration = Duration::from_secs(7);
const LIBRARY_KAWARP_IDLE_DELAY: Duration = Duration::from_secs(6);
const NOW_PLAYING_IDLE_DELAY: Duration = Duration::from_secs(30);
const OPEN_IDLE_TRIM_DELAY: Duration = Duration::from_secs(8);
const SIDEBAR_SAVE_DEBOUNCE: Duration = Duration::from_millis(1200);
const POST_ANIM_TRIM_DELAY: Duration = Duration::from_millis(250);
const OVERLAY_SPRING_KEYS: [&str; 7] = [
    "motly_qa_pop_t",
    "motly_qd_drawer_t",
    "motly_cast_pop_t",
    "motly_bm_pop_t",
    "motly_shortcuts_t",
    "motly_changelog_t",
    "motly_reset_modal_t",
];

/// Debounced persistence for `sidebar_collapsed`: never runs synchronous `save_config()` /
/// `sync_all()` during a click or active spring frame. Starts a 400 ms countdown strictly
/// AFTER the sidebar spring settles, and flushes synchronously on app exit / tray / minimize.
#[derive(Debug, Default)]
struct DeferredConfigSave {
    dirty: bool,
    save_at: Option<Instant>,
}

impl DeferredConfigSave {
    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.save_at = None;
    }

    fn clear(&mut self) {
        self.dirty = false;
        self.save_at = None;
    }

    fn poll_due(&mut self, animating: bool, now: Instant) -> bool {
        if !self.dirty {
            return false;
        }
        if animating {
            self.save_at = None;
            return false;
        }
        match self.save_at {
            None => {
                self.save_at = Some(now + SIDEBAR_SAVE_DEBOUNCE);
                false
            }
            Some(due) if now >= due => {
                self.dirty = false;
                self.save_at = None;
                true
            }
            Some(_) => false,
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.save_at
    }

    fn take_pending_for_flush(&mut self) -> bool {
        let was_dirty = self.dirty;
        self.dirty = false;
        self.save_at = None;
        was_dirty
    }
}

/// One-shot debounced open-window heap trim schedule: fires exactly ONCE ~20s after the
/// most recent artwork decode burst or overlay/drawer/playlist close, then stays completely
/// silent until another burst occurs (zero periodic polling or page-fault thrash).
#[derive(Default)]
struct OpenIdleTrimSchedule {
    due_at: Option<Instant>,
}

impl OpenIdleTrimSchedule {
    fn note_activity(&mut self, now: Instant) {
        self.due_at = Some(now + OPEN_IDLE_TRIM_DELAY);
    }

    fn clear(&mut self) {
        self.due_at = None;
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.due_at
    }

    fn poll_due(&mut self, now: Instant) -> bool {
        if self.due_at.is_some_and(|due| now >= due) {
            self.due_at = None;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct TabLeaveCleanupPlan {
    clear_animations_and_media_caches: bool,
    clear_discover: bool,
    clear_feed: bool,
    clear_search: bool,
    clear_playlist_tracks: bool,
    clear_output_devices: bool,
    clear_likes_filter: bool,
    arm_font_atlas_reclaim: bool,
}

fn plan_tab_leave_cleanup(prev_tab: NavTab, next_tab: NavTab) -> TabLeaveCleanupPlan {
    if prev_tab == next_tab {
        return TabLeaveCleanupPlan::default();
    }
    TabLeaveCleanupPlan {
        clear_animations_and_media_caches: true,
        clear_discover: prev_tab == NavTab::Discover,
        clear_feed: prev_tab == NavTab::Following,
        clear_search: prev_tab == NavTab::Search,
        clear_playlist_tracks: prev_tab == NavTab::Playlists,
        clear_output_devices: prev_tab == NavTab::Settings,
        clear_likes_filter: prev_tab == NavTab::Likes,
        arm_font_atlas_reclaim: prev_tab == NavTab::Discover,
    }
}

fn evict_non_imported_playlist_tracks(
    playlists: &mut [Playlist],
    imported_playlists: &[Playlist],
    keep_playlist_id: Option<u64>,
) -> usize {
    let mut cleared_playlists = 0usize;
    for pl in playlists {
        if keep_playlist_id != Some(pl.id)
            && !imported_playlists.iter().any(|ip| ip.id == pl.id)
            && !pl.tracks.is_empty()
        {
            pl.tracks.clear();
            pl.tracks.shrink_to_fit();
            cleared_playlists += 1;
        }
    }
    cleared_playlists
}

/// Returns `true` when an async `PlaylistTracksLoaded` response should populate
/// `self.playlists` in RAM (the playlist is still open on the Playlists tab, or it is a
/// locally imported playlist). Late responses after closing a playlist or leaving the
/// Playlists tab must not re-populate evicted library track buffers.
pub(super) fn should_cache_loaded_library_playlist(
    active_tab: NavTab,
    selected_playlist_id: Option<u64>,
    imported_playlists: &[Playlist],
    playlist_id: u64,
) -> bool {
    (active_tab == NavTab::Playlists && selected_playlist_id == Some(playlist_id))
        || imported_playlists.iter().any(|ip| ip.id == playlist_id)
}

pub(super) struct PendingLikeToggle {
    pub req_gen: u64,
    pub in_flight_target: bool,
    pub target_liked: bool,
    pub confirmed_liked: bool,
    pub track_snapshot: Option<Track>,
}

pub struct MotlyApp {
    rt: tokio::runtime::Handle,
    egui_ctx: egui::Context,
    paths: AppPaths,
    cfg_path: PathBuf,
    cfg_path_str: String,
    data_dir_str: String,
    cache_dir_str: String,
    crash_log_path_str: String,
    config: AppConfig,
    client: SoundCloudClient,
    audio: AudioEngine,
    headless: HeadlessController,
    presence: PresenceController,
    artwork: ArtworkCache,
    waveform: WaveformCache,
    media: MediaController,
    tray: Option<TrayController>,
    #[cfg(target_os = "windows")]
    taskbar: Option<crate::platform::win_taskbar::TaskbarControls>,
    backdrop: DynamicBackdrop,
    window_hidden: Arc<AtomicBool>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
    hide_requested: bool,
    frameless: bool,

    event_tx: Sender<AppEvent>,
    event_rx: Receiver<AppEvent>,
    media_rx: Receiver<MediaAction>,
    tray_rx: Receiver<TrayAction>,

    active_tab: NavTab,
    settings_tab: SettingsTab,
    return_page: Option<ReturnPage>,
    ui_zoom: f32,
    login_browser_tab: LoginBrowserTab,
    show_token_plain: bool,
    now_playing_open: bool,
    user: Option<User>,
    token_input: String,
    eq_preset_name: String,
    auth_busy: bool,
    auth_error: Option<String>,
    oauth_waiting_url: Option<String>,
    oauth_waiting_host: Option<String>,
    oauth_cancel: Arc<AtomicBool>,
    oauth_flow_gen: u64,
    auth_session_gen: u64,
    profile_load_gen: u64,
    has_session_auth: bool,
    web_boost_input: String,
    web_boost_busy: bool,
    web_boost_gen: u64,
    web_boost_error: Option<String>,
    discord_id_input: String,
    lyricsplus_mirror_input: String,
    loaded_script_fonts: u8,

    output_devices: Vec<String>,
    output_devices_gen: u64,
    cache_bytes: u64,
    cache_tracks: usize,
    cache_stats_gen: u64,
    lyrics_cache_bytes: u64,
    lyrics_cache_tracks: usize,
    lyrics_cache_stats_gen: u64,
    pending_settings_trim_at: Option<Instant>,

    search_query: String,
    search_mode: SearchMode,
    search_gen: u64,
    search_tracks_query: String,
    search_users_query: String,
    search_results: Vec<Track>,
    search_tracks_offset: usize,
    search_has_more: bool,
    search_users: Vec<UserProfile>,
    search_users_has_more: bool,
    search_busy: bool,
    search_error: Option<String>,

    profile_view_open: bool,
    active_profile: Option<UserProfile>,
    pending_profile_target: Option<artist_links::ArtistTarget>,
    resolved_artist_alias: Option<(String, u64)>,
    profile_tab: ProfileTab,
    profile_popular: Vec<Track>,
    profile_popular_cleared: bool,
    profile_tracks: Vec<Track>,
    profile_tracks_next: Option<String>,
    profile_reposts: Vec<Track>,
    profile_reposts_next: Option<String>,
    profile_reposts_loaded: bool,
    profile_playlists: Vec<Playlist>,
    profile_selected_playlist: Option<Playlist>,
    profile_likes: Vec<Track>,
    profile_likes_next: Option<String>,
    profile_likes_loaded: bool,
    profile_busy: bool,
    profile_tracks_busy: bool,
    profile_reposts_busy: bool,
    profile_likes_busy: bool,
    profile_follow_busy: bool,
    profile_error: Option<String>,

    likes_tracks: Vec<Track>,
    likes_rev: u64,
    likes_filter: String,
    /// Memoized filtered view: invalidated when filter text or likes list revision changes.
    /// Stores indices rather than cloning `Track` items on every frame.
    likes_filtered_cache: LikesFilterCache,
    likes_next_href: Option<String>,
    likes_last_append_href: Option<String>,
    likes_empty_append_pages: u8,
    likes_busy: bool,
    likes_error: Option<String>,

    playlists: Vec<Playlist>,
    imported_playlists: Vec<Playlist>,
    imported_playlists_read_only: bool,
    selected_playlist_id: Option<u64>,
    pending_play_playlist_id: Option<u64>,
    pending_playlist_removed: Option<(u64, Vec<u64>)>,
    playlists_busy: bool,
    playlists_error: Option<String>,

    // Discover charts, recommended playlists & Made For You system mixes
    discover_kind: String,
    discover_genre: String,
    discover_tracks: Vec<Track>,
    discover_playlists: Vec<Playlist>,
    discover_system_shelves: Vec<DiscoverShelf>,
    selected_discover_playlist: Option<Playlist>,
    discover_busy: bool,
    discover_inflight_key: Option<(String, String)>,
    mfy_inflight_id: Option<String>,
    discover_gen: u64,
    discover_rev: u64,
    discover_shelves_cache: DiscoverShelvesCache,
    mfy_gen: u64,
    discover_error: Option<String>,
    play_history_busy: bool,

    // Following Feed (strictly on-demand, cleared on tab leave / tray / disable)
    feed_items: Vec<crate::models::FeedItem>,
    feed_filter: crate::models::FeedFilter,
    feed_next_href: Option<String>,
    feed_busy: bool,
    feed_gen: u64,
    feed_error: Option<String>,

    // Related tracks radio
    radio_busy: bool,
    radio_gen: u64,

    // Lyrics widget
    show_lyrics: bool,
    lyrics_smooth_pacing: bool,
    lyrics: Option<TrackLyrics>,
    lyrics_busy: bool,
    lyrics_gen: u64,
    lyrics_abort: Option<tokio::task::AbortHandle>,
    lyrics_error: Option<String>,

    // Floating Miniplayer & window geometry
    miniplayer_mode: bool,
    miniplayer_layout: MiniplayerLayout,
    prev_window_size: [f32; 2],
    prev_window_pos: Option<[i32; 2]>,
    prev_window_maximized: bool,
    was_maximized_before_minimize: bool,
    miniplayer_pos: Option<[i32; 2]>,
    miniplayer_last_applied_pos: Option<[i32; 2]>,
    miniplayer_sync_grace_frames: u8,

    // 3rd-party Playlist Importer
    import_open: bool,
    import_input: String,
    import_name: String,
    import_busy: bool,
    import_gen: u64,
    import_cancel: Arc<AtomicBool>,
    import_progress: Option<(usize, usize)>,
    import_error: Option<String>,

    queue: Vec<Track>,
    queue_index: Option<usize>,
    manual_queue_count: usize,
    recent_history: Vec<Track>,
    recent_history_rev: u64,
    /// Session-scoped IDs explicitly removed from Recently Played (capped at 50; 0 B heap when
    /// unused) so subsequent remote play-history syncs do not re-add them unless replayed.
    removed_history_ids: Vec<u64>,
    progress: Arc<Mutex<PlaybackProgressStore>>,
    progress_saver: ProgressDiskSaver,
    restored_resume_secs: Option<f64>,
    active_track_meta: Option<(u64, f64)>,
    last_progress_checkpoint: Instant,
    last_checkpoint_pos_secs: f64,
    queue_drawer_open: bool,
    queue_drawer_recent_tab: bool,
    queue_page_recent_tab: bool,
    quick_audio_open: bool,
    cast_popover_open: bool,
    bookmarks: BookmarkStore,
    bookmarks_open: bool,
    bookmarks_ui: BookmarksPopoverState,
    cast_scan_busy: bool,
    cast_scan_gen: u64,
    cast_scan_cancel: Arc<AtomicBool>,
    cast_devices: Vec<CastDevice>,
    shortcuts_open: bool,
    changelog_open: bool,
    changelog_state: changelog_modal::ChangelogModalState,
    reset_modal_open: bool,
    /// Set after Factory Reset / Delete All Data so exiting immediately does not recreate
    /// `config.json` or `playback_progress.json` on disk. Cleared as soon as the user saves
    /// new settings or plays a track.
    data_purged_clean: bool,
    /// Set when startup legacy migration failed: keeps the recovery session read-only so
    /// default settings/geometry saves never overwrite the destination and block future retries.
    migration_failed_read_only: bool,
    /// Set when a prior Factory Reset failed to delete credentials from Linux Secret Service so
    /// retrying Reset keeps requiring backend deletion even after `config.json` was removed.
    pending_secret_service_reset: bool,
    /// Monotonic epoch bumped under `wrapped_io_lock()` during Factory Reset to fence any
    /// already-queued `listening_stats.json` background writes.
    wrapped_write_epoch: Arc<AtomicU64>,
    /// Monotonic epoch bumped under `lyrics_cache_io_lock()` during Factory Reset / Clear Lyrics
    /// Cache to fence any already-queued background lyrics cache writes.
    lyrics_cache_epoch: Arc<AtomicU64>,
    url_resolve_busy: bool,
    url_resolve_gen: u64,
    wrapped_export_busy: bool,
    available_update: Option<UpdateInfo>,
    install_channel: InstallChannel,
    update_check_busy: bool,
    update_status_msg: Option<String>,
    shuffle: bool,
    pre_shuffle_queue: Option<Vec<u64>>,
    repeat: RepeatMode,
    auto_skip_unplayable: bool,
    consecutive_unplayable_skips: usize,
    current_quality: Option<StreamQuality>,
    active_load_gen: u64,
    is_buffering: bool,
    like_toggle_gens: HashMap<u64, PendingLikeToggle>,
    next_like_toggle_gen: u64,
    confirmed_like_rev: u64,
    likes_native_paging_shifted: bool,
    drag_seek_secs: Option<f64>,
    right_drag_range: Option<(f64, f64, f32, f32)>,
    muted_restore: Option<f32>,
    last_media_playing: Option<bool>,
    last_tray_state: Option<(Option<u64>, bool)>,
    #[cfg(target_os = "windows")]
    last_taskbar_playing: Option<bool>,

    // Backdrop & accent animation state
    accent_color: egui::Color32,
    dominant_tint: egui::Color32,
    bg_time: f64,
    last_frame_time: f64,
    /// Tracks how long library lists have been hidden (Now Playing / Settings / Miniplayer)
    /// so offscreen thumbnails are evicted after a short ~7s debounce without flashing on quick visits.
    hidden_list_since: Option<Instant>,
    /// True once the hidden-list thumbnail eviction has already run for the current visit.
    hidden_list_evicted: bool,
    /// One-shot flag telling `runner.rs` to reclaim process pages AFTER `paint_and_update_textures`
    /// + `swap_buffers` finish deleting freed GPU textures / FBOs.
    post_paint_trim_requested: bool,
    /// True while the floating Sidebar spring is actively expanding or collapsing.
    sidebar_animating: bool,
    /// True while any UI spring or sheet/sidebar transition is actively animating this frame.
    ui_animation_active: bool,
    /// Debounced `sidebar_collapsed` persistence (runs off-thread 1.2s after spring settles,
    /// or flushes synchronously on exit/tray/minimize; serialized by `config_save_lock`).
    pending_sidebar_save: DeferredConfigSave,
    /// Serializes off-thread deferred `config.json` writes against foreground `save_config()`,
    /// `on_exit()`, and Factory Reset so background saves never stall the UI or race disk state.
    config_save_lock: Arc<std::sync::Mutex<()>>,
    /// Monotonic epoch bumped on every deferred/foreground config save, logout, and Factory Reset
    /// so any older queued background sidebar save aborts safely before touching disk.
    config_save_epoch: Arc<AtomicU64>,
    /// Latest spawned off-thread sidebar config save handle so `on_exit` can synchronously flush
    /// if a queued background write has not yet finished before Tokio runtime teardown.
    pending_bg_config_save: Option<tokio::task::JoinHandle<()>>,
    /// Defers `ctx.clear_animations()` from tab switches until the closing sidebar finishes settling.
    pending_clear_animations: bool,
    /// Defers immediate post-paint working-set trims until ~250 ms after active UI motion settles.
    pending_trim_after_motion: bool,
    /// Armed whenever a high-glyph view (Lyrics, Discover, Artist Profile) was rendered or left
    /// so the next quiet transition runs a single bounded check (`>= 4 MiB`) to reclaim the atlas.
    font_atlas_reclaim_armed: bool,
    /// One-shot debounced open-window heap trim (~20s after artwork decodes or closing overlays).
    open_idle_trim: OpenIdleTrimSchedule,
    /// Tracks whether any floating overlay/drawer/modal was open on the prior frame.
    had_overlay_open: bool,
    /// Last genuine pointer/scroll/keyboard interaction timestamp for idle Library `Kawarp` pacing.
    last_user_input_at: Instant,

    toast: Option<Toast>,
    /// Set while the credential-store warning is active so we do not re-toast on
    /// every settings save; cleared once a save persists credentials cleanly.
    secret_store_warned: bool,
    /// True from the moment a manually entered token is applied to the
    /// client until verify succeeds (persist) or fails (revert).
    token_pending_persist: bool,
    explicit_quit: bool,
    /// macOS: `Window` menu has been merged into AppKit's main menu.
    #[cfg(target_os = "macos")]
    macos_menu_installed: bool,
}

#[derive(Clone, Copy)]
struct ReturnPage {
    tab: NavTab,
    now_playing_open: bool,
    profile_view_open: bool,
}

impl MotlyApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        egui_ctx: &egui::Context,
        window: &Window,
        window_hidden: Arc<AtomicBool>,
        wake_tray: crate::platform::TrayWakeFn,
        sync_tray: crate::platform::TraySyncFn,
        rt: tokio::runtime::Handle,
        paths: AppPaths,
        migration_outcome: MigrationOutcome,
        mut config: AppConfig,
    ) -> Self {
        apply_theme(egui_ctx);
        let cfg_path = paths.config_path.clone();
        let cache_dir = paths.audio_cache_dir.clone();
        let crash_log_path = paths.crash_log_path.clone();
        let migration_failed_read_only =
            matches!(migration_outcome, MigrationOutcome::Failed { .. });
        if migration_failed_read_only {
            config.lock_read_only(cfg_path.clone());
        }

        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let (media_tx, media_rx) = crossbeam_channel::unbounded();
        let (tray_tx, tray_rx) = crossbeam_channel::unbounded();

        let ctx_repaint = egui_ctx.clone();
        let hidden_for_wake = window_hidden.clone();
        let wake_ui: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !hidden_for_wake.load(Ordering::Acquire) {
                ctx_repaint.request_repaint();
            }
        });

        let hwnd_ptr: Option<*mut std::ffi::c_void> =
            window.window_handle().ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(win) => Some(win.hwnd.get() as *mut std::ffi::c_void),
                _ => None,
            });
        let hwnd_isize: Option<isize> = hwnd_ptr.map(|p| p as isize);

        let eq_params = Arc::new(EqParams::default());
        if config.enable_eq {
            eq_params.set(config.eq_enabled, &config.eq_gains, config.eq_no_clip);
        } else {
            let flat = [0.0f32; 10];
            eq_params.set(false, &flat, false);
        }

        let client = SoundCloudClient::new(config.oauth_token.clone(), config.client_id.clone())
            .expect("HTTP client creation");
        if let Some(ref sid) = config.oauth_session_id {
            let host = config.oauth_api_host.clone();
            let sid_owned = sid.clone();
            let web_boost = config.web_discover_token.clone();
            rt.block_on(async {
                client.set_oauth_api_host(host).await;
                client.set_oauth_session_id(Some(sid_owned)).await;
                client.set_web_discover_token(web_boost).await;
            });
        }
        let (init_speed, init_pitch) = if config.enable_speed_pitch {
            (config.playback_speed, config.playback_pitch)
        } else {
            (1.0, 0.0)
        };
        let audio = AudioEngine::new(
            rt.clone(),
            cache_dir.clone(),
            config.volume,
            init_speed,
            init_pitch,
            config.output_device.clone(),
            eq_params,
            event_tx.clone(),
            window_hidden.clone(),
            wake_ui.clone(),
        );
        if config.enable_transitions {
            audio.set_transition_config(config.transition_mode, config.transition_secs);
        } else {
            audio.set_transition_config(TransitionMode::Off, config.transition_secs);
        }
        audio.set_normalize_volume(config.enable_normalization && config.normalize_volume);
        if config.enable_bass_boost {
            audio.set_bass_boost(&config.bass_boost);
        } else {
            audio.disable_bass_boost();
        }
        if config.enable_space_reverb {
            audio.set_space_reverb(&config.space_reverb);
        } else {
            audio.disable_space_reverb();
        }
        // Share SoundCloudClient's standalone media client (avoids duplicate TLS cert stores
        // and keeps SoundCloud Origin/Referer headers off third-party hosts).
        let mut artwork = ArtworkCache::new(
            rt.clone(),
            client.media_http_client(),
            window_hidden.clone(),
        );
        artwork.set_mode(config.artwork_mode);
        artwork.set_thumb_size_px(match config.track_layout {
            TrackLayout::List => THUMB_SIZE_LIST_PX,
            TrackLayout::Grid | TrackLayout::Wave => THUMB_SIZE_GRID_PX,
        });
        let waveform = WaveformCache::new(
            rt.clone(),
            client.no_redirect_http_slot(),
            window_hidden.clone(),
        );
        #[cfg(target_os = "windows")]
        let taskbar = crate::platform::win_taskbar::TaskbarControls::install(
            hwnd_ptr,
            media_tx.clone(),
            window_hidden.clone(),
            wake_ui.clone(),
        );
        #[cfg(target_os = "windows")]
        if let Some(ref tb) = taskbar {
            tb.set_language(config.language);
        }
        let wake_for_raise = wake_tray.clone();
        let raise_window: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            wake_for_raise(crate::platform::tray::TrayWakeIntent::show());
        });
        let media = MediaController::start(
            hwnd_ptr,
            media_tx,
            window_hidden.clone(),
            wake_ui.clone(),
            raise_window,
        );
        media.set_allow_cover_url(config.artwork_mode != ArtworkMode::Off);
        let tray = TrayController::init(
            hwnd_isize,
            tray_tx,
            window_hidden.clone(),
            wake_tray,
            rt.clone(),
        );
        if let Some(ref t) = tray {
            t.set_language(config.language);
        }

        let presence = PresenceController::new(rt.clone(), &config, window_hidden.clone());

        let initial_progress = if config.enable_playback_progress {
            PlaybackProgressStore::load(&cfg_path)
        } else {
            PlaybackProgressStore::default()
        };
        let bookmarks = if config.enable_bookmarks {
            BookmarkStore::load(&cfg_path)
        } else {
            BookmarkStore::default()
        };
        let (initial_queue, initial_queue_index, restored_resume_secs) =
            match initial_progress.last_session().cloned() {
                Some(sess) if config.enable_playback_progress => {
                    let resume = (sess.position_secs >= MIN_SAVE_POSITION_SECS)
                        .then_some(sess.position_secs);
                    (vec![sess.track], Some(0), resume)
                }
                _ => (Vec::new(), None, None),
            };
        if let Some(restored_track) = initial_queue.first() {
            media.set_metadata(
                &restored_track.title,
                &restored_track.artist,
                restored_track.duration_ms as f64 / 1000.0,
                restored_track.artwork_url.as_deref(),
            );
            media.set_playback(false, restored_resume_secs.unwrap_or(0.0));
        }
        let progress = Arc::new(Mutex::new(initial_progress));
        let progress_saver = ProgressDiskSaver::default();
        if migration_failed_read_only {
            progress_saver.begin_quiesce_and_drain();
        }

        let headless = HeadlessController::spawn(
            rt.clone(),
            client.clone(),
            audio.clone(),
            media.clone(),
            presence.clone(),
            event_tx.clone(),
            window_hidden.clone(),
            wake_ui.clone(),
            sync_tray,
            progress.clone(),
            progress_saver.clone(),
            cfg_path.clone(),
        );
        audio.attach_headless_tx(headless.tx.clone());
        media.attach_headless_tx(headless.tx.clone());
        if let Some(ref t) = tray {
            t.attach_headless_tx(headless.tx.clone());
        }
        #[cfg(target_os = "windows")]
        if let Some(ref tb) = taskbar {
            tb.attach_headless_tx(headless.tx.clone());
        }

        // Enumerate audio output devices lazily when the user opens Settings -> Audio
        // instead of querying COM/WASAPI on cold startup.
        let output_devices = Vec::new();
        let (cache_bytes, cache_tracks) = audio.cache_stats();
        let has_session_auth = config
            .oauth_session_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_saved_token = config.oauth_token.is_some() || has_session_auth;
        let frameless = cfg!(target_os = "windows") && config.frameless_titlebar;
        set_active_theme(config.theme_preset);
        sync_egui_theme(egui_ctx, config.theme_preset);
        let initial_accent = resolve_accent(config.accent_mode, None);
        set_backdrop_effects_enabled(config.enable_backdrop_effects);
        glass_gl::set_shader_enabled(config.enable_liquid_glass_shader);
        let (imported_playlists, imported_playlists_read_only) = if migration_failed_read_only {
            (Vec::new(), true)
        } else {
            match load_imported_playlists(&cfg_path) {
                Ok(list) => (list, false),
                Err(_) => (Vec::new(), true),
            }
        };
        let cached_library = if has_saved_token {
            load_library_cache_at(&paths.library_cache_path, &cfg_path)
        } else {
            None
        };
        let mut initial_playlists = imported_playlists.clone();
        let (initial_user, initial_likes) = match cached_library {
            Some(cached) => {
                initial_playlists.extend(cached.playlists);
                (cached.user, cached.likes_tracks)
            }
            None => (None, Vec::new()),
        };
        let recent_history = load_recent_history(&cfg_path);
        let default_recent_tab = !recent_history.is_empty();
        let cfg_path_str = cfg_path.display().to_string();
        let data_dir_str = paths.data_dir.display().to_string();
        let cache_dir_str = cache_dir.display().to_string();
        let crash_log_path_str = crash_log_path.display().to_string();

        let initial_discord_id = config.discord_client_id.clone().unwrap_or_default();
        let initial_lyricsplus_mirror = config.lyricsplus_mirror.clone().unwrap_or_default();
        let initial_prev_window_size = config
            .window_size
            .and_then(crate::platform::window_geometry::sanitize_window_size)
            .unwrap_or(crate::platform::window_geometry::DEFAULT_WINDOW_SIZE);
        let initial_window_maximized = config.window_maximized;

        let mut app = Self {
            rt,
            egui_ctx: egui_ctx.clone(),
            paths,
            cfg_path,
            cfg_path_str,
            data_dir_str,
            cache_dir_str,
            crash_log_path_str,
            config,
            client,
            audio,
            headless,
            presence,
            artwork,
            waveform,
            media,
            tray,
            #[cfg(target_os = "windows")]
            taskbar,
            backdrop: DynamicBackdrop::new(),
            window_hidden,
            wake_ui,
            hide_requested: false,
            frameless,
            event_tx,
            event_rx,
            media_rx,
            tray_rx,
            active_tab: if has_saved_token {
                NavTab::Likes
            } else {
                NavTab::Search
            },
            settings_tab: SettingsTab::Audio,
            return_page: None,
            ui_zoom: 1.0,
            login_browser_tab: LoginBrowserTab::default(),
            show_token_plain: false,
            now_playing_open: false,
            user: initial_user,
            token_input: String::new(),
            eq_preset_name: String::new(),
            auth_busy: false,
            auth_error: None,
            oauth_waiting_url: None,
            oauth_waiting_host: None,
            oauth_cancel: Arc::new(AtomicBool::new(false)),
            oauth_flow_gen: 0,
            auth_session_gen: 0,
            profile_load_gen: 0,
            has_session_auth,
            web_boost_input: String::new(),
            web_boost_busy: false,
            web_boost_gen: 0,
            web_boost_error: None,
            discord_id_input: initial_discord_id,
            lyricsplus_mirror_input: initial_lyricsplus_mirror,
            loaded_script_fonts: 0,
            output_devices,
            output_devices_gen: 0,
            cache_bytes,
            cache_tracks,
            cache_stats_gen: 0,
            lyrics_cache_bytes: 0,
            lyrics_cache_tracks: 0,
            lyrics_cache_stats_gen: 0,
            pending_settings_trim_at: None,
            search_query: String::new(),
            search_mode: SearchMode::Tracks,
            search_gen: 0,
            search_tracks_query: String::new(),
            search_users_query: String::new(),
            search_results: Vec::new(),
            search_tracks_offset: 0,
            search_has_more: false,
            search_users: Vec::new(),
            search_users_has_more: false,
            search_busy: false,
            search_error: None,
            profile_view_open: false,
            active_profile: None,
            pending_profile_target: None,
            resolved_artist_alias: None,
            profile_tab: ProfileTab::Popular,
            profile_popular: Vec::new(),
            profile_popular_cleared: false,
            profile_tracks: Vec::new(),
            profile_tracks_next: None,
            profile_reposts: Vec::new(),
            profile_reposts_next: None,
            profile_reposts_loaded: false,
            profile_playlists: Vec::new(),
            profile_selected_playlist: None,
            profile_likes: Vec::new(),
            profile_likes_next: None,
            profile_likes_loaded: false,
            profile_busy: false,
            profile_tracks_busy: false,
            profile_reposts_busy: false,
            profile_likes_busy: false,
            profile_follow_busy: false,
            profile_error: None,
            likes_tracks: initial_likes,
            likes_rev: 0,
            likes_filter: String::new(),
            likes_filtered_cache: None,
            likes_next_href: None,
            likes_last_append_href: None,
            likes_empty_append_pages: 0,
            likes_busy: false,
            likes_error: None,
            playlists: initial_playlists,
            imported_playlists,
            imported_playlists_read_only,
            selected_playlist_id: None,
            pending_play_playlist_id: None,
            pending_playlist_removed: None,
            playlists_busy: false,
            playlists_error: None,
            discover_kind: "trending".to_string(),
            discover_genre: "all-music".to_string(),
            discover_tracks: Vec::new(),
            discover_playlists: Vec::new(),
            discover_system_shelves: Vec::new(),
            selected_discover_playlist: None,
            discover_busy: false,
            discover_inflight_key: None,
            mfy_inflight_id: None,
            discover_gen: 0,
            discover_rev: 0,
            discover_shelves_cache: None,
            mfy_gen: 0,
            discover_error: None,
            play_history_busy: false,
            feed_items: Vec::new(),
            feed_filter: crate::models::FeedFilter::All,
            feed_next_href: None,
            feed_busy: false,
            feed_gen: 0,
            feed_error: None,
            radio_busy: false,
            radio_gen: 0,
            show_lyrics: false,
            lyrics_smooth_pacing: false,
            lyrics: None,
            lyrics_busy: false,
            lyrics_gen: 0,
            lyrics_abort: None,
            lyrics_error: None,
            miniplayer_mode: false,
            miniplayer_layout: MiniplayerLayout::Card,
            prev_window_size: initial_prev_window_size,
            prev_window_pos: None,
            prev_window_maximized: initial_window_maximized,
            was_maximized_before_minimize: initial_window_maximized,
            miniplayer_pos: None,
            miniplayer_last_applied_pos: None,
            miniplayer_sync_grace_frames: 2,
            import_open: false,
            import_input: String::new(),
            import_name: String::new(),
            import_busy: false,
            import_gen: 0,
            import_cancel: Arc::new(AtomicBool::new(false)),
            import_progress: None,
            import_error: None,
            queue: initial_queue,
            queue_index: initial_queue_index,
            manual_queue_count: 0,
            recent_history,
            recent_history_rev: 0,
            removed_history_ids: Vec::new(),
            progress,
            progress_saver,
            restored_resume_secs,
            active_track_meta: None,
            last_progress_checkpoint: Instant::now(),
            last_checkpoint_pos_secs: 0.0,
            queue_drawer_open: false,
            queue_drawer_recent_tab: default_recent_tab,
            queue_page_recent_tab: default_recent_tab,
            quick_audio_open: false,
            cast_popover_open: false,
            bookmarks,
            bookmarks_open: false,
            bookmarks_ui: BookmarksPopoverState::default(),
            cast_scan_busy: false,
            cast_scan_gen: 0,
            cast_scan_cancel: Arc::new(AtomicBool::new(false)),
            cast_devices: Vec::new(),
            shortcuts_open: false,
            changelog_open: false,
            changelog_state: changelog_modal::ChangelogModalState::default(),
            reset_modal_open: false,
            data_purged_clean: false,
            migration_failed_read_only,
            pending_secret_service_reset: false,
            wrapped_write_epoch: Arc::new(AtomicU64::new(0)),
            lyrics_cache_epoch: Arc::new(AtomicU64::new(0)),
            url_resolve_busy: false,
            url_resolve_gen: 0,
            wrapped_export_busy: false,
            available_update: None,
            install_channel: detect_install_channel(),
            update_check_busy: false,
            update_status_msg: None,
            shuffle: false,
            pre_shuffle_queue: None,
            repeat: RepeatMode::Off,
            auto_skip_unplayable: false,
            consecutive_unplayable_skips: 0,
            current_quality: None,
            active_load_gen: 0,
            is_buffering: false,
            like_toggle_gens: HashMap::new(),
            next_like_toggle_gen: 0,
            confirmed_like_rev: 0,
            likes_native_paging_shifted: false,
            drag_seek_secs: None,
            right_drag_range: None,
            muted_restore: None,
            last_media_playing: None,
            last_tray_state: None,
            #[cfg(target_os = "windows")]
            last_taskbar_playing: None,
            accent_color: initial_accent,
            dominant_tint: initial_accent,
            bg_time: 0.0,
            last_frame_time: 0.0,
            hidden_list_since: None,
            hidden_list_evicted: false,
            post_paint_trim_requested: false,
            sidebar_animating: false,
            ui_animation_active: false,
            pending_sidebar_save: DeferredConfigSave::default(),
            config_save_lock: Arc::new(std::sync::Mutex::new(())),
            config_save_epoch: Arc::new(AtomicU64::new(0)),
            pending_bg_config_save: None,
            pending_clear_animations: false,
            pending_trim_after_motion: false,
            font_atlas_reclaim_armed: false,
            open_idle_trim: OpenIdleTrimSchedule::default(),
            had_overlay_open: false,
            last_user_input_at: Instant::now(),
            toast: None,
            secret_store_warned: false,
            token_pending_persist: false,
            explicit_quit: false,
            #[cfg(target_os = "macos")]
            macos_menu_installed: false,
        };

        let demo_mode =
            cfg!(feature = "demo-capture") && std::env::var_os("MOTLY_DEMO_VIEW").is_some();
        app.scan_loaded_scripts();
        if has_saved_token && !demo_mode {
            app.trigger_verify_auth();
        }
        if app.active_tab == NavTab::Discover && !demo_mode {
            app.trigger_discover();
        }

        #[allow(unused_mut)]
        let mut is_demo = false;
        #[cfg(feature = "demo-capture")]
        if let Some(d) = demo::build_demo(egui_ctx, &mut app.artwork) {
            is_demo = true;
            app.frameless = true;
            app.user = Some(d.user);
            app.likes_tracks = d.tracks.clone();
            app.playlists = d.playlists;
            app.discover_tracks = d.discover_tracks;
            app.discover_playlists = d.discover_playlists;
            app.discover_busy = false;
            app.discover_rev = app.discover_rev.wrapping_add(1);
            app.playlists_busy = false;
            app.recent_history = d.tracks.clone();
            app.recent_history_rev = app.recent_history_rev.wrapping_add(1);
            if let Some(prof) = d.profile {
                app.profile_view_open = true;
                app.active_profile = Some(prof);
                app.profile_popular = d.profile_popular.clone();
                app.profile_tracks = d.profile_popular;
                app.profile_playlists = d.profile_playlists;
            }
            app.queue = d.tracks;
            let q_idx = d.queue_index.min(app.queue.len().saturating_sub(1));
            app.queue_index = Some(q_idx);
            app.restored_resume_secs = None;
            app.active_tab = d.active_tab;
            app.settings_tab = d.settings_tab;
            app.now_playing_open = d.now_playing_open;
            app.show_lyrics = d.show_lyrics;
            app.lyrics = d.lyrics;
            app.import_open = d.import_open;
            app.import_name = d.import_name;
            app.import_input = d.import_input;
            app.quick_audio_open = d.quick_audio_open;
            app.queue_drawer_open = d.queue_drawer_open;
            app.queue_drawer_recent_tab = d.queue_drawer_recent_tab;
            app.queue_page_recent_tab = d.queue_page_recent_tab;
            app.shortcuts_open = d.shortcuts_open;
            app.current_quality = Some(d.quality);
            app.config.eq_enabled = d.eq_enabled;
            app.config.eq_gains = d.eq_gains;
            app.config.transition_mode = d.transition_mode;
            app.config.normalize_volume = d.normalize_volume;
            app.config.theme_preset = d.theme_preset;
            app.config.backdrop_style = d.backdrop_style;
            app.config.accent_mode = d.accent_mode;
            app.config.language = d.language;
            app.output_devices = d.output_devices;
            app.cache_bytes = d.cache_bytes;
            app.cache_tracks = d.cache_tracks;
            let cur_art_url = app.queue[q_idx].artwork_url.as_deref();
            let pal = app
                .artwork
                .palette_for(cur_art_url)
                .unwrap_or_else(crate::artwork::ArtworkPalette::idle);
            app.backdrop.snap_to(pal);
            app.dominant_tint = pal.dominant;
            app.accent_color =
                resolve_accent(app.config.accent_mode, app.artwork.accent_for(cur_art_url));
            set_active_theme(app.config.theme_preset);
            sync_egui_theme(egui_ctx, app.config.theme_preset);
        }

        if app.config.check_updates_on_startup && !is_demo {
            app.trigger_update_check(false);
        }
        if changelog_modal::should_auto_open_changelog(
            app.config.show_changelog_on_update,
            app.config.last_seen_version.as_deref(),
            is_demo,
        ) {
            app.changelog_state = changelog_modal::ChangelogModalState::for_post_update(
                app.config.last_seen_version.as_deref(),
            );
            app.changelog_open = true;
        }

        if !is_demo {
            let s = tr(app.config.language);
            if let MigrationOutcome::Failed { log_path, .. } = migration_outcome {
                app.show_toast(
                    egui_ctx,
                    ToastKind::Error,
                    format!("{} ({})", s.toast_migration_failed, log_path.display()),
                );
            } else if app.config.unreadable_secrets {
                app.show_toast(egui_ctx, ToastKind::Info, s.toast_unreadable_secrets);
            }
        }

        app
    }

    fn wake_ui_closure(&self) -> Arc<dyn Fn() + Send + Sync> {
        let ctx = self.egui_ctx.clone();
        let hidden = self.window_hidden.clone();
        Arc::new(move || {
            if !hidden.load(Ordering::Acquire) {
                ctx.request_repaint();
            }
        })
    }

    fn enable_shuffle_with_snapshot(&mut self, ctx: &egui::Context) {
        self.shuffle = true;
        if self.pre_shuffle_queue.is_none() && !self.queue.is_empty() {
            self.pre_shuffle_queue = Some(crate::queue::capture_pre_shuffle_queue(
                &self.queue,
                self.queue_index,
                self.manual_queue_count,
            ));
        }
        self.shuffle_upcoming_queue();
        let msg = tr(self.config.language).toast_queue_shuffled;
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    fn sync_headless(&self) {
        self.sync_headless_inner(self.window_hidden.load(Ordering::Acquire));
    }

    fn sync_headless_inner(&self, mirror_queue: bool) {
        let transitions_enabled =
            self.config.enable_transitions && self.config.transition_mode != TransitionMode::Off;
        if mirror_queue {
            self.headless.sync_from_ui(
                &self.queue,
                self.queue_index,
                self.manual_queue_count,
                self.repeat,
                self.shuffle,
                self.auto_skip_unplayable,
                self.consecutive_unplayable_skips,
                self.config.prefer_hq,
                self.config.audio_cache_limit_mb,
                transitions_enabled,
                self.active_load_gen,
                self.is_buffering,
                self.current_quality == Some(StreamQuality::Preview),
                self.config.artwork_mode == ArtworkMode::Off,
                self.config.enable_playback_progress,
            );
        }
        let hint = if transitions_enabled {
            compute_next_track_hint(
                &self.queue,
                self.queue_index,
                self.repeat,
                self.config.prefer_hq,
                self.config.audio_cache_limit_mb,
                &self.client,
            )
        } else {
            None
        };
        self.audio.set_next_track_hint(hint);
    }

    pub(super) fn cleanup_on_tab_leave(&mut self, prev_tab: NavTab, next_tab: NavTab) -> bool {
        let plan = plan_tab_leave_cleanup(prev_tab, next_tab);
        let mut freed_heavy = false;
        if plan.clear_animations_and_media_caches {
            // Bound `egui::AnimationManager` growth across scrolled virtualized track lists
            // without ever clearing animations mid-collapse (which would snap Sidebar hover
            // fades while closing after a tab click).
            if self.sidebar_animating {
                self.pending_clear_animations = true;
            } else {
                self.egui_ctx.clear_animations();
            }
            track_anim::clear();
            let active_art = self
                .current_track()
                .and_then(|t| t.artwork_url.as_deref().or(t.artist_avatar_url.as_deref()))
                .map(str::to_string);
            if self.artwork.evict_all_except_active(active_art.as_deref()) > 0 {
                freed_heavy = true;
            }
            self.waveform.clear();
            wave_card::clear_active_scrub(&self.egui_ctx);
        }
        if plan.clear_discover {
            self.clear_discover_state();
            freed_heavy = true;
        }
        if plan.clear_feed {
            self.clear_feed_state();
            freed_heavy = true;
        }
        if plan.clear_search {
            let had_results = !self.search_results.is_empty() || !self.search_users.is_empty();
            // Always bump `search_gen` & clear `search_busy` so an in-flight first-page
            // search response cannot populate `search_results` or keep the spinner running
            // after leaving the Search tab.
            self.clear_search_state();
            freed_heavy |= had_results;
        }
        if plan.clear_playlist_tracks {
            self.selected_playlist_id = None;
            if self.clear_cached_playlist_tracks(None) {
                freed_heavy = true;
            }
        }
        if plan.clear_output_devices {
            self.output_devices.clear();
            self.output_devices.shrink_to_fit();
        }
        if plan.clear_likes_filter {
            // Preserve `likes_tracks` pagination for large Likes libraries; drop only filter cache.
            self.likes_filtered_cache = None;
        }
        if plan.arm_font_atlas_reclaim {
            self.font_atlas_reclaim_armed = true;
        }
        freed_heavy
    }

    fn sync_presence(&self) {
        let snap = self.audio.snapshot();
        let track = if snap.has_track {
            self.current_track().cloned()
        } else {
            None
        };
        self.sync_presence_explicit(
            track.as_ref(),
            snap.is_playing,
            snap.position_secs,
            self.current_quality == Some(StreamQuality::Preview),
        );
    }

    fn sync_presence_explicit(
        &self,
        track: Option<&Track>,
        is_playing: bool,
        position_secs: f64,
        is_preview: bool,
    ) {
        self.presence.update_playback(
            track,
            is_playing,
            position_secs,
            is_preview,
            self.config.artwork_mode == ArtworkMode::Off,
        );
    }

    fn clear_search_state(&mut self) {
        self.search_gen = self.search_gen.wrapping_add(1);
        self.search_busy = false;
        self.search_error = None;
        self.search_has_more = false;
        self.search_users_has_more = false;
        self.search_tracks_query.clear();
        self.search_tracks_query.shrink_to_fit();
        self.search_users_query.clear();
        self.search_users_query.shrink_to_fit();
        self.search_results.clear();
        self.search_results.shrink_to_fit();
        self.search_tracks_offset = 0;
        self.search_users.clear();
        self.search_users.shrink_to_fit();
    }

    fn clear_profile_state(&mut self) {
        self.profile_load_gen = self.profile_load_gen.wrapping_add(1);
        self.profile_busy = false;
        self.profile_tracks_busy = false;
        self.profile_reposts_busy = false;
        self.profile_likes_busy = false;
        self.profile_follow_busy = false;
        self.profile_error = None;
        self.active_profile = None;
        self.pending_profile_target = None;
        self.resolved_artist_alias = None;
        self.profile_selected_playlist = None;
        self.profile_tracks_next = None;
        self.profile_reposts_next = None;
        self.profile_reposts_loaded = false;
        self.profile_likes_next = None;
        self.profile_likes_loaded = false;
        self.profile_popular.clear();
        self.profile_popular.shrink_to_fit();
        self.profile_popular_cleared = false;
        self.profile_tracks.clear();
        self.profile_tracks.shrink_to_fit();
        self.profile_reposts.clear();
        self.profile_reposts.shrink_to_fit();
        self.profile_playlists.clear();
        self.profile_playlists.shrink_to_fit();
        self.profile_likes.clear();
        self.profile_likes.shrink_to_fit();
    }

    fn clear_recent_history(&mut self) {
        let cleared = std::mem::take(&mut self.recent_history);
        for t in cleared {
            self.remember_removed_history_id(t.id);
        }
        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
        if self.migration_failed_read_only {
            return;
        }
        let _ = save_recent_history(&self.cfg_path, &self.recent_history);
        let cfg_path = self.cfg_path.clone();
        self.rt.spawn_blocking(move || {
            crate::wrapped::clear_wrapped_stats(&cfg_path);
        });
    }

    /// Releases tracks of non-imported SoundCloud playlists (optionally keeping one open
    /// playlist by ID) so closing a playlist or leaving Playlists frees track buffers cleanly.
    pub(super) fn clear_cached_playlist_tracks(&mut self, keep_playlist_id: Option<u64>) -> bool {
        evict_non_imported_playlist_tracks(
            &mut self.playlists,
            &self.imported_playlists,
            keep_playlist_id,
        ) > 0
    }

    /// Releases tracks of older SoundCloud playlists when opening a new playlist, keeping at most
    /// the most recently opened playlist in RAM (plus locally imported playlists) so Back/re-open
    /// stays instant while browsing multiple playlists never accumulates stale track buffers.
    pub(super) fn retain_single_cached_playlist(&mut self, keep_playlist_id: u64) {
        let _ = self.clear_cached_playlist_tracks(Some(keep_playlist_id));
    }

    fn release_idle_ui_resources(&mut self, ctx: &egui::Context) {
        self.quick_audio_open = false;
        self.queue_drawer_open = false;
        self.close_cast_popover();
        self.close_bookmarks_popover();
        self.shortcuts_open = false;
        self.changelog_open = false;
        self.reset_modal_open = false;
        self.update_status_msg = None;
        self.toast = None;
        self.likes_filtered_cache = None;
        self.discover_shelves_cache = None;
        self.pending_playlist_removed = None;
        self.lyrics_smooth_pacing = false;
        self.hidden_list_since = None;
        self.hidden_list_evicted = false;
        self.post_paint_trim_requested = false;
        self.sidebar_animating = false;
        self.ui_animation_active = false;
        self.pending_clear_animations = false;
        self.pending_trim_after_motion = false;
        self.font_atlas_reclaim_armed = false;
        self.open_idle_trim.clear();
        self.had_overlay_open = false;
        self.pending_settings_trim_at = None;
        self.output_devices.clear();
        self.output_devices.shrink_to_fit();
        self.artwork.release_gpu_textures();
        self.waveform.clear();
        wave_card::clear_active_scrub(ctx);
        self.backdrop.release_texture();
        icons::clear_icon_cache(ctx);
        display_text::clear_wrapped_text_cache(ctx);
        self.reset_lyrics_state();
        lyrics_view::clear_lyrics_cache(ctx);
        ctx.clear_animations();
        track_anim::clear();
        reset_fonts_for_sleep(ctx, &mut self.loaded_script_fonts);
        crate::platform::secrets::release_cached_store();
        if !self.profile_view_open {
            self.clear_profile_state();
        }
        if self.active_tab != NavTab::Search {
            self.clear_search_state();
        }
        if self.active_tab != NavTab::Discover {
            self.clear_discover_state();
        }
        // Always release Following Feed buffer on tray/minimize idle (zero background RAM).
        self.clear_feed_state();
        let _ = self.clear_cached_playlist_tracks(self.selected_playlist_id);
    }

    fn forward_pending_tray_actions(&mut self) {
        if forward_pending_tray_playback_actions(&self.tray_rx, &self.headless.tx) {
            self.explicit_quit = true;
        }
    }

    fn park_in_headless_tray_state(&mut self, ctx: &egui::Context) {
        self.forward_pending_tray_actions();
        self.release_idle_ui_resources(ctx);
        if let Some(ref tray) = self.tray {
            tray.hide_now();
        }
    }

    fn restore_visible_ui(&mut self) {
        self.hide_requested = false;
        // Skip geometry snapshotting for the first 2 frames after restore/recreate so
        // Wayland `xdg_toplevel.configure` (and DWM/AppKit unminimize bounds) settle
        // before `track_window_geometry` updates `prev_window_size` / maximized state.
        self.miniplayer_sync_grace_frames = self.miniplayer_sync_grace_frames.max(2);
        self.audio.wake_for_ui_restore();
        self.headless.release_queue_if_visible();
        if let Some(ref tray) = self.tray {
            tray.mark_shown();
        }
        restore_ui_fonts(
            &self.egui_ctx,
            self.loaded_script_fonts,
            self.config.language.prefers_chinese_font(),
        );
        self.scan_loaded_scripts();
        if let Some(art_url) = self
            .current_track()
            .and_then(|t| t.artwork_url.as_deref().or(t.artist_avatar_url.as_deref()))
            .map(str::to_string)
        {
            self.artwork.prefetch_active_on_restore(
                &self.egui_ctx,
                &art_url,
                self.now_playing_open,
            );
        }
        self.ensure_visible_lyrics_loaded();
    }

    fn show_toast(&mut self, ctx: &egui::Context, kind: ToastKind, msg: impl Into<String>) {
        self.toast = Some(Toast {
            message: msg.into(),
            kind,
            created_at: ctx.input(|i| i.time),
        });
    }

    pub(super) fn is_config_read_only(&self) -> bool {
        self.migration_failed_read_only || self.config.is_read_only_for(&self.cfg_path)
    }

    fn save_config(&mut self) {
        if self.migration_failed_read_only {
            let ctx = self.egui_ctx.clone();
            let msg = tr(self.config.language).toast_migration_failed;
            self.show_toast(&ctx, ToastKind::Error, msg);
            return;
        }
        self.data_purged_clean = false;
        let ctx = self.egui_ctx.clone();
        let signed_in = self.config.oauth_token.is_some() || self.config.oauth_session_id.is_some();
        let save_res = {
            let _save_guard = self
                .config_save_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.config_save_epoch.fetch_add(1, Ordering::AcqRel);
            self.pending_bg_config_save = None;
            self.config
                .save_to_with_mode(&self.cfg_path, self.paths.mode)
        };
        match save_res {
            Ok(None) => {
                // Clean save: credentials and latest sidebar state persisted.
                self.pending_sidebar_save.clear();
                self.secret_store_warned = false;
            }
            Ok(Some(_warning)) => {
                // Config file was written; only credentials could not be protected
                // (no Secret Service). Warn once, not on every subsequent save.
                self.pending_sidebar_save.clear();
                if signed_in && !self.secret_store_warned {
                    self.secret_store_warned = true;
                    let s = tr(self.config.language);
                    self.show_toast(&ctx, ToastKind::Error, s.toast_secrets_unavailable);
                }
            }
            Err(err) => {
                let msg = format!(
                    "{} ({err})",
                    tr(self.config.language).toast_config_save_failed
                );
                self.show_toast(&ctx, ToastKind::Error, msg);
            }
        }
    }

    fn current_track(&self) -> Option<&Track> {
        self.queue_index.and_then(|idx| self.queue.get(idx))
    }

    fn current_play_track_request(&self) -> Option<PlayTrackRequest> {
        self.current_track().map(|track| PlayTrackRequest {
            track_id: track.id,
            duration_hint_ms: track.duration_ms,
            prefer_hq: self.config.prefer_hq,
            cache_limit_mb: self.config.audio_cache_limit_mb,
            title: track.title.clone(),
            artist: track.artist.clone(),
            artwork_url: track.artwork_url.clone(),
            start_offset_secs: 0.0,
        })
    }

    fn start_cast_scan(&mut self) {
        if !self.config.enable_wifi_cast {
            return;
        }
        self.cast_scan_cancel.store(true, Ordering::Release);
        self.cast_scan_gen = self.cast_scan_gen.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cast_scan_cancel = cancel.clone();
        self.cast_scan_busy = true;
        CastManager::discover_devices(
            &self.rt,
            cancel,
            self.cast_scan_gen,
            self.event_tx.clone(),
            self.wake_ui.clone(),
        );
    }

    fn cancel_cast_scan(&mut self) {
        self.cast_scan_cancel.store(true, Ordering::Release);
        self.cast_scan_busy = false;
    }

    fn close_cast_popover(&mut self) {
        self.cast_popover_open = false;
        self.cancel_cast_scan();
        if !self.audio.is_casting() {
            self.cast_devices.clear();
            self.cast_devices.shrink_to_fit();
        }
    }

    fn close_bookmarks_popover(&mut self) {
        self.bookmarks_open = false;
        self.right_drag_range = None;
        self.bookmarks_ui.clear_transient();
    }

    fn dismiss_changelog_modal(&mut self) {
        self.changelog_open = false;
        if self.config.last_seen_version.as_deref()
            != Some(changelog_modal::EFFECTIVE_RELEASE_STAMP)
        {
            self.config.last_seen_version =
                Some(changelog_modal::EFFECTIVE_RELEASE_STAMP.to_string());
            self.save_config();
        }
    }

    fn open_bookmarks_popover(&mut self, secs: f64, end_secs: Option<f64>, anchor_x: Option<f32>) {
        self.bookmarks_open = true;
        self.bookmarks_ui.open_at(secs, end_secs, anchor_x);
        self.quick_audio_open = false;
        self.queue_drawer_open = false;
        self.close_cast_popover();
    }

    fn import_bookmarks_text(
        &mut self,
        ctx: &egui::Context,
        track_id: u64,
        duration_secs: Option<f64>,
        raw: &str,
    ) {
        let count = self
            .bookmarks
            .import_tracklist(track_id, raw, duration_secs);
        if count > 0 {
            if !self.migration_failed_read_only {
                self.data_purged_clean = false;
                let _ = self.bookmarks.save(&self.cfg_path);
            }
            let msg = bookmarks_imported_toast(self.config.language, count);
            self.show_toast(ctx, ToastKind::Success, msg);
        } else {
            let msg = tr(self.config.language).bookmarks_toast_none_parsed;
            self.show_toast(ctx, ToastKind::Info, msg);
        }
    }

    fn seek_to(&mut self, secs: f64, is_playing: bool) {
        let clamped = secs.max(0.0);
        let snap = self.audio.snapshot();
        if !snap.has_track && self.restored_resume_secs.is_some() {
            if let Some(track) = self.current_track().cloned() {
                let dur = track.duration_ms as f64 / 1000.0;
                let target = if dur > 0.0 { clamped.min(dur) } else { clamped };
                self.restored_resume_secs = (target >= MIN_SAVE_POSITION_SECS).then_some(target);
                self.persist_track_progress(Some(track), target, dur, false, true, false);
            }
            return;
        }
        self.audio.seek_async(self.client.clone(), clamped);
        self.media.set_playback(is_playing, clamped);
        let track = self.current_track().cloned();
        let is_preview = self.current_quality == Some(StreamQuality::Preview);
        self.sync_presence_explicit(track.as_ref(), is_playing, clamped, is_preview);
        self.last_checkpoint_pos_secs = clamped;
        self.persist_current_progress(clamped, snap.duration_secs, false, true, false);
    }

    fn persist_track_progress(
        &mut self,
        track_opt: Option<Track>,
        pos_secs: f64,
        dur_secs: f64,
        mark_done: bool,
        explicit_reset_if_zero: bool,
        durable_fsync: bool,
    ) {
        if !self.config.enable_playback_progress {
            return;
        }
        let is_preview = self.current_quality == Some(StreamQuality::Preview);
        let Some((track_id, effective_dur, session_track)) = track_opt
            .map(|t| {
                let d = if dur_secs > 1.0 {
                    dur_secs
                } else {
                    t.duration_ms as f64 / 1000.0
                };
                (t.id, d, Some(t))
            })
            .or_else(|| {
                self.active_track_meta
                    .map(|(id, d)| (id, if dur_secs > 1.0 { dur_secs } else { d }, None))
            })
        else {
            return;
        };

        let bytes_to_save = {
            let mut store = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            let changed = if mark_done {
                store.mark_completed(track_id, effective_dur)
            } else if explicit_reset_if_zero && pos_secs < MIN_SAVE_POSITION_SECS {
                store.reset_position(track_id)
            } else {
                store.record_position(track_id, pos_secs, effective_dur, is_preview)
            };
            if let Some(tr) = session_track {
                store.set_last_session(Some(tr), if mark_done { 0.0 } else { pos_secs });
            }
            if changed || mark_done || durable_fsync {
                store.serialize_bytes().ok()
            } else {
                None
            }
        };
        if let Some(bytes) = bytes_to_save {
            if self.migration_failed_read_only {
                return;
            }
            self.data_purged_clean = false;
            self.progress_saver.resume_writes();
            self.progress_saver
                .schedule(&self.rt, self.cfg_path.clone(), bytes, durable_fsync);
        }
    }

    fn persist_current_progress(
        &mut self,
        pos_secs: f64,
        dur_secs: f64,
        mark_done: bool,
        explicit_reset_if_zero: bool,
        durable_fsync: bool,
    ) {
        let track = self.current_track().cloned();
        self.persist_track_progress(
            track,
            pos_secs,
            dur_secs,
            mark_done,
            explicit_reset_if_zero,
            durable_fsync,
        );
    }

    fn flush_progress_sync_on_exit(&mut self) {
        if self.data_purged_clean
            || self.migration_failed_read_only
            || !self.config.enable_playback_progress
        {
            return;
        }
        let snap = self.audio.snapshot();
        let is_preview = self.current_quality == Some(StreamQuality::Preview);
        let cur_track = self.current_track().cloned();
        let pos_secs = if snap.has_track {
            snap.position_secs
        } else {
            self.restored_resume_secs.unwrap_or(0.0)
        };
        let mut store = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        if snap.has_track {
            if let Some((tid, hint_dur)) = self.active_track_meta.or_else(|| {
                cur_track
                    .as_ref()
                    .map(|t| (t.id, t.duration_ms as f64 / 1000.0))
            }) {
                let dur = if snap.duration_secs > 1.0 {
                    snap.duration_secs
                } else {
                    hint_dur
                };
                store.record_position(tid, snap.position_secs, dur, is_preview);
            }
        }
        if let Some(tr) = cur_track {
            store.set_last_session(Some(tr), pos_secs);
        }
        let _ = store.save_sync(&self.cfg_path);
    }

    fn apply_feature_flags(&mut self, ctx: &egui::Context, window: &Window, trim_os_memory: bool) {
        set_backdrop_effects_enabled(self.config.enable_backdrop_effects);
        glass_gl::set_shader_enabled(self.config.enable_liquid_glass_shader);
        if !self.config.enable_backdrop_effects {
            self.backdrop.release_texture();
        }

        self.artwork.set_mode(self.config.artwork_mode);
        self.media
            .set_allow_cover_url(self.config.artwork_mode != ArtworkMode::Off);
        if self.config.artwork_mode == ArtworkMode::Off {
            if let Some(track) = self.current_track().cloned() {
                let snap = self.audio.snapshot();
                self.media
                    .set_metadata(&track.title, &track.artist, snap.duration_secs, None);
                if snap.has_track {
                    self.media.set_playback(snap.is_playing, snap.position_secs);
                }
            }
        } else {
            if let Some(url) = self
                .current_track()
                .and_then(|t| t.artwork_url.as_deref())
                .map(str::to_string)
            {
                self.artwork.get_or_request_active_thumb(ctx, &url);
                if self.now_playing_open || self.config.artwork_mode == ArtworkMode::NowPlayingOnly
                {
                    self.artwork.get_or_request_hero(ctx, &url);
                }
            }
        }

        if !self.config.enable_cjk_fonts {
            let req = self.config.language.required_script_mask();
            if req == 0 {
                reset_heavy_script_fonts(ctx, &mut self.loaded_script_fonts);
            } else {
                sync_script_fonts(
                    ctx,
                    &mut self.loaded_script_fonts,
                    req,
                    self.config.language.prefers_chinese_font(),
                );
            }
        } else {
            self.scan_loaded_scripts();
        }

        if !self.config.enable_discover {
            self.clear_discover_state();
            if self.active_tab == NavTab::Discover {
                self.active_tab = if self.user.is_some() {
                    NavTab::Likes
                } else {
                    NavTab::Search
                };
            }
        }

        if !self.config.enable_following_feed {
            self.clear_feed_state();
            if self.active_tab == NavTab::Following {
                self.active_tab = if self.user.is_some() {
                    NavTab::Likes
                } else {
                    NavTab::Search
                };
            }
        }

        if !self.config.enable_radio {
            self.radio_gen = self.radio_gen.wrapping_add(1);
            self.radio_busy = false;
        }

        if !self.config.enable_playback_progress {
            self.progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.restored_resume_secs = None;
        } else {
            let mut store = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            if store.is_empty() && store.last_session().is_none() {
                *store = PlaybackProgressStore::load(&self.cfg_path);
            }
        }

        if !self.config.enable_bookmarks {
            self.close_bookmarks_popover();
            self.bookmarks.clear_memory();
        } else if self.bookmarks.is_empty() {
            self.bookmarks = BookmarkStore::load(&self.cfg_path);
        }

        if !self.config.enable_lyrics {
            self.reset_lyrics_state();
            self.show_lyrics = false;
        }

        if self.config.enable_eq {
            self.audio.set_eq(
                self.config.eq_enabled,
                &self.config.eq_gains,
                self.config.eq_no_clip,
            );
        } else {
            let flat = [0.0f32; 10];
            self.audio.set_eq(false, &flat, false);
        }

        if self.config.enable_bass_boost {
            self.audio.set_bass_boost(&self.config.bass_boost);
        } else {
            self.audio.disable_bass_boost();
        }

        if self.config.enable_space_reverb {
            self.audio.set_space_reverb(&self.config.space_reverb);
        } else {
            self.config.space_reverb.freeze = false;
            self.audio.disable_space_reverb();
        }

        if !self.config.enable_eq
            && !self.config.enable_bass_boost
            && !self.config.enable_space_reverb
            && self.active_tab == NavTab::Settings
            && self.settings_tab == SettingsTab::Equalizer
        {
            self.settings_tab = SettingsTab::Audio;
        }
        if !self.config.enable_lyrics
            && self.active_tab == NavTab::Settings
            && self.settings_tab == SettingsTab::Lyrics
        {
            self.settings_tab = SettingsTab::Audio;
        }

        if self.config.enable_speed_pitch {
            self.audio.set_speed(self.config.playback_speed);
            self.audio.set_pitch_semitones(self.config.playback_pitch);
        } else {
            self.audio.set_speed(1.0);
            self.audio.set_pitch_semitones(0.0);
        }

        if self.config.enable_transitions {
            self.audio
                .set_transition_config(self.config.transition_mode, self.config.transition_secs);
        } else {
            self.audio
                .set_transition_config(TransitionMode::Off, self.config.transition_secs);
        }

        self.audio
            .set_normalize_volume(self.config.enable_normalization && self.config.normalize_volume);

        if !self.config.enable_miniplayer && self.miniplayer_mode {
            self.toggle_miniplayer(ctx, window);
        }

        if !self.config.enable_playlist_import {
            self.import_cancel.store(true, Ordering::Release);
            self.import_gen = self.import_gen.wrapping_add(1);
            self.import_open = false;
            self.import_busy = false;
            self.import_progress = None;
            self.import_error = None;
            self.import_input.clear();
            self.import_input.shrink_to_fit();
            self.import_name.clear();
            self.import_name.shrink_to_fit();
        }

        if !self.config.enable_wifi_cast {
            if self.audio.is_casting() {
                self.audio.disconnect_cast(None, None);
            }
            self.close_cast_popover();
            self.cast_devices.clear();
            self.cast_devices.shrink_to_fit();
        }

        self.presence.sync_config(&self.config);
        self.sync_headless();

        if trim_os_memory {
            // Defer OS memory trim until after the 180ms toggle-switch spring animation finishes
            // so flipping Performance toggles glides smoothly at 60fps without a mid-frame stall.
            self.pending_settings_trim_at = Some(Instant::now() + Duration::from_millis(320));
        }
    }

    pub(super) fn trigger_output_devices_refresh(&mut self) {
        self.output_devices_gen = self.output_devices_gen.wrapping_add(1);
        let gen = self.output_devices_gen;
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn_blocking(move || {
            let devices = list_output_devices();
            let _ = tx.send(AppEvent::OutputDevicesLoaded { gen, devices });
            wake();
        });
    }

    pub(super) fn trigger_cache_stats_refresh(&mut self) {
        self.cache_stats_gen = self.cache_stats_gen.wrapping_add(1);
        let gen = self.cache_stats_gen;
        let audio = self.audio.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn_blocking(move || {
            let (bytes, tracks) = audio.cache_stats();
            let _ = tx.send(AppEvent::CacheStatsLoaded { gen, bytes, tracks });
            wake();
        });
    }

    fn reload_lyrics_for_source_change(&mut self, ctx: &egui::Context) {
        self.reset_lyrics_state();
        reset_provider(LyricsProviderId::LyricsPlus);
        quiesce_and_drain_lyrics_cache_writes(&self.lyrics_cache_epoch);
        lyrics_view::clear_lyrics_cache(ctx);
        self.ensure_visible_lyrics_loaded();
    }

    pub(super) fn trigger_lyrics_cache_stats_refresh(&mut self) {
        self.lyrics_cache_stats_gen = self.lyrics_cache_stats_gen.wrapping_add(1);
        let gen = self.lyrics_cache_stats_gen;
        let dir = self.paths.lyrics_cache_dir.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn_blocking(move || {
            let (bytes, tracks) = lyrics_cache_stats(&dir);
            let _ = tx.send(AppEvent::LyricsCacheStatsLoaded { gen, bytes, tracks });
            wake();
        });
    }

    fn compute_needed_script_mask(&self) -> u8 {
        let mut mask = self.config.language.required_script_mask();
        if !self.config.enable_cjk_fonts {
            return mask;
        }
        for t in self
            .queue
            .iter()
            .chain(self.recent_history.iter())
            .chain(self.likes_tracks.iter())
            .chain(self.discover_tracks.iter())
            .chain(self.feed_items.iter().map(|it| &it.track))
            .chain(self.search_results.iter())
        {
            mask |= detect_script_mask(&t.title) | detect_script_mask(&t.artist);
        }
        for pl in &self.playlists {
            mask |= detect_script_mask(&pl.title) | detect_script_mask(&pl.creator);
        }
        for u in &self.search_users {
            mask |= detect_script_mask(&u.username) | detect_script_mask(&u.full_name);
        }
        if let Some(ref lyr) = self.lyrics {
            for line in &lyr.synced {
                mask |= detect_script_mask(&line.text);
            }
            if let Some(ref plain) = lyr.plain {
                mask |= detect_script_mask(plain);
            }
        }
        mask
    }

    fn sync_language_fonts(&mut self, ctx: &egui::Context) {
        let target = self.compute_needed_script_mask();
        sync_script_fonts(
            ctx,
            &mut self.loaded_script_fonts,
            target,
            self.config.language.prefers_chinese_font(),
        );
        ctx.clear_animations();
        crate::platform::trim_process_memory();
    }

    fn scan_loaded_scripts(&mut self) {
        let ui_req = self.config.language.required_script_mask();
        let prefer_cn = self.config.language.prefers_chinese_font();
        if !self.config.enable_cjk_fonts {
            if ui_req != 0 {
                ensure_script_fonts(
                    &self.egui_ctx,
                    &mut self.loaded_script_fonts,
                    ui_req,
                    prefer_cn,
                );
            }
            return;
        }
        if self.loaded_script_fonts == crate::ui::theme::ALL_SCRIPT_MASKS {
            return;
        }
        let mask = self.compute_needed_script_mask();
        ensure_script_fonts(
            &self.egui_ctx,
            &mut self.loaded_script_fonts,
            mask,
            prefer_cn,
        );
    }

    fn scan_tracks_scripts(&mut self, tracks: &[Track]) {
        if !self.config.enable_cjk_fonts {
            return;
        }
        let mut mask = 0u8;
        for t in tracks {
            mask |= detect_script_mask(&t.title) | detect_script_mask(&t.artist);
        }
        ensure_script_fonts(
            &self.egui_ctx,
            &mut self.loaded_script_fonts,
            mask,
            self.config.language.prefers_chinese_font(),
        );
    }

    fn scan_playlists_scripts(&mut self, pls: &[Playlist]) {
        if !self.config.enable_cjk_fonts {
            return;
        }
        let mut mask = 0u8;
        for pl in pls {
            mask |= detect_script_mask(&pl.title) | detect_script_mask(&pl.creator);
            for t in &pl.tracks {
                mask |= detect_script_mask(&t.title) | detect_script_mask(&t.artist);
            }
        }
        ensure_script_fonts(
            &self.egui_ctx,
            &mut self.loaded_script_fonts,
            mask,
            self.config.language.prefers_chinese_font(),
        );
    }

    fn scan_users_scripts(&mut self, users: &[UserProfile]) {
        if !self.config.enable_cjk_fonts {
            return;
        }
        let mut mask = 0u8;
        for u in users {
            mask |= detect_script_mask(&u.username) | detect_script_mask(&u.full_name);
        }
        ensure_script_fonts(
            &self.egui_ctx,
            &mut self.loaded_script_fonts,
            mask,
            self.config.language.prefers_chinese_font(),
        );
    }

    fn scan_lyrics_scripts(&mut self, lyr: &TrackLyrics) {
        if !self.config.enable_cjk_fonts {
            return;
        }
        let mut mask = 0u8;
        for line in &lyr.synced {
            mask |= detect_script_mask(&line.text);
        }
        if let Some(ref plain) = lyr.plain {
            mask |= detect_script_mask(plain);
        }
        ensure_script_fonts(
            &self.egui_ctx,
            &mut self.loaded_script_fonts,
            mask,
            self.config.language.prefers_chinese_font(),
        );
    }
}

impl NativeApp for MotlyApp {
    fn take_hide_request(&mut self) -> bool {
        std::mem::take(&mut self.hide_requested)
    }

    fn should_close_to_tray(&self) -> bool {
        self.config.close_to_tray && self.tray.as_ref().is_some_and(TrayController::is_available)
    }

    fn explicit_quit_requested(&self) -> bool {
        self.explicit_quit || self.tray.as_ref().is_some_and(|t| t.quit_requested())
    }

    fn on_hide_to_tray(&mut self, ctx: &egui::Context, window: &Window) {
        // Capture the latest live window size/maximized state before a Wayland
        // windowless tray teardown drops the native surface.
        self.snapshot_normal_window_geometry(window);
        if !self.data_purged_clean
            && !self.is_config_read_only()
            && !self.token_pending_persist
            && self.pending_sidebar_save.take_pending_for_flush()
        {
            self.save_config();
        }
        let snap = self.audio.snapshot();
        if snap.has_track {
            self.persist_current_progress(
                snap.position_secs,
                snap.duration_secs,
                false,
                false,
                false,
            );
        }
        self.park_in_headless_tray_state(ctx);
    }

    fn on_restore_from_tray(&mut self) {
        self.restore_visible_ui();
    }

    fn on_minimize_to_taskbar(&mut self, ctx: &egui::Context, window: &Window) {
        self.snapshot_normal_window_geometry(window);
        self.forward_pending_tray_actions();
        if !self.data_purged_clean
            && !self.is_config_read_only()
            && !self.token_pending_persist
            && self.pending_sidebar_save.take_pending_for_flush()
        {
            self.save_config();
        }
        self.release_idle_ui_resources(ctx);
        if let Some(ref tray) = self.tray {
            tray.mark_minimized();
        }
    }

    fn on_restore_from_minimize(&mut self) {
        self.restore_visible_ui();
    }

    fn forward_pending_tray_actions_while_hidden(&mut self) {
        self.forward_pending_tray_actions();
    }

    fn on_headless_tray_sync(&mut self, track: Option<(&str, &str)>, playing: bool) {
        self.last_media_playing = Some(playing);
        if let Some(ref tray) = self.tray {
            tray.update_now_playing(track, playing);
        }
        #[cfg(target_os = "windows")]
        if let Some(ref tb) = self.taskbar {
            self.last_taskbar_playing = Some(playing);
            tb.set_playing(playing);
        }
    }

    fn is_background_playback_active(&self) -> bool {
        self.audio.is_background_playback_active()
    }

    fn sync_headless_for_sleep(&self) {
        self.sync_headless_inner(true);
    }

    fn wants_smooth_lyrics_pacing(&self) -> bool {
        self.lyrics_smooth_pacing
    }

    fn wants_smooth_ui_animation(&self) -> bool {
        self.ui_animation_active
    }

    fn take_post_paint_trim_request(&mut self) -> bool {
        if self.lyrics_smooth_pacing || self.ui_animation_active {
            if self.post_paint_trim_requested {
                self.post_paint_trim_requested = false;
                self.pending_trim_after_motion = true;
            }
            return false;
        }
        std::mem::replace(&mut self.post_paint_trim_requested, false)
    }

    fn attach_hidden_trim(&mut self, notify: crate::platform::HiddenTrimFn) {
        self.audio.attach_hidden_trim(notify);
    }

    fn is_miniplayer_active(&self) -> bool {
        self.miniplayer_mode
    }

    fn recreate_min_inner_size(&self) -> Option<[f32; 2]> {
        if !self.miniplayer_mode {
            return None;
        }
        let show_mini_lyrics = self.config.enable_lyrics && self.config.miniplayer_show_lyrics;
        let (min_sz, _) = self
            .miniplayer_layout
            .window_sizes_with_lyrics(show_mini_lyrics);
        Some([min_sz.x, min_sz.y])
    }

    fn recreate_normal_inner_size(&self) -> Option<[f32; 2]> {
        Some(self.prev_window_size)
    }

    fn on_before_window_recreate(&mut self, ctx: &egui::Context, live_window: Option<&Window>) {
        if let Some(window) = live_window {
            self.snapshot_normal_window_geometry(window);
        }
        self.artwork.release_gpu_textures();
        self.backdrop.release_texture();
        icons::clear_icon_cache(ctx);
    }

    fn on_windowless_recreate_failed(&mut self, ctx: &egui::Context) {
        self.park_in_headless_tray_state(ctx);
    }

    fn on_exit(&mut self, window: Option<&Window>) {
        if !self.data_purged_clean && !self.migration_failed_read_only {
            if !self.is_config_read_only() {
                self.persist_window_geometry_on_exit(window);
                let has_unfinished_bg_save = self
                    .pending_bg_config_save
                    .take()
                    .is_some_and(|handle| !handle.is_finished());
                let needs_flush =
                    self.pending_sidebar_save.take_pending_for_flush() || has_unfinished_bg_save;
                if !self.token_pending_persist && needs_flush {
                    // Synchronous `save_config()` acquires `config_save_lock`, invalidates any
                    // not-yet-started queued background save, and durably persists the latest state.
                    self.save_config();
                } else {
                    self.fence_background_config_saves();
                }
            }
            self.flush_progress_sync_on_exit();
        }
        self.presence.shutdown();
        self.audio.stop();
        #[cfg(target_os = "macos")]
        crate::platform::macos_app::set_playback_activity(false);
    }

    fn update(&mut self, ctx: &egui::Context, window: &Window) {
        if self.window_hidden.load(Ordering::Acquire) {
            return;
        }
        let _font_atlas_sync = theme::begin_frame_font_atlas_sync(ctx);
        track_anim::begin_frame();
        spring::begin_frame();
        self.sidebar_animating = false;
        self.track_window_geometry(window);

        // macOS: AppKit throws if the main menu is replaced while it is still
        // inside `applicationDidFinishLaunching`, so the Window menu is added on
        // the first painted frame instead of from the constructor.
        #[cfg(target_os = "macos")]
        if !self.macos_menu_installed {
            self.macos_menu_installed = true;
            crate::platform::macos_app::install_window_menu();
        }

        let now = ctx.input(|i| i.time);
        let window_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if !window_focused {
            wave_card::clear_active_scrub(ctx);
        }
        self.drain_events(ctx);
        if self.hide_requested || self.explicit_quit_requested() {
            return;
        }
        let saw_user_input = ctx.input(|i| {
            i.events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Touch { .. }
                )
            })
        });
        if saw_user_input {
            self.last_user_input_at = Instant::now();
        }
        self.artwork.begin_frame();
        if self.artwork.drain_ready(ctx) > 0 {
            self.open_idle_trim.note_activity(Instant::now());
        }
        if self.config.track_layout == TrackLayout::Wave && self.waveform.poll(ctx) > 0 {
            self.open_idle_trim.note_activity(Instant::now());
        }

        let mut snap = self.audio.snapshot();
        #[cfg(feature = "demo-capture")]
        if let Some(d_snap) = demo::demo_snap_fields() {
            if !snap.has_track {
                snap.has_track = true;
                snap.is_playing = true;
                snap.position_secs = d_snap.position_secs;
                snap.duration_secs = d_snap.duration_secs;
                snap.automix_badge = d_snap.automix_badge;
                snap.ab_loop = d_snap.ab_loop;
                snap.sleep_timer = d_snap.sleep_timer;
            }
        }
        let current_track_cloned = self.current_track().cloned();
        if !snap.has_track {
            if let (Some(resume_s), Some(tr)) = (self.restored_resume_secs, &current_track_cloned) {
                snap.position_secs = resume_s;
                snap.duration_secs = tr.duration_ms as f64 / 1000.0;
            }
        } else if self.config.enable_playback_progress
            && snap.is_playing
            && self.last_progress_checkpoint.elapsed()
                >= Duration::from_secs(PERIODIC_CHECKPOINT_SECS)
        {
            self.last_progress_checkpoint = Instant::now();
            if (snap.position_secs - self.last_checkpoint_pos_secs).abs()
                >= PERIODIC_CHECKPOINT_MIN_DELTA_SECS
            {
                self.last_checkpoint_pos_secs = snap.position_secs;
                self.persist_current_progress(
                    snap.position_secs,
                    snap.duration_secs,
                    false,
                    false,
                    false,
                );
            }
        }
        let _frame_progress_guard = FrameProgressGuard::enter(
            self.config
                .enable_playback_progress
                .then(|| self.progress.clone()),
        );
        let _frame_like_guard =
            FrameLikeOverlayGuard::enter(self.user.as_ref().map(|u| u.id), &self.like_toggle_gens);

        if snap.has_track && self.last_media_playing != Some(snap.is_playing) {
            self.last_media_playing = Some(snap.is_playing);
            self.media.set_playback(snap.is_playing, snap.position_secs);
        }
        if let Some(ref tray) = self.tray {
            let cur_id = current_track_cloned.as_ref().map(|t| t.id);
            if self.last_tray_state != Some((cur_id, snap.is_playing)) {
                self.last_tray_state = Some((cur_id, snap.is_playing));
                let meta = current_track_cloned
                    .as_ref()
                    .map(|t| (t.title.as_str(), t.artist.as_str()));
                tray.update_now_playing(meta, snap.is_playing);
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(ref tb) = self.taskbar {
            if self.last_taskbar_playing != Some(snap.is_playing) {
                self.last_taskbar_playing = Some(snap.is_playing);
                tb.set_playing(snap.is_playing);
            }
        }

        // Smooth converging cover-art accent & glass tint
        let art_url = current_track_cloned
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref());
        let extracted = self.artwork.accent_for(art_url);
        let target_accent = resolve_accent(self.config.accent_mode, extracted);
        let accent_shifting = self.accent_color != target_accent;
        if accent_shifting {
            self.accent_color = lerp_color(self.accent_color, target_accent, 0.14);
        }
        let target_dom = self
            .artwork
            .palette_for(art_url)
            .map(|p| p.dominant)
            .unwrap_or(self.accent_color);
        if self.dominant_tint != target_dom {
            if !self.config.enable_backdrop_effects {
                self.dominant_tint = target_dom;
            } else {
                self.dominant_tint = lerp_color(self.dominant_tint, target_dom, 0.14);
            }
        }

        // Global keyboard shortcuts when no text input holds focus.
        //
        // `Modifiers::command` is the platform-idiomatic primary modifier: Control on
        // Windows/Linux, Command on macOS. Using it keeps the Windows/Linux bindings
        // byte-for-byte identical while making every shortcut a ⌘-shortcut on macOS.
        set_active_theme(self.config.theme_preset);
        let effective_theme = if self.now_playing_open || self.miniplayer_mode {
            crate::config::ThemePreset::AppleMusicDark
        } else {
            self.config.theme_preset
        };
        sync_egui_theme(ctx, effective_theme);
        #[cfg(target_os = "macos")]
        crate::platform::macos_app::set_light_appearance(
            effective_theme == crate::config::ThemePreset::ApplePearlLight,
        );
        set_backdrop_effects_enabled(self.config.enable_backdrop_effects);
        glass_gl::set_shader_enabled(self.config.enable_liquid_glass_shader);
        // `⌘M` belongs to the standard Window ▸ Minimize item on macOS, so the
        // floating miniplayer uses `⇧⌘M` there to avoid an AppKit key-equivalent clash.
        let miniplayer_chord = |m: &egui::Modifiers| {
            m.command
                && if cfg!(target_os = "macos") {
                    m.shift
                } else {
                    true
                }
        };
        if !ctx.wants_keyboard_input() {
            if (self.config.enable_miniplayer
                && ctx.input(|i| miniplayer_chord(&i.modifiers) && i.key_pressed(egui::Key::M)))
                || (self.miniplayer_mode && ctx.input(|i| i.key_pressed(egui::Key::Escape)))
            {
                self.toggle_miniplayer(ctx, window);
            } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                if self.reset_modal_open {
                    self.reset_modal_open = false;
                } else if self.changelog_open {
                    self.dismiss_changelog_modal();
                } else if self.shortcuts_open {
                    self.shortcuts_open = false;
                } else if self.bookmarks_open {
                    if self.bookmarks_ui.editing_time_ms.is_some() {
                        self.bookmarks_ui.editing_time_ms = None;
                        self.bookmarks_ui.edit_buf.clear();
                    } else {
                        self.close_bookmarks_popover();
                    }
                } else if self.cast_popover_open {
                    self.close_cast_popover();
                } else if self.quick_audio_open {
                    self.quick_audio_open = false;
                } else if self.queue_drawer_open {
                    self.queue_drawer_open = false;
                } else if self.now_playing_open {
                    self.now_playing_open = false;
                }
            } else if ctx.input(|i| {
                i.key_pressed(egui::Key::Questionmark)
                    || (i.modifiers.command && i.key_pressed(egui::Key::Slash))
            }) {
                self.shortcuts_open = !self.shortcuts_open;
            } else if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                self.toggle_play_or_start();
            } else if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::ArrowRight)) {
                self.play_next(false);
            } else if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::ArrowLeft)) {
                self.play_prev();
            } else if ctx.input(|i| {
                i.modifiers.command
                    && !i.modifiers.shift
                    && !i.modifiers.alt
                    && i.key_pressed(egui::Key::L)
            }) {
                if let Some(ref track) = current_track_cloned {
                    let (liked, _) = crate::ui::widgets::effective_track_like(track);
                    self.toggle_like(ctx, track.id, !liked);
                }
            } else if ctx.input(|i| {
                (!i.modifiers.command && !i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight))
                    || (!i.modifiers.any() && i.key_pressed(egui::Key::L))
            }) {
                let dur = current_track_cloned
                    .as_ref()
                    .map(|t| t.duration_ms as f64 / 1000.0)
                    .unwrap_or(snap.duration_secs)
                    .max(snap.duration_secs);
                if snap.has_track && dur > 0.0 {
                    let target = (snap.position_secs + 5.0).clamp(0.0, dur);
                    self.seek_to(target, snap.is_playing);
                }
            } else if ctx.input(|i| {
                (!i.modifiers.command && !i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft))
                    || (!i.modifiers.any() && i.key_pressed(egui::Key::J))
            }) {
                if snap.has_track {
                    let target = (snap.position_secs - 5.0).max(0.0);
                    self.seek_to(target, snap.is_playing);
                }
            } else if ctx.input(|i| !i.modifiers.any() && i.key_pressed(egui::Key::M)) {
                if self.config.volume > 0.001 {
                    self.muted_restore = Some(self.config.volume);
                    self.config.volume = 0.0;
                } else {
                    self.config.volume = self.muted_restore.take().unwrap_or(0.8);
                }
                self.audio.set_volume(self.config.volume);
                self.save_config();
            } else if self.config.enable_bookmarks
                && current_track_cloned.is_some()
                && ctx.input(|i| {
                    i.key_pressed(egui::Key::B)
                        && (!i.modifiers.any()
                            || (i.modifiers.command && !i.modifiers.shift && !i.modifiers.alt))
                })
            {
                if self.bookmarks_open {
                    self.close_bookmarks_popover();
                } else {
                    self.open_bookmarks_popover(snap.position_secs, None, None);
                }
            } else if ctx.input(|i| {
                i.modifiers.command
                    && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals))
            }) {
                self.apply_ui_zoom(ctx, (self.ui_zoom + 0.1).clamp(0.75, 1.5));
            } else if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Minus)) {
                self.apply_ui_zoom(ctx, (self.ui_zoom - 0.1).clamp(0.75, 1.5));
            } else if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Num0)) {
                self.apply_ui_zoom(ctx, 1.0);
            }

            let pasted_text = ctx.input(|i| {
                i.events.iter().find_map(|ev| match ev {
                    egui::Event::Paste(s) => Some(s.clone()),
                    _ => None,
                })
            });
            if let Some(pasted) = pasted_text {
                let bm_target = if self.config.enable_bookmarks && self.bookmarks_open {
                    current_track_cloned.as_ref().map(|track| {
                        let dur = (track.duration_ms as f64 / 1000.0).max(snap.duration_secs);
                        (track.id, (dur > 0.0).then_some(dur))
                    })
                } else {
                    None
                };
                match classify_global_paste(
                    &pasted,
                    bm_target.is_some(),
                    bm_target.and_then(|(_, d)| d),
                ) {
                    GlobalPasteAction::ImportBookmarks => {
                        if let Some((track_id, dur_opt)) = bm_target {
                            self.import_bookmarks_text(ctx, track_id, dur_opt, &pasted);
                        }
                    }
                    GlobalPasteAction::OpenSoundCloudUrl(sc_url) => {
                        self.resolve_and_open_url(ctx, sc_url);
                    }
                    GlobalPasteAction::None => {}
                }
            }
        }

        // Compact Floating Miniplayer Mode (Card + Winamp Windowshade strip)
        if self.miniplayer_mode {
            self.lyrics_smooth_pacing = false;
            let _ = self.paint_backdrop(ctx, now, snap.is_playing, window_focused, art_url, 0.0);
            let show_mini_lyrics = self.config.enable_lyrics && self.config.miniplayer_show_lyrics;
            let mini_lyrics = if show_mini_lyrics {
                self.lyrics.as_ref().filter(|l| {
                    current_track_cloned
                        .as_ref()
                        .is_some_and(|t| t.id == l.track_id)
                })
            } else {
                None
            };
            let mini_lyrics_offset = current_track_cloned
                .as_ref()
                .map(|t| f64::from(self.config.lyrics_offset_for(t.id)))
                .unwrap_or(0.0);
            let mini_action = render_miniplayer(
                ctx,
                MiniplayerProps {
                    artwork: &mut self.artwork,
                    current_track: current_track_cloned.as_ref(),
                    snap: &snap,
                    volume: self.config.volume,
                    layout: self.miniplayer_layout,
                    lyrics_enabled: self.config.enable_lyrics,
                    show_lyrics: show_mini_lyrics,
                    lyrics: mini_lyrics,
                    lyrics_busy: show_mini_lyrics && self.lyrics_busy,
                    lyrics_offset_secs: mini_lyrics_offset,
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    lang: self.config.language,
                },
            );
            if mini_action.toggle_play {
                self.toggle_play_or_start();
            }
            if mini_action.next {
                self.play_next(false);
            }
            if mini_action.prev {
                self.play_prev();
            }
            if let Some(secs) = mini_action.seek_secs {
                self.seek_to(secs, snap.is_playing);
            }
            if let Some(vol) = mini_action.volume_changed {
                self.config.volume = vol;
                if vol > 0.0 {
                    self.muted_restore = None;
                }
                self.audio.set_volume(vol);
                self.save_config();
            }
            if let Some((tid, liked)) = mini_action.toggle_like {
                self.toggle_like(ctx, tid, liked);
            }
            if mini_action.toggle_lyrics {
                self.toggle_miniplayer_lyrics(ctx, window);
            }
            if mini_action.toggle_shade {
                self.toggle_miniplayer_shade(ctx, window);
            }
            if mini_action.exit_miniplayer {
                self.toggle_miniplayer(ctx, window);
            }
            if let Some(url) = mini_action.copy_link {
                self.copy_track_url(ctx, url);
            }
            if self.config.artwork_mode != ArtworkMode::NowPlayingOnly
                && self.artwork.release_hero()
            {
                self.post_paint_trim_requested = true;
            }
            lyrics_view::clear_lyrics_cache(ctx);
            self.reclaim_lyrics_font_atlas_if_left(ctx);
            let mini_active_art = current_track_cloned
                .as_ref()
                .and_then(|t| t.artwork_url.as_deref().or(t.artist_avatar_url.as_deref()));
            self.run_hidden_list_cache_eviction(ctx, mini_active_art);
            let mini_toast_active = self.render_toast(ctx, now);
            self.ui_animation_active = spring::any_active_this_frame();
            self.poll_deferred_sidebar_save(ctx);
            self.poll_deferred_trim(ctx, false, None);
            track_anim::prune();
            if mini_toast_active {
                ctx.request_repaint_after(Duration::from_millis(33));
            } else if snap.is_playing {
                let base_ms: u64 = if window_focused { 250 } else { 1000 };
                let delay_ms = match mini_action.next_lyric_change_secs {
                    Some(secs) if secs.is_finite() => {
                        let speed = f64::from(self.config.playback_speed.clamp(0.5, 2.0));
                        let until_ms = ((secs / speed) * 1000.0).clamp(50.0, base_ms as f64) as u64;
                        until_ms.min(base_ms)
                    }
                    _ => base_ms,
                };
                ctx.request_repaint_after(Duration::from_millis(delay_ms));
            }
            return;
        }

        // Frameless 8-way resize edges
        handle_resize_edges(ctx, self.frameless);

        // Animated zoom-up Now Playing sheet progress (critically-damped spring preserves velocity)
        let (np_raw, _) = crate::ui::spring::spring_f32(
            ctx,
            egui::Id::new("motly_np_sheet_sp"),
            if self.now_playing_open { 1.0 } else { 0.0 },
            280.0,
            33.5,
            0.002,
        );
        let now_playing_t = np_raw.clamp(0.0, 1.0);
        let sheet_animating = now_playing_t > 0.01 && now_playing_t < 0.99;

        // ── 1. Moving Cover-Color Backdrop (64×48 CPU plasma, zero GLSL bloat) ─
        let crossfading = self.paint_backdrop(
            ctx,
            now,
            snap.is_playing,
            window_focused,
            art_url,
            now_playing_t,
        );

        // ── 2. Floating Pill Liquid Glass Player Dock (Bottom) ───────────────
        let eq_or_speed = (self.config.enable_eq && self.audio.eq_active())
            || (self.config.enable_bass_boost && self.audio.bass_boost_active())
            || (self.config.enable_space_reverb && self.audio.space_reverb_active())
            || (self.config.enable_normalization && self.config.normalize_volume)
            || (self.config.enable_speed_pitch
                && ((self.config.playback_speed - 1.0).abs() > 0.01
                    || self.config.playback_pitch.abs() > 0.05));
        let cast_state = self.audio.cast_state();
        let cast_connected_name = match &cast_state {
            CastConnectionState::Connected { device } => Some(device.name.clone()),
            CastConnectionState::Connecting { device_name, .. } => Some(device_name.clone()),
            CastConnectionState::Disconnected => None,
        };
        let active_bookmarks = if self.config.enable_bookmarks {
            current_track_cloned
                .as_ref()
                .map(|t| self.bookmarks.bookmarks_for(t.id))
                .unwrap_or(&[])
        } else {
            &[]
        };
        let sidebar_hidden = now_playing_t >= 0.98;
        let screen = ctx.content_rect();
        let reserved_rail =
            crate::ui::sidebar::SIDEBAR_OUTER_INSET + crate::ui::sidebar::SIDEBAR_RAIL_W + 16.0;
        let resting_rail_clear_x = screen.left() + reserved_rail;
        // Fixed rail anchor: Home, Discover shelves, Track lists, Settings, and Player Bar
        // NEVER shift horizontally when the floating Sidebar expands/collapses or Player Bar fades.
        let rail_clear_x = if sidebar_hidden {
            screen.left()
        } else {
            screen.left() + reserved_rail * (1.0 - now_playing_t)
        };
        let capsule_geom = crate::ui::player_bar::compute_capsule_geometry(
            screen,
            resting_rail_clear_x,
            now_playing_t,
        );
        let dock_art_rect = capsule_geom.art_rect;
        let player_bar_dock = if now_playing_t >= 0.95 {
            egui::Rect::NOTHING
        } else {
            capsule_geom.dock
        };
        let dock_art_flying = now_playing_t > 0.004
            && current_track_cloned.is_some()
            && (screen.width() >= 868.0 || !self.show_lyrics);
        let bar_action = render_player_bar(
            ctx,
            PlayerBarProps {
                artwork: &mut self.artwork,
                current_track: current_track_cloned.as_ref(),
                snap: &snap,
                quality: self.current_quality,
                buffering: self.is_buffering,
                shuffle: self.shuffle,
                repeat: self.repeat,
                eq_or_speed_active: eq_or_speed,
                now_playing_open: self.now_playing_open,
                now_playing_t,
                lyrics_open: self.now_playing_open && self.show_lyrics,
                queue_open: !self.now_playing_open && self.active_tab == NavTab::Queue,
                quick_audio_open: self.quick_audio_open,
                queue_drawer_open: self.queue_drawer_open,
                cast_popover_open: self.cast_popover_open,
                cast_connected_name: cast_connected_name.as_deref(),
                sleep_timer_active: snap.sleep_timer.is_some(),
                show_remaining_time: &mut self.config.show_remaining_time,
                enable_lyrics: self.config.enable_lyrics,
                enable_miniplayer: self.config.enable_miniplayer,
                enable_wifi_cast: self.config.enable_wifi_cast,
                enable_bookmarks: self.config.enable_bookmarks,
                bookmarks: active_bookmarks,
                bookmarks_popover_open: self.bookmarks_open,
                drag_seek: &mut self.drag_seek_secs,
                right_drag_range: &mut self.right_drag_range,
                volume: &mut self.config.volume,
                muted_restore: &mut self.muted_restore,
                accent: self.accent_color,
                dominant_tint: self.dominant_tint,
                content_left_x: resting_rail_clear_x,
                dock_art_flying,
                time: now,
                lang: self.config.language,
            },
        );

        if bar_action.toggle_play {
            self.toggle_play_or_start();
        }
        if bar_action.next {
            self.play_next(false);
        }
        if bar_action.prev {
            self.play_prev();
        }
        if bar_action.toggle_shuffle {
            if !self.shuffle {
                self.enable_shuffle_with_snapshot(ctx);
            } else {
                self.shuffle = false;
                if let Some(orig) = self.pre_shuffle_queue.take() {
                    let (restored, idx, manual) = crate::queue::restore_pre_shuffle_queue(
                        &self.queue,
                        self.queue_index,
                        self.manual_queue_count,
                        orig,
                    );
                    self.queue = restored;
                    self.queue_index = idx;
                    self.manual_queue_count = manual;
                }
                self.sync_headless();
            }
        }
        if bar_action.cycle_repeat {
            self.repeat = self.repeat.next();
            self.sync_headless();
            let lbl = self.repeat.label(self.config.language);
            self.show_toast(ctx, ToastKind::Info, lbl);
        }
        if let Some(secs) = bar_action.seek_secs {
            self.seek_to(secs, snap.is_playing);
        }
        if let Some(vol) = bar_action.volume_changed {
            self.audio.set_volume(vol);
        }
        if bar_action.volume_committed.is_some() {
            self.save_config();
        }
        if let Some((tid, liked)) = bar_action.toggle_like {
            self.toggle_like(ctx, tid, liked);
        }
        if let Some(url) = bar_action.copy_link {
            self.copy_track_url(ctx, url);
        }
        if bar_action.toggle_now_playing {
            self.now_playing_open = !self.now_playing_open;
            if self.now_playing_open {
                self.ensure_visible_lyrics_loaded();
            }
        }
        if bar_action.toggle_lyrics && self.config.enable_lyrics {
            if self.now_playing_open && self.show_lyrics {
                self.now_playing_open = false;
            } else {
                self.now_playing_open = true;
                self.show_lyrics = true;
                self.trigger_lyrics();
            }
        }
        if bar_action.toggle_miniplayer {
            self.toggle_miniplayer(ctx, window);
        }
        if bar_action.toggle_queue_drawer {
            self.queue_drawer_open = !self.queue_drawer_open;
            if self.queue_drawer_open {
                self.quick_audio_open = false;
                self.close_cast_popover();
                self.close_bookmarks_popover();
            }
        }
        if bar_action.toggle_quick_audio {
            self.quick_audio_open = !self.quick_audio_open;
            if self.quick_audio_open {
                self.queue_drawer_open = false;
                self.close_cast_popover();
                self.close_bookmarks_popover();
            }
        }
        if bar_action.toggle_cast_popover && self.config.enable_wifi_cast {
            if self.cast_popover_open {
                self.close_cast_popover();
            } else {
                self.cast_popover_open = true;
                self.quick_audio_open = false;
                self.queue_drawer_open = false;
                self.close_bookmarks_popover();
                if self.cast_devices.is_empty() || !self.cast_scan_busy {
                    self.start_cast_scan();
                }
            }
        }
        if let (Some((secs, end_secs, pos)), true) = (
            bar_action.open_bookmarks_at,
            self.config.enable_bookmarks && current_track_cloned.is_some(),
        ) {
            self.open_bookmarks_popover(secs, end_secs, pos.map(|p| p.x));
        }
        if bar_action.toggle_bookmarks_popover
            && self.config.enable_bookmarks
            && current_track_cloned.is_some()
        {
            if self.bookmarks_open {
                self.close_bookmarks_popover();
            } else {
                self.open_bookmarks_popover(snap.position_secs, None, None);
            }
        }
        if bar_action.time_mode_toggled {
            self.save_config();
        }
        if let Some(target) = bar_action.open_artist {
            self.open_artist_target(target);
        }

        // ── 3. Floating Rounded Liquid Glass Sidebar ─────────────────────────
        if !sidebar_hidden {
            let page_before_sidebar = ReturnPage {
                tab: self.active_tab,
                now_playing_open: self.now_playing_open,
                profile_view_open: self.profile_view_open,
            };
            let sidebar_likes_count = self.effective_likes_len();
            let sidebar_update = self
                .available_update
                .as_ref()
                .filter(|u| self.config.dismissed_update_tag.as_deref() != Some(u.tag.as_str()));
            let side_action = render_sidebar(
                ctx,
                SidebarProps {
                    active_tab: &mut self.active_tab,
                    now_playing_open: self.now_playing_open,
                    collapsed: &mut self.config.sidebar_collapsed,
                    artwork: &mut self.artwork,
                    user: self.user.as_ref(),
                    search_query: &mut self.search_query,
                    search_busy: self.search_busy,
                    playlists: &self.playlists,
                    selected_playlist_id: self.selected_playlist_id,
                    likes_count: sidebar_likes_count,
                    queue_count: self.queue.len(),
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    opacity_mul: 1.0 - now_playing_t,
                    frameless: self.frameless,
                    player_bar_dock,
                    any_modal_open: self.shortcuts_open
                        || self.changelog_open
                        || self.reset_modal_open,
                    any_overlay_open: self.quick_audio_open
                        || self.queue_drawer_open
                        || self.cast_popover_open
                        || self.bookmarks_open
                        || self.shortcuts_open
                        || self.changelog_open
                        || self.reset_modal_open
                        || OVERLAY_SPRING_KEYS.iter().any(|key| {
                            spring::peek_f32(ctx, egui::Id::new(*key)).is_some_and(|v| v > 0.01)
                        }),
                    enable_discover: self.config.enable_discover,
                    enable_following_feed: self.config.enable_following_feed,
                    available_update: sidebar_update,
                    time: now,
                    lang: self.config.language,
                },
            );
            self.sidebar_animating = side_action.animating;
            if side_action.collapsed_changed {
                self.mark_sidebar_state_dirty();
            }
            if let Some(tab) = side_action.tab_clicked {
                self.collapse_sidebar_smoothly(ctx);
                if tab == NavTab::Settings && page_before_sidebar.tab != NavTab::Settings {
                    self.return_page = Some(page_before_sidebar);
                } else if tab != NavTab::Settings {
                    self.return_page = None;
                }
                self.now_playing_open = false;
                let was_profile = self.profile_view_open;
                self.profile_view_open = false;
                if tab != NavTab::Settings {
                    self.clear_profile_state();
                }
                let freed_heavy = self.cleanup_on_tab_leave(page_before_sidebar.tab, tab);
                if was_profile || freed_heavy {
                    self.post_paint_trim_requested = true;
                }
                if tab == NavTab::Discover && self.discover_tracks.is_empty() && !self.discover_busy
                {
                    self.trigger_discover();
                } else if tab == NavTab::Following
                    && self.config.enable_following_feed
                    && self.user.is_some()
                    && self.feed_items.is_empty()
                    && !self.feed_busy
                {
                    self.trigger_following_feed(false);
                } else if tab == NavTab::Search {
                    if self.search_query.trim().is_empty() {
                        ctx.memory_mut(|m| {
                            m.request_focus(egui::Id::new("motly_search_page_input"))
                        });
                    } else if self.search_results.is_empty()
                        && self.search_users.is_empty()
                        && !self.search_busy
                    {
                        self.trigger_search(self.search_query.clone(), false);
                    }
                } else if tab == NavTab::Playlists {
                    self.selected_playlist_id = None;
                } else if tab == NavTab::Settings {
                    self.trigger_output_devices_refresh();
                    self.trigger_cache_stats_refresh();
                }
            }
            if let Some(pid) = side_action.open_playlist {
                self.collapse_sidebar_smoothly(ctx);
                let was_profile = self.profile_view_open;
                self.profile_view_open = false;
                self.clear_profile_state();
                self.return_page = None;
                let freed_heavy = self.cleanup_on_tab_leave(self.active_tab, NavTab::Playlists);
                if was_profile || freed_heavy {
                    self.post_paint_trim_requested = true;
                }
                self.trigger_playlist_tracks(pid, true);
            }
            if let Some(q) = side_action.submit_search {
                self.collapse_sidebar_smoothly(ctx);
                self.trigger_search(q, false);
            }
            if side_action.clear_search {
                self.clear_search_state();
            }
            if side_action.open_account_settings {
                self.collapse_sidebar_smoothly(ctx);
                self.toggle_settings(SettingsTab::Account);
            }
            if let Some(url) = side_action.open_update_url {
                let _ = crate::api::open_safe_https_url(&url);
            }
            if let Some(tag) = side_action.dismiss_update_tag {
                self.config.dismissed_update_tag = Some(tag);
                self.save_config();
            }
        }

        // ── 4. Floating Rounded Liquid Glass Main Stage / Now Playing ────────
        let selected_pl = self
            .selected_playlist_id
            .and_then(|id| self.playlists.iter().find(|p| p.id == id));
        let can_delete_selected_playlist = self
            .selected_playlist_id
            .is_some_and(|id| self.imported_playlists.iter().any(|p| p.id == id));

        let main_action = render_main_view(
            ctx,
            MainViewProps {
                active_tab: self.active_tab,
                settings_tab: &mut self.settings_tab,
                browser_tab: &mut self.login_browser_tab,
                show_token: &mut self.show_token_plain,
                now_playing_open: self.now_playing_open,
                config: &mut self.config,
                artwork: &mut self.artwork,
                waveform: &mut self.waveform,
                user: self.user.as_ref(),
                token_input: &mut self.token_input,
                eq_preset_name: &mut self.eq_preset_name,
                auth_busy: self.auth_busy,
                auth_error: self.auth_error.as_deref(),
                oauth_waiting_url: self.oauth_waiting_url.as_deref(),
                oauth_waiting_host: self.oauth_waiting_host.as_deref(),
                has_session_auth: self.has_session_auth,
                web_boost_input: &mut self.web_boost_input,
                web_boost_busy: self.web_boost_busy,
                web_boost_error: self.web_boost_error.as_deref(),
                discord_id_input: &mut self.discord_id_input,
                lyricsplus_mirror_input: &mut self.lyricsplus_mirror_input,
                output_devices: &self.output_devices,
                cache_bytes: self.cache_bytes,
                cache_tracks: self.cache_tracks,
                lyrics_cache_bytes: self.lyrics_cache_bytes,
                lyrics_cache_tracks: self.lyrics_cache_tracks,
                cfg_path: &self.cfg_path_str,
                data_dir: &self.data_dir_str,
                cache_path: &self.cache_dir_str,
                crash_log_path: &self.crash_log_path_str,
                storage_mode: self.paths.mode,
                current_track: current_track_cloned.as_ref(),
                current_quality: self.current_quality,
                snap: &snap,
                buffering: self.is_buffering,
                repeat: self.repeat,
                drag_seek: &mut self.drag_seek_secs,
                muted_restore: &mut self.muted_restore,
                show_lyrics: &mut self.show_lyrics,
                lyrics: self.lyrics.as_ref(),
                lyrics_busy: self.lyrics_busy,
                lyrics_error: self.lyrics_error.as_deref(),
                discover_kind: &mut self.discover_kind,
                discover_genre: &mut self.discover_genre,
                discover_tracks: &self.discover_tracks,
                discover_playlists: &self.discover_playlists,
                discover_system_shelves: &self.discover_system_shelves,
                selected_discover_playlist: self.selected_discover_playlist.as_ref(),
                discover_busy: self.discover_busy,
                discover_error: self.discover_error.as_deref(),
                auth_session_gen: self.auth_session_gen,
                discover_rev: self.discover_rev,
                recent_history_rev: self.recent_history_rev,
                discover_shelves_cache: &mut self.discover_shelves_cache,
                feed_items: &self.feed_items,
                feed_filter: &mut self.feed_filter,
                feed_has_more: self.feed_next_href.is_some()
                    && self.feed_items.len() < MAX_FEED_ITEMS,
                feed_busy: self.feed_busy,
                feed_error: self.feed_error.as_deref(),
                import_open: &mut self.import_open,
                import_input: &mut self.import_input,
                import_name: &mut self.import_name,
                import_busy: self.import_busy,
                import_progress: self.import_progress,
                import_error: self.import_error.as_deref(),
                search_query: &mut self.search_query,
                search_mode: &mut self.search_mode,
                search_results: &self.search_results,
                search_has_more: self.search_has_more,
                search_users: &self.search_users,
                search_users_has_more: self.search_users_has_more,
                search_busy: self.search_busy,
                search_error: self.search_error.as_deref(),
                profile_view_open: self.profile_view_open,
                active_profile: self.active_profile.as_ref(),
                profile_tab: &mut self.profile_tab,
                profile_popular: &self.profile_popular,
                profile_popular_cleared: self.profile_popular_cleared,
                profile_tracks: &self.profile_tracks,
                profile_tracks_has_more: self.profile_tracks_next.is_some(),
                profile_tracks_busy: self.profile_tracks_busy,
                profile_reposts: &self.profile_reposts,
                profile_reposts_has_more: self.profile_reposts_next.is_some(),
                profile_reposts_busy: self.profile_reposts_busy,
                profile_reposts_loaded: self.profile_reposts_loaded,
                profile_playlists: &self.profile_playlists,
                profile_selected_playlist: self.profile_selected_playlist.as_ref(),
                profile_likes: &self.profile_likes,
                profile_likes_has_more: self.profile_likes_next.is_some(),
                profile_likes_busy: self.profile_likes_busy,
                profile_likes_loaded: self.profile_likes_loaded,
                profile_busy: self.profile_busy,
                profile_follow_busy: self.profile_follow_busy,
                profile_error: self.profile_error.as_deref(),
                likes_tracks: &self.likes_tracks,
                likes_rev: self.likes_rev,
                likes_filter: &mut self.likes_filter,
                likes_filtered_cache: &mut self.likes_filtered_cache,
                likes_has_more: self.likes_next_href.is_some(),
                likes_busy: self.likes_busy,
                likes_error: self.likes_error.as_deref(),
                playlists: &self.playlists,
                selected_playlist: selected_pl,
                can_delete_selected_playlist,
                playlists_busy: self.playlists_busy,
                playlists_error: self.playlists_error.as_deref(),
                queue: &self.queue,
                queue_index: self.queue_index,
                recent_history: &self.recent_history,
                queue_page_recent: &mut self.queue_page_recent_tab,
                available_update: self.available_update.as_ref(),
                install_channel: self.install_channel,
                update_check_busy: self.update_check_busy,
                update_status_msg: self.update_status_msg.as_deref(),
                accent: self.accent_color,
                now_playing_t,
                dock_art_rect,
                rail_clear_x,
                time: now,
                frameless: self.frameless,
            },
        );

        // Handle main view actions
        if let Some(q) = main_action.submit_search {
            self.trigger_search(q, false);
        }
        if main_action.clear_search {
            self.clear_search_state();
        }
        if main_action.refresh_discover {
            self.trigger_discover();
        }
        if main_action.refresh_feed {
            self.trigger_following_feed(false);
        }
        if main_action.load_more_feed {
            self.trigger_following_feed(true);
        }
        if let Some(pl) = main_action.open_discover_playlist {
            let pid = pl.id;
            let need_fetch = playlist_needs_full_fetch(&pl);
            self.selected_discover_playlist = Some(pl);
            if need_fetch {
                self.playlists_busy = true;
                self.trigger_playlist_tracks(pid, false);
            }
        }
        if let Some(pl) = main_action.play_discover_playlist {
            if !playlist_needs_full_fetch(&pl) {
                let start = self.replace_queue(pl.tracks, 0);
                self.play_queue_at(start);
            } else {
                let pid = pl.id;
                self.pending_play_playlist_id = Some(pid);
                self.trigger_playlist_tracks(pid, false);
            }
        }
        if main_action.close_discover_playlist {
            self.selected_discover_playlist = None;
        }
        if let Some(mix) = main_action.open_made_for_you {
            self.trigger_made_for_you(mix, false);
        }
        if let Some(mix) = main_action.play_made_for_you {
            self.trigger_made_for_you(mix, true);
        }
        if main_action.track_layout_changed {
            let px = match self.config.track_layout {
                TrackLayout::List => THUMB_SIZE_LIST_PX,
                TrackLayout::Grid | TrackLayout::Wave => THUMB_SIZE_GRID_PX,
            };
            self.artwork.set_thumb_size_px(px);
            if self.config.track_layout != TrackLayout::Wave {
                self.waveform.clear();
                wave_card::clear_active_scrub(ctx);
            }
            self.save_config();
        }
        if let Some((raw_input, custom_name)) = main_action.start_import_playlist {
            self.trigger_import_playlist(raw_input, custom_name);
        }
        if main_action.search_mode_changed {
            let typed = self.search_query.trim().to_string();
            let q = if !typed.is_empty() {
                typed
            } else {
                match self.search_mode {
                    SearchMode::Tracks => self.search_users_query.clone(),
                    SearchMode::Users => self.search_tracks_query.clone(),
                }
            };
            let loaded_for_target = match self.search_mode {
                SearchMode::Tracks => &self.search_tracks_query,
                SearchMode::Users => &self.search_users_query,
            };
            if should_fetch_search_tab(&q, loaded_for_target) {
                self.trigger_search(q, false);
            }
        }
        if main_action.load_more_search {
            let committed = match self.search_mode {
                SearchMode::Tracks => &self.search_tracks_query,
                SearchMode::Users => &self.search_users_query,
            };
            let q = if !committed.trim().is_empty() {
                committed.clone()
            } else {
                self.search_query.clone()
            };
            self.trigger_search(q, true);
        }
        if main_action.toggle_play_pause || main_action.profile.toggle_play_pause {
            self.toggle_play_or_start();
        }
        if let Some(secs) = main_action
            .seek_current_secs
            .or(main_action.profile.seek_current_secs)
        {
            self.seek_to(secs, snap.is_playing);
        }
        if let Some((idx, list, start_secs)) = main_action
            .play_track_in_list_at
            .or(main_action.profile.play_track_in_list_at)
        {
            self.play_selected_list_track(idx, list, Some(start_secs));
        }
        if let Some((idx, list)) = main_action
            .play_track_in_list
            .or(main_action.profile.play_track_in_list)
        {
            self.play_selected_list_track(idx, list, None);
        }
        if let Some(list) = main_action.play_all_list {
            if !list.is_empty() {
                let start = self.replace_queue(list, 0);
                self.consecutive_unplayable_skips = 0;
                self.auto_skip_unplayable = true;
                self.play_queue_at_opts(start, false);
            }
        }
        if let Some(list) = main_action
            .play_shuffled_list
            .or(main_action.profile.play_shuffled_list)
        {
            self.replace_queue_shuffled(list);
        }
        if let Some(idx) = main_action
            .play_queue_index
            .or(main_action.now_playing.play_queue_index)
        {
            self.play_queue_at(idx);
        }
        if let Some(idx) = main_action
            .remove_queue_index
            .or(main_action.now_playing.remove_queue_index)
        {
            self.remove_queue_at(idx);
        }
        if let Some(target) = main_action
            .remove_list_track
            .or(main_action.profile.remove_track)
        {
            self.remove_track_from_list(ctx, target);
        }
        if let Some((idx, delta)) = main_action
            .move_queue_item
            .or(main_action.now_playing.move_queue_item)
        {
            self.move_queue_item(idx, delta);
        }
        if main_action.shuffle_queue || main_action.now_playing.shuffle_queue {
            self.enable_shuffle_with_snapshot(ctx);
        }
        if main_action.clear_queue || main_action.now_playing.clear_queue {
            self.clear_queue_and_stop();
        }
        if main_action.clear_recent_history {
            self.clear_recent_history();
        }
        if let Some(track) = main_action
            .play_next_track
            .or(main_action.now_playing.play_next_track)
            .or(main_action.profile.play_next_track)
        {
            self.play_next_in_queue(ctx, track);
        }
        if let Some(track) = main_action
            .enqueue_track
            .or(main_action.profile.enqueue_track)
        {
            self.enqueue_track_with_toast(ctx, track);
        }
        if let Some((tid, liked)) = main_action
            .toggle_like
            .or(main_action.now_playing.toggle_like)
            .or(main_action.profile.toggle_like)
        {
            self.toggle_like(ctx, tid, liked);
        }
        if main_action.load_more_likes {
            self.trigger_likes(true);
        }
        if main_action.refresh_likes {
            self.trigger_likes(false);
        }
        if let Some(pid) = main_action.open_playlist {
            self.trigger_playlist_tracks(pid, true);
        }
        if let Some(pid) = main_action.play_playlist {
            let ready_tracks = self
                .playlists
                .iter()
                .find(|p| p.id == pid)
                .filter(|p| !playlist_needs_full_fetch(p))
                .map(|p| p.tracks.clone());
            if let Some(loaded) = ready_tracks {
                let start = self.replace_queue(loaded, 0);
                self.play_queue_at_opts(start, false);
            } else {
                self.pending_play_playlist_id = Some(pid);
                self.trigger_playlist_tracks(pid, false);
            }
        }
        if let Some(pid) = main_action.delete_imported_playlist {
            if self.imported_playlists_read_only {
                let warn = format!(
                    "{} (existing imported_playlists.json exceeds safety cap or could not be parsed; preserved on disk)",
                    tr(self.config.language).toast_import_save_failed
                );
                self.show_toast(ctx, ToastKind::Error, warn);
            } else {
                let prev_imported = self.imported_playlists.clone();
                self.imported_playlists.retain(|p| p.id != pid);
                if let Err(e) = save_imported_playlists(&self.cfg_path, &self.imported_playlists) {
                    self.imported_playlists = prev_imported;
                    let warn = format!(
                        "{} ({e})",
                        tr(self.config.language).toast_import_save_failed
                    );
                    self.show_toast(ctx, ToastKind::Error, warn);
                } else {
                    self.playlists.retain(|p| p.id != pid);
                    if self.selected_playlist_id == Some(pid) {
                        self.selected_playlist_id = None;
                    }
                    let msg = tr(self.config.language).toast_playlist_deleted;
                    self.show_toast(ctx, ToastKind::Info, msg);
                }
            }
        }
        if main_action.close_playlist {
            self.selected_playlist_id = None;
            self.waveform.clear();
            wave_card::clear_active_scrub(ctx);
            if self.clear_cached_playlist_tracks(None) {
                self.post_paint_trim_requested = true;
            }
            self.open_idle_trim.note_activity(Instant::now());
        }
        if main_action.refresh_playlists {
            self.trigger_playlists();
        }
        if main_action.open_account_settings {
            self.toggle_settings(SettingsTab::Account);
        }
        if main_action.start_browser_oauth && !self.auth_busy {
            self.enter_settings(SettingsTab::Account);
            self.login_browser_tab = LoginBrowserTab::ChromiumAndAll;
            self.start_browser_oauth(ctx);
        }
        if let Some(target) = main_action
            .open_artist
            .or(main_action.now_playing.open_artist)
            .or(main_action.profile.open_artist)
        {
            self.open_artist_target(target);
        }
        if main_action.profile.back {
            self.profile_view_open = false;
            self.clear_profile_state();
            self.waveform.clear();
            wave_card::clear_active_scrub(ctx);
            self.font_atlas_reclaim_armed = true;
            self.open_idle_trim.note_activity(Instant::now());
        }
        if main_action.profile.refresh {
            if let Some(uid) = self.active_profile.as_ref().map(|p| p.id) {
                self.open_profile(uid, true);
            } else if let Some(target) = self.pending_profile_target.clone() {
                match target {
                    artist_links::ArtistTarget::ById(uid) => self.open_profile(uid, true),
                    artist_links::ArtistTarget::ByName(_) => self.open_artist_target(target),
                }
            }
        }
        if let Some((uid, follow)) = main_action.profile.toggle_follow {
            self.toggle_follow_profile(ctx, uid, follow);
        }
        if main_action.profile.switch_to_reposts {
            self.load_profile_track_list(ProfileTrackListKind::Reposts, false);
        }
        if main_action.profile.switch_to_likes {
            self.load_profile_track_list(ProfileTrackListKind::Likes, false);
        }
        if main_action.profile.load_more_tracks {
            self.load_more_profile_tracks();
        }
        if main_action.profile.load_more_reposts {
            self.load_profile_track_list(ProfileTrackListKind::Reposts, true);
        }
        if main_action.profile.load_more_likes {
            self.load_profile_track_list(ProfileTrackListKind::Likes, true);
        }
        if let Some(pl) = main_action.profile.open_playlist {
            let pid = pl.id;
            let need_fetch = playlist_needs_full_fetch(&pl);
            self.profile_selected_playlist = Some(pl);
            if need_fetch {
                self.trigger_playlist_tracks(pid, false);
            }
        }
        if let Some(pl) = main_action.profile.play_playlist {
            if !playlist_needs_full_fetch(&pl) {
                let start = self.replace_queue(pl.tracks, 0);
                self.play_queue_at(start);
            } else {
                let pid = pl.id;
                self.pending_play_playlist_id = Some(pid);
                self.trigger_playlist_tracks(pid, false);
            }
        }
        if main_action.profile.close_playlist {
            self.profile_selected_playlist = None;
        }
        if let Some(url) = main_action.profile.open_external {
            if crate::api::is_trusted_soundcloud_auth_url(&url) {
                let _ = webbrowser::open(&url);
            }
        }
        if main_action.now_playing.close {
            self.now_playing_open = false;
        }
        if main_action.now_playing.toggle_play {
            self.toggle_play_or_start();
        }
        if main_action.now_playing.next {
            self.play_next(false);
        }
        if main_action.now_playing.prev {
            self.play_prev();
        }
        if main_action.now_playing.cycle_repeat {
            self.repeat = self.repeat.next();
            self.sync_headless();
            let lbl = self.repeat.label(self.config.language);
            self.show_toast(ctx, ToastKind::Info, lbl);
        }
        if let Some(vol) = main_action.now_playing.volume_changed {
            self.audio.set_volume(vol);
        }
        if main_action.now_playing.volume_committed.is_some()
            || main_action.now_playing.time_mode_toggled
            || main_action.now_playing.karaoke_toggled
        {
            self.save_config();
        }
        if let Some(new_off) = main_action.now_playing.set_lyrics_offset {
            if let Some(tid) = self.current_track().map(|t| t.id) {
                self.config.set_lyrics_offset(tid, new_off);
                self.save_config();
            }
        }
        if let Some(secs) = main_action.now_playing.seek_secs {
            self.seek_to(secs, snap.is_playing);
        }
        if main_action.now_playing.fetch_lyrics {
            self.trigger_lyrics_with_options(main_action.now_playing.fetch_lyrics_force);
        }
        if main_action.now_playing.start_radio {
            if let Some(tid) = self.current_track().map(|t| t.id) {
                if !self.radio_busy {
                    self.trigger_related_radio(tid);
                    let msg = tr(self.config.language).radio_loading;
                    self.show_toast(ctx, ToastKind::Info, msg);
                }
            }
        }
        if let Some(url) = main_action
            .copy_track_link
            .or(main_action.now_playing.copy_link)
            .or(main_action.profile.copy_track_link)
        {
            self.copy_track_url(ctx, url);
        }

        // Handle Settings actions
        let st = main_action.settings;
        if st.eq_changed && self.config.enable_eq {
            self.audio.set_eq(
                self.config.eq_enabled,
                &self.config.eq_gains,
                self.config.eq_no_clip,
            );
        }
        if st.bass_boost_changed && self.config.enable_bass_boost {
            self.audio.set_bass_boost(&self.config.bass_boost);
        }
        if st.space_reverb_changed && self.config.enable_space_reverb {
            self.audio.set_space_reverb(&self.config.space_reverb);
        }
        if let Some(spd) = st.speed_changed {
            if self.config.enable_speed_pitch {
                self.audio.set_speed(spd);
            }
        }
        if let Some(pitch) = st.pitch_changed {
            if self.config.enable_speed_pitch {
                self.audio.set_pitch_semitones(pitch);
            }
        }
        if st.transition_changed && self.config.enable_transitions {
            self.audio
                .set_transition_config(self.config.transition_mode, self.config.transition_secs);
            self.sync_headless();
        }
        if let Some(norm) = st.normalize_changed {
            self.audio
                .set_normalize_volume(self.config.enable_normalization && norm);
        }
        if let Some(dev) = st.output_device_changed {
            let label = dev
                .as_deref()
                .unwrap_or(tr(self.config.language).system_default)
                .to_string();
            self.audio.set_output_device(dev);
            let msg = audio_output_toast(self.config.language, &label);
            self.show_toast(ctx, ToastKind::Info, msg);
        }
        if st.refresh_devices {
            self.trigger_output_devices_refresh();
        }
        if st.clear_cache {
            match self.audio.clear_cache() {
                Ok(n) => {
                    let (b, c) = self.audio.cache_stats();
                    self.cache_bytes = b;
                    self.cache_tracks = c;
                    let msg = cleared_cache_toast(self.config.language, n);
                    self.show_toast(ctx, ToastKind::Success, msg);
                }
                Err(e) => self.show_toast(ctx, ToastKind::Error, e),
            }
        }
        if st.cache_limit_changed {
            self.audio
                .enforce_cache_limit(self.config.audio_cache_limit_mb);
            let (b, c) = self.audio.cache_stats();
            self.cache_bytes = b;
            self.cache_tracks = c;
        }
        if st.refresh_cache_stats {
            self.trigger_cache_stats_refresh();
        }
        if st.start_browser_oauth {
            self.start_browser_oauth(ctx);
        }
        if st.cancel_browser_oauth {
            self.cancel_browser_oauth(ctx);
        }
        if let Some(url) = st.open_external_url {
            let _ = crate::api::open_safe_https_url(&url);
        }
        if let Some(text) = st.copy_text {
            ctx.copy_text(text);
            let msg = tr(self.config.language).toast_link_copied;
            self.show_toast(ctx, ToastKind::Success, msg);
        }
        if let Some(uid) = st.view_my_profile {
            self.open_profile(uid, false);
        }
        if let Some(tok) = st.sign_in_token {
            self.sign_in_with_token(&tok);
        }
        if let Some(tok) = st.connect_web_discover_token {
            self.connect_web_discover_token(&tok);
        }
        if st.disconnect_web_discover_token {
            self.disconnect_web_discover_token(ctx, false);
        }
        if st.logout {
            self.logout(ctx);
        }
        if st.refresh_library {
            self.trigger_likes(false);
            self.trigger_playlists();
            self.trigger_play_history_sync();
            let msg = tr(self.config.language).toast_syncing_library;
            self.show_toast(ctx, ToastKind::Info, msg);
        }
        if st.language_changed {
            if let Some(ref tray) = self.tray {
                tray.set_language(self.config.language);
            }
            #[cfg(target_os = "windows")]
            if let Some(ref tb) = self.taskbar {
                tb.set_language(self.config.language);
            }
            self.sync_language_fonts(ctx);
        }
        if st.eq_preset_saved {
            let s = tr(self.config.language);
            self.show_toast(ctx, ToastKind::Success, s.eq_preset_saved);
        }
        if st.eq_preset_deleted {
            let s = tr(self.config.language);
            self.show_toast(ctx, ToastKind::Info, s.eq_preset_deleted);
        }
        if st.eq_preset_name_taken {
            let s = tr(self.config.language);
            self.show_toast(ctx, ToastKind::Error, s.eq_preset_name_taken);
        }
        if st.features_changed {
            self.apply_feature_flags(ctx, window, st.trim_ram_now);
        }
        if st.ultra_lite_toast {
            let msg = tr(self.config.language).toast_ultra_lite_on;
            self.show_toast(ctx, ToastKind::Info, msg);
        }
        if st.features_restored_toast {
            let msg = tr(self.config.language).toast_features_restored;
            self.show_toast(ctx, ToastKind::Success, msg);
        }
        if st.open_shortcuts {
            self.changelog_open = false;
            self.reset_modal_open = false;
            self.shortcuts_open = true;
        }
        if st.open_changelog {
            self.shortcuts_open = false;
            self.reset_modal_open = false;
            self.changelog_state = changelog_modal::ChangelogModalState::for_manual_open(
                self.config.last_seen_version.as_deref(),
            );
            self.changelog_open = true;
        }
        if st.open_reset_modal {
            self.shortcuts_open = false;
            self.changelog_open = false;
            self.reset_modal_open = true;
        }
        if (st.export_wrapped || main_action.export_wrapped) && !self.wrapped_export_busy {
            self.wrapped_export_busy = true;
            let storage_mode = self.paths.mode;
            let cfg_path = self.cfg_path.clone();
            let history = self.recent_history.clone();
            let username = self.user.as_ref().map(|u| u.username.clone());
            let tx = self.event_tx.clone();
            let wake = self.wake_ui_closure();
            self.rt.spawn_blocking(move || {
                let res = crate::wrapped::export_wrapped_png_for(
                    storage_mode,
                    &cfg_path,
                    &history,
                    username.as_deref(),
                );
                let _ = tx.send(AppEvent::WrappedExported(res));
                wake();
            });
        }
        if st.check_for_updates {
            self.trigger_update_check(true);
        }
        if st.save_discord_id {
            let trimmed = self.discord_id_input.trim();
            if trimmed.is_empty() || trimmed == DEFAULT_DISCORD_APP_ID {
                self.config.discord_client_id = None;
                self.discord_id_input.clear();
                self.save_config();
                self.presence.sync_config(&self.config);
                let msg = tr(self.config.language).discord_id_saved_toast;
                self.show_toast(ctx, ToastKind::Success, msg);
            } else if is_valid_discord_id(trimmed) {
                let norm = normalize_discord_id(Some(trimmed));
                self.config.discord_client_id = Some(norm.clone());
                self.discord_id_input = norm;
                self.save_config();
                self.presence.sync_config(&self.config);
                let msg = tr(self.config.language).discord_id_saved_toast;
                self.show_toast(ctx, ToastKind::Success, msg);
            } else {
                let msg = tr(self.config.language).discord_id_invalid_toast;
                self.show_toast(ctx, ToastKind::Error, msg);
            }
        }
        if st.reset_discord_id {
            self.config.discord_client_id = None;
            self.discord_id_input.clear();
            self.save_config();
            self.presence.sync_config(&self.config);
            let msg = tr(self.config.language).discord_id_saved_toast;
            self.show_toast(ctx, ToastKind::Info, msg);
        }
        if st.lyrics_source_changed {
            self.reload_lyrics_for_source_change(ctx);
        }
        if st.save_lyricsplus_mirror {
            let trimmed = self.lyricsplus_mirror_input.trim();
            if trimmed.is_empty() || trimmed.trim_end_matches('/') == DEFAULT_LYRICSPLUS_MIRROR {
                self.config.lyricsplus_mirror = None;
                self.lyricsplus_mirror_input.clear();
                self.save_config();
                self.reload_lyrics_for_source_change(ctx);
                let msg = tr(self.config.language).lyricsplus_mirror_saved_toast;
                self.show_toast(ctx, ToastKind::Success, msg);
            } else {
                match validate_lyricsplus_mirror_url(trimmed) {
                    Ok(clean) => {
                        self.config.lyricsplus_mirror = Some(clean.clone());
                        self.lyricsplus_mirror_input = clean;
                        self.save_config();
                        self.reload_lyrics_for_source_change(ctx);
                        let msg = tr(self.config.language).lyricsplus_mirror_saved_toast;
                        self.show_toast(ctx, ToastKind::Success, msg);
                    }
                    Err(_) => {
                        let msg = tr(self.config.language).lyricsplus_mirror_invalid_toast;
                        self.show_toast(ctx, ToastKind::Error, msg);
                    }
                }
            }
        }
        if st.reset_lyricsplus_mirror {
            self.config.lyricsplus_mirror = None;
            self.lyricsplus_mirror_input.clear();
            self.save_config();
            self.reload_lyrics_for_source_change(ctx);
            let msg = tr(self.config.language).lyricsplus_mirror_saved_toast;
            self.show_toast(ctx, ToastKind::Info, msg);
        }
        if st.clear_lyrics_cache {
            self.abort_inflight_lyrics();
            self.lyrics_cache_stats_gen = self.lyrics_cache_stats_gen.wrapping_add(1);
            match clear_lyrics_cache_dir(&self.paths.lyrics_cache_dir, &self.lyrics_cache_epoch) {
                Ok(_) => {
                    self.lyrics_cache_bytes = 0;
                    self.lyrics_cache_tracks = 0;
                    reset_circuit_breakers();
                    let msg = tr(self.config.language).lyrics_cache_cleared_toast;
                    self.show_toast(ctx, ToastKind::Success, msg);
                }
                Err(e) => {
                    self.trigger_lyrics_cache_stats_refresh();
                    self.show_toast(ctx, ToastKind::Error, e);
                }
            }
        }
        if st.refresh_lyrics_cache_stats {
            self.trigger_lyrics_cache_stats_refresh();
        }
        if st.config_changed {
            self.save_config();
            self.presence.sync_config(&self.config);
            self.sync_headless();
        }

        if self.config.artwork_mode != ArtworkMode::NowPlayingOnly
            && !self.now_playing_open
            && now_playing_t <= 0.01
            && self.artwork.release_hero()
        {
            self.post_paint_trim_requested = true;
        }
        if !self.config.enable_lyrics
            || self
                .lyrics
                .as_ref()
                .is_some_and(|l| Some(l.track_id) != current_track_cloned.as_ref().map(|t| t.id))
        {
            self.reset_lyrics_state();
            lyrics_view::clear_lyrics_cache(ctx);
        } else if !self.now_playing_open || !self.show_lyrics {
            // Drop both layout cache and parsed `TrackLyrics` immediately when Lyrics is closed
            // so lyrics keep 0 B resident RAM while inactive; reopening reads from the on-disk
            // `lyrics_cache/` in ~0.3ms with zero redundant network requests.
            if self.lyrics.is_some() || self.lyrics_busy || self.lyrics_error.is_some() {
                self.reset_lyrics_state();
            }
            lyrics_view::clear_lyrics_cache(ctx);
        }

        // ── 4.5 Floating Zero-Texture Liquid Glass Overlays ──────────────────
        // Ephemeral critically-damped springs (0 B retained when closed) give every popover,
        // drawer, and modal purposeful open/close glide matching Apple HIG `motion.md`.
        let quick_audio_t =
            crate::ui::spring::overlay_open_spring(ctx, "motly_qa_pop_t", self.quick_audio_open);
        if self.quick_audio_open || quick_audio_t > 0.01 {
            let qa = render_quick_audio_popover(
                ctx,
                QuickAudioProps {
                    config: &mut self.config,
                    sleep_timer: snap.sleep_timer,
                    ab_loop: snap.ab_loop,
                    has_track: snap.has_track,
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    open_t: quick_audio_t,
                },
            );
            if qa.eq_changed && self.config.enable_eq {
                self.audio.set_eq(
                    self.config.eq_enabled,
                    &self.config.eq_gains,
                    self.config.eq_no_clip,
                );
            }
            if qa.bass_boost_changed && self.config.enable_bass_boost {
                self.audio.set_bass_boost(&self.config.bass_boost);
            }
            if qa.space_reverb_changed && self.config.enable_space_reverb {
                self.audio.set_space_reverb(&self.config.space_reverb);
            }
            if let Some(spd) = qa.speed_changed {
                if self.config.enable_speed_pitch {
                    self.audio.set_speed(spd);
                }
            }
            if qa.transition_changed && self.config.enable_transitions {
                self.audio.set_transition_config(
                    self.config.transition_mode,
                    self.config.transition_secs,
                );
                self.sync_headless();
            }
            if let Some(norm) = qa.normalize_changed {
                self.audio
                    .set_normalize_volume(self.config.enable_normalization && norm);
            }
            if let Some(mins) = qa.set_sleep_mins {
                if mins == 0 {
                    self.audio.clear_sleep_timer();
                } else {
                    self.audio.set_sleep_timer_mins(mins);
                }
            }
            if qa.set_sleep_end_of_track {
                self.audio.set_sleep_timer_end_of_track();
            }
            if qa.cycle_ab_loop {
                self.audio.cycle_ab_loop(snap.position_secs);
            }
            if qa.clear_ab_loop {
                self.audio.clear_ab_loop();
            }
            if qa.open_full_settings {
                self.quick_audio_open = false;
                let target_tab = if self.config.enable_eq
                    || self.config.enable_bass_boost
                    || self.config.enable_space_reverb
                {
                    SettingsTab::Equalizer
                } else {
                    SettingsTab::Audio
                };
                if self.active_tab != NavTab::Settings
                    || self.now_playing_open
                    || self.profile_view_open
                {
                    self.enter_settings(target_tab);
                } else {
                    self.settings_tab = target_tab;
                }
                self.output_devices = list_output_devices();
            }
            if qa.open_shortcuts {
                self.quick_audio_open = false;
                self.shortcuts_open = true;
            }
            if qa.close {
                self.quick_audio_open = false;
            }
            if qa.config_changed {
                self.save_config();
                self.sync_headless();
            }
        }

        let queue_drawer_t = crate::ui::spring::overlay_open_spring(
            ctx,
            "motly_qd_drawer_t",
            self.queue_drawer_open,
        );
        if self.queue_drawer_open || queue_drawer_t > 0.01 {
            let qd = render_queue_drawer(
                ctx,
                QueueDrawerProps {
                    queue: &self.queue,
                    queue_index: self.queue_index,
                    manual_queue_count: self.manual_queue_count,
                    recent_history: &self.recent_history,
                    recent_tab: &mut self.queue_drawer_recent_tab,
                    is_playing: snap.is_playing,
                    artwork: &mut self.artwork,
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    time: now,
                    lang: self.config.language,
                    open_t: queue_drawer_t,
                },
            );
            if let Some(idx) = qd.play_queue_index {
                self.play_queue_at(idx);
            }
            if let Some(idx) = qd.remove_queue_index {
                self.remove_queue_at(idx);
            }
            if let Some(idx) = qd.remove_recent_index {
                self.remove_track_from_list(ctx, widgets::RemoveTrackTarget::RecentHistory(idx));
            }
            if let Some((idx, list)) = qd.play_track_in_list {
                let start = self.replace_queue(list, idx);
                self.play_queue_at(start);
            }
            if let Some(track) = qd.play_next_track {
                self.play_next_in_queue(ctx, track);
            }
            if let Some(track) = qd.enqueue_track {
                self.enqueue_track_with_toast(ctx, track);
            }
            if let Some((idx, delta)) = qd.move_queue_item {
                self.move_queue_item(idx, delta);
            }
            if let Some((tid, liked)) = qd.toggle_like {
                self.toggle_like(ctx, tid, liked);
            }
            if let Some(target) = qd.open_artist {
                self.queue_drawer_open = false;
                self.open_artist_target(target);
            }
            if let Some(url) = qd.copy_link {
                self.copy_track_url(ctx, url);
            }
            if qd.shuffle_queue {
                self.enable_shuffle_with_snapshot(ctx);
            }
            if qd.clear_queue {
                self.clear_queue_and_stop();
            }
            if qd.clear_recent_history {
                self.clear_recent_history();
            }
            if qd.close {
                self.queue_drawer_open = false;
            }
        }

        let cast_open = self.config.enable_wifi_cast && self.cast_popover_open;
        let cast_popover_t =
            crate::ui::spring::overlay_open_spring(ctx, "motly_cast_pop_t", cast_open);
        if cast_open || cast_popover_t > 0.01 {
            let ca = render_cast_popover(
                ctx,
                CastPopoverProps {
                    devices: &self.cast_devices,
                    scanning: self.cast_scan_busy,
                    cast_state: &cast_state,
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    time: now,
                    lang: self.config.language,
                    open_t: cast_popover_t,
                },
            );
            if ca.rescan {
                self.start_cast_scan();
            }
            if let Some(dev) = ca.connect_device {
                let cur_req = self.current_play_track_request();
                match self
                    .audio
                    .connect_cast(dev.clone(), self.client.clone(), cur_req)
                {
                    Ok(Some(gen)) => {
                        self.active_load_gen = gen;
                        self.is_buffering = true;
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let msg = cast_connect_failed_toast(self.config.language, &dev.name, &err);
                        self.show_toast(ctx, ToastKind::Error, msg);
                    }
                }
            }
            if ca.disconnect {
                let cur_req = self.current_play_track_request();
                if let Some(gen) = self
                    .audio
                    .disconnect_cast(Some(self.client.clone()), cur_req)
                {
                    self.active_load_gen = gen;
                    self.is_buffering = true;
                }
                let msg = tr(self.config.language).cast_disconnected_toast;
                self.show_toast(ctx, ToastKind::Info, msg);
            }
            if ca.close {
                self.close_cast_popover();
            }
        }

        let bm_open = self.config.enable_bookmarks && self.bookmarks_open;
        if bm_open && current_track_cloned.is_none() {
            self.close_bookmarks_popover();
        }
        let bm_visible = bm_open && current_track_cloned.is_some();
        let bookmarks_t = crate::ui::spring::overlay_open_spring(ctx, "motly_bm_pop_t", bm_visible);
        if let Some(track) = current_track_cloned
            .as_ref()
            .filter(|_| bm_visible || bookmarks_t > 0.01)
        {
            let dur = (track.duration_ms as f64 / 1000.0).max(snap.duration_secs);
            let dur_opt = (dur > 0.0).then_some(dur);
            let bm_act = render_bookmarks_popover(
                ctx,
                BookmarksPopoverProps {
                    track_title: &track.title,
                    current_pos_secs: snap.position_secs,
                    ab_loop: snap.ab_loop,
                    bookmarks: self.bookmarks.bookmarks_for(track.id),
                    state: &mut self.bookmarks_ui,
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    lang: self.config.language,
                    open_t: bookmarks_t,
                },
            );
            if let Some((raw_time, raw_label)) = bm_act.add {
                match parse_timestamp_range_secs(&raw_time) {
                    Some((start_s, end_s)) => {
                        if self
                            .bookmarks
                            .add_or_update(track.id, start_s, end_s, &raw_label, dur_opt)
                        {
                            if !self.migration_failed_read_only {
                                self.data_purged_clean = false;
                                let _ = self.bookmarks.save(&self.cfg_path);
                            }
                            self.bookmarks_ui.label_input.clear();
                            let msg = tr(self.config.language).bookmarks_toast_saved;
                            self.show_toast(ctx, ToastKind::Success, msg);
                        }
                    }
                    None => {
                        let msg = tr(self.config.language).bookmarks_toast_invalid_time;
                        self.show_toast(ctx, ToastKind::Error, msg);
                    }
                }
            }
            if let Some(secs) = bm_act.seek_secs {
                self.seek_to(secs, snap.is_playing);
            }
            if let Some((start_s, end_s)) = bm_act.toggle_loop_range {
                let already_looping = snap.ab_loop.is_some_and(|(a, b_opt)| {
                    b_opt.is_some_and(|b| (a - start_s).abs() < 0.5 && (b - end_s).abs() < 0.5)
                });
                if already_looping {
                    self.audio.clear_ab_loop();
                    let msg = tr(self.config.language).bookmarks_toast_loop_off;
                    self.show_toast(ctx, ToastKind::Info, msg);
                } else if self.audio.set_ab_loop_range(start_s, end_s) {
                    if snap.position_secs < start_s || snap.position_secs > end_s {
                        self.seek_to(start_s, snap.is_playing);
                    }
                    let msg = tr(self.config.language).bookmarks_toast_loop_on;
                    self.show_toast(ctx, ToastKind::Success, msg);
                }
            }
            if let Some((time_ms, new_label)) = bm_act.rename {
                if self.bookmarks.rename_by_time(track.id, time_ms, &new_label)
                    && !self.migration_failed_read_only
                {
                    self.data_purged_clean = false;
                    let _ = self.bookmarks.save(&self.cfg_path);
                }
            }
            if let Some(time_ms) = bm_act.remove_time_ms {
                if self.bookmarks.remove_by_time(track.id, time_ms)
                    && !self.migration_failed_read_only
                {
                    self.data_purged_clean = false;
                    let _ = self.bookmarks.save(&self.cfg_path);
                }
            }
            if bm_act.clear_all && self.bookmarks.clear_track(track.id) {
                if !self.migration_failed_read_only {
                    self.data_purged_clean = false;
                    let _ = self.bookmarks.save(&self.cfg_path);
                }
                let msg = tr(self.config.language).bookmarks_toast_cleared;
                self.show_toast(ctx, ToastKind::Info, msg);
            }
            if let Some(raw) = bm_act.import_tracklist {
                self.import_bookmarks_text(ctx, track.id, dur_opt, &raw);
            }
            if bm_act.copy_tracklist {
                let text = format_tracklist_text(self.bookmarks.bookmarks_for(track.id));
                if !text.is_empty() {
                    ctx.copy_text(text);
                    let msg = tr(self.config.language).bookmarks_toast_copied;
                    self.show_toast(ctx, ToastKind::Success, msg);
                }
            }
            if bm_act.close {
                self.close_bookmarks_popover();
            }
        }

        let shortcuts_t =
            crate::ui::spring::overlay_open_spring(ctx, "motly_shortcuts_t", self.shortcuts_open);
        if (self.shortcuts_open || shortcuts_t > 0.01)
            && render_shortcuts_modal(
                ctx,
                self.accent_color,
                self.dominant_tint,
                self.config.language,
                shortcuts_t,
            )
        {
            self.shortcuts_open = false;
        }

        let changelog_t = crate::ui::spring::overlay_open_spring(
            ctx,
            "motly_changelog_t",
            self.changelog_open && !self.miniplayer_mode,
        );
        if !self.miniplayer_mode && (self.changelog_open || changelog_t > 0.01) {
            let cl_act = changelog_modal::render_changelog_modal(
                ctx,
                changelog_modal::ChangelogModalProps {
                    state: &mut self.changelog_state,
                    show_on_update: &mut self.config.show_changelog_on_update,
                    accent: self.accent_color,
                    dominant_tint: self.dominant_tint,
                    lang: self.config.language,
                    open_t: changelog_t,
                },
            );
            if cl_act.config_changed {
                self.save_config();
            }
            if let Some(url) = cl_act.open_external_url {
                let _ = crate::api::open_safe_https_url(&url);
            }
            if cl_act.close {
                self.dismiss_changelog_modal();
            }
        }

        let reset_t = crate::ui::spring::overlay_open_spring(
            ctx,
            "motly_reset_modal_t",
            self.reset_modal_open && !self.miniplayer_mode,
        );
        if !self.miniplayer_mode && (self.reset_modal_open || reset_t > 0.01) {
            match render_reset_data_modal(
                ctx,
                self.dominant_tint,
                self.config.language,
                self.paths.mode,
                &self.data_dir_str,
                reset_t,
            ) {
                ResetDataModalAction::Cancel => {
                    self.reset_modal_open = false;
                }
                ResetDataModalAction::Confirm => {
                    self.reset_modal_open = false;
                    self.reset_all_app_data(ctx, window);
                }
                ResetDataModalAction::None => {}
            }
        }

        // ── 5. Frameless Window Controls + Toast Overlay ─────────────────────
        if render_window_controls(
            ctx,
            self.frameless,
            self.now_playing_open,
            self.config.enable_miniplayer,
            self.config.language,
        ) {
            self.toggle_miniplayer(ctx, window);
        }
        let toast_active = self.render_toast(ctx, now);
        let active_art_url = current_track_cloned
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref().or(t.artist_avatar_url.as_deref()));
        let any_overlay_open = self.queue_drawer_open
            || self.quick_audio_open
            || self.cast_popover_open
            || self.bookmarks_open
            || self.shortcuts_open
            || self.changelog_open
            || self.reset_modal_open;
        if self.had_overlay_open && !any_overlay_open {
            self.open_idle_trim.note_activity(Instant::now());
        }
        self.had_overlay_open = any_overlay_open;

        let lyrics_active = self.now_playing_open && self.show_lyrics && self.config.enable_lyrics;
        let synced_lyrics_active =
            lyrics_active && self.lyrics.as_ref().is_some_and(|l| !l.synced.is_empty());
        if lyrics_active || self.profile_view_open {
            self.font_atlas_reclaim_armed = true;
        } else if !self.now_playing_open && now_playing_t <= 0.01 {
            self.reclaim_lyrics_font_atlas_if_left(ctx);
        }
        if self.active_tab != NavTab::Likes && self.likes_filtered_cache.is_some() {
            self.likes_filtered_cache = None;
        }
        if self.active_tab != NavTab::Settings && !self.output_devices.is_empty() {
            self.output_devices.clear();
            self.output_devices.shrink_to_fit();
        }
        if self.active_tab != NavTab::Discover && self.discover_shelves_cache.is_some() {
            self.discover_shelves_cache = None;
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            // Sweep any orphaned Wave scrub slot once visible cards finish handling release
            // (e.g. pointer released after scrolling the dragged Wave card outside the viewport).
            wave_card::clear_active_scrub(ctx);
        }
        let library_lists_visible = !self.now_playing_open
            && now_playing_t <= 0.01
            && !self.miniplayer_mode
            && (self.active_tab != NavTab::Settings || self.profile_view_open);
        if library_lists_visible {
            self.hidden_list_since = None;
            self.hidden_list_evicted = false;
            self.artwork.evict_offscreen(active_art_url);
            if self.artwork.has_stale_offscreen_thumbs(active_art_url)
                && (saw_user_input || self.open_idle_trim.next_deadline().is_none())
            {
                self.open_idle_trim.note_activity(Instant::now());
            }
        } else {
            self.run_hidden_list_cache_eviction(ctx, active_art_url);
        }

        self.ui_animation_active =
            spring::any_active_this_frame() || sheet_animating || self.sidebar_animating;
        self.poll_deferred_sidebar_save(ctx);
        self.poll_deferred_trim(ctx, library_lists_visible, active_art_url);
        track_anim::prune();

        // ── 6. Ultra-Low-CPU Frame Pacing ────────────────────────────────────
        // Never uses ControlFlow::Poll; idles at 0.0% CPU when paused or in System Tray.
        // Only engage native VSync smooth pacing when Karaoke / interlude / scroll animations
        // genuinely require 60/120Hz; steady-state Karaoke-OFF wakes strictly on line boundaries.
        let lyrics_smooth_needed =
            synced_lyrics_active && main_action.now_playing.lyrics_needs_smooth_pacing;
        self.lyrics_smooth_pacing = lyrics_smooth_needed && snap.is_playing;
        let visible_spinner = self.any_visible_spinner();
        let animating_ui = crossfading || accent_shifting || sheet_animating;
        let in_now_playing =
            (self.now_playing_open || now_playing_t > 0.01) && !self.miniplayer_mode;
        let living_backdrop_active = self.config.enable_backdrop_effects
            && chrome::living_backdrop_motion_scale(self.config.backdrop_style, in_now_playing)
                > 0.0;
        let now_playing_active = self.now_playing_open && !lyrics_smooth_needed;
        let idle_threshold = if now_playing_active {
            NOW_PLAYING_IDLE_DELAY
        } else {
            LIBRARY_KAWARP_IDLE_DELAY
        };
        let user_idle = self.last_user_input_at.elapsed() >= idle_threshold;
        let mut delay = compute_repaint_delay(FramePacingInput {
            window_focused,
            is_playing: snap.is_playing,
            toast_active,
            visible_spinner,
            animating_ui,
            kawarp_backdrop: living_backdrop_active,
            now_playing_active,
            synced_lyrics_active: lyrics_smooth_needed,
            user_idle,
        });
        if let Some(wake_secs) = main_action.now_playing.lyrics_next_wake_secs {
            if wake_secs.is_finite() {
                let wake_dur = Duration::from_secs_f64(wake_secs.clamp(0.0, 60.0));
                delay = Some(delay.map_or(wake_dur, |d| d.min(wake_dur)));
            }
        }
        if let Some(delay) = delay {
            ctx.request_repaint_after(delay);
        }
    }
}

impl MotlyApp {
    fn mark_sidebar_state_dirty(&mut self) {
        if self.is_config_read_only() {
            return;
        }
        self.data_purged_clean = false;
        self.pending_sidebar_save.mark_dirty();
    }

    fn collapse_sidebar_smoothly(&mut self, ctx: &egui::Context) {
        if !self.config.sidebar_collapsed {
            self.config.sidebar_collapsed = true;
            self.mark_sidebar_state_dirty();
            if crate::ui::theme::backdrop_effects_enabled() {
                self.sidebar_animating = true;
                spring::mark_active();
            }
            ctx.request_repaint();
        }
    }

    /// Acquires the config write lock and bumps `config_save_epoch` so any in-flight
    /// background sidebar save completes and any queued stale snapshot aborts cleanly.
    pub(super) fn fence_background_config_saves(&mut self) {
        let _save_guard = self
            .config_save_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.config_save_epoch.fetch_add(1, Ordering::AcqRel);
        self.pending_bg_config_save = None;
    }

    fn poll_deferred_sidebar_save(&mut self, ctx: &egui::Context) {
        if self.data_purged_clean || self.is_config_read_only() {
            self.pending_sidebar_save.clear();
            return;
        }
        if self.token_pending_persist {
            return;
        }
        let now_inst = Instant::now();
        if self
            .pending_sidebar_save
            .poll_due(self.sidebar_animating, now_inst)
        {
            // Persist `sidebar_collapsed` durably (`sync_all`) on a background blocking thread
            // so the UI main thread NEVER stalls on disk flush right before/after a toggle.
            // Bump `config_save_epoch` per snapshot so an older delayed worker can never
            // overwrite a newer deferred snapshot out of order.
            let cfg_snapshot = self.config.clone();
            let cfg_path = self.cfg_path.clone();
            let mode = self.paths.mode;
            let save_lock = self.config_save_lock.clone();
            let save_epoch = self.config_save_epoch.clone();
            let expected_epoch = save_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            self.pending_bg_config_save = Some(self.rt.spawn_blocking(move || {
                let _guard = save_lock.lock().unwrap_or_else(|e| e.into_inner());
                if save_epoch.load(Ordering::Acquire) != expected_epoch {
                    return;
                }
                let _ = cfg_snapshot.save_to_with_mode(&cfg_path, mode);
            }));
        } else if let Some(due) = self.pending_sidebar_save.next_deadline() {
            ctx.request_repaint_after(due.saturating_duration_since(now_inst));
        }
    }

    fn poll_deferred_trim(
        &mut self,
        ctx: &egui::Context,
        library_lists_visible: bool,
        active_art_url: Option<&str>,
    ) {
        let now_inst = Instant::now();
        if self.ui_animation_active {
            // Never clear animations or trim OS pages mid-slide; schedule a single trim
            // ~250 ms after the sidebar/sheet spring settles.
            if self.post_paint_trim_requested {
                self.post_paint_trim_requested = false;
                self.pending_trim_after_motion = true;
            }
            return;
        }
        if self.pending_clear_animations {
            self.pending_clear_animations = false;
            ctx.clear_animations();
        }
        if self.pending_trim_after_motion {
            self.pending_trim_after_motion = false;
            let due = now_inst + POST_ANIM_TRIM_DELAY;
            self.pending_settings_trim_at = Some(
                self.pending_settings_trim_at
                    .map_or(due, |prev| prev.max(due)),
            );
        }
        if let Some(trim_at) = self.pending_settings_trim_at {
            if now_inst >= trim_at {
                self.pending_settings_trim_at = None;
                self.post_paint_trim_requested = true;
            } else {
                ctx.request_repaint_after(trim_at.saturating_duration_since(now_inst));
            }
        }
        if self.open_idle_trim.poll_due(now_inst) {
            if library_lists_visible {
                // In 0 Hz Library views, `frame_seq` stops advancing once scrolling stops;
                // drop scrolled-away thumbnails cleanly while keeping 100% of visible covers.
                let _ = self.artwork.evict_unseen_this_frame(active_art_url);
            }
            self.post_paint_trim_requested = true;
        } else if let Some(due) = self.open_idle_trim.next_deadline() {
            ctx.request_repaint_after(due.saturating_duration_since(now_inst));
        }
    }

    fn reclaim_lyrics_font_atlas_if_left(&mut self, ctx: &egui::Context) {
        if !self.font_atlas_reclaim_armed {
            return;
        }
        self.font_atlas_reclaim_armed = false;
        if reclaim_bloated_font_atlas_if_needed(
            ctx,
            self.loaded_script_fonts,
            self.config.language.prefers_chinese_font(),
        ) {
            // `ctx.set_fonts(...)` drops the old `epaint::Fonts` atlas on the next pass;
            // request one immediate repaint and trim reclaimed pages ~60ms afterward.
            ctx.request_repaint();
            let trim_at = Instant::now() + Duration::from_millis(60);
            self.pending_settings_trim_at = Some(
                self.pending_settings_trim_at
                    .map_or(trim_at, |existing| existing.max(trim_at)),
            );
        }
    }

    /// Permanently erases all allowlisted local MotlySCL data and resets the running
    /// session to clean factory defaults without writing `config.json` back to disk.
    fn reset_all_app_data(&mut self, ctx: &egui::Context, window: &Window) {
        let toast_lang = self.config.language;

        // 1. Stop playback, casting, and timers to release every active audio file handle
        //    WITHOUT calling `AudioCache::clear()` (which has no symlink guard and removes wider
        //    patterns); `purge_all_app_data()` below performs the allowlisted, no-symlink cleanup.
        self.audio.disconnect_cast(None, None);
        self.audio.stop();
        self.audio.clear_sleep_timer();
        self.audio.clear_ab_loop();

        // 2. Quiesce and fence ALL asynchronous disk writers BEFORE deleting files:
        //    - FIFO barrier on headless `bg-playback` thread so no pending action schedules writes;
        //    - stop audio again AFTER the barrier in case a pre-barrier headless action started a
        //      new playback load right after the initial stop;
        //    - quiesce + drain `ProgressDiskSaver` so stale progress snapshots are dropped;
        //    - bump `wrapped_write_epoch` under `wrapped_io_lock()` so stale wrapped tasks abort.
        let headless_quiesced = self.headless.quiesce_and_wait();
        self.audio.stop();
        let progress_drained = self.progress_saver.begin_quiesce_and_drain();
        crate::wrapped::quiesce_and_drain_wrapped_writes(&self.wrapped_write_epoch);
        self.fence_background_config_saves();
        self.pending_sidebar_save.clear();
        self.abort_inflight_lyrics();
        quiesce_and_drain_lyrics_cache_writes(&self.lyrics_cache_epoch);

        // 3. Cancel all background fetches, invalidate stale generations (including `active_load_gen`
        //    so in-flight track loads/crossfades cannot repopulate state), and strip live client
        //    tokens BEFORE wiping keyrings/disk so no in-flight task retains credentials.
        self.oauth_cancel.store(true, Ordering::Release);
        self.oauth_flow_gen = self.oauth_flow_gen.wrapping_add(1);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
        self.active_load_gen = self.active_load_gen.wrapping_add(1);
        self.web_boost_gen = self.web_boost_gen.wrapping_add(1);
        self.profile_load_gen = self.profile_load_gen.wrapping_add(1);
        self.search_gen = self.search_gen.wrapping_add(1);
        self.discover_gen = self.discover_gen.wrapping_add(1);
        self.mfy_gen = self.mfy_gen.wrapping_add(1);
        self.feed_gen = self.feed_gen.wrapping_add(1);
        self.radio_gen = self.radio_gen.wrapping_add(1);
        self.import_cancel.store(true, Ordering::Release);
        self.import_gen = self.import_gen.wrapping_add(1);
        self.url_resolve_gen = self.url_resolve_gen.wrapping_add(1);
        self.cast_scan_cancel.store(true, Ordering::Release);
        self.cast_scan_gen = self.cast_scan_gen.wrapping_add(1);
        self.cast_scan_busy = false;
        self.cast_devices.clear();
        self.cast_devices.shrink_to_fit();

        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_oauth_token(None).await;
            client.set_oauth_session_id(None).await;
            client.set_oauth_api_host(None).await;
            client.set_web_discover_token(None).await;
        });

        // 4. Delete stored credentials whenever resetting the Installed data directory (including
        //    when launched via `--data-dir` targeting the exact Installed folder) while keeping
        //    unrelated Portable / `--data-dir` profiles completely isolated from the host OS
        //    keyring. Capture every Secret Service backend failure so Reset never reports false
        //    success (and retain `pending_secret_service_reset` across retries).
        let expect_secret_service = self.pending_secret_service_reset
            || self.config.any_persisted_secret_uses_secret_service()
            || crate::config::read_file_to_string_bounded(
                &self.cfg_path,
                crate::config::MAX_SMALL_JSON_BYTES,
            )
            .is_ok_and(|raw| raw.contains("secret-service:v1:"));
        let mut secret_errors: Vec<String> = Vec::new();
        if self.paths.targets_installed_data_dir() {
            for slot in ["oauth_token", "oauth_session_id", "web_discover_token"] {
                if let Err(err) = crate::platform::secrets::delete_secret_for_reset(
                    crate::paths::StorageMode::Installed,
                    slot,
                    expect_secret_service,
                ) {
                    secret_errors.push(err);
                }
            }
            self.pending_secret_service_reset = !secret_errors.is_empty();
        }

        // 5. Delete strictly allowlisted MotlySCL data files, caches, and logs (never traverses
        //    symlinks, preserves foreign files in `--data-dir`, writes `.migrated_v2` on
        //    Windows/macOS Setup, and drops `portable.flag` for legacy unmarked Portable).
        let report = crate::paths::purge_all_app_data(&self.paths);
        self.audio.reset_cache_stats();

        // 6. Reset in-memory configuration & app state cleanly to factory defaults.
        self.config = AppConfig::default();
        self.user = None;
        self.has_session_auth = false;
        self.token_pending_persist = false;
        self.secret_store_warned = false;
        self.auth_busy = false;
        self.auth_error = None;
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;
        self.show_token_plain = false;
        self.token_input.clear();
        self.token_input.shrink_to_fit();
        self.web_boost_busy = false;
        self.web_boost_error = None;
        self.web_boost_input.clear();
        self.web_boost_input.shrink_to_fit();
        self.eq_preset_name.clear();
        self.eq_preset_name.shrink_to_fit();
        self.discord_id_input.clear();
        self.discord_id_input.shrink_to_fit();
        self.lyricsplus_mirror_input.clear();
        self.lyricsplus_mirror_input.shrink_to_fit();
        self.lyrics_cache_stats_gen = self.lyrics_cache_stats_gen.wrapping_add(1);
        self.lyrics_cache_bytes = 0;
        self.lyrics_cache_tracks = 0;
        reset_circuit_breakers();

        self.likes_tracks.clear();
        self.likes_tracks.shrink_to_fit();
        self.likes_rev = self.likes_rev.wrapping_add(1);
        self.likes_filter.clear();
        self.likes_filtered_cache = None;
        self.likes_next_href = None;
        self.likes_last_append_href = None;
        self.likes_empty_append_pages = 0;
        self.likes_busy = false;
        self.likes_error = None;
        self.like_toggle_gens.clear();
        self.like_toggle_gens.shrink_to_fit();
        self.confirmed_like_rev = 0;
        self.likes_native_paging_shifted = false;

        self.playlists.clear();
        self.playlists.shrink_to_fit();
        self.imported_playlists.clear();
        self.imported_playlists.shrink_to_fit();
        self.imported_playlists_read_only = false;
        self.selected_playlist_id = None;
        self.pending_play_playlist_id = None;
        self.pending_playlist_removed = None;
        self.playlists_busy = false;
        self.playlists_error = None;

        self.search_query.clear();
        self.search_tracks_query.clear();
        self.search_users_query.clear();
        self.search_results.clear();
        self.search_results.shrink_to_fit();
        self.search_tracks_offset = 0;
        self.search_has_more = false;
        self.search_users.clear();
        self.search_users.shrink_to_fit();
        self.search_users_has_more = false;
        self.search_busy = false;
        self.search_error = None;

        self.recent_history.clear();
        self.recent_history.shrink_to_fit();
        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
        self.removed_history_ids.clear();
        self.removed_history_ids.shrink_to_fit();
        self.play_history_busy = false;

        self.queue.clear();
        self.queue.shrink_to_fit();
        self.pre_shuffle_queue = None;
        self.queue_index = None;
        self.manual_queue_count = 0;
        self.active_track_meta = None;
        self.restored_resume_secs = None;
        self.current_quality = None;
        self.is_buffering = false;
        self.shuffle = false;
        self.repeat = RepeatMode::Off;
        self.auto_skip_unplayable = false;
        self.consecutive_unplayable_skips = 0;
        self.drag_seek_secs = None;
        self.right_drag_range = None;
        self.muted_restore = None;

        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.bookmarks.clear_memory();
        self.waveform.clear();
        wave_card::clear_active_scrub(&self.egui_ctx);
        self.artwork.release_gpu_textures();
        self.artwork
            .set_thumb_size_px(match self.config.track_layout {
                TrackLayout::List => THUMB_SIZE_LIST_PX,
                TrackLayout::Grid | TrackLayout::Wave => THUMB_SIZE_GRID_PX,
            });
        self.cache_bytes = 0;
        self.cache_tracks = 0;
        self.available_update = None;
        self.update_status_msg = None;

        self.now_playing_open = false;
        self.profile_view_open = false;
        self.clear_profile_state();
        self.clear_discover_state();
        self.clear_feed_state();
        self.reset_lyrics_state();
        self.show_lyrics = false;
        self.quick_audio_open = false;
        self.queue_drawer_open = false;
        self.close_cast_popover();
        self.close_bookmarks_popover();
        self.shortcuts_open = false;
        self.changelog_open = false;
        self.reset_modal_open = false;
        self.import_open = false;
        self.import_busy = false;
        self.import_progress = None;
        self.import_error = None;
        self.import_input.clear();
        self.import_input.shrink_to_fit();
        self.import_name.clear();
        self.import_name.shrink_to_fit();
        self.url_resolve_busy = false;
        self.radio_busy = false;

        // 7. Re-sync audio engine, theme, fonts, tray/taskbar, and feature flags to defaults.
        self.audio.set_volume(self.config.volume);
        self.audio.set_output_device(None);
        self.media.set_playback(false, 0.0);
        set_active_theme(self.config.theme_preset);
        sync_egui_theme(ctx, self.config.theme_preset);
        let idle_pal = ArtworkPalette::idle();
        self.backdrop.snap_to(idle_pal);
        self.dominant_tint = idle_pal.dominant;
        self.accent_color = resolve_accent(self.config.accent_mode, None);
        self.apply_ui_zoom(ctx, 1.0);
        if let Some(ref tray) = self.tray {
            tray.set_language(self.config.language);
        }
        #[cfg(target_os = "windows")]
        if let Some(ref tb) = self.taskbar {
            tb.set_language(self.config.language);
        }
        self.sync_language_fonts(ctx);
        self.apply_feature_flags(ctx, window, true);

        self.active_tab = NavTab::Search;
        self.settings_tab = SettingsTab::Audio;
        self.return_page = None;
        self.migration_failed_read_only = false;
        // Keep `data_purged_clean = true` (and `progress_saver` quiesced) so exiting right after
        // Reset leaves zero files written back to disk.
        self.pending_sidebar_save.clear();
        self.data_purged_clean = true;

        let s = tr(toast_lang);
        if report.errors.is_empty()
            && secret_errors.is_empty()
            && headless_quiesced
            && progress_drained
        {
            self.show_toast(ctx, ToastKind::Success, s.toast_reset_done);
        } else {
            self.show_toast(ctx, ToastKind::Error, s.toast_reset_partial);
        }
    }

    fn apply_ui_zoom(&mut self, ctx: &egui::Context, next_zoom: f32) {
        if (self.ui_zoom - next_zoom).abs() < 1e-4 {
            return;
        }
        self.ui_zoom = next_zoom;
        ctx.set_zoom_factor(next_zoom);
        icons::clear_icon_cache(ctx);
        lyrics_view::clear_lyrics_cache(ctx);
        display_text::clear_wrapped_text_cache(ctx);
        self.post_paint_trim_requested = true;
    }

    fn run_hidden_list_cache_eviction(
        &mut self,
        ctx: &egui::Context,
        active_art_url: Option<&str>,
    ) {
        // Release lightweight Wave bars & memoized Discover shelf indices immediately on
        // entering Now Playing / Settings / Miniplayer (0 flicker on return).
        self.waveform.clear();
        wave_card::clear_active_scrub(ctx);
        self.discover_shelves_cache = None;
        if self.hidden_list_evicted {
            return;
        }
        if !self.artwork.has_non_active_thumbs(active_art_url) {
            self.hidden_list_evicted = true;
            return;
        }
        // Debounce 7s (`HIDDEN_LIST_EVICT_DELAY`) before evicting offscreen library thumbnails so quick visits never
        // flash white on return, while scheduling one exact wakeup so paused/idle views
        // still reclaim ~2–4 MB of hidden GPU textures cleanly at 0% CPU.
        let started = *self.hidden_list_since.get_or_insert_with(Instant::now);
        let elapsed = started.elapsed();
        if elapsed >= HIDDEN_LIST_EVICT_DELAY {
            let evicted = self.artwork.evict_all_except_active(active_art_url);
            self.hidden_list_evicted = true;
            if evicted > 0 {
                self.post_paint_trim_requested = true;
            }
        } else {
            ctx.request_repaint_after(HIDDEN_LIST_EVICT_DELAY.saturating_sub(elapsed));
        }
    }

    fn any_visible_spinner(&self) -> bool {
        self.is_buffering
            || self.url_resolve_busy
            || (!self.now_playing_open && self.search_busy)
            || (!self.now_playing_open
                && !self.profile_view_open
                && self.active_tab == NavTab::Likes
                && self.likes_busy)
            || (!self.now_playing_open
                && !self.profile_view_open
                && self.config.enable_discover
                && self.active_tab == NavTab::Discover
                && (self.discover_busy || self.playlists_busy))
            || (!self.now_playing_open
                && !self.profile_view_open
                && self.config.enable_following_feed
                && self.active_tab == NavTab::Following
                && self.feed_busy)
            || (!self.now_playing_open
                && !self.profile_view_open
                && self.active_tab == NavTab::Playlists
                && (self.playlists_busy
                    || (self.config.enable_playlist_import && self.import_busy)))
            || (!self.now_playing_open
                && self.profile_view_open
                && (self.profile_busy
                    || self.profile_tracks_busy
                    || self.profile_reposts_busy
                    || self.profile_likes_busy))
            || (self.now_playing_open
                && ((self.show_lyrics && self.config.enable_lyrics && self.lyrics_busy)
                    || (self.config.enable_radio && self.radio_busy)))
            || (!self.now_playing_open
                && !self.profile_view_open
                && self.active_tab == NavTab::Settings
                && ((self.settings_tab == SettingsTab::Account
                    && (self.auth_busy
                        || self.web_boost_busy
                        || self.oauth_waiting_url.is_some()))
                    || (self.settings_tab == SettingsTab::About && self.update_check_busy)))
            || (self.config.enable_wifi_cast && self.cast_popover_open && self.cast_scan_busy)
    }
}

fn should_fetch_search_tab(active_query: &str, loaded_tab_query: &str) -> bool {
    let trimmed = active_query.trim();
    !trimmed.is_empty() && trimmed != loaded_tab_query.trim()
}

/// Forwards any queued tray playback actions (`PlayPause`/`Next`/`Previous`) directly to
/// `HeadlessController` when hiding to Tray arrives before the next UI redraw, so user
/// tray clicks are executed immediately instead of sitting in `tray_rx` until next Show.
/// Returns `true` if a `TrayAction::Quit` was observed while draining.
fn forward_pending_tray_playback_actions(
    tray_rx: &Receiver<TrayAction>,
    headless_tx: &Sender<BgAction>,
) -> bool {
    let mut saw_quit = false;
    while let Ok(action) = tray_rx.try_recv() {
        match action {
            TrayAction::PlayPause => {
                let _ = headless_tx.send(BgAction::Toggle);
            }
            TrayAction::Next => {
                let _ = headless_tx.send(BgAction::Next);
            }
            TrayAction::Previous => {
                let _ = headless_tx.send(BgAction::Previous);
            }
            TrayAction::Quit => {
                saw_quit = true;
            }
            TrayAction::ShowRequested => {}
        }
    }
    saw_quit
}

#[derive(Debug, PartialEq, Eq)]
enum GlobalPasteAction {
    ImportBookmarks,
    OpenSoundCloudUrl(String),
    None,
}

/// Dispatches global `Ctrl+V` paste: when Bookmarks is open and the pasted text parses as a
/// valid timestamped tracklist, import bookmarks first so labels mentioning a SoundCloud URL
/// are never hijacked; otherwise open any extracted SoundCloud link.
fn classify_global_paste(
    pasted: &str,
    bookmarks_ready: bool,
    duration_secs: Option<f64>,
) -> GlobalPasteAction {
    if bookmarks_ready && !parse_tracklist_text(pasted, duration_secs).is_empty() {
        return GlobalPasteAction::ImportBookmarks;
    }
    if let Some(sc_url) = extract_soundcloud_url(pasted) {
        return GlobalPasteAction::OpenSoundCloudUrl(sc_url);
    }
    if bookmarks_ready {
        return GlobalPasteAction::ImportBookmarks;
    }
    GlobalPasteAction::None
}

#[derive(Debug, Clone, Copy)]
struct FramePacingInput {
    window_focused: bool,
    is_playing: bool,
    toast_active: bool,
    visible_spinner: bool,
    animating_ui: bool,
    kawarp_backdrop: bool,
    now_playing_active: bool,
    synced_lyrics_active: bool,
    user_idle: bool,
}

fn compute_repaint_delay(p: FramePacingInput) -> Option<Duration> {
    if p.is_playing && p.synced_lyrics_active {
        // Cap visible synced Lyrics / Karaoke to <= 60 FPS focused and <= 30 FPS unfocused
        // so high-refresh displays (144–240 Hz) stay cool; `runner.rs` pauses GPU work
        // completely when minimized, hidden in Tray, or fully covered.
        if p.window_focused {
            Some(Duration::from_millis(13))
        } else {
            Some(Duration::from_millis(33))
        }
    } else if !p.window_focused {
        if p.is_playing {
            Some(Duration::from_millis(1000))
        } else if p.toast_active {
            Some(Duration::from_millis(250))
        } else {
            None
        }
    } else if p.visible_spinner {
        Some(Duration::from_millis(16))
    } else if p.animating_ui {
        Some(Duration::from_millis(33))
    } else if p.is_playing {
        if p.kawarp_backdrop {
            if p.now_playing_active {
                if p.user_idle {
                    // ~18 fps calm Living Light flow once Cover Focus / Queue has been idle >= 30s
                    Some(Duration::from_millis(55))
                } else {
                    // ~30 fps silky Apple Music Living Light flow in Cover Focus / Queue
                    Some(Duration::from_millis(33))
                }
            } else if p.user_idle {
                // ~3 fps gentle ambient drift in Library once pointer/keyboard is idle (~65% less Liquid Glass GPU load)
                Some(Duration::from_millis(333))
            } else {
                Some(Duration::from_millis(120))
            }
        } else {
            Some(Duration::from_millis(500))
        }
    } else if p.toast_active {
        Some(Duration::from_millis(66))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_tab_sync_triggers_refetch_after_second_query_both_directions() {
        // Initial query on Tracks -> switch to Artists triggers fetch
        assert!(should_fetch_search_tab("son tung", ""));
        // Artists already holds "son tung" -> switching back does not refetch
        assert!(!should_fetch_search_tab("son tung", "son tung"));

        // Second query on Tracks invalidates search_users_query back to "" -> switching to Artists refetches!
        assert!(should_fetch_search_tab("den vau", ""));
        assert!(should_fetch_search_tab("den vau", "son tung"));

        // Empty query never triggers fetch
        assert!(!should_fetch_search_tab("   ", ""));
        assert!(!should_fetch_search_tab("", "den vau"));
    }

    #[test]
    fn frame_pacing_runs_60fps_only_when_visible_spinner_is_active() {
        let spinner_delay = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: false,
            toast_active: false,
            visible_spinner: true,
            animating_ui: false,
            kawarp_backdrop: false,
            now_playing_active: false,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(spinner_delay, Some(Duration::from_millis(16)));

        let idle_delay = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: false,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: false,
            now_playing_active: false,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(idle_delay, None);

        let unfocused_idle = compute_repaint_delay(FramePacingInput {
            window_focused: false,
            is_playing: false,
            toast_active: false,
            visible_spinner: true,
            animating_ui: true,
            kawarp_backdrop: true,
            now_playing_active: true,
            synced_lyrics_active: true,
            user_idle: false,
        });
        assert_eq!(unfocused_idle, None);

        // Focused playing Cover Focus / Queue uses ~30 fps active, ~18 fps after 30s idle
        let np_cover_live = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(np_cover_live, Some(Duration::from_millis(33)));

        let np_cover_idle = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: true,
        });
        assert_eq!(np_cover_idle, Some(Duration::from_millis(55)));

        // Focused playing Library Kawarp runs ~8.3 fps while active and slows to ~3 fps when mouse/keyboard is idle
        let library_kawarp_active = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: false,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(library_kawarp_active, Some(Duration::from_millis(120)));

        let library_kawarp_idle = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: false,
            synced_lyrics_active: false,
            user_idle: true,
        });
        assert_eq!(library_kawarp_idle, Some(Duration::from_millis(333)));

        // Focused playing Lyrics uses 13ms pacing (locks 60 Hz VSync & stays inside one
        // 15.625ms Windows OS tick on 120-240 Hz displays instead of dropping to 32 FPS)
        let lyrics_live = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: false,
            synced_lyrics_active: true,
            user_idle: true,
        });
        assert_eq!(lyrics_live, Some(Duration::from_millis(13)));

        // Unfocused visible playing Lyrics is capped at <= 30 FPS (33ms);
        // runner.rs drops to 0% GPU whenever minimized, hidden in Tray, or fully covered.
        let lyrics_unfocused = compute_repaint_delay(FramePacingInput {
            window_focused: false,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: false,
            synced_lyrics_active: true,
            user_idle: true,
        });
        assert_eq!(lyrics_unfocused, Some(Duration::from_millis(33)));

        // Unfocused playing on non-Lyrics tabs still drops back to 1 Hz power-saving
        let library_unfocused = compute_repaint_delay(FramePacingInput {
            window_focused: false,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: true,
        });
        assert_eq!(library_unfocused, Some(Duration::from_millis(1000)));
    }

    #[test]
    fn frame_pacing_throttles_plain_or_missing_lyrics_instead_of_vsync_loop() {
        // When Lyrics tab is open without synced timestamps, `synced_lyrics_active` is false
        // and `now_playing_active` stays true -> ~30fps focused (or 500ms without Kawarp),
        // and 1 Hz unfocused, never `Duration::ZERO`.
        let plain_focused_kawarp = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(plain_focused_kawarp, Some(Duration::from_millis(33)));

        let plain_focused_static = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: false,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(plain_focused_static, Some(Duration::from_millis(500)));

        let plain_unfocused = compute_repaint_delay(FramePacingInput {
            window_focused: false,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: true,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: true,
        });
        assert_eq!(plain_unfocused, Some(Duration::from_millis(1000)));
    }

    #[test]
    fn hide_to_tray_forwards_queued_playback_actions_to_headless_and_tracks_quit() {
        let (tray_tx, tray_rx) = crossbeam_channel::unbounded();
        let (bg_tx, bg_rx) = crossbeam_channel::unbounded();

        tray_tx.send(TrayAction::PlayPause).unwrap();
        tray_tx.send(TrayAction::ShowRequested).unwrap();
        tray_tx.send(TrayAction::Next).unwrap();
        tray_tx.send(TrayAction::Previous).unwrap();

        assert!(!forward_pending_tray_playback_actions(&tray_rx, &bg_tx));
        assert!(matches!(bg_rx.try_recv(), Ok(BgAction::Toggle)));
        assert!(matches!(bg_rx.try_recv(), Ok(BgAction::Next)));
        assert!(matches!(bg_rx.try_recv(), Ok(BgAction::Previous)));
        assert!(bg_rx.try_recv().is_err());
        assert!(tray_rx.try_recv().is_err());

        tray_tx.send(TrayAction::Quit).unwrap();
        assert!(forward_pending_tray_playback_actions(&tray_rx, &bg_tx));
        assert!(bg_rx.try_recv().is_err());
    }

    #[test]
    fn frame_pacing_animates_ambient_glow_in_now_playing_and_idles_when_paused_or_static() {
        let glow_np = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: chrome::living_backdrop_motion_scale(BackdropStyle::AmbientGlow, true)
                > 0.0,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(glow_np, Some(Duration::from_millis(33)));

        let glow_library = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: chrome::living_backdrop_motion_scale(
                BackdropStyle::AmbientGlow,
                false,
            ) > 0.0,
            now_playing_active: false,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(glow_library, Some(Duration::from_millis(500)));

        let static_np = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: true,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: chrome::living_backdrop_motion_scale(BackdropStyle::StaticCover, true)
                > 0.0,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(static_np, Some(Duration::from_millis(500)));

        let glow_np_paused = compute_repaint_delay(FramePacingInput {
            window_focused: true,
            is_playing: false,
            toast_active: false,
            visible_spinner: false,
            animating_ui: false,
            kawarp_backdrop: chrome::living_backdrop_motion_scale(BackdropStyle::AmbientGlow, true)
                > 0.0,
            now_playing_active: true,
            synced_lyrics_active: false,
            user_idle: false,
        });
        assert_eq!(glow_np_paused, None);
    }

    #[test]
    fn global_paste_prioritizes_timestamped_bookmarks_over_embedded_soundcloud_url() {
        let tracklist_with_url =
            "00:30 Intro (https://soundcloud.com/artist/track)\n02:15 Drop https://on.soundcloud.com/4StF4uUVwjwwJevg7E";
        assert_eq!(
            classify_global_paste(tracklist_with_url, true, Some(300.0)),
            GlobalPasteAction::ImportBookmarks
        );

        // When Bookmarks is open but the user pastes a plain SoundCloud link / share snippet
        // with no timestamps, still open the SoundCloud link.
        let share = "Listen to Song on #SoundCloud\nhttps://on.soundcloud.com/4StF4uUVwjwwJevg7E";
        assert_eq!(
            classify_global_paste(share, true, Some(300.0)),
            GlobalPasteAction::OpenSoundCloudUrl(
                "https://on.soundcloud.com/4StF4uUVwjwwJevg7E".to_string()
            )
        );

        // When Bookmarks is closed, extracting the SoundCloud URL still works normally.
        assert_eq!(
            classify_global_paste(tracklist_with_url, false, Some(300.0)),
            GlobalPasteAction::OpenSoundCloudUrl("https://soundcloud.com/artist/track".to_string())
        );

        // Non-URL plain text falls through to Bookmarks feedback when open, or no-op when closed.
        assert_eq!(
            classify_global_paste("just plain notes", true, Some(300.0)),
            GlobalPasteAction::ImportBookmarks
        );
        assert_eq!(
            classify_global_paste("just plain notes", false, Some(300.0)),
            GlobalPasteAction::None
        );
    }

    #[test]
    fn open_idle_trim_schedule_debounces_and_fires_strictly_once() {
        let t0 = Instant::now();
        let mut sched = OpenIdleTrimSchedule::default();
        assert_eq!(sched.next_deadline(), None);
        assert!(!sched.poll_due(t0));

        // Burst activity pushes the single trim deadline out by OPEN_IDLE_TRIM_DELAY (8s).
        sched.note_activity(t0);
        assert_eq!(sched.next_deadline(), Some(t0 + OPEN_IDLE_TRIM_DELAY));
        assert!(!sched.poll_due(t0 + Duration::from_secs(4)));

        let t_burst2 = t0 + Duration::from_secs(5);
        sched.note_activity(t_burst2);
        assert_eq!(sched.next_deadline(), Some(t_burst2 + OPEN_IDLE_TRIM_DELAY));
        assert!(!sched.poll_due(t0 + OPEN_IDLE_TRIM_DELAY));

        // Fires strictly once when due, then disarms completely (never repeats while idle).
        assert!(sched.poll_due(t_burst2 + OPEN_IDLE_TRIM_DELAY));
        assert_eq!(sched.next_deadline(), None);
        assert!(!sched.poll_due(t_burst2 + OPEN_IDLE_TRIM_DELAY + Duration::from_secs(60)));

        // Clearing on hide/sleep cancels any pending open-window trim.
        sched.note_activity(t_burst2);
        sched.clear();
        assert_eq!(sched.next_deadline(), None);
    }

    #[test]
    fn deferred_config_save_waits_for_animation_settle_debounces_and_flushes_on_exit() {
        let t0 = Instant::now();
        let mut saver = DeferredConfigSave::default();
        assert!(!saver.poll_due(false, t0));
        assert_eq!(saver.next_deadline(), None);

        // Toggle while animating: never saves and never arms countdown mid-flight.
        saver.mark_dirty();
        assert!(!saver.poll_due(true, t0));
        assert_eq!(saver.next_deadline(), None);
        assert!(!saver.poll_due(true, t0 + Duration::from_secs(1)));
        assert_eq!(saver.next_deadline(), None);

        // Once settled, arms 400 ms debounce without blocking the settle frame itself.
        let t_settle = t0 + Duration::from_millis(250);
        assert!(!saver.poll_due(false, t_settle));
        assert_eq!(
            saver.next_deadline(),
            Some(t_settle + SIDEBAR_SAVE_DEBOUNCE)
        );
        assert!(!saver.poll_due(false, t_settle + Duration::from_millis(200)));

        // Re-animating mid-countdown cancels the deadline until motion settles again.
        assert!(!saver.poll_due(true, t_settle + Duration::from_millis(250)));
        assert_eq!(saver.next_deadline(), None);

        let t_settle2 = t_settle + Duration::from_millis(500);
        assert!(!saver.poll_due(false, t_settle2));
        assert!(saver.poll_due(false, t_settle2 + SIDEBAR_SAVE_DEBOUNCE));
        // Fires strictly once, then disarms completely (0 Hz idle).
        assert_eq!(saver.next_deadline(), None);
        assert!(!saver.poll_due(false, t_settle2 + Duration::from_secs(5)));

        // Closing the app before debounce elapses flushes synchronously once.
        saver.mark_dirty();
        assert!(!saver.poll_due(true, t_settle2));
        assert!(saver.take_pending_for_flush());
        assert!(!saver.take_pending_for_flush());
        assert!(!saver.poll_due(false, t_settle2 + Duration::from_secs(1)));
    }

    #[test]
    fn tab_leave_cleanup_plan_clears_heavy_caches_and_preserves_likes() {
        assert_eq!(
            plan_tab_leave_cleanup(NavTab::Likes, NavTab::Likes),
            TabLeaveCleanupPlan::default()
        );

        let from_discover = plan_tab_leave_cleanup(NavTab::Discover, NavTab::Likes);
        assert!(from_discover.clear_animations_and_media_caches);
        assert!(from_discover.clear_discover);
        assert!(from_discover.arm_font_atlas_reclaim);
        assert!(!from_discover.clear_search);

        let from_search = plan_tab_leave_cleanup(NavTab::Search, NavTab::Discover);
        assert!(from_search.clear_animations_and_media_caches);
        assert!(from_search.clear_search);

        let from_playlists = plan_tab_leave_cleanup(NavTab::Playlists, NavTab::Likes);
        assert!(from_playlists.clear_animations_and_media_caches);
        assert!(from_playlists.clear_playlist_tracks);

        let from_likes = plan_tab_leave_cleanup(NavTab::Likes, NavTab::Queue);
        assert!(from_likes.clear_animations_and_media_caches);
        assert!(from_likes.clear_likes_filter);
        assert!(!from_likes.clear_search);
        assert!(!from_likes.clear_playlist_tracks);
    }

    #[test]
    fn evict_non_imported_playlist_tracks_frees_remote_tracks_and_preserves_imported() {
        let mk_track = |id: u64| Track {
            id,
            title: format!("Track {id}"),
            ..Track::default()
        };
        let mk_playlist = |id: u64, title: &str, tracks: Vec<Track>| Playlist {
            id,
            title: title.to_string(),
            creator: "Tester".to_string(),
            creator_id: None,
            is_album: false,
            artwork_url: None,
            track_count: tracks.len(),
            tracks,
        };
        let imported = mk_playlist(9001, "Imported", vec![mk_track(1), mk_track(2)]);
        let mut playlists = vec![
            mk_playlist(10, "Remote A", vec![mk_track(10), mk_track(11)]),
            mk_playlist(20, "Remote B", vec![mk_track(20)]),
            imported.clone(),
        ];

        // Keeping playlist 10 clears only Remote B while preserving Remote A and Imported.
        assert_eq!(
            evict_non_imported_playlist_tracks(
                &mut playlists,
                std::slice::from_ref(&imported),
                Some(10)
            ),
            1
        );
        assert_eq!(playlists[0].tracks.len(), 2);
        assert!(playlists[1].tracks.is_empty());
        assert_eq!(playlists[1].tracks.capacity(), 0);
        assert_eq!(playlists[2].tracks.len(), 2);

        // Closing playlist (`None`) clears remaining remote tracks while keeping Imported intact.
        assert_eq!(
            evict_non_imported_playlist_tracks(
                &mut playlists,
                std::slice::from_ref(&imported),
                None
            ),
            1
        );
        assert!(playlists[0].tracks.is_empty());
        assert_eq!(playlists[0].tracks.capacity(), 0);
        assert_eq!(playlists[2].tracks.len(), 2);

        // Late PlaylistTracksLoaded responses are retained only while that playlist stays open
        // on the Playlists tab (or when it is an imported playlist).
        assert!(should_cache_loaded_library_playlist(
            NavTab::Playlists,
            Some(10),
            std::slice::from_ref(&imported),
            10,
        ));
        assert!(!should_cache_loaded_library_playlist(
            NavTab::Playlists,
            None,
            std::slice::from_ref(&imported),
            10,
        ));
        assert!(!should_cache_loaded_library_playlist(
            NavTab::Likes,
            Some(10),
            std::slice::from_ref(&imported),
            10,
        ));
        assert!(should_cache_loaded_library_playlist(
            NavTab::Likes,
            None,
            std::slice::from_ref(&imported),
            imported.id,
        ));
    }
}
