// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::sync::Mutex;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::time::Instant;

use crossbeam_channel::Sender;

use crate::audio::headless::BgAction;
use crate::i18n::Language;

/// Minimum cooldown (in milliseconds) after restoring the window from the system tray before
/// a subsequent left-click on the tray icon is allowed to hide it again. Prevents a standard
/// Windows/Linux double-click on the tray icon from showing on click #1 and immediately hiding
/// on click #2.
#[cfg(any(target_os = "windows", target_os = "linux", test))]
const RESTORE_TO_HIDE_DEBOUNCE_MS: u64 = 600;

/// Thread-safe monotonic click debouncer shared between tray icon click & menu callbacks.
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Clone)]
struct RestoreDebounce {
    epoch: Instant,
    last_restore_ms: Arc<AtomicU64>,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
impl RestoreDebounce {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            last_restore_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    fn now_ms(&self) -> u64 {
        // +1 so a recorded timestamp is always non-zero (0 = never restored yet).
        self.epoch.elapsed().as_millis().min(u64::MAX as u128 - 1) as u64 + 1
    }

    fn mark_restored(&self) {
        self.last_restore_ms.store(self.now_ms(), Ordering::Release);
    }

    fn can_hide_on_click(&self) -> bool {
        let last = self.last_restore_ms.load(Ordering::Acquire);
        should_allow_hide_after_restore(last, self.now_ms())
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
fn should_allow_hide_after_restore(last_restore_ms: u64, now_ms: u64) -> bool {
    last_restore_ms == 0 || now_ms.saturating_sub(last_restore_ms) >= RESTORE_TO_HIDE_DEBOUNCE_MS
}

/// Explicit intent carried with each tray-to-runner wake event so queued
/// Hide/Show/Action wakes never steal or invert each other's meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayWakeIntent {
    Show,
    Hide,
    Action,
}

pub type TrayWakeFn = Arc<dyn Fn(TrayWakeIntent) + Send + Sync>;

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowRequested,
    PlayPause,
    Next,
    Previous,
    Quit,
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use crate::i18n::tr;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, ShowWindow, SW_HIDE, WM_CLOSE};

    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

    pub struct TrayController {
        tray: TrayIcon,
        item_toggle: MenuItem,
        item_play: MenuItem,
        item_next: MenuItem,
        item_prev: MenuItem,
        item_quit: MenuItem,
        hwnd: isize,
        hidden: Arc<AtomicBool>,
        minimized: Arc<AtomicBool>,
        quit_flag: Arc<AtomicBool>,
        bg_tx: Arc<Mutex<Option<Sender<BgAction>>>>,
        last_tooltip: Mutex<String>,
        last_playing: AtomicBool,
        lang: Mutex<Language>,
    }

    impl TrayController {
        pub fn init(
            hwnd: Option<isize>,
            action_tx: Sender<TrayAction>,
            hidden: Arc<AtomicBool>,
            wake_tray: TrayWakeFn,
        ) -> Option<Self> {
            let hwnd = hwnd?;
            let decoded = image::load_from_memory(ICON_PNG).ok()?;
            let resized = image::imageops::resize(
                &decoded.to_rgba8(),
                32,
                32,
                image::imageops::FilterType::Triangle,
            );
            let icon = Icon::from_rgba(resized.into_raw(), 32, 32).ok()?;

            let init_s = tr(Language::English);
            let menu = Menu::new();
            let item_toggle = MenuItem::new(init_s.tray_hide, true, None);
            let item_play = MenuItem::new(init_s.tray_play_pause, true, None);
            let item_next = MenuItem::new(init_s.tray_next, true, None);
            let item_prev = MenuItem::new(init_s.tray_prev, true, None);
            let item_quit = MenuItem::new(init_s.tray_quit, true, None);

            let id_toggle = item_toggle.id().clone();
            let id_play = item_play.id().clone();
            let id_next = item_next.id().clone();
            let id_prev = item_prev.id().clone();
            let id_quit = item_quit.id().clone();

            let _ = menu.append(&item_toggle);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&item_play);
            let _ = menu.append(&item_next);
            let _ = menu.append(&item_prev);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&item_quit);

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("MotlySCL")
                .with_icon(icon)
                .with_menu_on_left_click(false)
                .build()
                .ok()?;

            let minimized = Arc::new(AtomicBool::new(false));
            let quit_flag = Arc::new(AtomicBool::new(false));
            let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
            let debounce = RestoreDebounce::new();

            // Left click / double-click on tray icon:
            // - Double-click ALWAYS restores/focuses (never hides).
            // - Single left-click restores if hidden/minimized, or hides when visible once outside
            //   the post-restore debounce window so double-clicking never bounces back to tray.
            // - Never call `ShowWindow(SW_SHOW)` directly before `runner.rs` clears `window_hidden`,
            //   or Windows dispatches `WM_PAINT` while `runner.rs` is still ignoring events.
            let hid_click = hidden.clone();
            let min_click = minimized.clone();
            let tx_click = action_tx.clone();
            let wake_click = wake_tray.clone();
            let deb_click = debounce.clone();
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    deb_click.mark_restored();
                    let _ = tx_click.send(TrayAction::ShowRequested);
                    wake_click(TrayWakeIntent::Show);
                }
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    if hid_click.load(Ordering::Acquire) || min_click.load(Ordering::Acquire) {
                        deb_click.mark_restored();
                        let _ = tx_click.send(TrayAction::ShowRequested);
                        wake_click(TrayWakeIntent::Show);
                    } else if deb_click.can_hide_on_click() {
                        wake_click(TrayWakeIntent::Hide);
                    }
                }
                _ => {}
            }));

            let hid_menu = hidden.clone();
            let min_menu = minimized.clone();
            let quit_menu = quit_flag.clone();
            let bg_menu = bg_tx.clone();
            let wake_menu = wake_tray;
            let deb_menu = debounce;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                if event.id == id_toggle {
                    if hid_menu.load(Ordering::Acquire) || min_menu.load(Ordering::Acquire) {
                        deb_menu.mark_restored();
                        let _ = action_tx.send(TrayAction::ShowRequested);
                        wake_menu(TrayWakeIntent::Show);
                    } else {
                        wake_menu(TrayWakeIntent::Hide);
                    }
                } else if event.id == id_play {
                    if hid_menu.load(Ordering::Acquire) {
                        if let Some(ref tx) = *bg_menu.lock().unwrap_or_else(|e| e.into_inner()) {
                            let _ = tx.send(BgAction::Toggle);
                        }
                    } else {
                        let _ = action_tx.send(TrayAction::PlayPause);
                        wake_menu(TrayWakeIntent::Action);
                    }
                } else if event.id == id_next {
                    if hid_menu.load(Ordering::Acquire) {
                        if let Some(ref tx) = *bg_menu.lock().unwrap_or_else(|e| e.into_inner()) {
                            let _ = tx.send(BgAction::Next);
                        }
                    } else {
                        let _ = action_tx.send(TrayAction::Next);
                        wake_menu(TrayWakeIntent::Action);
                    }
                } else if event.id == id_prev {
                    if hid_menu.load(Ordering::Acquire) {
                        if let Some(ref tx) = *bg_menu.lock().unwrap_or_else(|e| e.into_inner()) {
                            let _ = tx.send(BgAction::Previous);
                        }
                    } else {
                        let _ = action_tx.send(TrayAction::Previous);
                        wake_menu(TrayWakeIntent::Action);
                    }
                } else if event.id == id_quit {
                    quit_menu.store(true, Ordering::Release);
                    let _ = action_tx.send(TrayAction::Quit);
                    hid_menu.store(false, Ordering::Release);
                    unsafe {
                        PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                    }
                    wake_menu(TrayWakeIntent::Action);
                }
            })));

            Some(Self {
                tray,
                item_toggle,
                item_play,
                item_next,
                item_prev,
                item_quit,
                hwnd,
                hidden,
                minimized,
                quit_flag,
                bg_tx,
                last_tooltip: Mutex::new("MotlySCL".to_string()),
                last_playing: AtomicBool::new(false),
                lang: Mutex::new(Language::English),
            })
        }

        pub fn attach_headless_tx(&self, tx: Sender<BgAction>) {
            *self.bg_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        }

        pub fn set_language(&self, lang: Language) {
            *self.lang.lock().unwrap_or_else(|e| e.into_inner()) = lang;
            let s = tr(lang);
            let is_hidden =
                self.hidden.load(Ordering::Acquire) || self.minimized.load(Ordering::Acquire);
            self.item_toggle
                .set_text(if is_hidden { s.tray_show } else { s.tray_hide });
            let playing = self.last_playing.load(Ordering::Relaxed);
            self.item_play
                .set_text(if playing { s.tray_pause } else { s.tray_play });
            self.item_next.set_text(s.tray_next);
            self.item_prev.set_text(s.tray_prev);
            self.item_quit.set_text(s.tray_quit);
        }

        /// Hides the window cleanly WITHOUT calling `SetProcessWorkingSetSize(-1, -1)`
        /// (which previously evicted resident pages to 2.9 MB and caused constant page-fault CPU churn).
        pub fn hide_now(&self) {
            self.minimized.store(false, Ordering::Release);
            self.hidden.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.item_toggle.set_text(tr(lang).tray_show);
            unsafe {
                ShowWindow(self.hwnd as HWND, SW_HIDE);
            }
        }

        pub fn mark_minimized(&self) {
            self.minimized.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.item_toggle.set_text(tr(lang).tray_show);
        }

        pub fn mark_shown(&self) {
            self.minimized.store(false, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.item_toggle.set_text(tr(lang).tray_hide);
        }

        pub fn quit_requested(&self) -> bool {
            self.quit_flag.load(Ordering::Acquire)
        }

        pub fn update_now_playing(&self, track: Option<(&str, &str)>, playing: bool) {
            let prev_playing = self.last_playing.swap(playing, Ordering::Relaxed);
            if prev_playing != playing {
                let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
                let s = tr(lang);
                self.item_play
                    .set_text(if playing { s.tray_pause } else { s.tray_play });
            }
            let next_tip = match track {
                Some((title, artist)) if !artist.is_empty() => {
                    let s = format!("MotlySCL — {title} ({artist})");
                    truncate_win_tooltip(&s)
                }
                Some((title, _)) => truncate_win_tooltip(&format!("MotlySCL — {title}")),
                None => "MotlySCL".to_string(),
            };
            let mut guard = self.last_tooltip.lock().unwrap_or_else(|e| e.into_inner());
            if *guard != next_tip {
                *guard = next_tip.clone();
                let _ = self.tray.set_tooltip(Some(next_tip));
            }
        }
    }

    fn truncate_win_tooltip(s: &str) -> String {
        // Windows NOTIFYICONDATAW.szTip ceiling is 127 UTF-16 code units.
        let mut out = String::new();
        let mut units = 0usize;
        for ch in s.chars() {
            let u = ch.len_utf16();
            if units + u > 124 {
                out.push('…');
                break;
            }
            out.push(ch);
            units += u;
        }
        out
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_tray {
    use super::*;
    use crate::i18n::tr;
    use std::sync::Mutex;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    #[cfg(target_os = "linux")]
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");
    /// macOS menu-bar extras draw at 22pt (44px Retina); Linux status notifiers use 32px.
    #[cfg(target_os = "macos")]
    const ICON_PX: u32 = 44;
    #[cfg(not(target_os = "macos"))]
    const ICON_PX: u32 = 32;

    pub struct TrayController {
        _tray: TrayIcon,
        toggle: MenuItem,
        play: MenuItem,
        next: MenuItem,
        previous: MenuItem,
        quit: MenuItem,
        hidden: Arc<AtomicBool>,
        minimized: Arc<AtomicBool>,
        quit_flag: Arc<AtomicBool>,
        bg_tx: Arc<Mutex<Option<Sender<BgAction>>>>,
        lang: Mutex<Language>,
        playing: AtomicBool,
        last_tooltip: Mutex<String>,
    }

    impl TrayController {
        pub fn init(
            _hwnd: Option<isize>,
            action_tx: Sender<TrayAction>,
            hidden: Arc<AtomicBool>,
            wake: TrayWakeFn,
        ) -> Option<Self> {
            let decoded = image::load_from_memory(ICON_PNG).ok()?.to_rgba8();
            let resized = image::imageops::resize(
                &decoded,
                ICON_PX,
                ICON_PX,
                image::imageops::FilterType::Triangle,
            );
            let icon = Icon::from_rgba(resized.into_raw(), ICON_PX, ICON_PX).ok()?;

            let labels = tr(Language::English);
            let menu = Menu::new();
            let toggle = MenuItem::new(labels.tray_hide, true, None);
            let play = MenuItem::new(labels.tray_play_pause, true, None);
            let next = MenuItem::new(labels.tray_next, true, None);
            let previous = MenuItem::new(labels.tray_prev, true, None);
            let quit = MenuItem::new(labels.tray_quit, true, None);
            let (id_toggle, id_play, id_next, id_previous, id_quit) = (
                toggle.id().clone(),
                play.id().clone(),
                next.id().clone(),
                previous.id().clone(),
                quit.id().clone(),
            );

            let _ = menu.append(&toggle);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&play);
            let _ = menu.append(&next);
            let _ = menu.append(&previous);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&quit);

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("MotlySCL")
                .with_icon(icon)
                .build()
                .ok()?;

            let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
            let minimized = Arc::new(AtomicBool::new(false));
            let quit_flag = Arc::new(AtomicBool::new(false));
            #[cfg(target_os = "linux")]
            let debounce = RestoreDebounce::new();

            #[cfg(target_os = "linux")]
            {
                let hidden_click = hidden.clone();
                let min_click = minimized.clone();
                let tx_click = action_tx.clone();
                let wake_click = wake.clone();
                let deb_click = debounce.clone();
                TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        deb_click.mark_restored();
                        let _ = tx_click.send(TrayAction::ShowRequested);
                        wake_click(TrayWakeIntent::Show);
                    }
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } => {
                        if hidden_click.load(Ordering::Acquire)
                            || min_click.load(Ordering::Acquire)
                        {
                            deb_click.mark_restored();
                            let _ = tx_click.send(TrayAction::ShowRequested);
                            wake_click(TrayWakeIntent::Show);
                        } else if deb_click.can_hide_on_click() {
                            wake_click(TrayWakeIntent::Hide);
                        }
                    }
                    _ => {}
                }));
            }

            let menu_hidden = hidden.clone();
            let menu_min = minimized.clone();
            let menu_bg = bg_tx.clone();
            let menu_quit = quit_flag.clone();
            let menu_wake = wake;
            #[cfg(target_os = "linux")]
            let deb_menu = debounce;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                if event.id == id_toggle {
                    if menu_hidden.load(Ordering::Acquire) || menu_min.load(Ordering::Acquire) {
                        #[cfg(target_os = "linux")]
                        deb_menu.mark_restored();
                        let _ = action_tx.send(TrayAction::ShowRequested);
                        menu_wake(TrayWakeIntent::Show);
                    } else {
                        menu_wake(TrayWakeIntent::Hide);
                    }
                    return;
                }
                let action = if event.id == id_play {
                    Some(TrayAction::PlayPause)
                } else if event.id == id_next {
                    Some(TrayAction::Next)
                } else if event.id == id_previous {
                    Some(TrayAction::Previous)
                } else if event.id == id_quit {
                    menu_quit.store(true, Ordering::Release);
                    Some(TrayAction::Quit)
                } else {
                    None
                };

                let Some(action) = action else {
                    return;
                };
                // Quit must always reach the event loop, even while the window is
                // hidden and the loop is parked in `ControlFlow::Wait`.
                if action == TrayAction::Quit {
                    menu_hidden.store(false, Ordering::Release);
                    let _ = action_tx.send(action);
                    menu_wake(TrayWakeIntent::Action);
                    return;
                }
                let background = menu_hidden.load(Ordering::Acquire)
                    && !matches!(action, TrayAction::ShowRequested);
                if background {
                    if let Some(tx) = menu_bg.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        let bg = match action {
                            TrayAction::PlayPause => Some(BgAction::Toggle),
                            TrayAction::Next => Some(BgAction::Next),
                            TrayAction::Previous => Some(BgAction::Previous),
                            _ => None,
                        };
                        if let Some(bg) = bg {
                            let _ = tx.send(bg);
                        }
                    }
                } else {
                    let _ = action_tx.send(action);
                    menu_wake(TrayWakeIntent::Action);
                }
            })));

            Some(Self {
                _tray: tray,
                toggle,
                play,
                next,
                previous,
                quit,
                hidden,
                minimized,
                quit_flag,
                bg_tx,
                lang: Mutex::new(Language::English),
                playing: AtomicBool::new(false),
                last_tooltip: Mutex::new("MotlySCL".to_string()),
            })
        }

        pub fn attach_headless_tx(&self, tx: Sender<BgAction>) {
            *self.bg_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        }

        pub fn set_language(&self, lang: Language) {
            *self.lang.lock().unwrap_or_else(|e| e.into_inner()) = lang;
            let labels = tr(lang);
            self.toggle.set_text(
                if self.hidden.load(Ordering::Acquire) || self.minimized.load(Ordering::Acquire) {
                    labels.tray_show
                } else {
                    labels.tray_hide
                },
            );
            self.play.set_text(if self.playing.load(Ordering::Relaxed) {
                labels.tray_pause
            } else {
                labels.tray_play
            });
            self.next.set_text(labels.tray_next);
            self.previous.set_text(labels.tray_prev);
            self.quit.set_text(labels.tray_quit);
        }

        pub fn hide_now(&self) {
            self.minimized.store(false, Ordering::Release);
            self.hidden.store(true, Ordering::Release);
            #[cfg(target_os = "macos")]
            crate::platform::macos_app::set_dock_icon_visible(false);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_show);
        }

        pub fn mark_minimized(&self) {
            self.minimized.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_show);
        }

        pub fn mark_shown(&self) {
            self.minimized.store(false, Ordering::Release);
            #[cfg(target_os = "macos")]
            crate::platform::macos_app::set_dock_icon_visible(true);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_hide);
        }

        pub fn quit_requested(&self) -> bool {
            self.quit_flag.load(Ordering::Acquire)
        }

        pub fn update_now_playing(&self, track: Option<(&str, &str)>, playing: bool) {
            if self.playing.swap(playing, Ordering::Relaxed) != playing {
                let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
                self.play.set_text(if playing {
                    tr(lang).tray_pause
                } else {
                    tr(lang).tray_play
                });
            }

            let next_tip = match track {
                Some((title, artist)) if !artist.is_empty() => {
                    format!("MotlySCL — {title} ({artist})")
                }
                Some((title, _)) => format!("MotlySCL — {title}"),
                None => "MotlySCL".to_string(),
            };
            let mut guard = self.last_tooltip.lock().unwrap_or_else(|e| e.into_inner());
            if *guard != next_tip {
                *guard = next_tip.clone();
                let _ = self._tray.set_tooltip(Some(next_tip));
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
mod stub {
    use super::*;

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
        ) -> Option<Self> {
            let _ = hidden;
            None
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

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use unix_tray::TrayController;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub use stub::TrayController;
#[cfg(target_os = "windows")]
pub use win::TrayController;

#[cfg(test)]
mod tests {
    use super::{should_allow_hide_after_restore, RESTORE_TO_HIDE_DEBOUNCE_MS};

    #[test]
    fn restore_debounce_blocks_double_click_bounce_back_to_tray() {
        // Never restored yet -> clicking tray icon while visible may hide immediately.
        assert!(should_allow_hide_after_restore(0, 100));
        // Second click of a double-click arriving 120ms after restore -> must NOT re-hide!
        assert!(!should_allow_hide_after_restore(1_000, 1_120));
        assert!(!should_allow_hide_after_restore(
            1_000,
            1_000 + RESTORE_TO_HIDE_DEBOUNCE_MS - 1
        ));
        // Intentional click after the debounce window -> allowed to hide again.
        assert!(should_allow_hide_after_restore(
            1_000,
            1_000 + RESTORE_TO_HIDE_DEBOUNCE_MS
        ));
    }
}
