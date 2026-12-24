// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Background `AppEvent`, `MediaAction`, and `TrayAction` dispatcher for [`MotlyApp`].

use super::*;

impl MotlyApp {
    pub(super) fn drain_events(&mut self, ctx: &egui::Context) {
        let mut headless_settled_gen: Option<u64> = None;
        if let Some(synced) = self.headless.take_ui_sync() {
            let prev_idx = self.queue_index;
            self.queue_index = synced.queue_index;
            self.manual_queue_count = crate::queue::clamp_manual_count(
                self.queue.len(),
                self.queue_index,
                synced.manual_queue_count,
            );
            self.active_load_gen = synced.active_load_gen;
            self.is_buffering = synced.is_buffering;
            if !synced.is_buffering {
                headless_settled_gen = Some(synced.active_load_gen);
            }
            if let Some(q) = synced.quality {
                self.current_quality = Some(q);
            }
            if let Some(err) = synced.load_error {
                let msg = playback_failed_toast(self.config.language, &err);
                self.show_toast(ctx, ToastKind::Error, msg);
            }
            if synced.queue_index != prev_idx {
                self.restored_resume_secs = None;
                if let Some(track) = synced
                    .queue_index
                    .and_then(|idx| self.queue.get(idx))
                    .cloned()
                {
                    self.active_track_meta = Some((track.id, track.duration_ms as f64 / 1000.0));
                    self.last_progress_checkpoint = Instant::now();
                    self.last_checkpoint_pos_secs = 0.0;
                    self.record_history(track);
                }
            }
            self.sync_headless();
        }

        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                AppEvent::AuthVerified {
                    auth_gen,
                    user,
                    client_id,
                } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.auth_busy = false;
                    self.auth_error = None;
                    let mut should_save = false;
                    if let Some(cid) = client_id {
                        if self.config.client_id.as_deref() != Some(cid.as_str()) {
                            self.config.client_id = Some(cid);
                            should_save = true;
                        }
                    }
                    if self.token_pending_persist {
                        // Token verified: invalidate any preserved unreadable credential slots
                        // from an earlier machine/session so saving does not resurrect old auth.
                        self.token_pending_persist = false;
                        self.config.unreadable_secrets = false;
                        self.config.invalidate_secrets_cache();
                        should_save = true;
                    }
                    if should_save {
                        self.save_config();
                    }
                    let welcome = signed_in_toast(self.config.language, &user.username);
                    self.complete_account_sign_in(ctx, user, welcome);
                }
                AppEvent::AuthFailed { auth_gen, error } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.auth_busy = false;
                    self.oauth_waiting_url = None;
                    self.oauth_waiting_host = None;
                    if self.token_pending_persist {
                        // The manually entered token is invalid: drop it
                        // from config, client and disk so the next start
                        // does not auto-login with a dead token.
                        self.token_pending_persist = false;
                        self.config.oauth_token = None;
                        self.config.oauth_session_id = None;
                        self.config.oauth_api_host = None;
                        self.save_config();
                        let client = self.client.clone();
                        self.rt.block_on(async {
                            client.set_oauth_token(None).await;
                            client.set_oauth_session_id(None).await;
                            client.set_oauth_api_host(None).await;
                        });
                        self.auth_error = Some(error.clone());
                        self.show_toast(ctx, ToastKind::Error, error);
                    } else if is_unauthorized_auth_error(&error) {
                        // Saved credentials were definitively rejected (HTTP 401):
                        // clear them and the cached account snapshot once so the app
                        // does not repeat 401 on every relaunch while looking signed in.
                        // Transient errors (offline / 5xx / timeout) preserve saved auth.
                        self.clear_expired_auth_session();
                        let msg = tr(self.config.language).toast_session_expired.to_string();
                        self.auth_error = Some(msg.clone());
                        self.show_toast(ctx, ToastKind::Error, msg);
                    } else {
                        self.auth_error = Some(error.clone());
                        self.show_toast(ctx, ToastKind::Error, error);
                    }
                }
                AppEvent::OAuthLoginUrlReady {
                    auth_url,
                    api_host,
                    flow_gen,
                } => {
                    if flow_gen == self.oauth_flow_gen {
                        self.oauth_waiting_url = Some(auth_url);
                        self.oauth_waiting_host = Some(api_host);
                    }
                }
                AppEvent::OAuthSessionCompleted {
                    session_id,
                    api_host,
                    user,
                    flow_gen,
                } => {
                    if flow_gen == self.oauth_flow_gen {
                        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
                        self.web_boost_gen = self.web_boost_gen.wrapping_add(1);
                        self.auth_busy = false;
                        self.web_boost_busy = false;
                        self.web_boost_error = None;
                        self.web_boost_input.clear();
                        self.oauth_waiting_url = None;
                        self.oauth_waiting_host = None;
                        self.auth_error = None;
                        self.has_session_auth = true;
                        self.token_pending_persist = false;
                        self.config.oauth_token = None;
                        self.config.web_discover_token = None;
                        self.config.unreadable_secrets = false;
                        self.config.invalidate_secrets_cache();
                        self.fence_background_config_saves();
                        if !self.is_config_read_only() {
                            let _ = crate::platform::secrets::delete_secret_for(
                                self.paths.mode,
                                "oauth_token",
                            );
                            let _ = crate::platform::secrets::delete_secret_for(
                                self.paths.mode,
                                "web_discover_token",
                            );
                        }
                        self.config.oauth_session_id = Some(session_id.clone());
                        self.config.oauth_api_host = Some(api_host.clone());
                        self.save_config();
                        let client = self.client.clone();
                        let host_owned = api_host.clone();
                        self.rt.block_on(async {
                            client.set_oauth_token(None).await;
                            client.set_web_discover_token(None).await;
                            client.set_oauth_api_host(Some(host_owned)).await;
                            client.set_oauth_session_id(Some(session_id)).await;
                        });
                        let welcome = signed_in_oauth_toast(
                            self.config.language,
                            &user.username,
                            api_host == MOTLY_AUTH_API_HOST,
                        );
                        self.complete_account_sign_in(ctx, user, welcome);
                    }
                }
                AppEvent::WebDiscoverTokenVerified {
                    auth_gen,
                    boost_gen,
                    token,
                } => {
                    if auth_gen != self.auth_session_gen
                        || boost_gen != self.web_boost_gen
                        || !self.has_session_auth
                    {
                        continue;
                    }
                    self.web_boost_busy = false;
                    self.web_boost_error = None;
                    self.web_boost_input.clear();
                    self.web_boost_input.shrink_to_fit();
                    self.config.web_discover_token = Some(token.clone());
                    self.save_config();
                    let client = self.client.clone();
                    self.rt.block_on(async {
                        client.set_web_discover_token(Some(token)).await;
                    });
                    self.trigger_play_history_sync();
                    self.clear_discover_state();
                    if self.config.enable_discover {
                        self.trigger_discover();
                    }
                    let msg = tr(self.config.language).web_boost_connected_toast;
                    self.show_toast(ctx, ToastKind::Success, msg);
                }
                AppEvent::WebDiscoverTokenFailed {
                    auth_gen,
                    boost_gen,
                    error,
                } => {
                    if auth_gen != self.auth_session_gen || boost_gen != self.web_boost_gen {
                        continue;
                    }
                    self.web_boost_busy = false;
                    self.web_boost_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::WebDiscoverTokenExpired {
                    auth_gen,
                    boost_gen,
                } => {
                    if auth_gen != self.auth_session_gen || boost_gen != self.web_boost_gen {
                        continue;
                    }
                    self.disconnect_web_discover_token(ctx, true);
                }
                AppEvent::SearchResults {
                    gen,
                    query,
                    mut tracks,
                    has_more,
                    append,
                } => {
                    if gen != self.search_gen {
                        continue;
                    }
                    self.search_busy = false;
                    self.search_tracks_query = query;
                    self.search_has_more = has_more;
                    self.stamp_confirmed_likes(&mut tracks);
                    self.scan_tracks_scripts(&tracks);
                    let fetched_len = tracks.len();
                    if append {
                        self.search_tracks_offset =
                            self.search_tracks_offset.saturating_add(fetched_len);
                        self.search_results.extend(tracks);
                    } else {
                        self.search_tracks_offset = fetched_len;
                        self.search_results = tracks;
                    }
                }
                AppEvent::SearchFailed { gen, error } => {
                    if gen != self.search_gen {
                        continue;
                    }
                    self.search_busy = false;
                    self.search_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::UserSearchResults {
                    gen,
                    query,
                    users,
                    has_more,
                    append,
                } => {
                    if gen != self.search_gen {
                        continue;
                    }
                    self.search_busy = false;
                    self.search_users_query = query;
                    self.search_users_has_more = has_more;
                    self.scan_users_scripts(&users);
                    if append {
                        self.search_users.extend(users);
                    } else {
                        self.search_users = users;
                    }
                }
                AppEvent::UserSearchFailed { gen, error } => {
                    if gen != self.search_gen {
                        continue;
                    }
                    self.search_busy = false;
                    self.search_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::ProfileLoaded {
                    gen,
                    confirmed_like_rev,
                    profile,
                    mut popular,
                    mut tracks,
                    tracks_next,
                    mut playlists,
                } => {
                    if gen == self.profile_load_gen {
                        let prof_id = profile.id;
                        let is_own_profile = self.user.as_ref().is_some_and(|u| u.id == prof_id);
                        self.stamp_confirmed_likes(&mut popular);
                        self.stamp_confirmed_likes(&mut tracks);
                        for pl in &mut playlists {
                            self.stamp_confirmed_likes(&mut pl.tracks);
                        }
                        self.scan_tracks_scripts(&popular);
                        self.scan_tracks_scripts(&tracks);
                        self.scan_playlists_scripts(&playlists);
                        self.profile_busy = false;
                        self.profile_error = None;
                        let mut incoming_profile = *profile;
                        let stale_own_count =
                            is_own_profile && confirmed_like_rev != self.confirmed_like_rev;
                        if let Some(existing_count) = self
                            .active_profile
                            .as_ref()
                            .filter(|p| stale_own_count && p.id == prof_id)
                            .map(|p| p.likes_count)
                        {
                            incoming_profile.likes_count = existing_count;
                        }
                        self.active_profile = Some(incoming_profile);
                        if let Some(artist_links::ArtistTarget::ByName(q)) =
                            self.pending_profile_target.take()
                        {
                            self.resolved_artist_alias = Some((
                                crate::artist_names::normalize_artist_strict(&q),
                                prof_id,
                            ));
                        } else if self
                            .resolved_artist_alias
                            .as_ref()
                            .is_some_and(|(_, id)| *id != prof_id)
                        {
                            self.resolved_artist_alias = None;
                        }
                        self.profile_popular = popular;
                        self.profile_popular_cleared = false;
                        self.profile_tracks = tracks;
                        self.profile_tracks_next = tracks_next;
                        self.profile_playlists = playlists;
                        if stale_own_count {
                            self.refresh_own_profile_likes_count(prof_id);
                        }
                        if self.profile_tab == ProfileTab::Reposts
                            && !self.profile_reposts_loaded
                            && !self.profile_reposts_busy
                        {
                            self.load_profile_track_list(ProfileTrackListKind::Reposts, false);
                        } else if self.profile_tab == ProfileTab::Likes
                            && self.profile_likes.is_empty()
                            && !self.profile_likes_busy
                        {
                            self.load_profile_track_list(ProfileTrackListKind::Likes, false);
                        }
                    }
                }
                AppEvent::OwnProfileLikesCountSynced {
                    auth_gen,
                    confirmed_like_rev,
                    user_id,
                    likes_count,
                } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    if confirmed_like_rev != self.confirmed_like_rev {
                        if self.active_profile.as_ref().is_some_and(|p| p.id == user_id) {
                            self.refresh_own_profile_likes_count(user_id);
                        }
                        continue;
                    }
                    if let Some(prof) = self.active_profile.as_mut().filter(|p| p.id == user_id) {
                        prof.likes_count = likes_count;
                    }
                }
                AppEvent::ProfileFailed { gen, error } => {
                    if gen == self.profile_load_gen {
                        self.profile_busy = false;
                        self.profile_error = Some(error.clone());
                        self.show_toast(ctx, ToastKind::Error, error);
                    }
                }
                AppEvent::ArtistLookupFallbackToSearch {
                    gen,
                    query,
                    users,
                    has_more,
                } => {
                    if gen == self.profile_load_gen {
                        let pending_in_return = !self.profile_view_open
                            && self
                                .return_page
                                .as_ref()
                                .is_some_and(|rp| rp.profile_view_open);
                        if !self.profile_view_open && !pending_in_return {
                            self.profile_busy = false;
                            self.pending_profile_target = None;
                            continue;
                        }
                        let prev_tab = self.active_tab;
                        self.clear_profile_state();
                        if pending_in_return {
                            // Keep Settings open; redirect its return destination to Search -> Artists
                            // so closing Settings reveals the ready fallback results instead of an empty profile.
                            if let Some(ref mut rp) = self.return_page {
                                rp.profile_view_open = false;
                                rp.tab = NavTab::Search;
                            }
                        } else {
                            self.active_tab = NavTab::Search;
                            self.profile_view_open = false;
                            self.now_playing_open = false;
                            self.return_page = None;
                            let _ = self.cleanup_on_tab_leave(prev_tab, NavTab::Search);
                            self.post_paint_trim_requested = true;
                        }
                        self.search_gen = self.search_gen.wrapping_add(1);
                        self.search_mode = SearchMode::Users;
                        self.search_query = query.clone();
                        self.search_results.clear();
                        self.search_results.shrink_to_fit();
                        self.search_tracks_offset = 0;
                        self.search_has_more = false;
                        self.search_tracks_query.clear();
                        self.search_tracks_query.shrink_to_fit();
                        self.search_users_query = query;
                        self.search_busy = false;
                        self.search_error = None;
                        self.search_users_has_more = has_more;
                        self.scan_users_scripts(&users);
                        self.search_users = users;
                    }
                }
                AppEvent::ProfileTracksPage {
                    gen,
                    mut tracks,
                    next_href,
                } => {
                    if gen == self.profile_load_gen {
                        self.stamp_confirmed_likes(&mut tracks);
                        self.scan_tracks_scripts(&tracks);
                        self.profile_tracks_busy = false;
                        self.profile_tracks.extend(tracks);
                        self.profile_tracks_next = next_href;
                    }
                }
                AppEvent::ProfileTracksFailed { gen, error } => {
                    if gen == self.profile_load_gen {
                        self.profile_tracks_busy = false;
                        self.profile_reposts_busy = false;
                        self.profile_likes_busy = false;
                        self.show_toast(ctx, ToastKind::Error, error);
                    }
                }
                AppEvent::ProfileTrackListPage {
                    kind,
                    gen,
                    confirmed_like_rev,
                    user_id,
                    mut tracks,
                    next_href,
                    append,
                } => {
                    if gen == self.profile_load_gen
                        && self
                            .active_profile
                            .as_ref()
                            .is_some_and(|p| p.id == user_id)
                    {
                        let is_own_profile = self.user.as_ref().is_some_and(|u| u.id == user_id);
                        if kind == ProfileTrackListKind::Likes && is_own_profile {
                            if confirmed_like_rev != self.confirmed_like_rev {
                                self.profile_likes_busy = false;
                                let is_numeric = append
                                    && self
                                        .profile_likes_next
                                        .as_deref()
                                        .is_some_and(|h| h.starts_with("scnative_page:"));
                                self.load_profile_track_list(
                                    ProfileTrackListKind::Likes,
                                    append && !is_numeric,
                                );
                                continue;
                            }
                            for t in &mut tracks {
                                t.liked = true;
                            }
                        } else {
                            self.stamp_confirmed_likes(&mut tracks);
                        }
                        self.scan_tracks_scripts(&tracks);
                        let cap = playback_actions::MAX_PROFILE_LIST_TRACKS;
                        let (busy_slot, list_slot, next_slot) = match kind {
                            ProfileTrackListKind::Likes => {
                                self.profile_likes_loaded = true;
                                (
                                    &mut self.profile_likes_busy,
                                    &mut self.profile_likes,
                                    &mut self.profile_likes_next,
                                )
                            }
                            ProfileTrackListKind::Reposts => {
                                self.profile_reposts_loaded = true;
                                (
                                    &mut self.profile_reposts_busy,
                                    &mut self.profile_reposts,
                                    &mut self.profile_reposts_next,
                                )
                            }
                        };
                        *busy_slot = false;
                        playback_actions::merge_confirmed_likes_page(
                            list_slot,
                            tracks,
                            append,
                            Some(cap),
                        );
                        *next_slot = if list_slot.len() >= cap {
                            None
                        } else {
                            next_href
                        };
                    }
                }
                AppEvent::FollowToggleResult {
                    user_id,
                    is_following,
                    error,
                } => {
                    self.profile_follow_busy = false;
                    if let Some(err) = error {
                        if let Some(ref mut prof) = self.active_profile {
                            if prof.id == user_id {
                                prof.is_following = !is_following;
                                if !is_following {
                                    prof.followers_count = prof.followers_count.saturating_add(1);
                                } else {
                                    prof.followers_count = prof.followers_count.saturating_sub(1);
                                }
                            }
                        }
                        self.show_toast(ctx, ToastKind::Error, err);
                    }
                }
                AppEvent::LikesLoaded {
                    auth_gen,
                    confirmed_like_rev,
                    tracks,
                    next_href,
                    append,
                } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.likes_busy = false;
                    if confirmed_like_rev != self.confirmed_like_rev {
                        // A like write settled after this request started; restart from page 0
                        // when using numeric `scnative_page:` paging so shifted offsets cannot
                        // skip boundary rows, or retry the linked cursor otherwise.
                        let is_numeric = append
                            && self
                                .likes_next_href
                                .as_deref()
                                .is_some_and(|h| h.starts_with("scnative_page:"));
                        self.trigger_likes(append && !is_numeric);
                        continue;
                    }
                    if !append {
                        self.likes_native_paging_shifted = false;
                        self.likes_empty_append_pages = 0;
                    }
                    let prev_len = self.likes_tracks.len();
                    self.scan_tracks_scripts(&tracks);
                    playback_actions::merge_confirmed_likes_page(
                        &mut self.likes_tracks,
                        tracks,
                        append,
                        None,
                    );
                    let echoed_cursor = append
                        && next_href.is_some()
                        && next_href == self.likes_last_append_href;
                    if append {
                        if self.likes_tracks.len() == prev_len && next_href.is_some() {
                            self.likes_empty_append_pages =
                                self.likes_empty_append_pages.saturating_add(1);
                        } else {
                            self.likes_empty_append_pages = 0;
                        }
                    }
                    self.likes_next_href =
                        if echoed_cursor || self.likes_empty_append_pages >= 2 {
                            None
                        } else {
                            next_href
                        };
                    self.stamp_confirmed_likes_across_lists();
                    self.likes_rev = self.likes_rev.wrapping_add(1);
                    self.likes_filtered_cache = None;
                    self.persist_library_cache();
                }
                AppEvent::PlayHistorySynced {
                    auth_gen,
                    history_rev,
                    tracks,
                } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.play_history_busy = false;
                    if history_rev != self.recent_history_rev || tracks.is_empty() {
                        continue;
                    }
                    let mut synced = tracks;
                    if !self.removed_history_ids.is_empty() {
                        synced.retain(|t| !self.removed_history_ids.contains(&t.id));
                    }
                    if synced.is_empty() {
                        continue;
                    }
                    self.stamp_confirmed_likes(&mut synced);
                    self.scan_tracks_scripts(&synced);
                    if merge_remote_history(&mut self.recent_history, synced) {
                        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
                        if !self.migration_failed_read_only {
                            let _ = save_recent_history(&self.cfg_path, &self.recent_history);
                        }
                    }
                }
                AppEvent::LikesFailed { auth_gen, error } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.likes_busy = false;
                    self.likes_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::PlaylistsLoaded {
                    auth_gen,
                    playlists,
                } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.playlists_busy = false;
                    self.scan_playlists_scripts(&playlists);
                    let mut merged = self.imported_playlists.clone();
                    merged.extend(playlists);
                    self.playlists = merged;
                    self.persist_library_cache();
                }
                AppEvent::PlaylistsFailed { auth_gen, error } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.playlists_busy = false;
                    self.playlists_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::PlaylistTracksLoaded {
                    auth_gen,
                    playlist_id,
                    mut tracks,
                } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.playlists_busy = false;
                    self.profile_busy = false;
                    if let Some((_, removed_ids)) = self
                        .pending_playlist_removed
                        .take()
                        .filter(|(pid, _)| *pid == playlist_id)
                    {
                        tracks.retain(|t| !removed_ids.contains(&t.id));
                    }
                    self.stamp_confirmed_likes(&mut tracks);
                    self.scan_tracks_scripts(&tracks);
                    let retain_in_library = super::should_cache_loaded_library_playlist(
                        self.active_tab,
                        self.selected_playlist_id,
                        &self.imported_playlists,
                        playlist_id,
                    );
                    if retain_in_library {
                        for pl in &mut self.playlists {
                            if pl.id == playlist_id {
                                pl.tracks = tracks.clone();
                                if !tracks.is_empty() {
                                    pl.track_count = tracks.len();
                                }
                            }
                        }
                    }
                    for pl in self
                        .discover_playlists
                        .iter_mut()
                        .chain(self.selected_discover_playlist.iter_mut())
                        .chain(self.profile_playlists.iter_mut())
                        .chain(self.profile_selected_playlist.iter_mut())
                    {
                        if pl.id == playlist_id {
                            pl.tracks = tracks.clone();
                            if !tracks.is_empty() {
                                pl.track_count = tracks.len();
                            }
                        }
                    }
                    if retain_in_library {
                        self.persist_library_cache();
                    }
                    if self.pending_play_playlist_id == Some(playlist_id) {
                        self.pending_play_playlist_id = None;
                        if !tracks.is_empty() {
                            let start = self.replace_queue(tracks, 0);
                            self.play_queue_at_opts(start, false);
                        }
                    }
                }
                AppEvent::PlaylistTracksFailed { auth_gen, error } => {
                    if auth_gen != self.auth_session_gen {
                        continue;
                    }
                    self.playlists_busy = false;
                    self.pending_play_playlist_id = None;
                    self.pending_playlist_removed = None;
                    self.playlists_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::LikeToggleSucceeded { track_id, req_gen } => {
                    self.finalize_like_toggle_success(track_id, req_gen);
                }
                AppEvent::LikeToggleFailed {
                    track_id,
                    req_gen,
                    error,
                } => {
                    self.handle_like_toggle_failed(ctx, track_id, req_gen, error);
                }
                AppEvent::TrackBuffering {
                    generation,
                    buffering,
                } => {
                    if buffering && headless_settled_gen.is_some_and(|g| generation <= g) {
                        // Headless playback already completed or failed this generation while hidden.
                    } else if generation >= self.active_load_gen {
                        self.active_load_gen = generation;
                        self.is_buffering = buffering;
                    }
                }
                AppEvent::TrackLoadReady {
                    generation,
                    quality,
                } => {
                    if generation == self.active_load_gen {
                        let entered_preview = quality.is_preview()
                            && self.current_quality != Some(StreamQuality::Preview);
                        self.is_buffering = false;
                        self.consecutive_unplayable_skips = 0;
                        self.current_quality = Some(quality);
                        let (b, c) = self.audio.cache_stats();
                        self.cache_bytes = b;
                        self.cache_tracks = c;
                        if let Some(track) = self.current_track().cloned() {
                            let snap = self.audio.snapshot();
                            if entered_preview {
                                self.media.set_metadata(
                                    &track.title,
                                    &track.artist,
                                    snap.duration_secs,
                                    track.artwork_url.as_deref(),
                                );
                                self.media.set_playback(snap.is_playing, snap.position_secs);
                                self.show_toast(
                                    ctx,
                                    ToastKind::Info,
                                    tr(self.config.language).preview_toast,
                                );
                            }
                            self.sync_presence_explicit(
                                Some(&track),
                                snap.is_playing,
                                snap.position_secs,
                                quality.is_preview(),
                            );
                        }
                        if entered_preview {
                            self.sync_headless();
                        }
                    }
                }
                AppEvent::TrackLoadFailed { generation, error } => {
                    if generation == self.active_load_gen {
                        self.is_buffering = false;
                        let cur_track = self.current_track();
                        let should_skip = self.auto_skip_unplayable
                            && crate::audio::skip::is_unplayable_track_error(cur_track, &error);
                        if should_skip {
                            if let Some(next_idx) = crate::audio::skip::next_skip_index(
                                self.queue.len(),
                                self.queue_index,
                                self.repeat,
                                self.shuffle,
                                self.consecutive_unplayable_skips,
                            ) {
                                let skipped_title = cur_track
                                    .map(|t| t.title.clone())
                                    .unwrap_or_else(|| "Track".to_string());
                                self.consecutive_unplayable_skips += 1;
                                let msg = skipped_unplayable_track_toast(
                                    self.config.language,
                                    &skipped_title,
                                );
                                self.show_toast(ctx, ToastKind::Info, msg);
                                self.play_queue_at_auto_skip(next_idx);
                                continue;
                            }
                            self.consecutive_unplayable_skips = 0;
                            self.auto_skip_unplayable = false;
                        } else {
                            self.consecutive_unplayable_skips = 0;
                        }
                        if !self.audio.snapshot().has_track {
                            self.sync_presence_explicit(None, false, 0.0, false);
                        }
                        let msg = playback_failed_toast(self.config.language, &error);
                        self.show_toast(ctx, ToastKind::Error, msg);
                    }
                }
                AppEvent::DiscoverLoaded {
                    gen,
                    mut tracks,
                    mut playlists,
                    system_shelves,
                } => {
                    if gen != self.discover_gen || !self.config.enable_discover {
                        continue;
                    }
                    self.discover_busy = false;
                    self.discover_inflight_key = None;
                    self.discover_error = None;
                    self.stamp_confirmed_likes(&mut tracks);
                    for pl in &mut playlists {
                        self.stamp_confirmed_likes(&mut pl.tracks);
                    }
                    self.scan_tracks_scripts(&tracks);
                    self.scan_playlists_scripts(&playlists);
                    self.discover_tracks = tracks;
                    self.discover_playlists = playlists;
                    self.discover_system_shelves = system_shelves;
                    self.discover_rev = self.discover_rev.wrapping_add(1);
                    self.discover_shelves_cache = None;
                }
                AppEvent::DiscoverFailed { gen, error } => {
                    if gen != self.discover_gen || !self.config.enable_discover {
                        continue;
                    }
                    self.discover_busy = false;
                    self.discover_inflight_key = None;
                    self.discover_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::MadeForYouLoaded {
                    gen,
                    mut playlist,
                    autoplay,
                } => {
                    if gen != self.mfy_gen || !self.config.enable_discover {
                        continue;
                    }
                    self.playlists_busy = false;
                    self.mfy_inflight_id = None;
                    self.stamp_confirmed_likes(&mut playlist.tracks);
                    self.scan_tracks_scripts(&playlist.tracks);
                    if autoplay {
                        if !playlist.tracks.is_empty() {
                            let start = self.replace_queue(playlist.tracks, 0);
                            self.consecutive_unplayable_skips = 0;
                            self.auto_skip_unplayable = true;
                            self.play_queue_at_opts(start, false);
                        }
                    } else {
                        self.selected_discover_playlist = Some(playlist);
                    }
                }
                AppEvent::MadeForYouFailed { gen, error } => {
                    if gen != self.mfy_gen {
                        continue;
                    }
                    self.playlists_busy = false;
                    self.mfy_inflight_id = None;
                    if self
                        .selected_discover_playlist
                        .as_ref()
                        .is_some_and(|p| p.id == 0 && p.tracks.is_empty())
                    {
                        self.selected_discover_playlist = None;
                    }
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::FeedLoaded {
                    gen,
                    append,
                    mut page,
                } => {
                    if gen != self.feed_gen
                        || !self.config.enable_following_feed
                        || self.user.is_none()
                    {
                        continue;
                    }
                    self.feed_busy = false;
                    self.feed_error = None;
                    self.stamp_confirmed_likes_iter(page.items.iter_mut().map(|it| &mut it.track));
                    let new_tracks: Vec<Track> =
                        page.items.iter().map(|it| it.track.clone()).collect();
                    self.scan_tracks_scripts(&new_tracks);
                    if !append {
                        self.feed_items.clear();
                    }
                    let capped =
                        append_dedup_capped(&mut self.feed_items, page.items, MAX_FEED_ITEMS);
                    self.feed_next_href = if capped { None } else { page.next_href };
                }
                AppEvent::FeedFailed { gen, error } => {
                    if gen != self.feed_gen || !self.config.enable_following_feed {
                        continue;
                    }
                    self.feed_busy = false;
                    self.feed_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::RelatedTracksLoaded {
                    gen,
                    seed_track_id,
                    mut tracks,
                } => {
                    if gen != self.radio_gen || !self.config.enable_radio {
                        continue;
                    }
                    self.radio_busy = false;
                    if tracks.is_empty() {
                        let msg = tr(self.config.language).radio_empty;
                        self.show_toast(ctx, ToastKind::Info, msg);
                    } else if self.current_track().is_some_and(|t| t.id == seed_track_id) {
                        self.stamp_confirmed_likes(&mut tracks);
                        self.scan_tracks_scripts(&tracks);
                        let mut existing: std::collections::HashSet<u64> =
                            self.queue.iter().map(|t| t.id).collect();
                        for t in tracks {
                            if existing.insert(t.id) {
                                if let Some(ref mut orig) = self.pre_shuffle_queue {
                                    orig.push(t.id);
                                }
                                self.queue.push(t);
                            }
                        }
                        self.sync_headless();
                    }
                }
                AppEvent::RelatedTracksFailed {
                    gen,
                    seed_track_id,
                    error,
                } => {
                    if gen != self.radio_gen || !self.config.enable_radio {
                        continue;
                    }
                    self.radio_busy = false;
                    if self.current_track().is_some_and(|t| t.id == seed_track_id) {
                        self.show_toast(ctx, ToastKind::Error, error);
                    }
                }
                AppEvent::LyricsLoaded { gen, lyrics } => {
                    if gen != self.lyrics_gen || !self.config.enable_lyrics {
                        continue;
                    }
                    if self
                        .current_track()
                        .is_some_and(|t| t.id == lyrics.track_id)
                    {
                        self.lyrics_busy = false;
                        self.lyrics_error = None;
                        self.scan_lyrics_scripts(&lyrics);
                        self.lyrics = Some(lyrics);
                    }
                }
                AppEvent::LyricsFailed {
                    gen,
                    track_id,
                    error,
                } => {
                    if gen != self.lyrics_gen || !self.config.enable_lyrics {
                        continue;
                    }
                    if self.current_track().is_some_and(|t| t.id == track_id) {
                        self.lyrics_busy = false;
                        self.lyrics_error = Some(error);
                    }
                }
                AppEvent::ImportProgress {
                    import_gen,
                    current,
                    total,
                } => {
                    if import_gen != self.import_gen || !self.config.enable_playlist_import {
                        continue;
                    }
                    self.import_progress = Some((current, total));
                }
                AppEvent::ImportCompleted {
                    auth_gen,
                    import_gen,
                    playlist,
                } => {
                    if auth_gen != self.auth_session_gen
                        || import_gen != self.import_gen
                        || !self.config.enable_playlist_import
                    {
                        continue;
                    }
                    self.import_busy = false;
                    self.import_progress = None;
                    self.import_error = None;
                    self.import_open = false;
                    self.import_input.clear();
                    self.import_input.shrink_to_fit();
                    self.import_name.clear();
                    self.import_name.shrink_to_fit();
                    self.scan_playlists_scripts(std::slice::from_ref(&playlist));
                    let msg = imported_playlist_toast(
                        self.config.language,
                        &playlist.title,
                        playlist.tracks.len(),
                    );
                    if self.imported_playlists_read_only {
                        let warn = format!(
                            "{} (existing imported_playlists.json exceeds safety cap or could not be parsed; preserved on disk)",
                            tr(self.config.language).toast_import_save_failed
                        );
                        self.show_toast(ctx, ToastKind::Error, warn);
                    } else {
                        self.imported_playlists.insert(0, playlist.clone());
                        if let Err(e) =
                            save_imported_playlists(&self.cfg_path, &self.imported_playlists)
                        {
                            self.imported_playlists.remove(0);
                            let warn = format!(
                                "{} ({e})",
                                tr(self.config.language).toast_import_save_failed
                            );
                            self.show_toast(ctx, ToastKind::Error, warn);
                        } else {
                            self.playlists.insert(0, playlist);
                            self.show_toast(ctx, ToastKind::Success, msg);
                        }
                    }
                }
                AppEvent::ImportFailed {
                    auth_gen,
                    import_gen,
                    error,
                } => {
                    if auth_gen != self.auth_session_gen
                        || import_gen != self.import_gen
                        || !self.config.enable_playlist_import
                    {
                        continue;
                    }
                    self.import_busy = false;
                    self.import_progress = None;
                    self.import_error = Some(error.clone());
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::TrackCrossfaded {
                    queue_index,
                    track_id,
                    generation,
                    quality,
                } => {
                    if generation < self.active_load_gen {
                        continue;
                    }
                    let resolved_idx = if self
                        .queue
                        .get(queue_index)
                        .is_some_and(|t| t.id == track_id)
                    {
                        Some(queue_index)
                    } else {
                        self.queue.iter().position(|t| t.id == track_id)
                    };
                    if let Some(idx) = resolved_idx {
                        let track = self.queue[idx].clone();
                        let prev_active_meta = self.active_track_meta;
                        let prev_idx = self.queue_index;
                        self.queue_index = Some(idx);
                        self.manual_queue_count = crate::queue::adjust_manual_on_index_change(
                            prev_idx,
                            Some(idx),
                            self.queue.len(),
                            self.manual_queue_count,
                        );
                        self.active_track_meta =
                            Some((track.id, track.duration_ms as f64 / 1000.0));
                        self.restored_resume_secs = None;
                        self.last_progress_checkpoint = Instant::now();
                        self.last_checkpoint_pos_secs = 0.0;
                        self.active_load_gen = generation;
                        self.is_buffering = false;
                        self.consecutive_unplayable_skips = 0;
                        self.current_quality = Some(quality);
                        self.drag_seek_secs = None;
                        self.last_media_playing = Some(true);

                        if self.config.enable_playback_progress && !self.migration_failed_read_only {
                            let bytes = {
                                let mut store =
                                    self.progress.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some((old_id, old_dur)) = prev_active_meta {
                                    if old_id != track.id {
                                        store.mark_completed(old_id, old_dur);
                                    }
                                }
                                store.set_last_session(Some(track.clone()), 0.0);
                                store.serialize_bytes().ok()
                            };
                            if let Some(bytes) = bytes {
                                self.data_purged_clean = false;
                                self.progress_saver.resume_writes();
                                self.progress_saver.schedule(
                                    &self.rt,
                                    self.cfg_path.clone(),
                                    bytes,
                                    false,
                                );
                            }
                        }

                        self.media.set_metadata(
                            &track.title,
                            &track.artist,
                            track.duration_ms as f64 / 1000.0,
                            track.artwork_url.as_deref(),
                        );
                        self.media.set_playback(true, 0.0);

                        if self.config.enable_cjk_fonts {
                            let mask = detect_script_mask(&track.title)
                                | detect_script_mask(&track.artist);
                            ensure_script_fonts(
                                &self.egui_ctx,
                                &mut self.loaded_script_fonts,
                                mask,
                                self.config.language.prefers_chinese_font(),
                            );
                        }

                        self.reset_lyrics_state();
                        crate::ui::lyrics_view::clear_lyrics_cache(&self.egui_ctx);
                        self.ensure_visible_lyrics_loaded();
                        self.record_history(track.clone());
                        self.sync_presence_explicit(Some(&track), true, 0.0, quality.is_preview());
                        self.sync_headless();
                    }
                }
                AppEvent::UrlResolved { gen, result } => {
                    if gen != self.url_resolve_gen {
                        continue;
                    }
                    self.url_resolve_busy = false;
                    match result {
                        ResolvedSoundCloudUrl::Track(mut t) => {
                            self.stamp_confirmed_likes(std::slice::from_mut(&mut t));
                            let seed_id = t.id;
                            let start = self.replace_queue(vec![t], 0);
                            self.play_queue_at(start);
                            self.trigger_related_radio(seed_id);
                        }
                        ResolvedSoundCloudUrl::Playlist(mut pl) => {
                            self.stamp_confirmed_likes(&mut pl.tracks);
                            let pid = pl.id;
                            let need_fetch = playlist_needs_full_fetch(&pl);
                            if self.config.enable_discover {
                                self.active_tab = NavTab::Discover;
                                self.profile_view_open = false;
                                self.now_playing_open = false;
                                self.selected_discover_playlist = Some(pl);
                                if need_fetch {
                                    self.playlists_busy = true;
                                    self.trigger_playlist_tracks(pid, false);
                                }
                            } else if !need_fetch {
                                let start = self.replace_queue(pl.tracks, 0);
                                self.play_queue_at(start);
                            } else {
                                self.pending_play_playlist_id = Some(pid);
                                self.trigger_playlist_tracks(pid, false);
                            }
                        }
                        ResolvedSoundCloudUrl::User(u) => {
                            self.open_profile(u.id, false);
                        }
                    }
                }
                AppEvent::UrlResolveFailed { gen, error } => {
                    if gen != self.url_resolve_gen {
                        continue;
                    }
                    self.url_resolve_busy = false;
                    self.show_toast(ctx, ToastKind::Error, error);
                }
                AppEvent::SleepTimerTriggered => {
                    self.last_media_playing = Some(false);
                    let snap = self.audio.snapshot();
                    let pos = snap.position_secs;
                    self.media.set_playback(false, pos);
                    let track = self.current_track().cloned();
                    let is_preview = self.current_quality == Some(StreamQuality::Preview);
                    self.sync_presence_explicit(track.as_ref(), false, pos, is_preview);
                    self.persist_current_progress(pos, snap.duration_secs, false, false, true);
                    self.sync_headless();
                    let msg = tr(self.config.language).sleep_triggered_toast;
                    self.show_toast(ctx, ToastKind::Info, msg);
                }
                AppEvent::UpdateCheckFinished { manual, result } => {
                    self.update_check_busy = false;
                    match result {
                        Ok(Some(info)) => {
                            let tag = info.tag.clone();
                            self.available_update = Some(info);
                            self.update_status_msg = None;
                            if manual {
                                if self.config.dismissed_update_tag.as_deref() == Some(tag.as_str())
                                {
                                    self.config.dismissed_update_tag = None;
                                    self.save_config();
                                }
                                let msg = update_available_label(self.config.language, &tag);
                                self.show_toast(ctx, ToastKind::Info, msg);
                            }
                        }
                        Ok(None) => {
                            self.available_update = None;
                            if manual {
                                self.update_status_msg =
                                    Some(tr(self.config.language).update_up_to_date.to_string());
                            }
                        }
                        Err(_) => {
                            if manual {
                                self.update_status_msg =
                                    Some(tr(self.config.language).update_check_failed.to_string());
                            }
                        }
                    }
                }
                AppEvent::CastDevicesDiscovered { scan_gen, devices } => {
                    if scan_gen == self.cast_scan_gen && self.config.enable_wifi_cast {
                        self.cast_scan_busy = false;
                        if self.cast_popover_open || self.audio.is_casting() {
                            self.cast_devices = devices;
                        }
                    }
                }
                AppEvent::CastConnected(dev) => {
                    let msg = cast_connected_toast(self.config.language, &dev.name);
                    self.show_toast(ctx, ToastKind::Success, msg);
                }
                AppEvent::CastConnectFailed { device_name, error } => {
                    let msg = cast_connect_failed_toast(self.config.language, &device_name, &error);
                    self.show_toast(ctx, ToastKind::Error, msg);
                }
                AppEvent::CastDisconnected { reason } => {
                    if !self.cast_popover_open {
                        self.cast_devices.clear();
                        self.cast_devices.shrink_to_fit();
                    }
                    if let Some(r) = reason {
                        self.show_toast(ctx, ToastKind::Info, r);
                    }
                }
                AppEvent::CastFirewallHint => {
                    let msg = tr(self.config.language).cast_firewall_toast;
                    self.show_toast(ctx, ToastKind::Info, msg);
                }
                AppEvent::WrappedExported(result) => {
                    self.wrapped_export_busy = false;
                    match result {
                        Ok(saved) => {
                            let msg = wrapped_export_saved_toast(
                                self.config.language,
                                &saved.display().to_string(),
                            );
                            self.show_toast(ctx, ToastKind::Success, msg);
                        }
                        Err(err) => {
                            let msg = wrapped_export_failed_toast(self.config.language, &err);
                            self.show_toast(ctx, ToastKind::Error, msg);
                        }
                    }
                }
                AppEvent::OutputDevicesLoaded { gen, devices } => {
                    if gen == self.output_devices_gen && self.active_tab == NavTab::Settings {
                        self.output_devices = devices;
                    }
                }
                AppEvent::CacheStatsLoaded { gen, bytes, tracks } => {
                    if gen == self.cache_stats_gen {
                        self.cache_bytes = bytes;
                        self.cache_tracks = tracks;
                    }
                }
                AppEvent::LyricsCacheStatsLoaded { gen, bytes, tracks } => {
                    if gen == self.lyrics_cache_stats_gen {
                        self.lyrics_cache_bytes = bytes;
                        self.lyrics_cache_tracks = tracks;
                    }
                }
                AppEvent::AudioOutputError(error) => {
                    if self.audio.has_device_error() {
                        self.show_toast(ctx, ToastKind::Error, error);
                    }
                }
                AppEvent::AudioEnded => {
                    self.play_next(true);
                }
            }
        }

        while let Ok(action) = self.media_rx.try_recv() {
            match action {
                MediaAction::Play => {
                    if self.audio.snapshot().has_track {
                        self.audio.play();
                        self.sync_presence();
                    } else if !self.queue.is_empty() {
                        let idx = self.queue_index.unwrap_or(0);
                        self.play_queue_at_opts(idx, true);
                    }
                }
                MediaAction::Pause => {
                    self.audio.pause();
                    let snap = self.audio.snapshot();
                    if snap.has_track {
                        self.persist_current_progress(
                            snap.position_secs,
                            snap.duration_secs,
                            false,
                            false,
                            true,
                        );
                    }
                    self.sync_presence();
                }
                MediaAction::Toggle => self.toggle_play_or_start(),
                MediaAction::Next => self.play_next(false),
                MediaAction::Previous => self.play_prev(),
                MediaAction::SeekTo(secs) => {
                    let playing = self.audio.snapshot().is_playing;
                    self.seek_to(secs, playing);
                }
                MediaAction::SeekRelative(delta) => {
                    let snap = self.audio.snapshot();
                    self.seek_to((snap.position_secs + delta).max(0.0), snap.is_playing);
                }
            }
        }

        while let Ok(action) = self.tray_rx.try_recv() {
            match action {
                TrayAction::ShowRequested => {
                    self.hide_requested = false;
                    if let Some(ref tray) = self.tray {
                        tray.mark_shown();
                    }
                }
                TrayAction::PlayPause => self.toggle_play_or_start(),
                TrayAction::Next => self.play_next(false),
                TrayAction::Previous => self.play_prev(),
                TrayAction::Quit => {
                    self.explicit_quit = true;
                    self.flush_progress_sync_on_exit();
                    self.presence.shutdown();
                    self.audio.disconnect_cast(None, None);
                    self.audio.stop();
                }
            }
        }
    }

    fn complete_account_sign_in(&mut self, ctx: &egui::Context, user: User, welcome: String) {
        if self.user.as_ref().is_some_and(|prev| prev.id != user.id) {
            self.likes_tracks.clear();
            self.likes_tracks.shrink_to_fit();
            self.likes_rev = self.likes_rev.wrapping_add(1);
            self.likes_filtered_cache = None;
            self.likes_next_href = None;
            self.likes_last_append_href = None;
            self.likes_empty_append_pages = 0;
            self.likes_busy = false;
            self.clear_feed_state();
            self.playlists_busy = false;
            self.playlists = self.imported_playlists.clone();
            if self
                .selected_playlist_id
                .is_some_and(|id| !self.playlists.iter().any(|p| p.id == id))
            {
                self.selected_playlist_id = None;
            }
            if !self.migration_failed_read_only {
                clear_library_cache_at(&self.paths.library_cache_path, &self.paths.config_path);
            }
        }
        self.user = Some(user);
        self.persist_library_cache();
        self.show_toast(ctx, ToastKind::Success, welcome);
        self.trigger_likes(false);
        self.trigger_playlists();
        self.trigger_play_history_sync();
    }
}
