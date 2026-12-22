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

fn is_noise_pipe_segment(seg: &str) -> bool {
    let lower = seg.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if matches!(
        lower.as_str(),
        "official"
            | "official audio"
            | "official video"
            | "official music video"
            | "official mv"
            | "official m/v"
            | "official lyric"
            | "official lyrics"
            | "official lyric video"
            | "official lyrics video"
            | "official visualizer"
            | "music video"
            | "lyric video"
            | "lyrics video"
            | "lyrics"
            | "lyric"
            | "visualizer"
            | "audio"
            | "audio only"
            | "full"
            | "full audio"
            | "full hd"
            | "mv"
            | "m/v"
            | "hd"
            | "hq"
            | "4k"
            | "vietsub"
    ) {
        return true;
    }
    lower.split_whitespace().all(|tok| {
        matches!(
            tok,
            "official"
                | "music"
                | "video"
                | "mv"
                | "m/v"
                | "audio"
                | "lyric"
                | "lyrics"
                | "hd"
                | "hq"
                | "4k"
                | "full"
                | "vietsub"
                | "visualizer"
        )
    })
}

/// Strips trailing SoundCloud uploader noise (`prod. X`, `ft. Y`, `| Official Audio`, `@handle`,
/// `free dl`, `hq/hd/4k`) while preserving `Artist | Title` pipe-separated titles so exact
/// matching succeeds far more often.
pub fn strip_soundcloud_noise(raw: &str) -> String {
    let mut s = strip_brackets(raw);
    if s.contains('|') {
        let kept: Vec<&str> = s
            .split('|')
            .map(str::trim)
            .filter(|seg| !is_noise_pipe_segment(seg))
            .collect();
        match kept.as_slice() {
            [only] => s = (*only).to_string(),
            [first, second, ..] => s = format!("{first} - {second}"),
            [] => {}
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
        " official mv",
        " official m/v",
        " official lyric",
        " lyrics video",
        " lyric video",
        " full hd",
        " full audio",
        " vietsub",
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
                    "hq" | "hd" | "4k" | "mv" | "m/v" | "lyrics" | "lyric" | "audio"
                )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let base = if cleaned.is_empty() {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        cleaned
    };
    base.trim()
        .trim_matches(['-', '\u{2013}', '\u{2014}', '|'])
        .trim()
        .to_string()
}

fn split_title_dash(s: &str) -> Option<(&str, &str)> {
    let mut best: Option<(usize, usize)> = None;
    for sep in [" - ", " \u{2013} ", " \u{2014} "] {
        if let Some(idx) = s.find(sep) {
            if best.is_none_or(|(b_idx, _)| idx < b_idx) {
                best = Some((idx, sep.len()));
            }
        }
    }
    let (idx, sep_len) = best?;
    let left = s[..idx].trim();
    let right = s[idx + sep_len..].trim();
    if left.is_empty() || right.is_empty() {
        None
    } else {
        Some((left, right))
    }
}

/// Cleans SoundCloud-style noise from track titles (brackets, "(Official Audio)", "prod. ...", etc.).
#[cfg(test)]
fn clean_title(raw: &str) -> String {
    let mut s = strip_soundcloud_noise(raw);
    if let Some((_, right)) = split_title_dash(&s) {
        s = right.to_string();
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

fn push_unique_pair(pairs: &mut Vec<(String, String)>, artist: String, title: String) {
    let a = artist.trim();
    let t = title.trim();
    if t.is_empty() {
        return;
    }
    if !pairs
        .iter()
        .any(|(ea, et)| ea.eq_ignore_ascii_case(a) && et.eq_ignore_ascii_case(t))
    {
        pairs.push((a.to_string(), t.to_string()));
    }
}

/// Extracts ordered `(artist, title)` lookup candidates for SoundCloud tracks, handling BOTH
/// `"Artist - Title"` and `"Title - Artist"` (very common on Vietnamese/SoundCloud uploads).
///
/// When `raw_artist` matches one side of a dashed title, the direction is disambiguated so the
/// artist name is NEVER placed in the `title` slot. When `raw_artist` is an unrelated reupload
/// channel, both orientations are emitted so candidate scoring can pick the true match.
pub fn extract_artist_title_pairs(raw_title: &str, raw_artist: &str) -> Vec<(String, String)> {
    let stripped = strip_soundcloud_noise(raw_title);
    let artist_clean = strip_soundcloud_noise(raw_artist);
    let q_artist = if artist_clean.is_empty() {
        raw_artist.trim().to_string()
    } else {
        artist_clean
    };
    let primary_artist = clean_primary_artist(&q_artist);
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(5);

    if let Some((left, right)) = split_title_dash(&stripped) {
        let left_is_artist = !q_artist.is_empty() && token_similarity(left, &q_artist) >= 0.5;
        let right_is_artist = !q_artist.is_empty() && token_similarity(right, &q_artist) >= 0.5;

        if right_is_artist && !left_is_artist {
            // Unambiguous `Title - Artist` (e.g. "Trăng Hoa Mây Mưa - Bình Gold", artist = "Bình Gold").
            push_unique_pair(&mut pairs, right.to_string(), left.to_string());
            push_unique_pair(&mut pairs, q_artist.clone(), left.to_string());
            if !primary_artist.is_empty() {
                push_unique_pair(&mut pairs, primary_artist, left.to_string());
            }
            return pairs;
        }
        if left_is_artist && !right_is_artist {
            // Unambiguous `Artist - Title` (e.g. "Bình Gold - Trăng Hoa Mây Mưa", artist = "Bình Gold").
            push_unique_pair(&mut pairs, left.to_string(), right.to_string());
            push_unique_pair(&mut pairs, q_artist.clone(), right.to_string());
            if !primary_artist.is_empty() {
                push_unique_pair(&mut pairs, primary_artist, right.to_string());
            }
            return pairs;
        }

        if !left_is_artist && !right_is_artist && detect_version_flags(right) != 0 {
            // Preserve BOTH interpretations when the right side carries an edition keyword:
            // 1. Trailing remixer/edition (`"Trơn - Huy Lee Remix"`, artist = `"Bình Gold"`)
            // 2. Artist-first remix upload by an unrelated channel (`"Bình Gold - Trơn Remix"`,
            //    artist = `"Chill Music VN"`).
            push_unique_pair(&mut pairs, q_artist.clone(), left.to_string());
            push_unique_pair(&mut pairs, left.to_string(), right.to_string());
            push_unique_pair(&mut pairs, q_artist.clone(), stripped.clone());
            if !primary_artist.is_empty() {
                push_unique_pair(&mut pairs, primary_artist, left.to_string());
            }
            return pairs;
        }

        // Unrelated uploader channel (e.g. "Chill Music VN"): emit BOTH orientations so
        // strict title matching finds the real song whether the title is `Artist - Song` or
        // `Song - Artist`. Avoid pairing the unrelated channel with `left` as a standalone
        // title so an embedded artist on the left cannot pass title-only matching.
        push_unique_pair(&mut pairs, left.to_string(), right.to_string());
        push_unique_pair(&mut pairs, right.to_string(), left.to_string());
        push_unique_pair(&mut pairs, q_artist.clone(), right.to_string());
        if !primary_artist.is_empty() {
            push_unique_pair(&mut pairs, primary_artist, right.to_string());
        }
        return pairs;
    }

    let q_title = if stripped.is_empty() {
        raw_title.trim().to_string()
    } else {
        stripped
    };
    push_unique_pair(&mut pairs, q_artist, q_title.clone());
    if !primary_artist.is_empty() {
        push_unique_pair(&mut pairs, primary_artist, q_title);
    }
    pairs
}

/// Builds deduplicated search queries for LRCLIB while preventing artist-only queries (such as
/// `?q=Bình Gold`) whenever a dashed title has ambiguous `Artist - Title` vs `Title - Artist`
/// orientation.
pub fn build_lrclib_search_queries(
    pairs: &[(String, String)],
    raw_title: &str,
    raw_artist: &str,
) -> Vec<String> {
    let stripped = strip_soundcloud_noise(raw_title);
    let artist_clean = strip_soundcloud_noise(raw_artist);
    let ambiguous_dash = split_title_dash(&stripped).is_some_and(|(left, right)| {
        artist_clean.is_empty()
            || (token_similarity(left, &artist_clean) < 0.5
                && token_similarity(right, &artist_clean) < 0.5)
    });

    let mut queries: Vec<String> = Vec::with_capacity(3);
    let mut push_q = |cand: &str| {
        let trimmed = cand.trim();
        if !trimmed.is_empty() && !queries.iter().any(|e| e.eq_ignore_ascii_case(trimmed)) {
            queries.push(trimmed.to_string());
        }
    };

    if ambiguous_dash {
        if let Some((left, right)) = split_title_dash(&stripped) {
            let combined = format!("{left} {right}");
            push_q(&combined);
        }
        if !stripped.is_empty() {
            push_q(&stripped);
        }
        return queries;
    }

    for (a, t) in pairs.iter().take(2) {
        let combined = format!("{a} {t}");
        push_q(&combined);
        push_q(t);
    }
    if !stripped.is_empty() {
        push_q(&stripped);
    }
    queries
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

/// Diacritic-folded tokens (NFD combining marks stripped + Vietnamese `đ`/`Đ` -> `d`) so
/// unaccented SoundCloud uploads (`"Trang Hoa May Mua"`) still match accented catalogs
/// (`"Trăng Hoa Mây Mưa"`).
fn folded_tokens(raw: &str) -> Vec<String> {
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in raw.nfd() {
        if ch == 'đ' || ch == 'Đ' {
            cur.push('d');
        } else if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !unicode_normalization::char::is_combining_mark(ch) && !cur.is_empty() {
            toks.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    toks.sort();
    toks.dedup();
    toks
}

fn token_jaccard_vecs(ta: &[String], tb: &[String]) -> f64 {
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

fn token_similarity_vecs(ta: &[String], tb: &[String], allow_containment: bool) -> f64 {
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.iter().filter(|w| tb.binary_search(w).is_ok()).count();
    let union = ta.len() + tb.len() - inter;
    let jaccard = if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    };
    if !allow_containment {
        return jaccard;
    }
    let min_len = ta.len().min(tb.len());
    let max_len = ta.len().max(tb.len());
    // When every token of a multi-word title (>= 2 tokens) is contained in the longer side
    // (e.g. "Trăng Hoa Mây Mưa" vs "Trăng Hoa Mây Mưa Remix"), reward full containment without
    // letting single generic words ("em", "love") trigger false positives.
    if min_len >= 2 && inter == min_len && max_len > 0 {
        let contain = (min_len as f64 / max_len as f64).sqrt() * 0.85;
        jaccard.max(contain)
    } else {
        jaccard
    }
}

#[cfg(test)]
fn token_jaccard(a: &str, b: &str) -> f64 {
    token_jaccard_vecs(&normalized_tokens(a), &normalized_tokens(b))
}

fn token_similarity(a: &str, b: &str) -> f64 {
    let exact = token_jaccard_vecs(&normalized_tokens(a), &normalized_tokens(b));
    let folded = token_jaccard_vecs(&folded_tokens(a), &folded_tokens(b)) * 0.94;
    exact.max(folded)
}

fn title_similarity(a: &str, b: &str) -> f64 {
    let exact = token_similarity_vecs(&normalized_tokens(a), &normalized_tokens(b), true);
    let folded = token_similarity_vecs(&folded_tokens(a), &folded_tokens(b), true) * 0.94;
    exact.max(folded)
}

/// Strips a trailing dashed edition tag (e.g. `"Bật Chế Độ Bay Lên - Huy Lee Remix"` ->
/// `"Bật Chế Độ Bay Lên"`) so two different songs sharing the same remixer name never match
/// via their shared remixer tokens (edition affinity is scored separately via `detect_version_flags`).
fn strip_trailing_edition_dash(s: &str) -> &str {
    for sep in [" - ", " \u{2013} ", " \u{2014} "] {
        if let Some(idx) = s.rfind(sep) {
            let left = s[..idx].trim();
            let right = s[idx + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() && detect_version_flags(right) != 0 {
                return left;
            }
        }
    }
    s
}

/// Strips a redundant embedded artist prefix/suffix and trailing remix/edition dash suffix
/// from a title (e.g. `artist = "Bình Gold"`, `title = "BÌNH GOLD - BCDBL | OFFICIAL MUSIC VIDEO"`
/// -> `"BCDBL"`, and `"Bật Chế Độ Bay Lên - Huy Lee Remix"` -> `"Bật Chế Độ Bay Lên"`).
pub fn strip_embedded_artist_from_title(cand_title: &str, cand_artist: &str) -> String {
    let cleaned = strip_soundcloud_noise(cand_title);
    let artist_clean = strip_soundcloud_noise(cand_artist);
    let without_artist = if !artist_clean.is_empty() {
        if let Some((left, right)) = split_title_dash(&cleaned) {
            if token_similarity(left, &artist_clean) >= 0.70 {
                right.to_string()
            } else if token_similarity(right, &artist_clean) >= 0.70 {
                left.to_string()
            } else {
                cleaned
            }
        } else {
            cleaned
        }
    } else {
        cleaned
    };
    strip_trailing_edition_dash(&without_artist).to_string()
}

/// Minimum title similarity when the artist also matches (`artist_sim >= 0.35`).
pub const MIN_TITLE_SIM_WITH_ARTIST: f64 = 0.45;
/// Minimum title similarity when the artist does not match (e.g. reupload channel).
pub const MIN_TITLE_SIM_WITHOUT_ARTIST: f64 = 0.65;

#[derive(Debug, Clone, Copy)]
pub struct CandidateScore {
    pub total: f64,
    pub text_score: f64,
    pub title_sim: f64,
    pub artist_sim: f64,
    pub dur_diff: Option<f64>,
}

/// Strict identity gate: a lyrics candidate MUST genuinely match the song title. Matching
/// artist + duration alone (`title_sim == 0.0`) can NEVER pass, preventing one song by an
/// artist from hijacking a different song by the same artist.
pub fn candidate_passes_identity_gate(scored: &CandidateScore) -> bool {
    if scored.title_sim >= MIN_TITLE_SIM_WITHOUT_ARTIST {
        true
    } else {
        scored.title_sim >= MIN_TITLE_SIM_WITH_ARTIST && scored.artist_sim >= 0.35
    }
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
    let mut best_title_sim = 0.0_f64;
    let mut best_artist_sim = 0.0_f64;
    let mut best_passes_gate = false;
    let cand_title_clean = strip_embedded_artist_from_title(cand_title, cand_artist);
    let cand_artist_clean = strip_soundcloud_noise(cand_artist);

    for (q_artist, q_title) in pairs {
        let q_title_core = strip_trailing_edition_dash(q_title);
        let t_sim = title_similarity(q_title_core, &cand_title_clean);
        let a_sim = token_similarity(q_artist, &cand_artist_clean);
        let s = t_sim * 75.0 + a_sim * 35.0;
        let passes = t_sim >= MIN_TITLE_SIM_WITHOUT_ARTIST
            || (t_sim >= MIN_TITLE_SIM_WITH_ARTIST && a_sim >= 0.35);
        let better = match (passes, best_passes_gate) {
            (true, false) => true,
            (false, true) => false,
            _ => s > best_text_score,
        };
        if better {
            best_text_score = s;
            best_title_sim = t_sim;
            best_artist_sim = a_sim;
            best_passes_gate = passes;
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
        title_sim: best_title_sim,
        artist_sim: best_artist_sim,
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
        // Reupload channels also include reversed Title - Artist orientation for VN uploads.
        assert_eq!(
            pairs[1],
            ("Lạc Trôi".to_string(), "Sơn Tùng M-TP".to_string())
        );
        assert!(pairs.contains(&("Chill Music Channel".to_string(), "Lạc Trôi".to_string())));
    }

    #[test]
    fn title_dash_artist_disambiguates_and_never_matches_wrong_song_by_same_artist() {
        // Real regression: "Trăng Hoa Mây Mưa - Bình Gold" (Title - Artist) MUST NOT match
        // "BÌNH GOLD - BCDBL | OFFICIAL MUSIC VIDEO" or "Bật Chế Độ Bay Lên - Huy Lee Remix".
        for uploader in ["Bình Gold", "Chill Music VN"] {
            let raw_title = "Trăng Hoa Mây Mưa - Bình Gold";
            let pairs = extract_artist_title_pairs(raw_title, uploader);
            let ver = detect_version_flags(raw_title);

            // Search queries must never emit an artist-only query ("Bình Gold").
            let queries = build_lrclib_search_queries(&pairs, raw_title, uploader);
            assert!(
                !queries.iter().any(|q| q.eq_ignore_ascii_case("Bình Gold")),
                "queries for uploader={uploader} leaked artist-only query: {queries:?}"
            );

            let right_song = score_lyrics_candidate(
                &pairs,
                ver,
                194.0,
                "Trăng Hoa Mây Mưa",
                "Bình Gold",
                Some(194.0),
                SyncPrecision::Line,
            );
            assert!(
                candidate_passes_identity_gate(&right_song),
                "expected right song to pass for uploader={uploader}, got {right_song:?}"
            );

            let wrong_bcdbl = score_lyrics_candidate(
                &pairs,
                ver,
                214.0,
                "BÌNH GOLD - BCDBL | OFFICIAL MUSIC VIDEO",
                "Bình Gold",
                Some(214.0),
                SyncPrecision::Line,
            );
            assert!(
                !candidate_passes_identity_gate(&wrong_bcdbl),
                "BCDBL must be rejected even at exact duration 214s (uploader={uploader}): {wrong_bcdbl:?}"
            );

            let wrong_bay_len = score_lyrics_candidate(
                &pairs,
                ver,
                226.0,
                "Bật Chế Độ Bay Lên - Huy Lee Remix",
                "Bình Gold",
                Some(226.0),
                SyncPrecision::Syllable,
            );
            assert!(
                !candidate_passes_identity_gate(&wrong_bay_len),
                "wrong song by same artist must NEVER pass even with exact duration + syllable sync: {wrong_bay_len:?}"
            );

            let wrong_intro = score_lyrics_candidate(
                &pairs,
                ver,
                194.0,
                "Hoa mây mưa intro",
                "Đoàn Thúy Trang",
                Some(168.0),
                SyncPrecision::Word,
            );
            assert!(
                !candidate_passes_identity_gate(&wrong_intro),
                "partial-title intro by different artist must be rejected: {wrong_intro:?}"
            );
        }

        // Unaccented Vietnamese SoundCloud upload still matches accented LRCLIB catalog.
        let unaccented_pairs =
            extract_artist_title_pairs("Trang Hoa May Mua - Binh Gold", "Reupload VN");
        let accented_match = score_lyrics_candidate(
            &unaccented_pairs,
            0,
            194.0,
            "Trăng Hoa Mây Mưa",
            "Bình Gold",
            Some(194.0),
            SyncPrecision::Line,
        );
        assert!(candidate_passes_identity_gate(&accented_match));
        assert!(accented_match.title_sim > 0.9);

        // Two distinct songs sharing the same artist AND remixer ("Huy Lee Remix") must NOT match.
        let remix_pairs = extract_artist_title_pairs("Trơn - Huy Lee Remix", "Bình Gold");
        let remix_ver = detect_version_flags("Trơn - Huy Lee Remix");
        let other_same_remixer = score_lyrics_candidate(
            &remix_pairs,
            remix_ver,
            226.0,
            "Đớ - Huy Lee Remix",
            "Bình Gold",
            Some(226.0),
            SyncPrecision::Line,
        );
        assert!(
            !candidate_passes_identity_gate(&other_same_remixer),
            "shared remixer suffix must never match two different songs: {other_same_remixer:?}"
        );

        // Artist-first remix by an unrelated reupload channel ("Bình Gold - Trơn Remix" by
        // "Chill Music VN") MUST still match "Trơn Remix" by "Bình Gold".
        let reup_remix_pairs =
            extract_artist_title_pairs("Bình Gold - Trơn Remix", "Chill Music VN");
        let reup_remix_match = score_lyrics_candidate(
            &reup_remix_pairs,
            detect_version_flags("Bình Gold - Trơn Remix"),
            208.0,
            "Trơn Remix",
            "Bình Gold",
            Some(208.0),
            SyncPrecision::Line,
        );
        assert!(
            candidate_passes_identity_gate(&reup_remix_match),
            "artist-first remix from reupload channel must remain matchable: {reup_remix_match:?}"
        );

        // Pipe-separated Vietnamese SoundCloud uploads ("Bình Gold | Bốc Bát Họ | Official MV")
        // preserve both artist and song title instead of truncating everything after the first '|'.
        let pipe_pairs =
            extract_artist_title_pairs("Bình Gold | Bốc Bát Họ | Official MV", "Bình Gold");
        assert_eq!(
            pipe_pairs[0],
            ("Bình Gold".to_string(), "Bốc Bát Họ".to_string())
        );
        let pipe_match = score_lyrics_candidate(
            &pipe_pairs,
            0,
            233.0,
            "Bốc Bát Họ",
            "Bình Gold",
            Some(233.0),
            SyncPrecision::Line,
        );
        assert!(candidate_passes_identity_gate(&pipe_match));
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
