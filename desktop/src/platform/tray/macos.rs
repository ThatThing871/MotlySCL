// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! macOS menu-bar extra (`NSStatusItem`) via `tray-icon`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;
use tray_icon::menu::MenuEvent;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::audio::headless::BgAction;
use crate::i18n::{tr, Language};

use super::{
    build_tray_icon_menu, decode_tray_icon_rgba, dispatch_playback_or_quit, format_tray_tooltip,
    handle_toggle_action, resolve_tray_icon_menu_action, sync_tray_icon_menu_language, TrayAction,
    TrayIconMenuItems, TrayWakeFn,
};

/// macOS menu-bar extras draw at 22pt (44px Retina).
const ICON_PX: u32 = 44;

pub struct TrayController {
    _tray: TrayIcon,
    items: TrayIconMenuItems,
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
        _rt: tokio::runtime::Handle,
    ) -> Option<Self> {
        let icon_rgba = decode_tray_icon_rgba(ICON_PX)?;
        let icon = Icon::from_rgba(icon_rgba, ICON_PX, ICON_PX).ok()?;
        let (menu, items, ids) = build_tray_icon_menu();

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("MotlySCL")
            .with_icon(icon)
            .build()
            .ok()?;

        let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
        let minimized = Arc::new(AtomicBool::new(false));
        let quit_flag = Arc::new(AtomicBool::new(false));

        let menu_hidden = hidden.clone();
        let menu_min = minimized.clone();
        let menu_bg = bg_tx.clone();
        let menu_quit = quit_flag.clone();
        let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if event.id == ids.toggle {
                handle_toggle_action(&menu_hidden, &menu_min, &action_tx, &wake, None);
                return;
            }
            if let Some(action) = resolve_tray_icon_menu_action(&event.id, &ids) {
                dispatch_playback_or_quit(
                    action,
                    &menu_hidden,
                    &menu_quit,
                    &action_tx,
                    &menu_bg,
                    &wake,
                );
            }
        })));

        Some(Self {
            _tray: tray,
            items,
            hidden,
            minimized,
            quit_flag,
            bg_tx,
            lang: Mutex::new(Language::English),
            playing: AtomicBool::new(false),
            last_tooltip: Mutex::new("MotlySCL".to_string()),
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
            self.playing.load(Ordering::Relaxed),
        );
    }

    pub fn hide_now(&self) {
        self.minimized.store(false, Ordering::Release);
        self.hidden.store(true, Ordering::Release);
        crate::platform::macos_app::set_dock_icon_visible(false);
        let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
        self.items.toggle.set_text(tr(lang).tray_show);
    }

    pub fn mark_minimized(&self) {
        self.minimized.store(true, Ordering::Release);
        let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
        self.items.toggle.set_text(tr(lang).tray_show);
    }

    pub fn mark_shown(&self) {
        self.minimized.store(false, Ordering::Release);
        crate::platform::macos_app::set_dock_icon_visible(true);
        let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
        self.items.toggle.set_text(tr(lang).tray_hide);
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_flag.load(Ordering::Acquire)
    }

    pub fn update_now_playing(&self, track: Option<(&str, &str)>, playing: bool) {
        if self.playing.swap(playing, Ordering::Relaxed) != playing {
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            self.items.play.set_text(if playing {
                tr(lang).tray_pause
            } else {
                tr(lang).tray_play
            });
        }

        let next_tip = format_tray_tooltip(track);
        let mut guard = self.last_tooltip.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != next_tip {
            *guard = next_tip.clone();
            let _ = self._tray.set_tooltip(Some(next_tip));
        }
    }
}
