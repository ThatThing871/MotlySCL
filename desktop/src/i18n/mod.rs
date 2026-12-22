// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Multilingual application localization (`English` default plus `Tiếng Việt`,
//! `Deutsch`, `Русский`, `Español`, and `简体中文`).
//!
//! Uses `&'static Strings` tables in read-only binary `.rodata` so UI rendering pays
//! zero heap allocations per frame, runs zero background tasks, and OS demand paging
//! avoids faulting unused language tables into RAM.

mod de;
mod en;
mod es;
mod ru;
mod vi;
mod zh_cn;

use std::borrow::Cow;

use serde::{Deserialize, Deserializer, Serialize};

/// Supported UI display languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    English,
    Vietnamese,
    German,
    Russian,
    Spanish,
    ChineseSimplified,
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = serde_json::Value::deserialize(deserializer)?;
        Ok(match raw.as_str().map(str::trim) {
            Some("english") => Self::English,
            Some("vietnamese") => Self::Vietnamese,
            Some("german") => Self::German,
            Some("russian") => Self::Russian,
            Some("spanish") => Self::Spanish,
            Some("chinese_simplified") => Self::ChineseSimplified,
            _ => Self::English,
        })
    }
}

impl Language {
    pub const ALL: [Self; 6] = [
        Self::English,
        Self::Vietnamese,
        Self::German,
        Self::Russian,
        Self::Spanish,
        Self::ChineseSimplified,
    ];

    pub const fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Vietnamese => "Tiếng Việt",
            Self::German => "Deutsch",
            Self::Russian => "Русский",
            Self::Spanish => "Español",
            Self::ChineseSimplified => "简体中文",
        }
    }

    /// Returns the script fallback bitmask strictly required to render this UI
    /// language without missing-glyph boxes (`□□□`).
    ///
    /// Latin-extended (`de`, `es`, `vi`) and Cyrillic (`ru`) are natively covered
    /// by the primary OS UI fonts (`Segoe UI`, `Noto Sans`, `SFNS`), so they add
    /// `0 MB` fallback font overhead. Only `zh-CN` requires the `mmap`-backed
    /// Simplified Chinese fallback font while the window is visible.
    pub const fn required_script_mask(self) -> u8 {
        match self {
            Self::ChineseSimplified => crate::ui::theme::SCRIPT_CN,
            Self::English | Self::Vietnamese | Self::German | Self::Russian | Self::Spanish => 0,
        }
    }

    /// Whether Chinese font lookup should take precedence over Japanese Kanji
    /// fallback when both scripts are loaded.
    pub const fn prefers_chinese_font(self) -> bool {
        matches!(self, Self::ChineseSimplified)
    }
}

/// Rewrites a hard-coded shortcut hint for the current platform.
///
/// macOS uses ⌘ as the primary modifier, and the floating miniplayer moved to
/// ⇧⌘M there because ⌘M is the standard `Window ▸ Minimize` item.
pub fn keys(text: &str) -> Cow<'_, str> {
    if !cfg!(target_os = "macos") || !text.contains("Ctrl") {
        return Cow::Borrowed(text);
    }
    Cow::Owned(keys_macos(text))
}

fn keys_macos(text: &str) -> String {
    const RULES: [(&str, &str); 18] = [
        ("Ctrl + Left / Right", "⌘← / ⌘→"),
        ("Ctrl+Left/Right", "⌘←/⌘→"),
        ("Ctrl + Right", "⌘→"),
        ("Ctrl+Right", "⌘→"),
        ("Ctrl + Left", "⌘←"),
        ("Ctrl+Left", "⌘←"),
        ("Ctrl + M", "⇧⌘M"),
        ("Ctrl+M", "⇧⌘M"),
        ("Ctrl + V", "⌘V"),
        ("Ctrl+V", "⌘V"),
        ("Ctrl + F", "⌘F"),
        ("Ctrl+F", "⌘F"),
        ("Ctrl + + / - / 0", "⌘+ / ⌘- / ⌘0"),
        ("Ctrl + /", "⌘/"),
        ("Ctrl+/", "⌘/"),
        ("Ctrl + ", "⌘"),
        ("Ctrl +", "⌘"),
        ("Ctrl+", "⌘"),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let Some(pos) = rest.find("Ctrl") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        if let Some((pat, rep)) = RULES.iter().find(|(pat, _)| tail.starts_with(pat)) {
            out.push_str(rep);
            rest = &tail[pat.len()..];
        } else {
            out.push_str("Ctrl");
            rest = &tail[4..];
        }
    }
    out
}

/// Platform-appropriate OS label kept in static `Strings` tables.
pub(crate) const fn platform_label(
    windows: &'static str,
    linux: &'static str,
    macos: &'static str,
) -> &'static str {
    if cfg!(target_os = "macos") {
        macos
    } else if cfg!(target_os = "linux") {
        linux
    } else {
        windows
    }
}

/// macOS calls the system tray a "menu bar", and users there expect the UI to
/// say so. `cfg!` inside a `const fn` keeps the tables below as plain statics.
pub(crate) const fn tray_word(other: &'static str, macos: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        macos
    } else {
        other
    }
}

pub struct Strings {
    // Sidebar & Navigation
    pub nav_search: &'static str,
    pub nav_likes: &'static str,
    pub nav_playlists: &'static str,
    pub nav_queue: &'static str,
    pub nav_settings: &'static str,
    pub sidebar_playlists_header: &'static str,
    pub sidebar_expand: &'static str,
    pub sidebar_collapse: &'static str,

    // Top bar & Search
    pub search_placeholder: &'static str,
    pub search_clear: &'static str,
    pub account_signin_tip: &'static str,
    pub account_settings_suffix: &'static str,
    pub search_tab_tracks: &'static str,
    pub search_tab_users: &'static str,
    pub search_users_empty_title: &'static str,
    pub search_users_empty_sub: &'static str,
    pub search_empty_title: &'static str,
    pub search_empty_sub: &'static str,
    pub search_results_label: &'static str,
    pub search_users_label: &'static str,
    pub play_all: &'static str,
    pub load_more: &'static str,
    pub loading: &'static str,

    // Likes, Playlists, Queue & Widgets
    pub likes_signin_title: &'static str,
    pub likes_signin_sub: &'static str,
    pub playlists_signin_title: &'static str,
    pub playlists_signin_sub: &'static str,
    pub signin_with_soundcloud: &'static str,
    pub account_settings_btn: &'static str,
    pub likes_title: &'static str,
    pub likes_refresh_tip: &'static str,
    pub likes_filter_hint: &'static str,
    pub likes_empty_match_title: &'static str,
    pub likes_empty_match_sub: &'static str,
    pub load_more_likes: &'static str,
    pub playlists_title: &'static str,
    pub playlists_refresh_tip: &'static str,
    pub playlists_empty_title: &'static str,
    pub playlists_empty_sub: &'static str,
    pub playlist_badge: &'static str,
    pub album_badge: &'static str,
    pub play_playlist_tip: &'static str,
    pub play_btn: &'static str,
    pub shuffle_btn: &'static str,
    pub clear_btn: &'static str,
    pub queue_title: &'static str,
    pub queue_empty_title: &'static str,
    pub queue_empty_sub: &'static str,
    pub like_tip: &'static str,
    pub unlike_tip: &'static str,
    pub add_to_queue_tip: &'static str,
    pub remove_from_queue_tip: &'static str,
    pub remove_from_list_tip: &'static str,

    // Artist Profile View
    pub artist_fallback_name: &'static str,
    pub artist_profile_header: &'static str,
    pub back_tip: &'static str,
    pub refresh_profile_tip: &'static str,
    pub open_in_browser_tip: &'static str,
    pub retry_btn: &'static str,
    pub loading_profile: &'static str,
    pub creator_badge: &'static str,
    pub verified_badge: &'static str,
    pub play_popular_btn: &'static str,
    pub updating_btn: &'static str,
    pub following_btn: &'static str,
    pub follow_btn: &'static str,
    pub prof_popular_label: &'static str,
    pub prof_tracks_label: &'static str,
    pub prof_reposts_label: &'static str,
    pub prof_playlists_label: &'static str,
    pub prof_likes_label: &'static str,
    pub prof_no_tracks_title: &'static str,
    pub prof_no_tracks_sub: &'static str,
    pub prof_no_uploads_title: &'static str,
    pub prof_no_uploads_sub: &'static str,
    pub prof_no_reposts_title: &'static str,
    pub prof_no_reposts_sub: &'static str,
    pub prof_no_playlists_title: &'static str,
    pub prof_no_playlists_sub: &'static str,
    pub prof_no_likes_title: &'static str,
    pub prof_no_likes_sub: &'static str,

    // Now Playing & Player Bar
    pub now_playing_upper: &'static str,
    pub now_playing_tip: &'static str,
    pub close_now_playing_tip: &'static str,
    pub close_now_playing_esc_tip: &'static str,
    pub nothing_playing: &'static str,
    pub up_next: &'static str,
    pub clear_queue_tip: &'static str,
    pub shuffle_upcoming_tip: &'static str,
    pub like_track_tip: &'static str,
    pub unlike_track_tip: &'static str,
    pub copy_sc_link_tip: &'static str,
    pub ready_to_play: &'static str,
    pub play_space_tip: &'static str,
    pub pause_space_tip: &'static str,
    pub prev_tip: &'static str,
    pub next_tip: &'static str,
    pub shuffle_tip: &'static str,
    pub mute_tip: &'static str,
    pub unmute_tip: &'static str,

    // Window Controls & Tray
    pub win_minimize: &'static str,
    pub win_maximize: &'static str,
    pub win_restore: &'static str,
    pub win_close: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_hide: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_show: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_play_pause: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_play: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_pause: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_next: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_prev: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub tray_quit: &'static str,

    // Settings
    pub settings_title: &'static str,
    pub tab_audio: &'static str,
    pub tab_equalizer: &'static str,
    pub tab_appearance: &'static str,
    pub tab_performance: &'static str,
    pub tab_storage: &'static str,
    pub tab_account: &'static str,
    pub tab_about: &'static str,
    pub audio_device_title: &'static str,
    pub audio_device_sub: &'static str,
    pub system_default: &'static str,
    pub rescan_devices_tip: &'static str,
    pub default_endpoint_note: &'static str,
    pub stream_quality_title: &'static str,
    pub stream_quality_sub: &'static str,
    pub prefer_hq_title: &'static str,
    pub prefer_hq_sub: &'static str,
    pub preview_badge_tip: &'static str,
    pub preview_now_playing_note: &'static str,
    pub preview_toast: &'static str,
    pub eq_title: &'static str,
    pub eq_sub: &'static str,
    pub eq_enable: &'static str,
    pub eq_anti_clip: &'static str,
    pub lang_card_title: &'static str,
    pub lang_card_sub: &'static str,
    pub backdrop_title: &'static str,
    pub backdrop_sub: &'static str,
    pub accent_title: &'static str,
    pub accent_sub: &'static str,
    pub density_title: &'static str,
    pub density_sub: &'static str,
    pub compact_rows_title: &'static str,
    pub compact_rows_sub: &'static str,
    pub frameless_title: &'static str,
    pub frameless_sub: &'static str,
    pub cache_title: &'static str,
    pub cache_sub: &'static str,
    pub clear_cache_btn: &'static str,
    pub cache_limit_title: &'static str,
    pub tray_card_title: &'static str,
    pub tray_card_sub: &'static str,
    pub close_to_tray_title: &'static str,
    pub close_to_tray_sub: &'static str,
    pub about_desc: &'static str,
    pub about_engine: &'static str,
    pub about_config_prefix: &'static str,
    pub about_cache_prefix: &'static str,
    pub about_crash_prefix: &'static str,
    pub about_license: &'static str,

    // Login & Account View
    pub account_card_title: &'static str,
    pub account_card_sub: &'static str,
    pub browser_tab_chromium: &'static str,
    pub browser_tab_manual: &'static str,
    pub recommended_badge: &'static str,
    pub chromium_heading: &'static str,
    pub chromium_desc: &'static str,
    pub signin_browser_allow_btn: &'static str,
    pub connecting_btn: &'static str,
    pub gateway_hint: &'static str,
    pub waiting_browser_allow: &'static str,
    pub server_motly_badge: &'static str,
    pub server_custom_badge: &'static str,
    pub open_link_btn: &'static str,
    pub copy_link_btn: &'static str,
    pub cancel_btn: &'static str,
    pub manual_heading: &'static str,
    pub manual_step1: &'static str,
    pub manual_step2: &'static str,
    pub manual_step3: &'static str,
    pub show_token_btn: &'static str,
    pub hide_token_btn: &'static str,
    pub clear_input_btn: &'static str,
    pub verifying_btn: &'static str,
    pub signin_btn: &'static str,
    pub view_profile_btn: &'static str,
    pub sync_library_btn: &'static str,
    pub sign_out_btn: &'static str,
    pub standard_account: &'static str,
    pub mode_direct_api: &'static str,
    pub mode_motly_oauth: &'static str,
    pub mode_custom_oauth: &'static str,
    pub mode_signed_in: &'static str,

    // Toasts & Errors
    pub toast_opening_browser: &'static str,
    pub toast_opening_custom_browser: &'static str,
    pub toast_oauth_cancelled: &'static str,
    pub err_invalid_token: &'static str,
    pub toast_session_expired: &'static str,
    pub toast_signed_out: &'static str,
    pub toast_signin_to_follow: &'static str,
    pub toast_signin_to_like: &'static str,
    pub toast_direct_token_like_blocked: &'static str,
    pub web_boost_title: &'static str,
    pub web_boost_sub: &'static str,
    pub web_boost_active_badge: &'static str,
    pub web_boost_connect_btn: &'static str,
    pub web_boost_disconnect_btn: &'static str,
    pub web_boost_connected_toast: &'static str,
    pub web_boost_disconnected_toast: &'static str,
    pub web_boost_expired_toast: &'static str,
    pub web_boost_mismatch_prefix: &'static str,
    pub web_boost_unauthorized_err: &'static str,
    pub toast_queue_shuffled: &'static str,
    pub toast_link_copied: &'static str,
    pub toast_track_link_copied: &'static str,
    pub toast_syncing_library: &'static str,
    pub toast_secrets_unavailable: &'static str,
    pub toast_config_save_failed: &'static str,
    pub eq_custom_presets: &'static str,
    pub eq_preset_name_ph: &'static str,
    pub eq_save_preset: &'static str,
    pub eq_preset_saved: &'static str,
    pub eq_preset_deleted: &'static str,
    pub eq_preset_name_taken: &'static str,
    pub delete_playlist_btn: &'static str,
    pub toast_playlist_deleted: &'static str,
    pub toast_import_save_failed: &'static str,
    pub radio_loading: &'static str,
    pub radio_empty: &'static str,
    pub lyrics_tab: &'static str,
    pub now_playing_tab: &'static str,
    pub lyrics_searching: &'static str,
    pub lyrics_instrumental: &'static str,
    pub lyrics_not_found: &'static str,
    pub lyrics_retry: &'static str,
    pub lyrics_copy: &'static str,
    pub lyrics_copy_line: &'static str,
    pub lyrics_settings_title: &'static str,
    pub lyrics_settings_sub: &'static str,
    pub lyrics_karaoke_toggle_title: &'static str,
    pub lyrics_karaoke_toggle_sub: &'static str,
    pub lyrics_default_sources_label: &'static str,
    pub lyricsplus_card_title: &'static str,
    pub lyricsplus_card_sub: &'static str,
    pub lyricsplus_toggle_title: &'static str,
    pub lyricsplus_toggle_sub: &'static str,
    pub lyricsplus_mirror_label: &'static str,
    pub lyricsplus_save_btn: &'static str,
    pub lyricsplus_reset_btn: &'static str,
    pub lyricsplus_privacy_note: &'static str,
    pub lyricsplus_mirror_saved_toast: &'static str,
    pub lyricsplus_mirror_invalid_toast: &'static str,
    pub lyrics_cache_card_title: &'static str,
    pub lyrics_cache_card_sub: &'static str,
    pub lyrics_cache_usage_label: &'static str,
    pub lyrics_cache_clear_btn: &'static str,
    pub lyrics_cache_cleared_toast: &'static str,
    pub import_hint_text: &'static str,
    pub import_name_hint: &'static str,
    pub import_no_matches: &'static str,
    pub import_starting_btn: &'static str,

    // Performance & Feature Toggles
    pub perf_mode_title: &'static str,
    pub perf_mode_sub: &'static str,
    pub perf_enable_ultra_lite: &'static str,
    pub perf_restore_defaults: &'static str,
    pub perf_status_full: &'static str,
    pub perf_status_lite: &'static str,
    pub perf_visual_card_title: &'static str,
    pub perf_visual_card_sub: &'static str,
    pub perf_backdrop_title: &'static str,
    pub perf_backdrop_sub: &'static str,
    pub perf_liquid_glass_title: &'static str,
    pub perf_liquid_glass_sub: &'static str,
    pub perf_liquid_glass_unsupported: &'static str,
    pub perf_artwork_title: &'static str,
    pub perf_artwork_sub: &'static str,
    pub perf_cjk_title: &'static str,
    pub perf_cjk_sub: &'static str,
    pub perf_audio_card_title: &'static str,
    pub perf_audio_card_sub: &'static str,
    pub perf_eq_title: &'static str,
    pub perf_eq_sub: &'static str,
    pub perf_bass_boost_title: &'static str,
    pub perf_bass_boost_sub: &'static str,
    pub perf_space_reverb_title: &'static str,
    pub perf_space_reverb_sub: &'static str,
    pub perf_speed_pitch_title: &'static str,
    pub perf_speed_pitch_sub: &'static str,
    pub perf_transitions_title: &'static str,
    pub perf_transitions_sub: &'static str,
    pub perf_norm_title: &'static str,
    pub perf_norm_sub: &'static str,
    pub perf_modules_card_title: &'static str,
    pub perf_modules_card_sub: &'static str,
    pub perf_discover_title: &'static str,
    pub perf_discover_sub: &'static str,
    pub perf_radio_title: &'static str,
    pub perf_radio_sub: &'static str,
    pub perf_progress_title: &'static str,
    pub perf_progress_sub: &'static str,
    pub perf_lyrics_title: &'static str,
    pub perf_lyrics_sub: &'static str,
    pub perf_miniplayer_title: &'static str,
    pub perf_miniplayer_sub: &'static str,
    pub perf_import_title: &'static str,
    pub perf_import_sub: &'static str,
    pub perf_wifi_cast_title: &'static str,
    pub perf_wifi_cast_sub: &'static str,
    pub perf_discord_title: &'static str,
    pub perf_discord_sub: &'static str,
    pub toast_ultra_lite_on: &'static str,
    pub toast_features_restored: &'static str,

    // Wi-Fi Speakers (Google Cast & DLNA)
    pub cast_btn_tip: &'static str,
    pub cast_popover_title: &'static str,
    pub cast_this_computer: &'static str,
    pub cast_this_computer_sub: &'static str,
    pub cast_speakers_heading: &'static str,
    pub cast_scanning_label: &'static str,
    pub cast_empty_label: &'static str,
    pub cast_connecting_label: &'static str,
    pub cast_connected_label: &'static str,
    pub cast_disconnect_btn: &'static str,
    pub cast_local_suspended_note: &'static str,
    pub cast_rescan_tip: &'static str,
    pub cast_firewall_toast: &'static str,
    pub cast_disconnected_toast: &'static str,

    // Track Transitions & AutoMix
    pub transition_card_title: &'static str,
    pub transition_card_sub: &'static str,
    pub transition_mode_off: &'static str,
    pub transition_mode_crossfade: &'static str,
    pub transition_mode_automix: &'static str,
    pub transition_desc_off: &'static str,
    pub transition_desc_crossfade: &'static str,
    pub transition_desc_automix: &'static str,

    // Context menu, Queue/History, Quick Audio, Sleep Timer, A-B Loop, Shortcuts, Normalization
    pub ctx_play_now: &'static str,
    pub ctx_play_next: &'static str,
    pub ctx_move_up: &'static str,
    pub ctx_move_down: &'static str,
    pub ctx_view_artist: &'static str,
    pub ctx_copy_link: &'static str,
    pub queue_tab_up_next: &'static str,
    pub queue_tab_recent: &'static str,
    pub clear_history_btn: &'static str,
    pub recent_empty_title: &'static str,
    pub recent_empty_sub: &'static str,
    pub norm_title: &'static str,
    pub norm_sub: &'static str,
    pub time_remaining_tip: &'static str,
    pub quick_audio_tip: &'static str,
    pub quick_audio_title: &'static str,
    pub quick_open_settings: &'static str,
    pub sleep_timer_title: &'static str,
    pub sleep_off: &'static str,
    pub sleep_end_track: &'static str,
    pub sleep_triggered_toast: &'static str,
    pub ab_loop_title: &'static str,
    pub ab_set_a: &'static str,
    pub ab_set_b: &'static str,
    pub ab_clear: &'static str,
    pub shortcuts_title: &'static str,
    pub toast_url_resolving: &'static str,
    pub update_card_title: &'static str,
    pub update_startup_title: &'static str,
    pub update_startup_sub: &'static str,
    pub update_check_btn: &'static str,
    pub update_checking_btn: &'static str,
    pub update_now_btn: &'static str,
    pub update_dismiss_tip: &'static str,
    pub update_up_to_date: &'static str,
    pub update_check_failed: &'static str,

    // Discord Rich Presence
    pub discord_card_title: &'static str,
    pub discord_card_sub: &'static str,
    pub discord_enable_title: &'static str,
    pub discord_enable_sub: &'static str,
    pub discord_appid_label: &'static str,
    pub discord_save_id_btn: &'static str,
    pub discord_reset_id_btn: &'static str,
    pub discord_id_saved_toast: &'static str,
    pub discord_id_invalid_toast: &'static str,

    // Following Feed (On-Demand, Zero Background Polling)
    pub nav_following: &'static str,
    pub feed_title: &'static str,
    pub feed_sub: &'static str,
    pub feed_filter_all: &'static str,
    pub feed_filter_uploads: &'static str,
    pub feed_repost_badge: &'static str,
    pub feed_load_more: &'static str,
    pub feed_refresh_btn: &'static str,
    pub feed_signin_title: &'static str,
    pub feed_signin_sub: &'static str,
    pub feed_empty_title: &'static str,
    pub feed_empty_sub: &'static str,
    pub perf_following_title: &'static str,
    pub perf_following_sub: &'static str,

    // Track Bookmarks / Timestamps
    pub bookmarks_title: &'static str,
    pub bookmarks_btn_tip: &'static str,
    pub bookmarks_empty: &'static str,
    pub bookmarks_time_hint: &'static str,
    pub bookmarks_label_hint: &'static str,
    pub bookmarks_add_btn: &'static str,
    pub bookmarks_now_btn: &'static str,
    pub bookmarks_paste_btn: &'static str,
    pub bookmarks_paste_hint: &'static str,
    pub bookmarks_import_btn: &'static str,
    pub bookmarks_copy_btn: &'static str,
    pub bookmarks_clear_btn: &'static str,
    pub bookmarks_edit_tip: &'static str,
    pub bookmarks_delete_tip: &'static str,
    pub bookmarks_loop_tip: &'static str,
    pub bookmarks_unloop_tip: &'static str,
    pub bookmarks_toast_saved: &'static str,
    pub bookmarks_toast_copied: &'static str,
    pub bookmarks_toast_cleared: &'static str,
    pub bookmarks_toast_loop_on: &'static str,
    pub bookmarks_toast_loop_off: &'static str,
    pub bookmarks_toast_invalid_time: &'static str,
    pub bookmarks_toast_none_parsed: &'static str,
    pub perf_bookmarks_title: &'static str,
    pub perf_bookmarks_sub: &'static str,

    // Made For You & Track Layout (List / Grid)
    pub mfy_section_title: &'static str,
    pub mfy_more_like_title: &'static str,
    pub mfy_recent_title: &'static str,
    pub mfy_artist_mix_prefix: &'static str,
    pub mfy_daily_title: &'static str,
    pub mfy_daily_sub: &'static str,
    pub mfy_weekly_title: &'static str,
    pub mfy_weekly_sub: &'static str,
    pub mfy_taste_title: &'static str,
    pub mfy_taste_sub: &'static str,
    pub layout_list_tip: &'static str,
    pub layout_grid_tip: &'static str,
    pub layout_wave_tip: &'static str,

    // Punchy Bass Boost & Space Reverb DSP Cards
    pub fx_bass_title: &'static str,
    pub fx_bass_sub: &'static str,
    pub fx_bass_enable: &'static str,
    pub fx_bass_intensity: &'static str,
    pub fx_bass_punch: &'static str,
    pub fx_bass_freq: &'static str,
    pub fx_bass_warmth: &'static str,
    pub fx_bass_mono: &'static str,
    pub fx_reverb_title: &'static str,
    pub fx_reverb_sub: &'static str,
    pub fx_reverb_enable: &'static str,
    pub fx_reverb_mix: &'static str,
    pub fx_reverb_decay: &'static str,
    pub fx_reverb_size: &'static str,
    pub fx_reverb_duck: &'static str,
    pub fx_reverb_freeze: &'static str,
    pub fx_reverb_predelay: &'static str,
    pub fx_reverb_er: &'static str,
    pub fx_reverb_diffusion: &'static str,
    pub fx_reverb_bass_decay: &'static str,
    pub fx_reverb_treble_decay: &'static str,
    pub fx_reverb_low_cut: &'static str,
    pub fx_reverb_high_cut: &'static str,
    pub fx_reverb_mod_rate: &'static str,
    pub fx_reverb_mod_depth: &'static str,
    pub fx_reverb_width: &'static str,
    pub fx_advanced_open: &'static str,
    pub fx_advanced_closed: &'static str,
    pub fx_reverb_off_hint: &'static str,

    // Unified Storage & Factory Reset (Danger Zone)
    pub storage_mode_label: &'static str,
    pub storage_mode_setup: &'static str,
    pub storage_mode_portable: &'static str,
    pub storage_data_dir_label: &'static str,
    pub danger_zone_title: &'static str,
    pub danger_zone_sub: &'static str,
    pub reset_data_btn: &'static str,
    pub reset_modal_title: &'static str,
    pub reset_modal_intro: &'static str,
    pub reset_modal_items: &'static str,
    pub reset_modal_keep_note: &'static str,
    pub reset_modal_cancel_btn: &'static str,
    pub reset_modal_confirm_btn: &'static str,
    pub toast_reset_done: &'static str,
    pub toast_reset_partial: &'static str,
    pub toast_unreadable_secrets: &'static str,
    pub toast_migration_failed: &'static str,

    // Smart Queue
    pub queue_section_manual: &'static str,
    pub queue_section_from_list: &'static str,
    pub settings_queue_title: &'static str,
    pub settings_keep_manual_queue: &'static str,
    pub settings_keep_manual_queue_sub: &'static str,
}

pub const fn tr(lang: Language) -> &'static Strings {
    match lang {
        Language::English => &en::STRINGS,
        Language::Vietnamese => &vi::STRINGS,
        Language::German => &de::STRINGS,
        Language::Russian => &ru::STRINGS,
        Language::Spanish => &es::STRINGS,
        Language::ChineseSimplified => &zh_cn::STRINGS,
    }
}

pub fn tracks_count(lang: Language, count: usize) -> String {
    match lang {
        Language::English => format!("{count} tracks"),
        Language::Vietnamese => format!("{count} bài hát"),
        Language::German => format!("{count} Titel"),
        Language::Russian => format!("{count} треков"),
        Language::Spanish => format!("{count} pistas"),
        Language::ChineseSimplified => format!("{count} 首曲目"),
    }
}

pub fn playlist_subtitle(lang: Language, track_count: usize, creator: &str) -> String {
    match lang {
        Language::English => format!("{track_count} tracks · {creator}"),
        Language::Vietnamese => format!("{track_count} bài hát · {creator}"),
        Language::German => format!("{track_count} Titel · {creator}"),
        Language::Russian => format!("{track_count} треков · {creator}"),
        Language::Spanish => format!("{track_count} pistas · {creator}"),
        Language::ChineseSimplified => format!("{track_count} 首曲目 · {creator}"),
    }
}

pub fn followers_tracks(lang: Language, followers: &str, tracks: u64) -> String {
    match lang {
        Language::English => format!("{followers} followers · {tracks} tracks"),
        Language::Vietnamese => format!("{followers} người theo dõi · {tracks} bài hát"),
        Language::German => format!("{followers} Follower · {tracks} Titel"),
        Language::Russian => format!("{followers} подписчиков · {tracks} треков"),
        Language::Spanish => format!("{followers} seguidores · {tracks} pistas"),
        Language::ChineseSimplified => format!("{followers} 粉丝 · {tracks} 首曲目"),
    }
}

pub fn profile_stats_line(
    lang: Language,
    followers: &str,
    following: &str,
    tracks: u64,
    likes: &str,
) -> String {
    match lang {
        Language::English => format!(
            "{followers} followers  ·  {following} following  ·  {tracks} tracks  ·  {likes} likes"
        ),
        Language::Vietnamese => format!(
            "{followers} người theo dõi  ·  {following} đang theo dõi  ·  {tracks} bài hát  ·  {likes} lượt thích"
        ),
        Language::German => format!(
            "{followers} Follower  ·  {following} Folge ich  ·  {tracks} Titel  ·  {likes} Likes"
        ),
        Language::Russian => format!(
            "{followers} подписчиков  ·  {following} подписок  ·  {tracks} треков  ·  {likes} лайков"
        ),
        Language::Spanish => format!(
            "{followers} seguidores  ·  {following} siguiendo  ·  {tracks} pistas  ·  {likes} me gusta"
        ),
        Language::ChineseSimplified => format!(
            "{followers} 粉丝  ·  {following} 关注  ·  {tracks} 首曲目  ·  {likes} 喜欢"
        ),
    }
}

pub fn view_artist_profile_tip(lang: Language, artist: &str) -> String {
    match lang {
        Language::English => format!("View {artist} profile"),
        Language::Vietnamese => format!("Xem hồ sơ {artist}"),
        Language::German => format!("Profil von {artist} ansehen"),
        Language::Russian => format!("Профиль {artist}"),
        Language::Spanish => format!("Ver perfil de {artist}"),
        Language::ChineseSimplified => format!("查看 {artist} 的主页"),
    }
}

pub fn back_to_tip(lang: Language, label: &str) -> String {
    match lang {
        Language::English => format!("Back to {label}"),
        Language::Vietnamese => format!("Quay lại {label}"),
        Language::German => format!("Zurück zu {label}"),
        Language::Russian => format!("Назад: {label}"),
        Language::Spanish => format!("Volver a {label}"),
        Language::ChineseSimplified => format!("返回 {label}"),
    }
}

pub fn playback_speed_label(lang: Language, speed: f32) -> String {
    match lang {
        Language::English => format!("Playback Speed: {speed:.2}×"),
        Language::Vietnamese => format!("Tốc độ phát: {speed:.2}×"),
        Language::German => format!("Wiedergabegeschwindigkeit: {speed:.2}×"),
        Language::Russian => format!("Скорость воспроизведения: {speed:.2}×"),
        Language::Spanish => format!("Velocidad de reproducción: {speed:.2}×"),
        Language::ChineseSimplified => format!("播放速度：{speed:.2}×"),
    }
}

pub fn brightness_label(lang: Language, pct: i32) -> String {
    match lang {
        Language::English => format!("Backdrop Brightness: {pct}%"),
        Language::Vietnamese => format!("Độ sáng nền: {pct}%"),
        Language::German => format!("Hintergrundhelligkeit: {pct}%"),
        Language::Russian => format!("Яркость фона: {pct}%"),
        Language::Spanish => format!("Brillo del fondo: {pct}%"),
        Language::ChineseSimplified => format!("背景亮度：{pct}%"),
    }
}

pub fn cache_used_label(lang: Language, mb: f64, tracks: usize) -> String {
    let size_text = if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{mb:.1} MB")
    };
    match lang {
        Language::English => format!("{size_text} used  ·  {tracks} cached tracks"),
        Language::Vietnamese => format!("Đã dùng {size_text}  ·  {tracks} bài đã đệm"),
        Language::German => format!("{size_text} belegt  ·  {tracks} Titel im Cache"),
        Language::Russian => format!("Занято {size_text}  ·  {tracks} треков в кэше"),
        Language::Spanish => format!("{size_text} usados  ·  {tracks} pistas en caché"),
        Language::ChineseSimplified => format!("已用 {size_text}  ·  已缓存 {tracks} 首曲目"),
    }
}

pub fn cache_folder_label(lang: Language, path: &str) -> String {
    match lang {
        Language::English => format!("Folder: {path}"),
        Language::Vietnamese => format!("Thư mục: {path}"),
        Language::German => format!("Ordner: {path}"),
        Language::Russian => format!("Папка: {path}"),
        Language::Spanish => format!("Carpeta: {path}"),
        Language::ChineseSimplified => format!("目录：{path}"),
    }
}

pub fn eq_preset_label(lang: Language, preset_key: &'static str) -> &'static str {
    match lang {
        Language::English => preset_key,
        Language::Vietnamese => match preset_key {
            "Flat" => "Phẳng (Flat)",
            "Bass Boost" => "Tăng Bass",
            "Vocal" => "Giọng hát (Vocal)",
            "Electronic" => "Điện tử (EDM)",
            "Rock" => "Rock",
            "Pop" => "Pop",
            "Acoustic" => "Acoustic",
            "Late Night" => "Nghe đêm (Late Night)",
            other => other,
        },
        Language::German => match preset_key {
            "Flat" => "Linear (Flat)",
            "Bass Boost" => "Bass-Boost",
            "Vocal" => "Gesang",
            "Electronic" => "Elektronisch",
            "Rock" => "Rock",
            "Pop" => "Pop",
            "Acoustic" => "Akustik",
            "Late Night" => "Nachtmodus",
            other => other,
        },
        Language::Russian => match preset_key {
            "Flat" => "Ровный",
            "Bass Boost" => "Усиление баса",
            "Vocal" => "Вокал",
            "Electronic" => "Электроника",
            "Rock" => "Рок",
            "Pop" => "Поп",
            "Acoustic" => "Акустика",
            "Late Night" => "Ночной",
            other => other,
        },
        Language::Spanish => match preset_key {
            "Flat" => "Plano",
            "Bass Boost" => "Refuerzo de graves",
            "Vocal" => "Vocal",
            "Electronic" => "Electrónica",
            "Rock" => "Rock",
            "Pop" => "Pop",
            "Acoustic" => "Acústico",
            "Late Night" => "Nocturno",
            other => other,
        },
        Language::ChineseSimplified => match preset_key {
            "Flat" => "平直",
            "Bass Boost" => "重低音",
            "Vocal" => "人声",
            "Electronic" => "电子",
            "Rock" => "摇滚",
            "Pop" => "流行",
            "Acoustic" => "原声",
            "Late Night" => "深夜",
            other => other,
        },
    }
}

pub fn bass_preset_label(lang: Language, preset: crate::audio::BassBoostPreset) -> &'static str {
    use crate::audio::BassBoostPreset as P;
    match (lang, preset) {
        (Language::Vietnamese, P::Off) => "Tắt",
        (Language::Vietnamese, P::Subtle) => "Nhẹ",
        (Language::Vietnamese, P::Punchy) => "Nảy (Punchy)",
        (Language::Vietnamese, P::Club) => "Club",
        (Language::Vietnamese, P::Basshead) => "Siêu trầm",
        (Language::German, P::Off) => "Aus",
        (Language::German, P::Subtle) => "Dezent",
        (Language::German, P::Punchy) => "Druckvoll",
        (Language::German, P::Club) => "Club",
        (Language::German, P::Basshead) => "Basshead",
        (Language::Russian, P::Off) => "Выкл",
        (Language::Russian, P::Subtle) => "Мягкий",
        (Language::Russian, P::Punchy) => "Упругий",
        (Language::Russian, P::Club) => "Клуб",
        (Language::Russian, P::Basshead) => "Макс. бас",
        (Language::Spanish, P::Off) => "No",
        (Language::Spanish, P::Subtle) => "Sutil",
        (Language::Spanish, P::Punchy) => "Potente",
        (Language::Spanish, P::Club) => "Club",
        (Language::Spanish, P::Basshead) => "Basshead",
        (Language::ChineseSimplified, P::Off) => "关闭",
        (Language::ChineseSimplified, P::Subtle) => "轻柔",
        (Language::ChineseSimplified, P::Punchy) => "澎湃",
        (Language::ChineseSimplified, P::Club) => "夜店",
        (Language::ChineseSimplified, P::Basshead) => "超重低音",
        (_, P::Off) => "Off",
        (_, P::Subtle) => "Subtle",
        (_, P::Punchy) => "Punchy",
        (_, P::Club) => "Club",
        (_, P::Basshead) => "Basshead",
    }
}

pub fn reverb_preset_label(
    lang: Language,
    preset: crate::audio::SpaceReverbPreset,
) -> &'static str {
    use crate::audio::SpaceReverbPreset as P;
    match (lang, preset) {
        (Language::Vietnamese, P::Off) => "Tắt",
        (Language::Vietnamese, P::Room) => "Phòng nhỏ",
        (Language::Vietnamese, P::StudioBooth) => "Phòng thu",
        (Language::Vietnamese, P::Chamber) => "Chamber",
        (Language::Vietnamese, P::ConcertHall) => "Hội trường",
        (Language::Vietnamese, P::Cathedral) => "Nhà thờ lớn",
        (Language::Vietnamese, P::Plate) => "Plate",
        (Language::Vietnamese, P::VocalPlate) => "Vocal Plate",
        (Language::Vietnamese, P::Dreamy) => "Mơ màng",
        (Language::Vietnamese, P::Infinite) => "Vô tận",
        (Language::German, P::Off) => "Aus",
        (Language::German, P::Room) => "Raum",
        (Language::German, P::StudioBooth) => "Studio-Kabine",
        (Language::German, P::Chamber) => "Kammer",
        (Language::German, P::ConcertHall) => "Konzertsaal",
        (Language::German, P::Cathedral) => "Kathedrale",
        (Language::German, P::Plate) => "Plate",
        (Language::German, P::VocalPlate) => "Vocal Plate",
        (Language::German, P::Dreamy) => "Verträumt",
        (Language::German, P::Infinite) => "Unendlich",
        (Language::Russian, P::Off) => "Выкл",
        (Language::Russian, P::Room) => "Комната",
        (Language::Russian, P::StudioBooth) => "Студия",
        (Language::Russian, P::Chamber) => "Камерный",
        (Language::Russian, P::ConcertHall) => "Концерт-холл",
        (Language::Russian, P::Cathedral) => "Собор",
        (Language::Russian, P::Plate) => "Пластина",
        (Language::Russian, P::VocalPlate) => "Вокал Plate",
        (Language::Russian, P::Dreamy) => "Мечтательный",
        (Language::Russian, P::Infinite) => "Бесконечный",
        (Language::Spanish, P::Off) => "No",
        (Language::Spanish, P::Room) => "Sala",
        (Language::Spanish, P::StudioBooth) => "Cabina",
        (Language::Spanish, P::Chamber) => "Cámara",
        (Language::Spanish, P::ConcertHall) => "Auditorio",
        (Language::Spanish, P::Cathedral) => "Catedral",
        (Language::Spanish, P::Plate) => "Plate",
        (Language::Spanish, P::VocalPlate) => "Vocal Plate",
        (Language::Spanish, P::Dreamy) => "Etéreo",
        (Language::Spanish, P::Infinite) => "Infinito",
        (Language::ChineseSimplified, P::Off) => "关闭",
        (Language::ChineseSimplified, P::Room) => "房间",
        (Language::ChineseSimplified, P::StudioBooth) => "录音棚",
        (Language::ChineseSimplified, P::Chamber) => "室内厅",
        (Language::ChineseSimplified, P::ConcertHall) => "音乐厅",
        (Language::ChineseSimplified, P::Cathedral) => "大教堂",
        (Language::ChineseSimplified, P::Plate) => "板式",
        (Language::ChineseSimplified, P::VocalPlate) => "人声板式",
        (Language::ChineseSimplified, P::Dreamy) => "梦幻",
        (Language::ChineseSimplified, P::Infinite) => "无尽",
        (_, P::Off) => "Off",
        (_, P::Room) => "Room",
        (_, P::StudioBooth) => "Studio Booth",
        (_, P::Chamber) => "Chamber",
        (_, P::ConcertHall) => "Concert Hall",
        (_, P::Cathedral) => "Cathedral",
        (_, P::Plate) => "Plate",
        (_, P::VocalPlate) => "Vocal Plate",
        (_, P::Dreamy) => "Dreamy",
        (_, P::Infinite) => "Infinite",
    }
}

pub fn signed_in_toast(lang: Language, username: &str) -> String {
    match lang {
        Language::English => format!("Signed in as {username}"),
        Language::Vietnamese => format!("Đã đăng nhập với tên {username}"),
        Language::German => format!("Angemeldet als {username}"),
        Language::Russian => format!("Выполнен вход как {username}"),
        Language::Spanish => format!("Sesión iniciada como {username}"),
        Language::ChineseSimplified => format!("已登录为 {username}"),
    }
}

pub fn signed_in_oauth_toast(lang: Language, username: &str, is_primary: bool) -> String {
    match (lang, is_primary) {
        (Language::English, true) => {
            format!("Signed in via Motly Auth (motlysuana.org) as {username}")
        }
        (Language::English, false) => format!("Signed in via self-hosted OAuth as {username}"),
        (Language::Vietnamese, true) => {
            format!("Đã đăng nhập qua motlysuana.org với tên {username}")
        }
        (Language::Vietnamese, false) => {
            format!("Đã đăng nhập qua máy chủ OAuth tự host với tên {username}")
        }
        (Language::German, true) => {
            format!("Über Motly Auth (motlysuana.org) angemeldet als {username}")
        }
        (Language::German, false) => {
            format!("Über selbst gehostetes OAuth angemeldet als {username}")
        }
        (Language::Russian, true) => {
            format!("Вход через motlysuana.org выполнен как {username}")
        }
        (Language::Russian, false) => {
            format!("Вход через собственный OAuth-сервер выполнен как {username}")
        }
        (Language::Spanish, true) => {
            format!("Sesión iniciada vía motlysuana.org como {username}")
        }
        (Language::Spanish, false) => {
            format!("Sesión iniciada vía OAuth autoalojado como {username}")
        }
        (Language::ChineseSimplified, true) => {
            format!("已通过 motlysuana.org 登录为 {username}")
        }
        (Language::ChineseSimplified, false) => {
            format!("已通过自托管 OAuth 服务器登录为 {username}")
        }
    }
}

pub fn playback_failed_toast(lang: Language, err: &str) -> String {
    match lang {
        Language::English => format!("Playback failed: {err}"),
        Language::Vietnamese => format!("Phát nhạc thất bại: {err}"),
        Language::German => format!("Wiedergabe fehlgeschlagen: {err}"),
        Language::Russian => format!("Ошибка воспроизведения: {err}"),
        Language::Spanish => format!("Error de reproducción: {err}"),
        Language::ChineseSimplified => format!("播放失败：{err}"),
    }
}

pub fn added_to_queue_toast(lang: Language, title: &str) -> String {
    match lang {
        Language::English => format!("Added '{title}' to queue"),
        Language::Vietnamese => format!("Đã thêm '{title}' vào hàng đợi"),
        Language::German => format!("'{title}' zur Warteschlange hinzugefügt"),
        Language::Russian => format!("«{title}» добавлен в очередь"),
        Language::Spanish => format!("'{title}' añadido a la cola"),
        Language::ChineseSimplified => format!("已将「{title}」添加到队列"),
    }
}

pub fn audio_output_toast(lang: Language, device: &str) -> String {
    match lang {
        Language::English => format!("Audio output: {device}"),
        Language::Vietnamese => format!("Đầu ra âm thanh: {device}"),
        Language::German => format!("Audioausgabe: {device}"),
        Language::Russian => format!("Аудиовыход: {device}"),
        Language::Spanish => format!("Salida de audio: {device}"),
        Language::ChineseSimplified => format!("音频输出：{device}"),
    }
}

pub fn cleared_cache_toast(lang: Language, count: usize) -> String {
    match lang {
        Language::English => format!("Cleared {count} cached audio files"),
        Language::Vietnamese => format!("Đã xóa {count} tệp nhạc đệm"),
        Language::German => format!("{count} zwischengespeicherte Audiodateien gelöscht"),
        Language::Russian => format!("Удалено {count} кэшированных аудиофайлов"),
        Language::Spanish => format!("Se eliminaron {count} archivos de audio en caché"),
        Language::ChineseSimplified => format!("已清除 {count} 个缓存音频文件"),
    }
}

pub fn import_matching_label(lang: Language, cur: usize, total: usize) -> String {
    match lang {
        Language::English => format!("Matching {cur}/{total}..."),
        Language::Vietnamese => format!("Đang khớp {cur}/{total}..."),
        Language::German => format!("Suche {cur}/{total}..."),
        Language::Russian => format!("Поиск {cur}/{total}..."),
        Language::Spanish => format!("Buscando {cur}/{total}..."),
        Language::ChineseSimplified => format!("正在匹配 {cur}/{total}..."),
    }
}

pub fn imported_playlist_toast(lang: Language, title: &str, count: usize) -> String {
    match lang {
        Language::English => format!("Imported '{title}' ({count} tracks)"),
        Language::Vietnamese => format!("Đã nhập '{title}' ({count} bài)"),
        Language::German => format!("'{title}' importiert ({count} Titel)"),
        Language::Russian => format!("Импортирован «{title}» ({count} треков)"),
        Language::Spanish => format!("Importada '{title}' ({count} pistas)"),
        Language::ChineseSimplified => format!("已导入「{title}」（{count} 首曲目）"),
    }
}

pub fn perf_custom_status_label(lang: Language, disabled_count: usize) -> String {
    let total = crate::config::PERF_FEATURE_COUNT;
    match lang {
        Language::English => format!("Custom ({disabled_count}/{total} off)"),
        Language::Vietnamese => format!("Tùy chỉnh (Tắt {disabled_count}/{total})"),
        Language::German => format!("Benutzerdefiniert ({disabled_count}/{total} aus)"),
        Language::Russian => format!("Свой профиль (откл. {disabled_count}/{total})"),
        Language::Spanish => format!("Personalizado ({disabled_count}/{total} desact.)"),
        Language::ChineseSimplified => format!("自定义（已关闭 {disabled_count}/{total} 项）"),
    }
}

pub fn cast_connected_toast(lang: Language, device_name: &str) -> String {
    match lang {
        Language::English => format!("Connected to {device_name}"),
        Language::Vietnamese => format!("Đã kết nối tới {device_name}"),
        Language::German => format!("Verbunden mit {device_name}"),
        Language::Russian => format!("Подключено к {device_name}"),
        Language::Spanish => format!("Conectado a {device_name}"),
        Language::ChineseSimplified => format!("已连接到 {device_name}"),
    }
}

pub fn cast_connect_failed_toast(lang: Language, device_name: &str, err: &str) -> String {
    match lang {
        Language::English => format!("Could not connect to {device_name}: {err}"),
        Language::Vietnamese => format!("Không thể kết nối tới {device_name}: {err}"),
        Language::German => format!("Verbindung zu {device_name} fehlgeschlagen: {err}"),
        Language::Russian => format!("Не удалось подключиться к {device_name}: {err}"),
        Language::Spanish => format!("No se pudo conectar a {device_name}: {err}"),
        Language::ChineseSimplified => format!("无法连接到 {device_name}：{err}"),
    }
}

pub fn transition_duration_label(lang: Language, secs: f32) -> String {
    match lang {
        Language::English => format!("Transition Duration: {secs:.1}s"),
        Language::Vietnamese => format!("Thời lượng chuyển bài: {secs:.1} giây"),
        Language::German => format!("Übergangsdauer: {secs:.1} s"),
        Language::Russian => format!("Длительность перехода: {secs:.1} с"),
        Language::Spanish => format!("Duración de transición: {secs:.1} s"),
        Language::ChineseSimplified => format!("过渡时长：{secs:.1} 秒"),
    }
}

pub fn play_next_toast(lang: Language, title: &str) -> String {
    match lang {
        Language::English => format!("Playing '{title}' next"),
        Language::Vietnamese => format!("Sẽ phát '{title}' ngay sau bài này"),
        Language::German => format!("'{title}' wird als Nächstes gespielt"),
        Language::Russian => format!("Следующим прозвучит «{title}»"),
        Language::Spanish => format!("'{title}' sonará a continuación"),
        Language::ChineseSimplified => format!("下一首播放「{title}」"),
    }
}

pub fn skipped_unplayable_track_toast(lang: Language, title: &str) -> String {
    match lang {
        Language::English => format!("Skipped unplayable Go+ track: {title}"),
        Language::Vietnamese => format!("Đã bỏ qua bài Go+ không phát được: {title}"),
        Language::German => format!("Nicht abspielbaren Go+-Titel übersprungen: {title}"),
        Language::Russian => format!("Пропущен недоступный трек Go+: {title}"),
        Language::Spanish => format!("Se omitió pista Go+ no reproducible: {title}"),
        Language::ChineseSimplified => format!("已跳过无法播放的 Go+ 曲目：{title}"),
    }
}

pub fn sleep_remaining_label(lang: Language, secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    match lang {
        Language::English => format!("Pauses in {mins}:{rem:02}"),
        Language::Vietnamese => format!("Tự dừng sau {mins}:{rem:02}"),
        Language::German => format!("Pause in {mins}:{rem:02}"),
        Language::Russian => format!("Пауза через {mins}:{rem:02}"),
        Language::Spanish => format!("Pausa en {mins}:{rem:02}"),
        Language::ChineseSimplified => format!("{mins}:{rem:02} 后暂停"),
    }
}

pub fn update_available_label(lang: Language, tag: &str) -> String {
    match lang {
        Language::English => format!("Update {tag} available"),
        Language::Vietnamese => format!("Có bản mới {tag}"),
        Language::German => format!("Update {tag} verfügbar"),
        Language::Russian => format!("Доступно обновление {tag}"),
        Language::Spanish => format!("Actualización {tag} disponible"),
        Language::ChineseSimplified => format!("有新版本 {tag}"),
    }
}

pub fn update_channel_hint(lang: Language, channel: crate::updater::InstallChannel) -> String {
    if let Some(cmd) = channel.package_manager_command() {
        return match lang {
            Language::English => format!("Managed install detected — update via: {cmd}"),
            Language::Vietnamese => {
                format!("Phát hiện cài qua trình quản lý gói — cập nhật bằng: {cmd}")
            }
            Language::German => format!("Paketmanager-Installation erkannt — Update via: {cmd}"),
            Language::Russian => {
                format!("Установлено через пакетный менеджер — обновите командой: {cmd}")
            }
            Language::Spanish => format!("Instalación gestionada detectada — actualiza con: {cmd}"),
            Language::ChineseSimplified => format!("检测到由包管理器安装 — 请运行命令更新：{cmd}"),
        };
    }
    if let Some(asset) = channel.release_asset_name() {
        return match lang {
            Language::English => {
                format!("Manual update: download {asset} from GitHub Releases and verify SHA256SUMS.txt.")
            }
            Language::Vietnamese => {
                format!("Cập nhật thủ công: tải {asset} từ GitHub Releases và đối chiếu SHA256SUMS.txt.")
            }
            Language::German => {
                format!("Manuelles Update: {asset} von GitHub Releases laden und SHA256SUMS.txt prüfen.")
            }
            Language::Russian => {
                format!("Ручное обновление: скачайте {asset} из GitHub Releases и проверьте SHA256SUMS.txt.")
            }
            Language::Spanish => {
                format!("Actualización manual: descarga {asset} desde GitHub Releases y verifica SHA256SUMS.txt.")
            }
            Language::ChineseSimplified => {
                format!("手动更新：从 GitHub Releases 下载 {asset} 并校验 SHA256SUMS.txt。")
            }
        };
    }
    match lang {
        Language::English => {
            "Manual update: download the package for your OS from GitHub Releases and verify SHA256SUMS.txt."
                .to_string()
        }
        Language::Vietnamese => {
            "Cập nhật thủ công: tải gói cho hệ điều hành của bạn từ GitHub Releases và đối chiếu SHA256SUMS.txt."
                .to_string()
        }
        Language::German => {
            "Manuelles Update: Paket für dein System von GitHub Releases laden und SHA256SUMS.txt prüfen."
                .to_string()
        }
        Language::Russian => {
            "Ручное обновление: скачайте пакет для вашей ОС из GitHub Releases и проверьте SHA256SUMS.txt."
                .to_string()
        }
        Language::Spanish => {
            "Actualización manual: descarga el paquete de tu sistema desde GitHub Releases y verifica SHA256SUMS.txt."
                .to_string()
        }
        Language::ChineseSimplified => {
            "手动更新：从 GitHub Releases 下载对应系统安装包并校验 SHA256SUMS.txt。".to_string()
        }
    }
}

pub fn wrapped_export_btn_label(lang: Language) -> &'static str {
    match lang {
        Language::English => "Export Wrapped Card (PNG)",
        Language::Vietnamese => "Xuất thẻ Wrapped (PNG)",
        Language::German => "Wrapped-Karte exportieren (PNG)",
        Language::Russian => "Экспорт карточки Wrapped (PNG)",
        Language::Spanish => "Exportar tarjeta Wrapped (PNG)",
        Language::ChineseSimplified => "导出 Wrapped 听歌卡片 (PNG)",
    }
}

pub fn wrapped_export_saved_toast(lang: Language, path: &str) -> String {
    match lang {
        Language::English => format!("Saved Wrapped receipt PNG: {path}"),
        Language::Vietnamese => format!("Đã lưu thẻ Wrapped PNG: {path}"),
        Language::German => format!("Wrapped-PNG gespeichert: {path}"),
        Language::Russian => format!("Карточка Wrapped PNG сохранена: {path}"),
        Language::Spanish => format!("Tarjeta Wrapped PNG guardada: {path}"),
        Language::ChineseSimplified => format!("已保存 Wrapped 卡片 PNG：{path}"),
    }
}

pub fn wrapped_export_failed_toast(lang: Language, err: &str) -> String {
    match lang {
        Language::English => format!("Wrapped PNG export failed: {err}"),
        Language::Vietnamese => format!("Xuất thẻ Wrapped PNG thất bại: {err}"),
        Language::German => format!("Wrapped-PNG-Export fehlgeschlagen: {err}"),
        Language::Russian => format!("Ошибка экспорта Wrapped PNG: {err}"),
        Language::Spanish => format!("Error al exportar Wrapped PNG: {err}"),
        Language::ChineseSimplified => format!("导出 Wrapped PNG 失败：{err}"),
    }
}

pub fn bookmarks_imported_toast(lang: Language, count: usize) -> String {
    match lang {
        Language::English => format!("Imported {count} timestamp bookmarks"),
        Language::Vietnamese => format!("Đã nhập {count} mốc đánh dấu"),
        Language::German => format!("{count} Zeitmarken importiert"),
        Language::Russian => format!("Импортировано меток: {count}"),
        Language::Spanish => format!("Se importaron {count} marcadores"),
        Language::ChineseSimplified => format!("已导入 {count} 个时间书签"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_language_is_english_and_all_variants_have_distinct_translations() {
        assert_eq!(Language::default(), Language::English);
        let en = tr(Language::English);
        for &lang in &Language::ALL[1..] {
            let s = tr(lang);
            assert_ne!(en.settings_title, s.settings_title, "{lang:?}");
            assert_ne!(en.nav_search, s.nav_search, "{lang:?}");
            assert!(!s.chromium_desc.is_empty(), "{lang:?}");
            assert!(s.gateway_hint.contains("motlysuana.org"), "{lang:?}");
            assert!(!s.toast_session_expired.is_empty(), "{lang:?}");
        }
    }

    #[test]
    fn only_chinese_ui_requires_extra_fallback_script_font() {
        assert_eq!(
            Language::ChineseSimplified.required_script_mask(),
            crate::ui::theme::SCRIPT_CN
        );
        assert!(Language::ChineseSimplified.prefers_chinese_font());
        for lang in [
            Language::English,
            Language::Vietnamese,
            Language::German,
            Language::Russian,
            Language::Spanish,
        ] {
            assert_eq!(lang.required_script_mask(), 0, "{lang:?}");
            assert!(!lang.prefers_chinese_font(), "{lang:?}");
        }
    }

    #[test]
    fn formatted_helpers_render_clean_translations() {
        assert_eq!(tracks_count(Language::English, 5), "5 tracks");
        assert_eq!(tracks_count(Language::Vietnamese, 5), "5 bài hát");
        assert_eq!(tracks_count(Language::German, 5), "5 Titel");
        assert_eq!(tracks_count(Language::Russian, 5), "5 треков");
        assert_eq!(tracks_count(Language::Spanish, 5), "5 pistas");
        assert_eq!(tracks_count(Language::ChineseSimplified, 5), "5 首曲目");
        assert_eq!(
            transition_duration_label(Language::English, 5.0),
            "Transition Duration: 5.0s"
        );
        assert_eq!(
            transition_duration_label(Language::Vietnamese, 5.0),
            "Thời lượng chuyển bài: 5.0 giây"
        );
        assert_eq!(
            eq_preset_label(Language::Vietnamese, "Bass Boost"),
            "Tăng Bass"
        );
        assert_eq!(
            eq_preset_label(Language::ChineseSimplified, "Bass Boost"),
            "重低音"
        );
        assert!(cache_used_label(Language::English, 250.0, 42).contains("250.0 MB"));
        assert!(cache_used_label(Language::English, 2048.0, 300).contains("2.00 GB"));
        assert!(cache_used_label(Language::Vietnamese, 5120.0, 800).contains("5.00 GB"));
        assert!(
            signed_in_oauth_toast(Language::Vietnamese, "Minh", true).contains("motlysuana.org")
        );
    }

    #[test]
    fn keys_macos_rewrites_spaced_and_compact_ctrl_shortcuts() {
        assert_eq!(keys_macos("Previous (Ctrl+Left)"), "Previous (⌘←)");
        assert_eq!(keys_macos("Next (Ctrl+Right)"), "Next (⌘→)");
        assert_eq!(keys_macos("Ctrl + Left / Right"), "⌘← / ⌘→");
        assert_eq!(
            keys_macos("Floating Miniplayer (Ctrl+M)"),
            "Floating Miniplayer (⇧⌘M)"
        );
        assert_eq!(keys_macos("Ctrl + M"), "⇧⌘M");
        assert_eq!(keys_macos("Press Enter or Ctrl+F"), "Press Enter or ⌘F");
        assert_eq!(keys_macos("Ctrl + V"), "⌘V");
        assert_eq!(keys_macos("Ctrl + + / - / 0"), "⌘+ / ⌘- / ⌘0");
        assert_eq!(keys_macos("?  or  Ctrl + /"), "?  or  ⌘/");
    }

    #[test]
    fn language_deserialize_falls_back_to_english_on_unknown_variant() {
        let valid: Language = serde_json::from_str("\"vietnamese\"").expect("valid lang");
        assert_eq!(valid, Language::Vietnamese);

        let unknown: Language =
            serde_json::from_str("\"future_klingon\"").expect("unknown lang must fallback");
        assert_eq!(unknown, Language::English);

        let null_lang: Language = serde_json::from_str("null").expect("null lang must fallback");
        assert_eq!(null_lang, Language::English);

        let num_lang: Language = serde_json::from_str("42").expect("number lang must fallback");
        assert_eq!(num_lang, Language::English);
    }

    #[test]
    fn keys_borrows_without_allocation_when_unchanged() {
        let plain = keys("Play / Pause (Space)");
        assert!(matches!(plain, Cow::Borrowed(_)));
        #[cfg(not(target_os = "macos"))]
        {
            let ctrl = keys("Floating Miniplayer (Ctrl+M)");
            assert!(matches!(ctrl, Cow::Borrowed(_)));
        }
    }
}
