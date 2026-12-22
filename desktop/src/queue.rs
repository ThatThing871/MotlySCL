// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Smart Queue index & manual "Up Next" region management.
//!
//! Tracks a zero-allocation `manual_count: usize` boundary immediately following the
//! active `queue_index`, so:
//! - **Play Next** inserts at the head of the manual region (`cur + 1`).
//! - **Add to Queue** appends to the end of the manual region (`cur + 1 + manual_count`),
//!   *ahead* of remaining playlist/autoplay/radio tracks rather than at the very bottom.
//! - Optional `keep_manual_queue_on_play` preserves queued manual tracks when switching
//!   to another playlist or song.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;

use crate::models::Track;

/// Returns the valid index range `[start..end)` of manually queued tracks inside `queue`.
pub fn manual_queue_range(
    queue_len: usize,
    queue_index: Option<usize>,
    manual_count: usize,
) -> Range<usize> {
    let start = match queue_index {
        Some(cur) => cur.saturating_add(1).min(queue_len),
        None => 0,
    };
    let end = start.saturating_add(manual_count).min(queue_len);
    start..end
}

/// Clamps `manual_count` so it never exceeds the remaining slots after `queue_index`.
pub fn clamp_manual_count(
    queue_len: usize,
    queue_index: Option<usize>,
    manual_count: usize,
) -> usize {
    manual_queue_range(queue_len, queue_index, manual_count).len()
}

/// Inserts `track` at the front of the manual Up-Next region (immediately after the current track).
pub fn insert_play_next(
    queue: &mut Vec<Track>,
    queue_index: Option<usize>,
    manual_count: &mut usize,
    track: Track,
) {
    let clamped = clamp_manual_count(queue.len(), queue_index, *manual_count);
    let insert_at = match queue_index {
        Some(cur) => cur.saturating_add(1).min(queue.len()),
        None => 0,
    };
    queue.insert(insert_at, track);
    *manual_count = clamp_manual_count(queue.len(), queue_index, clamped.saturating_add(1));
}

/// Appends `track` to the end of the manual Up-Next region — in FIFO order ahead of remaining
/// playlist/radio/autoplay tracks.
pub fn insert_add_to_queue(
    queue: &mut Vec<Track>,
    queue_index: Option<usize>,
    manual_count: &mut usize,
    track: Track,
) {
    let range = manual_queue_range(queue.len(), queue_index, *manual_count);
    let insert_at = range.end.min(queue.len());
    queue.insert(insert_at, track);
    *manual_count = clamp_manual_count(queue.len(), queue_index, range.len().saturating_add(1));
}

/// Updates `manual_count` when playback advances or jumps from `old_index` to `new_index`.
pub fn adjust_manual_on_index_change(
    old_index: Option<usize>,
    new_index: Option<usize>,
    queue_len: usize,
    manual_count: usize,
) -> usize {
    let Some(new_cur) = new_index else {
        return clamp_manual_count(queue_len, None, manual_count);
    };
    let updated = match old_index {
        Some(old_cur) if new_cur == old_cur => manual_count,
        Some(old_cur) if new_cur > old_cur => manual_count.saturating_sub(new_cur - old_cur),
        Some(_) => 0,
        None => manual_count.saturating_sub(new_cur.saturating_add(1)),
    };
    clamp_manual_count(queue_len, Some(new_cur), updated)
}

/// Updates `manual_count` after removing the element at `removed_idx` (already removed from `queue`).
pub fn adjust_manual_on_remove(
    removed_idx: usize,
    old_index: Option<usize>,
    new_queue_len: usize,
    manual_count: usize,
) -> usize {
    let old_len = new_queue_len.saturating_add(1);
    let range = manual_queue_range(old_len, old_index, manual_count);
    let next_index = match old_index {
        Some(cur) if removed_idx < cur => Some(cur - 1),
        Some(cur) if removed_idx == cur => {
            if new_queue_len == 0 {
                None
            } else {
                Some(cur.min(new_queue_len - 1))
            }
        }
        other => other,
    };
    let updated = if range.contains(&removed_idx) {
        range.len().saturating_sub(1)
    } else if old_index == Some(removed_idx) && removed_idx < new_queue_len {
        // Removing the active track promotes slot `cur + 1` (the head of the manual queue, if any)
        // into the active slot `cur`.
        range.len().saturating_sub(1)
    } else {
        range.len()
    };
    clamp_manual_count(new_queue_len, next_index, updated)
}

/// Updates `manual_count` after swapping `moved_idx` with `target_idx` inside `queue`.
///
/// Keeps the manual Up-Next region contiguous across both active-track swaps and
/// boundary-crossing moves (pushing the last manual track down leaves the manual region;
/// pulling the first playlist track up joins it).
pub fn adjust_manual_on_swap(
    moved_idx: usize,
    target_idx: usize,
    old_index: Option<usize>,
    new_index: Option<usize>,
    queue_len: usize,
    manual_count: usize,
) -> usize {
    let range = manual_queue_range(queue_len, old_index, manual_count);
    if old_index != new_index {
        // Active track moved; remaining manual tracks are strictly those after `new_index`
        // that were still inside the prior manual range.
        let updated = new_index
            .filter(|ni| range.contains(ni))
            .map_or(0, |ni| range.end.saturating_sub(ni + 1));
        return clamp_manual_count(queue_len, new_index, updated);
    }

    let moved_in = range.contains(&moved_idx);
    let target_in = range.contains(&target_idx);
    let updated = match (moved_in, target_in) {
        (true, true) | (false, false) => range.len(),
        // Pushing a manual track outside the region keeps only the contiguous prefix before it
        // (covers both adjacent move-down at `range.end - 1` and arbitrary non-adjacent swaps).
        (true, false) => moved_idx.saturating_sub(range.start),
        // Pulling the adjacent first playlist track up joins the manual region; any non-adjacent
        // swap into `target_idx` shrinks the manual prefix to stop before the foreign track.
        (false, true) => {
            if moved_idx == range.end && target_idx.saturating_add(1) == range.end {
                range.len().saturating_add(1)
            } else {
                target_idx.saturating_sub(range.start)
            }
        }
    };
    clamp_manual_count(queue_len, new_index, updated)
}

/// Copies the remaining manually queued tracks in playback order.
pub fn extract_manual_tracks(
    queue: &[Track],
    queue_index: Option<usize>,
    manual_count: usize,
) -> Vec<Track> {
    let range = manual_queue_range(queue.len(), queue_index, manual_count);
    if range.is_empty() {
        Vec::new()
    } else {
        queue[range].to_vec()
    }
}

/// Replaces the current queue with `new_list` (starting at `start_idx`), optionally preserving
/// remaining manual tracks right after the newly selected track (`start_idx + 1`).
///
/// Returns `(merged_queue, new_start_index, new_manual_count)`.
pub fn replace_queue_preserving_manual(
    old_queue: &[Track],
    old_index: Option<usize>,
    manual_count: usize,
    mut new_list: Vec<Track>,
    start_idx: usize,
    keep_manual: bool,
) -> (Vec<Track>, usize, usize) {
    if !keep_manual {
        let clamped_idx = if new_list.is_empty() {
            0
        } else {
            start_idx.min(new_list.len() - 1)
        };
        return (new_list, clamped_idx, 0);
    }

    let preserved = extract_manual_tracks(old_queue, old_index, manual_count);
    if preserved.is_empty() {
        let clamped_idx = if new_list.is_empty() {
            0
        } else {
            start_idx.min(new_list.len() - 1)
        };
        return (new_list, clamped_idx, 0);
    }

    if new_list.is_empty() {
        let tail_manual = preserved.len().saturating_sub(1);
        return (preserved, 0, tail_manual);
    }

    let clamped_idx = start_idx.min(new_list.len() - 1);
    let insert_at = clamped_idx + 1;
    let preserved_len = preserved.len();
    new_list.splice(insert_at..insert_at, preserved);
    (new_list, clamped_idx, preserved_len)
}

/// Returns the starting index inside `queue` (after the active track has been placed at `0`)
/// from which `shuffle_upcoming_queue` should randomize tracks, preserving the manual Up-Next
/// region whenever any playlist/radio track remains after it.
pub fn upcoming_shuffle_start(queue_len: usize, manual_count: usize) -> usize {
    let non_manual_start = 1usize.saturating_add(manual_count);
    if non_manual_start < queue_len {
        non_manual_start
    } else {
        1
    }
}

/// Captures the non-manual playlist/radio track-ID order before enabling Shuffle, excluding
/// the active manual Up-Next region so disabling Shuffle never duplicates tracks queued
/// manually before Shuffle was turned on. Stores only `Vec<u64>` (~8 KB per 1,000 tracks vs
/// ~1 MB for `Vec<Track>`) while preserving legitimate duplicate track IDs intact.
pub fn capture_pre_shuffle_queue(
    queue: &[Track],
    queue_index: Option<usize>,
    manual_count: usize,
) -> Vec<u64> {
    let manual = manual_queue_range(queue.len(), queue_index, manual_count);
    let mut snapshot = Vec::with_capacity(queue.len().saturating_sub(manual.len()));
    for (idx, track) in queue.iter().enumerate() {
        if !manual.contains(&idx) {
            snapshot.push(track.id);
        }
    }
    snapshot
}

/// Removes a single non-manual track-ID occurrence from the pre-shuffle snapshot when the
/// user explicitly removes a track from the shuffled queue, so disabling Shuffle does not
/// resurrect it.
pub fn remove_from_pre_shuffle_snapshot(snapshot: &mut Vec<u64>, removed_track_id: u64) {
    if let Some(pos) = snapshot.iter().position(|&id| id == removed_track_id) {
        snapshot.remove(pos);
    }
}

fn pop_by_live_index(
    pool: &mut HashMap<u64, VecDeque<(usize, Track)>>,
    id: u64,
    live_idx: usize,
) -> Option<(usize, Track)> {
    let bucket = pool.get_mut(&id)?;
    let pos = bucket.iter().position(|(idx, _)| *idx == live_idx)?;
    bucket.remove(pos)
}

/// Pops a copy for a saved snapshot ID, preferring the active slot (when requested), then
/// any pending live copy (`idx >= cur`), and falling back to historical copies (`idx < cur`)
/// only when no active/pending copy remains. This prevents an already-consumed manual copy
/// from occupying a saved slot while leaving its pending playlist copy to be appended again.
fn pop_preferred_snapshot_copy(
    pool: &mut HashMap<u64, VecDeque<(usize, Track)>>,
    id: u64,
    valid_current_idx: Option<usize>,
    prefer_active: bool,
) -> Option<(usize, Track)> {
    let bucket = pool.get_mut(&id)?;
    if let Some(cur) = valid_current_idx {
        if prefer_active {
            if let Some(pos) = bucket.iter().position(|(idx, _)| *idx == cur) {
                return bucket.remove(pos);
            }
        }
        if let Some(pos) = bucket.iter().position(|(idx, _)| *idx >= cur) {
            return bucket.remove(pos);
        }
    }
    bucket.pop_front()
}

/// Restores the pre-shuffle order from compact `original_ids` when the user turns Shuffle off,
/// reconstructing tracks via `HashMap<u64, VecDeque<(usize, Track)>>` so legitimate duplicate
/// track IDs preserve their ID sequence and multiplicity, keeping the active track selected
/// (prepending an unmatched active track before the saved playlist so `RepeatMode::Off`
/// continues through it), skipping already-consumed non-snapshot entries before
/// `current_index`, and preserving any remaining manually queued Up-Next tracks right after
/// the active track.
///
/// Note: Because the snapshot stores compact track IDs (`Vec<u64>`), duplicate occurrences of
/// the same SoundCloud `track.id` preserve ID order and multiplicity rather than distinct
/// per-slot synthetic metadata.
///
/// Returns `(restored_queue, restored_index, restored_manual_count)`.
pub fn restore_pre_shuffle_queue(
    current_queue: &[Track],
    current_index: Option<usize>,
    manual_count: usize,
    original_ids: Vec<u64>,
) -> (Vec<Track>, Option<usize>, usize) {
    if original_ids.is_empty() {
        let clamped_idx = current_index.filter(|&i| i < current_queue.len());
        let clamped_m = clamp_manual_count(current_queue.len(), clamped_idx, manual_count);
        return (current_queue.to_vec(), clamped_idx, clamped_m);
    }

    let valid_current_idx = current_index.filter(|&i| i < current_queue.len());
    let manual = manual_queue_range(current_queue.len(), valid_current_idx, manual_count);
    let active_id = valid_current_idx.map(|i| current_queue[i].id);
    let preserved_manual = extract_manual_tracks(current_queue, valid_current_idx, manual_count);

    // Bucket all non-manual tracks in `current_queue` by ID together with their live position
    // so duplicate IDs stay intact while fallback restoration can skip already-played entries
    // (`idx < valid_current_idx`) without resurrecting consumed manual tracks.
    let non_manual_len = current_queue.len().saturating_sub(manual.len());
    let mut pool: HashMap<u64, VecDeque<(usize, Track)>> = HashMap::with_capacity(non_manual_len);
    let mut unconsumed_fallback_order: Vec<(usize, u64)> = Vec::new();
    for (idx, track) in current_queue.iter().enumerate() {
        if !manual.contains(&idx) {
            if valid_current_idx.is_none_or(|cur| idx > cur) {
                unconsumed_fallback_order.push((idx, track.id));
            }
            pool.entry(track.id)
                .or_default()
                .push_back((idx, track.clone()));
        }
    }

    let mut restored: Vec<Track> = Vec::with_capacity(current_queue.len());
    let mut restored_idx: Option<usize> = None;

    for id in original_ids {
        let prefer_active = restored_idx.is_none() && active_id == Some(id);
        let popped = pop_preferred_snapshot_copy(&mut pool, id, valid_current_idx, prefer_active);

        if let Some((live_idx, track)) = popped {
            if restored_idx.is_none() && valid_current_idx == Some(live_idx) {
                restored_idx = Some(restored.len());
            }
            restored.push(track);
        }
    }

    // If the currently playing track wasn't in `original_ids` (e.g. a manually queued track
    // that became active during Shuffle), prepend it at index 0 before the saved playlist so
    // `RepeatMode::Off` continues naturally through the restored playlist.
    if restored_idx.is_none() {
        if let Some((_, active_track)) = valid_current_idx
            .and_then(|cur| pop_by_live_index(&mut pool, current_queue[cur].id, cur))
        {
            restored.insert(0, active_track);
            restored_idx = Some(0);
        }
    }

    // Preserve any unconsumed non-manual tracks added strictly after `current_index` outside
    // `original_ids` (matching by live position so played tracks before `current_index` are
    // never resurrected).
    for (live_idx, id) in unconsumed_fallback_order {
        if let Some((_, track)) = pop_by_live_index(&mut pool, id, live_idx) {
            restored.push(track);
        }
    }

    let restored_manual = if preserved_manual.is_empty() {
        0
    } else {
        let insert_at = restored_idx
            .map_or(0, |i| i.saturating_add(1))
            .min(restored.len());
        let len = preserved_manual.len();
        restored.splice(insert_at..insert_at, preserved_manual);
        clamp_manual_count(restored.len(), restored_idx, len)
    };

    (restored, restored_idx, restored_manual)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u64) -> Track {
        Track {
            id,
            urn: format!("soundcloud:tracks:{id}"),
            title: format!("Track {id}"),
            artist: "Artist".to_string(),
            ..Default::default()
        }
    }

    fn ids(list: &[Track]) -> Vec<u64> {
        list.iter().map(|t| t.id).collect()
    }

    #[test]
    fn add_to_queue_inserts_fifo_before_remaining_playlist_and_play_next_inserts_at_head() {
        let mut q = vec![track(1), track(2), track(3), track(4)];
        let cur = Some(0);
        let mut manual = 0usize;

        insert_add_to_queue(&mut q, cur, &mut manual, track(10));
        insert_add_to_queue(&mut q, cur, &mut manual, track(20));
        insert_add_to_queue(&mut q, cur, &mut manual, track(30));
        assert_eq!(ids(&q), vec![1, 10, 20, 30, 2, 3, 4]);
        assert_eq!(manual, 3);
        assert_eq!(manual_queue_range(q.len(), cur, manual), 1..4);

        // Play Next jumps strictly ahead of previously queued manual tracks.
        insert_play_next(&mut q, cur, &mut manual, track(99));
        assert_eq!(ids(&q), vec![1, 99, 10, 20, 30, 2, 3, 4]);
        assert_eq!(manual, 4);
        assert_eq!(manual_queue_range(q.len(), cur, manual), 1..5);
    }

    #[test]
    fn advancing_and_jumping_indices_consumes_or_clears_manual_region() {
        // Queue len 6: [cur=0, M1, M2, P1, P2, P3], manual=2
        assert_eq!(adjust_manual_on_index_change(Some(0), Some(0), 6, 2), 2); // Repeat One
        assert_eq!(adjust_manual_on_index_change(Some(0), Some(1), 6, 2), 1); // Entered M1
        assert_eq!(adjust_manual_on_index_change(Some(0), Some(2), 6, 2), 0); // Jumped to M2
        assert_eq!(adjust_manual_on_index_change(Some(0), Some(4), 6, 2), 0); // Jumped past manual
        assert_eq!(adjust_manual_on_index_change(Some(2), Some(1), 6, 2), 0); // Stepped backwards
    }

    #[test]
    fn removing_manual_or_active_tracks_updates_manual_count_cleanly() {
        // Queue before removal: [cur=0, M1=1, M2=2, P1=3], manual=2
        // Remove M1 -> new len 3, manual=1
        assert_eq!(adjust_manual_on_remove(1, Some(0), 3, 2), 1);
        // Remove P1 (outside manual) -> new len 3, manual=2
        assert_eq!(adjust_manual_on_remove(3, Some(0), 3, 2), 2);
        // Remove active track 0 -> M1 promoted to slot 0, manual drops from 2 to 1
        assert_eq!(adjust_manual_on_remove(0, Some(0), 3, 2), 1);
        // Remove track before active (cur=2, manual=1, old len=4 -> new len=3)
        assert_eq!(adjust_manual_on_remove(0, Some(2), 3, 1), 1);
    }

    #[test]
    fn replace_queue_preserving_manual_keeps_up_next_only_when_enabled() {
        let old = vec![track(1), track(10), track(20), track(2), track(3)];
        let new_pl = vec![track(100), track(101), track(102)];

        let (disabled_q, disabled_idx, disabled_m) =
            replace_queue_preserving_manual(&old, Some(0), 2, new_pl.clone(), 1, false);
        assert_eq!(ids(&disabled_q), vec![100, 101, 102]);
        assert_eq!(disabled_idx, 1);
        assert_eq!(disabled_m, 0);

        let (kept_q, kept_idx, kept_m) =
            replace_queue_preserving_manual(&old, Some(0), 2, new_pl, 1, true);
        assert_eq!(ids(&kept_q), vec![100, 101, 10, 20, 102]);
        assert_eq!(kept_idx, 1);
        assert_eq!(kept_m, 2);
    }

    #[test]
    fn shuffle_start_preserves_manual_region_when_playlist_tail_exists() {
        // [cur=0, M1, M2, P1, P2, P3] -> shuffle starts at index 3 (P1..=P3)
        assert_eq!(upcoming_shuffle_start(6, 2), 3);
        // [cur=0, M1, M2, P1] -> even 1 playlist track protects the manual region
        assert_eq!(upcoming_shuffle_start(4, 2), 3);
        // [cur=0, M1, M2] -> all upcoming tracks are manual -> shuffle among manual tracks (start=1)
        assert_eq!(upcoming_shuffle_start(3, 2), 1);
        // No manual tracks -> shuffle from index 1
        assert_eq!(upcoming_shuffle_start(5, 0), 1);
    }

    #[test]
    fn swap_updates_manual_count_for_active_and_boundary_crossing_moves() {
        // Queue [A(0), M1(1), M2(2), M3(3), P1(4), P2(5)], manual=3, range=1..4
        // Swapping active 0 directly with M3 at 3 leaves 0 manual tracks after index 3.
        assert_eq!(adjust_manual_on_swap(0, 3, Some(0), Some(3), 6, 3), 0);
        // Swapping active 0 with M1 at 1 leaves M2, M3 (2 manual tracks).
        assert_eq!(adjust_manual_on_swap(0, 1, Some(0), Some(1), 6, 3), 2);

        // Queue [cur(0), M1(1), M2(2), P1(3)], manual=2, range=1..3
        // Moving M2 (idx 2) down across boundary to idx 3 shrinks manual region to [M1] (1),
        // never mislabeling P1 as manual.
        assert_eq!(adjust_manual_on_swap(2, 3, Some(0), Some(0), 4, 2), 1);
        // Pulling P1 (idx 3) up into manual region (idx 2) expands manual region cleanly to 3.
        assert_eq!(adjust_manual_on_swap(3, 2, Some(0), Some(0), 4, 2), 3);
        // Swapping strictly inside manual region preserves count.
        assert_eq!(adjust_manual_on_swap(1, 2, Some(0), Some(0), 4, 2), 2);

        // Non-adjacent swaps across the boundary shrink the manual prefix before the foreign slot
        // so playlist tracks are never mislabeled as manual.
        // Queue [cur(0), M1(1), M2(2), P1(3), P2(4)], manual=2, range=1..3:
        // Swapping P2(4) into M2(2) leaves only M1(1) manual (1).
        assert_eq!(adjust_manual_on_swap(4, 2, Some(0), Some(0), 5, 2), 1);
        // Swapping P2(4) into M1(1) leaves 0 manual tracks.
        assert_eq!(adjust_manual_on_swap(4, 1, Some(0), Some(0), 5, 2), 0);
        // Swapping M1(1) out to P2(4) leaves 0 manual tracks.
        assert_eq!(adjust_manual_on_swap(1, 4, Some(0), Some(0), 5, 2), 0);
    }

    #[test]
    fn restore_pre_shuffle_queue_keeps_active_track_and_manual_region() {
        let orig_ids = vec![1, 2, 3, 4];
        // Suppose track 3 is now playing at index 0, with manual track 99 queued next.
        let shuffled = vec![track(3), track(99), track(1), track(4), track(2)];
        let (restored, idx, manual) =
            restore_pre_shuffle_queue(&shuffled, Some(0), 1, orig_ids.clone());
        assert_eq!(idx, Some(2));
        assert_eq!(manual, 1);
        assert_eq!(ids(&restored), vec![1, 2, 3, 99, 4]);

        // If the active track wasn't in the original ID snapshot, prepend it before the saved
        // playlist (with any remaining manual tracks right after it) so Repeat Off continues.
        let foreign = vec![track(77), track(88), track(1), track(2), track(3), track(4)];
        let (restored2, idx2, manual2) = restore_pre_shuffle_queue(&foreign, Some(0), 1, orig_ids);
        assert_eq!(idx2, Some(0));
        assert_eq!(manual2, 1);
        assert_eq!(ids(&restored2), vec![77, 88, 1, 2, 3, 4]);
    }

    #[test]
    fn restore_pre_shuffle_queue_skips_already_played_non_snapshot_entries() {
        // Track 99 was a manual track that already played before active track 2 (index 2).
        let live = vec![track(1), track(99), track(2)];
        let (restored, idx, manual) = restore_pre_shuffle_queue(&live, Some(2), 0, vec![1, 2]);
        assert_eq!(idx, Some(1));
        assert_eq!(manual, 0);
        assert_eq!(ids(&restored), vec![1, 2]);

        // Even if the consumed entry shares an ID with the active track, skip the consumed
        // copy and keep the active copy matched inside the original snapshot.
        let dup_consumed = vec![track(10), track(20), track(10)];
        let (restored_dup, idx_dup, manual_dup) =
            restore_pre_shuffle_queue(&dup_consumed, Some(2), 0, vec![10, 20]);
        assert_eq!(idx_dup, Some(0));
        assert_eq!(manual_dup, 0);
        assert_eq!(ids(&restored_dup), vec![10, 20]);

        // Consumed manual copy before active + pending playlist copy after active with the
        // same ID: snapshot slot must claim the pending copy so fallback does not duplicate it.
        let manual_and_pending = vec![track(1), track(2), track(3), track(2)];
        let (restored_mp, idx_mp, manual_mp) =
            restore_pre_shuffle_queue(&manual_and_pending, Some(2), 0, vec![1, 2, 3]);
        assert_eq!(idx_mp, Some(2));
        assert_eq!(manual_mp, 0);
        assert_eq!(ids(&restored_mp), vec![1, 2, 3]);

        // Unconsumed late additions strictly after active index are still preserved.
        let with_late = vec![track(2), track(1), track(88)];
        let (restored_late, idx_late, manual_late) =
            restore_pre_shuffle_queue(&with_late, Some(0), 0, vec![1, 2]);
        assert_eq!(idx_late, Some(1));
        assert_eq!(manual_late, 0);
        assert_eq!(ids(&restored_late), vec![1, 2, 88]);
    }

    #[test]
    fn capture_pre_shuffle_excludes_manual_region_and_preserves_playlist_duplicates() {
        // Queue [A(1), M1(99), B(2), A(1), C(3)], active=0, manual=1
        let pre = vec![track(1), track(99), track(2), track(1), track(3)];
        let mut snap = capture_pre_shuffle_queue(&pre, Some(0), 1);
        assert_eq!(snap, vec![1, 2, 1, 3]);

        // After shuffling tail to [A(1), M1(99), C(3), A(1), B(2)] and removing B(2):
        remove_from_pre_shuffle_snapshot(&mut snap, 2);
        let shuffled = vec![track(1), track(99), track(3), track(1)];
        let (restored, idx, manual) = restore_pre_shuffle_queue(&shuffled, Some(0), 1, snap);
        // M1 appears exactly once right after active track, B stays removed, duplicate A stays!
        assert_eq!(idx, Some(0));
        assert_eq!(manual, 1);
        assert_eq!(ids(&restored), vec![1, 99, 1, 3]);
    }

    #[test]
    fn restore_pre_shuffle_queue_preserves_duplicate_track_id_sequence() {
        let pre = vec![track(10), track(20), track(10), track(30)];
        let snap = capture_pre_shuffle_queue(&pre, Some(0), 0);
        assert_eq!(snap, vec![10, 20, 10, 30]);

        // Reversed/reordered live queue holding two copies of track 10 still restores the
        // exact ID sequence and multiplicity without losing either occurrence.
        let mut copy_a = track(10);
        copy_a.title = "Copy A".to_string();
        let mut copy_b = track(10);
        copy_b.title = "Copy B".to_string();
        let shuffled = vec![track(20), copy_b, track(30), copy_a];
        let (restored, idx, manual) = restore_pre_shuffle_queue(&shuffled, Some(0), 0, snap);
        assert_eq!(idx, Some(1));
        assert_eq!(manual, 0);
        assert_eq!(ids(&restored), vec![10, 20, 10, 30]);
    }
}
