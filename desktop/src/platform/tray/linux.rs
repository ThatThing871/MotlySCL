// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Native Linux StatusNotifierItem tray backed directly by async `ksni` on MotlySCL's
//! shared Tokio runtime (zero extra OS threads, zero UI-thread D-Bus blocking, live
//! `StatusNotifierWatcher` readiness, and native Wayland `ProvideXdgActivationToken`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Sender;
use ksni::menu::StandardItem;
use ksni::{Category, Handle, Icon, MenuItem, OfflineReason, ToolTip, Tray, TrayMethods};

use crate::audio::headless::BgAction;
use crate::i18n::{tr, Language};

use super::{
    decode_tray_icon_rgba, dispatch_playback_or_quit, escape_dbusmenu_label,
    format_tray_tooltip_description, handle_toggle_action, rgba_to_argb_network_order,
    RestoreDebounce, TrayAction, TrayWakeFn, TrayWakeIntent,
};

const ICON_PX: u32 = 32;
const SPAWN_TIMEOUT: Duration = Duration::from_millis(1_200);

#[derive(Clone, PartialEq, Eq)]
struct DesiredTrayState {
    lang: Language,
    is_hidden_or_min: bool,
    playing: bool,
    tooltip_desc: String,
}

impl Default for DesiredTrayState {
    fn default() -> Self {
        Self {
            lang: Language::English,
            is_hidden_or_min: false,
            playing: false,
            tooltip_desc: String::new(),
        }
    }
}

struct MotlyKsniTray {
    icon: Icon,
    lang: Language,
    is_hidden_or_min: bool,
    playing: bool,
    tooltip_desc: String,
    hidden: Arc<AtomicBool>,
    minimized: Arc<AtomicBool>,
    quit_flag: Arc<AtomicBool>,
    available: Arc<AtomicBool>,
    debounce: RestoreDebounce,
    action_tx: Sender<TrayAction>,
    bg_tx: Arc<Mutex<Option<Sender<BgAction>>>>,
    wake: TrayWakeFn,
}

impl MotlyKsniTray {
    fn apply_state(&mut self, next: DesiredTrayState) {
        self.lang = next.lang;
        self.is_hidden_or_min = next.is_hidden_or_min;
        self.playing = next.playing;
        self.tooltip_desc = next.tooltip_desc;
    }

    fn dispatch_menu_action(&self, action: TrayAction) {
        dispatch_playback_or_quit(
            action,
            &self.hidden,
            &self.quit_flag,
            &self.action_tx,
            &self.bg_tx,
            &self.wake,
        );
    }
}

impl Tray for MotlyKsniTray {
    fn id(&self) -> String {
        "motly-scl".to_string()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn title(&self) -> String {
        "MotlySCL".to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.icon.clone()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "MotlySCL".to_string(),
            description: self.tooltip_desc.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let is_hidden_or_min =
            self.hidden.load(Ordering::Acquire) || self.minimized.load(Ordering::Acquire);
        if is_hidden_or_min {
            let token = ksni::current_xdg_activation_token();
            self.debounce.mark_restored();
            let _ = self.action_tx.send(TrayAction::ShowRequested);
            (self.wake)(TrayWakeIntent::show_with_token(token));
        } else if self.debounce.can_hide_on_click() {
            (self.wake)(TrayWakeIntent::Hide);
        } else {
            (self.wake)(TrayWakeIntent::Action);
        }
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        if !self.hidden.load(Ordering::Acquire) && !self.minimized.load(Ordering::Acquire) {
            (self.wake)(TrayWakeIntent::Action);
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let labels = tr(self.lang);
        let toggle_label = if self.is_hidden_or_min {
            labels.tray_show
        } else {
            labels.tray_hide
        };
        let play_label = if self.playing {
            labels.tray_pause
        } else {
            labels.tray_play
        };

        vec![
            StandardItem {
                label: escape_dbusmenu_label(toggle_label),
                activate: Box::new(|this: &mut Self| {
                    let token = ksni::current_xdg_activation_token();
                    handle_toggle_action(
                        &this.hidden,
                        &this.minimized,
                        &this.debounce,
                        &this.action_tx,
                        &this.wake,
                        token,
                    );
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: escape_dbusmenu_label(play_label),
                activate: Box::new(|this: &mut Self| {
                    this.dispatch_menu_action(TrayAction::PlayPause);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: escape_dbusmenu_label(labels.tray_next),
                activate: Box::new(|this: &mut Self| {
                    this.dispatch_menu_action(TrayAction::Next);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: escape_dbusmenu_label(labels.tray_prev),
                activate: Box::new(|this: &mut Self| {
                    this.dispatch_menu_action(TrayAction::Previous);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: escape_dbusmenu_label(labels.tray_quit),
                activate: Box::new(|this: &mut Self| {
                    this.dispatch_menu_action(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_online(&self) {
        self.available.store(true, Ordering::Release);
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.available.store(false, Ordering::Release);
        true
    }
}

pub struct TrayController {
    handle: Handle<MotlyKsniTray>,
    rt: tokio::runtime::Handle,
    hidden: Arc<AtomicBool>,
    minimized: Arc<AtomicBool>,
    quit_flag: Arc<AtomicBool>,
    available: Arc<AtomicBool>,
    bg_tx: Arc<Mutex<Option<Sender<BgAction>>>>,
    desired: Arc<Mutex<(DesiredTrayState, bool)>>,
    update_inflight: Arc<AtomicBool>,
}

impl TrayController {
    pub fn init(
        _hwnd: Option<isize>,
        action_tx: Sender<TrayAction>,
        hidden: Arc<AtomicBool>,
        wake: TrayWakeFn,
        rt: tokio::runtime::Handle,
    ) -> Option<Self> {
        let mut rgba = decode_tray_icon_rgba(ICON_PX)?;
        rgba_to_argb_network_order(&mut rgba);
        let icon = Icon {
            width: ICON_PX as i32,
            height: ICON_PX as i32,
            data: rgba,
        };

        let minimized = Arc::new(AtomicBool::new(false));
        let quit_flag = Arc::new(AtomicBool::new(false));
        let available = Arc::new(AtomicBool::new(false));
        let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));

        let tray = MotlyKsniTray {
            icon,
            lang: Language::English,
            is_hidden_or_min: false,
            playing: false,
            tooltip_desc: String::new(),
            hidden: hidden.clone(),
            minimized: minimized.clone(),
            quit_flag: quit_flag.clone(),
            available: available.clone(),
            debounce: RestoreDebounce::new(),
            action_tx,
            bg_tx: bg_tx.clone(),
            wake,
        };

        // Sandboxed Flatpak sessions forbid claiming a well-known D-Bus name.
        let disable_dbus_name = std::path::Path::new("/.flatpak-info").exists();
        let spawn_res = rt.block_on(async move {
            tokio::time::timeout(
                SPAWN_TIMEOUT,
                tray.disable_dbus_name(disable_dbus_name).spawn(),
            )
            .await
        });

        let handle = match spawn_res {
            Ok(Ok(handle)) => handle,
            Ok(Err(err)) => {
                eprintln!("[tray] StatusNotifierItem unavailable: {err}");
                return None;
            }
            Err(_) => {
                eprintln!("[tray] StatusNotifierItem registration timed out");
                return None;
            }
        };
        available.store(true, Ordering::Release);

        Some(Self {
            handle,
            rt,
            hidden,
            minimized,
            quit_flag,
            available,
            bg_tx,
            desired: Arc::new(Mutex::new((DesiredTrayState::default(), false))),
            update_inflight: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn is_available(&self) -> bool {
        self.available.load(Ordering::Acquire) && !self.handle.is_closed()
    }

    pub fn attach_headless_tx(&self, tx: Sender<BgAction>) {
        *self.bg_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    fn mutate_and_sync(&self, mutate: impl FnOnce(&mut DesiredTrayState) -> bool) {
        let changed = {
            let mut guard = self.desired.lock().unwrap_or_else(|e| e.into_inner());
            if mutate(&mut guard.0) {
                guard.1 = true;
                true
            } else {
                false
            }
        };
        if !changed {
            return;
        }
        if self
            .update_inflight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let handle = self.handle.clone();
        let desired = self.desired.clone();
        let inflight = self.update_inflight.clone();
        self.rt.spawn(async move {
            loop {
                let next_snap = {
                    let mut guard = desired.lock().unwrap_or_else(|e| e.into_inner());
                    if !guard.1 {
                        // Clear `inflight` while holding the mutex so a concurrent
                        // `mutate_and_sync` can never observe `inflight == true` and miss a flush.
                        inflight.store(false, Ordering::Release);
                        break;
                    }
                    guard.1 = false;
                    guard.0.clone()
                };
                if handle
                    .update(move |tray| tray.apply_state(next_snap))
                    .await
                    .is_none()
                {
                    inflight.store(false, Ordering::Release);
                    break;
                }
            }
        });
    }

    pub fn set_language(&self, lang: Language) {
        let is_hidden =
            self.hidden.load(Ordering::Acquire) || self.minimized.load(Ordering::Acquire);
        self.mutate_and_sync(|st| {
            let changed = st.lang != lang || st.is_hidden_or_min != is_hidden;
            st.lang = lang;
            st.is_hidden_or_min = is_hidden;
            changed
        });
    }

    pub fn hide_now(&self) {
        self.minimized.store(false, Ordering::Release);
        self.hidden.store(true, Ordering::Release);
        self.mutate_and_sync(|st| {
            let changed = !st.is_hidden_or_min;
            st.is_hidden_or_min = true;
            changed
        });
    }

    pub fn mark_minimized(&self) {
        self.minimized.store(true, Ordering::Release);
        self.mutate_and_sync(|st| {
            let changed = !st.is_hidden_or_min;
            st.is_hidden_or_min = true;
            changed
        });
    }

    pub fn mark_shown(&self) {
        self.minimized.store(false, Ordering::Release);
        self.mutate_and_sync(|st| {
            let changed = st.is_hidden_or_min;
            st.is_hidden_or_min = false;
            changed
        });
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_flag.load(Ordering::Acquire)
    }

    pub fn update_now_playing(&self, track: Option<(&str, &str)>, playing: bool) {
        let next_desc = format_tray_tooltip_description(track);
        self.mutate_and_sync(|st| {
            let changed = st.playing != playing || st.tooltip_desc != next_desc;
            st.playing = playing;
            st.tooltip_desc = next_desc;
            changed
        });
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.available.store(false, Ordering::Release);
        // Fire-and-forget D-Bus shutdown so quitting never stalls on a slow desktop watcher.
        let _ = self.handle.shutdown();
    }
}
