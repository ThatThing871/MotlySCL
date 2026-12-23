// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Critically/under-damped second-order spring physics for tactile UI motion
//! (sidebar active-tab indicator, layout switcher pill, Play/Pause & transport buttons).
//!
//! Automatically settles cleanly to the exact target with zero velocity and stops
//! requesting repaints so the event loop stays at `0% CPU` when idle.

use std::cell::Cell;

use egui::{Context, Id};

use crate::ui::theme::backdrop_effects_enabled;

const MAX_DT_SECS: f32 = 0.05;
const SUBSTEP_SECS: f32 = 1.0 / 120.0;

thread_local! {
    static SPRING_ACTIVE_THIS_FRAME: Cell<bool> = const { Cell::new(false) };
}

/// Resets the per-frame active-spring flag at the beginning of `MotlyApp::update`.
pub(crate) fn begin_frame() {
    SPRING_ACTIVE_THIS_FRAME.with(|flag| flag.set(false));
}

/// Marks a UI spring / transition active on the current frame so `runner.rs` preserves
/// full native VSync cadence without applying the free-hover throttle or idle sleep clamp.
pub(crate) fn mark_active() {
    SPRING_ACTIVE_THIS_FRAME.with(|flag| flag.set(true));
}

/// Returns `true` if any UI spring moved or was triggered during the current frame.
pub(crate) fn any_active_this_frame() -> bool {
    SPRING_ACTIVE_THIS_FRAME.with(Cell::get)
}

/// Reads the current cached spring position without advancing or allocating state.
pub(crate) fn peek_f32(ctx: &Context, id: Id) -> Option<f32> {
    ctx.data(|d| d.get_temp::<SpringState>(id).map(|s| s.pos))
}

/// Caps elapsed spring time by `egui::InputState::stable_dt` as well as `MAX_DT_SECS`
/// so the first frame after reactive idle sleep ramps smoothly from rest instead of
/// teleporting `50ms` in a single frame.
pub(crate) fn effective_spring_dt(raw_dt: f32, stable_dt: f32, at_target: bool) -> f32 {
    let clamped_raw = if raw_dt.is_finite() {
        raw_dt.clamp(0.0, MAX_DT_SECS)
    } else {
        0.0
    };
    let safe_stable = if stable_dt.is_finite() && stable_dt > 0.0 {
        stable_dt.clamp(0.0, MAX_DT_SECS)
    } else {
        clamped_raw
    };
    let dt = clamped_raw.min(safe_stable);
    if dt <= 1e-6 && !at_target {
        SUBSTEP_SECS
    } else {
        dt
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SpringState {
    pub pos: f32,
    pub vel: f32,
    pub last_time: f64,
}

impl SpringState {
    pub const fn new(initial: f32, now: f64) -> Self {
        Self {
            pos: initial,
            vel: 0.0,
            last_time: now,
        }
    }

    /// Advances the spring toward `target` over `dt` seconds using sub-stepped
    /// semi-implicit Euler integration so high stiffness never destabilizes on frame drops.
    /// Returns `true` while still in motion (caller should request a repaint).
    pub fn step(
        &mut self,
        target: f32,
        dt: f32,
        stiffness: f32,
        damping: f32,
        pos_eps: f32,
        vel_eps: f32,
    ) -> bool {
        if !target.is_finite() {
            self.vel = 0.0;
            return false;
        }
        if !self.pos.is_finite() || !self.vel.is_finite() {
            self.pos = target;
            self.vel = 0.0;
            return false;
        }

        let total_dt = dt.clamp(0.0, MAX_DT_SECS);
        if total_dt > 0.0 {
            let steps = ((total_dt / SUBSTEP_SECS).ceil() as usize).clamp(1, 8);
            let h = total_dt / (steps as f32);
            for _ in 0..steps {
                let force = -stiffness * (self.pos - target) - damping * self.vel;
                self.vel += force * h;
                self.pos += self.vel * h;
            }
        }

        if (self.pos - target).abs() <= pos_eps && self.vel.abs() <= vel_eps {
            self.pos = target;
            self.vel = 0.0;
            false
        } else {
            true
        }
    }
}

/// Evaluates a 1D physical spring stored in `egui`'s per-widget memory.
/// Returns `(position, velocity)`. When `backdrop_effects_enabled()` is `false`
/// (e.g. Ultra-Lite / Reduce Motion), snaps immediately to `target` with zero repaint overhead.
pub fn spring_f32(
    ctx: &Context,
    id: Id,
    target: f32,
    stiffness: f32,
    damping: f32,
    pos_eps: f32,
) -> (f32, f32) {
    let (now, stable_dt) = ctx.input(|i| (i.time, i.stable_dt));
    if !backdrop_effects_enabled() {
        return (target, 0.0);
    }

    let (mut state, is_new) = ctx.data_mut(|d| match d.get_temp::<SpringState>(id) {
        Some(existing) => (existing, false),
        None => (SpringState::new(target, now), true),
    });

    if is_new {
        ctx.data_mut(|d| {
            d.insert_temp(id, state);
        });
        return (target, 0.0);
    }

    let raw_dt = (now - state.last_time) as f32;
    state.last_time = now;

    let vel_eps = (pos_eps * 12.0).max(0.01);
    let at_target = (state.pos - target).abs() <= pos_eps && state.vel.abs() <= vel_eps;
    let eff_dt = effective_spring_dt(raw_dt, stable_dt, at_target);
    let moving = state.step(target, eff_dt, stiffness, damping, pos_eps, vel_eps);

    ctx.data_mut(|d| {
        d.insert_temp(id, state);
    });

    if moving {
        mark_active();
        ctx.request_repaint();
    }

    (state.pos, state.vel)
}

/// Evaluates an ephemeral 1D physical spring (popovers, drawers, modals) that inserts zero
/// state into `ctx.data` while resting at `rest_value` and removes its entry as soon as it
/// settles back at `rest_value` — guaranteeing `0 B` memory retention when closed.
#[allow(clippy::too_many_arguments)]
pub fn spring_ephemeral_f32(
    ctx: &Context,
    id: Id,
    target: f32,
    stiffness: f32,
    damping: f32,
    pos_eps: f32,
    rest_value: f32,
) -> f32 {
    if !backdrop_effects_enabled() {
        ctx.data_mut(|d| {
            d.remove_temp::<SpringState>(id);
        });
        return target;
    }
    let at_rest_target = (target - rest_value).abs() <= pos_eps;
    if at_rest_target && ctx.data(|d| d.get_temp::<SpringState>(id).is_none()) {
        return rest_value;
    }
    // Seed from `rest_value` when opening from an evicted state so the very first frame animates
    // smoothly from `rest_value -> target` instead of snapping to `target`.
    let needs_seed = !at_rest_target && ctx.data(|d| d.get_temp::<SpringState>(id).is_none());
    if needs_seed {
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| {
            d.insert_temp(id, SpringState::new(rest_value, now));
        });
    }
    let (pos, vel) = spring_f32(ctx, id, target, stiffness, damping, pos_eps);
    let vel_eps = (pos_eps * 12.0).max(0.01);
    if at_rest_target && (pos - rest_value).abs() <= pos_eps && vel.abs() <= vel_eps {
        ctx.data_mut(|d| {
            d.remove_temp::<SpringState>(id);
        });
        return rest_value;
    }
    pos
}

/// Critically-damped ephemeral `0.0..=1.0` spring for floating popovers, drawers, and modals
/// (~200 ms open/close glide, `0 B` heap retention once settled closed).
pub fn overlay_open_spring(ctx: &Context, id_key: &'static str, open: bool) -> f32 {
    spring_ephemeral_f32(
        ctx,
        Id::new(id_key),
        if open { 1.0 } else { 0.0 },
        420.0,
        34.0,
        0.003,
        0.0,
    )
    .clamp(0.0, 1.0)
}

/// Tactile physical spring scale for Play/Pause and action buttons
/// (gentle swell on hover, crisp press compression, lively spring-back on release).
/// Ephemeral storage: never inserts state while resting at `1.0` and removes settled resting
/// entries from `ctx.data` so long sessions accumulate zero idle button entries.
pub fn spring_button_scale(ctx: &Context, id: Id, hovered: bool, pressed: bool) -> f32 {
    if !backdrop_effects_enabled() {
        return if pressed { 0.94 } else { 1.0 };
    }
    let key = id.with("sp_v2");
    let target = if pressed {
        0.90
    } else if hovered {
        1.07
    } else {
        1.0
    };
    if !hovered && !pressed {
        let has_active = ctx.data(|d| d.get_temp::<SpringState>(key).is_some());
        if !has_active {
            return 1.0;
        }
    }
    let (scale, vel) = spring_f32(ctx, key, target, 460.0, 24.0, 0.0015);
    if !hovered && !pressed && (scale - 1.0).abs() <= 0.0015 && vel.abs() <= 0.02 {
        ctx.data_mut(|d| {
            d.remove_temp::<SpringState>(key);
        });
        return 1.0;
    }
    scale.clamp(0.84, 1.14)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_cleanly_to_exact_target_with_zero_velocity() {
        let mut s = SpringState::new(0.0, 0.0);
        let mut moving = true;
        for _ in 0..180 {
            moving = s.step(120.0, 1.0 / 60.0, 380.0, 28.0, 0.15, 1.5);
            if !moving {
                break;
            }
        }
        assert!(!moving, "spring should settle cleanly within 3 seconds");
        assert_eq!(s.pos, 120.0);
        assert_eq!(s.vel, 0.0);
    }

    #[test]
    fn underdamped_spring_produces_smooth_overshoot_without_exploding() {
        let mut s = SpringState::new(1.0, 0.0);
        let mut max_pos = 1.0_f32;
        for _ in 0..90 {
            s.step(1.07, 1.0 / 60.0, 460.0, 24.0, 0.001, 0.01);
            max_pos = max_pos.max(s.pos);
            assert!(s.pos.is_finite() && s.vel.is_finite());
        }
        assert!(max_pos > 1.07, "underdamped spring should subtly overshoot");
        assert!(max_pos < 1.13, "overshoot must stay well-bounded");
        assert!((s.pos - 1.07).abs() < 0.002);
    }

    #[test]
    fn large_dt_and_non_finite_values_stay_safe() {
        let mut s = SpringState::new(10.0, 0.0);
        let _ = s.step(200.0, 5.0, 400.0, 26.0, 0.1, 1.0);
        assert!(s.pos.is_finite() && s.vel.is_finite());
        assert!(!s.step(f32::NAN, 0.016, 400.0, 26.0, 0.1, 1.0));
        assert_eq!(s.vel, 0.0);
    }

    #[test]
    fn critically_damped_spring_reverses_mid_flight_without_overshoot() {
        let mut s = SpringState::new(0.0, 0.0);
        for _ in 0..8 {
            s.step(1.0, 1.0 / 60.0, 280.0, 33.5, 0.002, 0.02);
        }
        assert!(s.pos > 0.25 && s.pos < 0.85 && s.vel > 0.0);
        // Reverse target mid-flight; momentum should decelerate smoothly back to 0.0 without exploding
        let mut moving = true;
        for _ in 0..120 {
            moving = s.step(0.0, 1.0 / 60.0, 280.0, 33.5, 0.002, 0.02);
            assert!(s.pos >= -0.02 && s.pos <= 1.02);
            if !moving {
                break;
            }
        }
        assert!(!moving);
        assert_eq!(s.pos, 0.0);
        assert_eq!(s.vel, 0.0);
    }

    #[test]
    fn effective_spring_dt_caps_idle_sleep_gap_to_stable_dt_and_seeds_zero_dt() {
        let frame_60hz = 1.0_f32 / 60.0;
        // After a long reactive idle sleep (5s raw gap), clamp to predicted stable_dt (~16.67ms)
        // instead of teleporting MAX_DT_SECS (50ms) on Frame 1.
        let after_idle = effective_spring_dt(5.0, frame_60hz, false);
        assert!((after_idle - frame_60hz).abs() < 1e-6);

        // Zero-dt wake when off target seeds one gentle 120Hz substep so motion starts cleanly.
        assert!((effective_spring_dt(0.0, frame_60hz, false) - SUBSTEP_SECS).abs() < 1e-6);
        // Zero-dt while already settled stays 0.0.
        assert_eq!(effective_spring_dt(0.0, frame_60hz, true), 0.0);
        // Non-finite / zero stable_dt falls back cleanly to clamped raw_dt.
        assert!((effective_spring_dt(0.012, f32::NAN, false) - 0.012).abs() < 1e-6);
        assert!((effective_spring_dt(0.25, 0.0, false) - MAX_DT_SECS).abs() < 1e-6);
    }

    #[test]
    fn sidebar_macos_spring_reaches_90_percent_near_220ms_without_overshoot() {
        let mut s = SpringState::new(1.0, 0.0);
        let dt = 1.0_f32 / 60.0;
        // Frame 1 with stable_dt should ramp gently (< 6% of travel), never teleport +25%.
        let moving_f1 = s.step(0.0, dt, 320.0, 35.8, 0.002, 0.024);
        assert!(moving_f1);
        assert!(
            1.0 - s.pos < 0.06,
            "first frame must ease smoothly from rest, got expand_t={}",
            1.0 - s.pos
        );
        // At ~217ms (13 frames at 60Hz), critically damped macOS spring reaches ~90% completion.
        for _ in 1..13 {
            s.step(0.0, dt, 320.0, 35.8, 0.002, 0.024);
            assert!(
                (0.0..=1.0).contains(&s.pos),
                "critically damped sidebar must not overshoot: {}",
                s.pos
            );
        }
        let expand_217ms = 1.0 - s.pos;
        assert!(
            (0.85..=0.95).contains(&expand_217ms),
            "expected ~90% near 220ms, got {expand_217ms}"
        );
        // Settles cleanly with zero residual velocity within 1 second.
        let mut moving = true;
        for _ in 0..60 {
            moving = s.step(0.0, dt, 320.0, 35.8, 0.002, 0.024);
            assert!((0.0..=1.0).contains(&s.pos));
            if !moving {
                break;
            }
        }
        assert!(!moving);
        assert_eq!(s.pos, 0.0);
        assert_eq!(s.vel, 0.0);
    }

    #[test]
    fn active_spring_flag_resets_per_frame() {
        begin_frame();
        assert!(!any_active_this_frame());
        mark_active();
        assert!(any_active_this_frame());
        begin_frame();
        assert!(!any_active_this_frame());
    }
}
