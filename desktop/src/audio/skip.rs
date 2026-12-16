// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Unplayable track (Go+ / DRM / restricted stream) auto-skip classification and loop-safe
//! queue advancement shared identically by foreground [`crate::ui::MotlyApp`] and background
//! [`crate::audio::headless::HeadlessController`].

use crate::models::{RepeatMode, Track};

/// Hard upper bound on consecutive auto-skips in a single chain so an all-Go+ / all-unplayable
/// queue can never spin indefinitely even with huge playlists or `RepeatMode::All`.
pub const MAX_CONSECUTIVE_UNPLAYABLE_SKIPS: usize = 50;

/// Returns `true` when `error` represents an unplayable per-track failure (e.g. SoundCloud Go+
/// without a playable preview, DRM-only stream, geo/policy block, or 403/404/410) rather than
/// a user cancellation, local audio-device error, or transient network/offline transport failure.
pub fn is_unplayable_track_error(track: Option<&Track>, error: &str) -> bool {
    let lower = error.to_ascii_lowercase();

    // Never auto-skip when the load was intentionally aborted, when local audio output failed,
    // or when the error looks like a transient network/offline or server 5xx failure.
    const NON_SKIP_PATTERNS: &[&str] = &[
        "stream aborted",
        "audio output",
        "no output device",
        "output stream",
        "failed to open",
        "cpal",
        "error sending request",
        "timed out",
        "timeout",
        "dns error",
        "failed to lookup",
        "connection refused",
        "connection reset",
        "broken pipe",
        "network is unreachable",
        "unexpected eof",
        "http 500",
        "http 502",
        "http 503",
        "http 504",
        "status 500",
        "status 502",
        "status 503",
        "status 504",
        "http 429",
        "status 429",
        "too many requests",
    ];
    if NON_SKIP_PATTERNS.iter().any(|pat| lower.contains(pat)) {
        return false;
    }

    const UNPLAYABLE_PATTERNS: &[&str] = &[
        "requires go+",
        "go+",
        "widevine",
        "playready",
        "drm",
        "snipped",
        "no playable",
        "all transcodings failed",
        "skipped 30s preview",
        "not streamable",
        "geo",
        "blocked",
        "restricted",
        "http 403",
        "http 404",
        "http 410",
        "status 403",
        "status 404",
        "status 410",
        "403 forbidden",
        "404 not found",
    ];
    if UNPLAYABLE_PATTERNS.iter().any(|pat| lower.contains(pat)) {
        return true;
    }

    // If metadata already flagged the track as Go+ and the failure wasn't a network/device/abort
    // error, treat it as unplayable so shuffle/auto-advance moves on cleanly.
    track.is_some_and(|t| t.is_go_plus)
}

/// Computes the next queue index to try when auto-skipping an unplayable track, returning `None`
/// once the queue is exhausted or the loop-guard ceiling is reached.
///
/// Crucially, `RepeatMode::One` does **not** re-select the same broken index; instead it moves
/// forward (or stops at the end) without mutating the user's repeat setting.
pub fn next_skip_index(
    queue_len: usize,
    current_index: Option<usize>,
    repeat: RepeatMode,
    shuffle: bool,
    consecutive_skips: usize,
) -> Option<usize> {
    if queue_len <= 1 {
        return None;
    }
    let max_skips = queue_len
        .saturating_sub(1)
        .min(MAX_CONSECUTIVE_UNPLAYABLE_SKIPS);
    if consecutive_skips >= max_skips {
        return None;
    }
    match current_index {
        Some(i) if i + 1 < queue_len => Some(i + 1),
        Some(_) if repeat == RepeatMode::All || shuffle => Some(0),
        None => Some(0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(is_go_plus: bool) -> Track {
        Track {
            id: 42,
            title: "Locked Track".into(),
            artist: "Artist".into(),
            is_go_plus,
            ..Track::default()
        }
    }

    #[test]
    fn classifies_go_plus_and_drm_errors_as_unplayable() {
        let go_plus = sample_track(true);
        let normal = sample_track(false);
        assert!(is_unplayable_track_error(
            Some(&go_plus),
            "All transcodings failed (Full track requires Go+ or uses Widevine/PlayReady DRM and no playable preview was available)"
        ));
        assert!(is_unplayable_track_error(
            Some(&normal),
            "HTTP 403 Forbidden from media transcoding"
        ));
        assert!(is_unplayable_track_error(
            Some(&go_plus),
            "Track media unavailable"
        ));
    }

    #[test]
    fn excludes_abort_audio_device_and_offline_errors_even_for_go_plus() {
        let go_plus = sample_track(true);
        assert!(!is_unplayable_track_error(Some(&go_plus), "Stream aborted"));
        assert!(!is_unplayable_track_error(
            Some(&go_plus),
            "error sending request for url: dns error"
        ));
        assert!(!is_unplayable_track_error(
            Some(&go_plus),
            "Connection timed out"
        ));
        assert!(!is_unplayable_track_error(
            Some(&go_plus),
            "No audio output device available"
        ));
        assert!(!is_unplayable_track_error(
            Some(&go_plus),
            "HTTP 429 Too Many Requests"
        ));
        assert!(!is_unplayable_track_error(
            Some(&go_plus),
            "HTTP 503 Service Unavailable"
        ));
    }

    #[test]
    fn next_skip_index_terminates_on_all_unplayable_queue() {
        // 3-track queue with RepeatMode::All & shuffle: can skip at most 2 times (visiting all 3)
        assert_eq!(next_skip_index(3, Some(0), RepeatMode::All, true, 0), Some(1));
        assert_eq!(next_skip_index(3, Some(1), RepeatMode::All, true, 1), Some(2));
        assert_eq!(next_skip_index(3, Some(2), RepeatMode::All, true, 2), None);

        // RepeatMode::One advances past the broken track instead of looping on index 0
        assert_eq!(next_skip_index(3, Some(0), RepeatMode::One, false, 0), Some(1));
        assert_eq!(next_skip_index(3, Some(2), RepeatMode::One, false, 0), None);

        // Single-track or empty queues never skip
        assert_eq!(next_skip_index(0, None, RepeatMode::All, true, 0), None);
        assert_eq!(next_skip_index(1, Some(0), RepeatMode::All, true, 0), None);
    }

    #[test]
    fn next_skip_index_enforces_hard_cap_on_large_queues() {
        assert_eq!(
            next_skip_index(500, Some(49), RepeatMode::All, true, MAX_CONSECUTIVE_UNPLAYABLE_SKIPS - 1),
            Some(50)
        );
        assert_eq!(
            next_skip_index(500, Some(50), RepeatMode::All, true, MAX_CONSECUTIVE_UNPLAYABLE_SKIPS),
            None
        );
    }
}
