// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Windows system tray (`NOTIFYICONDATAW`) via `tray-icon`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;
use tray_icon::menu::MenuEvent;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, ShowWindow, SW_HIDE, WM_CLOSE};

use crate::audio::headless::BgAction;
use crate::i18n::{tr, Language};

use super::{
    build_tray_icon_menu, decode_tray_icon_rgba, dispatch_playback_or_quit, format_tray_tooltip,
    handle_toggle_action, resolve_tray_icon_menu_action, sync_tray_icon_menu_language,
    RestoreDebounce, TrayAction, TrayIconMenuItems, TrayWakeFn, TrayWakeIntent,
};

const ICON_PX: u32 = 32;

pub struct TrayController {
    tray: TrayIcon,
    items: TrayIconMenuItems,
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
        _rt: tokio::runtime::Handle,
    ) -> Option<Self> {
        let hwnd = hwnd?;
        let icon_rgba = decode_tray_icon_rgba(ICON_PX)?;
        let icon = Icon::from_rgba(icon_rgba, ICON_PX, ICON_PX).ok()?;
        let (menu, items, ids) = build_tray_icon_menu();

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
                wake_click(TrayWakeIntent::show());
            }
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                if hid_click.load(Ordering::Acquire) || min_click.load(Ordering::Acquire) {
                    deb_click.mark_restored();
                    let _ = tx_click.send(TrayAction::ShowRequested);
                    wake_click(TrayWakeIntent::show());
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
            if event.id == ids.toggle {
                handle_toggle_action(
                    &hid_menu, &min_menu, &deb_menu, &action_tx, &wake_menu, None,
                );
                return;
            }
            if let Some(action) = resolve_tray_icon_menu_action(&event.id, &ids) {
                if action == TrayAction::Quit {
                    quit_menu.store(true, Ordering::Release);
                    let _ = action_tx.send(TrayAction::Quit);
                    hid_menu.store(false, Ordering::Release);
                    unsafe {
                        PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                    }
                    wake_menu(TrayWakeIntent::Action);
                } else {
                    dispatch_playback_or_quit(
                        action, &hid_menu, &quit_menu, &action_tx, &bg_menu, &wake_menu,
                    );
                }
            }
        })));

        Some(Self {
            tray,
            items,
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

    pub fn is_available(&self) -> bool {
        true
    }

    pub fn attach_headless_tx(&self, tx: Sender<BgAction>) {
        *self.bg_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub fn set_language(&self, lang: Language) {
        *self.lang.lock().unwrap_or_else(|e| e.into_inner()) = lang;
        let is_hidden =
            self.hidden.load(Ordering::Acquire) || self.minimized.load(Ordering::Acquire);
        sync_tray_icon_menu_language(
            &self.items,
            lang,
            is_hidden,
            self.last_playing.load(Ordering::Relaxed),
        );
    }

    /// Hides the window cleanly WITHOUT calling `SetProcessWorkingSetSize(-1, -1)`
    /// (which previously evicted resident pages to 2.9 MB and caused constant page-fault CPU churn).
    pub fn hide_now(&self) {
        self.minimized.store(false, Ordering::Release);
        self.hidden.store(true, Ordering::Release);
        let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
        self.items.toggle.set_text(tr(lang).tray_show);
        unsafe {
            ShowWindow(self.hwnd as HWND, SW_HIDE);
        }
    }

    pub fn mark_minimized(&self) {
        self.minimized.store(true, Ordering::Release);
        let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
        self.items.toggle.set_text(tr(lang).tray_show);
    }

    pub fn mark_shown(&self) {
        self.minimized.store(false, Ordering::Release);
        let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
        self.items.toggle.set_text(tr(lang).tray_hide);
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_flag.load(Ordering::Acquire)
    }

    pub fn update_now_playing(&self, track: Option<(&str, &str)>, playing: bool) {
        let prev_playing = self.last_playing.swap(playing, Ordering::Relaxed);
        if prev_playing != playing {
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.items.play.set_text(if playing {
                tr(lang).tray_pause
            } else {
                tr(lang).tray_play
            });
        }
        let raw_tip = format_tray_tooltip(track);
        let next_tip = truncate_win_tooltip(&raw_tip);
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
