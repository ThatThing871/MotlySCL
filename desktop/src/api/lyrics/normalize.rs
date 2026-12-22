// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! SoundCloud metadata cleaning, Unicode NFC token normalization, edition detection,
//! and multi-axis lyrics candidate scoring.

use unicode_normalization::UnicodeNormalization;

use super::SyncPrecision;

const VER_REMIX: u16 = 1 << 0;
const VER_LIVE: u16 = 1 << 1;
const VER_ACOUSTIC: u16 = 1 << 2;
const VER_SPED_UP: u16 = 1 << 3;
const VER_SLOWED: u16 = 1 << 4;
const VER_INSTRUMENTAL: u16 = 1 << 5;
const VER_COVER: u16 = 1 << 6;

/// Matches `phrase` (already lowercase ASCII) strictly on alphanumeric word boundaries so
/// substrings like `"alive"`, `"discover"`, or `"backflip"` never false-trigger `"live"`,
/// `"cover"`, or `"flip"`.
fn contains_word_phrase(lower: &str, phrase: &str) -> bool {
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find(phrase) {
        let idx = start + rel;
        let end = idx + phrase.len();
        let before_ok = lower[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        let step = lower[idx..].chars().next().map_or(1, char::len_utf8);
        start = idx + step;
    }
    false
}

/// Detects musical edition/version markers from raw track titles BEFORE bracket stripping
/// so candidate scoring penalizes mismatches (e.g. Live/Remix/Sped-Up vs Studio) without
/// ever penalizing a user legitimately playing a Live or Remix track.
pub fn detect_version_flags(raw: &str) -> u16 {
    let lower = raw.to_lowercase();
    let mut flags = 0u16;
    if ["remix", "bootleg", "mashup", "vip mix", "club mix", "flip"]
        .iter()
        .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_REMIX;
    }
    if ["live", "concert", "unplugged", "tiny desk", "in session"]
        .iter()
        .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_LIVE;
    }
    if ["acoustic", "stripped", "piano ver", "piano version"]
        .iter()
        .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_ACOUSTIC;
    }
    if [
        "sped up",
        "speed up",
        "nightcore",
        "fast ver",
        "fast version",
    ]
    .iter()
    .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_SPED_UP;
    }
    if ["slowed", "reverb", "chopped", "screwed"]
        .iter()
        .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_SLOWED;
    }
    if ["instrumental", "karaoke", "off vocal"]
        .iter()
        .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_INSTRUMENTAL;
    }
    if ["cover", "tribute"]
        .iter()
        .any(|k| contains_word_phrase(&lower, k))
    {
        flags |= VER_COVER;
    }
    flags
}

fn decode_basic_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn strip_brackets(raw: &str) -> String {
    let mut s = decode_basic_entities(raw);
    // Always advance past `close.len_utf8()` so multi-byte closing delimiters never panic.
    for (open, close) in [('(', ')'), ('[', ']'), ('【', '】'), ('「', '」')] {
        while let Some(i) = s.find(open) {
            if let Some(j) = s[i..].find(close) {
                s.replace_range(i..(i + j + close.len_utf8()), " ");
            } else {
                break;
            }
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_ascii_marker_ci(s: &str, marker_lower: &str) -> Option<usize> {
    let m = marker_lower.as_bytes();
    for (idx, _) in s.char_indices() {
        let Some(slice) = s.as_bytes().get(idx..idx + m.len()) else {
            break;
        };
        if slice.eq_ignore_ascii_case(m) {
            return Some(idx);
        }
    }
    None
}

/// Strips trailing SoundCloud uploader noise (`prod. X`, `ft. Y`, `| Official Audio`, `@handle`,
/// `free dl`, `hq/hd/4k`) so exact matching succeeds far more often.
pub fn strip_soundcloud_noise(raw: &str) -> String {
    let mut s = strip_brackets(raw);
    if let Some((before_pipe, _)) = s.split_once('|') {
        if !before_pipe.trim().is_empty() {
            s = before_pipe.trim().to_string();
        }
    }
    for marker in [
        " prod.",
        " prod by ",
        " feat.",
        " feat ",
        " ft.",
        " ft ",
        " official audio",
        " official music video",
        " official video",
        " official lyric",
        " lyric video",
        " free dl",
        " free download",
    ] {
        if let Some(idx) = find_ascii_marker_ci(&s, marker) {
            if idx > 1 {
                s.truncate(idx);
                break;
            }
        }
    }
    let cleaned = s
        .split_whitespace()
        .filter(|tok| {
            let tl = tok.to_ascii_lowercase();
            !tok.starts_with('@')
                && !matches!(
                    tl.as_str(),
                    "hq" | "hd" | "4k" | "mv" | "lyrics" | "lyric" | "audio"
                )
        })
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        cleaned
    }
}

/// Cleans SoundCloud-style noise from track titles (brackets, "(Official Audio)", "prod. ...", etc.).
fn clean_title(raw: &str) -> String {
    let mut s = strip_soundcloud_noise(raw);
    if let Some((_, right)) = s.split_once(" - ") {
        if !right.trim().is_empty() {
            s = right.to_string();
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_primary_artist(raw: &str) -> String {
    let base = strip_soundcloud_noise(raw);
    for sep in [" & ", ", ", " x ", " X "] {
        if let Some((first, _)) = base.split_once(sep) {
            let trimmed = first.trim();
            if trimmed.chars().count() >= 2 {
                return trimmed.to_string();
            }
        }
    }
    base
}

/// Extracts ordered `(artist, title)` lookup candidates for SoundCloud tracks, where the
/// real artist is often embedded in the title (`"Artist - Song (Official Audio)"`) while
/// `track.artist` is a re-uploader channel name.
pub fn extract_artist_title_pairs(raw_title: &str, raw_artist: &str) -> Vec<(String, String)> {
    let stripped = strip_soundcloud_noise(raw_title);
    let cleaned = clean_title(raw_title);
    let artist_clean = strip_soundcloud_noise(raw_artist);
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(3);

    if let Some((left, right)) = stripped.split_once(" - ") {
        let emb_artist = left.trim();
        let emb_title = right.trim();
        if !emb_artist.is_empty() && !emb_title.is_empty() {
            pairs.push((emb_artist.to_string(), emb_title.to_string()));
        }
    }

    let q_title = if cleaned.is_empty() {
        raw_title.trim().to_string()
    } else {
        cleaned
    };
    let q_artist = if artist_clean.is_empty() {
        raw_artist.trim().to_string()
    } else {
        artist_clean
    };
    if !q_title.is_empty()
        && !pairs
            .iter()
            .any(|(a, t)| a.eq_ignore_ascii_case(&q_artist) && t.eq_ignore_ascii_case(&q_title))
    {
        pairs.push((q_artist.clone(), q_title.clone()));
    }

    let primary_artist = clean_primary_artist(&q_artist);
    if !q_title.is_empty()
        && !primary_artist.is_empty()
        && !pairs.iter().any(|(a, t)| {
            a.eq_ignore_ascii_case(&primary_artist) && t.eq_ignore_ascii_case(&q_title)
        })
    {
        pairs.push((primary_artist, q_title));
    }
    pairs
}

fn normalized_tokens(raw: &str) -> Vec<String> {
    let nfc: String = raw.nfc().collect();
    let mut toks: Vec<String> = nfc
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    toks.sort();
    toks.dedup();
    toks
}

fn token_jaccard(a: &str, b: &str) -> f64 {
    let ta = normalized_tokens(a);
    let tb = normalized_tokens(b);
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.iter().filter(|w| tb.binary_search(w).is_ok()).count();
    let union = ta.len() + tb.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CandidateScore {
    pub total: f64,
    pub text_score: f64,
    pub dur_diff: Option<f64>,
}

/// Scores a lyrics search candidate against the playing track by duration closeness,
/// normalized title/artist overlap, version-keyword affinity, and sync precision.
#[allow(clippy::too_many_arguments)]
pub fn score_lyrics_candidate(
    pairs: &[(String, String)],
    target_ver_flags: u16,
    target_dur_secs: f64,
    cand_title: &str,
    cand_artist: &str,
    cand_dur_secs: Option<f64>,
    precision: SyncPrecision,
) -> CandidateScore {
    let mut best_text_score = 0.0_f64;
    let cand_title_clean = strip_soundcloud_noise(cand_title);
    let cand_artist_clean = strip_soundcloud_noise(cand_artist);
    for (q_artist, q_title) in pairs {
        let t_sim = token_jaccard(q_title, &cand_title_clean);
        let a_sim = token_jaccard(q_artist, &cand_artist_clean);
        let s = t_sim * 75.0 + a_sim * 35.0;
        if s > best_text_score {
            best_text_score = s;
        }
    }

    let dur_diff = cand_dur_secs
        .filter(|&d| {
            d.is_finite() && d > 5.0 && target_dur_secs.is_finite() && target_dur_secs > 5.0
        })
        .map(|d| (d - target_dur_secs).abs());

    let dur_score = match dur_diff {
        Some(diff) if diff <= 2.0 => 130.0 - diff * 5.0,
        Some(diff) if diff <= 5.0 => 105.0 - (diff - 2.0) * 10.0,
        Some(diff) if diff <= 10.0 => 70.0 - (diff - 5.0) * 11.0,
        Some(diff) => (15.0 - (diff - 10.0) * 6.5).max(-160.0),
        None => 20.0,
    };

    let cand_ver_flags = detect_version_flags(cand_title);
    let extra_ver = (cand_ver_flags & !target_ver_flags).count_ones() as f64;
    let missing_ver = (target_ver_flags & !cand_ver_flags).count_ones() as f64;
    let ver_penalty = extra_ver * 48.0 + missing_ver * 24.0;

    let precision_bonus = match precision {
        SyncPrecision::Syllable => 20.0,
        SyncPrecision::Word => 15.0,
        SyncPrecision::Line => 0.0,
        SyncPrecision::Plain => -20.0,
    };
    CandidateScore {
        total: best_text_score + dur_score - ver_penalty + precision_bonus,
        text_score: best_text_score,
        dur_diff,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_title_handles_multibyte_cjk_brackets_without_panic() {
        assert_eq!(
            clean_title("YOASOBI - 夜に駆ける 【Official Music Video】 (2020)"),
            "夜に駆ける"
        );
        assert_eq!(clean_title("Track [Remix] 【HQ】"), "Track");
    }

    #[test]
    fn extract_artist_title_pairs_prefers_embedded_artist_on_soundcloud_uploads() {
        let pairs = extract_artist_title_pairs(
            "Sơn Tùng M-TP - Lạc Trôi (Official Audio)",
            "Chill Music Channel",
        );
        assert_eq!(
            pairs[0],
            ("Sơn Tùng M-TP".to_string(), "Lạc Trôi".to_string())
        );
        assert_eq!(
            pairs[1],
            ("Chill Music Channel".to_string(), "Lạc Trôi".to_string())
        );
    }

    #[test]
    fn nfc_normalization_matches_decomposed_vietnamese_diacritics() {
        // Decomposed NFD vs composed NFC for "Lạc Trôi"
        let nfd = "La\u{0323}c Tro\u{0302}i";
        let nfc = "Lạc Trôi";
        assert!((token_jaccard(nfd, nfc) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn candidate_scoring_prefers_matching_duration_and_version_over_wrong_edit() {
        let pairs = extract_artist_title_pairs(
            "Sơn Tùng M-TP - Lạc Trôi (Official Audio) prod. Triple D | HQ",
            "Reupload Channel",
        );
        let ver = detect_version_flags("Sơn Tùng M-TP - Lạc Trôi (Official Audio)");
        let studio = score_lyrics_candidate(
            &pairs,
            ver,
            233.0,
            "Lạc Trôi",
            "Sơn Tùng M-TP",
            Some(233.5),
            SyncPrecision::Line,
        );
        let wrong_live = score_lyrics_candidate(
            &pairs,
            ver,
            233.0,
            "Lạc Trôi (Live Concert)",
            "Sơn Tùng M-TP",
            Some(260.0),
            SyncPrecision::Word,
        );
        assert!(studio.total > wrong_live.total + 80.0);
        assert!(studio.text_score > 90.0);

        let unrelated = score_lyrics_candidate(
            &pairs,
            ver,
            233.0,
            "Completely Different Song",
            "Unknown Person",
            Some(233.0),
            SyncPrecision::Syllable,
        );
        assert!(unrelated.text_score < 1.0);
    }

    #[test]
    fn detect_version_flags_respects_word_boundaries() {
        assert_eq!(detect_version_flags("Alive"), 0);
        assert_eq!(detect_version_flags("Discover & Undercover Backflip"), 0);
        assert_ne!(detect_version_flags("Alive (Live)"), 0);
        assert_ne!(detect_version_flags("Hello [Piano Cover]"), 0);
        assert_ne!(detect_version_flags("Song (VIP Flip)"), 0);
        assert_ne!(detect_version_flags("Song (Piano Version)"), 0);
        assert_ne!(detect_version_flags("Song (Fast Version)"), 0);
    }
}
