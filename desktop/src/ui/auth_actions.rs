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
        self.oauth_flow_gen = self.oauth_flow_gen.wrapping_add(1);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
        let flow_gen = self.oauth_flow_gen;
        let auth_gen = self.auth_session_gen;

        // If an unverified manual token sign-in was still in flight, discard its transient
        // in-memory token so its late failure cannot collide with the new OAuth flow.
        if self.token_pending_persist {
            self.token_pending_persist = false;
            self.config.oauth_token = None;
            let client = self.client.clone();
            self.rt.block_on(async {
                client.set_oauth_token(None).await;
            });
        }

        self.auth_busy = true;
        self.auth_error = None;
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;

        let http = self.client.no_redirect_http_client();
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
        self.oauth_flow_gen = self.oauth_flow_gen.wrapping_add(1);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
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
        if self.user.is_some() || self.has_session_auth {
            let _ = self.clear_account_session_state();
        }
        self.oauth_cancel.store(true, Ordering::Release);
        self.auth_session_gen = self.auth_session_gen.wrapping_add(1);
        self.oauth_waiting_url = None;
        self.oauth_waiting_host = None;
        self.config.oauth_token = Some(token.clone());
        self.config.oauth_session_id = None;
        self.config.oauth_api_host = None;
        self.config.web_discover_token = None;
        self.has_session_auth = false;
        self.web_boost_gen = self.web_boost_gen.wrapping_add(1);
        self.web_boost_busy = false;
        self.web_boost_error = None;
        self.fence_background_config_saves();
        if !self.is_config_read_only() {
            let _ =
                crate::platform::secrets::delete_secret_for(self.paths.mode, "web_discover_token");
        }
        // Do NOT persist yet: an unverified token on disk would dead-loop
        // auto-login on next start. AuthVerified persists, AuthFailed
        // reverts.
        self.token_pending_persist = true;
        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_oauth_session_id(None).await;
            client.set_oauth_api_host(None).await;
            client.set_web_discover_token(None).await;
            client.set_oauth_token(Some(token)).await;
        });
        self.token_input.clear();
        self.trigger_verify_auth();
    }

    /// Verifies and pairs a secondary SoundCloud Web `oauth_token` with the active
    /// OAuth 1-click primary session ("Web Discover Boost") after checking that both
    /// credentials belong to the exact same SoundCloud user ID.
    pub(super) fn connect_web_discover_token(&mut self, raw: &str) {
        if !self.has_session_auth || self.web_boost_busy {
            return;
        }
        let Some(expected_uid) = self.user.as_ref().map(|u| u.id) else {
            return;
        };
        let lang = self.config.language;
        let s = tr(lang);
        let Some(token) = extract_smart_token(raw).or_else(|| normalize_oauth_token(raw)) else {
            self.web_boost_error = Some(s.err_invalid_token.to_string());
            return;
        };
        self.web_boost_busy = true;
        self.web_boost_error = None;
        self.web_boost_gen = self.web_boost_gen.wrapping_add(1);
        let auth_gen = self.auth_session_gen;
        let boost_gen = self.web_boost_gen;
        let client = self.client.clone();
        let tx = self.event_tx.clone();
        let wake = self.wake_ui_closure();
        self.rt.spawn(async move {
            match client.verify_web_discover_token(&token, expected_uid).await {
                Ok(_) => {
                    let _ = tx.send(AppEvent::WebDiscoverTokenVerified {
                        auth_gen,
                        boost_gen,
                        token,
                    });
                }
                Err(err) => {
                    let s = tr(lang);
                    let msg = match err {
                        crate::api::auth::WebDiscoverVerifyError::InvalidFormat => {
                            s.err_invalid_token.to_string()
                        }
                        crate::api::auth::WebDiscoverVerifyError::Unauthorized => {
                            s.web_boost_unauthorized_err.to_string()
                        }
                        crate::api::auth::WebDiscoverVerifyError::AccountMismatch {
                            web_username,
                        } => format!("{} ({web_username})", s.web_boost_mismatch_prefix),
                        crate::api::auth::WebDiscoverVerifyError::Network(e) => e,
                    };
                    let _ = tx.send(AppEvent::WebDiscoverTokenFailed {
                        auth_gen,
                        boost_gen,
                        error: msg,
                    });
                }
            }
            wake();
        });
    }

    /// Removes ONLY the secondary Web Discover Boost token while keeping the primary
    /// OAuth 1-click session, user profile, likes, playlists, and library cache intact.
    pub(super) fn disconnect_web_discover_token(&mut self, ctx: &egui::Context, expired: bool) {
        if !self.has_session_auth {
            return;
        }
        if expired && self.config.web_discover_token.is_none() {
            return;
        }
        self.web_boost_gen = self.web_boost_gen.wrapping_add(1);
        self.web_boost_busy = false;
        self.web_boost_error = None;
        self.web_boost_input.clear();
        self.web_boost_input.shrink_to_fit();
        self.config.web_discover_token = None;
        self.config.invalidate_secrets_cache();
        self.fence_background_config_saves();
        if !self.is_config_read_only() {
            let _ =
                crate::platform::secrets::delete_secret_for(self.paths.mode, "web_discover_token");
        }
        self.save_config();
        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_web_discover_token(None).await;
        });
        if !expired {
            self.clear_discover_state();
            if self.active_tab == NavTab::Discover && self.config.enable_discover {
                self.trigger_discover();
            }
        }
        let s = tr(self.config.language);
        let msg = if expired {
            s.web_boost_expired_toast
        } else {
            s.web_boost_disconnected_toast
        };
        self.show_toast(ctx, ToastKind::Info, msg);
    }

    /// Shared account-session teardown used by both explicit [`Self::logout`] and automatic
    /// [`Self::clear_expired_auth_session`], ensuring all per-account caches (Likes, Feed,
    /// Discover, Profile, Waveform, pending imports/syncs) are wiped symmetrically while
    /// preserving local user-imported playlists.
    fn clear_account_session_state(&mut self) -> (Option<String>, Option<String>) {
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
        self.config.web_discover_token = None;
        self.config.invalidate_secrets_cache();
        self.has_session_auth = false;
        self.token_pending_persist = false;
        self.web_boost_gen = self.web_boost_gen.wrapping_add(1);
        self.web_boost_busy = false;
        self.web_boost_error = None;
        self.web_boost_input.clear();
        self.web_boost_input.shrink_to_fit();
        // Fence any in-flight/queued off-thread sidebar config save BEFORE deleting OS keyring
        // credentials so an older snapshot cannot recreate deleted Secret Service entries.
        self.fence_background_config_saves();
        if !self.is_config_read_only() {
            let _ = crate::platform::secrets::delete_secret_for(self.paths.mode, "oauth_token");
            let _ =
                crate::platform::secrets::delete_secret_for(self.paths.mode, "oauth_session_id");
            let _ =
                crate::platform::secrets::delete_secret_for(self.paths.mode, "web_discover_token");
            clear_library_cache_at(&self.paths.library_cache_path, &self.paths.config_path);
        }
        self.save_config();
        if !self.is_config_read_only() {
            let _ = std::fs::remove_file(self.cfg_path.with_extension("json.bak"));
        }
        self.likes_tracks.clear();
        self.likes_tracks.shrink_to_fit();
        self.likes_rev = self.likes_rev.wrapping_add(1);
        self.likes_filtered_cache = None;
        self.likes_next_href = None;
        self.likes_last_append_href = None;
        self.likes_empty_append_pages = 0;
        self.likes_busy = false;
        self.like_toggle_gens.clear();
        self.like_toggle_gens.shrink_to_fit();
        self.likes_native_paging_shifted = false;
        self.play_history_busy = false;
        self.waveform.clear();
        super::wave_card::clear_active_scrub(&self.egui_ctx);
        self.clear_feed_state();
        self.clear_discover_state();
        self.playlists_busy = false;
        self.import_cancel.store(true, Ordering::Release);
        self.import_gen = self.import_gen.wrapping_add(1);
        self.import_busy = false;
        self.url_resolve_busy = false;
        self.url_resolve_gen = self.url_resolve_gen.wrapping_add(1);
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
        self.pending_playlist_removed = None;
        self.removed_history_ids.clear();
        self.removed_history_ids.shrink_to_fit();
        let client = self.client.clone();
        self.rt.block_on(async {
            client.set_oauth_token(None).await;
            client.set_oauth_session_id(None).await;
            client.set_oauth_api_host(None).await;
            client.set_web_discover_token(None).await;
        });
        (prev_sid, prev_host)
    }

    /// Clears dead/revoked saved credentials and cached account library after a
    /// definitive HTTP 401 Unauthorized response so startup does not dead-loop
    /// 401 errors forever while pretending the user is still signed in.
    pub(super) fn clear_expired_auth_session(&mut self) {
        let _ = self.clear_account_session_state();
    }

    pub(super) fn logout(&mut self, ctx: &egui::Context) {
        let (prev_sid, prev_host) = self.clear_account_session_state();
        self.token_input.clear();
        self.token_input.shrink_to_fit();
        self.likes_filter.clear();
        self.likes_filter.shrink_to_fit();
        self.import_open = false;
        self.import_progress = None;
        self.import_error = None;
        self.import_input.clear();
        self.import_input.shrink_to_fit();
        self.import_name.clear();
        self.import_name.shrink_to_fit();
        self.auth_error = None;
        if let Some(sid) = prev_sid {
            let http = self.client.no_redirect_http_client();
            self.rt.spawn(async move {
                SoundCloudClient::logout_remote_session(http, sid, prev_host).await;
            });
        }
        let msg = tr(self.config.language).toast_signed_out;
        self.show_toast(ctx, ToastKind::Info, msg);
    }
}
