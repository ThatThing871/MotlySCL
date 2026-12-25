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
                let preserved = if cur == 0 {
                    crate::queue::clamp_manual_count(
                        self.queue.len(),
                        Some(0),
                        self.manual_queue_count,
                    )
                } else {
                    let tail = crate::queue::extract_manual_tracks(
                        &self.queue,
                        Some(cur),
                        self.manual_queue_count,
                    );
                    let cur_track = self.queue.remove(cur);
                    // Remove manual tracks that followed `cur` (now shifted by -1) so we keep
                    // their exact relative order right after the active track at index 0.
                    let manual_len = tail.len();
                    if manual_len > 0 && cur + manual_len <= self.queue.len() {
                        self.queue.drain(cur..cur + manual_len);
                    }
                    self.queue.insert(0, cur_track);
                    if !tail.is_empty() {
                        self.queue.splice(1..1, tail);
                    }
                    manual_len
                };
                self.queue_index = Some(0);
                self.manual_queue_count = preserved;
                let start = crate::queue::upcoming_shuffle_start(self.queue.len(), preserved);
                let tail = &mut self.queue[start..];
                for i in (1..tail.len()).rev() {
                    let j = (next_u64() as usize) % (i + 1);
                    tail.swap(i, j);
                }
                self.sync_headless();
                return;
            }
        }
        if self.manual_queue_count < self.queue.len() {
            self.manual_queue_count = 0;
        }
        for i in (1..self.queue.len()).rev() {
            let j = (next_u64() as usize) % (i + 1);
            self.queue.swap(i, j);
        }
        self.sync_headless();
    }

    pub(super) fn replace_queue(&mut self, new_list: Vec<Track>, start_idx: usize) -> usize {
        self.pre_shuffle_queue = None;
        let (merged, idx, preserved) = crate::queue::replace_queue_preserving_manual(
            &self.queue,
            self.queue_index,
            self.manual_queue_count,
            new_list,
            start_idx,
            self.config.keep_manual_queue_on_play,
        );
        self.queue = merged;
        self.queue_index = (!self.queue.is_empty()).then_some(idx);
        self.manual_queue_count = preserved;
        idx
    }

    pub(super) fn replace_queue_shuffled(&mut self, list: Vec<Track>) {
        if list.is_empty() {
            return;
        }
        let preserved = if self.config.keep_manual_queue_on_play {
            crate::queue::extract_manual_tracks(
                &self.queue,
                self.queue_index,
                self.manual_queue_count,
            )
        } else {
            Vec::new()
        };
        let pre_shuffle: Vec<u64> = list.iter().map(|t| t.id).collect();
        self.queue = list;
        self.pre_shuffle_queue = Some(pre_shuffle);
        self.queue_index = None;
        self.manual_queue_count = 0;
        self.shuffle = true;
        self.consecutive_unplayable_skips = 0;
        self.auto_skip_unplayable = true;
        self.shuffle_upcoming_queue();
        if !preserved.is_empty() {
            let preserved_len = preserved.len();
            self.queue.splice(1..1, preserved);
            self.manual_queue_count = preserved_len;
        }
        self.queue_index = Some(0);
        self.play_queue_at_opts(0, false);
    }

    pub(super) fn play_selected_list_track(
        &mut self,
        idx: usize,
        list: Vec<Track>,
        explicit_start_secs: Option<f64>,
    ) {
        self.consecutive_unplayable_skips = 0;
        self.auto_skip_unplayable = self.shuffle;
        // When picking a single song from Search results, queue only that song and
        // auto-populate SoundCloud Related Tracks ("Track Radio") instead of 25 search duplicates.
        if !self.profile_view_open
            && self.active_tab == NavTab::Search
            && !self.search_results.is_empty()
        {
            if let Some(track) = list.get(idx).cloned() {
                let seed_id = track.id;
                let start = self.replace_queue(vec![track], 0);
                self.play_queue_at_start_secs(
                    start,
                    explicit_start_secs,
                    explicit_start_secs.is_none(),
                );
                self.trigger_related_radio(seed_id);
            }
        } else {
            let start = self.replace_queue(list, idx);
            self.play_queue_at_start_secs(
                start,
                explicit_start_secs,
                explicit_start_secs.is_none(),
            );
        }
    }

    pub(super) fn play_queue_at(&mut self, index: usize) {
        self.consecutive_unplayable_skips = 0;
        self.auto_skip_unplayable = self.shuffle;
        self.play_queue_at_opts(index, true);
    }

    pub(super) fn play_queue_at_auto_skip(&mut self, index: usize) {
        self.auto_skip_unplayable = true;
        self.play_queue_at_opts(index, false);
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
        let prev_index = self.queue_index;
        self.queue_index = Some(index);
        self.manual_queue_count = crate::queue::adjust_manual_on_index_change(
            prev_index,
            Some(index),
            self.queue.len(),
            self.manual_queue_count,
        );
        self.active_track_meta = Some((track.id, track.duration_ms as f64 / 1000.0));
        self.last_progress_checkpoint = Instant::now();
        self.last_checkpoint_pos_secs = start_offset_secs;
        self.is_buffering = true;
        self.current_quality = None;
        self.drag_seek_secs = None;
        self.last_media_playing = Some(true);

        if self.config.enable_playback_progress && !self.migration_failed_read_only {
            self.data_purged_clean = false;
            self.progress_saver.resume_writes();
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

        self.reset_lyrics_state();
        crate::ui::lyrics_view::clear_lyrics_cache(&self.egui_ctx);
        self.ensure_visible_lyrics_loaded();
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
        if self.migration_failed_read_only {
            return;
        }
        self.data_purged_clean = false;
        let _ = save_recent_history(&self.cfg_path, &self.recent_history);
        if let Some(wrapped_track) = wrapped_track {
            let cfg_path = self.cfg_path.clone();
            let epoch = self.wrapped_write_epoch.clone();
            let expected_epoch = epoch.load(Ordering::Acquire);
            self.rt.spawn_blocking(move || {
                crate::wrapped::record_play_on_disk_guarded(
                    &cfg_path,
                    &wrapped_track,
                    &epoch,
                    expected_epoch,
                );
            });
        }
    }

    pub(super) fn persist_library_cache(&self) {
        if self.is_config_read_only()
            || (self.user.is_none()
                && self.config.oauth_token.is_none()
                && self.config.oauth_session_id.is_none())
        {
            return;
        }
        let sc_playlists: Vec<&Playlist> = self
            .playlists
            .iter()
            .filter(|pl| !self.imported_playlists.iter().any(|ip| ip.id == pl.id))
            .collect();
        let _ = save_library_cache_refs_at(
            &self.paths.library_cache_path,
            self.user.as_ref(),
            &self.likes_tracks,
            &sc_playlists,
        );
    }

    pub(super) fn play_next_in_queue(&mut self, ctx: &egui::Context, track: Track) {
        let title = track.title.clone();
        crate::queue::insert_play_next(
            &mut self.queue,
            self.queue_index,
            &mut self.manual_queue_count,
            track,
        );
        self.sync_headless();
        let msg = play_next_toast(self.config.language, &title);
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    pub(super) fn enqueue_track_with_toast(&mut self, ctx: &egui::Context, track: Track) {
        let title = track.title.clone();
        crate::queue::insert_add_to_queue(
            &mut self.queue,
            self.queue_index,
            &mut self.manual_queue_count,
            track,
        );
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
        let prev_index = self.queue_index;
        let removed_id = self.queue[idx].id;
        let was_manual =
            crate::queue::manual_queue_range(self.queue.len(), prev_index, self.manual_queue_count)
                .contains(&idx);
        remove_and_shrink(&mut self.queue, idx);
        if let Some(orig) = self.pre_shuffle_queue.as_mut().filter(|_| !was_manual) {
            crate::queue::remove_from_pre_shuffle_snapshot(orig, removed_id);
        }
        self.manual_queue_count = crate::queue::adjust_manual_on_remove(
            idx,
            prev_index,
            self.queue.len(),
            self.manual_queue_count,
        );
        if let Some(cur) = prev_index {
            if idx == cur {
                if self.queue.is_empty() {
                    self.audio.stop();
                    self.pre_shuffle_queue = None;
                    self.queue_index = None;
                    self.manual_queue_count = 0;
                    self.active_track_meta = None;
                    self.restored_resume_secs = None;
                    self.current_quality = None;
                    self.is_buffering = false;
                    self.now_playing_open = false;
                    self.reset_lyrics_state();
                    self.sync_presence_explicit(None, false, 0.0, false);
                } else {
                    let next = cur.min(self.queue.len() - 1);
                    self.queue_index = Some(next);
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
        self.pre_shuffle_queue = None;
        self.queue_index = None;
        self.manual_queue_count = 0;
        self.auto_skip_unplayable = false;
        self.consecutive_unplayable_skips = 0;
        self.active_track_meta = None;
        self.restored_resume_secs = None;
        self.current_quality = None;
        self.is_buffering = false;
        self.now_playing_open = false;
        self.reset_lyrics_state();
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
        let old_index = self.queue_index;
        self.queue.swap(idx, new_idx);
        if let Some(cur) = self.queue_index {
            if cur == idx {
                self.queue_index = Some(new_idx);
            } else if cur == new_idx {
                self.queue_index = Some(idx);
            }
        }
        self.manual_queue_count = crate::queue::adjust_manual_on_swap(
            idx,
            new_idx,
            old_index,
            self.queue_index,
            self.queue.len(),
            self.manual_queue_count,
        );
        self.sync_headless();
    }

    pub(super) fn snapshot_normal_window_geometry(&mut self, window: &Window) {
        if self.miniplayer_mode || window.is_minimized() == Some(true) {
            return;
        }
        let is_max = crate::platform::window_geometry::is_window_actually_maximized(window);
        self.was_maximized_before_minimize = is_max;
        if !is_max {
            let scale = window.scale_factor().max(1.0) as f32;
            let inner = window.inner_size();
            if let Some(sz) = crate::platform::window_geometry::sanitize_window_size([
                inner.width as f32 / scale,
                inner.height as f32 / scale,
            ]) {
                self.prev_window_size = sz;
            }
            if let Ok(pos) = window.outer_position() {
                self.prev_window_pos = Some([pos.x, pos.y]);
            }
        }
    }

    pub(super) fn track_window_geometry(&mut self, window: &Window) {
        if self.miniplayer_sync_grace_frames > 0 {
            self.miniplayer_sync_grace_frames -= 1;
            return;
        }
        if window.is_minimized() == Some(true) {
            return;
        }
        if self.miniplayer_mode {
            if let Ok(pos) = window.outer_position() {
                let cur = [pos.x, pos.y];
                if self.miniplayer_last_applied_pos != Some(cur) {
                    self.miniplayer_pos = Some(cur);
                    self.miniplayer_last_applied_pos = Some(cur);
                }
            }
        } else {
            self.snapshot_normal_window_geometry(window);
        }
    }

    pub(super) fn persist_window_geometry_on_exit(&mut self, window: Option<&Window>) {
        if self.data_purged_clean || self.migration_failed_read_only {
            return;
        }
        let (final_size, final_max) = if self.miniplayer_mode {
            (self.prev_window_size, self.prev_window_maximized)
        } else if let Some(window) = window {
            let is_max = crate::platform::window_geometry::should_persist_maximized(
                window,
                self.was_maximized_before_minimize,
            );
            let mut size = self.prev_window_size;
            if !is_max && window.is_minimized() != Some(true) {
                let scale = window.scale_factor().max(1.0) as f32;
                let inner = window.inner_size();
                if let Some(sz) = crate::platform::window_geometry::sanitize_window_size([
                    inner.width as f32 / scale,
                    inner.height as f32 / scale,
                ]) {
                    size = sz;
                }
            }
            (size, is_max)
        } else {
            // Window was torn down while parked in Wayland windowless tray; rely on the
            // last live geometry captured by `track_window_geometry`.
            (self.prev_window_size, self.was_maximized_before_minimize)
        };
        if self.config.window_size != Some(final_size) || self.config.window_maximized != final_max
        {
            self.config.window_size = Some(final_size);
            self.config.window_maximized = final_max;
            self.save_config();
        }
    }

    pub(super) fn toggle_miniplayer(&mut self, ctx: &egui::Context, window: &Window) {
        use crate::platform::window_geometry;

        if !self.miniplayer_mode && !self.config.enable_miniplayer {
            return;
        }
        let scale = window.scale_factor().max(1.0) as f32;
        let zoom = ctx.zoom_factor().max(0.25);
        let ppp = scale * zoom;

        self.miniplayer_mode = !self.miniplayer_mode;
        if self.miniplayer_mode {
            let is_max = window_geometry::is_window_actually_maximized(window);
            self.prev_window_maximized = is_max;
            if !is_max && window.is_minimized() != Some(true) {
                let inner = window.inner_size();
                if let Some(sz) = window_geometry::sanitize_window_size([
                    inner.width as f32 / scale,
                    inner.height as f32 / scale,
                ]) {
                    self.prev_window_size = sz;
                }
                if let Ok(pos) = window.outer_position() {
                    self.prev_window_pos = Some([pos.x, pos.y]);
                }
            } else {
                #[cfg(target_os = "windows")]
                if self.prev_window_pos.is_none() {
                    self.prev_window_pos = window_geometry::windows_normal_outer_pos_px(window);
                }
            }

            let show_mini_lyrics = self.config.enable_lyrics && self.config.miniplayer_show_lyrics;
            let (min_sz, def_sz) = self.miniplayer_layout.window_sizes_with_lyrics(show_mini_lyrics);
            let mini_px = [
                (def_sz.x * scale).round() as i32,
                (def_sz.y * scale).round() as i32,
            ];
            let target_pos_px = match (self.miniplayer_pos, window_geometry::current_work_area_px(window)) {
                (Some(saved), Some(work)) => {
                    Some(window_geometry::clamp_pos_to_work_area(saved, mini_px, work))
                }
                (Some(saved), None) => Some(saved),
                (None, Some(work)) => {
                    let margin_px =
                        (window_geometry::MINIPLAYER_WORK_AREA_MARGIN_PT * scale).round() as i32;
                    Some(window_geometry::compute_miniplayer_corner_pos(
                        work, mini_px, margin_px,
                    ))
                }
                (None, None) => None,
            };

            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            if !self.frameless {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
                min_sz.x / zoom,
                min_sz.y / zoom,
            )));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                def_sz.x / zoom,
                def_sz.y / zoom,
            )));
            if let Some([tx, ty]) = target_pos_px {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    tx as f32 / ppp,
                    ty as f32 / ppp,
                )));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
            self.miniplayer_last_applied_pos = target_pos_px;
            self.miniplayer_sync_grace_frames = 3;
            if show_mini_lyrics {
                self.ensure_visible_lyrics_loaded();
            }
        } else {
            if self.miniplayer_sync_grace_frames == 0 && window.is_minimized() != Some(true) {
                if let Ok(pos) = window.outer_position() {
                    let cur = [pos.x, pos.y];
                    if self.miniplayer_last_applied_pos != Some(cur) {
                        self.miniplayer_pos = Some(cur);
                    }
                }
            }
            let restore_max = self.prev_window_maximized;
            self.prev_window_maximized = false;
            self.was_maximized_before_minimize = restore_max;

            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::Normal,
            ));
            if !self.frameless {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
                MiniplayerLayout::FULL_MIN_SIZE[0] / zoom,
                MiniplayerLayout::FULL_MIN_SIZE[1] / zoom,
            )));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                self.prev_window_size[0] / zoom,
                self.prev_window_size[1] / zoom,
            )));
            if let Some([px, py]) = self.prev_window_pos {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    px as f32 / ppp,
                    py as f32 / ppp,
                )));
            }
            if restore_max {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
            self.miniplayer_sync_grace_frames = 3;
            if self.is_lyrics_visible() {
                self.ensure_visible_lyrics_loaded();
            } else {
                self.reset_lyrics_state();
                crate::ui::lyrics_view::clear_lyrics_cache(ctx);
            }
        }
        ctx.clear_animations();
    }

    fn apply_miniplayer_window_size(&mut self, ctx: &egui::Context, window: &Window) {
        use crate::platform::window_geometry;

        let scale = window.scale_factor().max(1.0) as f32;
        let zoom = ctx.zoom_factor().max(0.25);
        let ppp = scale * zoom;
        let show_mini_lyrics = self.config.enable_lyrics && self.config.miniplayer_show_lyrics;
        let (min_sz, def_sz) = self.miniplayer_layout.window_sizes_with_lyrics(show_mini_lyrics);
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            min_sz.x / zoom,
            min_sz.y / zoom,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            def_sz.x / zoom,
            def_sz.y / zoom,
        )));
        if let (Ok(pos), Some(work)) = (
            window.outer_position(),
            window_geometry::current_work_area_px(window),
        ) {
            let new_px = [
                (def_sz.x * scale).round() as i32,
                (def_sz.y * scale).round() as i32,
            ];
            let clamped = window_geometry::clamp_pos_to_work_area([pos.x, pos.y], new_px, work);
            if clamped != [pos.x, pos.y] {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    clamped[0] as f32 / ppp,
                    clamped[1] as f32 / ppp,
                )));
                self.miniplayer_last_applied_pos = Some(clamped);
                self.miniplayer_sync_grace_frames = 2;
            }
        }
        ctx.clear_animations();
    }

    pub(super) fn toggle_miniplayer_shade(&mut self, ctx: &egui::Context, window: &Window) {
        if !self.miniplayer_mode {
            return;
        }
        self.miniplayer_layout = self.miniplayer_layout.toggled();
        self.apply_miniplayer_window_size(ctx, window);
    }

    pub(super) fn toggle_miniplayer_lyrics(&mut self, ctx: &egui::Context, window: &Window) {
        if !self.miniplayer_mode || !self.config.enable_lyrics {
            return;
        }
        self.config.miniplayer_show_lyrics = !self.config.miniplayer_show_lyrics;
        self.save_config();
        self.apply_miniplayer_window_size(ctx, window);
        if self.config.miniplayer_show_lyrics {
            self.ensure_visible_lyrics_loaded();
        } else if !self.is_lyrics_visible() {
            self.reset_lyrics_state();
            crate::ui::lyrics_view::clear_lyrics_cache(ctx);
        }
    }

    pub(super) fn play_next(&mut self, from_ended: bool) {
        if self.queue.is_empty() {
            return;
        }
        if from_ended {
            self.auto_skip_unplayable = true;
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
        } else if self.shuffle {
            self.auto_skip_unplayable = true;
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
        self.consecutive_unplayable_skips = 0;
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

    fn spawn_like_toggle_request(&self, uid: u64, track_id: u64, req_gen: u64, liked: bool) {
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.set_track_liked(uid, track_id, liked).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::LikeToggleSucceeded { track_id, req_gen });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::LikeToggleFailed {
                        track_id,
                        req_gen,
                        error: e,
                    });
                }
            }
            wake();
        });
    }

    fn find_confirmed_track(&self, track_id: u64) -> Option<&Track> {
        for list in [
            &self.likes_tracks,
            &self.discover_tracks,
            &self.search_results,
            &self.queue,
            &self.recent_history,
            &self.profile_popular,
            &self.profile_tracks,
            &self.profile_reposts,
            &self.profile_likes,
        ] {
            if let Some(t) = list.iter().find(|t| t.id == track_id) {
                return Some(t);
            }
        }
        if let Some(item) = self.feed_items.iter().find(|it| it.track.id == track_id) {
            return Some(&item.track);
        }
        self.playlists
            .iter()
            .chain(self.imported_playlists.iter())
            .chain(self.discover_playlists.iter())
            .chain(self.selected_discover_playlist.iter())
            .chain(self.profile_playlists.iter())
            .chain(self.profile_selected_playlist.iter())
            .flat_map(|pl| pl.tracks.iter())
            .find(|t| t.id == track_id)
    }

    pub(super) fn effective_likes_len(&self) -> usize {
        if self.like_toggle_gens.is_empty() {
            return self.likes_tracks.len();
        }
        let mut len = self.likes_tracks.len();
        for (&tid, p) in &self.like_toggle_gens {
            let in_likes = self.likes_tracks.iter().any(|t| t.id == tid);
            if p.target_liked && !in_likes {
                len = len.saturating_add(1);
            } else if !p.target_liked && in_likes {
                len = len.saturating_sub(1);
            }
        }
        len
    }

    pub(super) fn toggle_like(&mut self, ctx: &egui::Context, track_id: u64, now_liked: bool) {
        let Some(uid) = self.user.as_ref().map(|u| u.id) else {
            self.enter_settings(SettingsTab::Account);
            let msg = tr(self.config.language).toast_signin_to_like;
            self.show_toast(ctx, ToastKind::Info, msg);
            return;
        };
        let track_snapshot = self.find_confirmed_track(track_id).cloned();
        if let Some(prev) = self.like_toggle_gens.get_mut(&track_id) {
            // Coalesce rapid clicks per track: update the read-time display target immediately,
            // keep the single in-flight HTTP write running, and send a follow-up only after it settles.
            prev.target_liked = now_liked;
            if prev.track_snapshot.is_none() {
                prev.track_snapshot = track_snapshot;
            }
            return;
        }

        self.next_like_toggle_gen = self.next_like_toggle_gen.wrapping_add(1);
        let req_gen = self.next_like_toggle_gen;
        self.like_toggle_gens.insert(
            track_id,
            PendingLikeToggle {
                req_gen,
                in_flight_target: now_liked,
                target_liked: now_liked,
                confirmed_liked: !now_liked,
                track_snapshot,
            },
        );
        self.spawn_like_toggle_request(uid, track_id, req_gen, now_liked);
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
                    if self.migration_failed_read_only {
                        self.remember_removed_history_id(removed.id);
                        shrink_excess_capacity(&mut self.recent_history);
                        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
                    } else if let Err(e) =
                        save_recent_history(&self.cfg_path, &self.recent_history)
                    {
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
                if !imported_changed || self.migration_failed_read_only {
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

    fn for_each_secondary_track_mut(
        &mut self,
        include_profile_likes: bool,
        mut f: impl FnMut(&mut Track),
    ) {
        for list in [
            &mut self.discover_tracks,
            &mut self.search_results,
            &mut self.queue,
            &mut self.recent_history,
            &mut self.profile_popular,
            &mut self.profile_tracks,
            &mut self.profile_reposts,
        ] {
            for t in list.iter_mut() {
                f(t);
            }
        }
        if include_profile_likes {
            for t in &mut self.profile_likes {
                f(t);
            }
        }
        for item in &mut self.feed_items {
            f(&mut item.track);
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
                f(t);
            }
        }
    }

    fn commit_confirmed_like(
        &mut self,
        track_id: u64,
        liked: bool,
        was_confirmed_liked: bool,
        fallback_snapshot: Option<Track>,
    ) {
        let is_own_profile = self
            .user
            .as_ref()
            .zip(self.active_profile.as_ref())
            .is_some_and(|(u, p)| u.id == p.id);
        let sync_own_profile_likes = is_own_profile && self.profile_likes_loaded;

        let mut any_changed = false;
        let mut candidate: Option<Track> = None;
        self.for_each_secondary_track_mut(!sync_own_profile_likes, |t| {
            if t.id == track_id {
                if apply_track_like_change(t, liked) {
                    any_changed = true;
                }
                if liked && candidate.is_none() {
                    candidate = Some(t.clone());
                }
            }
        });
        if liked && candidate.is_none() {
            candidate = fallback_snapshot;
        }
        let history_touched = self.recent_history.iter().any(|t| t.id == track_id);

        let profile_candidate = if sync_own_profile_likes {
            candidate.clone()
        } else {
            None
        };
        let likes_changed =
            commit_confirmed_likes_vec(&mut self.likes_tracks, track_id, liked, candidate, None);
        if likes_changed {
            shrink_excess_capacity(&mut self.likes_tracks);
            if self
                .likes_next_href
                .as_deref()
                .is_some_and(|h| h.starts_with("scnative_page:"))
            {
                self.likes_native_paging_shifted = true;
            }
        }

        let profile_likes_changed = if sync_own_profile_likes {
            let changed = commit_confirmed_likes_vec(
                &mut self.profile_likes,
                track_id,
                liked,
                profile_candidate,
                Some(MAX_PROFILE_LIST_TRACKS),
            );
            if changed {
                shrink_excess_capacity(&mut self.profile_likes);
                if self.profile_likes.len() >= MAX_PROFILE_LIST_TRACKS {
                    self.profile_likes_next = None;
                }
            }
            changed
        } else {
            false
        };

        if let Some(prof) = self.active_profile.as_mut().filter(|_| {
            is_own_profile
                && (any_changed
                    || likes_changed
                    || profile_likes_changed
                    || was_confirmed_liked != liked)
        }) {
            if liked {
                prof.likes_count = prof.likes_count.saturating_add(1);
            } else {
                prof.likes_count = prof.likes_count.saturating_sub(1);
            }
        }

        self.confirmed_like_rev = self.confirmed_like_rev.wrapping_add(1);
        self.likes_rev = self.likes_rev.wrapping_add(1);
        self.likes_filtered_cache = None;
        if !self.migration_failed_read_only {
            self.data_purged_clean = false;
        }
        self.persist_library_cache();
        if history_touched && !self.migration_failed_read_only {
            let _ = save_recent_history(&self.cfg_path, &self.recent_history);
        }
        if let Some(uid) = self.user.as_ref().map(|u| u.id).filter(|_| is_own_profile) {
            self.refresh_own_profile_likes_count(uid);
        }
    }

    pub(super) fn finalize_like_toggle_success(&mut self, track_id: u64, req_gen: u64) {
        let Some((committed, desired, was_confirmed, mut snapshot)) = self
            .like_toggle_gens
            .get_mut(&track_id)
            .filter(|p| p.req_gen == req_gen)
            .map(|p| {
                (
                    p.in_flight_target,
                    p.target_liked,
                    p.confirmed_liked,
                    p.track_snapshot.take(),
                )
            })
        else {
            return;
        };

        if let Some(ref mut snap) = snapshot {
            apply_track_like_change(snap, committed);
        }
        let retained_for_followup = (desired != committed).then(|| snapshot.clone()).flatten();

        self.commit_confirmed_like(track_id, committed, was_confirmed, snapshot);

        if let Some(uid) = self
            .user
            .as_ref()
            .map(|u| u.id)
            .filter(|_| desired != committed)
        {
            let next_snap = retained_for_followup
                .or_else(|| self.find_confirmed_track(track_id).cloned());
            self.next_like_toggle_gen = self.next_like_toggle_gen.wrapping_add(1);
            let next_gen = self.next_like_toggle_gen;
            if let Some(p) = self.like_toggle_gens.get_mut(&track_id) {
                p.req_gen = next_gen;
                p.confirmed_liked = committed;
                p.in_flight_target = desired;
                if p.track_snapshot.is_none() {
                    p.track_snapshot = next_snap;
                }
            }
            self.spawn_like_toggle_request(uid, track_id, next_gen, desired);
            return;
        }

        self.like_toggle_gens.remove(&track_id);
        if self.like_toggle_gens.is_empty() {
            self.like_toggle_gens.shrink_to_fit();
        }
    }

    pub(super) fn handle_like_toggle_failed(
        &mut self,
        ctx: &egui::Context,
        track_id: u64,
        req_gen: u64,
        error: String,
    ) {
        if self
            .like_toggle_gens
            .get(&track_id)
            .is_none_or(|p| p.req_gen != req_gen)
        {
            return;
        }
        self.like_toggle_gens.remove(&track_id);
        if self.like_toggle_gens.is_empty() {
            self.like_toggle_gens.shrink_to_fit();
        }
        let msg = if error == crate::api::catalog::DIRECT_TOKEN_LIKE_BLOCKED_ERR {
            tr(self.config.language)
                .toast_direct_token_like_blocked
                .to_string()
        } else {
            error
        };
        self.show_toast(ctx, ToastKind::Error, msg);
    }

    pub(super) fn stamp_confirmed_likes(&self, tracks: &mut [Track]) {
        self.stamp_confirmed_likes_iter(tracks.iter_mut());
    }

    pub(super) fn stamp_confirmed_likes_iter<'a>(
        &self,
        tracks: impl Iterator<Item = &'a mut Track>,
    ) {
        if self.likes_tracks.is_empty() {
            return;
        }
        let liked_set: Option<HashSet<u64>> = (tracks.size_hint().0 > 4
            && self.likes_tracks.len() > 8)
            .then(|| self.likes_tracks.iter().map(|t| t.id).collect());
        for t in tracks {
            if liked_set.as_ref().map_or_else(
                || self.likes_tracks.iter().any(|l| l.id == t.id),
                |s| s.contains(&t.id),
            ) {
                t.liked = true;
            }
        }
    }

    pub(super) fn stamp_confirmed_likes_across_lists(&mut self) {
        if self.likes_tracks.is_empty() {
            return;
        }
        let liked_ids: HashSet<u64> = self.likes_tracks.iter().map(|t| t.id).collect();
        self.for_each_secondary_track_mut(true, |t| {
            if liked_ids.contains(&t.id) {
                t.liked = true;
            }
        });
    }
}

pub(super) const MAX_PROFILE_LIST_TRACKS: usize = 200;

pub(super) fn apply_track_like_change(t: &mut Track, liked: bool) -> bool {
    if t.liked == liked {
        return false;
    }
    if liked {
        t.likes_count = t.likes_count.saturating_add(1);
    } else {
        t.likes_count = t.likes_count.saturating_sub(1);
    }
    t.liked = liked;
    true
}

pub(super) fn commit_confirmed_likes_vec(
    likes: &mut Vec<Track>,
    track_id: u64,
    liked: bool,
    candidate: Option<Track>,
    max_items: Option<usize>,
) -> bool {
    if liked {
        if let Some(existing) = likes.iter_mut().find(|t| t.id == track_id) {
            return apply_track_like_change(existing, true);
        }
        if let Some(mut track) = candidate {
            apply_track_like_change(&mut track, true);
            likes.insert(0, track);
            if let Some(cap) = max_items {
                likes.truncate(cap);
            }
            return true;
        }
        return false;
    }
    if let Some(idx) = likes.iter().position(|t| t.id == track_id) {
        likes.remove(idx);
        return true;
    }
    false
}

pub(super) fn merge_confirmed_likes_page(
    current: &mut Vec<Track>,
    incoming: Vec<Track>,
    append: bool,
    max_items: Option<usize>,
) {
    if !append {
        current.clear();
    }
    let mut seen: HashSet<u64> = current.iter().map(|t| t.id).collect();
    for t in incoming {
        if max_items.is_some_and(|cap| current.len() >= cap) {
            break;
        }
        if seen.insert(t.id) {
            current.push(t);
        }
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

    #[test]
    fn apply_track_like_change_updates_counter_idempotently() {
        let mut t = Track {
            id: 7,
            likes_count: 142,
            liked: false,
            ..Track::default()
        };
        assert!(apply_track_like_change(&mut t, true));
        assert!(t.liked);
        assert_eq!(t.likes_count, 143);

        // Repeated identical state must not double-increment.
        assert!(!apply_track_like_change(&mut t, true));
        assert_eq!(t.likes_count, 143);

        // Unlike decrements symmetrically.
        assert!(apply_track_like_change(&mut t, false));
        assert!(!t.liked);
        assert_eq!(t.likes_count, 142);

        // Zero likes saturates cleanly without underflow.
        let mut zero = Track {
            id: 8,
            likes_count: 0,
            liked: true,
            ..Track::default()
        };
        assert!(apply_track_like_change(&mut zero, false));
        assert!(!zero.liked);
        assert_eq!(zero.likes_count, 0);
    }

    #[test]
    fn commit_confirmed_likes_vec_inserts_removes_and_enforces_cap() {
        let mk = |id: u64, count: u64, liked: bool| Track {
            id,
            likes_count: count,
            liked,
            ..Track::default()
        };
        let mut likes = vec![mk(1, 10, true), mk(2, 20, true)];

        // Confirmed like prepends at 0 and increments track count once.
        assert!(commit_confirmed_likes_vec(
            &mut likes,
            3,
            true,
            Some(mk(3, 30, false)),
            None
        ));
        assert_eq!(likes.iter().map(|t| t.id).collect::<Vec<_>>(), vec![3, 1, 2]);
        assert!(likes[0].liked);
        assert_eq!(likes[0].likes_count, 31);

        // Confirmed unlike removes the track cleanly.
        assert!(commit_confirmed_likes_vec(&mut likes, 1, false, None, None));
        assert_eq!(likes.iter().map(|t| t.id).collect::<Vec<_>>(), vec![3, 2]);
        assert!(!commit_confirmed_likes_vec(&mut likes, 999, false, None, None));

        // Own-profile Likes enforces the 200-track cap by trimming the tail on row 201.
        let mut profile_likes: Vec<Track> = (1..=200)
            .map(|id| mk(id, id, true))
            .collect();
        assert!(commit_confirmed_likes_vec(
            &mut profile_likes,
            999,
            true,
            Some(mk(999, 5, false)),
            Some(MAX_PROFILE_LIST_TRACKS),
        ));
        assert_eq!(profile_likes.len(), MAX_PROFILE_LIST_TRACKS);
        assert_eq!(profile_likes[0].id, 999);
        assert_eq!(profile_likes.last().map(|t| t.id), Some(199));
    }

    #[test]
    fn merge_confirmed_likes_page_replaces_dedups_and_caps() {
        let mk = |id: u64| Track {
            id,
            likes_count: id,
            liked: true,
            ..Track::default()
        };
        let mut list = vec![mk(9)];
        merge_confirmed_likes_page(&mut list, vec![mk(1), mk(2), mk(1)], false, None);
        assert_eq!(list.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 2]);

        merge_confirmed_likes_page(&mut list, vec![mk(2), mk(3), mk(4)], true, Some(3));
        assert_eq!(list.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 2, 3]);
    }
}
