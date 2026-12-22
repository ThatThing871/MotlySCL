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

#[derive(Debug, Clone, Default)]
pub struct LyricsLookupOptions {
    pub enable_lyricsplus: bool,
    pub lyricsplus_mirror: Option<String>,
    pub cache_dir: Option<PathBuf>,
    pub bypass_negative_cache: bool,
    pub write_epoch: Option<(Arc<AtomicU64>, u64)>,
}
