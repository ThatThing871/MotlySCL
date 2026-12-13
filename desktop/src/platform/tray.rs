// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::sync::Mutex;

use crossbeam_channel::Sender;

use crate::audio::headless::BgAction;
use crate::i18n::Language;

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    HideRequested,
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
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, PostMessageW, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
        WM_CLOSE,
    };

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
            wake_tray: Arc<dyn Fn() + Send + Sync>,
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

            let quit_flag = Arc::new(AtomicBool::new(false));
            let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));

            // Left click on tray icon: restores window cleanly if hidden via `wake_tray()`,
            // or requests hide-to-tray when visible.
            let hid_click = hidden.clone();
            let tx_click = action_tx.clone();
            let wake_click = wake_tray.clone();
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    if hid_click.load(Ordering::Acquire) {
                        show_hwnd(hwnd);
                        let _ = tx_click.send(TrayAction::ShowRequested);
                        wake_click();
                    } else {
                        let _ = tx_click.send(TrayAction::HideRequested);
                        wake_click();
                    }
                }
            }));

            let hid_menu = hidden.clone();
            let quit_menu = quit_flag.clone();
            let bg_menu = bg_tx.clone();
            let wake_menu = wake_tray;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                if event.id == id_toggle {
                    if hid_menu.load(Ordering::Acquire) {
                        show_hwnd(hwnd);
                        let _ = action_tx.send(TrayAction::ShowRequested);
                        wake_menu();
                    } else {
                        let _ = action_tx.send(TrayAction::HideRequested);
                        wake_menu();
                    }
                } else if event.id == id_play {
                    if hid_menu.load(Ordering::Acquire) {
                        if let Some(ref tx) = *bg_menu.lock().unwrap_or_else(|e| e.into_inner()) {
                            let _ = tx.send(BgAction::Toggle);
                        }
                    } else {
                        let _ = action_tx.send(TrayAction::PlayPause);
                        wake_menu();
                    }
                } else if event.id == id_next {
                    if hid_menu.load(Ordering::Acquire) {
                        if let Some(ref tx) = *bg_menu.lock().unwrap_or_else(|e| e.into_inner()) {
                            let _ = tx.send(BgAction::Next);
                        }
                    } else {
                        let _ = action_tx.send(TrayAction::Next);
                        wake_menu();
                    }
                } else if event.id == id_prev {
                    if hid_menu.load(Ordering::Acquire) {
                        if let Some(ref tx) = *bg_menu.lock().unwrap_or_else(|e| e.into_inner()) {
                            let _ = tx.send(BgAction::Previous);
                        }
                    } else {
                        let _ = action_tx.send(TrayAction::Previous);
                        wake_menu();
                    }
                } else if event.id == id_quit {
                    quit_menu.store(true, Ordering::Release);
                    let _ = action_tx.send(TrayAction::Quit);
                    hid_menu.store(false, Ordering::Release);
                    unsafe {
                        PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                    }
                    wake_menu();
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
            let is_hidden = self.hidden.load(Ordering::Acquire);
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
            self.hidden.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.item_toggle.set_text(tr(lang).tray_show);
            unsafe {
                ShowWindow(self.hwnd as HWND, SW_HIDE);
            }
        }

        pub fn mark_minimized(&self) {
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.item_toggle.set_text(tr(lang).tray_show);
        }

        pub fn mark_shown(&self) {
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

    fn show_hwnd(hwnd: isize) {
        let hw = hwnd as HWND;
        unsafe {
            ShowWindow(hw, if IsIconic(hw) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hw);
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

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::i18n::tr;
    use std::sync::Mutex;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

    pub struct TrayController {
        _tray: TrayIcon,
        toggle: MenuItem,
        play: MenuItem,
        next: MenuItem,
        previous: MenuItem,
        quit: MenuItem,
        hidden: Arc<AtomicBool>,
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
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> Option<Self> {
            let decoded = image::load_from_memory(ICON_PNG).ok()?.to_rgba8();
            let resized = image::imageops::resize(
                &decoded,
                32,
                32,
                image::imageops::FilterType::Triangle,
            );
            let icon = Icon::from_rgba(resized.into_raw(), 32, 32).ok()?;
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
            let quit_flag = Arc::new(AtomicBool::new(false));

            let hidden_click = hidden.clone();
            let tx_click = action_tx.clone();
            let wake_click = wake.clone();
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    let action = if hidden_click.load(Ordering::Acquire) {
                        TrayAction::ShowRequested
                    } else {
                        TrayAction::HideRequested
                    };
                    let _ = tx_click.send(action);
                    wake_click();
                }
            }));

            let menu_hidden = hidden.clone();
            let menu_bg = bg_tx.clone();
            let menu_quit = quit_flag.clone();
            let menu_wake = wake;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let action = if event.id == id_toggle {
                    Some(if menu_hidden.load(Ordering::Acquire) {
                        TrayAction::ShowRequested
                    } else {
                        TrayAction::HideRequested
                    })
                } else if event.id == id_play {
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
                if let Some(action) = action {
                    // Quit must always be routed to the event loop and wake it, even
                    // while the window is hidden (ControlFlow::Wait); otherwise the
                    // app never exits when Quit is chosen from the tray.
                    if action == TrayAction::Quit {
                        menu_hidden.store(false, Ordering::Release);
                        let _ = action_tx.send(action);
                        menu_wake();
                        return;
                    }
                    let background = menu_hidden.load(Ordering::Acquire)
                        && action != TrayAction::ShowRequested
                        && action != TrayAction::HideRequested;
                    if background {
                        if let Some(tx) = menu_bg.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                        {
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
                        menu_wake();
                    }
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
            self.toggle
                .set_text(if self.hidden.load(Ordering::Acquire) {
                    labels.tray_show
                } else {
                    labels.tray_hide
                });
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
            self.hidden.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_show);
        }
        pub fn mark_minimized(&self) {
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_show);
        }
        pub fn mark_shown(&self) {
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
                Some((title, artist)) if !artist.is_empty() => format!("MotlySCL — {title} ({artist})"),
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

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use crate::i18n::tr;
    use crate::platform::macos_app;
    use std::sync::Mutex;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");
    /// Menu-bar extras are drawn at 22pt tall; 44px keeps them crisp on Retina.
    const ICON_PX: u32 = 44;

    pub struct TrayController {
        _tray: TrayIcon,
        toggle: MenuItem,
        play: MenuItem,
        next: MenuItem,
        previous: MenuItem,
        quit: MenuItem,
        hidden: Arc<AtomicBool>,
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
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> Option<Self> {
            // `MainThreadMarker` is required by AppKit; MotlyApp is constructed from
            // winit's `resumed` callback, which always runs on the main thread.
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
                // The bundled artwork is already a coloured app mark; use
                // `.with_icon` (non-template) instead of `.with_icon_templated`.
                .with_icon(icon)
                .build()
                .ok()?;

            let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
            let quit_flag = Arc::new(AtomicBool::new(false));

            let menu_hidden = hidden.clone();
            let menu_bg = bg_tx.clone();
            let menu_quit = quit_flag.clone();
            let menu_wake = wake;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let action = if event.id == id_toggle {
                    Some(if menu_hidden.load(Ordering::Acquire) {
                        TrayAction::ShowRequested
                    } else {
                        TrayAction::HideRequested
                    })
                } else if event.id == id_play {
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
                    menu_wake();
                    return;
                }
                let background = menu_hidden.load(Ordering::Acquire)
                    && !matches!(
                        action,
                        TrayAction::ShowRequested | TrayAction::HideRequested
                    );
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
                    menu_wake();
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
            self.toggle
                .set_text(if self.hidden.load(Ordering::Acquire) {
                    labels.tray_show
                } else {
                    labels.tray_hide
                });
            self.play.set_text(if self.playing.load(Ordering::Relaxed) {
                labels.tray_pause
            } else {
                labels.tray_play
            });
            self.next.set_text(labels.tray_next);
            self.previous.set_text(labels.tray_prev);
            self.quit.set_text(labels.tray_quit);
        }

        /// Called when the window is parked in the menu bar. The Dock icon is
        /// dropped so the app lives exactly where the user expects it.
        pub fn hide_now(&self) {
            self.hidden.store(true, Ordering::Release);
            macos_app::set_dock_icon_visible(false);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_show);
        }

        /// Updates menu label when minimized to Dock without hiding the Dock icon.
        pub fn mark_minimized(&self) {
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.toggle.set_text(tr(lang).tray_show);
        }

        /// Called when the window comes back from the menu bar.
        pub fn mark_shown(&self) {
            macos_app::set_dock_icon_visible(true);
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
            _repaint: Arc<dyn Fn() + Send + Sync>,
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

#[cfg(target_os = "linux")]
pub use linux::TrayController;
#[cfg(target_os = "macos")]
pub use macos::TrayController;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub use stub::TrayController;
#[cfg(target_os = "windows")]
pub use win::TrayController;
