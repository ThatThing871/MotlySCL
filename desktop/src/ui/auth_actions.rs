// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Authentication, browser OAuth, and logout actions for [`MotlyApp`].

use super::*;

impl MotlyApp {
    pub(super) fn trigger_verify_auth(&mut self) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_error = None;
        let auth_gen = self.auth_session_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.verify_token_and_fetch_me().await {
                Ok(user) => {
                    let cid = client.current_client_id().await;
                    let _ = tx.send(AppEvent::AuthVerified {
                        auth_gen,
                        user,
                        client_id: cid,
                    });
                }
                Err(error) => {
                    let _ = tx.send(AppEvent::AuthFailed { auth_gen, error });
                }
            }
            wake();
        });
    }

    pub(super) fn start_browser_oauth(&mut self, ctx: &egui::Context) {
        self.oauth_cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        self.oauth_cancel = cancel.clone();
        self.oauth_flow_gen += 1;
        let flow_gen = self.oauth_flow_gen;
        let auth_gen = self.auth_session_gen;

        self.auth_busy = true;
        self.auth_error = None;
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;

        let http = self.client.http_client();
        let custom_host = self.config.custom_oauth_api_host.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            run_browser_oauth_flow(http, custom_host, cancel, flow_gen, auth_gen, tx, wake).await;
        });
        let s = tr(self.config.language);
        let msg = if self.config.custom_oauth_api_host.is_some() {
            s.toast_opening_custom_browser
        } else {
            s.toast_opening_browser
        };
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    pub(super) fn cancel_browser_oauth(&mut self, ctx: &egui::Context) {
        self.oauth_cancel.store(true, Ordering::Release);
        self.oauth_flow_gen += 1;
        self.auth_busy = false;
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;
        let msg = tr(self.config.language).toast_oauth_cancelled;
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    pub(super) fn sign_in_with_token(&mut self, raw: &str) {
        let s = tr(self.config.language);
        let Some(token) = extract_smart_token(raw).or_else(|| normalize_oauth_token(raw)) else {
            self.auth_error = Some(s.err_invalid_token.to_string());
            return;
        };
        self.oauth_cancel.store(true, Ordering::Release);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;
        self.config.oauth_token = Some(token.clone());
        self.config.oauth_session_id = None;
        self.config.oauth_api_host = None;
        self.has_session_auth = false;
        // Do NOT persist yet: an unverified token on disk would dead-loop
        // auto-login on next start. AuthVerified persists, AuthFailed
        // reverts.
        self.token_pending_persist = true;
        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_oauth_session_id(None).await;
            client.set_oauth_api_host(None).await;
            client.set_oauth_token(Some(token)).await;
        });
        self.token_input.clear();
        self.trigger_verify_auth();
    }

    /// Clears dead/revoked saved credentials and cached account library after a
    /// definitive HTTP 401 Unauthorized response so startup does not dead-loop
    /// 401 errors forever while pretending the user is still signed in.
    pub(super) fn clear_expired_auth_session(&mut self) {
        self.oauth_cancel.store(true, Ordering::Release);
        self.oauth_flow_gen = self.oauth_flow_gen.wrapping_add(1);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;
        self.auth_busy = false;
        self.user = None;
        self.show_token_plain = false;
        self.config.oauth_token = None;
        self.config.oauth_session_id = None;
        self.config.oauth_api_host = None;
        self.has_session_auth = false;
        self.token_pending_persist = false;
        crate::platform::secrets::delete_secret("oauth_token");
        crate::platform::secrets::delete_secret("oauth_session_id");
        clear_library_cache(&self.cfg_path);
        self.save_config();
        let _ = std::fs::remove_file(self.cfg_path.with_extension("json.bak"));
        self.likes_tracks.clear();
        self.likes_tracks.shrink_to_fit();
        self.likes_rev = self.likes_rev.wrapping_add(1);
        self.likes_filtered_cache = None;
        self.likes_next_href = None;
        self.likes_busy = false;
        self.waveform.clear();
        self.clear_feed_state();
        self.playlists_busy = false;
        self.playlists = self.imported_playlists.clone();
        if self
            .selected_playlist_id
            .is_some_and(|id| !self.playlists.iter().any(|p| p.id == id))
        {
            self.selected_playlist_id = None;
        }
        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_oauth_token(None).await;
            client.set_oauth_session_id(None).await;
            client.set_oauth_api_host(None).await;
        });
    }

    pub(super) fn logout(&mut self, ctx: &egui::Context) {
        self.oauth_cancel.store(true, Ordering::Release);
        self.oauth_flow_gen = self.oauth_flow_gen.wrapping_add(1);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;
        self.auth_busy = false;
        self.user = None;
        self.show_token_plain = false;
        let prev_sid = self.config.oauth_session_id.take();
        let prev_host = self.config.oauth_api_host.take();
        self.config.oauth_token = None;
        self.has_session_auth = false;
        self.token_pending_persist = false;
        crate::platform::secrets::delete_secret("oauth_token");
        crate::platform::secrets::delete_secret("oauth_session_id");
        clear_library_cache(&self.cfg_path);
        self.save_config();
        let _ = std::fs::remove_file(self.cfg_path.with_extension("json.bak"));
        self.token_input.clear();
        self.token_input.shrink_to_fit();
        self.likes_tracks.clear();
        self.likes_tracks.shrink_to_fit();
        self.likes_filter.clear();
        self.likes_filter.shrink_to_fit();
        self.likes_rev = self.likes_rev.wrapping_add(1);
        self.likes_filtered_cache = None;
        self.likes_next_href = None;
        self.likes_busy = false;
        self.waveform.clear();
        self.clear_feed_state();
        self.playlists_busy = false;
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
        self.profile_view_open = false;
        self.clear_profile_state();
        self.playlists = self.imported_playlists.clone();
        if self
            .selected_playlist_id
            .is_some_and(|id| !self.playlists.iter().any(|p| p.id == id))
        {
            self.selected_playlist_id = None;
        }
        self.pending_play_playlist_id = None;
        self.auth_error = None;
        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_oauth_token(None).await;
            client.set_oauth_session_id(None).await;
            client.set_oauth_api_host(None).await;
        });
        if let Some(sid) = prev_sid {
            let http = self.client.http_client();
            self.rt.spawn(async move {
                SoundCloudClient::logout_remote_session(http, sid, prev_host).await;
            });
        }
        let msg = tr(self.config.language).toast_signed_out;
        self.show_toast(ctx, ToastKind::Info, msg);
    }
}
