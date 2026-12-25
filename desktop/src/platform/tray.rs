// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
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
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PostMessageW, ShowWindow, SW_HIDE, WM_CLOSE,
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

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinuxTrayClickAction {
    Show,
    Hide,
    WakeVisibleUi,
    Ignore,
}

#[cfg(target_os = "linux")]
fn classify_linux_tray_icon_event(
    event: &tray_icon::TrayIconEvent,
    is_hidden_or_minimized: bool,
    can_hide_on_click: bool,
) -> LinuxTrayClickAction {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
    match event {
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => LinuxTrayClickAction::Show,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } => {
            if is_hidden_or_minimized {
                LinuxTrayClickAction::Show
            } else if can_hide_on_click {
                LinuxTrayClickAction::Hide
            } else {
                LinuxTrayClickAction::WakeVisibleUi
            }
        }
        TrayIconEvent::Click {
            button: MouseButton::Right | MouseButton::Middle,
            ..
        } => {
            if is_hidden_or_minimized {
                LinuxTrayClickAction::Ignore
            } else {
                LinuxTrayClickAction::WakeVisibleUi
            }
        }
        _ => LinuxTrayClickAction::Ignore,
    }
}

#[cfg(target_os = "linux")]
mod linux_tray {
    use super::*;
    use crate::i18n::tr;
    use std::sync::Mutex;
    use std::time::Duration;
    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};

    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");
    const ICON_PX: u32 = 32;
    const ID_TOGGLE: &str = "motly_tray_toggle";
    const ID_PLAY: &str = "motly_tray_play";
    const ID_NEXT: &str = "motly_tray_next";
    const ID_PREVIOUS: &str = "motly_tray_prev";
    const ID_QUIT: &str = "motly_tray_quit";

    enum LinuxTrayCmd {
        SetLanguage {
            lang: Language,
            is_hidden: bool,
            playing: bool,
        },
        SetToggleText(&'static str),
        SetPlayText(&'static str),
        SetTooltip(String),
        Shutdown,
    }

    fn coalesce_cmd(
        cmd: LinuxTrayCmd,
        pending_lang: &mut Option<(Language, bool, bool)>,
        pending_toggle: &mut Option<&'static str>,
        pending_play: &mut Option<&'static str>,
        pending_tooltip: &mut Option<String>,
    ) -> bool {
        match cmd {
            LinuxTrayCmd::SetLanguage {
                lang,
                is_hidden,
                playing,
            } => {
                *pending_lang = Some((lang, is_hidden, playing));
                *pending_toggle = None;
                *pending_play = None;
                false
            }
            LinuxTrayCmd::SetToggleText(text) => {
                *pending_toggle = Some(text);
                false
            }
            LinuxTrayCmd::SetPlayText(text) => {
                *pending_play = Some(text);
                false
            }
            LinuxTrayCmd::SetTooltip(tip) => {
                *pending_tooltip = Some(tip);
                false
            }
            LinuxTrayCmd::Shutdown => true,
        }
    }

    pub struct TrayController {
        cmd_tx: Sender<LinuxTrayCmd>,
        worker: Option<std::thread::JoinHandle<()>>,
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
            let icon_rgba = image::imageops::resize(
                &decoded,
                ICON_PX,
                ICON_PX,
                image::imageops::FilterType::Triangle,
            )
            .into_raw();

            let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
            let minimized = Arc::new(AtomicBool::new(false));
            let quit_flag = Arc::new(AtomicBool::new(false));
            let debounce = RestoreDebounce::new();

            // Register handlers before spawning the ksni worker so no early click/menu event
            // is missed and every interaction wakes the winit loop via `EventLoopProxy`.
            let hidden_click = hidden.clone();
            let min_click = minimized.clone();
            let tx_click = action_tx.clone();
            let wake_click = wake.clone();
            let deb_click = debounce.clone();
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                let is_hidden_or_min =
                    hidden_click.load(Ordering::Acquire) || min_click.load(Ordering::Acquire);
                match classify_linux_tray_icon_event(
                    &event,
                    is_hidden_or_min,
                    deb_click.can_hide_on_click(),
                ) {
                    LinuxTrayClickAction::Show => {
                        deb_click.mark_restored();
                        let _ = tx_click.send(TrayAction::ShowRequested);
                        wake_click(TrayWakeIntent::Show);
                    }
                    LinuxTrayClickAction::Hide => {
                        wake_click(TrayWakeIntent::Hide);
                    }
                    LinuxTrayClickAction::WakeVisibleUi => {
                        wake_click(TrayWakeIntent::Action);
                    }
                    LinuxTrayClickAction::Ignore => {}
                }
            }));

            let id_toggle = MenuId::new(ID_TOGGLE);
            let id_play = MenuId::new(ID_PLAY);
            let id_next = MenuId::new(ID_NEXT);
            let id_previous = MenuId::new(ID_PREVIOUS);
            let id_quit = MenuId::new(ID_QUIT);
            let menu_hidden = hidden.clone();
            let menu_min = minimized.clone();
            let menu_bg = bg_tx.clone();
            let menu_quit = quit_flag.clone();
            let menu_wake = wake;
            let deb_menu = debounce;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                if event.id == id_toggle {
                    if menu_hidden.load(Ordering::Acquire) || menu_min.load(Ordering::Acquire) {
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
                    if !menu_hidden.load(Ordering::Acquire) {
                        menu_wake(TrayWakeIntent::Action);
                    }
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

            // Run all `ksni` D-Bus registration, menu updates, tooltip updates, and teardown on a
            // dedicated worker thread so `ksni::blocking::Handle::update` / `async_io::block_on`
            // never block the winit UI thread (especially during Plasma right-click menus).
            let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<LinuxTrayCmd>();
            let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);
            let worker = std::thread::Builder::new()
                .name("motly-tray".into())
                .spawn(move || {
                    let Ok(icon) = Icon::from_rgba(icon_rgba, ICON_PX, ICON_PX) else {
                        let _ = ready_tx.send(false);
                        return;
                    };
                    let labels = tr(Language::English);
                    let menu = Menu::new();
                    let toggle = MenuItem::with_id(ID_TOGGLE, labels.tray_hide, true, None);
                    let play = MenuItem::with_id(ID_PLAY, labels.tray_play_pause, true, None);
                    let next = MenuItem::with_id(ID_NEXT, labels.tray_next, true, None);
                    let previous = MenuItem::with_id(ID_PREVIOUS, labels.tray_prev, true, None);
                    let quit = MenuItem::with_id(ID_QUIT, labels.tray_quit, true, None);
                    let _ = menu.append(&toggle);
                    let _ = menu.append(&PredefinedMenuItem::separator());
                    let _ = menu.append(&play);
                    let _ = menu.append(&next);
                    let _ = menu.append(&previous);
                    let _ = menu.append(&PredefinedMenuItem::separator());
                    let _ = menu.append(&quit);

                    let Ok(tray) = TrayIconBuilder::new()
                        .with_id("motly-scl")
                        .with_title("MotlySCL")
                        .with_menu(Box::new(menu))
                        .with_tooltip("MotlySCL")
                        .with_icon(icon)
                        .build()
                    else {
                        let _ = ready_tx.send(false);
                        return;
                    };
                    let _ = ready_tx.send(true);

                    while let Ok(first) = cmd_rx.recv() {
                        let mut pending_lang = None;
                        let mut pending_toggle = None;
                        let mut pending_play = None;
                        let mut pending_tooltip = None;
                        let mut shutdown = coalesce_cmd(
                            first,
                            &mut pending_lang,
                            &mut pending_toggle,
                            &mut pending_play,
                            &mut pending_tooltip,
                        );
                        if !shutdown {
                            while let Ok(next_cmd) = cmd_rx.try_recv() {
                                if coalesce_cmd(
                                    next_cmd,
                                    &mut pending_lang,
                                    &mut pending_toggle,
                                    &mut pending_play,
                                    &mut pending_tooltip,
                                ) {
                                    shutdown = true;
                                    break;
                                }
                            }
                        }
                        if shutdown {
                            break;
                        }
                        if let Some((lang, is_hidden, playing)) = pending_lang {
                            let labels = tr(lang);
                            toggle.set_text(if is_hidden {
                                labels.tray_show
                            } else {
                                labels.tray_hide
                            });
                            play.set_text(if playing {
                                labels.tray_pause
                            } else {
                                labels.tray_play
                            });
                            next.set_text(labels.tray_next);
                            previous.set_text(labels.tray_prev);
                            quit.set_text(labels.tray_quit);
                        }
                        if let Some(text) = pending_toggle {
                            toggle.set_text(text);
                        }
                        if let Some(text) = pending_play {
                            play.set_text(text);
                        }
                        if let Some(tip) = pending_tooltip {
                            let _ = tray.set_tooltip(Some(tip));
                        }
                    }
                })
                .ok()?;

            if matches!(ready_rx.recv_timeout(Duration::from_millis(500)), Ok(false)) {
                return None;
            }

            Some(Self {
                cmd_tx,
                worker: Some(worker),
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
            let is_hidden =
                self.hidden.load(Ordering::Acquire) || self.minimized.load(Ordering::Acquire);
            let playing = self.playing.load(Ordering::Relaxed);
            let _ = self.cmd_tx.send(LinuxTrayCmd::SetLanguage {
                lang,
                is_hidden,
                playing,
            });
        }

        pub fn hide_now(&self) {
            self.minimized.store(false, Ordering::Release);
            self.hidden.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .cmd_tx
                .send(LinuxTrayCmd::SetToggleText(tr(lang).tray_show));
        }

        pub fn mark_minimized(&self) {
            self.minimized.store(true, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .cmd_tx
                .send(LinuxTrayCmd::SetToggleText(tr(lang).tray_show));
        }

        pub fn mark_shown(&self) {
            self.minimized.store(false, Ordering::Release);
            let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .cmd_tx
                .send(LinuxTrayCmd::SetToggleText(tr(lang).tray_hide));
        }

        pub fn quit_requested(&self) -> bool {
            self.quit_flag.load(Ordering::Acquire)
        }

        pub fn update_now_playing(&self, track: Option<(&str, &str)>, playing: bool) {
            if self.playing.swap(playing, Ordering::Relaxed) != playing {
                let lang = *self.lang.lock().unwrap_or_else(|e| e.into_inner());
                let text = if playing {
                    tr(lang).tray_pause
                } else {
                    tr(lang).tray_play
                };
                let _ = self.cmd_tx.send(LinuxTrayCmd::SetPlayText(text));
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
                let _ = self.cmd_tx.send(LinuxTrayCmd::SetTooltip(next_tip));
            }
        }
    }

    impl Drop for TrayController {
        fn drop(&mut self) {
            let _ = self.cmd_tx.send(LinuxTrayCmd::Shutdown);
            // Detach worker so UI exit never blocks waiting on D-Bus shutdown.
            let _ = self.worker.take();
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_tray {
    use super::*;
    use crate::i18n::tr;
    use std::sync::Mutex;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");
    /// macOS menu-bar extras draw at 22pt (44px Retina).
    const ICON_PX: u32 = 44;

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

            let menu_hidden = hidden.clone();
            let menu_min = minimized.clone();
            let menu_bg = bg_tx.clone();
            let menu_quit = quit_flag.clone();
            let menu_wake = wake;
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                if event.id == id_toggle {
                    if menu_hidden.load(Ordering::Acquire) || menu_min.load(Ordering::Acquire) {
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

#[cfg(target_os = "linux")]
pub use linux_tray::TrayController;
#[cfg(target_os = "macos")]
pub use macos_tray::TrayController;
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

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_tray_right_click_wakes_visible_ui_without_hiding_and_stays_idle_when_hidden() {
        use super::{classify_linux_tray_icon_event, LinuxTrayClickAction};
        use tray_icon::dpi::PhysicalPosition;
        use tray_icon::{MouseButton, MouseButtonState, Rect, TrayIconEvent, TrayIconId};

        let id = TrayIconId::new("motly-scl");
        let pos = PhysicalPosition::new(0.0, 0.0);
        let rect = Rect::default();

        let right_up = TrayIconEvent::Click {
            id: id.clone(),
            position: pos,
            rect,
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
        };
        let right_down = TrayIconEvent::Click {
            id: id.clone(),
            position: pos,
            rect,
            button: MouseButton::Right,
            button_state: MouseButtonState::Down,
        };
        let middle_up = TrayIconEvent::Click {
            id: id.clone(),
            position: pos,
            rect,
            button: MouseButton::Middle,
            button_state: MouseButtonState::Up,
        };
        let left_up = TrayIconEvent::Click {
            id: id.clone(),
            position: pos,
            rect,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
        };
        let left_dbl = TrayIconEvent::DoubleClick {
            id: id.clone(),
            position: pos,
            rect,
            button: MouseButton::Left,
        };
        let enter = TrayIconEvent::Enter {
            id: id.clone(),
            position: pos,
            rect,
        };
        let leave = TrayIconEvent::Leave {
            id,
            position: pos,
            rect,
        };

        // Visible window: right/middle clicks never hide and wake the visible UI.
        assert_eq!(
            classify_linux_tray_icon_event(&right_up, false, true),
            LinuxTrayClickAction::WakeVisibleUi
        );
        assert_eq!(
            classify_linux_tray_icon_event(&right_down, false, true),
            LinuxTrayClickAction::WakeVisibleUi
        );
        assert_eq!(
            classify_linux_tray_icon_event(&middle_up, false, true),
            LinuxTrayClickAction::WakeVisibleUi
        );
        assert_eq!(
            classify_linux_tray_icon_event(&left_up, false, true),
            LinuxTrayClickAction::Hide
        );
        assert_eq!(
            classify_linux_tray_icon_event(&left_up, false, false),
            LinuxTrayClickAction::WakeVisibleUi
        );
        assert_eq!(
            classify_linux_tray_icon_event(&left_dbl, false, true),
            LinuxTrayClickAction::Show
        );
        assert_eq!(
            classify_linux_tray_icon_event(&enter, false, true),
            LinuxTrayClickAction::Ignore
        );
        assert_eq!(
            classify_linux_tray_icon_event(&leave, false, true),
            LinuxTrayClickAction::Ignore
        );

        // Hidden/minimized: right/middle clicks stay idle (0% CPU); left click/double-click show.
        assert_eq!(
            classify_linux_tray_icon_event(&right_up, true, true),
            LinuxTrayClickAction::Ignore
        );
        assert_eq!(
            classify_linux_tray_icon_event(&middle_up, true, true),
            LinuxTrayClickAction::Ignore
        );
        assert_eq!(
            classify_linux_tray_icon_event(&left_up, true, false),
            LinuxTrayClickAction::Show
        );
        assert_eq!(
            classify_linux_tray_icon_event(&left_dbl, true, false),
            LinuxTrayClickAction::Show
        );
    }
}
