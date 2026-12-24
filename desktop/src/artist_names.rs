// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure multi-artist name parsing, diacritic-folded name matching, and
//! ambiguity-aware SoundCloud profile disambiguation (zero UI dependencies).

use unicode_normalization::UnicodeNormalization;

use crate::models::{Track, UserProfile};

/// Navigation target produced when clicking an individual artist link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtistTarget {
    /// Exact SoundCloud user ID (known directly from track uploader / playlist creator / user card).
    ById(u64),
    /// Co-artist display name parsed from a multi-artist track; resolved asynchronously via
    /// SoundCloud user search (opening the best unambiguous profile, or falling back to
    /// the Artists search view when ambiguous).
    ByName(String),
}

/// One parsed artist token plus the exact separator slices surrounding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtistSegment<'a> {
    pub sep_before: &'a str,
    pub name: &'a str,
    pub sep_after: &'a str,
}

#[inline]
fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Folds Unicode diacritics (including Vietnamese `đ`/`Đ` and NFD combining marks) and
/// collapses whitespace into a lowercase comparison key.
pub fn normalize_artist_strict(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for raw in input.trim().chars() {
        if raw.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        match raw {
            'đ' | 'Đ' => out.push('d'),
            ch => {
                for decomposed in ch.nfd() {
                    if !is_combining_mark(decomposed) {
                        for lc in decomposed.to_lowercase() {
                            out.push(lc);
                        }
                    }
                }
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Alphanumeric-only folded key (`"Sơn Tùng M-TP"` -> `"sontungmtp"`) for matching
/// SoundCloud display names against handle slugs.
pub fn normalize_artist_compact(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for raw in input.chars() {
        match raw {
            'đ' | 'Đ' => out.push('d'),
            ch => {
                for decomposed in ch.nfd() {
                    if !is_combining_mark(decomposed) && decomposed.is_alphanumeric() {
                        for lc in decomposed.to_lowercase() {
                            out.push(lc);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Returns `true` when two artist/uploader names refer to the same person after
/// diacritic folding and punctuation normalization.
pub fn artist_names_match(a: &str, b: &str) -> bool {
    let sa = normalize_artist_strict(a);
    let sb = normalize_artist_strict(b);
    if sa.is_empty() || sb.is_empty() {
        return false;
    }
    if sa == sb {
        return true;
    }
    let ca = normalize_artist_compact(a);
    let cb = normalize_artist_compact(b);
    ca.chars().count() >= 3 && ca == cb
}

fn starts_with_word_ci(s: &str, word: &str) -> bool {
    let s_bytes = s.as_bytes();
    let w_bytes = word.as_bytes();
    if s_bytes.len() < w_bytes.len() {
        return false;
    }
    if !s_bytes[..w_bytes.len()].eq_ignore_ascii_case(w_bytes) {
        return false;
    }
    match s[w_bytes.len()..].chars().next() {
        None => true,
        Some(c) => !c.is_alphanumeric(),
    }
}

fn ends_with_word_ci(s: &str, word: &str) -> bool {
    let trimmed = s.trim_end();
    let s_bytes = trimmed.as_bytes();
    let w_bytes = word.as_bytes();
    if s_bytes.len() < w_bytes.len() {
        return false;
    }
    let start = s_bytes.len() - w_bytes.len();
    if !s_bytes[start..].eq_ignore_ascii_case(w_bytes) {
        return false;
    }
    match trimmed[..start].chars().next_back() {
        None => true,
        Some(c) => !c.is_alphanumeric(),
    }
}

fn is_protected_comma_tail(rest_after_sep: &str) -> bool {
    let trimmed = rest_after_sep.trim_start();
    const PROTECTED: &[&str] = &["the", "jr", "sr", "inc", "llc", "ltd", "ii", "iii"];
    PROTECTED.iter().any(|w| starts_with_word_ci(trimmed, w))
}

fn is_protected_amp_tail(rest_after_sep: &str) -> bool {
    let trimmed = rest_after_sep.trim_start();
    const PROTECTED: &[&str] = &[
        "the",
        "sons",
        "beyond",
        "status",
        "garfunkel",
        "oates",
        "gang",
        "co",
        "friends",
        "machine",
        "family",
        "company",
        "orchestra",
        "band",
        "more",
    ];
    PROTECTED.iter().any(|w| starts_with_word_ci(trimmed, w))
}

fn is_protected_x_collab(before_x: &str, after_x: &str) -> bool {
    const PROTECTED_HEADS: &[&str] = &[
        "project",
        "generation",
        "planet",
        "factor",
        "triple",
        "team",
        "phase",
        "level",
        "studio",
        "system",
        "brand",
        "malcolm",
    ];
    const PROTECTED_TAILS: &[&str] = &[
        "music",
        "band",
        "official",
        "records",
        "studio",
        "studios",
        "remix",
        "remixes",
        "edition",
        "vol",
        "live",
        "radio",
        "project",
    ];
    let head = before_x.trim_end();
    let tail = after_x.trim_start();
    PROTECTED_HEADS.iter().any(|w| ends_with_word_ci(head, w))
        || PROTECTED_TAILS.iter().any(|w| starts_with_word_ci(tail, w))
}

const FEAT_TOKENS: &[&str] = &["featuring ", "feat. ", "feat ", "ft. ", "ft "];

/// Finds the byte offset of the matching closing `')'` (tracking nested parens) inside `s`,
/// starting with `depth = 1` (just past the opening `'('`).
fn find_matching_close_paren(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Matches parenthesized feature prefixes such as `" (feat. JustaTee)"` or `" (ft. A, B)"`,
/// returning the byte length of `" (feat. "` only when a non-empty name and balanced `')'` follow.
fn match_open_feat_paren(rest: &str) -> Option<usize> {
    let after_lead = rest.strip_prefix(' ')?;
    let after_paren = after_lead.strip_prefix('(')?;
    for tok in FEAT_TOKENS {
        if after_paren.len() > tok.len()
            && after_paren.is_char_boundary(tok.len())
            && after_paren[..tok.len()].eq_ignore_ascii_case(tok)
        {
            let after_tok = &after_paren[tok.len()..];
            let close_pos = find_matching_close_paren(after_tok)?;
            if !after_tok[..close_pos]
                .trim_matches(|c: char| c.is_whitespace() || c == ',' || c == ';')
                .is_empty()
            {
                return Some(2 + tok.len());
            }
        }
    }
    None
}

/// Attempts to match a multi-artist separator starting at byte offset `idx` of `text`.
/// Returns `Some(sep_byte_len)` when a valid separator starts at `idx`.
fn match_separator_at(text: &str, idx: usize, allow_contextual_sep: bool) -> Option<usize> {
    if idx == 0 {
        return None;
    }
    let rest = &text[idx..];

    // 1. Comma + whitespace (`", "`, `", & "`), preserving `"Tyler, The Creator"` / `"Jr."`.
    if let Some(after_comma) = rest.strip_prefix(',') {
        let ws_len = after_comma
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        if ws_len > 0 {
            let tail = &after_comma[ws_len..];
            if let Some(after_amp) = tail.strip_prefix("& ") {
                return (!after_amp.is_empty() && !is_protected_amp_tail(after_amp))
                    .then_some(1 + ws_len + 2);
            }
            if !tail.is_empty() && !is_protected_comma_tail(tail) {
                return Some(1 + ws_len);
            }
        }
        return None;
    }

    // 2. Semicolon + whitespace (`"; "`).
    if let Some(after_semi) = rest.strip_prefix(';') {
        let ws_len = after_semi
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        if ws_len > 0 && !after_semi[ws_len..].is_empty() {
            return Some(1 + ws_len);
        }
        return None;
    }

    // Remaining separators require leading whitespace so words like `"AC/DC"`, `"W/n"`,
    // `"XXXTENTACION"`, or `"B&B"` are never split.
    let after_lead = rest.strip_prefix(' ')?;

    // 3. Explicit feature keywords (`" feat. "`, `" ft. "`, `" feat "`, `" ft "`, `" featuring "`).
    for tok in FEAT_TOKENS {
        if after_lead.len() > tok.len()
            && after_lead.is_char_boundary(tok.len())
            && after_lead[..tok.len()].eq_ignore_ascii_case(tok)
        {
            return Some(1 + tok.len());
        }
    }

    // 4. Spaced slash `" / "` or spaced Unicode multiplication `" × "`.
    for tok in ["/ ", "× "] {
        if after_lead.starts_with(tok) && after_lead.len() > tok.len() {
            return Some(1 + tok.len());
        }
    }

    // 5. Contextual collaboration separators (`" & "`, `" x "`, `" X "`, `" + "`) — only split
    //    when the string already has an explicit multi-artist separator or the uploader name
    //    differs from the full display string (protecting single-account duos like `"Above & Beyond"`).
    if allow_contextual_sep {
        if let Some(tail) = after_lead.strip_prefix("& ") {
            if !tail.is_empty() && !is_protected_amp_tail(tail) {
                return Some(3);
            }
        }
        if let Some(tail) = after_lead.strip_prefix("+ ") {
            if !tail.is_empty() && !starts_with_word_ci(tail.trim_start(), "the") {
                return Some(3);
            }
        }
        if let Some(tail) = after_lead
            .strip_prefix("x ")
            .or_else(|| after_lead.strip_prefix("X "))
        {
            if !tail.is_empty() && !is_protected_x_collab(&text[..idx], tail) {
                return Some(3);
            }
        }
    }

    None
}

/// Returns `true` when `artist` contains an unconditional multi-artist separator
/// (`, `, `; `, ` feat. `, ` (feat. `, ` / `, ` × `). Used during catalog mapping so
/// single-account bands whose own username contains a comma (e.g. `"Earth, Wind & Fire"`)
/// retain `uploader_name` and stay unbroken, while 99.9% of single-artist tracks stay `None`.
pub fn has_explicit_multi_artist_separator(artist: &str) -> bool {
    let trimmed = artist.trim();
    trimmed.char_indices().any(|(i, _)| {
        i > 0
            && (match_open_feat_paren(&trimmed[i..]).is_some()
                || match_separator_at(trimmed, i, false).is_some())
    })
}

/// Returns `true` when `name` contains characters that our multi-artist splitter could split,
/// so `parse_artist_segments` only runs uploader-span protection when needed.
fn uploader_could_split(name: &str) -> bool {
    name.contains(',')
        || name.contains(';')
        || name.contains('&')
        || name.contains('+')
        || name.contains('/')
        || name.contains('×')
        || name.contains('(')
        || name.contains(" x ")
        || name.contains(" X ")
}

/// Checks if `trimmed[seg_start..]` begins with a full boundary-aligned span matching
/// `uploader` (e.g. `"Earth, Wind & Fire"` inside `"Earth, Wind & Fire, Guest"` or
/// `"Guest, Earth, Wind & Fire"`), returning the byte end offset of that span so the parser
/// does not split inside the uploader's own name.
fn find_uploader_span_end(
    trimmed: &str,
    seg_start: usize,
    uploader: &str,
    allow_contextual: bool,
    feat_paren_depth: usize,
) -> Option<usize> {
    let bytes_len = trimmed.len();
    let mut end = seg_start;
    while end <= bytes_len {
        if end > seg_start {
            let at_boundary = end == bytes_len
                || (feat_paren_depth == 1 && trimmed.as_bytes()[end] == b')')
                || (feat_paren_depth == 0 && match_open_feat_paren(&trimmed[end..]).is_some())
                || match_separator_at(trimmed, end, allow_contextual).is_some();
            if at_boundary && artist_names_match(trimmed[seg_start..end].trim(), uploader) {
                return Some(end);
            }
        }
        if end == bytes_len {
            break;
        }
        let ch_len = trimmed[end..].chars().next().map_or(1, char::len_utf8);
        end += ch_len;
    }
    None
}

/// Splits a SoundCloud track artist display string into individual hoverable/clickable artist
/// segments while keeping single-artist bands/handles intact (e.g. `"Tyler, The Creator"`,
/// `"Above & Beyond"`, `"Earth, Wind & Fire"`, `"W/n"`, `"AC/DC"`).
pub fn parse_artist_segments<'a>(
    artist: &'a str,
    uploader_name: Option<&str>,
) -> Vec<ArtistSegment<'a>> {
    let trimmed = artist.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let uploader = uploader_name.map(str::trim).filter(|s| !s.is_empty());

    // If the uploader's own account name matches the full artist string, never split.
    if let Some(up) = uploader {
        if artist_names_match(up, trimmed) {
            return vec![ArtistSegment {
                sep_before: "",
                name: trimmed,
                sep_after: "",
            }];
        }
    }

    let uploader_differs = uploader.is_some_and(|up| !artist_names_match(up, trimmed));
    let protect_uploader_span = uploader.filter(|up| uploader_could_split(up));

    let has_explicit_multi = has_explicit_multi_artist_separator(trimmed);
    let allow_contextual = uploader_differs || has_explicit_multi;

    let mut segments = Vec::with_capacity(4);
    let mut seg_start = 0usize;
    let mut pending_sep: &'a str = "";
    let mut feat_paren_depth = 0usize;
    let mut idx = 0usize;
    let bytes_len = trimmed.len();

    while idx < bytes_len {
        // Protect a known uploader name containing internal separators (e.g. `"Earth, Wind & Fire"`)
        // when it appears as a segment inside a collaboration string.
        if idx == seg_start {
            if let Some(up) = protect_uploader_span {
                if let Some(span_end) = find_uploader_span_end(
                    trimmed,
                    seg_start,
                    up,
                    allow_contextual,
                    feat_paren_depth,
                ) {
                    idx = span_end;
                    if idx >= bytes_len {
                        break;
                    }
                    continue;
                }
            }
        }
        let byte = trimmed.as_bytes()[idx];
        if feat_paren_depth > 0 {
            if byte == b'(' {
                feat_paren_depth += 1;
                idx += 1;
                continue;
            }
            if byte == b')' {
                feat_paren_depth -= 1;
                if feat_paren_depth > 0 {
                    idx += 1;
                    continue;
                }
                let raw_inside = &trimmed[seg_start..idx];
                let lead_trim = raw_inside.len() - raw_inside.trim_start().len();
                let name_start = seg_start + lead_trim;
                let cleaned = trimmed[name_start..idx]
                    .trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == ';');
                let name_end = name_start + cleaned.len();
                let after_close = idx + 1;
                if !cleaned.is_empty() {
                    if after_close == bytes_len {
                        segments.push(ArtistSegment {
                            sep_before: pending_sep,
                            name: cleaned,
                            sep_after: &trimmed[name_end..after_close],
                        });
                        seg_start = after_close;
                        break;
                    }
                    if let Some(sep_len) =
                        match_separator_at(trimmed, after_close, allow_contextual)
                    {
                        let next_start = after_close + sep_len;
                        if !trimmed[next_start..].trim().is_empty() {
                            segments.push(ArtistSegment {
                                sep_before: pending_sep,
                                name: cleaned,
                                sep_after: &trimmed[name_end..after_close],
                            });
                            pending_sep = &trimmed[after_close..next_start];
                            seg_start = next_start;
                            idx = next_start;
                            continue;
                        }
                    }
                    // Extra non-separator suffix after closing paren (e.g. `" (Prod. X)"` or `" [Live]"`):
                    // preserve the artist cleanly and emit the trailing metadata as non-clickable text.
                    segments.push(ArtistSegment {
                        sep_before: pending_sep,
                        name: cleaned,
                        sep_after: &trimmed[name_end..],
                    });
                    seg_start = bytes_len;
                    break;
                }
                idx = after_close;
                continue;
            }
        }

        if idx > seg_start && feat_paren_depth == 0 {
            if let Some(sep_len) = match_open_feat_paren(&trimmed[idx..]) {
                let candidate = trimmed[seg_start..idx].trim();
                let next_start = idx + sep_len;
                if !candidate.is_empty() && !trimmed[next_start..].trim().is_empty() {
                    segments.push(ArtistSegment {
                        sep_before: pending_sep,
                        name: candidate,
                        sep_after: "",
                    });
                    pending_sep = &trimmed[idx..next_start];
                    seg_start = next_start;
                    idx = next_start;
                    feat_paren_depth = 1;
                    continue;
                }
            }
        }

        if idx > seg_start && feat_paren_depth <= 1 {
            if let Some(sep_len) = match_separator_at(trimmed, idx, allow_contextual) {
                let candidate = trimmed[seg_start..idx].trim();
                let next_start = idx + sep_len;
                let rest = trimmed[next_start..].trim();
                let rest_has_name = if feat_paren_depth == 1 {
                    find_matching_close_paren(rest).is_some_and(|close| {
                        !rest[..close]
                            .trim_matches(|c: char| c.is_whitespace() || c == ',' || c == ';')
                            .is_empty()
                    })
                } else {
                    !rest.is_empty()
                };
                if !candidate.is_empty() && rest_has_name {
                    segments.push(ArtistSegment {
                        sep_before: pending_sep,
                        name: candidate,
                        sep_after: "",
                    });
                    pending_sep = &trimmed[idx..next_start];
                    seg_start = next_start;
                    idx = next_start;
                    continue;
                }
            }
        }

        let ch_len = trimmed[idx..].chars().next().map_or(1, char::len_utf8);
        idx += ch_len;
    }

    let tail = trimmed[seg_start..].trim();
    if !tail.is_empty() {
        segments.push(ArtistSegment {
            sep_before: pending_sep,
            name: tail,
            sep_after: "",
        });
    }

    if segments.is_empty() {
        segments.push(ArtistSegment {
            sep_before: "",
            name: trimmed,
            sep_after: "",
        });
    }
    segments
}

/// Resolves the click target for an individual artist segment of `track`.
///
/// - Single-artist tracks always open `track.artist_id` directly (`0` extra requests).
/// - Multi-artist tracks map the token matching `track.uploader_name` directly to
///   `ById(artist_id)`, while every other co-artist (or any segment on legacy cached tracks
///   lacking `uploader_name`) resolves via `ByName(seg_name)` instead of assuming segment 0
///   owns `artist_id`.
pub fn resolve_segment_target(
    track: &Track,
    seg_name: &str,
    total_segments: usize,
) -> Option<ArtistTarget> {
    let trimmed = seg_name.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Unknown Artist") {
        return None;
    }
    let aid = track.artist_id.filter(|&id| id > 0);
    if total_segments <= 1 {
        return aid
            .map(ArtistTarget::ById)
            .or_else(|| Some(ArtistTarget::ByName(trimmed.to_string())));
    }
    if let Some(aid) = aid {
        if let Some(uploader) = track
            .uploader_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if artist_names_match(uploader, trimmed) {
                return Some(ArtistTarget::ById(aid));
            }
        }
    }
    Some(ArtistTarget::ByName(trimmed.to_string()))
}

fn permalink_slug(url: &str) -> Option<&str> {
    let stripped = url.trim().trim_end_matches('/');
    let slug = stripped.rsplit('/').next()?;
    (!slug.is_empty() && !slug.contains('.')).then_some(slug)
}

#[derive(Debug, Clone, Copy)]
struct ArtistCandidate {
    id: u64,
    verified: bool,
    tier: u8, // 2 = exact strict name match, 1 = compact name match (not slug-only), 0 = slug-only
    has_tracks: bool,
    followers: u64,
}

impl ArtistCandidate {
    fn sort_key(&self) -> (u8, u8, u8, u64) {
        (
            u8::from(self.verified),
            self.tier,
            u8::from(self.has_tracks),
            self.followers,
        )
    }
}

/// Picks the best **unambiguous** SoundCloud profile ID for a co-artist name lookup.
///
/// Returns `None` when no exact/compact match exists, when only empty listener accounts match,
/// or when two competing profiles are too close to disambiguate safely — letting the UI fall
/// back cleanly to `Search -> Artists` so the user can choose.
pub fn pick_best_artist_match(query: &str, users: &[UserProfile]) -> Option<u64> {
    let q_strict = normalize_artist_strict(query);
    let q_compact = normalize_artist_compact(query);
    if q_strict.is_empty() {
        return None;
    }
    let allow_compact = q_compact.chars().count() >= 3;

    let mut candidates: Vec<ArtistCandidate> = Vec::new();
    for user in users {
        if user.id == 0 {
            continue;
        }
        // Reject unverified empty listener accounts (0 tracks and 0 playlists) so we fall back
        // to Artists search instead of auto-opening a dead squatter profile.
        if !user.verified && user.track_count == 0 && user.playlist_count == 0 {
            continue;
        }

        let exact_match = normalize_artist_strict(&user.username) == q_strict
            || (!user.full_name.is_empty() && normalize_artist_strict(&user.full_name) == q_strict);
        let compact_name_match = !exact_match
            && allow_compact
            && (normalize_artist_compact(&user.username) == q_compact
                || (!user.full_name.is_empty()
                    && normalize_artist_compact(&user.full_name) == q_compact));
        let slug_only_match = !exact_match
            && !compact_name_match
            && allow_compact
            && user
                .permalink_url
                .as_deref()
                .and_then(permalink_slug)
                .is_some_and(|slug| normalize_artist_compact(slug) == q_compact);

        let tier: u8 = if exact_match {
            2
        } else if compact_name_match {
            1
        } else if slug_only_match && user.verified {
            0
        } else {
            continue;
        };

        candidates.push(ArtistCandidate {
            id: user.id,
            verified: user.verified,
            tier,
            has_tracks: user.track_count > 0,
            followers: user.followers_count,
        });
    }

    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.sort_key()));
    let top = candidates[0];
    let second = candidates.get(1).copied();

    // Case 1: Official verified match. Auto-open unless another verified account shares the same tier.
    if top.verified {
        if second.is_some_and(|s| s.verified && s.tier == top.tier) {
            return None;
        }
        return Some(top.id);
    }

    // Case 2: Unverified exact match (`tier == 2`). Auto-open if sole exact match, or clearly dominant
    // (>= 5x followers of the runner-up exact match and >= 500 followers).
    if top.tier == 2 {
        return match second.filter(|s| s.tier == 2) {
            None => Some(top.id),
            Some(runner_up)
                if top.followers >= 500 && top.followers >= runner_up.followers.saturating_mul(5) =>
            {
                Some(top.id)
            }
            Some(_) => None,
        };
    }

    // Case 3: Unverified compact display-name match (`tier == 1`). Require sole match with tracks
    // and non-trivial audience so ambiguous/fan accounts fall back to Artists search.
    if top.tier == 1 && second.is_none() && top.has_tracks && top.followers >= 100 {
        return Some(top.id);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(artist: &str, artist_id: Option<u64>, uploader_name: Option<&str>) -> Track {
        Track {
            id: 1,
            title: "Song".to_string(),
            artist: artist.to_string(),
            artist_id,
            uploader_name: uploader_name.map(str::to_string),
            ..Track::default()
        }
    }

    fn mk_user(
        id: u64,
        username: &str,
        full_name: Option<&str>,
        slug: &str,
        verified: bool,
        followers: u64,
        tracks: u64,
    ) -> UserProfile {
        UserProfile {
            id,
            urn: format!("soundcloud:users:{id}"),
            username: username.to_string(),
            full_name: full_name.unwrap_or_default().to_string(),
            description: None,
            city: None,
            country_code: None,
            avatar_url: None,
            banner_url: None,
            permalink_url: Some(format!("https://soundcloud.com/{slug}")),
            followers_count: followers,
            followings_count: 0,
            track_count: tracks,
            playlist_count: 0,
            likes_count: 0,
            verified,
            is_following: false,
        }
    }

    #[test]
    fn parses_multi_artist_collaborations_and_preserves_exact_separators() {
        let segs = parse_artist_segments("Sơn Tùng M-TP, Snoop Dogg", Some("Sơn Tùng M-TP"));
        assert_eq!(
            segs,
            vec![
                ArtistSegment {
                    sep_before: "",
                    name: "Sơn Tùng M-TP",
                    sep_after: "",
                },
                ArtistSegment {
                    sep_before: ", ",
                    name: "Snoop Dogg",
                    sep_after: "",
                },
            ]
        );

        let vn = parse_artist_segments("HIEUTHUHAI, HURRYKNG, NEGAV & MANBO", Some("HIEUTHUHAI"));
        assert_eq!(
            vn.iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![
                ("", "HIEUTHUHAI", ""),
                (", ", "HURRYKNG", ""),
                (", ", "NEGAV", ""),
                (" & ", "MANBO", ""),
            ]
        );

        let oxford = parse_artist_segments("HIEUTHUHAI, HURRYKNG, & MANBO", Some("HIEUTHUHAI"));
        assert_eq!(
            oxford
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![
                ("", "HIEUTHUHAI", ""),
                (", ", "HURRYKNG", ""),
                (", & ", "MANBO", ""),
            ]
        );

        let feat = parse_artist_segments("ODESZA feat. Bettye LaVette", Some("ODESZA"));
        assert_eq!(
            feat.iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "ODESZA", ""), (" feat. ", "Bettye LaVette", "")]
        );

        let paren_feat = parse_artist_segments("Đen (feat. JustaTee, Binz)", Some("Đen"));
        assert_eq!(
            paren_feat
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![
                ("", "Đen", ""),
                (" (feat. ", "JustaTee", ""),
                (", ", "Binz", ")"),
            ]
        );

        let paren_chain = parse_artist_segments("Đen (feat. JustaTee) & Binz", Some("Đen"));
        assert_eq!(
            paren_chain
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![
                ("", "Đen", ""),
                (" (feat. ", "JustaTee", ")"),
                (" & ", "Binz", ""),
            ]
        );

        let paren_suffix = parse_artist_segments("Đen (feat. JustaTee) (Prod. X)", Some("Đen"));
        assert_eq!(
            paren_suffix
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Đen", ""), (" (feat. ", "JustaTee", ") (Prod. X)")]
        );

        let nested_paren = parse_artist_segments("Đen (feat. A (Live))", Some("Đen"));
        assert_eq!(
            nested_paren
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Đen", ""), (" (feat. ", "A (Live)", ")")]
        );

        let trailing_comma = parse_artist_segments("Đen (feat. JustaTee, )", Some("Đen"));
        assert_eq!(
            trailing_comma
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Đen", ""), (" (feat. ", "JustaTee", ", )")]
        );

        let amp_collab = parse_artist_segments("Calvin Harris & Dua Lipa", Some("Calvin Harris"));
        assert_eq!(
            amp_collab
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Calvin Harris", ""), (" & ", "Dua Lipa", "")]
        );

        let x_collab = parse_artist_segments("tlinh x Low G", Some("tlinh"));
        assert_eq!(
            x_collab
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "tlinh", ""), (" x ", "Low G", "")]
        );
    }

    #[test]
    fn protects_single_artist_names_with_commas_ampersands_slashes_and_x() {
        for (artist, uploader) in [
            ("Tyler, The Creator", None),
            ("Above & Beyond", None),
            ("Above & Beyond", Some("Above & Beyond")),
            ("Earth, Wind & Fire", Some("Earth, Wind & Fire")),
            ("Florence + The Machine", Some("Official Label")),
            ("W/n", None),
            ("AC/DC", Some("Sony Music")),
            ("XXXTENTACION", Some("Empire")),
            ("Artist (Official)", Some("Label")),
            ("Project X Music", Some("Official Label")),
            ("Generation X Band", Some("Official Label")),
            ("Artist x Official", Some("Official Label")),
            ("Artist A, & Beyond", Some("Official Label")),
        ] {
            assert_eq!(
                parse_artist_segments(artist, uploader),
                vec![ArtistSegment {
                    sep_before: "",
                    name: artist,
                    sep_after: "",
                }],
                "should NOT split single artist `{artist}`"
            );
        }
    }

    #[test]
    fn parses_rtl_arabic_multi_artist_names_cleanly() {
        let segs = parse_artist_segments("أحمد, محمد", Some("أحمد"));
        assert_eq!(
            segs.iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "أحمد", ""), (", ", "محمد", "")]
        );
    }

    #[test]
    fn enforces_character_count_not_utf8_bytes_for_compact_matching() {
        assert!(!artist_names_match("光", "光!"));
        assert!(artist_names_match("光", "光"));
        assert!(artist_names_match("Sơn Tùng M-TP", "Son Tung M-TP"));
    }

    #[test]
    fn protects_uploader_band_name_with_internal_separators_inside_collaborations() {
        let first =
            parse_artist_segments("Earth, Wind & Fire, Guest", Some("Earth, Wind & Fire"));
        assert_eq!(
            first
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Earth, Wind & Fire", ""), (", ", "Guest", "")]
        );

        let second =
            parse_artist_segments("Guest, Earth, Wind & Fire", Some("Earth, Wind & Fire"));
        assert_eq!(
            second
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Guest", ""), (", ", "Earth, Wind & Fire", "")]
        );

        let featured = parse_artist_segments(
            "Guest (feat. Earth, Wind & Fire)",
            Some("Earth, Wind & Fire"),
        );
        assert_eq!(
            featured
                .iter()
                .map(|s| (s.sep_before, s.name, s.sep_after))
                .collect::<Vec<_>>(),
            vec![("", "Guest", ""), (" (feat. ", "Earth, Wind & Fire", ")")]
        );
    }

    #[test]
    fn resolves_each_co_artist_to_exact_target_instead_of_always_first_artist() {
        // Uploader is artist #2 ("JustaTee"), NOT artist #1 ("Đen"):
        let t = mk_track("Đen, JustaTee", Some(777), Some("JustaTee"));
        assert_eq!(
            resolve_segment_target(&t, "Đen", 2),
            Some(ArtistTarget::ByName("Đen".to_string()))
        );
        assert_eq!(
            resolve_segment_target(&t, "JustaTee", 2),
            Some(ArtistTarget::ById(777))
        );

        // Label channel uploader ("88rising"): neither artist gets routed to label ID 888!
        let label_t = mk_track("Rich Brian, NIKI", Some(888), Some("88rising"));
        assert_eq!(
            resolve_segment_target(&label_t, "Rich Brian", 2),
            Some(ArtistTarget::ByName("Rich Brian".to_string()))
        );
        assert_eq!(
            resolve_segment_target(&label_t, "NIKI", 2),
            Some(ArtistTarget::ByName("NIKI".to_string()))
        );

        // Legacy cached track (`uploader_name == None`): do NOT infer uploader from segment 0
        // because `artist_id` could belong to artist #2 or a label; resolve both safely by name.
        let legacy = mk_track("Đen, JustaTee", Some(555), None);
        assert_eq!(
            resolve_segment_target(&legacy, "Đen", 2),
            Some(ArtistTarget::ByName("Đen".to_string()))
        );
        assert_eq!(
            resolve_segment_target(&legacy, "JustaTee", 2),
            Some(ArtistTarget::ByName("JustaTee".to_string()))
        );

        // Single-artist track still routes directly via `ById` with 0 extra requests.
        let solo = mk_track("Đen", Some(555), None);
        assert_eq!(resolve_segment_target(&solo, "Đen", 1), Some(ArtistTarget::ById(555)));

        // Diacritic-folded uploader match ("Son Tung M-TP" <-> "Sơn Tùng M-TP").
        let vn_t = mk_track("Sơn Tùng M-TP, Snoop Dogg", Some(101), Some("Son Tung M-TP"));
        assert_eq!(
            resolve_segment_target(&vn_t, "Sơn Tùng M-TP", 2),
            Some(ArtistTarget::ById(101))
        );
        assert_eq!(
            resolve_segment_target(&vn_t, "Snoop Dogg", 2),
            Some(ArtistTarget::ByName("Snoop Dogg".to_string()))
        );
    }

    #[test]
    fn best_artist_match_prefers_unambiguous_verified_and_falls_back_on_ties() {
        let candidates = vec![
            mk_user(10, "JustaTee Fan Club", None, "justateefan", false, 50_000, 12),
            mk_user(20, "JustaTee", None, "justatee-fake", false, 500, 2),
            mk_user(30, "JustaTee", None, "justatee", true, 120_000, 45),
        ];
        assert_eq!(pick_best_artist_match("JustaTee", &candidates), Some(30));

        // Two verified exact matches with identical name -> ambiguous -> fallback (`None`).
        let verified_tie = vec![
            mk_user(31, "Nova", None, "nova-uk", true, 80_000, 20),
            mk_user(32, "Nova", None, "nova-us", true, 85_000, 25),
        ];
        assert_eq!(pick_best_artist_match("Nova", &verified_tie), None);

        // Unverified exact match with clear dominance (>=5x followers & >=500) -> auto-open.
        let unverified_clear = vec![
            mk_user(41, "Low G", None, "lowg-official", false, 60_000, 35),
            mk_user(42, "Low G", None, "lowg-fan", false, 400, 3),
        ];
        assert_eq!(pick_best_artist_match("Low G", &unverified_clear), Some(41));

        // Two close unverified exact matches -> ambiguous -> fallback (`None`).
        let unverified_close = vec![
            mk_user(51, "KAI", None, "kai-1", false, 4_000, 10),
            mk_user(52, "KAI", None, "kai-2", false, 2_500, 8),
        ];
        assert_eq!(pick_best_artist_match("KAI", &unverified_close), None);

        // Unverified slug-only match with mismatched display name -> fallback (`None`).
        let slug_only = vec![mk_user(
            61,
            "Random DJ",
            None,
            "justatee",
            false,
            10_000,
            15,
        )];
        assert_eq!(pick_best_artist_match("JustaTee", &slug_only), None);

        // Vietnamese diacritic folding matches ASCII SoundCloud username/slug.
        let vn_users = vec![mk_user(
            44,
            "Son Tung M-TP",
            Some("Sơn Tùng M-TP"),
            "sontungmtp",
            true,
            900_000,
            30,
        )];
        assert_eq!(
            pick_best_artist_match("Sơn Tùng M-TP", &vn_users),
            Some(44)
        );

        // Unrelated fan/repost accounts and empty zero-music squatter accounts must return None
        // so UI falls back cleanly to Search -> Artists.
        let unrelated = vec![
            mk_user(91, "Chill Remix 2026", None, "chillremix", false, 99_000, 100),
            mk_user(92, "JustaTee Lyrics", None, "justateelyrics", false, 20_000, 80),
            mk_user(93, "JustaTee", None, "justatee-listener", false, 15, 0),
        ];
        assert_eq!(pick_best_artist_match("JustaTee", &unrelated), None);
    }
}
