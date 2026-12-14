// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::sync::OnceLock;

use futures_util::stream::FuturesUnordered;
use futures_util::StreamExt;
use reqwest::{Client, Method};

use crate::api::catalog::normalize_nfc;
use crate::api::{SoundCloudClient, SC_API_V2, SC_BASE_URL};
use crate::models::User;

fn detect_go_plus_product(prod_id: &str, prod_name: &str) -> (bool, Option<String>) {
    let id_trimmed = prod_id.trim();
    let id_lower = id_trimmed.to_ascii_lowercase();
    let name_trimmed = prod_name.trim();
    let name_lower = name_trimmed.to_ascii_lowercase();

    if id_lower == "consumer-high-tier"
        || id_lower.contains("high-tier")
        || id_lower.contains("high_tier")
    {
        let label = if !name_trimmed.is_empty() && name_trimmed != id_trimmed {
            name_trimmed.to_string()
        } else {
            "SoundCloud Go+".to_string()
        };
        return (true, Some(label));
    }

    if id_lower == "consumer-mid-tier"
        || id_lower.contains("mid-tier")
        || id_lower.contains("mid_tier")
    {
        let label = if !name_trimmed.is_empty() && name_trimmed != id_trimmed {
            name_trimmed.to_string()
        } else {
            "SoundCloud Go".to_string()
        };
        return (false, Some(label));
    }

    let go_plus = id_lower.contains("high")
        || id_lower.contains("go+")
        || id_lower.contains("go")
        || id_lower.contains("pro")
        || name_lower.contains("go+");
    let label = if !name_trimmed.is_empty() {
        Some(name_trimmed.to_string())
    } else if !id_trimmed.is_empty() {
        Some(id_trimmed.to_string())
    } else {
        None
    };
    (go_plus, label)
}

fn collect_product_value(
    prod: &serde_json::Value,
    is_go_plus: &mut bool,
    plan_name: &mut Option<String>,
) {
    let prod_id = prod.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let prod_name = prod.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let (go_plus, label) = detect_go_plus_product(prod_id, prod_name);
    if go_plus {
        *is_go_plus = true;
        if let Some(lbl) = label {
            *plan_name = Some(lbl);
        }
    } else if plan_name.is_none() {
        *plan_name = label;
    }
}

/// Pulls SoundCloud's public web `client_id` from `window.__sc_hydration` HTML.
pub fn extract_client_id_from_hydration(html: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r#""hydratable"[ \t\r\n]*:[ \t\r\n]*"apiClient"[ \t\r\n]*,[ \t\r\n]*"data"[ \t\r\n]*:[ \t\r\n]*\{[ \t\r\n]*"id"[ \t\r\n]*:[ \t\r\n]*"([^"]+)""#,
        )
        .expect("static regex")
    });
    let caps = re.captures(html)?;
    caps.get(1).map(|m| m.as_str().to_string())
}

/// Fallback: extracts SoundCloud asset script URLs from the homepage HTML.
fn extract_asset_script_urls(html: &str) -> Vec<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r#"src="(https://a-v2\.sndcdn\.com/assets/[^"]+\.js)""#)
            .expect("static regex")
    });
    re.captures_iter(html)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
        .collect()
}

/// Fallback: extracts `client_id:"..."` from a SoundCloud JS asset bundle.
pub fn extract_client_id_from_js(js: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r#"client_id[ \t\r\n]*:[ \t\r\n]*["']([a-zA-Z0-9]{24,40})["']"#)
            .expect("static regex")
    });
    re.captures(js)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub async fn scrape_client_id(client: &Client) -> Result<String, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        scrape_client_id_inner(client),
    )
    .await
    .map_err(|_| "Timed out scraping SoundCloud client_id".to_string())?
}

async fn scrape_client_id_inner(client: &Client) -> Result<String, String> {
    // 6 MiB ceiling comfortably accommodates SoundCloud's homepage hydration payload
    // while preventing unbounded memory allocation on unexpected responses.
    const MAX_HOMEPAGE_HTML_BYTES: usize = 6 * 1024 * 1024;
    const MAX_JS_BUNDLE_BYTES: usize = 4 * 1024 * 1024;

    let resp = client
        .get(SC_BASE_URL)
        .send()
        .await
        .map_err(|e| format!("Failed to reach soundcloud.com: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("soundcloud.com returned HTTP {}", resp.status()));
    }
    let html_bytes = super::read_bounded_bytes(resp, MAX_HOMEPAGE_HTML_BYTES)
        .await
        .map_err(|e| format!("Failed to read soundcloud.com body: {e}"))?;
    let html = String::from_utf8_lossy(&html_bytes);

    if let Some(cid) = extract_client_id_from_hydration(&html) {
        return Ok(cid);
    }

    // Fetch up to 6 candidate JS bundles concurrently, stopping immediately on the first match
    // (dropping `FuturesUnordered` cancels remaining downloads) and capping each bundle at 4 MiB.
    let scripts = extract_asset_script_urls(&html);
    let mut fetches: FuturesUnordered<_> = scripts
        .into_iter()
        .rev()
        .take(6)
        .map(|script_url| {
            let client = client.clone();
            async move {
                let resp = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    client.get(&script_url).send(),
                )
                .await
                .ok()?
                .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let buf = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    super::read_bounded_bytes(resp, MAX_JS_BUNDLE_BYTES),
                )
                .await
                .ok()?
                .ok()?;
                let js = String::from_utf8_lossy(&buf);
                extract_client_id_from_js(&js)
            }
        })
        .collect();
    while let Some(found) = fetches.next().await {
        if let Some(cid) = found {
            return Ok(cid);
        }
    }

    Err("Could not extract SoundCloud client_id from homepage".to_string())
}

/// Maps a SoundCloud `/me` JSON payload (from either direct `api-v2` with JWT/legacy
/// `oauth_token` or OAuth `scnative` gateway) defensively into our `User` model.
/// Tolerates JSON `null` on `subscriptions` / `consumer_subscriptions` / `consumer_subscription`
/// and accepts `id` as integer, numeric string, or `soundcloud:users:<id>` URN.
pub(crate) fn map_scnative_me(val: &serde_json::Value) -> Result<User, String> {
    let id = val
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .or_else(|| {
            val.get("urn")
                .and_then(|v| v.as_str())
                .and_then(|u| u.rsplit(':').next())
                .and_then(|s| s.parse::<u64>().ok())
        })
        .filter(|&id| id > 0)
        .ok_or_else(|| "SoundCloud /me response missing valid user ID".to_string())?;
    let username = val
        .get("username")
        .and_then(|v| v.as_str())
        .map(normalize_nfc)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("User {id}"));
    let plan_raw = val
        .get("plan")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("Free"))
        .map(str::to_string);
    let mut is_go_plus = plan_raw.as_deref().is_some_and(|p| {
        let l = p.to_lowercase();
        l.contains("go+") || l.contains("pro") || l.contains("high") || l.contains("next")
    });
    let mut subscription_plan = plan_raw;
    if let Some(prod) = val
        .get("consumer_subscription")
        .and_then(|sub| sub.get("product"))
        .filter(|v| v.is_object())
    {
        collect_product_value(prod, &mut is_go_plus, &mut subscription_plan);
    }
    for key in ["consumer_subscriptions", "subscriptions"] {
        if let Some(subs) = val.get(key).and_then(|v| v.as_array()) {
            for sub in subs {
                if let Some(prod) = sub.get("product").filter(|v| v.is_object()) {
                    collect_product_value(prod, &mut is_go_plus, &mut subscription_plan);
                }
            }
        }
    }

    Ok(User {
        id,
        urn: val
            .get("urn")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| Some(format!("soundcloud:users:{id}"))),
        username,
        avatar_url: val
            .get("avatar_url")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        permalink_url: val
            .get("permalink_url")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        subscription_plan,
        is_go_plus,
    })
}

/// Returns `true` when an auth/API error string represents a definitive HTTP 401
/// Unauthorized rejection (expired, revoked, or invalid credential) rather than a
/// transient network outage, timeout, or server 5xx error.
pub fn is_unauthorized_auth_error(error: &str) -> bool {
    let trimmed = error.trim();
    trimmed == "HTTP 401"
        || trimmed.starts_with("HTTP 401 ")
        || trimmed.starts_with("HTTP 401:")
        || trimmed.contains("401 Unauthorized")
}

/// Outcome of read-only pre-save verification for an optional Web Discover Boost token.
#[derive(Debug)]
pub enum WebDiscoverVerifyError {
    InvalidFormat,
    Unauthorized,
    AccountMismatch { web_username: String },
    Network(String),
}

impl SoundCloudClient {
    /// Verifies either the OAuth 1-click primary `session_id` or the pure direct `oauth_token`
    /// (`api-v2`, supporting modern JWT & legacy tokens) and returns the authenticated user profile.
    pub async fn verify_token_and_fetch_me(&self) -> Result<User, String> {
        let snapshot = (
            self.oauth_token_value().await,
            self.current_session_id().await,
        );
        if snapshot.0.is_some() {
            let url = format!("{SC_API_V2}/me");
            let val: serde_json::Value = self.api_request_json(Method::GET, &url).await?;
            let user = map_scnative_me(&val)?;
            if snapshot
                == (
                    self.oauth_token_value().await,
                    self.current_session_id().await,
                )
            {
                self.set_user_id(Some(user.id)).await;
            }
            return Ok(user);
        }

        if let Some(ref sid) = snapshot.1 {
            let host = self.active_gateway_url().await;
            let user = crate::api::oauth_login::fetch_scnative_me(
                self.no_redirect_http_ref(),
                &host,
                sid,
            )
            .await?;
            if snapshot
                == (
                    self.oauth_token_value().await,
                    self.current_session_id().await,
                )
            {
                self.set_user_id(Some(user.id)).await;
            }
            return Ok(user);
        }

        Err("Missing oauth_token or OAuth session".to_string())
    }

    /// Read-only verification of a candidate secondary SoundCloud Web `oauth_token` against
    /// `GET api-v2.soundcloud.com/me` WITHOUT mutating live client credentials or `user_id`.
    /// Rejects with [`WebDiscoverVerifyError::AccountMismatch`] if the Web token belongs to a
    /// different SoundCloud account than `expected_user_id`.
    pub async fn verify_web_discover_token(
        &self,
        clean_token: &str,
        expected_user_id: u64,
    ) -> Result<User, WebDiscoverVerifyError> {
        let Some(normalized) = crate::config::normalize_oauth_token(clean_token) else {
            return Err(WebDiscoverVerifyError::InvalidFormat);
        };
        if expected_user_id == 0 {
            return Err(WebDiscoverVerifyError::InvalidFormat);
        }
        let url = format!("{SC_API_V2}/me");
        let val = self
            .api_request_web_discover_json::<serde_json::Value>(&url, Some(&normalized))
            .await
            .map_err(|e| match e {
                crate::api::WebDiscoverRequestError::Unauthorized => {
                    WebDiscoverVerifyError::Unauthorized
                }
                crate::api::WebDiscoverRequestError::Other(msg) => {
                    WebDiscoverVerifyError::Network(msg)
                }
            })?;
        let web_user = map_scnative_me(&val).map_err(WebDiscoverVerifyError::Network)?;
        if web_user.id != expected_user_id {
            return Err(WebDiscoverVerifyError::AccountMismatch {
                web_username: web_user.username,
            });
        }
        Ok(web_user)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_client_id_from_sc_hydration() {
        let html = r#"<script>window.__sc_hydration = [{"hydratable":"apiClient","data":{"id":"A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6","isConsumer":true}}];</script>"#;
        assert_eq!(
            extract_client_id_from_hydration(html).as_deref(),
            Some("A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6")
        );
    }

    #[test]
    fn extracts_client_id_from_js_fallback() {
        let js = r#"var e={client_id:"Z9y8X7w6V5u4T3s2R1q0P9o8N7m6L5k4",env:"prod"};"#;
        assert_eq!(
            extract_client_id_from_js(js).as_deref(),
            Some("Z9y8X7w6V5u4T3s2R1q0P9o8N7m6L5k4")
        );
    }

    #[test]
    fn detects_go_plus_and_tolerates_null_subscription_fields() {
        let raw = r#"{
            "id": 77,
            "username": "go_listener",
            "subscriptions": [],
            "consumer_subscription": {
                "product": { "id": "consumer-high-tier" }
            }
        }"#;
        let val: serde_json::Value = serde_json::from_str(raw).expect("Value");
        let oauth_user = map_scnative_me(&val).expect("map_scnative_me");
        assert!(oauth_user.is_go_plus);
        assert_eq!(
            oauth_user.subscription_plan.as_deref(),
            Some("SoundCloud Go+")
        );

        // Modern SoundCloud Web JWT `/me` payloads may contain explicit JSON `null`
        // for subscription arrays, string IDs, or null usernames.
        let jwt_me = serde_json::json!({
            "id": "536756905",
            "username": "motlysuana",
            "avatar_url": null,
            "subscriptions": null,
            "consumer_subscription": null,
            "consumer_subscriptions": null
        });
        let user = map_scnative_me(&jwt_me).expect("null fields must decode cleanly");
        assert_eq!(user.id, 536_756_905);
        assert_eq!(user.username, "motlysuana");
        assert!(!user.is_go_plus);

        let missing_id = serde_json::json!({ "id": 0, "username": "anon" });
        assert!(map_scnative_me(&missing_id).is_err());
    }

    #[test]
    fn detects_only_definitive_401_auth_errors() {
        assert!(is_unauthorized_auth_error("HTTP 401 Unauthorized"));
        assert!(is_unauthorized_auth_error(
            "HTTP 401 Unauthorized: invalid_session"
        ));
        assert!(is_unauthorized_auth_error("HTTP 401"));
        assert!(is_unauthorized_auth_error(
            "Failed to load profile after sign-in: HTTP 401 Unauthorized"
        ));

        assert!(!is_unauthorized_auth_error("Network error: connection refused"));
        assert!(!is_unauthorized_auth_error("HTTP 502 Bad Gateway"));
        assert!(!is_unauthorized_auth_error("HTTP 503 Service Unavailable"));
        assert!(!is_unauthorized_auth_error("HTTP 429 Too Many Requests"));
        assert!(!is_unauthorized_auth_error("HTTP 403 Forbidden"));
        assert!(!is_unauthorized_auth_error("OAuth API unreachable"));
    }
}
