// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Search, profile, library, discover, lyrics, radio, and playlist-import actions for [`MotlyApp`].

use super::*;

impl MotlyApp {
    pub(super) fn trigger_search(&mut self, query: String, append: bool) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if append && self.search_busy {
            return;
        }
        if !append {
            if let Some(sc_url) = extract_soundcloud_url(&trimmed) {
                let ctx = self.egui_ctx.clone();
                self.resolve_and_open_url(&ctx, sc_url);
                return;
            }
        }
        let prev_tab = self.active_tab;
        let was_profile = self.profile_view_open;
        self.active_tab = NavTab::Search;
        self.profile_view_open = false;
        self.now_playing_open = false;
        self.return_page = None;
        if was_profile {
            self.clear_profile_state();
        }
        if self.cleanup_on_tab_leave(prev_tab, NavTab::Search) || was_profile {
            self.post_paint_trim_requested = true;
        }

        let mode = self.search_mode;
        let active_query = if append {
            let committed = match mode {
                SearchMode::Tracks => &self.search_tracks_query,
                SearchMode::Users => &self.search_users_query,
            };
            if committed.trim().is_empty() {
                trimmed
            } else {
                committed.trim().to_string()
            }
        } else {
            // Invalidate any stale results on the other tab (or on query change) and trim RAM
            // so switching between Tracks and Artists always syncs to the latest query.
            if self.search_tracks_query != trimmed || mode == SearchMode::Tracks {
                self.search_results.clear();
                self.search_results.shrink_to_fit();
                self.search_tracks_offset = 0;
                self.search_has_more = false;
                self.search_tracks_query.clear();
            }
            if self.search_users_query != trimmed || mode == SearchMode::Users {
                self.search_users.clear();
                self.search_users.shrink_to_fit();
                self.search_users_has_more = false;
                self.search_users_query.clear();
            }
            trimmed
        };

        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        self.search_busy = true;
        self.search_error = None;
        let offset = match mode {
            SearchMode::Tracks => {
                if append {
                    self.search_tracks_offset
                } else {
                    0
                }
            }
            SearchMode::Users => {
                if append {
                    self.search_users.len()
                } else {
                    0
                }
            }
        };
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match mode {
                SearchMode::Tracks => {
                    match client
                        .search_tracks(&active_query, SEARCH_PAGE_SIZE, offset)
                        .await
                    {
                        Ok((tracks, has_more)) => {
                            let _ = tx.send(AppEvent::SearchResults {
                                gen,
                                query: active_query,
                                tracks,
                                has_more,
                                append,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::SearchFailed { gen, error: e });
                        }
                    }
                }
                SearchMode::Users => {
                    match client
                        .search_users(&active_query, SEARCH_PAGE_SIZE, offset)
                        .await
                    {
                        Ok((users, has_more)) => {
                            let _ = tx.send(AppEvent::UserSearchResults {
                                gen,
                                query: active_query,
                                users,
                                has_more,
                                append,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::UserSearchFailed { gen, error: e });
                        }
                    }
                }
            }
            wake();
        });
    }

    fn clear_profile_lists_for_load(&mut self, clear_main: bool) {
        if clear_main {
            self.active_profile = None;
            self.profile_tab = ProfileTab::Popular;
            self.profile_popular.clear();
            self.profile_popular.shrink_to_fit();
            self.profile_popular_cleared = false;
            self.profile_follow_busy = false;
            self.profile_tracks.clear();
            self.profile_tracks.shrink_to_fit();
            self.profile_tracks_next = None;
            self.profile_playlists.clear();
            self.profile_playlists.shrink_to_fit();
        }
        self.profile_reposts.clear();
        self.profile_reposts.shrink_to_fit();
        self.profile_reposts_next = None;
        self.profile_reposts_loaded = false;
        self.profile_likes.clear();
        self.profile_likes.shrink_to_fit();
        self.profile_likes_next = None;
        self.profile_likes_loaded = false;
    }

    pub(super) fn open_artist_target(&mut self, target: super::artist_links::ArtistTarget) {
        match target {
            super::artist_links::ArtistTarget::ById(user_id) => {
                self.open_profile(user_id, false);
            }
            super::artist_links::ArtistTarget::ByName(name) => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return;
                }
                self.now_playing_open = false;
                let norm_key = crate::artist_names::normalize_artist_strict(trimmed);
                // Reuse the currently loaded profile without a request ONLY when an earlier
                // resolution already confirmed this exact `(normalized_name, user_id)` pair.
                if self.active_profile.as_ref().is_some_and(|p| {
                    self.resolved_artist_alias
                        .as_ref()
                        .is_some_and(|(k, id)| *id == p.id && *k == norm_key)
                }) {
                    self.profile_view_open = true;
                    self.profile_selected_playlist = None;
                    return;
                }
                self.profile_view_open = true;
                self.profile_selected_playlist = None;
                self.clear_profile_lists_for_load(true);
                self.pending_profile_target =
                    Some(super::artist_links::ArtistTarget::ByName(trimmed.to_string()));
                self.resolved_artist_alias = None;
                self.profile_busy = true;
                self.profile_tracks_busy = false;
                self.profile_reposts_busy = false;
                self.profile_likes_busy = false;
                self.profile_error = None;
                self.profile_load_gen = self.profile_load_gen.wrapping_add(1);
                let gen = self.profile_load_gen;
                let confirmed_like_rev = self.confirmed_like_rev;
                let query = trimmed.to_string();
                let client = self.client.clone();
                let tx = self.event_tx.clone();
                let wake = self.wake_ui_closure();
                self.rt.spawn(async move {
                    match client.search_users(&query, SEARCH_PAGE_SIZE, 0).await {
                        Ok((users, has_more)) => {
                            if let Some(matched_id) =
                                super::artist_links::pick_best_artist_match(&query, &users)
                            {
                                fetch_and_emit_profile(
                                    &client,
                                    &tx,
                                    matched_id,
                                    gen,
                                    confirmed_like_rev,
                                )
                                .await;
                            } else {
                                let _ = tx.send(AppEvent::ArtistLookupFallbackToSearch {
                                    gen,
                                    query,
                                    users,
                                    has_more,
                                });
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(AppEvent::ProfileFailed { gen, error });
                        }
                    }
                    wake();
                });
            }
        }
    }

    pub(super) fn open_profile(&mut self, user_id: u64, force_refresh: bool) {
        if user_id == 0 {
            return;
        }
        self.now_playing_open = false;
        self.profile_view_open = true;
        self.profile_selected_playlist = None;
        if !force_refresh
            && self
                .active_profile
                .as_ref()
                .is_some_and(|p| p.id == user_id)
        {
            return;
        }
        let switching = self.active_profile.as_ref().is_none_or(|p| p.id != user_id);
        if switching || force_refresh {
            self.clear_profile_lists_for_load(switching);
        }
        if switching {
            self.resolved_artist_alias = None;
        }
        self.pending_profile_target = Some(super::artist_links::ArtistTarget::ById(user_id));
        self.profile_busy = true;
        self.profile_tracks_busy = false;
        self.profile_reposts_busy = false;
        self.profile_likes_busy = false;
        self.profile_error = None;
        self.profile_load_gen = self.profile_load_gen.wrapping_add(1);
        let gen = self.profile_load_gen;
        let confirmed_like_rev = self.confirmed_like_rev;

        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            fetch_and_emit_profile(&client, &tx, user_id, gen, confirmed_like_rev).await;
            wake();
        });
    }

    pub(super) fn refresh_own_profile_likes_count(&self, user_id: u64) {
        if user_id == 0 {
            return;
        }
        let auth_gen = self.auth_session_gen;
        let confirmed_like_rev = self.confirmed_like_rev;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            if let Ok(profile) = client.fetch_user_profile(user_id).await {
                let _ = tx.send(AppEvent::OwnProfileLikesCountSynced {
                    auth_gen,
                    confirmed_like_rev,
                    user_id,
                    likes_count: profile.likes_count,
                });
                wake();
            }
        });
    }

    pub(super) fn load_more_profile_tracks(&mut self) {
        let Some(uid) = self.active_profile.as_ref().map(|p| p.id) else {
            return;
        };
        if self.profile_tracks_busy {
            return;
        }
        let Some(next) = self.profile_tracks_next.clone() else {
            return;
        };
        self.profile_tracks_busy = true;
        let gen = self.profile_load_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.fetch_user_tracks(uid, Some(&next)).await {
                Ok((tracks, next_href)) => {
                    let _ = tx.send(AppEvent::ProfileTracksPage {
                        gen,
                        tracks,
                        next_href,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::ProfileTracksFailed { gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn load_profile_track_list(&mut self, kind: ProfileTrackListKind, append: bool) {
        let Some(uid) = self.active_profile.as_ref().map(|p| p.id) else {
            return;
        };
        let (busy_slot, next_slot) = match kind {
            ProfileTrackListKind::Likes => (&mut self.profile_likes_busy, &self.profile_likes_next),
            ProfileTrackListKind::Reposts => {
                (&mut self.profile_reposts_busy, &self.profile_reposts_next)
            }
        };
        if *busy_slot {
            return;
        }
        let next = if append {
            let Some(n) = next_slot.clone() else {
                return;
            };
            Some(n)
        } else {
            None
        };
        *busy_slot = true;
        let gen = self.profile_load_gen;
        let confirmed_like_rev = self.confirmed_like_rev;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let res = match kind {
                ProfileTrackListKind::Likes => client.fetch_user_likes(uid, next.as_deref()).await,
                ProfileTrackListKind::Reposts => {
                    client.fetch_user_reposts(uid, next.as_deref()).await
                }
            };
            match res {
                Ok((tracks, next_href)) => {
                    let _ = tx.send(AppEvent::ProfileTrackListPage {
                        kind,
                        gen,
                        confirmed_like_rev,
                        user_id: uid,
                        tracks,
                        next_href,
                        append,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::ProfileTracksFailed { gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn enter_settings(&mut self, tab: SettingsTab) {
        if self.active_tab != NavTab::Settings {
            self.return_page = Some(ReturnPage {
                tab: self.active_tab,
                now_playing_open: self.now_playing_open,
                profile_view_open: self.profile_view_open,
            });
        }
        if self.active_tab == NavTab::Likes {
            self.likes_filtered_cache = None;
        }
        self.now_playing_open = false;
        self.profile_view_open = false;
        self.active_tab = NavTab::Settings;
        self.settings_tab = tab;
        if self.output_devices.is_empty() {
            self.trigger_output_devices_refresh();
        }
        if tab == SettingsTab::Storage {
            self.trigger_cache_stats_refresh();
        } else if tab == SettingsTab::Lyrics {
            self.trigger_lyrics_cache_stats_refresh();
        }
    }

    pub(super) fn toggle_settings(&mut self, tab: SettingsTab) {
        if !self.now_playing_open
            && !self.profile_view_open
            && self.active_tab == NavTab::Settings
            && (self.settings_tab == tab
                || (tab == SettingsTab::Equalizer && self.settings_tab == SettingsTab::Audio))
        {
            if let Some(page) = self.return_page.take() {
                self.active_tab = page.tab;
                self.now_playing_open = page.now_playing_open;
                self.profile_view_open = page.profile_view_open;
                if page.tab != NavTab::Settings {
                    self.output_devices.clear();
                    self.output_devices.shrink_to_fit();
                }
                if self.now_playing_open {
                    self.ensure_visible_lyrics_loaded();
                }
                return;
            }
        }
        self.enter_settings(tab);
    }

    pub(super) fn toggle_follow_profile(
        &mut self,
        ctx: &egui::Context,
        target_id: u64,
        follow: bool,
    ) {
        let Some(my_id) = self.user.as_ref().map(|u| u.id) else {
            self.enter_settings(SettingsTab::Account);
            let msg = tr(self.config.language).toast_signin_to_follow;
            self.show_toast(ctx, ToastKind::Info, msg);
            return;
        };
        if self.profile_follow_busy {
            return;
        }
        self.profile_follow_busy = true;
        if let Some(ref mut prof) = self.active_profile {
            if prof.id == target_id {
                prof.is_following = follow;
                if follow {
                    prof.followers_count = prof.followers_count.saturating_add(1);
                } else {
                    prof.followers_count = prof.followers_count.saturating_sub(1);
                }
            }
        }
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let res = client.set_user_followed(my_id, target_id, follow).await;
            let _ = tx.send(AppEvent::FollowToggleResult {
                user_id: target_id,
                is_following: follow,
                error: res.err(),
            });
            wake();
        });
    }

    pub(super) fn trigger_likes(&mut self, append: bool) {
        let Some(uid) = self.user.as_ref().map(|u| u.id) else {
            return;
        };
        if self.likes_busy {
            return;
        }
        // If a confirmed Like/Unlike shifted native numeric page offsets (`scnative_page:`),
        // restart from page 0 so no boundary track is skipped; cleared once page 0 loads.
        let append = append && !self.likes_native_paging_shifted;
        let next = if append {
            self.likes_next_href.clone()
        } else {
            None
        };
        if append && next.is_none() {
            return;
        }
        if append {
            self.likes_last_append_href = next.clone();
        } else {
            self.likes_last_append_href = None;
            self.likes_empty_append_pages = 0;
        }
        self.likes_busy = true;
        self.likes_error = None;
        let auth_gen = self.auth_session_gen;
        let confirmed_like_rev = self.confirmed_like_rev;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.fetch_likes(uid, next.as_deref()).await {
                Ok((tracks, next_href)) => {
                    let _ = tx.send(AppEvent::LikesLoaded {
                        auth_gen,
                        confirmed_like_rev,
                        tracks,
                        next_href,
                        append,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::LikesFailed { auth_gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn trigger_play_history_sync(&mut self) {
        if self.user.is_none() || self.play_history_busy {
            return;
        }
        self.play_history_busy = true;
        let auth_gen = self.auth_session_gen;
        let boost_gen = self.web_boost_gen;
        let history_rev = self.recent_history_rev;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let (res, web_expired) = client.fetch_play_history().await;
            if web_expired {
                let _ = tx.send(AppEvent::WebDiscoverTokenExpired {
                    auth_gen,
                    boost_gen,
                });
            }
            let tracks = res.unwrap_or_default();
            let _ = tx.send(AppEvent::PlayHistorySynced {
                auth_gen,
                history_rev,
                tracks,
            });
            wake();
        });
    }

    pub(super) fn trigger_playlists(&mut self) {
        let Some(uid) = self.user.as_ref().map(|u| u.id) else {
            return;
        };
        if self.playlists_busy {
            return;
        }
        self.playlists_busy = true;
        self.playlists_error = None;
        let auth_gen = self.auth_session_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.fetch_playlists(uid).await {
                Ok(playlists) => {
                    let _ = tx.send(AppEvent::PlaylistsLoaded {
                        auth_gen,
                        playlists,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::PlaylistsFailed { auth_gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn trigger_playlist_tracks(&mut self, playlist_id: u64, open_view: bool) {
        if open_view {
            let prev_tab = self.active_tab;
            self.active_tab = NavTab::Playlists;
            self.now_playing_open = false;
            self.return_page = None;
            self.selected_playlist_id = Some(playlist_id);
            if self.cleanup_on_tab_leave(prev_tab, NavTab::Playlists) {
                self.post_paint_trim_requested = true;
            }
        }
        self.retain_single_cached_playlist(playlist_id);
        if self.imported_playlists.iter().any(|p| p.id == playlist_id) {
            self.playlists_busy = false;
            return;
        }
        if open_view
            && self
                .playlists
                .iter()
                .find(|p| p.id == playlist_id)
                .is_some_and(|p| !playlist_needs_full_fetch(p))
        {
            self.playlists_busy = false;
            return;
        }
        self.playlists_busy = true;
        let auth_gen = self.auth_session_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.fetch_playlist_tracks(playlist_id).await {
                Ok(tracks) => {
                    let _ = tx.send(AppEvent::PlaylistTracksLoaded {
                        auth_gen,
                        playlist_id,
                        tracks,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::PlaylistTracksFailed { auth_gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn resolve_and_open_url(&mut self, ctx: &egui::Context, url: String) {
        if self.url_resolve_busy {
            return;
        }
        self.url_resolve_busy = true;
        self.url_resolve_gen = self.url_resolve_gen.wrapping_add(1);
        let gen = self.url_resolve_gen;
        let msg = tr(self.config.language).toast_url_resolving;
        self.show_toast(ctx, ToastKind::Info, msg);
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.resolve_soundcloud_url(&url).await {
                Ok(result) => {
                    let _ = tx.send(AppEvent::UrlResolved { gen, result });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::UrlResolveFailed { gen, error });
                }
            }
            wake();
        });
    }

    /// Runs a single isolated 0-byte `HEAD` request against GitHub Releases and exits
    /// immediately (zero background threads, zero polling timers, zero retained sockets).
    pub(super) fn trigger_update_check(&mut self, manual: bool) {
        if self.update_check_busy {
            return;
        }
        self.update_check_busy = true;
        if manual {
            self.update_status_msg = None;
        }
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let result = check_latest_release_once().await;
            let _ = tx.send(AppEvent::UpdateCheckFinished { manual, result });
            wake();
        });
    }

    pub(super) fn trigger_related_radio(&mut self, seed_track_id: u64) {
        if !self.config.enable_radio {
            return;
        }
        self.radio_busy = true;
        self.radio_gen = self.radio_gen.wrapping_add(1);
        let gen = self.radio_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.fetch_related_tracks(seed_track_id, 25).await {
                Ok(tracks) => {
                    let _ = tx.send(AppEvent::RelatedTracksLoaded {
                        gen,
                        seed_track_id,
                        tracks,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::RelatedTracksFailed {
                        gen,
                        seed_track_id,
                        error,
                    });
                }
            }
            wake();
        });
    }

    pub(super) fn clear_feed_state(&mut self) {
        self.feed_gen = self.feed_gen.wrapping_add(1);
        self.feed_busy = false;
        self.feed_error = None;
        self.feed_next_href = None;
        self.feed_items.clear();
        self.feed_items.shrink_to_fit();
    }

    pub(super) fn trigger_following_feed(&mut self, load_more: bool) {
        if !self.config.enable_following_feed || self.user.is_none() || self.feed_busy {
            return;
        }
        if load_more && self.feed_items.len() >= MAX_FEED_ITEMS {
            self.feed_next_href = None;
            return;
        }
        let next_href = if load_more {
            match self.feed_next_href.clone() {
                Some(h) => Some(h),
                None => return,
            }
        } else {
            None
        };
        self.feed_gen = self.feed_gen.wrapping_add(1);
        let gen = self.feed_gen;
        self.feed_busy = true;
        self.feed_error = None;

        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.fetch_following_feed(next_href.as_deref()).await {
                Ok(page) => {
                    let _ = tx.send(AppEvent::FeedLoaded {
                        gen,
                        append: load_more,
                        page,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::FeedFailed { gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn clear_discover_state(&mut self) {
        self.discover_gen = self.discover_gen.wrapping_add(1);
        self.mfy_gen = self.mfy_gen.wrapping_add(1);
        self.discover_rev = self.discover_rev.wrapping_add(1);
        self.discover_busy = false;
        self.discover_inflight_key = None;
        self.mfy_inflight_id = None;
        self.discover_error = None;
        self.discover_tracks.clear();
        self.discover_tracks.shrink_to_fit();
        self.discover_playlists.clear();
        self.discover_playlists.shrink_to_fit();
        self.discover_system_shelves.clear();
        self.discover_system_shelves.shrink_to_fit();
        self.selected_discover_playlist = None;
        self.discover_shelves_cache = None;
    }

    pub(super) fn trigger_discover(&mut self) {
        if !self.config.enable_discover {
            return;
        }
        if self.discover_busy
            && self
                .discover_inflight_key
                .as_ref()
                .is_some_and(|(k, g)| k == &self.discover_kind && g == &self.discover_genre)
        {
            return;
        }
        self.discover_busy = true;
        self.discover_inflight_key =
            Some((self.discover_kind.clone(), self.discover_genre.clone()));
        self.discover_error = None;
        self.discover_gen = self.discover_gen.wrapping_add(1);
        let gen = self.discover_gen;
        let auth_gen = self.auth_session_gen;
        let boost_gen = self.web_boost_gen;
        let client = self.client.clone();
        let kind = self.discover_kind.clone();
        let genre = self.discover_genre.clone();
        let lang = self.config.language;
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let (tracks_res, pls_res, (system_shelves, web_expired)) = tokio::join!(
                client.fetch_discover_charts(&kind, &genre, 35),
                client.fetch_discover_playlists(&genre, 12),
                client.fetch_discover_system_shelves(lang),
            );
            if web_expired {
                let _ = tx.send(AppEvent::WebDiscoverTokenExpired {
                    auth_gen,
                    boost_gen,
                });
            }
            match tracks_res {
                Ok(tracks) => {
                    let playlists = pls_res.unwrap_or_default();
                    let _ = tx.send(AppEvent::DiscoverLoaded {
                        gen,
                        tracks,
                        playlists,
                        system_shelves,
                    });
                }
                Err(error) => {
                    let playlists = pls_res.unwrap_or_default();
                    if !playlists.is_empty() || !system_shelves.is_empty() {
                        let _ = tx.send(AppEvent::DiscoverLoaded {
                            gen,
                            tracks: Vec::new(),
                            playlists,
                            system_shelves,
                        });
                    } else {
                        let _ = tx.send(AppEvent::DiscoverFailed { gen, error });
                    }
                }
            }
            wake();
        });
    }

    pub(super) fn trigger_made_for_you(
        &mut self,
        mix: crate::api::made_for_you::MadeForYouMix,
        autoplay: bool,
    ) {
        if !self.config.enable_discover {
            return;
        }
        let mix_key = mix
            .system_urn
            .clone()
            .or_else(|| mix.playlist_id.map(|id| format!("pl:{id}")))
            .unwrap_or_else(|| {
                let seed0 = mix.seed_tracks.first().map_or(0, |t| t.id);
                format!("{:?}:{seed0}:{}", mix.kind, mix.title)
            });
        if self.playlists_busy && self.mfy_inflight_id.as_deref() == Some(mix_key.as_str()) {
            return;
        }
        self.mfy_gen = self.mfy_gen.wrapping_add(1);
        let gen = self.mfy_gen;
        self.playlists_busy = true;
        self.mfy_inflight_id = Some(mix_key);
        if !autoplay {
            self.selected_discover_playlist = Some(Playlist {
                id: 0,
                title: mix.title.clone(),
                creator: mix.subtitle.clone(),
                creator_id: None,
                is_album: false,
                artwork_url: mix.artwork_url.clone(),
                track_count: 0,
                tracks: Vec::new(),
            });
        }
        let auth_gen = self.auth_session_gen;
        let boost_gen = self.web_boost_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let (res, web_expired) = client.load_made_for_you_playlist(&mix).await;
            if web_expired {
                let _ = tx.send(AppEvent::WebDiscoverTokenExpired {
                    auth_gen,
                    boost_gen,
                });
            }
            match res {
                Ok(playlist) => {
                    let _ = tx.send(AppEvent::MadeForYouLoaded {
                        gen,
                        playlist,
                        autoplay,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::MadeForYouFailed { gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn abort_inflight_lyrics(&mut self) {
        if let Some(handle) = self.lyrics_abort.take() {
            handle.abort();
        }
        self.lyrics_busy = false;
    }

    pub(super) fn reset_lyrics_state(&mut self) {
        self.lyrics_gen = self.lyrics_gen.wrapping_add(1);
        self.abort_inflight_lyrics();
        self.lyrics = None;
        self.lyrics_error = None;
    }

    pub(super) fn is_lyrics_visible(&self) -> bool {
        self.config.enable_lyrics
            && !self.window_hidden.load(Ordering::Acquire)
            && ((self.now_playing_open && self.show_lyrics && !self.miniplayer_mode)
                || (self.miniplayer_mode && self.config.miniplayer_show_lyrics))
    }

    pub(super) fn ensure_visible_lyrics_loaded(&mut self) {
        if self.is_lyrics_visible() {
            self.trigger_lyrics();
        }
    }

    pub(super) fn trigger_lyrics(&mut self) {
        self.trigger_lyrics_with_options(false);
    }

    pub(super) fn trigger_lyrics_with_options(&mut self, bypass_negative_cache: bool) {
        if !self.is_lyrics_visible() {
            return;
        }
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        if !bypass_negative_cache && self.lyrics.as_ref().is_some_and(|l| l.track_id == track.id) {
            return;
        }
        if bypass_negative_cache {
            crate::api::lyrics::reset_circuit_breakers();
        }
        self.abort_inflight_lyrics();
        self.lyrics_busy = true;
        self.lyrics_error = None;
        self.lyrics_gen = self.lyrics_gen.wrapping_add(1);
        let gen = self.lyrics_gen;
        // Neutral HTTPS-only no-redirect client (zero SoundCloud auth headers, zero redirects).
        let no_redirect_http = self.client.no_redirect_http_client();
        let opts = crate::api::lyrics::LyricsLookupOptions {
            enable_lyricsplus: self.config.enable_lyricsplus,
            lyricsplus_mirror: self.config.lyricsplus_mirror.clone(),
            cache_dir: Some(self.paths.lyrics_cache_dir.clone()),
            bypass_negative_cache,
            write_epoch: Some((
                Arc::clone(&self.lyrics_cache_epoch),
                self.lyrics_cache_epoch.load(Ordering::SeqCst),
            )),
        };
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        let handle = self.rt.spawn(async move {
            let dur_secs = track.duration_ms as f64 / 1000.0;
            let res = tokio::time::timeout(
                crate::api::lyrics::TOTAL_LYRICS_TIMEOUT,
                fetch_lyrics_for_track_with_options(
                    &no_redirect_http,
                    track.id,
                    &track.title,
                    &track.artist,
                    dur_secs,
                    opts,
                ),
            )
            .await;
            match res {
                Ok(Ok(lyrics)) => {
                    let _ = tx.send(AppEvent::LyricsLoaded { gen, lyrics });
                }
                Ok(Err(error)) => {
                    let _ = tx.send(AppEvent::LyricsFailed {
                        gen,
                        track_id: track.id,
                        error,
                    });
                }
                Err(_) => {
                    let _ = tx.send(AppEvent::LyricsFailed {
                        gen,
                        track_id: track.id,
                        error: "Lyrics lookup timed out".to_string(),
                    });
                }
            }
            wake();
        });
        self.lyrics_abort = Some(handle.abort_handle());
    }

    pub(super) fn trigger_import_playlist(&mut self, input: String, custom_name: String) {
        if !self.config.enable_playlist_import {
            return;
        }
        self.import_cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        self.import_cancel = cancel.clone();
        self.import_gen = self.import_gen.wrapping_add(1);
        let import_gen = self.import_gen;
        self.import_busy = true;
        self.import_progress = None;
        self.import_error = None;
        let auth_gen = self.auth_session_gen;
        let no_matches_msg = tr(self.config.language).import_no_matches.to_string();
        let client = self.client.clone();
        let no_redirect_http = client.no_redirect_http_client();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            let custom = (!custom_name.trim().is_empty()).then_some(custom_name.as_str());
            match extract_playlist_seeds(&no_redirect_http, &input, custom).await {
                Ok(extracted) => {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let tx_prog = tx.clone();
                    let wake_prog = wake.clone();
                    let pl = match_seeds_on_soundcloud(
                        &client,
                        extracted,
                        &cancel,
                        move |current, total| {
                            let _ = tx_prog.send(AppEvent::ImportProgress {
                                import_gen,
                                current,
                                total,
                            });
                            wake_prog();
                        },
                    )
                    .await;
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    if pl.tracks.is_empty() {
                        let _ = tx.send(AppEvent::ImportFailed {
                            auth_gen,
                            import_gen,
                            error: no_matches_msg,
                        });
                    } else {
                        let _ = tx.send(AppEvent::ImportCompleted {
                            auth_gen,
                            import_gen,
                            playlist: pl,
                        });
                    }
                }
                Err(error) => {
                    if !cancel.load(Ordering::Acquire) {
                        let _ = tx.send(AppEvent::ImportFailed {
                            auth_gen,
                            import_gen,
                            error,
                        });
                    }
                }
            }
            wake();
        });
    }
}

async fn fetch_and_emit_profile(
    client: &crate::api::SoundCloudClient,
    tx: &crossbeam_channel::Sender<AppEvent>,
    user_id: u64,
    gen: u64,
    confirmed_like_rev: u64,
) {
    let (prof_res, top_res, tracks_res, pls_res) = tokio::join!(
        client.fetch_user_profile(user_id),
        client.fetch_user_top_tracks(user_id),
        client.fetch_user_tracks(user_id, None),
        client.fetch_user_playlists(user_id),
    );
    match prof_res {
        Ok(profile) => {
            let popular = top_res.unwrap_or_default();
            let (tracks, tracks_next) = tracks_res.unwrap_or_default();
            let playlists = pls_res.unwrap_or_default();
            let _ = tx.send(AppEvent::ProfileLoaded {
                gen,
                confirmed_like_rev,
                profile: Box::new(profile),
                popular,
                tracks,
                tracks_next,
                playlists,
            });
        }
        Err(error) => {
            let _ = tx.send(AppEvent::ProfileFailed { gen, error });
        }
    }
}
