// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Smart Staggered Hedged Race coordinator for lyrics resolution.
//!
//! Minimizes latency, socket bursts, and RAM:
//! 1. Checks the 0-RAM disk cache first (`~0.3ms` hit, zero network).
//! 2. Queries the highest-priority source first (LRCLIB v2 by default, or opt-in LyricsPlus).
//! 3. Only hedges secondary sources (`NetEase` / `LRCLIB v2`) if the primary has not returned
//!    a tight `Word`/`Syllable` match within `350ms`.
//! 4. Cancels remaining in-flight futures immediately once a tight `Word`/`Syllable` match arrives,
//!    applies the `1.2s` word-upgrade grace window STRICTLY when a usable synced result already
//!    exists (never prematurely cutting a running lookup after a miss), and never negative-caches
//!    transient network/provider unavailability.

use std::future::Future;
use std::time::Duration;

use reqwest::Client;

use super::cache::{lookup_cached_lyrics, save_cached_lyrics, CacheLookup};
use super::normalize::{detect_version_flags, extract_artist_title_pairs};
use super::providers::{
    try_lrclib, try_lyricsplus, try_netease, try_plain_fallbacks, LrclibResult, ProviderResult,
    ScoredLyrics,
};
use super::url_guard::{validate_lyricsplus_mirror_url, DEFAULT_LYRICSPLUS_MIRROR};
use super::{LyricsLookupOptions, SyncPrecision, TrackLyrics};

const STAGGER_HEDGE_DELAY: Duration = Duration::from_millis(350);
const WORD_UPGRADE_GRACE: Duration = Duration::from_millis(1200);

fn is_tight_word_match(cand: &ScoredLyrics) -> bool {
    let fits_track = cand.title_sim >= 0.65
        && cand.text_score >= 45.0
        && cand.score >= 145.0
        && cand.dur_diff.is_none_or(|d| d <= 3.5);
    if cand.lyrics.instrumental {
        return fits_track;
    }
    cand.lyrics.precision >= SyncPrecision::Word && fits_track
}

fn pick_better(a: Option<ScoredLyrics>, b: Option<ScoredLyrics>) -> Option<ScoredLyrics> {
    match (a, b) {
        (Some(x), Some(y)) => {
            let x_word =
                x.lyrics.precision >= SyncPrecision::Word && x.dur_diff.is_none_or(|d| d <= 5.0);
            let y_word =
                y.lyrics.precision >= SyncPrecision::Word && y.dur_diff.is_none_or(|d| d <= 5.0);
            match (x_word, y_word) {
                (true, false) if x.score + 20.0 >= y.score => Some(x),
                (false, true) if y.score + 20.0 >= x.score => Some(y),
                _ => {
                    if y.score > x.score {
                        Some(y)
                    } else {
                        Some(x)
                    }
                }
            }
        }
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Awaits `secondary` bounded by `grace` ONLY when `already_has_synced` is true;
/// otherwise awaits `secondary` without an artificial early cutoff so a fast miss/open-breaker
/// on one provider never cancels a healthy in-flight provider.
async fn await_upgrade_or_full<T, F>(already_has_synced: bool, grace: Duration, secondary: F) -> T
where
    T: Default,
    F: Future<Output = T>,
{
    if already_has_synced {
        tokio::time::timeout(grace, secondary)
            .await
            .unwrap_or_default()
    } else {
        secondary.await
    }
}

struct LookupCtx<'a> {
    track_id: u64,
    pairs: &'a [(String, String)],
    raw_title: &'a str,
    raw_artist: &'a str,
    target_ver_flags: u16,
    duration_secs: f64,
    duration_param: u64,
}

#[derive(Default)]
struct SyncedRaceOutcome {
    synced: Option<ScoredLyrics>,
    plain: Option<TrackLyrics>,
    had_transient_error: bool,
}

async fn race_default_lrclib_and_netease(http: &Client, ctx: &LookupCtx<'_>) -> SyncedRaceOutcome {
    let lrclib_fut = try_lrclib(
        http,
        ctx.track_id,
        ctx.pairs,
        ctx.raw_title,
        ctx.raw_artist,
        ctx.target_ver_flags,
        ctx.duration_secs,
        ctx.duration_param,
    );
    tokio::pin!(lrclib_fut);

    let first_phase: Option<LrclibResult> = tokio::select! {
        res = &mut lrclib_fut => Some(res),
        _ = tokio::time::sleep(STAGGER_HEDGE_DELAY) => None,
    };

    if let Some(lrc) = first_phase {
        if lrc.synced.as_ref().is_some_and(is_tight_word_match) {
            return SyncedRaceOutcome {
                synced: lrc.synced,
                plain: lrc.plain,
                had_transient_error: lrc.had_transient_error,
            };
        }
        let ne = await_upgrade_or_full(
            lrc.synced.is_some(),
            WORD_UPGRADE_GRACE,
            try_netease(
                http,
                ctx.track_id,
                ctx.pairs,
                ctx.target_ver_flags,
                ctx.duration_secs,
            ),
        )
        .await;
        return SyncedRaceOutcome {
            synced: pick_better(lrc.synced, ne.synced),
            plain: lrc.plain,
            had_transient_error: lrc.had_transient_error || ne.had_transient_error,
        };
    }

    // LRCLIB took >350ms -> hedge NetEase concurrently!
    let netease_fut = try_netease(
        http,
        ctx.track_id,
        ctx.pairs,
        ctx.target_ver_flags,
        ctx.duration_secs,
    );
    tokio::pin!(netease_fut);

    tokio::select! {
        lrc = &mut lrclib_fut => {
            if lrc.synced.as_ref().is_some_and(is_tight_word_match) {
                return SyncedRaceOutcome {
                    synced: lrc.synced,
                    plain: lrc.plain,
                    had_transient_error: lrc.had_transient_error,
                };
            }
            let ne = await_upgrade_or_full(
                lrc.synced.is_some(),
                WORD_UPGRADE_GRACE,
                &mut netease_fut,
            )
            .await;
            SyncedRaceOutcome {
                synced: pick_better(lrc.synced, ne.synced),
                plain: lrc.plain,
                had_transient_error: lrc.had_transient_error || ne.had_transient_error,
            }
        }
        ne = &mut netease_fut => {
            if ne.synced.as_ref().is_some_and(is_tight_word_match) {
                return SyncedRaceOutcome {
                    synced: ne.synced,
                    plain: None,
                    had_transient_error: ne.had_transient_error,
                };
            }
            let lrc = await_upgrade_or_full(
                ne.synced.is_some(),
                WORD_UPGRADE_GRACE,
                &mut lrclib_fut,
            )
            .await;
            SyncedRaceOutcome {
                synced: pick_better(lrc.synced, ne.synced),
                plain: lrc.plain,
                had_transient_error: ne.had_transient_error || lrc.had_transient_error,
            }
        }
    }
}

async fn race_with_opt_in_lyricsplus(
    http: &Client,
    ctx: &LookupCtx<'_>,
    mirror_override: Option<&str>,
) -> SyncedRaceOutcome {
    let lp_fut = try_lyricsplus(
        http,
        ctx.track_id,
        ctx.pairs,
        ctx.target_ver_flags,
        ctx.duration_secs,
        ctx.duration_param,
        mirror_override,
    );
    tokio::pin!(lp_fut);

    let early_lp: Option<ProviderResult> = tokio::select! {
        res = &mut lp_fut => Some(res),
        _ = tokio::time::sleep(STAGGER_HEDGE_DELAY) => None,
    };

    if let Some(lp) = early_lp {
        if lp.synced.as_ref().is_some_and(is_tight_word_match) {
            return SyncedRaceOutcome {
                synced: lp.synced,
                plain: None,
                had_transient_error: lp.had_transient_error,
            };
        }
        // Bound default upgrade attempt when LyricsPlus already returned usable synced lyrics
        // so slow fallback chains never discard the LyricsPlus hit on outer timeout.
        let def = await_upgrade_or_full(
            lp.synced.is_some(),
            WORD_UPGRADE_GRACE,
            race_default_lrclib_and_netease(http, ctx),
        )
        .await;
        return SyncedRaceOutcome {
            synced: pick_better(lp.synced, def.synced),
            plain: def.plain,
            had_transient_error: lp.had_transient_error || def.had_transient_error,
        };
    }

    // LyricsPlus took >350ms -> hedge LRCLIB + NetEase alongside the still-running LyricsPlus.
    let fallback_fut = race_default_lrclib_and_netease(http, ctx);
    tokio::pin!(fallback_fut);

    tokio::select! {
        lp = &mut lp_fut => {
            if lp.synced.as_ref().is_some_and(is_tight_word_match) {
                return SyncedRaceOutcome {
                    synced: lp.synced,
                    plain: None,
                    had_transient_error: lp.had_transient_error,
                };
            }
            let def = await_upgrade_or_full(
                lp.synced.is_some(),
                WORD_UPGRADE_GRACE,
                &mut fallback_fut,
            )
            .await;
            SyncedRaceOutcome {
                synced: pick_better(lp.synced, def.synced),
                plain: def.plain,
                had_transient_error: lp.had_transient_error || def.had_transient_error,
            }
        }
        def = &mut fallback_fut => {
            if def.synced.as_ref().is_some_and(is_tight_word_match) {
                return def;
            }
            let lp = await_upgrade_or_full(
                def.synced.is_some(),
                WORD_UPGRADE_GRACE,
                &mut lp_fut,
            )
            .await;
            SyncedRaceOutcome {
                synced: pick_better(lp.synced, def.synced),
                plain: def.plain,
                had_transient_error: def.had_transient_error || lp.had_transient_error,
            }
        }
    }
}

fn normalized_active_mirror(opts: &LyricsLookupOptions) -> Option<String> {
    if !opts.enable_lyricsplus {
        return None;
    }
    let raw = opts
        .lyricsplus_mirror
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_LYRICSPLUS_MIRROR);
    validate_lyricsplus_mirror_url(raw).ok()
}

fn should_persist_cache_entry(resolved: &Option<TrackLyrics>, had_transient_error: bool) -> bool {
    resolved.is_some() || !had_transient_error
}

/// Fetches synced, word/syllable-timed karaoke, or plain lyrics using the Smart Staggered
/// Hedged Race engine, optional disk cache, and neutral no-redirect HTTPS client.
pub async fn fetch_lyrics_for_track_with_options(
    no_redirect_http: &Client,
    track_id: u64,
    title: &str,
    artist: &str,
    duration_secs: f64,
    opts: LyricsLookupOptions,
) -> Result<TrackLyrics, String> {
    let active_mirror = normalized_active_mirror(&opts);

    // Step 0: 0-RAM Disk Cache lookup on blocking pool (~0.3ms).
    if let Some(ref cache_dir) = opts.cache_dir {
        let dir = cache_dir.clone();
        let t = title.to_string();
        let a = artist.to_string();
        let enable_lp = opts.enable_lyricsplus;
        let mirror_key = active_mirror.clone();
        let bypass_neg = opts.bypass_negative_cache;
        if let Ok(lookup) = tokio::task::spawn_blocking(move || {
            lookup_cached_lyrics(
                &dir,
                track_id,
                &t,
                &a,
                duration_secs,
                enable_lp,
                mirror_key.as_deref(),
                bypass_neg,
            )
        })
        .await
        {
            match lookup {
                CacheLookup::Hit(lyrics) => return Ok(lyrics),
                CacheLookup::NegativeHit => {
                    return Err("No lyrics found for this track".to_string());
                }
                CacheLookup::Miss => {}
            }
        }
    }

    let pairs = extract_artist_title_pairs(title, artist);
    let target_ver_flags = detect_version_flags(title);
    let duration_param = if duration_secs.is_finite() && duration_secs > 1.0 {
        duration_secs.round().clamp(1.0, 86_400.0) as u64
    } else {
        180
    };
    let lookup_ctx = LookupCtx {
        track_id,
        pairs: &pairs,
        raw_title: title,
        raw_artist: artist,
        target_ver_flags,
        duration_secs,
        duration_param,
    };

    // Step 1-2: Smart Staggered Hedged Race across synced/word-timed providers.
    let synced_outcome = if opts.enable_lyricsplus {
        race_with_opt_in_lyricsplus(
            no_redirect_http,
            &lookup_ctx,
            opts.lyricsplus_mirror.as_deref(),
        )
        .await
    } else {
        race_default_lrclib_and_netease(no_redirect_http, &lookup_ctx).await
    };

    let mut had_transient_error = synced_outcome.had_transient_error;
    let resolved: Option<TrackLyrics> = if let Some(best) = synced_outcome.synced {
        Some(best.lyrics)
    } else if let Some(plain_lrc) = synced_outcome.plain {
        Some(plain_lrc)
    } else {
        // Step 3: Plain-text fallback chain (Lyrist -> Lyrics.ovh).
        let plain_res = try_plain_fallbacks(
            no_redirect_http,
            track_id,
            &pairs,
            target_ver_flags,
            duration_secs,
        )
        .await;
        had_transient_error |= plain_res.had_transient_error;
        plain_res.plain
    };

    // Step 4: Non-blocking disk cache persist — never negative-cache transient outages.
    if should_persist_cache_entry(&resolved, had_transient_error) {
        if let Some(cache_dir) = opts.cache_dir {
            let to_save = resolved.clone();
            let t = title.to_string();
            let a = artist.to_string();
            let used_lp = opts.enable_lyricsplus;
            let mirror_key = active_mirror;
            let epoch = opts.write_epoch;
            tokio::task::spawn_blocking(move || {
                let epoch_pair = epoch.as_ref().map(|(arc, exp)| (arc.as_ref(), *exp));
                save_cached_lyrics(
                    &cache_dir,
                    track_id,
                    &t,
                    &a,
                    duration_secs,
                    used_lp,
                    mirror_key.as_deref(),
                    to_save.as_ref(),
                    epoch_pair,
                );
            });
        }
    }

    resolved.ok_or_else(|| "No lyrics found for this track".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::lyrics::LyricLine;

    fn sample_scored(
        precision: SyncPrecision,
        score: f64,
        text_score: f64,
        title_sim: f64,
        dur_diff: Option<f64>,
    ) -> ScoredLyrics {
        ScoredLyrics {
            lyrics: TrackLyrics {
                track_id: 1,
                synced: vec![LyricLine {
                    time_secs: 1.0,
                    end_secs: Some(3.0),
                    text: "Hi".to_string(),
                    words: Vec::new(),
                    is_background: false,
                    singer: None,
                }],
                plain: None,
                instrumental: false,
                source: Some("Test".to_string()),
                precision,
            },
            score,
            text_score,
            title_sim,
            dur_diff,
        }
    }

    #[test]
    fn pick_better_prefers_word_sync_over_similarly_scored_line_sync() {
        let line_hit = sample_scored(SyncPrecision::Line, 175.0, 80.0, 0.9, Some(1.0));
        let word_hit = sample_scored(SyncPrecision::Word, 165.0, 80.0, 0.9, Some(1.5));
        let winner = pick_better(Some(line_hit), Some(word_hit)).expect("winner");
        assert_eq!(winner.lyrics.precision, SyncPrecision::Word);
    }

    #[test]
    fn tight_word_match_requires_text_affinity_and_duration_fit() {
        assert!(is_tight_word_match(&sample_scored(
            SyncPrecision::Syllable,
            160.0,
            75.0,
            0.85,
            Some(1.0)
        )));
        // Duration-only or artist-only match (`title_sim == 0.0`) MUST NOT short-circuit
        // even when `text_score >= 45.0` and `score >= 145.0`.
        assert!(!is_tight_word_match(&sample_scored(
            SyncPrecision::Syllable,
            185.0,
            80.0,
            0.0,
            Some(0.0)
        )));
        assert!(!is_tight_word_match(&sample_scored(
            SyncPrecision::Line,
            190.0,
            90.0,
            1.0,
            Some(0.5)
        )));
        assert!(!is_tight_word_match(&sample_scored(
            SyncPrecision::Word,
            160.0,
            80.0,
            1.0,
            Some(8.0)
        )));

        let mut wrong_inst = sample_scored(SyncPrecision::Plain, 70.0, 40.0, 0.8, Some(30.0));
        wrong_inst.lyrics.instrumental = true;
        assert!(!is_tight_word_match(&wrong_inst));

        let mut tight_inst = sample_scored(SyncPrecision::Plain, 165.0, 80.0, 0.9, Some(1.0));
        tight_inst.lyrics.instrumental = true;
        assert!(is_tight_word_match(&tight_inst));
    }

    #[test]
    fn transient_outages_are_never_negative_cached() {
        assert!(!should_persist_cache_entry(&None, true));
        assert!(should_persist_cache_entry(&None, false));
        let found = Some(sample_scored(SyncPrecision::Line, 150.0, 80.0, 0.9, Some(0.5)).lyrics);
        assert!(should_persist_cache_entry(&found, true));
    }

    #[tokio::test]
    async fn grace_window_applies_only_when_a_usable_hit_already_exists() {
        // When the completed side missed (`already_has_synced == false`), a slow secondary
        // future MUST NOT be cut short by the grace duration.
        let full = await_upgrade_or_full(false, Duration::from_millis(15), async {
            tokio::time::sleep(Duration::from_millis(45)).await;
            42u32
        })
        .await;
        assert_eq!(full, 42);

        // When a usable hit already exists (`already_has_synced == true`), slow upgrades are bounded.
        let bounded = await_upgrade_or_full(true, Duration::from_millis(15), async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            42u32
        })
        .await;
        assert_eq!(bounded, 0);
    }
}
