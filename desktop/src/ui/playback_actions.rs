// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Queue management, playback navigation, miniplayer toggle, and like-state actions for [`MotlyApp`].

use super::*;

impl MotlyApp {
    pub(super) fn shuffle_upcoming_queue(&mut self) {
        if self.queue.len() <= 1 {
            return;
        }
        let mut seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        if seed == 0 {
            seed = 0xDEAD_BEEF_CAFE_BABE;
        }
        let mut next_u64 = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        if let Some(cur) = self.queue_index {
            if cur < self.queue.len() {
                self.queue.swap(0, cur);
                self.queue_index = Some(0);
                let tail = &mut self.queue[1..];
                for i in (1..tail.len()).rev() {
                    let j = (next_u64() as usize) % (i + 1);
                    tail.swap(i, j);
                }
                self.sync_headless();
                return;
            }
        }
        for i in (1..self.queue.len()).rev() {
            let j = (next_u64() as usize) % (i + 1);
            self.queue.swap(i, j);
        }
        self.sync_headless();
    }

    pub(super) fn play_selected_list_track(
        &mut self,
        idx: usize,
        list: Vec<Track>,
        explicit_start_secs: Option<f64>,
    ) {
        // When picking a single song from Search results, queue only that song and
        // auto-populate SoundCloud Related Tracks ("Track Radio") instead of 25 search duplicates.
        if !self.profile_view_open
            && self.active_tab == NavTab::Search
            && !self.search_results.is_empty()
        {
            if let Some(track) = list.get(idx).cloned() {
                let seed_id = track.id;
                self.queue = vec![track];
                self.play_queue_at_start_secs(0, explicit_start_secs, explicit_start_secs.is_none());
                self.trigger_related_radio(seed_id);
            }
        } else {
            self.queue = list;
            self.play_queue_at_start_secs(idx, explicit_start_secs, explicit_start_secs.is_none());
        }
    }

    pub(super) fn play_queue_at(&mut self, index: usize) {
        self.play_queue_at_opts(index, true);
    }

    pub(super) fn play_queue_at_opts(&mut self, index: usize, allow_resume: bool) {
        self.play_queue_at_start_secs(index, None, allow_resume);
    }

    pub(super) fn play_queue_at_start_secs(
        &mut self,
        index: usize,
        explicit_start_secs: Option<f64>,
        allow_resume: bool,
    ) {
        let Some(track) = self.queue.get(index).cloned() else {
            return;
        };
        let prev_snap = self.audio.snapshot();
        let prev_active_meta = self.active_track_meta;
        if prev_snap.has_track {
            if let Some((old_id, old_dur)) = prev_active_meta {
                if old_id != track.id {
                    self.persist_track_progress(
                        None,
                        prev_snap.position_secs,
                        prev_snap.duration_secs.max(old_dur),
                        false,
                        false,
                        false,
                    );
                }
            }
        }

        let start_offset_secs = if let Some(explicit) = explicit_start_secs {
            explicit.max(0.0)
        } else if allow_resume
            && self.config.enable_playback_progress
            && !(prev_snap.has_track && prev_active_meta.is_some_and(|(id, _)| id == track.id))
        {
            let store = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            store.resume_secs(track.id)
        } else {
            0.0
        };

        let track_for_history = track.clone();
        self.pending_play_playlist_id = None;
        self.restored_resume_secs = None;
        self.queue_index = Some(index);
        self.active_track_meta = Some((track.id, track.duration_ms as f64 / 1000.0));
        self.last_progress_checkpoint = Instant::now();
        self.last_checkpoint_pos_secs = start_offset_secs;
        self.is_buffering = true;
        self.current_quality = None;
        self.drag_seek_secs = None;
        self.last_media_playing = Some(true);

        if self.config.enable_playback_progress {
            let bytes = {
                let mut store = self.progress.lock().unwrap_or_else(|e| e.into_inner());
                store.set_last_session(Some(track.clone()), start_offset_secs);
                store.serialize_bytes().ok()
            };
            if let Some(bytes) = bytes {
                self.progress_saver
                    .schedule(&self.rt, self.cfg_path.clone(), bytes, false);
            }
        }

        self.media.set_metadata(
            &track.title,
            &track.artist,
            track.duration_ms as f64 / 1000.0,
            track.artwork_url.as_deref(),
        );
        self.media.set_playback(true, start_offset_secs);

        self.active_load_gen = self.audio.play_track(
            self.client.clone(),
            PlayTrackRequest {
                track_id: track.id,
                duration_hint_ms: track.duration_ms,
                prefer_hq: self.config.prefer_hq,
                cache_limit_mb: self.config.audio_cache_limit_mb,
                title: track.title.clone(),
                artist: track.artist.clone(),
                artwork_url: track.artwork_url.clone(),
                start_offset_secs,
            },
        );
        if self.config.enable_cjk_fonts {
            let mask = detect_script_mask(&track.title) | detect_script_mask(&track.artist);
            ensure_script_fonts(
                &self.egui_ctx,
                &mut self.loaded_script_fonts,
                mask,
                self.config.language.prefers_chinese_font(),
            );
        }

        self.lyrics = None;
        self.lyrics_error = None;
        self.lyrics_busy = false;
        self.lyrics_gen = self.lyrics_gen.wrapping_add(1);
        if self.config.enable_lyrics && self.show_lyrics {
            self.trigger_lyrics();
        }
        self.record_history(track_for_history);
        self.sync_headless();
    }

    pub(super) fn record_history(&mut self, track: Track) {
        if !self.removed_history_ids.is_empty() {
            self.removed_history_ids.retain(|&id| id != track.id);
            shrink_excess_capacity(&mut self.removed_history_ids);
        }
        let should_log_wrapped = !self.config.is_ultra_lite();
        let wrapped_track = should_log_wrapped.then(|| track.clone());
        record_recent_track(&mut self.recent_history, track);
        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
        let _ = save_recent_history(&self.cfg_path, &self.recent_history);
        if let Some(wrapped_track) = wrapped_track {
            let cfg_path = self.cfg_path.clone();
            self.rt.spawn_blocking(move || {
                crate::wrapped::record_play_on_disk(&cfg_path, &wrapped_track);
            });
        }
    }

    pub(super) fn persist_library_cache(&self) {
        if self.user.is_none()
            && self.config.oauth_token.is_none()
            && self.config.oauth_session_id.is_none()
        {
            return;
        }
        let sc_playlists: Vec<&Playlist> = self
            .playlists
            .iter()
            .filter(|pl| !self.imported_playlists.iter().any(|ip| ip.id == pl.id))
            .collect();
        let _ = save_library_cache_refs(
            &self.cfg_path,
            self.user.as_ref(),
            &self.likes_tracks,
            &sc_playlists,
        );
    }

    pub(super) fn play_next_in_queue(&mut self, ctx: &egui::Context, track: Track) {
        let title = track.title.clone();
        if let Some(cur) = self.queue_index {
            let insert_at = (cur + 1).min(self.queue.len());
            self.queue.insert(insert_at, track);
        } else {
            self.queue.push(track);
        }
        self.sync_headless();
        let msg = play_next_toast(self.config.language, &title);
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    pub(super) fn enqueue_track_with_toast(&mut self, ctx: &egui::Context, track: Track) {
        let title = track.title.clone();
        self.queue.push(track);
        self.sync_headless();
        let msg = added_to_queue_toast(self.config.language, &title);
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    pub(super) fn copy_track_url(&mut self, ctx: &egui::Context, url: String) {
        ctx.copy_text(url);
        let msg = tr(self.config.language).toast_track_link_copied;
        self.show_toast(ctx, ToastKind::Success, msg);
    }

    pub(super) fn remove_queue_at(&mut self, idx: usize) {
        if idx >= self.queue.len() {
            return;
        }
        let removing_current = self.queue_index == Some(idx);
        if removing_current {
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
        }
        remove_and_shrink(&mut self.queue, idx);
        if let Some(cur) = self.queue_index {
            if idx == cur {
                if self.queue.is_empty() {
                    self.audio.stop();
                    self.queue_index = None;
                    self.active_track_meta = None;
                    self.restored_resume_secs = None;
                    self.current_quality = None;
                    self.is_buffering = false;
                    self.now_playing_open = false;
                    self.lyrics = None;
                    self.lyrics_busy = false;
                    self.lyrics_error = None;
                    self.lyrics_gen = self.lyrics_gen.wrapping_add(1);
                    self.sync_presence_explicit(None, false, 0.0, false);
                } else {
                    let next = cur.min(self.queue.len() - 1);
                    self.play_queue_at_opts(next, false);
                }
            } else if idx < cur {
                self.queue_index = Some(cur - 1);
            }
        }
        self.sync_headless();
    }

    pub(super) fn clear_queue_and_stop(&mut self) {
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
        self.audio.stop();
        self.queue.clear();
        self.queue.shrink_to_fit();
        self.queue_index = None;
        self.active_track_meta = None;
        self.restored_resume_secs = None;
        self.current_quality = None;
        self.is_buffering = false;
        self.now_playing_open = false;
        self.lyrics = None;
        self.lyrics_busy = false;
        self.lyrics_error = None;
        self.lyrics_gen = self.lyrics_gen.wrapping_add(1);
        self.sync_presence_explicit(None, false, 0.0, false);
        self.sync_headless();
    }

    pub(super) fn move_queue_item(&mut self, idx: usize, delta: isize) {
        if self.queue.len() < 2 || idx >= self.queue.len() {
            return;
        }
        let target = if delta < 0 {
            idx.checked_sub(delta.unsigned_abs())
        } else {
            idx.checked_add(delta as usize)
        };
        let Some(new_idx) = target.filter(|&j| j < self.queue.len()) else {
            return;
        };
        if new_idx == idx {
            return;
        }
        self.queue.swap(idx, new_idx);
        if let Some(cur) = self.queue_index {
            if cur == idx {
                self.queue_index = Some(new_idx);
            } else if cur == new_idx {
                self.queue_index = Some(idx);
            }
        }
        self.sync_headless();
    }

    pub(super) fn toggle_miniplayer(&mut self, ctx: &egui::Context) {
        if !self.miniplayer_mode && !self.config.enable_miniplayer {
            return;
        }
        self.miniplayer_mode = !self.miniplayer_mode;
        if self.miniplayer_mode {
            self.prev_window_maximized = crate::ui::titlebar::is_window_maximized();
            let cur = ctx.content_rect().size();
            if cur.x >= 600.0 && cur.y >= 400.0 {
                self.prev_window_size = [cur.x, cur.y];
            }
            let (min_sz, def_sz) = self.miniplayer_layout.window_sizes();
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            if !self.frameless {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_sz));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(def_sz));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::Normal,
            ));
            if !self.frameless {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
                MiniplayerLayout::FULL_MIN_SIZE[0],
                MiniplayerLayout::FULL_MIN_SIZE[1],
            )));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                self.prev_window_size[0],
                self.prev_window_size[1],
            )));
            if self.prev_window_maximized {
                self.prev_window_maximized = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
        }
        ctx.clear_animations();
    }

    pub(super) fn toggle_miniplayer_shade(&mut self, ctx: &egui::Context) {
        if !self.miniplayer_mode {
            return;
        }
        self.miniplayer_layout = self.miniplayer_layout.toggled();
        let (min_sz, def_sz) = self.miniplayer_layout.window_sizes();
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_sz));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(def_sz));
        ctx.clear_animations();
    }

    pub(super) fn play_next(&mut self, from_ended: bool) {
        if self.queue.is_empty() {
            return;
        }
        if from_ended {
            let snap = self.audio.snapshot();
            self.persist_current_progress(
                snap.duration_secs,
                snap.duration_secs,
                true,
                false,
                true,
            );
            if self.repeat == RepeatMode::One {
                if let Some(cur) = self.queue_index {
                    self.play_queue_at_opts(cur, false);
                    return;
                }
            }
        }
        let next_idx = match self.queue_index {
            Some(i) if i + 1 < self.queue.len() => Some(i + 1),
            _ if !from_ended || self.repeat == RepeatMode::All => Some(0),
            _ => None,
        };
        if let Some(idx) = next_idx {
            self.play_queue_at_opts(idx, false);
        } else if from_ended && !self.audio.snapshot().is_playing {
            self.sync_presence_explicit(None, false, 0.0, false);
        }
    }

    pub(super) fn play_prev(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let snap = self.audio.snapshot();
        if snap.position_secs > 3.0 {
            self.seek_to(0.0, snap.is_playing);
            return;
        }
        let prev_idx = match self.queue_index {
            Some(i) if i > 0 => i - 1,
            _ => self.queue.len() - 1,
        };
        self.play_queue_at_opts(prev_idx, false);
    }

    pub(super) fn toggle_play_or_start(&mut self) {
        let snap = self.audio.snapshot();
        if snap.has_track {
            let now_playing = self.audio.toggle_pause();
            self.media.set_playback(now_playing, snap.position_secs);
            self.last_media_playing = Some(now_playing);
            let track = self.current_track().cloned();
            let is_preview = self.current_quality == Some(StreamQuality::Preview);
            self.sync_presence_explicit(
                track.as_ref(),
                now_playing,
                snap.position_secs,
                is_preview,
            );
            if !now_playing {
                self.persist_current_progress(
                    snap.position_secs,
                    snap.duration_secs,
                    false,
                    false,
                    true,
                );
            }
        } else if !self.queue.is_empty() {
            let idx = self.queue_index.unwrap_or(0);
            self.play_queue_at_opts(idx, true);
        }
    }

    pub(super) fn toggle_like(&mut self, ctx: &egui::Context, track_id: u64, now_liked: bool) {
        let Some(uid) = self.user.as_ref().map(|u| u.id) else {
            self.enter_settings(SettingsTab::Account);
            let msg = tr(self.config.language).toast_signin_to_like;
            self.show_toast(ctx, ToastKind::Info, msg);
            return;
        };
        self.apply_like_state(track_id, now_liked);
        self.next_like_toggle_gen = self.next_like_toggle_gen.wrapping_add(1);
        let req_gen = self.next_like_toggle_gen;
        self.like_toggle_gens.insert(track_id, req_gen);

        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.set_track_liked(uid, track_id, now_liked).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::LikeToggleSucceeded { track_id, req_gen });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::LikeToggleFailed {
                        track_id,
                        req_gen,
                        revert_to: !now_liked,
                        error: e,
                    });
                }
            }
            wake();
        });
    }

    pub(super) fn remember_removed_history_id(&mut self, track_id: u64) {
        if track_id == 0 || self.removed_history_ids.contains(&track_id) {
            return;
        }
        if self.removed_history_ids.len() >= 50 {
            self.removed_history_ids.remove(0);
        }
        self.removed_history_ids.push(track_id);
    }

    fn record_hydrating_playlist_removal(&mut self, playlist_id: u64, track_id: u64) {
        if !(self.playlists_busy || self.profile_busy) {
            return;
        }
        match self.pending_playlist_removed.as_mut() {
            Some((pid, ids)) if *pid == playlist_id => {
                if !ids.contains(&track_id) && ids.len() < 64 {
                    ids.push(track_id);
                }
            }
            _ => {
                self.pending_playlist_removed = Some((playlist_id, vec![track_id]));
            }
        }
    }

    pub(super) fn remove_track_from_list(
        &mut self,
        ctx: &egui::Context,
        target: widgets::RemoveTrackTarget,
    ) {
        use widgets::RemoveTrackTarget;
        match target {
            RemoveTrackTarget::Search(idx) => {
                remove_and_shrink(&mut self.search_results, idx);
            }
            RemoveTrackTarget::RecentHistory(idx) => {
                if idx < self.recent_history.len() {
                    let removed = self.recent_history.remove(idx);
                    if let Err(e) = save_recent_history(&self.cfg_path, &self.recent_history) {
                        self.recent_history.insert(idx, removed);
                        self.show_toast(ctx, ToastKind::Error, e);
                    } else {
                        self.remember_removed_history_id(removed.id);
                        shrink_excess_capacity(&mut self.recent_history);
                        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
                    }
                }
            }
            RemoveTrackTarget::Likes(idx) => {
                if remove_and_shrink(&mut self.likes_tracks, idx) {
                    self.likes_rev = self.likes_rev.wrapping_add(1);
                    self.likes_filtered_cache = None;
                }
            }
            RemoveTrackTarget::DiscoverCharts(idx) => {
                if remove_and_shrink(&mut self.discover_tracks, idx) {
                    self.discover_rev = self.discover_rev.wrapping_add(1);
                }
            }
            RemoveTrackTarget::DiscoverPlaylist(idx) => {
                let removed = self
                    .selected_discover_playlist
                    .as_mut()
                    .and_then(|pl| remove_track_from_playlist(pl, idx).map(|tid| (pl.id, tid)));
                if let Some((pid, tid)) = removed {
                    self.record_hydrating_playlist_removal(pid, tid);
                }
            }
            RemoveTrackTarget::Playlist { playlist_id, index } => {
                let removed_tid = self
                    .playlists
                    .iter_mut()
                    .find(|p| p.id == playlist_id)
                    .and_then(|pl| remove_track_from_playlist(pl, index));
                let imported_changed = self
                    .imported_playlists
                    .iter_mut()
                    .find(|p| p.id == playlist_id)
                    .and_then(|ip| remove_track_from_playlist(ip, index))
                    .is_some();
                if let Some(tid) = removed_tid.filter(|_| !imported_changed) {
                    self.record_hydrating_playlist_removal(playlist_id, tid);
                }
                if !imported_changed {
                    return;
                }
                if let Err(e) = save_imported_playlists(&self.cfg_path, &self.imported_playlists) {
                    let warn = format!(
                        "{} ({e})",
                        tr(self.config.language).toast_import_save_failed
                    );
                    self.show_toast(ctx, ToastKind::Error, warn);
                }
            }
            RemoveTrackTarget::FollowingFeed(idx) => {
                remove_and_shrink(&mut self.feed_items, idx);
            }
            RemoveTrackTarget::ProfilePopular(idx) => {
                if remove_and_shrink(&mut self.profile_popular, idx)
                    && self.profile_popular.is_empty()
                {
                    self.profile_popular_cleared = true;
                }
            }
            RemoveTrackTarget::ProfileTracks(idx) => {
                remove_and_shrink(&mut self.profile_tracks, idx);
            }
            RemoveTrackTarget::ProfileReposts(idx) => {
                remove_and_shrink(&mut self.profile_reposts, idx);
            }
            RemoveTrackTarget::ProfileLikes(idx) => {
                remove_and_shrink(&mut self.profile_likes, idx);
            }
            RemoveTrackTarget::ProfilePlaylist(idx) => {
                let removed = self
                    .profile_selected_playlist
                    .as_mut()
                    .and_then(|pl| remove_track_from_playlist(pl, idx).map(|tid| (pl.id, tid)));
                if let Some((pid, tid)) = removed {
                    self.record_hydrating_playlist_removal(pid, tid);
                }
            }
        }
    }

    pub(super) fn apply_like_state(&mut self, track_id: u64, liked: bool) {
        for list in [
            &mut self.discover_tracks,
            &mut self.search_results,
            &mut self.likes_tracks,
            &mut self.queue,
            &mut self.recent_history,
            &mut self.profile_popular,
            &mut self.profile_tracks,
            &mut self.profile_reposts,
            &mut self.profile_likes,
        ] {
            for t in list.iter_mut() {
                if t.id == track_id {
                    t.liked = liked;
                }
            }
        }
        for item in &mut self.feed_items {
            if item.track.id == track_id {
                item.track.liked = liked;
            }
        }
        for pl in self
            .playlists
            .iter_mut()
            .chain(self.imported_playlists.iter_mut())
            .chain(self.discover_playlists.iter_mut())
            .chain(self.selected_discover_playlist.iter_mut())
            .chain(self.profile_playlists.iter_mut())
            .chain(self.profile_selected_playlist.iter_mut())
        {
            for t in &mut pl.tracks {
                if t.id == track_id {
                    t.liked = liked;
                }
            }
        }
        self.likes_rev = self.likes_rev.wrapping_add(1);
        self.likes_filtered_cache = None;
        self.persist_library_cache();
    }
}

fn shrink_excess_capacity<T>(list: &mut Vec<T>) {
    if list.is_empty() || (list.capacity() > 64 && list.capacity() > list.len().saturating_mul(2)) {
        list.shrink_to_fit();
    }
}

fn remove_and_shrink<T>(list: &mut Vec<T>, idx: usize) -> bool {
    if idx >= list.len() {
        return false;
    }
    list.remove(idx);
    shrink_excess_capacity(list);
    true
}

fn remove_track_from_playlist(pl: &mut Playlist, idx: usize) -> Option<u64> {
    if idx >= pl.tracks.len() {
        return None;
    }
    let removed_id = pl.tracks.remove(idx).id;
    shrink_excess_capacity(&mut pl.tracks);
    pl.track_count = pl.track_count.saturating_sub(1).max(pl.tracks.len());
    Some(removed_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_and_shrink_handles_bounds_and_reclaims_excess_capacity() {
        let mut items: Vec<u32> = (0..100).collect();
        assert!(!remove_and_shrink(&mut items, 100));
        assert_eq!(items.len(), 100);

        assert!(remove_and_shrink(&mut items, 0));
        assert_eq!(items.len(), 99);
        assert_eq!(items[0], 1);

        // Removing past half capacity shrinks backing allocation to keep RAM lean.
        while items.len() > 30 {
            assert!(remove_and_shrink(&mut items, 0));
        }
        assert!(items.capacity() < 100);

        while !items.is_empty() {
            assert!(remove_and_shrink(&mut items, 0));
        }
        assert_eq!(items.capacity(), 0);
    }

    #[test]
    fn remove_track_from_playlist_syncs_track_count() {
        let mut pl = Playlist {
            id: 42,
            title: "Imported".into(),
            creator: "User".into(),
            creator_id: None,
            artwork_url: None,
            track_count: 2,
            is_album: false,
            tracks: vec![
                Track {
                    id: 1,
                    title: "A".into(),
                    ..Track::default()
                },
                Track {
                    id: 2,
                    title: "B".into(),
                    ..Track::default()
                },
            ],
        };

        assert_eq!(remove_track_from_playlist(&mut pl, 0), Some(1));
        assert_eq!(pl.track_count, 1);
        assert_eq!(pl.tracks.len(), 1);
        assert_eq!(pl.tracks[0].id, 2);
        assert_eq!(remove_track_from_playlist(&mut pl, 5), None);

        // Partial preview playlist preserves hydration completeness (track_count > tracks.len()).
        pl.track_count = 50;
        assert_eq!(remove_track_from_playlist(&mut pl, 0), Some(2));
        assert_eq!(pl.track_count, 49);
        assert!(pl.tracks.is_empty());
    }
}
