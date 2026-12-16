// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Windows Taskbar Thumbnail Toolbar (`ITaskbarList3`) media controls.
//!
//! Adds Previous, Play/Pause, and Next buttons directly inside the Windows taskbar hover
//! preview thumbnail via `ITaskbarList3::ThumbBarAddButtons` / `ThumbBarUpdateButtons`,
//! handles `WM_COMMAND` (`THBN_CLICKED`) and `TaskbarButtonCreated` (including Explorer
//! restarts) through a `SetWindowSubclass` hook that composes cleanly with both frameless
//! (`win_frameless`) and native-chrome windows, and swaps Play <-> Pause icons dynamically.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crossbeam_channel::Sender;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, THBF_ENABLED, THBN_CLICKED,
    THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, IsWindowVisible, RegisterWindowMessageW, HICON, ICONINFO,
    WM_COMMAND, WM_NCDESTROY,
};

use crate::audio::headless::BgAction;
use crate::audio::media_keys::MediaAction;
use crate::i18n::Language;

const TASKBAR_SUBCLASS_ID: usize = 0x4D54_4C59; // "MTLY"
const ICON_SIDE: usize = 32;

const BTN_PREV: u32 = 1;
const BTN_PLAY_PAUSE: u32 = 2;
const BTN_NEXT: u32 = 3;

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
    fn create() -> Option<Self> {
        let prev = create_hicon_from_bgra(&render_glyph_bgra(TaskbarGlyph::Previous));
        let play = create_hicon_from_bgra(&render_glyph_bgra(TaskbarGlyph::Play));
        let pause = create_hicon_from_bgra(&render_glyph_bgra(TaskbarGlyph::Pause));
        let next = create_hicon_from_bgra(&render_glyph_bgra(TaskbarGlyph::Next));
        if prev.is_null() || play.is_null() || pause.is_null() || next.is_null() {
            for icon in [prev, play, pause, next] {
                if !icon.is_null() {
                    unsafe {
                        let _ = DestroyIcon(icon);
                    }
                }
            }
            return None;
        }
        Some(Self {
            prev,
            play,
            pause,
            next,
        })
    }

    fn destroy(self) {
        for icon in [self.prev, self.play, self.pause, self.next] {
            if !icon.is_null() {
                unsafe {
                    let _ = DestroyIcon(icon);
                }
            }
        }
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
        if let Some(icons) = self.icons.take() {
            icons.destroy();
        }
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
    /// Installs the `SetWindowSubclass` hook on `hwnd` (must be called on the UI thread,
    /// ideally before the window's initial `set_visible(true)` so `TaskbarButtonCreated` is caught).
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

        let ok = unsafe {
            SetWindowSubclass(hw, Some(taskbar_subclass_proc), TASKBAR_SUBCLASS_ID, 0) != 0
        };
        if !ok {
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
            unsafe {
                let _ = RemoveWindowSubclass(
                    st.hwnd,
                    Some(taskbar_subclass_proc),
                    TASKBAR_SUBCLASS_ID,
                );
            }
            st.release_resources();
        }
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
        None => match TaskbarIcons::create() {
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
    // duplicate allocation if a nested COM message loop re-entered on the UI thread.
    let mut leak_com = false;
    let mut leak_icons = false;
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
        } else if existing_icons.is_none() {
            leak_icons = true;
        }
        Some((st.taskbar_com?, st.icons?, st.hwnd, st.is_playing, st.language))
    });
    if committed.is_none() {
        leak_com = existing_com.is_none();
        leak_icons = existing_icons.is_none();
    }
    if leak_icons {
        icons.destroy();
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

unsafe extern "system" fn taskbar_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _dw_ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(taskbar_subclass_proc), uid_subclass);
        let removed = TASKBAR_STATES.with(|cell| cell.borrow_mut().remove(&(hwnd as isize)));
        if let Some(mut st) = removed {
            st.release_resources();
        }
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }

    let created_msg = taskbar_button_created_msg();
    if created_msg != 0 && msg == created_msg {
        init_and_add_buttons(hwnd);
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }

    if msg == WM_COMMAND {
        if let Some(button_id) = decode_thumb_command_wparam(wparam) {
            if dispatch_button_click(hwnd as isize, button_id) {
                return 0;
            }
        }
    }

    DefSubclassProc(hwnd, msg, wparam, lparam)
}

fn tooltips_for(lang: Language) -> (&'static str, &'static str, &'static str, &'static str) {
    match lang {
        Language::Vietnamese => ("Bài trước", "Phát", "Tạm dừng", "Bài tiếp theo"),
        Language::German => ("Vorheriger Titel", "Abspielen", "Pause", "Nächster Titel"),
        Language::Russian => ("Предыдущий трек", "Воспроизвести", "Пауза", "Следующий трек"),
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

#[derive(Clone, Copy)]
enum TaskbarGlyph {
    Previous,
    Play,
    Pause,
    Next,
}

/// Renders a crisp 32x32 4x-supersampled white glyph in premultiplied BGRA byte order.
fn render_glyph_bgra(glyph: TaskbarGlyph) -> Vec<u8> {
    let mut pixels = vec![0u8; ICON_SIDE * ICON_SIDE * 4];
    const SUB: usize = 2;
    const INV_SUB: f32 = 1.0 / (SUB as f32);
    const INV_SAMPLES: f32 = 1.0 / ((SUB * SUB) as f32);

    for py in 0..ICON_SIDE {
        for px in 0..ICON_SIDE {
            let mut hits = 0u32;
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let x = px as f32 + (sx as f32 + 0.5) * INV_SUB;
                    let y = py as f32 + (sy as f32 + 0.5) * INV_SUB;
                    if glyph_contains(glyph, x, y) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                // Premultiplied white (RGB = alpha) for halo-free Windows taskbar compositing.
                let alpha = (hits as f32 * INV_SAMPLES * 255.0).round() as u8;
                let off = (py * ICON_SIDE + px) * 4;
                pixels[off] = alpha;
                pixels[off + 1] = alpha;
                pixels[off + 2] = alpha;
                pixels[off + 3] = alpha;
            }
        }
    }
    pixels
}

fn glyph_contains(glyph: TaskbarGlyph, x: f32, y: f32) -> bool {
    match glyph {
        TaskbarGlyph::Play => {
            // Right-pointing triangle centered in 32x32
            if !(9.5..=24.5).contains(&x) {
                return false;
            }
            let t = (x - 9.5) / 15.0;
            let half_h = 9.5 * (1.0 - t);
            (y - 16.0).abs() <= half_h
        }
        TaskbarGlyph::Pause => {
            let in_y = (7.0..=25.0).contains(&y);
            let left_bar = (9.0..=13.5).contains(&x);
            let right_bar = (18.5..=23.0).contains(&x);
            in_y && (left_bar || right_bar)
        }
        TaskbarGlyph::Previous => {
            let bar = (7.0..=10.0).contains(&x) && (7.5..=24.5).contains(&y);
            let tri = if (11.5..=24.5).contains(&x) {
                let t = (x - 11.5) / 13.0;
                (y - 16.0).abs() <= 8.5 * t
            } else {
                false
            };
            bar || tri
        }
        TaskbarGlyph::Next => {
            let bar = (22.0..=25.0).contains(&x) && (7.5..=24.5).contains(&y);
            let tri = if (7.5..=20.5).contains(&x) {
                let t = (x - 7.5) / 13.0;
                (y - 16.0).abs() <= 8.5 * (1.0 - t)
            } else {
                false
            };
            bar || tri
        }
    }
}

fn create_hicon_from_bgra(bgra: &[u8]) -> HICON {
    let expected = ICON_SIDE * ICON_SIDE * 4;
    if bgra.len() != expected {
        return std::ptr::null_mut();
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ICON_SIDE as i32,
            // Negative height creates a top-down DIB matching our row-major pixel buffer.
            biHeight: -(ICON_SIDE as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        ..Default::default()
    };

    let mut bits_slot = MaybeUninit::<*mut c_void>::zeroed();
    let hbm_color: HBITMAP = unsafe {
        CreateDIBSection(
            std::ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            bits_slot.as_mut_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    let bits_ptr = if !hbm_color.is_null() {
        NonNull::new(unsafe { bits_slot.assume_init() })
    } else {
        None
    };
    let Some(bits_non_null) = bits_ptr else {
        if !hbm_color.is_null() {
            unsafe {
                let _ = DeleteObject(hbm_color);
            }
        }
        return std::ptr::null_mut();
    };

    unsafe {
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_non_null.as_ptr().cast::<u8>(), expected);
    }

    // 1-bit monochrome AND mask (all zeros — alpha channel drives transparency).
    let mask_bytes = [0u8; (ICON_SIDE * ICON_SIDE) / 8];
    let hbm_mask: HBITMAP = unsafe {
        CreateBitmap(
            ICON_SIDE as i32,
            ICON_SIDE as i32,
            1,
            1,
            mask_bytes.as_ptr().cast::<c_void>(),
        )
    };
    if hbm_mask.is_null() {
        unsafe {
            let _ = DeleteObject(hbm_color);
        }
        return std::ptr::null_mut();
    }

    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
    }
    hicon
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
        assert_eq!(&short[..5], &[b'P' as u16, b'l' as u16, b'a' as u16, b'y' as u16, 0]);
        let long = "x".repeat(400);
        let encoded = encode_tooltip_utf16(&long);
        assert_eq!(encoded[259], 0);
        assert_eq!(encoded[258], b'x' as u16);
    }

    #[test]
    fn procedural_glyphs_render_non_empty_premultiplied_bgra() {
        for glyph in [
            TaskbarGlyph::Previous,
            TaskbarGlyph::Play,
            TaskbarGlyph::Pause,
            TaskbarGlyph::Next,
        ] {
            let buf = render_glyph_bgra(glyph);
            assert_eq!(buf.len(), ICON_SIDE * ICON_SIDE * 4);
            let (pixels, rem) = buf.as_chunks::<4>();
            assert!(rem.is_empty());
            let lit = pixels.iter().filter(|px| px[3] > 0).count();
            assert!(lit > 40, "glyph should have visible pixels");
            assert!(pixels
                .iter()
                .all(|px| px[0] == px[3] && px[1] == px[3] && px[2] == px[3]));
        }
    }
}
