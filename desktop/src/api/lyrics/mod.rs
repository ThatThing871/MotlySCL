// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Smart modular multi-source synced, word/syllable karaoke, and plain lyrics engine:
//! - **Default sources**:
//!   1. **LRCLIB v2** (`https://lrclib.net`: `/api/get`, `/api/v2/search`, `/api/get/{id}` with
//!      zero-dep `lyricsfile` YAML word/syllable sync)
//!   2. **NetEase Cloud Music** (`https://music.163.com`: word-timed `YRC` + `LRC`)
//!   3. **Lyrist** (`https://lyrist.vercel.app`) & **Lyrics.ovh** (`https://api.lyrics.ovh`)
//!      plain fallbacks
//! - **Optional opt-in source (OFF by default in Settings → Lyrics)**:
//!   - **LyricsPlus (KPOE)** (`https://lyricsplus.binimum.org` or user-configured HTTPS-only
//!     public mirror): syllable-timed karaoke + background vocals (`is_background`) + duet (`singer`).
//!
//! All requests run over the isolated neutral `no_redirect_http` client (HTTPS-only, zero
//! redirects, zero SoundCloud auth headers), `<= 4s` per-request timeout, `<= 512 KiB` cap,
//! per-provider Circuit Breakers, and a 0-RAM-at-rest disk cache (`lyrics_cache/`).

mod breaker;
mod cache;
mod engine;
mod normalize;
mod parsers;
mod providers;
mod url_guard;

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use breaker::{reset_circuit_breakers, reset_provider, LyricsProviderId};
pub use cache::{
    clear_lyrics_cache_dir, lyrics_cache_stats, quiesce_and_drain_lyrics_cache_writes,
};
pub use engine::fetch_lyrics_for_track_with_options;
pub use url_guard::{validate_lyricsplus_mirror_url, DEFAULT_LYRICSPLUS_MIRROR};

pub(crate) const MAX_LYRICS_BYTES: usize = 512 * 1024;
pub(crate) const SOURCE_TIMEOUT: Duration = Duration::from_secs(4);
/// Aggregate wall-clock budget across staggered lyrics resolution.
pub const TOTAL_LYRICS_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const LYRICS_USER_AGENT: &str = concat!(
    "MotlySCL/",
    env!("CARGO_PKG_VERSION"),
    " (https://motlysuana.org)"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncPrecision {
    #[default]
    Plain = 0,
    Line = 1,
    Word = 2,
    Syllable = 3,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricWord {
    pub time_secs: f64,
    pub duration_secs: f64,
    pub text: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_secs: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_secs: Option<f64>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<LyricWord>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub singer: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackLyrics {
    pub track_id: u64,
    #[serde(default)]
    pub synced: Vec<LyricLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain: Option<String>,
    #[serde(default)]
    pub instrumental: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub precision: SyncPrecision,
}

impl TrackLyrics {
    /// Returns true if this track contains lines attributed to at least two distinct duet voices.
    pub fn has_duet(&self) -> bool {
        let mut saw_1 = false;
        let mut saw_2 = false;
        for line in &self.synced {
            match line.singer {
                Some(1) => saw_1 = true,
                Some(2) => saw_2 = true,
                _ => {}
            }
            if saw_1 && saw_2 {
                return true;
            }
        }
        false
    }
}

/// Compact current + next lyric snippet used by the floating Miniplayer (0 allocations).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveLyricSnippet<'a> {
    pub current: &'a str,
    pub next: Option<&'a str>,
    /// Seconds until the next synced line boundary (used for low-FPS repaint scheduling).
    pub next_change_secs: Option<f64>,
}

/// Resolves the active lyric line and upcoming line for `playback_pos_secs` + `sync_offset_secs`
/// without heap allocations.
///
/// - Positive `sync_offset_secs` shifts lyrics earlier; negative shifts lyrics later (kept unclamped
///   below `0.0` so early negative-offset intros wait for the real lyric entry time instead of
///   triggering line 1 prematurely or miscomputing `next_change_secs`).
/// - `next_change_secs` is returned as a playback-time delta `(next_lyric_time - sync_offset) -
///   playback_pos == next_lyric_time - lyric_pos`.
/// - Skips empty lines and background vocal lines (unless all lines are background).
/// - Shows `"♪"` with the upcoming first line during intros or long instrumental gaps (> 3s).
/// - Falls back to the first 1-2 non-empty lines for plain (unsynced) lyrics.
pub fn resolve_active_lyric_pair(
    lyrics: &TrackLyrics,
    playback_pos_secs: f64,
    sync_offset_secs: f64,
) -> Option<ActiveLyricSnippet<'_>> {
    if lyrics.instrumental {
        return None;
    }

    if !lyrics.synced.is_empty() {
        let base_pos = if playback_pos_secs.is_finite() {
            playback_pos_secs.max(0.0)
        } else {
            0.0
        };
        let offset = if sync_offset_secs.is_finite() {
            sync_offset_secs.clamp(-30.0, 30.0)
        } else {
            0.0
        };
        // Keep `lyric_pos` unclamped when negative so negative offsets at track start delay
        // line 1 accurately and yield the exact playback-time delta until the next boundary.
        let lyric_pos = base_pos + offset;
        let has_primary = lyrics
            .synced
            .iter()
            .any(|l| !l.is_background && !l.text.trim().is_empty());
        let is_eligible = |l: &&LyricLine| -> bool {
            let text_ok = !l.text.trim().is_empty();
            if has_primary {
                !l.is_background && text_ok
            } else {
                text_ok
            }
        };

        let mut last_active: Option<&LyricLine> = None;
        let mut next_line: Option<&LyricLine> = None;
        for line in lyrics.synced.iter().filter(|l| is_eligible(l)) {
            if line.time_secs <= lyric_pos + 0.08 {
                last_active = Some(line);
            } else {
                next_line = Some(line);
                break;
            }
        }

        let next_text = next_line.map(|l| l.text.trim());
        let next_change = next_line.map(|l| (l.time_secs - lyric_pos).max(0.05));

        return match last_active {
            None => next_text.map(|first| ActiveLyricSnippet {
                current: "♪",
                next: Some(first),
                next_change_secs: next_change,
            }),
            Some(cur) => {
                let interlude_at = cur.end_secs.map(|end| end + 3.0);
                let in_interlude = interlude_at.is_some_and(|t| lyric_pos > t) && next_text.is_some();
                let next_change = match (next_line, interlude_at) {
                    (Some(l), Some(t)) if !in_interlude && t < l.time_secs => {
                        Some((t - lyric_pos).max(0.05))
                    }
                    _ => next_change,
                };
                if in_interlude {
                    Some(ActiveLyricSnippet {
                        current: "♪",
                        next: next_text,
                        next_change_secs: next_change,
                    })
                } else {
                    Some(ActiveLyricSnippet {
                        current: cur.text.trim(),
                        next: next_text,
                        next_change_secs: next_change,
                    })
                }
            }
        };
    }

    let plain = lyrics.plain.as_deref()?;
    let mut lines = plain.lines().map(str::trim).filter(|s| !s.is_empty());
    let first = lines.next()?;
    let second = lines.next();
    Some(ActiveLyricSnippet {
        current: first,
        next: second,
        next_change_secs: None,
    })
}

#[cfg(test)]
mod snippet_tests {
    use super::*;

    fn line(time_secs: f64, end_secs: Option<f64>, text: &str, bg: bool) -> LyricLine {
        LyricLine {
            time_secs,
            end_secs,
            text: text.to_string(),
            words: Vec::new(),
            is_background: bg,
            singer: None,
        }
    }

    #[test]
    fn resolve_active_lyric_pair_handles_intro_active_interlude_bg_and_plain() {
        let synced = TrackLyrics {
            track_id: 1,
            synced: vec![
                line(10.0, Some(13.0), "First line", false),
                line(11.0, Some(12.5), "(ooh backing)", true),
                line(20.0, Some(24.0), "Second line", false),
                line(25.0, None, "Final line", false),
            ],
            plain: None,
            instrumental: false,
            source: Some("lrclib".to_string()),
            precision: SyncPrecision::Line,
        };

        // Pre-intro shows music note + upcoming first line.
        let intro = resolve_active_lyric_pair(&synced, 2.0, 0.0).expect("intro snippet");
        assert_eq!(intro.current, "♪");
        assert_eq!(intro.next, Some("First line"));
        assert!((intro.next_change_secs.unwrap() - 8.0).abs() < 0.01);

        // Positive offset (+5s at pos=6s -> lyric_pos=11s): line 1 active, interlude at 16s is 5s away.
        let pos_off = resolve_active_lyric_pair(&synced, 6.0, 5.0).expect("positive offset");
        assert_eq!(pos_off.current, "First line");
        assert_eq!(pos_off.next, Some("Second line"));
        assert!((pos_off.next_change_secs.unwrap() - 5.0).abs() < 0.01);

        // Negative offset (-5s at pos=2s -> lyric_pos=-3s): remains in intro and waits 13s for 10s line.
        let neg_off = resolve_active_lyric_pair(&synced, 2.0, -5.0).expect("negative offset");
        assert_eq!(neg_off.current, "♪");
        assert_eq!(neg_off.next, Some("First line"));
        assert!((neg_off.next_change_secs.unwrap() - 13.0).abs() < 0.01);

        // Negative offset with a line starting at 0.0s must NOT trigger early at pos=2.0s when offset=-5.0s.
        let zero_start = TrackLyrics {
            track_id: 9,
            synced: vec![line(0.0, Some(4.0), "Immediate opener", false)],
            plain: None,
            instrumental: false,
            source: Some("lrclib".to_string()),
            precision: SyncPrecision::Line,
        };
        let delayed = resolve_active_lyric_pair(&zero_start, 2.0, -5.0).expect("delayed opener");
        assert_eq!(delayed.current, "♪");
        assert_eq!(delayed.next, Some("Immediate opener"));
        assert!((delayed.next_change_secs.unwrap() - 3.0).abs() < 0.01);

        // Active line skips background vocal, previews Second line, and schedules repaint at
        // the interlude threshold (`end_secs + 3.0 = 16.0s`, i.e. 4.5s from `pos = 11.5s`).
        let active = resolve_active_lyric_pair(&synced, 11.5, 0.0).expect("active snippet");
        assert_eq!(active.current, "First line");
        assert_eq!(active.next, Some("Second line"));
        assert!((active.next_change_secs.unwrap() - 4.5).abs() < 0.01);

        // Long gap (> 3s after end_secs=13.0) falls back to interlude note + next line.
        let interlude = resolve_active_lyric_pair(&synced, 17.5, 0.0).expect("interlude snippet");
        assert_eq!(interlude.current, "♪");
        assert_eq!(interlude.next, Some("Second line"));

        // Final line has no next line.
        let tail = resolve_active_lyric_pair(&synced, 30.0, 0.0).expect("tail snippet");
        assert_eq!(tail.current, "Final line");
        assert_eq!(tail.next, None);
        assert_eq!(tail.next_change_secs, None);

        // Plain lyrics fallback shows first two non-empty lines with no rapid timer.
        let plain = TrackLyrics {
            track_id: 2,
            synced: Vec::new(),
            plain: Some("\n  Verse 1  \n\n  Verse 2\nVerse 3".to_string()),
            instrumental: false,
            source: Some("lyrist".to_string()),
            precision: SyncPrecision::Plain,
        };
        let p = resolve_active_lyric_pair(&plain, 5.0, 0.0).expect("plain snippet");
        assert_eq!(p.current, "Verse 1");
        assert_eq!(p.next, Some("Verse 2"));
        assert_eq!(p.next_change_secs, None);

        // Instrumental returns None.
        let inst = TrackLyrics {
            track_id: 3,
            synced: Vec::new(),
            plain: None,
            instrumental: true,
            source: None,
            precision: SyncPrecision::Plain,
        };
        assert!(resolve_active_lyric_pair(&inst, 1.0, 0.0).is_none());
    }
}

#[derive(Debug, Clone, Default)]
pub struct LyricsLookupOptions {
    pub enable_lyricsplus: bool,
    pub lyricsplus_mirror: Option<String>,
    pub cache_dir: Option<PathBuf>,
    pub bypass_negative_cache: bool,
    pub write_epoch: Option<(Arc<AtomicU64>, u64)>,
}
