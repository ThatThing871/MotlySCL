// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! One-click browser SoundCloud OAuth ("Allow") flow.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender as CbSender;
use reqwest::{Client, Method};
use serde::Deserialize;

use crate::api::auth::map_scnative_me;
use crate::api::MOTLY_AUTH_API_HOST;
use crate::config::normalize_oauth_api_host;
use crate::models::{AppEvent, User};

const OAUTH_POLL_INTERVAL_MS: u64 = 800;
const OAUTH_TIMEOUT_SECS: u64 = 180;

/// Resolves the single OAuth gateway host for browser sign-in.
///
/// Uses the user's explicitly configured self-hosted HTTPS gateway (via `custom_host`
/// or `MOTLY_AUTH_API_HOST` env override) when valid, otherwise strictly uses
/// `https://motlysuana.org` with zero undocumented third-party fallback hosts.
pub fn resolve_login_host(custom_host: Option<&str>) -> String {
    custom_host
        .and_then(normalize_oauth_api_host)
        .or_else(|| {
            std::env::var("MOTLY_AUTH_API_HOST")
                .ok()
                .as_deref()
                .and_then(normalize_oauth_api_host)
        })
        .unwrap_or_else(|| MOTLY_AUTH_API_HOST.to_string())
}

/// Returns the candidate host list used by browser OAuth (always length 1:
/// either `https://motlysuana.org` or the user's explicit self-hosted HTTPS URL).
pub fn login_candidate_hosts(custom_host: Option<&str>) -> [String; 1] {
    [resolve_login_host(custom_host)]
}

#[derive(Debug, Deserialize)]
struct StartLoginResponse {
    url: String,
    #[serde(alias = "loginRequestId", alias = "login_request_id")]
    login_request_id: String,
}

#[derive(Debug, Deserialize)]
struct LoginStatusResponse {
    status: String,
    #[serde(alias = "session_id", alias = "sessionId")]
    session_id: Option<String>,
    error: Option<String>,
}

/// Runs the one-click SoundCloud browser OAuth flow:
/// fetches an authorize URL from `https://motlysuana.org` (or the user's configured
/// self-hosted `motly-auth-api` HTTPS URL), opens the user's browser so they can click
/// "Allow", and polls for completion before `/me`.
pub async fn run_browser_oauth_flow(
    http: Client,
    custom_host: Option<String>,
    cancel: Arc<AtomicBool>,
    flow_gen: u64,
    auth_gen: u64,
    event_tx: CbSender<AppEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let candidates = login_candidate_hosts(custom_host.as_deref());
    let mut started: Option<(String, StartLoginResponse)> = None;
    let mut last_err = "Could not reach OAuth login endpoint".to_string();

    for host in candidates {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let endpoint = format!("{host}/auth/login");
        match http
            .get(&endpoint)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let status = resp.status();
                match crate::api::read_bounded_json_bytes(resp)
                    .await
                    .and_then(|bytes| crate::api::decode_json_body::<StartLoginResponse>(status, &bytes))
                {
                    Ok(parsed) => {
                        started = Some((host, parsed));
                        break;
                    }
                    Err(e) => {
                        last_err = format!("Login endpoint JSON decode error: {e}");
                    }
                }
            }
            Ok(resp) => {
                last_err = format!("Login endpoint returned HTTP {}", resp.status());
            }
            Err(e) => {
                last_err = format!("Login request failed: {e}");
            }
        }
    }

    if cancel.load(Ordering::Acquire) {
        return;
    }
    let Some((active_host, login)) = started else {
        let _ = event_tx.send(AppEvent::AuthFailed {
            auth_gen,
            error: last_err,
        });
        wake();
        return;
    };

    let trimmed_login_url = login.url.trim().to_string();
    if !crate::api::is_safe_external_https_url(&trimmed_login_url) {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let _ = event_tx.send(AppEvent::AuthFailed {
            auth_gen,
            error: "OAuth login endpoint returned an invalid non-HTTPS URL".to_string(),
        });
        wake();
        return;
    }

    let _ = crate::api::open_safe_https_url(&trimmed_login_url);
    let _ = event_tx.send(AppEvent::OAuthLoginUrlReady {
        auth_url: trimmed_login_url,
        api_host: active_host.clone(),
        flow_gen,
    });
    wake();

    let status_url = format!(
        "{active_host}/auth/login/status?id={}",
        urlencoding::encode(&login.login_request_id)
    );
    let deadline = Instant::now() + Duration::from_secs(OAUTH_TIMEOUT_SECS);

    loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        if Instant::now() >= deadline {
            let _ = event_tx.send(AppEvent::AuthFailed {
                auth_gen,
                error: "Browser sign-in timed out after 3 minutes".to_string(),
            });
            wake();
            return;
        }

        tokio::time::sleep(Duration::from_millis(OAUTH_POLL_INTERVAL_MS)).await;
        if cancel.load(Ordering::Acquire) {
            return;
        }

        let Ok(resp) = http
            .get(&status_url)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let status = resp.status();
        let Ok(bytes) = crate::api::read_bounded_json_bytes(resp).await else {
            continue;
        };
        let Ok(st) = crate::api::decode_json_body::<LoginStatusResponse>(status, &bytes) else {
            continue;
        };

        match st.status.as_str() {
            "completed" => {
                let Some(session_id) = st.session_id.filter(|s| !s.is_empty()) else {
                    let _ = event_tx.send(AppEvent::AuthFailed {
                        auth_gen,
                        error: "OAuth completed without a session ID".to_string(),
                    });
                    wake();
                    return;
                };
                match fetch_scnative_me(&http, &active_host, &session_id).await {
                    Ok(user) => {
                        let _ = event_tx.send(AppEvent::OAuthSessionCompleted {
                            session_id,
                            api_host: active_host,
                            user,
                            flow_gen,
                        });
                        wake();
                        return;
                    }
                    Err(e) => {
                        let _ = event_tx.send(AppEvent::AuthFailed {
                            auth_gen,
                            error: format!("Failed to load profile after sign-in: {e}"),
                        });
                        wake();
                        return;
                    }
                }
            }
            "failed" | "expired" => {
                let msg = st
                    .error
                    .unwrap_or_else(|| format!("Browser sign-in {}", st.status));
                let _ = event_tx.send(AppEvent::AuthFailed {
                    auth_gen,
                    error: msg,
                });
                wake();
                return;
            }
            _ => {}
        }
    }
}

pub(crate) async fn fetch_scnative_me(
    http: &Client,
    host: &str,
    session_id: &str,
) -> Result<User, String> {
    let url = format!("{host}/me");
    let resp = http
        .request(Method::GET, &url)
        .header("x-session-id", session_id)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let status = resp.status();
    let bytes = crate::api::read_bounded_json_bytes(resp).await?;
    let val: serde_json::Value = crate::api::decode_json_body(status, &bytes)?;
    map_scnative_me(&val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_dtos_parse_both_motly_snake_case_and_legacy_camel_case() {
        let start: StartLoginResponse = serde_json::from_str(
            r#"{"url":"https://secure.soundcloud.com/authorize?state=s1","loginRequestId":"s1"}"#,
        )
        .expect("StartLoginResponse camelCase");
        assert_eq!(start.login_request_id, "s1");

        let start_snake: StartLoginResponse = serde_json::from_str(
            r#"{"url":"https://secure.soundcloud.com/authorize?state=s2","login_request_id":"s2"}"#,
        )
        .expect("StartLoginResponse snake_case");
        assert_eq!(start_snake.login_request_id, "s2");

        let motly_status: LoginStatusResponse =
            serde_json::from_str(r#"{"status":"completed","session_id":"motly_sid_123"}"#)
                .expect("motly-auth-api snake_case session_id");
        assert_eq!(motly_status.status, "completed");
        assert_eq!(motly_status.session_id.as_deref(), Some("motly_sid_123"));

        let legacy_status: LoginStatusResponse =
            serde_json::from_str(r#"{"status":"completed","sessionId":"legacy_sid_456"}"#)
                .expect("legacy camelCase sessionId");
        assert_eq!(legacy_status.session_id.as_deref(), Some("legacy_sid_456"));
    }

    #[test]
    fn default_oauth_hosts_never_include_third_party_fallbacks() {
        let default_hosts = login_candidate_hosts(None);
        assert_eq!(default_hosts.as_slice(), &[MOTLY_AUTH_API_HOST.to_string()]);
        for host in &default_hosts {
            assert_eq!(host, MOTLY_AUTH_API_HOST);
            assert!(!host.contains("scdinternal"));
            assert!(!host.contains("scnative"));
        }

        let custom = login_candidate_hosts(Some("https://auth.my-server.org/"));
        assert_eq!(
            custom.as_slice(),
            &["https://auth.my-server.org".to_string()]
        );

        let unsafe_custom = login_candidate_hosts(Some("http://auth.my-server.org"));
        assert_eq!(unsafe_custom.as_slice(), &[MOTLY_AUTH_API_HOST.to_string()]);
    }
}
