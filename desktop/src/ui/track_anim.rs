// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Bounded per-track animation cache replacing `egui::AnimationManager` for virtualized
//! track rows, grid cards, and wave cards.
//!
//! Keeps entry count strictly `O(visible_rows)` while keying by each item's `egui::Id`
//! (which embeds `track.id`) so scrolling long lists never causes ghost-hover artifacts
//! or unbounded `AnimationManager` growth.

use std::cell::RefCell;
use std::collections::HashMap;

pub(crate) const SLOT_ROW_HOVER: u8 = 0;
pub(crate) const SLOT_ROW_LIKE: u8 = 1;
pub(crate) const SLOT_ROW_EXTRA: u8 = 2;
pub(crate) const SLOT_GRID_HOVER: u8 = 3;
pub(crate) const SLOT_WAVE_HOVER: u8 = 4;
pub(crate) const SLOT_WAVE_PLAY: u8 = 5;

const MAX_DT_SECS: f32 = 0.1;
const EPSILON: f32 = 1e-3;
const RETAIN_FRAMES: u64 = 2;

#[derive(Debug, Clone, Copy)]
struct Entry {
    val: f32,
    last_time: f64,
    last_seen_frame: u64,
}

#[derive(Default)]
pub(crate) struct BoundedTrackAnimCache {
    frame: u64,
    entries: HashMap<(u64, u8), Entry>,
}

impl BoundedTrackAnimCache {
    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Advances `(id_bits, slot)` toward `target` over `secs` and returns `(value, needs_repaint)`.
    ///
    /// Caps elapsed time by `stable_dt` (from `egui::InputState::stable_dt`) as well as
    /// `MAX_DT_SECS`, excluding reactive idle/sleep pauses so the first frame of a new hover
    /// transition ramps smoothly instead of snapping.
    pub(crate) fn step(
        &mut self,
        now: f64,
        stable_dt: f32,
        key: (u64, u8),
        target: bool,
        secs: f32,
    ) -> (f32, bool) {
        let target_f = if target { 1.0_f32 } else { 0.0_f32 };
        let cur_frame = self.frame;
        let safe_stable_dt = if stable_dt.is_finite() {
            stable_dt.clamp(0.0, MAX_DT_SECS)
        } else {
            0.0
        };
        let entry = self.entries.entry(key).or_insert(Entry {
            val: target_f,
            last_time: now,
            last_seen_frame: cur_frame,
        });
        let raw_dt = (now - entry.last_time).clamp(0.0, f64::from(MAX_DT_SECS)) as f32;
        let dt = raw_dt.min(safe_stable_dt);
        entry.last_time = now;
        entry.last_seen_frame = cur_frame;
        if dt > 0.0 {
            let step = dt / secs.max(0.001);
            if entry.val < target_f {
                entry.val = (entry.val + step).min(target_f);
            } else if entry.val > target_f {
                entry.val = (entry.val - step).max(target_f);
            }
        }
        let needs_repaint = (entry.val - target_f).abs() > EPSILON;
        (entry.val, needs_repaint)
    }

    /// Retains only entries seen within the last `RETAIN_FRAMES` frames (`O(visible_rows)`).
    pub(crate) fn prune(&mut self) {
        let cur_frame = self.frame;
        self.entries
            .retain(|_, e| cur_frame.wrapping_sub(e.last_seen_frame) <= RETAIN_FRAMES);
        if self.entries.capacity() > 128 && self.entries.capacity() > self.entries.len() * 4 {
            self.entries.shrink_to_fit();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

thread_local! {
    static TRACK_ANIM_CACHE: RefCell<BoundedTrackAnimCache> =
        RefCell::new(BoundedTrackAnimCache::default());
}

pub(crate) fn begin_frame() {
    TRACK_ANIM_CACHE.with(|c| c.borrow_mut().begin_frame());
}

pub(crate) fn prune() {
    TRACK_ANIM_CACHE.with(|c| c.borrow_mut().prune());
}

pub(crate) fn clear() {
    TRACK_ANIM_CACHE.with(|c| c.borrow_mut().clear());
}

pub(crate) fn anim_bool(
    ctx: &egui::Context,
    id: egui::Id,
    slot: u8,
    target: bool,
    secs: f32,
) -> f32 {
    let (now, stable_dt) = ctx.input(|i| (i.time, i.stable_dt));
    let (val, needs_repaint) = TRACK_ANIM_CACHE.with(|c| {
        c.borrow_mut()
            .step(now, stable_dt, (id.value(), slot), target, secs)
    });
    if needs_repaint {
        ctx.request_repaint();
    }
    val
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_cache_prunes_offscreen_tracks_and_excludes_reactive_sleep() {
        let mut cache = BoundedTrackAnimCache::default();
        let frame_dt = 1.0_f32 / 60.0;

        // Simulate scrolling through 200 distinct tracks, 10 visible per frame.
        for page in 0..20u64 {
            cache.begin_frame();
            for row in 0..10u64 {
                let tid = page * 10 + row;
                let (val, repaint) = cache.step(
                    page as f64 * 0.5,
                    frame_dt,
                    (tid, SLOT_ROW_HOVER),
                    false,
                    0.13,
                );
                assert_eq!(val, 0.0);
                assert!(!repaint);
            }
            cache.prune();
            // Retained window is strictly <= 3 frames (current + 2 recent) * 10 rows = 30.
            assert!(
                cache.len() <= 30,
                "len={} exceeded visible bound",
                cache.len()
            );
        }

        // After a long reactive idle sleep (5.0s), `stable_dt` (~16.7ms) excludes the sleep
        // gap so hover starts smoothly instead of snapping near 1.0.
        cache.begin_frame();
        let (v0, r0) = cache.step(10.0, frame_dt, (999, SLOT_ROW_HOVER), false, 0.13);
        assert_eq!(v0, 0.0);
        assert!(!r0);

        cache.begin_frame();
        let (v1, r1) = cache.step(15.0, frame_dt, (999, SLOT_ROW_HOVER), true, 0.13);
        let expected = frame_dt / 0.13;
        assert!(
            (v1 - expected).abs() < 1e-4,
            "expected smooth ramp {expected:.4}, got {v1:.4}"
        );
        assert!(r1);

        // Large `stable_dt` spikes still clamp to MAX_DT_SECS (0.1s).
        cache.begin_frame();
        let (v2, r2) = cache.step(15.5, 0.5, (999, SLOT_ROW_HOVER), true, 0.20);
        assert!((v2 - (v1 + 0.5)).abs() < 1e-4);
        assert!(r2);

        // Reaching target clears repaint request.
        cache.begin_frame();
        let (v3, r3) = cache.step(15.6, 0.1, (999, SLOT_ROW_HOVER), true, 0.20);
        assert_eq!(v3, 1.0);
        assert!(!r3);

        cache.clear();
        assert_eq!(cache.len(), 0);
    }
}
