// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Cross-platform System Tray / Menu-Bar controller.
//!
//! - **Linux**: native async `ksni` (StatusNotifierItem over D-Bus) running on MotlySCL's
//!   existing Tokio runtime with coalesced non-blocking updates, live watcher readiness, and
//!   compositor-authorized `XDG_ACTIVATION_TOKEN` capture (`ProvideXdgActivationToken`).
//! - **macOS**: native `NSStatusItem` via `tray-icon`, toggling Dock visibility on hide/show.
//! - **Windows**: Win32 `NOTIFYICONDATAW` via `tray-icon` with double-click debounce and
//!   127 UTF-16 code-unit tooltip truncation.

#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use std::sync::Mutex;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::time::Instant;

use crossbeam_channel::Sender;

use crate::audio::headless::BgAction;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos", test))]
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon.png");

/// Maximum accepted byte length for a compositor-issued `XDG_ACTIVATION_TOKEN`.
const MAX_ACTIVATION_TOKEN_LEN: usize = 256;

/// Minimum cooldown (in milliseconds) after restoring the window from the system tray before
/// a subsequent left-click on the tray icon is allowed to hide it again. Prevents a standard
/// Windows/Linux double-click on the tray icon from showing on click #1 and immediately hiding
/// on click #2.
#[cfg(any(target_os = "windows", target_os = "linux", test))]
pub(super) const RESTORE_TO_HIDE_DEBOUNCE_MS: u64 = 600;

/// Thread-safe monotonic click debouncer shared between tray icon click & menu callbacks.
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Clone)]
pub(super) struct RestoreDebounce {
    epoch: Instant,
    last_restore_ms: Arc<AtomicU64>,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
impl RestoreDebounce {
    pub(super) fn new() -> Self {
        Self {
            epoch: Instant::now(),
            last_restore_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    fn now_ms(&self) -> u64 {
        // +1 so a recorded timestamp is always non-zero (0 = never restored yet).
        self.epoch.elapsed().as_millis().min(u64::MAX as u128 - 1) as u64 + 1
    }

    pub(super) fn mark_restored(&self) {
        self.last_restore_ms.store(self.now_ms(), Ordering::Release);
    }

    pub(super) fn can_hide_on_click(&self) -> bool {
        let last = self.last_restore_ms.load(Ordering::Acquire);
        should_allow_hide_after_restore(last, self.now_ms())
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
pub(super) fn should_allow_hide_after_restore(last_restore_ms: u64, now_ms: u64) -> bool {
    last_restore_ms == 0 || now_ms.saturating_sub(last_restore_ms) >= RESTORE_TO_HIDE_DEBOUNCE_MS
}

/// Validates and trims an external activation token (`XDG_ACTIVATION_TOKEN` /
/// `DESKTOP_STARTUP_ID`), rejecting empty, oversized, or non-graphic ASCII values.
pub fn sanitize_activation_token(token: Option<String>) -> Option<String> {
    let raw = token?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ACTIVATION_TOKEN_LEN
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Explicit intent carried with each tray-to-runner wake event so queued
/// Hide/Show/Action wakes never steal or invert each other's meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayWakeIntent {
    Show { activation_token: Option<String> },
    Hide,
    Action,
}

impl TrayWakeIntent {
    pub const fn show() -> Self {
        Self::Show {
            activation_token: None,
        }
    }

    pub fn show_with_token(token: Option<String>) -> Self {
        Self::Show {
            activation_token: sanitize_activation_token(token),
        }
    }
}

pub type TrayWakeFn = Arc<dyn Fn(TrayWakeIntent) + Send + Sync>;

#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowRequested,
    PlayPause,
    Next,
    Previous,
    Quit,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos", test))]
pub(super) fn decode_tray_icon_rgba(px: u32) -> Option<Vec<u8>> {
    let decoded = image::load_from_memory(ICON_PNG).ok()?.to_rgba8();
    Some(
        image::imageops::resize(&decoded, px, px, image::imageops::FilterType::Triangle).into_raw(),
    )
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn rgba_to_argb_network_order(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
}

/// Escapes `_` to `__` for DBusMenu (`com.canonical.dbusmenu`) labels so literal
/// underscores are never stripped or interpreted as mnemonic access keys.
#[cfg(any(target_os = "linux", test))]
pub(super) fn escape_dbusmenu_label(label: &str) -> String {
    if label.contains('_') {
        label.replace('_', "__")
    } else {
        label.to_string()
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) fn format_tray_tooltip(track: Option<(&str, &str)>) -> String {
    match track {
        Some((title, artist)) if !artist.is_empty() => format!("MotlySCL — {title} ({artist})"),
        Some((title, _)) => format!("MotlySCL — {title}"),
        None => "MotlySCL".to_string(),
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn format_tray_tooltip_description(track: Option<(&str, &str)>) -> String {
    match track {
        Some((title, artist)) if !artist.is_empty() => format!("{title} ({artist})"),
        Some((title, _)) => title.to_string(),
        None => String::new(),
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
pub(super) fn handle_toggle_action(
    hidden: &AtomicBool,
    minimized: &AtomicBool,
    #[cfg(any(target_os = "windows", target_os = "linux"))] debounce: &RestoreDebounce,
    action_tx: &Sender<TrayAction>,
    wake: &TrayWakeFn,
    activation_token: Option<String>,
) {
    if hidden.load(Ordering::Acquire) || minimized.load(Ordering::Acquire) {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        debounce.mark_restored();
        let _ = action_tx.send(TrayAction::ShowRequested);
        wake(TrayWakeIntent::show_with_token(activation_token));
    } else {
        wake(TrayWakeIntent::Hide);
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
pub(super) fn dispatch_playback_or_quit(
    action: TrayAction,
    hidden: &AtomicBool,
    quit_flag: &AtomicBool,
    action_tx: &Sender<TrayAction>,
    bg_tx: &Mutex<Option<Sender<BgAction>>>,
    wake: &TrayWakeFn,
) {
    if action == TrayAction::Quit {
        quit_flag.store(true, Ordering::Release);
        hidden.store(false, Ordering::Release);
        let _ = action_tx.send(TrayAction::Quit);
        wake(TrayWakeIntent::Action);
        return;
    }

    let background = hidden.load(Ordering::Acquire) && !matches!(action, TrayAction::ShowRequested);
    if background {
        if let Some(tx) = bg_tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let bg = match action {
                TrayAction::PlayPause => Some(BgAction::Toggle),
                TrayAction::Next => Some(BgAction::Next),
                TrayAction::Previous => Some(BgAction::Previous),
                TrayAction::ShowRequested | TrayAction::Quit => None,
            };
            if let Some(bg) = bg {
                let _ = tx.send(bg);
            }
        }
    } else {
        let _ = action_tx.send(action);
        wake(TrayWakeIntent::Action);
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) struct TrayIconMenuItems {
    pub toggle: tray_icon::menu::MenuItem,
    pub play: tray_icon::menu::MenuItem,
    pub next: tray_icon::menu::MenuItem,
    pub previous: tray_icon::menu::MenuItem,
    pub quit: tray_icon::menu::MenuItem,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) struct TrayIconMenuIds {
    pub toggle: tray_icon::menu::MenuId,
    pub play: tray_icon::menu::MenuId,
    pub next: tray_icon::menu::MenuId,
    pub previous: tray_icon::menu::MenuId,
    pub quit: tray_icon::menu::MenuId,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn build_tray_icon_menu() -> (tray_icon::menu::Menu, TrayIconMenuItems, TrayIconMenuIds)
{
    use crate::i18n::{tr, Language};
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};

    let labels = tr(Language::English);
    let menu = Menu::new();
    let toggle = MenuItem::new(labels.tray_hide, true, None);
    let play = MenuItem::new(labels.tray_play_pause, true, None);
    let next = MenuItem::new(labels.tray_next, true, None);
    let previous = MenuItem::new(labels.tray_prev, true, None);
    let quit = MenuItem::new(labels.tray_quit, true, None);
    let ids = TrayIconMenuIds {
        toggle: toggle.id().clone(),
        play: play.id().clone(),
        next: next.id().clone(),
        previous: previous.id().clone(),
        quit: quit.id().clone(),
    };
    let _ = menu.append(&toggle);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&play);
    let _ = menu.append(&next);
    let _ = menu.append(&previous);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit);

    (
        menu,
        TrayIconMenuItems {
            toggle,
            play,
            next,
            previous,
            quit,
        },
        ids,
    )
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn resolve_tray_icon_menu_action(
    id: &tray_icon::menu::MenuId,
    ids: &TrayIconMenuIds,
) -> Option<TrayAction> {
    if *id == ids.play {
        Some(TrayAction::PlayPause)
    } else if *id == ids.next {
        Some(TrayAction::Next)
    } else if *id == ids.previous {
        Some(TrayAction::Previous)
    } else if *id == ids.quit {
        Some(TrayAction::Quit)
    } else {
        None
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn sync_tray_icon_menu_language(
    items: &TrayIconMenuItems,
    lang: crate::i18n::Language,
    is_hidden_or_min: bool,
    playing: bool,
) {
    let labels = crate::i18n::tr(lang);
    items.toggle.set_text(if is_hidden_or_min {
        labels.tray_show
    } else {
        labels.tray_hide
    });
    items.play.set_text(if playing {
        labels.tray_pause
    } else {
        labels.tray_play
    });
    items.next.set_text(labels.tray_next);
    items.previous.set_text(labels.tray_prev);
    items.quit.set_text(labels.tray_quit);
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
mod stub {
    use super::*;
    use crate::i18n::Language;

    pub struct TrayController {
        hidden: Arc<AtomicBool>,
        quit_flag: Arc<AtomicBool>,
    }

    impl TrayController {
        pub fn init(
            _hwnd: Option<isize>,
            _action_tx: Sender<TrayAction>,
            hidden: Arc<AtomicBool>,
            _repaint: TrayWakeFn,
            _rt: tokio::runtime::Handle,
        ) -> Option<Self> {
            let _ = hidden;
            None
        }

        pub fn is_available(&self) -> bool {
            false
        }

        pub fn attach_headless_tx(&self, _tx: Sender<BgAction>) {}

        pub fn set_language(&self, _lang: Language) {}

        pub fn hide_now(&self) {
            self.hidden.store(true, Ordering::Release);
        }

        pub fn mark_minimized(&self) {}

        pub fn mark_shown(&self) {}

        pub fn quit_requested(&self) -> bool {
            self.quit_flag.load(Ordering::Acquire)
        }

        pub fn update_now_playing(&self, _track: Option<(&str, &str)>, _playing: bool) {}
    }
}

#[cfg(target_os = "linux")]
pub use linux::TrayController;
#[cfg(target_os = "macos")]
pub use macos::TrayController;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub use stub::TrayController;
#[cfg(target_os = "windows")]
pub use windows::TrayController;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_debounce_blocks_double_click_bounce_back_to_tray() {
        assert!(should_allow_hide_after_restore(0, 100));
        assert!(!should_allow_hide_after_restore(1_000, 1_120));
        assert!(!should_allow_hide_after_restore(
            1_000,
            1_000 + RESTORE_TO_HIDE_DEBOUNCE_MS - 1
        ));
        assert!(should_allow_hide_after_restore(
            1_000,
            1_000 + RESTORE_TO_HIDE_DEBOUNCE_MS
        ));
    }

    #[test]
    fn sanitize_activation_token_rejects_empty_oversized_and_control_bytes() {
        assert_eq!(sanitize_activation_token(None), None);
        assert_eq!(sanitize_activation_token(Some("   ".into())), None);
        assert_eq!(
            sanitize_activation_token(Some("kwin-1234-abcd".into())),
            Some("kwin-1234-abcd".into())
        );
        assert_eq!(
            sanitize_activation_token(Some("  kwin-token\n".into())),
            Some("kwin-token".into())
        );
        assert_eq!(sanitize_activation_token(Some("bad token".into())), None);
        assert_eq!(sanitize_activation_token(Some("bad\rtoken".into())), None);
        assert_eq!(sanitize_activation_token(Some("t\u{00e9}st".into())), None);
        assert_eq!(
            sanitize_activation_token(Some("a".repeat(MAX_ACTIVATION_TOKEN_LEN + 1))),
            None
        );
        assert!(sanitize_activation_token(Some("a".repeat(MAX_ACTIVATION_TOKEN_LEN))).is_some());
    }

    #[test]
    fn format_tray_tooltip_handles_artist_and_idle() {
        assert_eq!(format_tray_tooltip(None), "MotlySCL");
        assert_eq!(format_tray_tooltip(Some(("Track", ""))), "MotlySCL — Track");
        assert_eq!(
            format_tray_tooltip(Some(("Track", "Artist"))),
            "MotlySCL — Track (Artist)"
        );
        assert_eq!(format_tray_tooltip_description(None), "");
        assert_eq!(
            format_tray_tooltip_description(Some(("Track", ""))),
            "Track"
        );
        assert_eq!(
            format_tray_tooltip_description(Some(("Track", "Artist"))),
            "Track (Artist)"
        );
    }

    #[test]
    fn rgba_to_argb_and_dbusmenu_escape_transform_correctly() {
        let mut buf = [0x11, 0x22, 0x33, 0xFF, 0xAA, 0xBB, 0xCC, 0x80];
        rgba_to_argb_network_order(&mut buf);
        assert_eq!(buf, [0xFF, 0x11, 0x22, 0x33, 0x80, 0xAA, 0xBB, 0xCC]);

        assert_eq!(escape_dbusmenu_label("Show MotlySCL"), "Show MotlySCL");
        assert_eq!(escape_dbusmenu_label("Play_Pause"), "Play__Pause");
    }
}
