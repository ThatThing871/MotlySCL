// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Seamless `ytm-rs`-style main content stage:
//! - Frameless integrated top bar (centered/left search pill + single compact Account avatar
//!   button, respecting the top-right custom window controls).
//! - Clean edge-to-edge Search, Liked Tracks, Playlists (grid + detail hero), Queue,
//!   and Settings pages — and hides the search bar completely when Now Playing is open.

use egui::{
    pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Margin, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::api::lyrics::TrackLyrics;
use crate::api::made_for_you::{build_discover_shelves, DiscoverShelf, MadeForYouMix};
use crate::artwork::ArtworkCache;
use crate::audio::PlaybackSnapshot;
use crate::config::{AppConfig, TrackLayout};
use crate::i18n::{import_matching_label, tr, tracks_count, wrapped_export_btn_label, Language};
use crate::models::{
    FeedFilter, FeedItem, LoginBrowserTab, NavTab, Playlist, ProfileTab, RepeatMode, SearchMode,
    SettingsTab, StreamQuality, Track, User, UserProfile,
};

/// Memoized likes filter cache: `(raw_filter, likes_rev, filtered_indices)`.
/// Recomputed only when the filter string or likes list revision changes.
/// Stores indices rather than cloning `Track` structs on every filter keystroke/frame.
pub type LikesFilterCache = Option<(String, u64, Vec<usize>)>;

/// Memoized Discover shelves cache keyed by `(lang, auth_session_gen, discover_rev,
/// recent_history_rev, likes_rev)`. Recomputed only when an input revision changes
/// instead of cloning shelves and tracks every rendered frame.
pub type DiscoverShelvesCacheKey = (Language, u64, u64, u64, u64);
pub type DiscoverShelvesCache = Option<(DiscoverShelvesCacheKey, Vec<DiscoverShelf>)>;
use crate::ui::discover_shelf::{
    render_daily_mix_hero, render_horizontal_shelf, web_shelf_card, SHELF_CARD_W,
};
use crate::ui::feed_view::render_following_view;
use crate::ui::icons::{paint_lucide, LUCIDE_REFRESH, LUCIDE_SEARCH, LUCIDE_X};
use crate::ui::now_playing::{render_now_playing, NowPlayingAction, NowPlayingProps};
use crate::ui::player_bar::FLOATING_BAR_CLEARANCE;
use crate::ui::profile_view::{
    render_profile_view, user_card, ProfileViewAction, ProfileViewProps,
};
use crate::ui::settings_view::{render_settings_view, SettingsAction, SettingsViewProps};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, is_light_theme, lerp_color, regular, with_alpha,
    ui_text_muted, ui_text_primary, ui_text_secondary, ERROR_RED,
};
use crate::ui::titlebar::{drag_area, right_controls_width, TITLEBAR_HEIGHT};
use crate::ui::widgets::{
    chip_toggle, effective_track_like, empty_state, layout_mode_toggle, paint_scroll_edge_fade,
    paint_spinner, pill_button, playlist_card, render_playlist_detail, render_track_context_menu,
    render_tracks_in_layout, render_tracks_virtualized, track_row, RemoveTrackTarget,
    TrackListActions, TrackRowAction,
};
use crate::updater::{InstallChannel, UpdateInfo};
use crate::waveform::WaveformCache;

pub struct MainViewProps<'a> {
    pub active_tab: NavTab,
    pub settings_tab: &'a mut SettingsTab,
    pub browser_tab: &'a mut LoginBrowserTab,
    pub show_token: &'a mut bool,
    pub now_playing_open: bool,
    pub config: &'a mut AppConfig,
    pub artwork: &'a mut ArtworkCache,
    pub waveform: &'a mut WaveformCache,
    pub user: Option<&'a User>,
    pub token_input: &'a mut String,
    pub eq_preset_name: &'a mut String,
    pub auth_busy: bool,
    pub auth_error: Option<&'a str>,
    pub oauth_waiting_url: Option<&'a str>,
    pub oauth_waiting_host: Option<&'a str>,
    pub has_session_auth: bool,
    pub web_boost_input: &'a mut String,
    pub web_boost_busy: bool,
    pub web_boost_error: Option<&'a str>,
    pub discord_id_input: &'a mut String,
    pub lyricsplus_mirror_input: &'a mut String,
    pub output_devices: &'a [String],
    pub cache_bytes: u64,
    pub cache_tracks: usize,
    pub lyrics_cache_bytes: u64,
    pub lyrics_cache_tracks: usize,
    pub cfg_path: &'a str,
    pub data_dir: &'a str,
    pub cache_path: &'a str,
    pub crash_log_path: &'a str,
    pub storage_mode: crate::paths::StorageMode,
    pub current_track: Option<&'a Track>,
    pub current_quality: Option<StreamQuality>,
    pub snap: &'a PlaybackSnapshot,
    pub buffering: bool,
    pub repeat: RepeatMode,
    pub drag_seek: &'a mut Option<f64>,
    pub muted_restore: &'a mut Option<f32>,
    pub show_lyrics: &'a mut bool,
    pub lyrics: Option<&'a TrackLyrics>,
    pub lyrics_busy: bool,
    pub lyrics_error: Option<&'a str>,
    pub discover_kind: &'a mut String,
    pub discover_genre: &'a mut String,
    pub discover_tracks: &'a [Track],
    pub discover_playlists: &'a [Playlist],
    pub discover_system_shelves: &'a [DiscoverShelf],
    pub selected_discover_playlist: Option<&'a Playlist>,
    pub discover_busy: bool,
    pub discover_error: Option<&'a str>,
    pub auth_session_gen: u64,
    pub discover_rev: u64,
    pub recent_history_rev: u64,
    pub discover_shelves_cache: &'a mut DiscoverShelvesCache,
    pub feed_items: &'a [FeedItem],
    pub feed_filter: &'a mut FeedFilter,
    pub feed_has_more: bool,
    pub feed_busy: bool,
    pub feed_error: Option<&'a str>,
    pub import_open: &'a mut bool,
    pub import_input: &'a mut String,
    pub import_name: &'a mut String,
    pub import_busy: bool,
    pub import_progress: Option<(usize, usize)>,
    pub import_error: Option<&'a str>,
    pub search_query: &'a mut String,
    pub search_mode: &'a mut SearchMode,
    pub search_results: &'a [Track],
    pub search_has_more: bool,
    pub search_users: &'a [UserProfile],
    pub search_users_has_more: bool,
    pub search_busy: bool,
    pub search_error: Option<&'a str>,
    pub profile_view_open: bool,
    pub active_profile: Option<&'a UserProfile>,
    pub profile_tab: &'a mut ProfileTab,
    pub profile_popular: &'a [Track],
    pub profile_popular_cleared: bool,
    pub profile_tracks: &'a [Track],
    pub profile_tracks_has_more: bool,
    pub profile_tracks_busy: bool,
    pub profile_reposts: &'a [Track],
    pub profile_reposts_has_more: bool,
    pub profile_reposts_busy: bool,
    pub profile_reposts_loaded: bool,
    pub profile_playlists: &'a [Playlist],
    pub profile_selected_playlist: Option<&'a Playlist>,
    pub profile_likes: &'a [Track],
    pub profile_likes_has_more: bool,
    pub profile_likes_busy: bool,
    pub profile_likes_loaded: bool,
    pub profile_busy: bool,
    pub profile_follow_busy: bool,
    pub profile_error: Option<&'a str>,
    pub likes_tracks: &'a [Track],
    pub likes_rev: u64,
    pub likes_filter: &'a mut String,
    pub likes_filtered_cache: &'a mut LikesFilterCache,
    pub likes_has_more: bool,
    pub likes_busy: bool,
    pub likes_error: Option<&'a str>,
    pub playlists: &'a [Playlist],
    pub selected_playlist: Option<&'a Playlist>,
    pub can_delete_selected_playlist: bool,
    pub playlists_busy: bool,
    pub playlists_error: Option<&'a str>,
    pub queue: &'a [Track],
    pub queue_index: Option<usize>,
    pub recent_history: &'a [Track],
    pub queue_page_recent: &'a mut bool,
    pub available_update: Option<&'a UpdateInfo>,
    pub install_channel: InstallChannel,
    pub update_check_busy: bool,
    pub update_status_msg: Option<&'a str>,
    pub accent: Color32,
    pub now_playing_t: f32,
    pub dock_art_rect: Rect,
    pub rail_clear_x: f32,
    pub time: f64,
    pub frameless: bool,
}

#[derive(Default)]
pub struct MainViewAction {
    pub submit_search: Option<String>,
    pub clear_search: bool,
    pub search_mode_changed: bool,
    pub load_more_search: bool,
    pub refresh_discover: bool,
    pub refresh_feed: bool,
    pub load_more_feed: bool,
    pub open_discover_playlist: Option<Playlist>,
    pub play_discover_playlist: Option<Playlist>,
    pub close_discover_playlist: bool,
    pub open_made_for_you: Option<MadeForYouMix>,
    pub play_made_for_you: Option<MadeForYouMix>,
    pub track_layout_changed: bool,
    pub start_import_playlist: Option<(String, String)>,
    pub play_track_in_list: Option<(usize, Vec<Track>)>,
    pub play_track_in_list_at: Option<(usize, Vec<Track>, f64)>,
    pub toggle_play_pause: bool,
    pub seek_current_secs: Option<f64>,
    pub play_all_list: Option<Vec<Track>>,
    pub play_shuffled_list: Option<Vec<Track>>,
    pub play_queue_index: Option<usize>,
    pub remove_queue_index: Option<usize>,
    pub remove_list_track: Option<RemoveTrackTarget>,
    pub shuffle_queue: bool,
    pub clear_queue: bool,
    pub clear_recent_history: bool,
    pub export_wrapped: bool,
    pub enqueue_track: Option<Track>,
    pub play_next_track: Option<Track>,
    pub move_queue_item: Option<(usize, isize)>,
    pub toggle_like: Option<(u64, bool)>,
    pub load_more_likes: bool,
    pub refresh_likes: bool,
    pub open_playlist: Option<u64>,
    pub play_playlist: Option<u64>,
    pub delete_imported_playlist: Option<u64>,
    pub close_playlist: bool,
    pub refresh_playlists: bool,
    pub open_account_settings: bool,
    pub start_browser_oauth: bool,
    pub open_artist: Option<crate::ui::artist_links::ArtistTarget>,
    pub copy_track_link: Option<String>,
    pub profile: ProfileViewAction,
    pub now_playing: NowPlayingAction,
    pub settings: SettingsAction,
}

impl MainViewAction {
    fn apply_track_list(&mut self, t: TrackListActions) {
        if t.toggle_play_pause {
            self.toggle_play_pause = true;
        }
        if t.seek_current_secs.is_some() {
            self.seek_current_secs = t.seek_current_secs;
        }
        if t.play_track_in_list_at.is_some() {
            self.play_track_in_list_at = t.play_track_in_list_at;
        }
        if t.play_track_in_list.is_some() {
            self.play_track_in_list = t.play_track_in_list;
        }
        if t.toggle_like.is_some() {
            self.toggle_like = t.toggle_like;
        }
        if t.enqueue_track.is_some() {
            self.enqueue_track = t.enqueue_track;
        }
        if t.play_next_track.is_some() {
            self.play_next_track = t.play_next_track;
        }
        if t.copy_track_link.is_some() {
            self.copy_track_link = t.copy_track_link;
        }
        if t.open_artist.is_some() {
            self.open_artist = t.open_artist;
        }
    }

    fn apply_track_action(
        &mut self,
        track: &Track,
        current_id: Option<u64>,
        r: TrackRowAction,
        make_queue: impl FnOnce() -> (usize, Vec<Track>),
    ) {
        let mut sink = TrackListActions::default();
        sink.apply(track, current_id, r, make_queue);
        self.apply_track_list(sink);
    }

    fn apply_playlist_detail(&mut self, d: crate::ui::widgets::PlaylistDetailAction) {
        if d.layout_changed {
            self.track_layout_changed = true;
        }
        if let Some(cid) = d.open_creator {
            self.open_artist = Some(crate::ui::artist_links::ArtistTarget::ById(cid));
        }
        if let Some(list) = d.play_all {
            self.play_track_in_list = Some((0, list));
        }
        if let Some(list) = d.play_shuffled {
            self.play_shuffled_list = Some(list);
        }
        if d.toggle_play_pause {
            self.toggle_play_pause = true;
        }
        if d.seek_current_secs.is_some() {
            self.seek_current_secs = d.seek_current_secs;
        }
        if let Some(triple) = d.play_track_at_secs {
            self.play_track_in_list_at = Some(triple);
        }
        if let Some(pair) = d.play_track_at {
            self.play_track_in_list = Some(pair);
        }
        self.toggle_like = d.toggle_like;
        self.enqueue_track = d.enqueue_track;
        self.play_next_track = d.play_next_track;
        self.copy_track_link = d.copy_track_link;
        if let Some(aid) = d.open_artist {
            self.open_artist = Some(aid);
        }
    }
}

pub fn render_main_view(ctx: &egui::Context, props: MainViewProps<'_>) -> MainViewAction {
    let mut action = MainViewAction::default();
    let screen = ctx.content_rect();

    // Apple HIG Layer 1 (Content Layer): FULL-BLEED transparent CentralPanel spanning the entire
    // window (`screen.left()..screen.right()`) so Discover horizontal shelves and track lists
    // extend directly beneath the floating Order::Middle Liquid Glass Sidebar & Player Capsule.
    let frame = egui::Frame::NONE.fill(Color32::TRANSPARENT);

    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let stage = screen;
        ui.set_clip_rect(stage);

        // Smooth animated zoom-up Now Playing sheet (keeps shared-element flying cover visible
        // all the way to < 1 px of the Player Bar avatar slot before handing off cleanly)
        if props.now_playing_open || props.now_playing_t > 0.004 {
            let np_rect = Rect::from_min_max(
                pos2(stage.left() + 14.0, stage.top() + 8.0),
                pos2(stage.right() - 14.0, stage.bottom()),
            );
            let lyrics_sync_offset = props
                .current_track
                .map(|t| props.config.lyrics_offset_for(t.id))
                .unwrap_or(0.0);
            let mut np_ui = ui.new_child(egui::UiBuilder::new().max_rect(np_rect));
            action.now_playing = render_now_playing(
                &mut np_ui,
                NowPlayingProps {
                    artwork: props.artwork,
                    current_track: props.current_track,
                    current_quality: props.current_quality,
                    snap: props.snap,
                    buffering: props.buffering,
                    repeat: props.repeat,
                    drag_seek: props.drag_seek,
                    volume: &mut props.config.volume,
                    muted_restore: props.muted_restore,
                    show_remaining_time: &mut props.config.show_remaining_time,
                    queue: props.queue,
                    queue_index: props.queue_index,
                    show_lyrics: props.show_lyrics,
                    karaoke_lyrics: &mut props.config.karaoke_lyrics,
                    lyrics_sync_offset,
                    playback_speed: props.config.playback_speed,
                    enable_lyrics: props.config.enable_lyrics,
                    enable_radio: props.config.enable_radio,
                    lyrics: props.lyrics,
                    lyrics_busy: props.lyrics_busy,
                    lyrics_error: props.lyrics_error,
                    compact_rows: props.config.compact_rows,
                    accent: props.accent,
                    time: props.time,
                    slide_t: props.now_playing_t,
                    dock_art_rect: props.dock_art_rect,
                    frameless: props.frameless,
                    lang: props.config.language,
                },
            );
            return;
        }

        // Frameless top drag strip across the top of the content area (excluding top-right controls)
        let right_win_w = right_controls_width(props.frameless);
        drag_area(
            ui,
            Rect::from_min_size(
                stage.min,
                vec2(
                    (stage.width() - right_win_w - 8.0).max(80.0),
                    TITLEBAR_HEIGHT,
                ),
            ),
            "main_top",
            props.frameless,
        );

        // ── Smooth Page-Enter Slide Transition on Top-Level Tab / Playlist / Profile Change
        // Note: `*props.settings_tab` is deliberately excluded so clicking categories inside
        // Settings NEVER jolts the outer container or the stationary Settings left sidebar.
        let page_key = (
            if props.profile_view_open {
                250u8
            } else {
                props.active_tab as u8
            },
            if props.profile_view_open {
                props
                    .profile_selected_playlist
                    .map(|p| p.id)
                    .or_else(|| props.active_profile.map(|p| p.id))
            } else {
                props
                    .selected_discover_playlist
                    .map(|p| p.id)
                    .or_else(|| props.selected_playlist.map(|p| p.id))
            },
            if props.profile_view_open {
                *props.profile_tab as u8
            } else {
                0u8
            },
        );
        let slide_y = if !props.config.enable_backdrop_effects {
            0.0
        } else {
            let key_id = Id::new("motly_page_key");
            let time_id = Id::new("motly_page_t0");
            let changed = ctx.data_mut(|d| {
                let prev = d.get_temp::<(u8, Option<u64>, u8)>(key_id);
                if prev != Some(page_key) {
                    d.insert_temp(key_id, page_key);
                    d.insert_temp(time_id, props.time);
                    true
                } else {
                    false
                }
            });
            let t0 = ctx.data(|d| d.get_temp::<f64>(time_id).unwrap_or(props.time - 1.0));
            let elapsed = ((props.time - t0) / 0.18).clamp(0.0, 1.0) as f32;
            if changed || elapsed < 1.0 {
                ctx.request_repaint();
            }
            let eased = ease_out_cubic(if changed { 0.0 } else { elapsed });
            (1.0 - eased) * 6.0
        };

        // ── Main Scrollable Page Body ────────────────────────────────────────
        // - ALL pages (Discover Home, Track lists, Settings, Profile) are permanently anchored to
        //   the fixed compact rail margin (`rail_clear_x`) so expanding/collapsing the Liquid Glass
        //   Sidebar NEVER shifts Home or any list underneath.
        // - Discover Home still spans full-bleed horizontally so shelf cards scroll directly behind
        //   both the rail and the expanded Liquid Glass Sidebar.
        let is_discover_home = !props.profile_view_open
            && props.active_tab == NavTab::Discover
            && props.selected_discover_playlist.is_none();
        let top_inset = if is_discover_home {
            16.0
        } else if props.frameless {
            54.0
        } else {
            18.0
        };
        let rail_left = props
            .rail_clear_x
            .clamp(stage.left() + 18.0, (stage.right() - 280.0).max(stage.left() + 18.0));
        let discover_left_inset = (rail_left - stage.left())
            .clamp(22.0, (stage.width() - 320.0).max(22.0));
        let body_rect = if is_discover_home {
            Rect::from_min_max(
                pos2(stage.left(), stage.top() + top_inset + slide_y),
                stage.max,
            )
        } else {
            Rect::from_min_max(
                pos2(rail_left, stage.top() + top_inset + slide_y),
                pos2(stage.right() - 18.0, stage.bottom()),
            )
        };
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(body_rect));
        let current_id = props.current_track.map(|t| t.id);
        let is_playing = props.snap.is_playing;
        let position_secs = props.snap.position_secs;
        let compact = props.config.compact_rows;
        let lang = props.config.language;

        if props.profile_view_open {
            action.profile = render_profile_view(
                &mut body,
                ProfileViewProps {
                    profile: props.active_profile,
                    loading: props.profile_busy,
                    error: props.profile_error,
                    active_tab: props.profile_tab,
                    popular: props.profile_popular,
                    popular_cleared: props.profile_popular_cleared,
                    tracks: props.profile_tracks,
                    tracks_has_more: props.profile_tracks_has_more,
                    tracks_busy: props.profile_tracks_busy,
                    reposts: props.profile_reposts,
                    reposts_has_more: props.profile_reposts_has_more,
                    reposts_busy: props.profile_reposts_busy,
                    reposts_loaded: props.profile_reposts_loaded,
                    playlists: props.profile_playlists,
                    selected_playlist: props.profile_selected_playlist,
                    playlists_busy: props.playlists_busy || props.profile_busy,
                    likes: props.profile_likes,
                    likes_has_more: props.profile_likes_has_more,
                    likes_busy: props.profile_likes_busy,
                    likes_loaded: props.profile_likes_loaded,
                    current_user_id: props.user.map(|u| u.id),
                    follow_busy: props.profile_follow_busy,
                    current_track_id: current_id,
                    is_playing,
                    active_pos_secs: position_secs,
                    compact_rows: compact,
                    track_layout: &mut props.config.track_layout,
                    artwork: props.artwork,
                    waveform: props.waveform,
                    accent: props.accent,
                    time: props.time,
                    lang,
                },
            );
            if action.profile.layout_changed {
                action.track_layout_changed = true;
            }
        } else {
            match props.active_tab {
                NavTab::Discover => render_discover_tab(
                    &mut body,
                    props.user,
                    discover_left_inset,
                    right_win_w,
                    props.discover_kind,
                    props.discover_genre,
                    props.discover_tracks,
                    props.discover_playlists,
                    props.discover_system_shelves,
                    props.recent_history,
                    props.likes_tracks,
                    (
                        lang,
                        props.auth_session_gen,
                        props.discover_rev,
                        props.recent_history_rev,
                        props.likes_rev,
                    ),
                    props.discover_shelves_cache,
                    props.selected_discover_playlist,
                    props.playlists_busy,
                    props.discover_busy,
                    props.discover_error,
                    current_id,
                    is_playing,
                    position_secs,
                    compact,
                    &mut props.config.track_layout,
                    props.artwork,
                    props.waveform,
                    props.accent,
                    props.time,
                    lang,
                    &mut action,
                ),
                NavTab::Following => {
                    let fa = render_following_view(
                        &mut body,
                        props.user.is_some(),
                        props.feed_items,
                        props.feed_filter,
                        props.feed_has_more,
                        props.feed_busy,
                        props.feed_error,
                        current_id,
                        is_playing,
                        position_secs,
                        compact,
                        &mut props.config.track_layout,
                        props.artwork,
                        props.waveform,
                        props.accent,
                        props.time,
                        lang,
                    );
                    if fa.layout_changed {
                        action.track_layout_changed = true;
                    }
                    action.apply_track_list(fa.track);
                    if let Some(idx) = fa.remove_item_index {
                        action.remove_list_track = Some(RemoveTrackTarget::FollowingFeed(idx));
                    }
                    if fa.open_sign_in {
                        action.open_account_settings = true;
                    }
                    if fa.refresh {
                        action.refresh_feed = true;
                    }
                    if fa.load_more {
                        action.load_more_feed = true;
                    }
                }
                NavTab::Search => render_search_tab(
                    &mut body,
                    props.search_query,
                    props.search_mode,
                    props.search_results,
                    props.search_has_more,
                    props.search_users,
                    props.search_users_has_more,
                    props.recent_history,
                    props.search_busy,
                    props.search_error,
                    current_id,
                    is_playing,
                    position_secs,
                    compact,
                    &mut props.config.track_layout,
                    props.artwork,
                    props.waveform,
                    props.accent,
                    props.time,
                    lang,
                    &mut action,
                ),
                NavTab::Likes => render_likes_tab(
                    &mut body,
                    props.user,
                    props.likes_tracks,
                    props.likes_rev,
                    props.likes_filter,
                    props.likes_filtered_cache,
                    props.likes_has_more,
                    props.likes_busy,
                    props.likes_error,
                    current_id,
                    is_playing,
                    position_secs,
                    compact,
                    &mut props.config.track_layout,
                    props.artwork,
                    props.waveform,
                    props.accent,
                    props.time,
                    lang,
                    &mut action,
                ),
                NavTab::Playlists => render_playlists_tab(
                    &mut body,
                    props.user,
                    props.playlists,
                    props.selected_playlist,
                    props.can_delete_selected_playlist,
                    props.playlists_busy,
                    props.playlists_error,
                    props.config.enable_playlist_import,
                    props.import_open,
                    props.import_input,
                    props.import_name,
                    props.import_busy,
                    props.import_progress,
                    props.import_error,
                    current_id,
                    is_playing,
                    position_secs,
                    compact,
                    &mut props.config.track_layout,
                    props.artwork,
                    props.waveform,
                    props.accent,
                    props.time,
                    lang,
                    &mut action,
                ),
                NavTab::Queue => render_queue_tab(
                    &mut body,
                    props.queue,
                    props.queue_index,
                    props.recent_history,
                    props.queue_page_recent,
                    is_playing,
                    compact,
                    props.artwork,
                    props.accent,
                    props.time,
                    lang,
                    &mut action,
                ),
                NavTab::Settings => {
                    action.settings = render_settings_view(
                        &mut body,
                        SettingsViewProps {
                            active_tab: props.settings_tab,
                            browser_tab: props.browser_tab,
                            show_token: props.show_token,
                            config: props.config,
                            output_devices: props.output_devices,
                            cache_bytes: props.cache_bytes,
                            cache_tracks: props.cache_tracks,
                            user: props.user,
                            token_input: props.token_input,
                            eq_preset_name: props.eq_preset_name,
                            auth_busy: props.auth_busy,
                            auth_error: props.auth_error,
                            oauth_waiting_url: props.oauth_waiting_url,
                            oauth_waiting_host: props.oauth_waiting_host,
                            has_session_auth: props.has_session_auth,
                            web_boost_input: props.web_boost_input,
                            web_boost_busy: props.web_boost_busy,
                            web_boost_error: props.web_boost_error,
                            discord_id_input: props.discord_id_input,
                            lyricsplus_mirror_input: props.lyricsplus_mirror_input,
                            lyrics_cache_bytes: props.lyrics_cache_bytes,
                            lyrics_cache_tracks: props.lyrics_cache_tracks,
                            cfg_path: props.cfg_path,
                            data_dir: props.data_dir,
                            cache_path: props.cache_path,
                            crash_log_path: props.crash_log_path,
                            storage_mode: props.storage_mode,
                            available_update: props.available_update,
                            install_channel: props.install_channel,
                            update_check_busy: props.update_check_busy,
                            update_status_msg: props.update_status_msg,
                            accent: props.accent,
                            time: props.time,
                        },
                    );
                }
            }
        }

        // Apple HIG soft scroll-edge feathers at top & bottom edges of the Content Layer
        // (paints right before Order::Middle floating Player Capsule captures FBO 0).
        paint_scroll_edge_fade(
            ui.painter(),
            Rect::from_min_max(stage.min, pos2(stage.right(), stage.top() + 20.0)),
            true,
            0.16,
        );
        paint_scroll_edge_fade(
            ui.painter(),
            Rect::from_min_max(pos2(stage.left(), stage.bottom() - 36.0), stage.max),
            false,
            0.24,
        );
    });

    action
}

#[allow(clippy::too_many_arguments)]
fn render_search_tab(
    ui: &mut Ui,
    search_query: &mut String,
    mode: &mut SearchMode,
    results: &[Track],
    has_more: bool,
    user_results: &[UserProfile],
    user_has_more: bool,
    recent_history: &[Track],
    busy: bool,
    error: Option<&str>,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    track_layout: &mut TrackLayout,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
    action: &mut MainViewAction,
) {
    let s = tr(lang);

    // Inline Apple Glass Search Bar directly on the Search page so clicking the magnifying
    // glass in the left icon rail gives immediate typing without forcing the sidebar open.
    let bar_w = ui.available_width().clamp(220.0, 520.0);
    let (pill_rect, _) = ui.allocate_exact_size(vec2(bar_w, 38.0), Sense::hover());
    let edit_id = Id::new("motly_search_page_input");
    let focused = ui.ctx().memory(|m| m.has_focus(edit_id));
    let fh = anim_bool(ui.ctx(), Id::new("motly_search_page_focus"), focused, 0.16);
    let light = is_light_theme();
    let pill_fill = if light {
        Color32::from_rgba_unmultiplied(255, 255, 255, (195.0 + 45.0 * fh) as u8)
    } else {
        glass(0.08 + 0.05 * fh)
    };
    let pill_border = if fh > 0.05 {
        with_alpha(accent, 0.72 * fh)
    } else if light {
        Color32::from_rgba_unmultiplied(18, 22, 34, 24)
    } else {
        glass(0.14)
    };
    ui.painter()
        .rect_filled(pill_rect, CornerRadius::same(19), pill_fill);
    ui.painter().rect_stroke(
        pill_rect,
        CornerRadius::same(19),
        Stroke::new(1.0_f32, pill_border),
        StrokeKind::Inside,
    );
    let field_resp = ui
        .interact(pill_rect, Id::new("motly_search_page_pill"), Sense::click())
        .on_hover_cursor(CursorIcon::Text);
    paint_lucide(
        ui.ctx(),
        ui.painter(),
        LUCIDE_SEARCH,
        pos2(pill_rect.left() + 18.0, pill_rect.center().y),
        15.0,
        lerp_color(ui_text_muted(), ui_text_primary(), fh),
    );
    let text_rect = Rect::from_min_max(
        pos2(pill_rect.left() + 36.0, pill_rect.top() + 7.0),
        pos2(pill_rect.right() - 36.0, pill_rect.bottom() - 7.0),
    );
    let edit = ui.put(
        text_rect,
        egui::TextEdit::singleline(search_query)
            .id(edit_id)
            .frame(false)
            .font(regular(13.5))
            .text_color(ui_text_primary())
            .hint_text(
                egui::RichText::new(s.search_placeholder)
                    .font(regular(13.0))
                    .color(ui_text_muted()),
            ),
    );
    if field_resp.clicked() {
        edit.request_focus();
    }
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        let q = search_query.trim().to_string();
        if !q.is_empty() {
            action.submit_search = Some(q);
        }
    }
    let right_icon_c = pos2(pill_rect.right() - 18.0, pill_rect.center().y);
    if busy {
        paint_spinner(ui.painter(), right_icon_c, 6.5, time, accent);
    } else if !search_query.is_empty() {
        let xr = Rect::from_center_size(right_icon_c, Vec2::splat(24.0));
        let xresp = ui
            .interact(xr, Id::new("motly_search_page_clear"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(s.search_clear);
        if xresp.hovered() {
            ui.painter()
                .circle_filled(right_icon_c, 11.0, glass(0.12));
        }
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_X,
            right_icon_c,
            12.5,
            ui_text_secondary(),
        );
        if xresp.clicked() {
            search_query.clear();
            action.clear_search = true;
            edit.request_focus();
        }
    }
    ui.add_space(10.0);

    ui.horizontal(|ui| {
        if chip_toggle(ui, s.search_tab_tracks, *mode == SearchMode::Tracks, accent).clicked()
            && *mode != SearchMode::Tracks
        {
            *mode = SearchMode::Tracks;
            action.search_mode_changed = true;
        }
        if chip_toggle(ui, s.search_tab_users, *mode == SearchMode::Users, accent).clicked()
            && *mode != SearchMode::Users
        {
            *mode = SearchMode::Users;
            action.search_mode_changed = true;
        }
    });
    ui.add_space(10.0);

    if let Some(err) = error {
        ui.label(
            egui::RichText::new(err)
                .font(regular(13.0))
                .color(ERROR_RED),
        );
        ui.add_space(6.0);
    }

    if *mode == SearchMode::Users {
        if user_results.is_empty() {
            if busy {
                ui.add_space(48.0);
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
                });
            } else {
                empty_state(ui, s.search_users_empty_title, s.search_users_empty_sub);
            }
            return;
        }

        ui.label(
            egui::RichText::new(format!(
                "{}  ·  {}",
                s.search_users_label,
                user_results.len()
            ))
            .font(bold(20.0))
            .color(ui_text_primary()),
        );
        ui.add_space(10.0);

        ScrollArea::vertical()
            .id_salt("motly_search_users_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let gap = 14.0;
                let avail = ui.available_width().max(220.0);
                let cols = ((avail + gap) / 186.0).floor().max(1.0) as usize;
                let card_w =
                    ((avail - gap * (cols.saturating_sub(1)) as f32) / cols as f32).max(150.0);
                for chunk in user_results.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for u in chunk {
                            if user_card(ui, u, card_w, artwork, accent, lang) {
                                action.open_artist =
                                    Some(crate::ui::artist_links::ArtistTarget::ById(u.id));
                            }
                        }
                    });
                    ui.add_space(10.0);
                }
                if user_has_more {
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| {
                        if pill_button(
                            ui,
                            if busy { s.loading } else { s.load_more },
                            false,
                            accent,
                        )
                        .clicked()
                            && !busy
                        {
                            action.load_more_search = true;
                        }
                    });
                }
                ui.add_space(FLOATING_BAR_CLEARANCE);
            });
        return;
    }

    if results.is_empty() {
        if busy {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
            });
        } else if !recent_history.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{}  ·  {}",
                        s.queue_tab_recent,
                        recent_history.len()
                    ))
                    .font(bold(20.0))
                    .color(ui_text_primary()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if layout_mode_toggle(ui, track_layout, accent, lang) {
                        action.track_layout_changed = true;
                    }
                    ui.add_space(6.0);
                    if pill_button(ui, s.clear_history_btn, false, accent).clicked() {
                        action.clear_recent_history = true;
                    }
                    if pill_button(ui, s.play_all, true, accent).clicked() {
                        action.play_track_in_list = Some((0, recent_history.to_vec()));
                    }
                });
            });
            ui.add_space(10.0);

            ScrollArea::vertical()
                .id_salt("motly_search_recent_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some((i, r)) = render_tracks_in_layout(
                        ui,
                        "sr_rec",
                        *track_layout,
                        recent_history,
                        current_id,
                        is_playing,
                        active_pos_secs,
                        compact,
                        artwork,
                        waveform,
                        accent,
                        time,
                        lang,
                    ) {
                        if let Some(t) = recent_history.get(i) {
                            if r.remove {
                                action.remove_list_track =
                                    Some(RemoveTrackTarget::RecentHistory(i));
                            }
                            action.apply_track_action(t, current_id, r, || {
                                (i, recent_history.to_vec())
                            });
                        }
                    }
                    ui.add_space(FLOATING_BAR_CLEARANCE);
                });
        } else {
            empty_state(
                ui,
                s.search_empty_title,
                &crate::i18n::keys(s.search_empty_sub),
            );
        }
        return;
    }

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("{}  ·  {}", s.search_results_label, results.len()))
                .font(bold(20.0))
                .color(ui_text_primary()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if layout_mode_toggle(ui, track_layout, accent, lang) {
                action.track_layout_changed = true;
            }
            ui.add_space(6.0);
            if pill_button(ui, s.play_all, true, accent).clicked() {
                action.play_all_list = Some(results.to_vec());
            }
        });
    });
    ui.add_space(10.0);

    ScrollArea::vertical()
        .id_salt("motly_search_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some((i, r)) = render_tracks_in_layout(
                ui,
                "sr",
                *track_layout,
                results,
                current_id,
                is_playing,
                active_pos_secs,
                compact,
                artwork,
                waveform,
                accent,
                time,
                lang,
            ) {
                if let Some(t) = results.get(i) {
                    if r.remove {
                        action.remove_list_track = Some(RemoveTrackTarget::Search(i));
                    }
                    action.apply_track_action(t, current_id, r, || (i, results.to_vec()));
                }
            }
            if has_more {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if pill_button(
                        ui,
                        if busy { s.loading } else { s.load_more },
                        false,
                        accent,
                    )
                    .clicked()
                        && !busy
                    {
                        action.load_more_search = true;
                    }
                });
            }
            ui.add_space(FLOATING_BAR_CLEARANCE);
        });
}

#[allow(clippy::too_many_arguments)]
fn render_likes_tab(
    ui: &mut Ui,
    user: Option<&User>,
    tracks: &[Track],
    likes_rev: u64,
    filter: &mut String,
    cache: &mut LikesFilterCache,
    has_more: bool,
    busy: bool,
    error: Option<&str>,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    track_layout: &mut TrackLayout,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
    action: &mut MainViewAction,
) {
    let s = tr(lang);
    if user.is_none() {
        empty_state(ui, s.likes_signin_title, s.likes_signin_sub);
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                if pill_button(ui, s.signin_with_soundcloud, true, accent).clicked() {
                    action.start_browser_oauth = true;
                }
                if pill_button(ui, s.account_settings_btn, false, accent).clicked() {
                    action.open_account_settings = true;
                }
            });
        });
        return;
    }

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(s.likes_title)
                .font(bold(22.0))
                .color(ui_text_primary()),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(tracks_count(lang, tracks.len()))
                .font(regular(13.0))
                .color(ui_text_muted()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if layout_mode_toggle(ui, track_layout, accent, lang) {
                action.track_layout_changed = true;
            }
            ui.add_space(6.0);
            let (rr, rresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            let rresp = rresp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.likes_refresh_tip);
            ui.painter().circle_filled(
                rr.center(),
                15.0,
                glass(if rresp.hovered() { 0.14 } else { 0.06 }),
            );
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_REFRESH,
                rr.center(),
                15.0,
                ui_text_primary(),
            );
            if rresp.clicked() && !busy {
                action.refresh_likes = true;
            }

            if !tracks.is_empty() {
                if pill_button(ui, s.shuffle_btn, false, accent).clicked() {
                    action.play_shuffled_list = Some(tracks.to_vec());
                }
                if pill_button(ui, s.play_btn, true, accent).clicked() {
                    action.play_track_in_list = Some((0, tracks.to_vec()));
                }
            }
        });
    });

    ui.add_space(8.0);
    // Sleek pill-styled inline filter box
    let (fr, fclick) = ui.allocate_exact_size(
        vec2(ui.available_width().clamp(160.0, 280.0), 32.0),
        Sense::click(),
    );
    let fclick = fclick.on_hover_cursor(CursorIcon::Text);
    let fid = Id::new("motly_likes_filter_input");
    let f_focused = ui.ctx().memory(|m| m.has_focus(fid));
    ui.painter().rect_filled(
        fr,
        CornerRadius::same(16),
        glass(if f_focused { 0.11 } else { 0.065 }),
    );
    ui.painter().rect_stroke(
        fr,
        CornerRadius::same(16),
        Stroke::new(
            1.0_f32,
            if f_focused {
                with_alpha(accent, 0.65)
            } else {
                glass(0.09)
            },
        ),
        StrokeKind::Inside,
    );
    paint_lucide(
        ui.ctx(),
        ui.painter(),
        LUCIDE_SEARCH,
        pos2(fr.left() + 16.0, fr.center().y),
        14.0,
        if f_focused {
            ui_text_primary()
        } else {
            ui_text_secondary()
        },
    );
    let f_inner = Rect::from_min_max(
        pos2(fr.left() + 32.0, fr.top() + 4.0),
        pos2(fr.right() - 12.0, fr.bottom() - 4.0),
    );
    let f_edit = ui.put(
        f_inner,
        egui::TextEdit::singleline(filter)
            .id(fid)
            .frame(false)
            .font(regular(13.0))
            .text_color(ui_text_primary())
            .hint_text(
                egui::RichText::new(s.likes_filter_hint)
                    .font(regular(13.0))
                    .color(ui_text_secondary()),
            ),
    );
    if fclick.clicked() {
        f_edit.request_focus();
    }
    if let Some(err) = error {
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(err)
                .font(regular(13.0))
                .color(ERROR_RED),
        );
    }
    ui.add_space(8.0);

    // Recompute only when raw filter string or likes list revision changes (zero alloc on idle frames,
    // and zero per-track heap allocation when filtering ASCII queries).
    let valid = cache
        .as_ref()
        .is_some_and(|(f, rev, _)| f == filter && *rev == likes_rev);
    if !valid {
        let needle = filter.trim().to_lowercase();
        let needle_ascii = needle.is_ascii();
        let new_indices: Vec<usize> = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                needle.is_empty()
                    || matches_filter(&t.title, &needle, needle_ascii)
                    || matches_filter(&t.artist, &needle, needle_ascii)
            })
            .map(|(i, _)| i)
            .collect();
        *cache = Some((filter.clone(), likes_rev, new_indices));
    }
    let visible_indices: &[usize] = cache.as_ref().map(|(_, _, v)| v.as_slice()).unwrap_or(&[]);

    if visible_indices.is_empty() {
        if busy {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
            });
        } else {
            empty_state(ui, s.likes_empty_match_title, s.likes_empty_match_sub);
        }
        return;
    }

    let load_more_label = has_more.then_some(if busy { s.loading } else { s.load_more_likes });
    let virt = render_tracks_virtualized(
        ui,
        *track_layout,
        "motly_likes_virt_scroll",
        "lk_virt",
        visible_indices.len(),
        |display_idx| {
            visible_indices
                .get(display_idx)
                .and_then(|&orig_idx| tracks.get(orig_idx))
                .map(|t| (t, None, None))
        },
        current_id,
        is_playing,
        active_pos_secs,
        compact,
        artwork,
        waveform,
        accent,
        time,
        lang,
        load_more_label,
        busy,
    );
    if let Some((display_idx, r)) = virt.hit {
        if let Some((orig_idx, track)) = visible_indices
            .get(display_idx)
            .and_then(|&orig_idx| tracks.get(orig_idx).map(|track| (orig_idx, track)))
        {
            if r.remove {
                action.remove_list_track = Some(RemoveTrackTarget::Likes(orig_idx));
            }
            action.apply_track_action(track, current_id, r, || {
                let list: Vec<Track> = visible_indices
                    .iter()
                    .filter_map(|&i| tracks.get(i).cloned())
                    .collect();
                (display_idx, list)
            });
        }
    }
    let auto_load_more =
        virt.near_bottom && has_more && !busy && error.is_none() && filter.trim().is_empty();
    if virt.load_more_clicked || auto_load_more {
        action.load_more_likes = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_discover_mix_shelf(
    ui: &mut Ui,
    shelf_idx: usize,
    shelf: &DiscoverShelf,
    header_left_inset: f32,
    peek_under_sidebar_px: f32,
    artwork: &mut ArtworkCache,
    accent: Color32,
    action: &mut MainViewAction,
) {
    render_horizontal_shelf(
        ui,
        ("disc_shelf", shelf_idx, shelf.title.as_str()),
        &shelf.title,
        shelf.subtitle.as_deref(),
        header_left_inset,
        peek_under_sidebar_px,
        accent,
        |ui| {
            for (idx, mix) in shelf.items.iter().enumerate() {
                if mix.system_urn.is_none()
                    && mix.playlist_id.is_none()
                    && mix.seed_tracks.is_empty()
                {
                    continue;
                }
                let (open, play, _) = web_shelf_card(
                    ui,
                    ("mfy_card", shelf_idx, idx),
                    SHELF_CARD_W,
                    &mix.title,
                    &mix.subtitle,
                    mix.artwork_url.as_deref(),
                    false,
                    artwork,
                    accent,
                );
                if play {
                    action.play_made_for_you = Some(mix.clone());
                } else if open {
                    action.open_made_for_you = Some(mix.clone());
                }
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn render_discover_tab(
    ui: &mut Ui,
    user: Option<&User>,
    left_inset: f32,
    right_win_w: f32,
    kind: &mut String,
    genre: &mut String,
    tracks: &[Track],
    discover_playlists: &[Playlist],
    discover_system_shelves: &[DiscoverShelf],
    recent_history: &[Track],
    likes_tracks: &[Track],
    shelves_cache_key: DiscoverShelvesCacheKey,
    discover_shelves_cache: &mut DiscoverShelvesCache,
    selected_discover_playlist: Option<&Playlist>,
    pl_tracks_busy: bool,
    busy: bool,
    error: Option<&str>,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    track_layout: &mut TrackLayout,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
    action: &mut MainViewAction,
) {
    let s = tr(lang);
    let title = match lang {
        Language::Vietnamese => "Khám phá âm nhạc",
        Language::German => "Entdecken",
        Language::Russian => "Обзор",
        Language::Spanish => "Explorar",
        Language::ChineseSimplified => "发现音乐",
        Language::English => "Discover",
    };

    if let Some(pl) = selected_discover_playlist {
        let d = render_playlist_detail(
            ui,
            title,
            pl,
            false,
            pl_tracks_busy,
            current_id,
            is_playing,
            active_pos_secs,
            compact,
            track_layout,
            artwork,
            waveform,
            accent,
            time,
            lang,
        );
        if d.back {
            action.close_discover_playlist = true;
        }
        if let Some(idx) = d.remove_track_index {
            action.remove_list_track = Some(RemoveTrackTarget::DiscoverPlaylist(idx));
        }
        action.apply_playlist_detail(d);
        return;
    }

    let (month, day) = crate::time_fmt::today_month_day();
    let date_watermark = format!("{month:02}/{day:02}");
    let date_eyebrow = match lang {
        Language::Vietnamese => format!("{day:02}/{month:02} · GỢI Ý HÔM NAY"),
        Language::German => format!("{day:02}.{month:02} · FÜR DICH"),
        Language::Russian => format!("{day:02}.{month:02} · ПОДБОРКА ДНЯ"),
        Language::Spanish => format!("{day:02}/{month:02} · PARA TI"),
        Language::ChineseSimplified => format!("{month}月{day}日 · 每日推荐"),
        Language::English => format!("{month:02}/{day:02} · MADE FOR YOU"),
    };
    let greeting = match (user, lang) {
        (Some(u), Language::Vietnamese) => format!("Chào mừng trở lại, {}", u.username),
        (Some(u), Language::German) => format!("Willkommen zurück, {}", u.username),
        (Some(u), Language::Russian) => format!("С возвращением, {}", u.username),
        (Some(u), Language::Spanish) => format!("Hola de nuevo, {}", u.username),
        (Some(u), Language::ChineseSimplified) => format!("欢迎回来，{}", u.username),
        (Some(u), Language::English) => format!("Welcome back, {}", u.username),
        (None, _) => title.to_string(),
    };

    let full_w = ui.available_width().max(320.0);
    let content_w = (full_w - left_inset - 22.0).max(260.0);
    let peek_px = if left_inset > 150.0 { 76.0 } else { 0.0 };

    // PureTune airy greeting header (indented right beside the Liquid Glass Sidebar)
    ui.horizontal(|ui| {
        ui.add_space(left_inset);
        ui.vertical(|ui| {
            ui.set_width(content_w);
            ui.label(
                egui::RichText::new(&date_eyebrow)
                    .font(crate::ui::theme::semibold(10.5))
                    .color(ui_text_muted()),
            );
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                ui.label(
                    egui::RichText::new(&greeting)
                        .font(bold(24.0))
                        .color(ui_text_primary()),
                );
                let (rr, rresp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                let rresp = rresp.on_hover_cursor(CursorIcon::PointingHand);
                ui.painter().circle_filled(
                    rr.center(),
                    14.0,
                    glass(if rresp.hovered() { 0.14 } else { 0.06 }),
                );
                paint_lucide(
                    ui.ctx(),
                    ui.painter(),
                    LUCIDE_REFRESH,
                    rr.center(),
                    14.5,
                    ui_text_primary(),
                );
                if rresp.clicked() && !busy {
                    action.refresh_discover = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if right_win_w > 0.0 {
                        ui.add_space(right_win_w);
                    }
                    if layout_mode_toggle(ui, track_layout, accent, lang) {
                        action.track_layout_changed = true;
                    }
                });
            });

            if let Some(err) = error {
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(err)
                        .font(regular(13.0))
                        .color(ERROR_RED),
                );
            }
        });
    });
    ui.add_space(10.0);

    let cache_hit = discover_shelves_cache
        .as_ref()
        .is_some_and(|(k, _)| *k == shelves_cache_key);
    if !cache_hit {
        *discover_shelves_cache = Some((
            shelves_cache_key,
            build_discover_shelves(
                lang,
                discover_system_shelves,
                recent_history,
                likes_tracks,
                tracks,
            ),
        ));
    }
    let discover_shelves: &[DiscoverShelf] = discover_shelves_cache
        .as_ref()
        .map_or(&[], |(_, shelves)| shelves.as_slice());
    let recent_slice = &recent_history[..recent_history.len().min(15)];
    let has_shelves = !discover_shelves.is_empty() || !recent_slice.is_empty();

    if tracks.is_empty() && !has_shelves {
        if busy {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
            });
        } else {
            empty_state(
                ui,
                title,
                match lang {
                    Language::Vietnamese => "Bấm làm mới để tải bảng xếp hạng SoundCloud.",
                    Language::German => "Klicke auf Aktualisieren, um SoundCloud-Charts zu laden.",
                    Language::Russian => "Нажмите «Обновить», чтобы загрузить чарты SoundCloud.",
                    Language::Spanish => "Pulsa actualizar para cargar las listas de SoundCloud.",
                    Language::ChineseSimplified => "点击刷新以加载 SoundCloud 榜单。",
                    Language::English => "Click refresh to load SoundCloud charts.",
                },
            );
        }
        return;
    }

    ScrollArea::vertical()
        .id_salt(("motly_discover_scroll", kind.as_str(), genre.as_str()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 0. Signature PureTune "Daily Mix / Made For You" Liquid Glass Hero Card
            let hero_tracks: &[Track] = if !tracks.is_empty() {
                tracks
            } else if !likes_tracks.is_empty() {
                likes_tracks
            } else {
                recent_slice
            };
            if !hero_tracks.is_empty() {
                let hero_title = match lang {
                    Language::Vietnamese => "Gợi ý hôm nay",
                    Language::German => "Täglicher Mix",
                    Language::Russian => "Подборка дня",
                    Language::Spanish => "Mix diario",
                    Language::ChineseSimplified => "每日推荐",
                    Language::English => "Daily Mix",
                };
                ui.horizontal(|ui| {
                    ui.add_space(left_inset);
                    ui.vertical(|ui| {
                        ui.set_width(content_w);
                        if let Some(idx) = render_daily_mix_hero(
                            ui,
                            &date_eyebrow,
                            hero_title,
                            &date_watermark,
                            s.play_btn,
                            hero_tracks,
                            artwork,
                            accent,
                            lang,
                        ) {
                            action.play_track_in_list = Some((idx, hero_tracks.to_vec()));
                        }
                    });
                });
            }

            // 1. Primary personalized shelf as compact square cards
            if let Some(first_shelf) = discover_shelves.first() {
                render_discover_mix_shelf(
                    ui,
                    0,
                    first_shelf,
                    left_inset,
                    peek_px,
                    artwork,
                    accent,
                    action,
                );
            }

            // 2. "Recently played" compact square horizontal shelf (0 extra requests)
            if !recent_slice.is_empty() {
                render_horizontal_shelf(
                    ui,
                    "disc_recent_shelf",
                    s.mfy_recent_title,
                    None,
                    left_inset,
                    peek_px,
                    accent,
                    |ui| {
                        for (idx, track) in recent_slice.iter().enumerate() {
                            let cover = track
                                .artwork_url
                                .as_deref()
                                .or(track.artist_avatar_url.as_deref());
                            let (open, play, card_resp) = web_shelf_card(
                                ui,
                                ("disc_rec", idx, track.id),
                                SHELF_CARD_W,
                                &track.title,
                                &track.artist,
                                cover,
                                current_id == Some(track.id),
                                artwork,
                                accent,
                            );
                            let mut r = TrackRowAction::default();
                            render_track_context_menu(&card_resp, track, false, lang, &mut r);
                            if open || play {
                                r.play = true;
                            }
                            if r.any_triggered() {
                                if r.remove {
                                    action.remove_list_track =
                                        Some(RemoveTrackTarget::RecentHistory(idx));
                                }
                                action.apply_track_action(track, current_id, r, || {
                                    (idx, recent_slice.to_vec())
                                });
                            }
                        }
                    },
                );
            }

            // 3. Remaining personalized shelves ("Made For You", Artist Mixes, Replay / Playback...)
            for (offset, shelf) in discover_shelves.iter().skip(1).enumerate() {
                render_discover_mix_shelf(
                    ui,
                    offset + 1,
                    shelf,
                    left_inset,
                    peek_px,
                    artwork,
                    accent,
                    action,
                );
            }

            // 4. Recommended genre playlists as compact square cards
            if !discover_playlists.is_empty() {
                let pls_title = match lang {
                    Language::Vietnamese => "Playlist gợi ý cho bạn",
                    Language::German => "Empfohlene Playlists",
                    Language::Russian => "Рекомендуемые плейлисты",
                    Language::Spanish => "Playlists recomendadas",
                    Language::ChineseSimplified => "推荐歌单",
                    Language::English => "Recommended Playlists",
                };
                render_horizontal_shelf(
                    ui,
                    ("disc_pls_shelf", genre.as_str()),
                    pls_title,
                    None,
                    left_inset,
                    peek_px,
                    accent,
                    |ui| {
                        for (idx, pl) in discover_playlists.iter().enumerate() {
                            let (open, play, _) = web_shelf_card(
                                ui,
                                ("disc_pl", idx, pl.id),
                                SHELF_CARD_W,
                                &pl.title,
                                &pl.creator,
                                pl.artwork_url.as_deref(),
                                false,
                                artwork,
                                accent,
                            );
                            if play {
                                action.play_discover_playlist = Some(pl.clone());
                            } else if open {
                                action.open_discover_playlist = Some(pl.clone());
                            }
                        }
                    },
                );
            }

            // 5. Charts & Trending + Genre Filter section below personalized shelves (indented beside Sidebar)
            ui.horizontal(|ui| {
                ui.add_space(left_inset);
                ui.vertical(|ui| {
                    ui.set_width(content_w);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                        ui.label(
                            egui::RichText::new(match lang {
                                Language::Vietnamese => "Bảng xếp hạng & Thịnh hành",
                                Language::German => "Charts & Trends",
                                Language::Russian => "Чарты и тренды",
                                Language::Spanish => "Listas y tendencias",
                                Language::ChineseSimplified => "榜单与热门",
                                Language::English => "Charts & Trending",
                            })
                            .font(bold(17.5))
                            .color(ui_text_primary()),
                        );
                        ui.add_space(4.0);
                        let (trend_lbl, top_lbl) = match lang {
                            Language::Vietnamese => ("Thịnh hành", "Top 50"),
                            Language::German => ("Im Trend", "Top 50"),
                            Language::Russian => ("В тренде", "Топ 50"),
                            Language::Spanish => ("Tendencias", "Top 50"),
                            Language::ChineseSimplified => ("热门趋势", "Top 50"),
                            Language::English => ("Trending", "Top 50"),
                        };
                        if chip_toggle(ui, trend_lbl, kind == "trending", accent).clicked()
                            && kind != "trending"
                        {
                            *kind = "trending".to_string();
                            action.refresh_discover = true;
                        }
                        if chip_toggle(ui, top_lbl, kind == "top", accent).clicked()
                            && kind != "top"
                        {
                            *kind = "top".to_string();
                            action.refresh_discover = true;
                        }
                        if !tracks.is_empty() {
                            if pill_button(ui, s.play_btn, true, accent).clicked() {
                                action.play_track_in_list = Some((0, tracks.to_vec()));
                            }
                            if pill_button(ui, s.shuffle_btn, false, accent).clicked() {
                                action.play_shuffled_list = Some(tracks.to_vec());
                            }
                        }
                    });

                    ui.add_space(8.0);
                    let genres: &[(&str, &str, &str)] = &[
                        ("all-music", "All Music", "Tất cả"),
                        ("electronic", "Electronic", "Electronic"),
                        ("hiphoprap", "Hip-Hop & Rap", "Hip-Hop & Rap"),
                        ("pop", "Pop", "Pop"),
                        ("rbsoul", "R&B & Soul", "R&B & Soul"),
                        ("rock", "Rock", "Rock"),
                        ("indie", "Indie", "Indie"),
                        ("ambient", "Ambient / Lo-Fi", "Ambient / Lo-Fi"),
                        ("danceedm", "Dance & EDM", "Dance & EDM"),
                        ("house", "House", "House"),
                        ("jazzblues", "Jazz & Blues", "Jazz & Blues"),
                    ];
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for &(slug, en, vi) in genres {
                            let lbl = match lang {
                                Language::Vietnamese => vi,
                                Language::German if slug == "all-music" => "Alle Genres",
                                Language::Russian if slug == "all-music" => "Вся музыка",
                                Language::Spanish if slug == "all-music" => "Toda la música",
                                Language::ChineseSimplified if slug == "all-music" => "全部音乐",
                                _ => en,
                            };
                            if chip_toggle(ui, lbl, genre == slug, accent).clicked()
                                && genre != slug
                            {
                                *genre = slug.to_string();
                                action.refresh_discover = true;
                            }
                        }
                    });
                    ui.add_space(10.0);

                    if tracks.is_empty() && busy {
                        ui.add_space(16.0);
                        ui.vertical_centered(|ui| {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                            paint_spinner(ui.painter(), r.center(), 10.0, time, accent);
                        });
                    }

                    if let Some((idx, r)) = render_tracks_in_layout(
                        ui,
                        "disc",
                        *track_layout,
                        tracks,
                        current_id,
                        is_playing,
                        active_pos_secs,
                        compact,
                        artwork,
                        waveform,
                        accent,
                        time,
                        lang,
                    ) {
                        if let Some(track) = tracks.get(idx) {
                            if r.remove {
                                action.remove_list_track =
                                    Some(RemoveTrackTarget::DiscoverCharts(idx));
                            }
                            action.apply_track_action(track, current_id, r, || {
                                (idx, tracks.to_vec())
                            });
                        }
                    }
                    ui.add_space(FLOATING_BAR_CLEARANCE);
                });
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn render_playlists_tab(
    ui: &mut Ui,
    user: Option<&User>,
    playlists: &[Playlist],
    selected: Option<&Playlist>,
    can_delete_selected: bool,
    busy: bool,
    error: Option<&str>,
    import_enabled: bool,
    import_open: &mut bool,
    import_input: &mut String,
    import_name: &mut String,
    import_busy: bool,
    import_progress: Option<(usize, usize)>,
    import_error: Option<&str>,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    track_layout: &mut TrackLayout,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
    action: &mut MainViewAction,
) {
    let s = tr(lang);

    if let Some(pl) = selected {
        let d = render_playlist_detail(
            ui,
            s.playlists_title,
            pl,
            can_delete_selected,
            busy,
            current_id,
            is_playing,
            active_pos_secs,
            compact,
            track_layout,
            artwork,
            waveform,
            accent,
            time,
            lang,
        );
        if d.back {
            action.close_playlist = true;
        }
        if let Some(pid) = d.delete_playlist {
            action.delete_imported_playlist = Some(pid);
        }
        if let Some(idx) = d.remove_track_index {
            action.remove_list_track = Some(RemoveTrackTarget::Playlist {
                playlist_id: pl.id,
                index: idx,
            });
        }
        action.apply_playlist_detail(d);
        return;
    }

    if !import_enabled {
        *import_open = false;
    }

    // ── Playlists Header + 3rd-Party Import Toggle ───────────────────────────
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        ui.label(
            egui::RichText::new(s.playlists_title)
                .font(bold(22.0))
                .color(ui_text_primary()),
        );
        if import_enabled {
            let import_lbl = match lang {
                Language::Vietnamese => "+ Nhập Playlist (YouTube, Spotify, Apple...)",
                Language::German => "+ Playlist importieren (YouTube, Spotify...)",
                Language::Russian => "+ Импорт плейлиста (YouTube, Spotify...)",
                Language::Spanish => "+ Importar Playlist (YouTube, Spotify...)",
                Language::ChineseSimplified => "+ 导入歌单（YouTube、Spotify 等）",
                Language::English => "+ Import Playlist (YouTube, Spotify, Apple...)",
            };
            if chip_toggle(ui, import_lbl, *import_open, accent).clicked() {
                *import_open = !*import_open;
            }
        }
        let (rr, rresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let rresp = rresp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(s.playlists_refresh_tip);
        ui.painter().circle_filled(
            rr.center(),
            15.0,
            glass(if rresp.hovered() { 0.14 } else { 0.06 }),
        );
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_REFRESH,
            rr.center(),
            15.0,
            ui_text_primary(),
        );
        if rresp.clicked() && !busy {
            action.refresh_playlists = true;
        }
    });

    if import_enabled && *import_open {
        ui.add_space(10.0);
        egui::Frame::NONE
            .fill(glass(0.06))
            .corner_radius(CornerRadius::same(14))
            .stroke(Stroke::new(1.0_f32, glass(0.10)))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(match lang {
                        Language::Vietnamese => "Đồng bộ Playlist từ YouTube, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso",
                        Language::German => "Playlist importieren von YouTube, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso",
                        Language::Russian => "Импорт плейлиста из YouTube, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso",
                        Language::Spanish => "Importar playlist desde YouTube, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso",
                        Language::ChineseSimplified => "从 YouTube、Spotify、Apple Music、Deezer、Tidal、Amazon Music、Resso 导入歌单",
                        Language::English => "Import Playlist from YouTube, Spotify, Apple Music, Deezer, Tidal, Amazon Music, Resso",
                    })
                    .font(crate::ui::theme::semibold(14.0))
                    .color(ui_text_primary()),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(match lang {
                        Language::Vietnamese => "Dán link playlist công khai HOẶC danh sách bài hát (mỗi dòng: Nghệ sĩ - Tên bài hát hoặc CSV):",
                        Language::German => "Öffentlichen Playlist-Link ODER Titelliste einfügen (pro Zeile: Künstler - Titel oder CSV):",
                        Language::Russian => "Вставьте публичную ссылку на плейлист ИЛИ список треков (Исполнитель - Название или CSV):",
                        Language::Spanish => "Pega un enlace público de playlist O una lista de pistas (Artista - Título o CSV):",
                        Language::ChineseSimplified => "粘贴公开歌单链接或曲目列表（每行：艺人 - 歌名 或 CSV）：",
                        Language::English => "Paste a public playlist URL OR a track list (one per line: Artist - Title or CSV):",
                    })
                    .font(regular(12.0))
                    .color(ui_text_secondary()),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    ui.label(
                        egui::RichText::new(match lang {
                            Language::Vietnamese => "Tên playlist (tuỳ chọn):",
                            Language::German => "Playlist-Name (optional):",
                            Language::Russian => "Название плейлиста (необяз.):",
                            Language::Spanish => "Nombre de playlist (opcional):",
                            Language::ChineseSimplified => "歌单名称（可选）：",
                            Language::English => "Playlist name (optional):",
                        })
                        .font(regular(12.5))
                        .color(ui_text_secondary()),
                    );
                    ui.add(
                        egui::TextEdit::singleline(import_name)
                            .text_color(ui_text_primary())
                            .desired_width(ui.available_width().clamp(140.0, 240.0))
                            .hint_text(s.import_name_hint),
                    );
                });
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::multiline(import_input)
                        .text_color(ui_text_primary())
                        .desired_rows(3)
                        .desired_width(ui.available_width())
                        .hint_text(s.import_hint_text),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    let btn_lbl = if import_busy {
                        if let Some((cur, tot)) = import_progress {
                            import_matching_label(lang, cur, tot)
                        } else {
                            s.import_starting_btn.to_string()
                        }
                    } else {
                        match lang {
                            Language::Vietnamese => "Bắt đầu đồng bộ",
                            Language::German => "In MotlySCL importieren",
                            Language::Russian => "Импортировать в MotlySCL",
                            Language::Spanish => "Importar a MotlySCL",
                            Language::ChineseSimplified => "导入到 MotlySCL",
                            Language::English => "Import to MotlySCL",
                        }
                        .to_string()
                    };
                    if pill_button(ui, &btn_lbl, true, accent).clicked()
                        && !import_busy
                        && !import_input.trim().is_empty()
                    {
                        action.start_import_playlist =
                            Some((import_input.clone(), import_name.clone()));
                    }
                    if let Some(err) = import_error {
                        ui.label(egui::RichText::new(err).font(regular(12.5)).color(ERROR_RED));
                    }
                });
            });
    }

    if user.is_none() && playlists.is_empty() {
        ui.add_space(16.0);
        empty_state(ui, s.playlists_signin_title, s.playlists_signin_sub);
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                if pill_button(ui, s.signin_with_soundcloud, true, accent).clicked() {
                    action.start_browser_oauth = true;
                }
                if pill_button(ui, s.account_settings_btn, false, accent).clicked() {
                    action.open_account_settings = true;
                }
            });
        });
        return;
    }

    // ── Playlists Responsive Card Grid ───────────────────────────────────────
    if let Some(err) = error {
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(err)
                .font(regular(13.0))
                .color(ERROR_RED),
        );
    }
    ui.add_space(12.0);

    if playlists.is_empty() {
        if busy {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
            });
        } else {
            empty_state(ui, s.playlists_empty_title, s.playlists_empty_sub);
        }
        return;
    }

    ScrollArea::vertical()
        .id_salt("motly_pl_grid")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let gap = 14.0;
            let avail = ui.available_width().max(220.0);
            let cols = ((avail + gap) / 186.0).floor().max(1.0) as usize;
            let card_w = ((avail - gap * (cols.saturating_sub(1)) as f32) / cols as f32).max(150.0);

            for chunk in playlists.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for pl in chunk {
                        let c = playlist_card(ui, pl, card_w, artwork, accent, lang);
                        if c.open {
                            action.open_playlist = Some(pl.id);
                        }
                        if c.play {
                            action.play_playlist = Some(pl.id);
                        }
                    }
                });
                ui.add_space(10.0);
            }
            ui.add_space(FLOATING_BAR_CLEARANCE);
        });
}

#[allow(clippy::too_many_arguments)]
fn render_queue_tab(
    ui: &mut Ui,
    queue: &[Track],
    queue_index: Option<usize>,
    recent_history: &[Track],
    queue_page_recent: &mut bool,
    is_playing: bool,
    compact: bool,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
    action: &mut MainViewAction,
) {
    let s = tr(lang);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        ui.label(
            egui::RichText::new(s.queue_title)
                .font(bold(22.0))
                .color(ui_text_primary()),
        );
        if chip_toggle(
            ui,
            &format!("{} ({})", s.queue_tab_up_next, queue.len()),
            !*queue_page_recent,
            accent,
        )
        .clicked()
        {
            *queue_page_recent = false;
        }
        if chip_toggle(
            ui,
            &format!("{} ({})", s.queue_tab_recent, recent_history.len()),
            *queue_page_recent,
            accent,
        )
        .clicked()
        {
            *queue_page_recent = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if *queue_page_recent {
                if !recent_history.is_empty()
                    && pill_button(ui, s.clear_history_btn, false, accent).clicked()
                {
                    action.clear_recent_history = true;
                }
                if pill_button(ui, wrapped_export_btn_label(lang), true, accent).clicked() {
                    action.export_wrapped = true;
                }
            } else if !queue.is_empty() {
                if pill_button(ui, s.clear_btn, false, accent).clicked() {
                    action.clear_queue = true;
                }
                if pill_button(ui, s.shuffle_btn, false, accent).clicked() {
                    action.shuffle_queue = true;
                }
            }
        });
    });
    ui.add_space(12.0);

    let row_h = if compact { 48.0 } else { 58.0 };

    if *queue_page_recent {
        if recent_history.is_empty() {
            empty_state(ui, s.recent_empty_title, s.recent_empty_sub);
            return;
        }
        let cur_id = queue_index.and_then(|idx| queue.get(idx)).map(|t| t.id);
        ScrollArea::vertical()
            .id_salt("motly_recent_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, recent_history.len() + 2, |ui, row_range| {
                for i in row_range {
                    let Some(t) = recent_history.get(i) else {
                        let _ = ui.allocate_exact_size(vec2(1.0, row_h), Sense::hover());
                        continue;
                    };
                    let r = track_row(
                        ui,
                        ("rec_row", i, t.id),
                        i,
                        t,
                        cur_id == Some(t.id),
                        is_playing,
                        false,
                        compact,
                        artwork,
                        accent,
                        time,
                        lang,
                    );
                    if r.play {
                        action.play_track_in_list = Some((i, recent_history.to_vec()));
                    }
                    if r.play_next {
                        action.play_next_track = Some(t.clone());
                    }
                    if r.enqueue {
                        action.enqueue_track = Some(t.clone());
                    }
                    if r.remove {
                        action.remove_list_track = Some(RemoveTrackTarget::RecentHistory(i));
                    }
                    if r.toggle_like {
                        let (liked, _) = effective_track_like(t);
                        action.toggle_like = Some((t.id, !liked));
                    }
                    if r.copy_link {
                        action.copy_track_link = t.permalink_url.clone();
                    }
                    if let Some(aid) = r.open_artist {
                        action.open_artist = Some(aid);
                    }
                }
            });
        return;
    }

    if queue.is_empty() {
        empty_state(ui, s.queue_empty_title, s.queue_empty_sub);
        return;
    }

    ScrollArea::vertical()
        .id_salt("motly_queue_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, row_h, queue.len() + 2, |ui, row_range| {
            for i in row_range {
                let Some(t) = queue.get(i) else {
                    let _ = ui.allocate_exact_size(vec2(1.0, row_h), Sense::hover());
                    continue;
                };
                let r = track_row(
                    ui,
                    ("q_row", i, t.id),
                    i,
                    t,
                    queue_index == Some(i),
                    is_playing,
                    true,
                    compact,
                    artwork,
                    accent,
                    time,
                    lang,
                );
                if r.play {
                    action.play_queue_index = Some(i);
                }
                if r.play_next {
                    action.play_next_track = Some(t.clone());
                }
                if r.toggle_like {
                    let (liked, _) = effective_track_like(t);
                    action.toggle_like = Some((t.id, !liked));
                }
                if r.move_up {
                    action.move_queue_item = Some((i, -1));
                }
                if r.move_down {
                    action.move_queue_item = Some((i, 1));
                }
                if r.remove {
                    action.remove_queue_index = Some(i);
                }
                if r.copy_link {
                    action.copy_track_link = t.permalink_url.clone();
                }
                if let Some(aid) = r.open_artist {
                    action.open_artist = Some(aid);
                }
            }
        });
}

fn matches_filter(field: &str, needle_lower: &str, needle_ascii: bool) -> bool {
    if needle_ascii && field.is_ascii() {
        contains_ascii_icase(field, needle_lower)
    } else {
        field.to_lowercase().contains(needle_lower)
    }
}

fn contains_ascii_icase(haystack: &str, needle_lower_ascii: &str) -> bool {
    let n = needle_lower_ascii.as_bytes();
    if n.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}
