// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Third-party playlist importer for Spotify, Apple Music, Deezer, Tidal, Amazon Music,
//! Resso, and plain-text / CSV track lists.
//!
//! Security model:
//! - Playlist URL fetching strictly enforces `https://` with an explicit host allowlist
//!   and rejects IP literals, userinfo, non-default ports, and cross-domain redirects.
//! - HTTP responses are size-capped (`2 MiB`) before UTF-8 decoding or JSON/HTML parsing.
//! - Persisted `imported_playlists.json` uses atomic private writes (`0o600` on Unix).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use reqwest::header::ACCEPT;
use reqwest::Client;
use serde::Deserialize;
use url::{Host, Url};

use crate::api::SoundCloudClient;
use crate::config::write_atomic_private;
use crate::models::{Playlist, Track};

const MAX_IMPORT_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMPORT_TRACKS: usize = 60;
const MAX_IMPORT_REDIRECTS: usize = 5;
const IMPORT_FETCH_TIMEOUT: Duration = Duration::from_secs(15);

static NEXT_IMPORT_ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct ImportedSeed {
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone)]
pub struct ExtractedPlaylist {
    pub title: String,
    pub source_name: String,
    pub seeds: Vec<ImportedSeed>,
}

pub fn imported_playlists_path(cfg_path: &Path) -> PathBuf {
    cfg_path
        .parent()
        .map(|p| p.join("imported_playlists.json"))
        .unwrap_or_else(|| PathBuf::from("imported_playlists.json"))
}

pub const MAX_IMPORTED_PLAYLISTS_BYTES: u64 = crate::config::MAX_LARGE_JSON_BYTES;

pub fn load_imported_playlists(cfg_path: &Path) -> Result<Vec<Playlist>, String> {
    let path = imported_playlists_path(cfg_path);
    let raw = match crate::config::read_file_to_string_bounded(&path, MAX_IMPORTED_PLAYLISTS_BYTES) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "Failed to load imported playlists without clobbering existing file: {e}"
            ));
        }
    };
    serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse imported playlists JSON: {e}"))
}

pub fn save_imported_playlists(cfg_path: &Path, playlists: &[Playlist]) -> Result<(), String> {
    let path = imported_playlists_path(cfg_path);
    let json = serde_json::to_vec_pretty(playlists)
        .map_err(|e| format!("Failed to serialize imported playlists: {e}"))?;
    if (json.len() as u64) > MAX_IMPORTED_PLAYLISTS_BYTES {
        return Err(format!(
            "Imported playlists exceed {}-byte storage cap; delete an older imported playlist first",
            MAX_IMPORTED_PLAYLISTS_BYTES
        ));
    }
    if let Some(existing_len) = std::fs::metadata(&path)
        .ok()
        .map(|m| m.len())
        .filter(|&len| len > MAX_IMPORTED_PLAYLISTS_BYTES)
    {
        return Err(format!(
            "Existing imported_playlists.json ({existing_len} bytes) exceeds {MAX_IMPORTED_PLAYLISTS_BYTES}-byte safety cap; preserving file without overwriting"
        ));
    }
    write_atomic_private(&path, &json, true)
}

fn is_allowed_amazon_music_tld(suffix: &str) -> bool {
    matches!(
        suffix,
        "com"
            | "co.uk"
            | "de"
            | "fr"
            | "co.jp"
            | "it"
            | "es"
            | "ca"
            | "in"
            | "com.au"
            | "com.br"
            | "com.mx"
            | "nl"
            | "se"
            | "pl"
            | "sg"
            | "ae"
            | "sa"
            | "com.tr"
    )
}

/// Validates that `raw` is a public `https://` playlist URL on a strictly allowlisted
/// music streaming host (blocking IP literals, private LAN endpoints, arbitrary URLs,
/// userinfo credentials, and non-default ports), returning `(normalized_url, platform)`.
pub fn validate_public_playlist_url(raw: &str) -> Result<(Url, &'static str), String> {
    let url = Url::parse(raw.trim()).map_err(|_| "Invalid playlist URL.".to_string())?;
    if url.scheme() != "https" {
        return Err(
            "Only HTTPS playlist URLs are allowed (or paste 'Artist - Title' lines / CSV)."
                .to_string(),
        );
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err("Playlist URL must not include credentials or custom ports.".to_string());
    }
    let Some(Host::Domain(host_raw)) = url.host() else {
        return Err("IP-address playlist URLs are not permitted.".to_string());
    };
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    let platform = match host.as_str() {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" => "YouTube",
        "music.youtube.com" => "YouTube Music",
        "open.spotify.com" => "Spotify",
        "deezer.com" | "www.deezer.com" | "api.deezer.com" => "Deezer",
        "music.apple.com" => "Apple Music",
        "tidal.com" | "www.tidal.com" | "listen.tidal.com" => "Tidal",
        "resso.com" | "www.resso.com" | "resso.app" => "Resso",
        _ if host
            .strip_prefix("music.amazon.")
            .is_some_and(is_allowed_amazon_music_tld) =>
        {
            "Amazon Music"
        }
        _ => {
            return Err(
                "Unsupported playlist URL host. Allowed: youtube.com, music.youtube.com, open.spotify.com, music.apple.com, deezer.com, tidal.com, music.amazon.*, resso.com — or paste 'Artist - Title' / CSV."
                    .to_string(),
            );
        }
    };
    Ok((url, platform))
}

fn resolve_and_validate_redirect_url(
    base: &Url,
    location: &str,
) -> Result<(Url, &'static str), String> {
    let next = base
        .join(location.trim())
        .map_err(|_| "Invalid redirect Location URL in playlist import.".to_string())?;
    validate_public_playlist_url(next.as_str())
}

async fn fetch_capped_text(
    http: &Client,
    url: &str,
    platform: &str,
) -> Result<String, String> {
    let bytes = fetch_capped_bytes(http, url, platform).await?;
    String::from_utf8(bytes).map_err(|e| format!("{platform} UTF-8 error: {e}"))
}

async fn fetch_capped_bytes(
    no_redirect_http: &Client,
    url: &str,
    platform: &str,
) -> Result<Vec<u8>, String> {
    tokio::time::timeout(IMPORT_FETCH_TIMEOUT, async {
        let (mut current_url, mut cur_platform) = validate_public_playlist_url(url)?;
        let mut final_resp = None;
        for _ in 0..=MAX_IMPORT_REDIRECTS {
            let resp = no_redirect_http
                .get(current_url.clone())
                .header(
                    ACCEPT,
                    "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8",
                )
                .send()
                .await
                .map_err(|e| format!("{cur_platform} request failed: {e}"))?;
            if resp.status().is_redirection() {
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| format!("{cur_platform} redirect missing Location header."))?;
                let (next_url, next_platform) =
                    resolve_and_validate_redirect_url(&current_url, loc)?;
                current_url = next_url;
                cur_platform = next_platform;
                continue;
            }
            final_resp = Some(resp);
            break;
        }
        let mut resp =
            final_resp.ok_or_else(|| format!("{platform} exceeded maximum redirect hops."))?;
        // Defense-in-depth: re-verify the final response URL in case a caller ever passes
        // a redirect-enabled reqwest Client.
        let _ = validate_public_playlist_url(resp.url().as_str())?;
        if !resp.status().is_success() {
            return Err(format!("{cur_platform} returned HTTP {}", resp.status()));
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_IMPORT_RESPONSE_BYTES as u64 {
                return Err(format!("{cur_platform} response exceeded 2 MiB size limit."));
            }
        }
        let mut buf = Vec::with_capacity(
            resp.content_length()
                .map(|n| (n as usize).min(MAX_IMPORT_RESPONSE_BYTES))
                .unwrap_or(16 * 1024),
        );
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("{cur_platform} read error: {e}"))?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_IMPORT_RESPONSE_BYTES {
                return Err(format!("{cur_platform} response exceeded 2 MiB size limit."));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    })
    .await
    .map_err(|_| format!("{platform} request timed out after {}s.", IMPORT_FETCH_TIMEOUT.as_secs()))?
}

#[derive(Debug, Deserialize)]
struct DeezerArtist {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerTrack {
    title: Option<String>,
    artist: Option<DeezerArtist>,
}

#[derive(Debug, Deserialize)]
struct DeezerTrackList {
    #[serde(default)]
    data: Vec<DeezerTrack>,
}

#[derive(Debug, Deserialize)]
struct DeezerPlaylistDto {
    title: Option<String>,
    tracks: Option<DeezerTrackList>,
}

fn deezer_playlist_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/playlist/(\d+)").expect("valid deezer regex"))
}

fn spotify_playlist_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/playlist/([A-Za-z0-9]+)").expect("valid spotify regex"))
}

fn og_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<meta[^>]+property=["']og:title["'][^>]+content=["']([^"']+)["']"#)
            .expect("valid og:title regex")
    })
}

fn json_song_fallback_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#""name"\s*:\s*"([^"]{2,120})"\s*,\s*"byArtist"\s*:\s*\[\s*\{\s*"[^"]*"\s*:\s*"[^"]*"\s*,\s*"name"\s*:\s*"([^"]{1,80})""#,
        )
        .expect("valid json song regex")
    })
}

/// Extracts tracks from either a validated public HTTPS playlist URL (Spotify, Apple Music,
/// Deezer, Tidal, Amazon Music, Resso) or a pasted plain-text / CSV track list (`Artist - Title`).
pub async fn extract_playlist_seeds(
    http: &Client,
    raw_input: &str,
    custom_name: Option<&str>,
) -> Result<ExtractedPlaylist, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err("Please enter a playlist URL or paste a track list.".to_string());
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let (url, platform) = validate_public_playlist_url(trimmed)?;
        let mut extracted = match platform {
            "YouTube" | "YouTube Music" => {
                crate::api::youtube_import::extract_youtube_playlist(http, &url, platform).await
            }
            "Deezer" => extract_deezer(http, &url).await,
            "Spotify" => extract_spotify_embed(http, &url).await,
            _ => extract_generic_music_page(http, url.as_str(), platform).await,
        }?;
        if let Some(name) = custom_name.map(str::trim).filter(|s| !s.is_empty()) {
            extracted.title = name.to_string();
        }
        if extracted.seeds.is_empty() {
            return Err(format!(
                "Could not extract public tracks from {platform} URL. Try exporting to CSV/text and pasting the track list directly."
            ));
        }
        return Ok(extracted);
    }

    // Plain text / CSV lines: "Artist - Title" or "Title,Artist"
    let seeds = parse_text_or_csv_lines(trimmed);
    if seeds.is_empty() {
        return Err(
            "No tracks recognized. Use one track per line (e.g. 'Artist - Title').".to_string(),
        );
    }
    let title = custom_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Imported Playlist")
        .to_string();
    Ok(ExtractedPlaylist {
        title,
        source_name: "Text / CSV".to_string(),
        seeds,
    })
}

async fn extract_deezer(http: &Client, url: &Url) -> Result<ExtractedPlaylist, String> {
    let id = deezer_playlist_re()
        .captures(url.path())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .ok_or_else(|| "Could not find Deezer playlist ID in URL.".to_string())?;
    let api_url = format!("https://api.deezer.com/playlist/{id}");
    let bytes = fetch_capped_bytes(http, &api_url, "Deezer").await?;
    let dto: DeezerPlaylistDto =
        serde_json::from_slice(&bytes).map_err(|e| format!("Deezer JSON error: {e}"))?;
    let seeds = dto
        .tracks
        .map(|t| t.data)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|t| {
            let title = t.title?.trim().to_string();
            let artist = t
                .artist
                .and_then(|a| a.name)
                .unwrap_or_default()
                .trim()
                .to_string();
            (!title.is_empty()).then_some(ImportedSeed { title, artist })
        })
        .collect();
    Ok(ExtractedPlaylist {
        title: dto.title.unwrap_or_else(|| "Deezer Playlist".to_string()),
        source_name: "Deezer".to_string(),
        seeds,
    })
}

async fn extract_spotify_embed(http: &Client, url: &Url) -> Result<ExtractedPlaylist, String> {
    let id = spotify_playlist_re()
        .captures(url.path())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .ok_or_else(|| "Could not find Spotify playlist ID in URL.".to_string())?;
    let embed_url = format!("https://open.spotify.com/embed/playlist/{id}");
    let html = fetch_capped_text(http, &embed_url, "Spotify").await?;

    // Extract __NEXT_DATA__ JSON containing props.pageProps.state.data.entity.trackList
    let marker = r#"id="__NEXT_DATA__""#;
    if let Some(pos) = html.find(marker) {
        if let Some(gt) = html[pos..].find('>') {
            let start = pos + gt + 1;
            if let Some(end) = html[start..].find("</script>") {
                let json_str = &html[start..start + end];
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) {
                    let entity = &val["props"]["pageProps"]["state"]["data"]["entity"];
                    let title = entity["name"]
                        .as_str()
                        .unwrap_or("Spotify Playlist")
                        .to_string();
                    let mut seeds = Vec::new();
                    if let Some(arr) = entity["trackList"].as_array() {
                        for item in arr {
                            let t = item["title"].as_str().unwrap_or("").trim();
                            let a = item["subtitle"].as_str().unwrap_or("").trim();
                            if !t.is_empty() {
                                seeds.push(ImportedSeed {
                                    title: t.to_string(),
                                    artist: a.to_string(),
                                });
                            }
                        }
                    }
                    if !seeds.is_empty() {
                        return Ok(ExtractedPlaylist {
                            title,
                            source_name: "Spotify".to_string(),
                            seeds,
                        });
                    }
                }
            }
        }
    }

    let canonical = format!("https://open.spotify.com/playlist/{id}");
    extract_generic_music_page(http, &canonical, "Spotify").await
}

async fn extract_generic_music_page(
    http: &Client,
    url: &str,
    platform: &str,
) -> Result<ExtractedPlaylist, String> {
    let html = fetch_capped_text(http, url, platform).await?;

    let mut title = format!("{platform} Playlist");
    if let Some(cap) = og_title_re().captures(&html).and_then(|c| c.get(1)) {
        let decoded = html_unescape(cap.as_str());
        if !decoded.trim().is_empty() {
            title = decoded;
        }
    }

    let mut seeds = Vec::new();

    // Parse JSON-LD MusicPlaylist / MusicRecording blocks (used by Apple Music, Tidal, Amazon, Resso)
    let mut scan = html.as_str();
    while let Some(idx) = scan.find("application/ld+json") {
        let after = &scan[idx..];
        let Some(gt) = after.find('>') else { break };
        let body = &after[gt + 1..];
        let Some(end) = body.find("</script>") else {
            break;
        };
        let json_str = body[..end].trim();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) {
            collect_jsonld_tracks(&val, &mut seeds, &mut title);
        }
        scan = &body[end + 9..];
    }

    // Fallback: meta music:song or embedded JSON-LD-like schema fragments
    if seeds.is_empty() {
        for cap in json_song_fallback_re().captures_iter(&html).take(100) {
            let t = html_unescape(&cap[1]);
            let a = html_unescape(&cap[2]);
            if !t.is_empty() {
                seeds.push(ImportedSeed {
                    title: t,
                    artist: a,
                });
            }
        }
    }

    Ok(ExtractedPlaylist {
        title,
        source_name: platform.to_string(),
        seeds,
    })
}

fn collect_jsonld_tracks(
    val: &serde_json::Value,
    out: &mut Vec<ImportedSeed>,
    playlist_title: &mut String,
) {
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_jsonld_tracks(item, out, playlist_title);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(ty) = map.get("@type").and_then(|v| v.as_str()) {
                if ty.eq_ignore_ascii_case("MusicPlaylist")
                    || ty.eq_ignore_ascii_case("MusicAlbum")
                {
                    if let Some(n) = map.get("name").and_then(|v| v.as_str()) {
                        let cleaned = html_unescape(n);
                        if !cleaned.trim().is_empty() {
                            *playlist_title = cleaned;
                        }
                    }
                }
                if ty.eq_ignore_ascii_case("MusicRecording") {
                    if let Some(name) = map.get("name").and_then(|v| v.as_str()) {
                        let artist = extract_artist_from_val(map.get("byArtist"));
                        out.push(ImportedSeed {
                            title: html_unescape(name),
                            artist,
                        });
                    }
                }
            }
            for v in map.values() {
                if v.is_array() || v.is_object() {
                    collect_jsonld_tracks(v, out, playlist_title);
                }
            }
        }
        _ => {}
    }
}

fn extract_artist_from_val(v: Option<&serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => html_unescape(s),
        Some(serde_json::Value::Object(m)) => m
            .get("name")
            .and_then(|n| n.as_str())
            .map(html_unescape)
            .unwrap_or_default(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                let s = extract_artist_from_val(Some(item));
                (!s.is_empty()).then_some(s)
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

fn parse_csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                cur.push('"');
                let _ = chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if c == ',' && !in_quotes {
            fields.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

pub fn parse_text_or_csv_lines(raw: &str) -> Vec<ImportedSeed> {
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip common CSV headers
        let lower = trimmed.to_ascii_lowercase();
        if idx == 0 && (lower.contains("track name") || lower.contains("artist name")) {
            continue;
        }
        if let Some((a, b)) = trimmed.split_once(" - ") {
            out.push(ImportedSeed {
                artist: a.trim().to_string(),
                title: b.trim().to_string(),
            });
        } else if trimmed.contains(',') {
            let parts = parse_csv_fields(trimmed);
            if parts.len() >= 2 && !parts[0].is_empty() {
                out.push(ImportedSeed {
                    title: parts[0].clone(),
                    artist: parts[1].clone(),
                });
            }
        } else {
            out.push(ImportedSeed {
                title: trimmed.to_string(),
                artist: String::new(),
            });
        }
    }
    out
}

/// Matches extracted track seeds against SoundCloud search (up to 60 tracks per import).
pub async fn match_seeds_on_soundcloud(
    client: &SoundCloudClient,
    extracted: ExtractedPlaylist,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(usize, usize),
) -> Playlist {
    let max_tracks = extracted.seeds.len().min(MAX_IMPORT_TRACKS);
    let mut matched: Vec<Track> = Vec::with_capacity(max_tracks);
    for (idx, seed) in extracted.seeds.into_iter().take(max_tracks).enumerate() {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        on_progress(idx + 1, max_tracks);
        let query = if seed.artist.is_empty() {
            seed.title.clone()
        } else {
            format!("{} {}", seed.artist, seed.title)
        };
        if let Ok((results, _)) = client.search_tracks(&query, 3, 0).await {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            if let Some(best) = results.into_iter().next() {
                matched.push(best);
            }
        }
    }

    let base_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(999_000_000);
    let seq = NEXT_IMPORT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let id = base_ms.saturating_add(seq);
    let artwork_url = matched.first().and_then(|t| t.artwork_url.clone());
    Playlist {
        id,
        title: extracted.title,
        creator: format!("Imported from {}", extracted.source_name),
        creator_id: None,
        is_album: false,
        artwork_url,
        track_count: matched.len(),
        tracks: matched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_url_rejects_ssrf_and_allows_trusted_https_hosts() {
        // SSRF bypass attempts using substring query/path/userinfo or HTTP or IPs
        assert!(validate_public_playlist_url("http://open.spotify.com/playlist/123").is_err());
        assert!(validate_public_playlist_url("https://127.0.0.1/spotify.com").is_err());
        assert!(validate_public_playlist_url("https://169.254.169.254/deezer.com").is_err());
        assert!(validate_public_playlist_url("https://localhost:8080/music.apple.com").is_err());
        assert!(validate_public_playlist_url("https://evil.com/?spotify.com").is_err());
        assert!(validate_public_playlist_url("https://user:pass@open.spotify.com/playlist/1").is_err());
        assert!(validate_public_playlist_url("https://open.spotify.com:8443/playlist/1").is_err());
        assert!(validate_public_playlist_url("https://music.amazon.evil.com/p/1").is_err());

        // Valid allowlisted URLs
        let (_, sp) =
            validate_public_playlist_url("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M")
                .unwrap();
        assert_eq!(sp, "Spotify");
        let (_, dz) =
            validate_public_playlist_url("https://www.deezer.com/en/playlist/908622995").unwrap();
        assert_eq!(dz, "Deezer");
        let (_, ap) = validate_public_playlist_url(
            "https://music.apple.com/us/playlist/todays-hits/pl.f4d106fed2bd41149aaacabb233eb5eb",
        )
        .unwrap();
        assert_eq!(ap, "Apple Music");
        let (_, am) =
            validate_public_playlist_url("https://music.amazon.co.uk/playlists/B0123").unwrap();
        assert_eq!(am, "Amazon Music");
        let (_, yt) = validate_public_playlist_url(
            "https://www.youtube.com/playlist?list=PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i",
        )
        .unwrap();
        assert_eq!(yt, "YouTube");
        let (_, ytm) = validate_public_playlist_url(
            "https://music.youtube.com/playlist?list=PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i",
        )
        .unwrap();
        assert_eq!(ytm, "YouTube Music");
        assert!(validate_public_playlist_url("https://evil.youtube.com/playlist?list=PL12345678").is_err());
    }

    #[test]
    fn parse_text_and_quoted_csv_lines() {
        let input = "Track Name,Artist Name\n\"Hello, Pt. 2\",\"Artist A\"\nDaft Punk - One More Time\nOnlyTitle\n";
        let seeds = parse_text_or_csv_lines(input);
        assert_eq!(seeds.len(), 3);
        assert_eq!(seeds[0].title, "Hello, Pt. 2");
        assert_eq!(seeds[0].artist, "Artist A");
        assert_eq!(seeds[1].artist, "Daft Punk");
        assert_eq!(seeds[1].title, "One More Time");
        assert_eq!(seeds[2].title, "OnlyTitle");
    }

    #[test]
    fn redirect_hop_validator_blocks_ssrf_and_allows_allowlisted_targets() {
        let base = Url::parse("https://open.spotify.com/playlist/123").unwrap();
        assert!(resolve_and_validate_redirect_url(&base, "http://127.0.0.1:8080/admin").is_err());
        assert!(resolve_and_validate_redirect_url(&base, "https://169.254.169.254/latest").is_err());
        assert!(resolve_and_validate_redirect_url(&base, "https://evil.example.com/p").is_err());
        assert!(resolve_and_validate_redirect_url(&base, "//127.0.0.1/secret").is_err());
        assert!(resolve_and_validate_redirect_url(&base, "/playlist/456").is_ok());
        assert!(
            resolve_and_validate_redirect_url(&base, "https://www.deezer.com/playlist/42").is_ok()
        );
    }

    #[test]
    fn imported_playlists_round_trip_and_preserve_oversized_file_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "motly_importer_bounds_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let store_path = imported_playlists_path(&cfg_path);

        // Missing file loads cleanly as an empty collection.
        assert!(load_imported_playlists(&cfg_path).unwrap().is_empty());

        let sample = Playlist {
            id: 9_000_000_000_000_000_123,
            title: "Imported Mix".to_string(),
            creator: "Imported · Spotify".to_string(),
            creator_id: None,
            is_album: false,
            track_count: 0,
            artwork_url: None,
            tracks: Vec::new(),
        };
        save_imported_playlists(&cfg_path, std::slice::from_ref(&sample)).unwrap();
        let loaded = load_imported_playlists(&cfg_path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, sample.id);

        // Attempting to save an oversized in-memory collection fails without clobbering disk.
        let huge_title = "x".repeat((MAX_IMPORTED_PLAYLISTS_BYTES as usize) + 64);
        let huge = Playlist {
            id: 9_000_000_000_000_000_124,
            title: huge_title,
            creator: "Imported".to_string(),
            creator_id: None,
            is_album: false,
            track_count: 0,
            artwork_url: None,
            tracks: Vec::new(),
        };
        assert!(save_imported_playlists(&cfg_path, &[huge]).is_err());
        let still_intact = load_imported_playlists(&cfg_path).unwrap();
        assert_eq!(still_intact.len(), 1);
        assert_eq!(still_intact[0].id, sample.id);

        // An existing oversized file on disk must NOT be treated as empty or overwritten.
        let oversized_len = (MAX_IMPORTED_PLAYLISTS_BYTES as usize) + 128;
        let oversized_bytes = vec![b' '; oversized_len];
        std::fs::write(&store_path, &oversized_bytes).unwrap();
        assert!(
            load_imported_playlists(&cfg_path).is_err(),
            "oversized existing collection must return Err rather than empty Vec"
        );
        assert!(
            save_imported_playlists(&cfg_path, std::slice::from_ref(&sample)).is_err(),
            "save_imported_playlists must refuse to overwrite an existing oversized collection"
        );
        assert_eq!(
            std::fs::metadata(&store_path).unwrap().len(),
            oversized_len as u64,
            "oversized collection on disk must be preserved intact"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
