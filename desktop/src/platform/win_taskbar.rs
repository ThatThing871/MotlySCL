// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Windows Taskbar Thumbnail Toolbar (`ITaskbarList3`) media controls.
//!
//! Adds Previous, Play/Pause, and Next buttons directly inside the Windows taskbar hover
//! preview thumbnail via `ITaskbarList3::ThumbBarAddButtons` / `ThumbBarUpdateButtons`,
//! receives `WM_COMMAND` (`THBN_CLICKED`) and `TaskbarButtonCreated` (including Explorer
//! restarts) through the shared WndProc in `win_frameless` (zero `comctl32` subclassing),
//! and loads static multi-DPI `.ico` resources embedded via `assets/app.rc` with `LoadImageW`
//! (zero runtime GDI bitmap/icon generation).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crossbeam_channel::Sender;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{HMODULE, HWND, LRESULT, WPARAM};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, IsWindowVisible, LoadImageW, RegisterWindowMessageW, HICON, IMAGE_ICON,
    LR_SHARED, SM_CXSMICON, SM_CYSMICON, WM_COMMAND,
};

use crate::audio::headless::BgAction;
use crate::audio::media_keys::MediaAction;
use crate::i18n::Language;

const BTN_PREV: u32 = 1;
const BTN_PLAY_PAUSE: u32 = 2;
const BTN_NEXT: u32 = 3;

// Embedded static `.ico` resource IDs declared in `desktop/assets/app.rc` (> 1 so app icon ID `1`
// always remains the primary executable icon in Explorer).
const ICON_RES_PREV: u16 = 101;
const ICON_RES_PLAY: u16 = 102;
const ICON_RES_PAUSE: u16 = 103;
const ICON_RES_NEXT: u16 = 104;

const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
const IID_ITASKBAR_LIST3: GUID = GUID::from_u128(0xea1afb91_9e28_4b86_90e9_9e9f8a5eefaf);

/// Raw COM vtable for `ITaskbarList3` matching Microsoft's `shobjidl_core.h` binary layout.
#[repr(C)]
struct ITaskbarList3Vtbl {
    // IUnknown (0..=2)
    _query_interface: usize,
    _add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // ITaskbarList (3..=7)
    hr_init: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    _add_tab: usize,
    _delete_tab: usize,
    _activate_tab: usize,
    _set_active_alt: usize,
    // ITaskbarList2 (8)
    _mark_fullscreen_window: usize,
    // ITaskbarList3 (9..=20)
    _set_progress_value: usize,
    _set_progress_state: usize,
    _register_tab: usize,
    _unregister_tab: usize,
    _set_tab_order: usize,
    _set_tab_active: usize,
    thumb_bar_add_buttons:
        unsafe extern "system" fn(*mut c_void, HWND, u32, *const THUMBBUTTON) -> HRESULT,
    thumb_bar_update_buttons:
        unsafe extern "system" fn(*mut c_void, HWND, u32, *const THUMBBUTTON) -> HRESULT,
    _thumb_bar_set_image_list: usize,
    _set_overlay_icon: usize,
    _set_thumbnail_tooltip: usize,
    _set_thumbnail_clip: usize,
}

#[repr(C)]
struct ITaskbarList3Raw {
    vtbl: *const ITaskbarList3Vtbl,
}

#[derive(Clone, Copy)]
struct TaskbarCom(NonNull<ITaskbarList3Raw>);

impl TaskbarCom {
    unsafe fn vtbl(&self) -> Option<&ITaskbarList3Vtbl> {
        let ptr = (*self.0.as_ptr()).vtbl;
        ptr.as_ref()
    }

    unsafe fn hr_init(&self) -> HRESULT {
        match self.vtbl() {
            Some(v) => (v.hr_init)(self.0.as_ptr().cast::<c_void>()),
            None => -1,
        }
    }

    unsafe fn thumb_bar_add_buttons(&self, hwnd: HWND, buttons: &[THUMBBUTTON]) -> HRESULT {
        match self.vtbl() {
            Some(v) => (v.thumb_bar_add_buttons)(
                self.0.as_ptr().cast::<c_void>(),
                hwnd,
                buttons.len() as u32,
                buttons.as_ptr(),
            ),
            None => -1,
        }
    }

    unsafe fn thumb_bar_update_buttons(&self, hwnd: HWND, buttons: &[THUMBBUTTON]) -> HRESULT {
        match self.vtbl() {
            Some(v) => (v.thumb_bar_update_buttons)(
                self.0.as_ptr().cast::<c_void>(),
                hwnd,
                buttons.len() as u32,
                buttons.as_ptr(),
            ),
            None => -1,
        }
    }

    unsafe fn release(self) {
        if let Some(v) = self.vtbl() {
            (v.release)(self.0.as_ptr().cast::<c_void>());
        }
    }
}

#[derive(Clone, Copy)]
struct TaskbarIcons {
    prev: HICON,
    play: HICON,
    pause: HICON,
    next: HICON,
}

impl TaskbarIcons {
    fn load() -> Option<Self> {
        let hinst: HMODULE = unsafe { GetModuleHandleW(std::ptr::null()) };
        if hinst.is_null() {
            return None;
        }
        let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);

        let prev = load_embedded_icon(hinst, ICON_RES_PREV, cx, cy);
        let play = load_embedded_icon(hinst, ICON_RES_PLAY, cx, cy);
        let pause = load_embedded_icon(hinst, ICON_RES_PAUSE, cx, cy);
        let next = load_embedded_icon(hinst, ICON_RES_NEXT, cx, cy);
        if prev.is_null() || play.is_null() || pause.is_null() || next.is_null() {
            return None;
        }
        Some(Self {
            prev,
            play,
            pause,
            next,
        })
    }
}

fn load_embedded_icon(hinst: HMODULE, res_id: u16, cx: i32, cy: i32) -> HICON {
    // `LR_SHARED` returns a process-owned cached handle from the embedded static `.ico` resource;
    // Microsoft docs mandate not passing `LR_SHARED` handles to `DestroyIcon`.
    unsafe {
        LoadImageW(
            hinst,
            std::ptr::without_provenance(usize::from(res_id)),
            IMAGE_ICON,
            cx,
            cy,
            LR_SHARED,
        )
    }
}

struct HwndTaskbarState {
    hwnd: HWND,
    taskbar_com: Option<TaskbarCom>,
    com_initialized: bool,
    icons: Option<TaskbarIcons>,
    buttons_added: bool,
    is_playing: bool,
    language: Language,
    action_tx: Sender<MediaAction>,
    headless_tx: Option<Sender<BgAction>>,
    window_hidden: Arc<AtomicBool>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
}

impl HwndTaskbarState {
    fn release_resources(&mut self) {
        self.icons = None;
        if let Some(com) = self.taskbar_com.take() {
            unsafe {
                com.release();
            }
        }
        if self.com_initialized {
            self.com_initialized = false;
            unsafe {
                CoUninitialize();
            }
        }
        self.buttons_added = false;
    }
}

thread_local! {
    static TASKBAR_STATES: RefCell<HashMap<isize, HwndTaskbarState>> = RefCell::new(HashMap::new());
}

fn taskbar_button_created_msg() -> u32 {
    static MSG_ID: OnceLock<u32> = OnceLock::new();
    *MSG_ID.get_or_init(|| {
        let name: Vec<u16> = "TaskbarButtonCreated\0".encode_utf16().collect();
        unsafe { RegisterWindowMessageW(name.as_ptr()) }
    })
}

/// UI-thread handle managing the Windows taskbar thumbnail media buttons for the main window.
pub struct TaskbarControls {
    hwnd_key: isize,
}

impl TaskbarControls {
    /// Registers taskbar thumbnail controls on `hwnd` using the shared `win_frameless` WndProc
    /// (must be called on the UI thread, ideally before the window's initial `set_visible(true)`
    /// so `TaskbarButtonCreated` is caught).
    pub fn install(
        hwnd: Option<*mut c_void>,
        action_tx: Sender<MediaAction>,
        window_hidden: Arc<AtomicBool>,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        let raw_hwnd = hwnd?;
        if raw_hwnd.is_null() {
            return None;
        }
        let hw: HWND = raw_hwnd;
        let _ = taskbar_button_created_msg();

        if !crate::platform::win_frameless::ensure_window_proc(raw_hwnd) {
            return None;
        }

        let key = hw as isize;
        TASKBAR_STATES.with(|cell| {
            cell.borrow_mut().insert(
                key,
                HwndTaskbarState {
                    hwnd: hw,
                    taskbar_com: None,
                    com_initialized: false,
                    icons: None,
                    buttons_added: false,
                    is_playing: false,
                    language: Language::default(),
                    action_tx,
                    headless_tx: None,
                    window_hidden,
                    wake_ui,
                },
            );
        });

        Some(Self { hwnd_key: key })
    }

    pub fn attach_headless_tx(&self, tx: Sender<BgAction>) {
        TASKBAR_STATES.with(|cell| {
            if let Some(st) = cell.borrow_mut().get_mut(&self.hwnd_key) {
                st.headless_tx = Some(tx);
            }
        });
    }

    pub fn set_language(&self, lang: Language) {
        let should_update = TASKBAR_STATES.with(|cell| {
            let mut map = cell.borrow_mut();
            let Some(st) = map.get_mut(&self.hwnd_key) else {
                return false;
            };
            if st.language == lang {
                return false;
            }
            st.language = lang;
            st.buttons_added
        });
        if should_update {
            update_buttons_for_key(self.hwnd_key);
        }
    }

    pub fn set_playing(&self, playing: bool) {
        let (needs_init, needs_update, hwnd_opt) = TASKBAR_STATES.with(|cell| {
            let mut map = cell.borrow_mut();
            let Some(st) = map.get_mut(&self.hwnd_key) else {
                return (false, false, None);
            };
            let changed = st.is_playing != playing;
            st.is_playing = playing;
            if st.buttons_added {
                (false, changed, None)
            } else {
                (true, false, Some(st.hwnd))
            }
        });
        if needs_init {
            if let Some(hw) = hwnd_opt {
                if unsafe { IsWindowVisible(hw) != 0 } {
                    init_and_add_buttons(hw);
                }
            }
        } else if needs_update {
            update_buttons_for_key(self.hwnd_key);
        }
    }
}

impl Drop for TaskbarControls {
    fn drop(&mut self) {
        let removed = TASKBAR_STATES.with(|cell| cell.borrow_mut().remove(&self.hwnd_key));
        if let Some(mut st) = removed {
            st.release_resources();
        }
    }
}

/// Dispatches taskbar-related messages from the shared WndProc in `win_frameless`.
/// Returns `Some(0)` when a `THBN_CLICKED` command was handled, or `None` to continue chaining.
pub(crate) fn handle_window_message(hwnd: HWND, msg: u32, wparam: WPARAM) -> Option<LRESULT> {
    let created_msg = taskbar_button_created_msg();
    if created_msg != 0 && msg == created_msg {
        init_and_add_buttons(hwnd);
        return None;
    }

    if msg == WM_COMMAND {
        if let Some(button_id) = decode_thumb_command_wparam(wparam) {
            if dispatch_button_click(hwnd as isize, button_id) {
                return Some(0);
            }
        }
    }

    None
}

/// Cleans up taskbar COM state when the main window receives `WM_NCDESTROY`.
pub(crate) fn on_window_destroy(hwnd: HWND) {
    let removed = TASKBAR_STATES.with(|cell| cell.borrow_mut().remove(&(hwnd as isize)));
    if let Some(mut st) = removed {
        st.release_resources();
    }
}

fn ensure_com_and_icons(key: isize) -> Option<(TaskbarCom, HWND, [THUMBBUTTON; 3])> {
    // Check whether COM / icons already exist without holding RefCell across CoCreateInstance.
    let (existing_com, existing_icons) = TASKBAR_STATES.with(|cell| {
        let map = cell.borrow();
        let st = map.get(&key)?;
        Some((st.taskbar_com, st.icons))
    })?;

    let mut newly_init_com = false;
    let taskbar_com = match existing_com {
        Some(com) => com,
        None => {
            let hr_com =
                unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
            newly_init_com = hr_com >= 0;
            let mut raw_slot = MaybeUninit::<*mut c_void>::zeroed();
            let hr_create = unsafe {
                CoCreateInstance(
                    &CLSID_TASKBAR_LIST,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ITASKBAR_LIST3,
                    raw_slot.as_mut_ptr(),
                )
            };
            let created = if hr_create >= 0 {
                NonNull::new(unsafe { raw_slot.assume_init() }.cast::<ITaskbarList3Raw>())
                    .map(TaskbarCom)
            } else {
                None
            };
            let Some(com) = created else {
                if newly_init_com {
                    unsafe {
                        CoUninitialize();
                    }
                }
                return None;
            };
            if unsafe { com.hr_init() } < 0 {
                unsafe {
                    com.release();
                    if newly_init_com {
                        CoUninitialize();
                    }
                }
                return None;
            }
            com
        }
    };

    let icons = match existing_icons {
        Some(ic) => ic,
        None => match TaskbarIcons::load() {
            Some(ic) => ic,
            None => {
                if existing_com.is_none() {
                    unsafe {
                        taskbar_com.release();
                        if newly_init_com {
                            CoUninitialize();
                        }
                    }
                }
                return None;
            }
        },
    };

    // Persist newly created resources back into thread-local state, cleaning up any
    // duplicate COM allocation if a nested COM message loop re-entered on the UI thread.
    let mut leak_com = false;
    let committed = TASKBAR_STATES.with(|cell| {
        let mut map = cell.borrow_mut();
        let st = map.get_mut(&key)?;
        if st.taskbar_com.is_none() {
            st.taskbar_com = Some(taskbar_com);
            st.com_initialized = newly_init_com;
        } else if existing_com.is_none() {
            leak_com = true;
        }
        if st.icons.is_none() {
            st.icons = Some(icons);
        }
        Some((
            st.taskbar_com?,
            st.icons?,
            st.hwnd,
            st.is_playing,
            st.language,
        ))
    });
    if committed.is_none() {
        leak_com = existing_com.is_none();
    }
    if leak_com {
        unsafe {
            taskbar_com.release();
            if newly_init_com {
                CoUninitialize();
            }
        }
    }
    let (active_com, active_icons, active_hwnd, active_playing, active_lang) = committed?;
    let buttons = build_thumb_buttons(active_icons, active_playing, active_lang);
    Some((active_com, active_hwnd, buttons))
}

fn init_and_add_buttons(hwnd: HWND) {
    let key = hwnd as isize;
    TASKBAR_STATES.with(|cell| {
        if let Some(st) = cell.borrow_mut().get_mut(&key) {
            st.buttons_added = false;
        }
    });
    let Some((taskbar_com, hw, buttons)) = ensure_com_and_icons(key) else {
        return;
    };
    let hr = unsafe { taskbar_com.thumb_bar_add_buttons(hw, &buttons) };
    if hr >= 0 {
        TASKBAR_STATES.with(|cell| {
            if let Some(st) = cell.borrow_mut().get_mut(&key) {
                st.buttons_added = true;
            }
        });
    }
}

fn update_buttons_for_key(key: isize) {
    let payload = TASKBAR_STATES.with(|cell| {
        let map = cell.borrow();
        let st = map.get(&key)?;
        if !st.buttons_added {
            return None;
        }
        let com = st.taskbar_com?;
        let icons = st.icons?;
        Some((
            com,
            st.hwnd,
            build_thumb_buttons(icons, st.is_playing, st.language),
        ))
    });
    if let Some((taskbar_com, hw, buttons)) = payload {
        unsafe {
            let _ = taskbar_com.thumb_bar_update_buttons(hw, &buttons);
        }
    }
}

fn dispatch_button_click(key: isize, button_id: u32) -> bool {
    let Some(action) = decode_thumb_button_id(button_id) else {
        return false;
    };
    // Clone channels & flags out of RefCell before invoking callbacks to stay re-entrancy safe.
    let target = TASKBAR_STATES.with(|cell| {
        let map = cell.borrow();
        let st = map.get(&key)?;
        Some((
            st.window_hidden.load(Ordering::Acquire),
            st.headless_tx.clone(),
            st.action_tx.clone(),
            st.wake_ui.clone(),
        ))
    });
    let Some((is_hidden, headless_tx, action_tx, wake_ui)) = target else {
        return false;
    };
    if is_hidden {
        if let Some(bg) = headless_tx {
            let _ = bg.send(BgAction::from(action));
        }
    } else {
        let _ = action_tx.send(action);
        wake_ui();
    }
    true
}

fn tooltips_for(lang: Language) -> (&'static str, &'static str, &'static str, &'static str) {
    match lang {
        Language::Vietnamese => ("Bài trước", "Phát", "Tạm dừng", "Bài tiếp theo"),
        Language::German => ("Vorheriger Titel", "Abspielen", "Pause", "Nächster Titel"),
        Language::Russian => (
            "Предыдущий трек",
            "Воспроизвести",
            "Пауза",
            "Следующий трек",
        ),
        Language::Spanish => ("Anterior", "Reproducir", "Pausar", "Siguiente"),
        Language::ChineseSimplified => ("上一首", "播放", "暂停", "下一首"),
        Language::English => ("Previous", "Play", "Pause", "Next"),
    }
}

fn build_thumb_buttons(icons: TaskbarIcons, is_playing: bool, lang: Language) -> [THUMBBUTTON; 3] {
    let (prev_tip, play_tip, pause_tip, next_tip) = tooltips_for(lang);
    let mask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
    let make_btn = |id: u32, icon: HICON, tip: &str| THUMBBUTTON {
        dwMask: mask,
        iId: id,
        iBitmap: 0,
        hIcon: icon,
        szTip: encode_tooltip_utf16(tip),
        dwFlags: THBF_ENABLED,
    };
    [
        make_btn(BTN_PREV, icons.prev, prev_tip),
        make_btn(
            BTN_PLAY_PAUSE,
            if is_playing { icons.pause } else { icons.play },
            if is_playing { pause_tip } else { play_tip },
        ),
        make_btn(BTN_NEXT, icons.next, next_tip),
    ]
}

fn encode_tooltip_utf16(text: &str) -> [u16; 260] {
    let mut buf = [0u16; 260];
    for (dst, ch) in buf.iter_mut().take(259).zip(text.encode_utf16()) {
        *dst = ch;
    }
    buf
}

fn decode_thumb_command_wparam(wparam: WPARAM) -> Option<u32> {
    let notify = ((wparam >> 16) & 0xFFFF) as u32;
    if notify == THBN_CLICKED {
        Some((wparam & 0xFFFF) as u32)
    } else {
        None
    }
}

fn decode_thumb_button_id(button_id: u32) -> Option<MediaAction> {
    match button_id {
        BTN_PREV => Some(MediaAction::Previous),
        BTN_PLAY_PAUSE => Some(MediaAction::Toggle),
        BTN_NEXT => Some(MediaAction::Next),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_thbn_clicked_button_ids_and_ignores_unrelated_wm_command() {
        let wp_prev = ((THBN_CLICKED as usize) << 16) | (BTN_PREV as usize);
        let wp_play = ((THBN_CLICKED as usize) << 16) | (BTN_PLAY_PAUSE as usize);
        let wp_next = ((THBN_CLICKED as usize) << 16) | (BTN_NEXT as usize);
        let wp_other = (0x0001usize << 16) | (BTN_PREV as usize);

        assert_eq!(decode_thumb_command_wparam(wp_prev), Some(BTN_PREV));
        assert_eq!(decode_thumb_command_wparam(wp_play), Some(BTN_PLAY_PAUSE));
        assert_eq!(decode_thumb_command_wparam(wp_next), Some(BTN_NEXT));
        assert_eq!(decode_thumb_command_wparam(wp_other), None);

        assert!(matches!(
            decode_thumb_button_id(BTN_PREV),
            Some(MediaAction::Previous)
        ));
        assert!(matches!(
            decode_thumb_button_id(BTN_PLAY_PAUSE),
            Some(MediaAction::Toggle)
        ));
        assert!(matches!(
            decode_thumb_button_id(BTN_NEXT),
            Some(MediaAction::Next)
        ));
        assert!(decode_thumb_button_id(99).is_none());
    }

    #[test]
    fn tooltip_encoder_nul_terminates_and_bounds_long_strings() {
        let short = encode_tooltip_utf16("Play");
        assert_eq!(
            &short[..5],
            &[b'P' as u16, b'l' as u16, b'a' as u16, b'y' as u16, 0]
        );
        let long = "x".repeat(400);
        let encoded = encode_tooltip_utf16(&long);
        assert_eq!(encoded[259], 0);
        assert_eq!(encoded[258], b'x' as u16);
    }

    #[test]
    fn embedded_icon_resource_ids_are_distinct_and_do_not_shadow_app_icon() {
        let ids = [ICON_RES_PREV, ICON_RES_PLAY, ICON_RES_PAUSE, ICON_RES_NEXT];
        assert!(ids.iter().all(|&id| id > 1));
        for (i, &a) in ids.iter().enumerate() {
            for &b in &ids[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
