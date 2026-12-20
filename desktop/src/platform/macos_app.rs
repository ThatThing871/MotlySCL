// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Native AppKit integration for the macOS build.
//!
//! Responsibilities:
//! * Give the process the display name "MotlySCL" (an unbundled `cargo run` would
//!   otherwise show the raw binary name `motly-scl` in the menu bar).
//! * Pin AppKit to Dark Aqua so the native titlebar, sheets and the standard
//!   About panel match the app's always-dark UI instead of flashing a light
//!   chrome on a light-mode Mac.
//! * Add the missing `Window` menu (Minimize / Zoom / Close / Bring All to Front)
//!   on top of the App menu that winit installs.
//! * Toggle between `Regular` and `Accessory` activation policy when the app is
//!   parked in the menu bar, so no orphan Dock icon is left behind.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::sel;
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSMenu, NSMenuItem,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSActivityOptions, NSObjectProtocol, NSProcessInfo, NSString,
};

const APP_NAME: &str = "MotlySCL";

static PROCESS_INIT: Once = Once::new();
static DOCK_VISIBLE: AtomicBool = AtomicBool::new(true);
static LIGHT_APPEARANCE: AtomicBool = AtomicBool::new(false);

struct SendActivity(Retained<ProtocolObject<dyn NSObjectProtocol>>);
// SAFETY: Apple documents `NSProcessInfo` activity tokens (`beginActivityWithOptions:reason:`
// and `endActivity:`) as thread-safe and valid to end from any thread.
unsafe impl Send for SendActivity {}

static PLAYBACK_ACTIVITY: OnceLock<Mutex<Option<SendActivity>>> = OnceLock::new();

fn main_thread() -> Option<MainThreadMarker> {
    MainThreadMarker::new()
}

/// Prepares the process before the first window is created. Must run on the
/// main thread; a no-op elsewhere.
pub fn install() {
    let Some(mtm) = main_thread() else {
        return;
    };
    PROCESS_INIT.call_once(|| {
        objc2::rc::autoreleasepool(|_pool| {
            NSProcessInfo::processInfo().setProcessName(&NSString::from_str(APP_NAME));
            let app = NSApplication::sharedApplication(mtm);
            // Every bundled theme is dark; forcing Dark Aqua keeps the native chrome
            // in step with egui instead of following the system light/dark setting.
            // SAFETY: the appearance-name constant is an immutable framework string.
            if let Some(dark) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) } {
                app.setAppearance(Some(&dark));
            }
            let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        });
    });
}

/// Switches the AppKit window chrome appearance between Light Aqua (for Apple Pearl Light)
/// and Dark Aqua (for dark themes / Now Playing / Miniplayer). Idempotent and 0-cost when unchanged.
pub fn set_light_appearance(light: bool) {
    if LIGHT_APPEARANCE.load(Ordering::Acquire) == light {
        return;
    }
    let Some(mtm) = main_thread() else {
        return;
    };
    objc2::rc::autoreleasepool(|_pool| {
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: Both appearance-name constants are immutable AppKit framework strings.
        let appearance = unsafe {
            NSAppearance::appearanceNamed(if light {
                NSAppearanceNameAqua
            } else {
                NSAppearanceNameDarkAqua
            })
        };
        if let Some(appearance) = appearance {
            app.setAppearance(Some(&appearance));
            LIGHT_APPEARANCE.store(light, Ordering::Release);
        }
    });
}

/// Appends a `Window` menu (Minimize `⌘M`, Zoom, Close `⌘W`, Bring All to Front)
/// next to the App menu winit already installed. Idempotent.
pub fn install_window_menu() {
    let Some(mtm) = main_thread() else {
        return;
    };
    // AppKit reports misuse by raising NSException, which would unwind into
    // Rust's `extern "C"` frame and abort the process. Menu decoration is pure
    // polish, so a failure is logged and the app keeps running.
    let result = objc2::exception::catch(std::panic::AssertUnwindSafe(|| build_window_menu(mtm)));
    if let Err(exception) = result {
        eprintln!("[macos] Window menu unavailable: {exception:?}");
    }
}

fn build_window_menu(mtm: MainThreadMarker) {
    objc2::rc::autoreleasepool(|_pool| {
        let app = NSApplication::sharedApplication(mtm);
        let Some(menubar) = app.mainMenu() else {
            return;
        };
        // `itemAtIndex:` raises when the index is out of range, so guard first.
        if menubar.numberOfItems() > 1 && menubar.itemWithTitle(ns_string!("Window")).is_some() {
            return;
        }

        let window_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Window"));

        let minimize = menu_item(mtm, "Minimize", sel!(performMiniaturize:), "m");
        let zoom = menu_item(mtm, "Zoom", sel!(performZoom:), "");
        let close = menu_item(mtm, "Close", sel!(performClose:), "w");
        let front = menu_item(mtm, "Bring All to Front", sel!(arrangeInFront:), "");

        window_menu.addItem(&minimize);
        window_menu.addItem(&zoom);
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        window_menu.addItem(&close);
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        window_menu.addItem(&front);

        let window_item = NSMenuItem::new(mtm);
        window_item.setTitle(ns_string!("Window"));
        window_item.setSubmenu(Some(&window_menu));
        menubar.addItem(&window_item);

        normalize_app_menu(&menubar);
    });
}

/// `NSProcessInfo.setProcessName` is a no-op on modern macOS, so an unbundled
/// build would show "motly-scl" in the menu bar. Rename the App menu (and its
/// About/Hide/Quit items) to the product name; inside `MotlySCL.app` the
/// executable is already named `MotlySCL` and this is a no-op.
fn normalize_app_menu(menubar: &NSMenu) {
    if menubar.numberOfItems() == 0 {
        return;
    }
    let Some(app_item) = menubar.itemAtIndex(0) else {
        return;
    };
    app_item.setTitle(ns_string!("MotlySCL"));
    let Some(sub) = app_item.submenu() else {
        return;
    };
    let count = sub.numberOfItems();
    for index in 0..count {
        let Some(item) = sub.itemAtIndex(index) else {
            continue;
        };
        let title = item.title().to_string();
        if title.contains("motly-scl") {
            item.setTitle(&NSString::from_str(&title.replace("motly-scl", APP_NAME)));
        }
    }
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    key_equivalent: &str,
) -> Retained<NSMenuItem> {
    unsafe {
        let title_ns = NSString::from_str(title);
        let key_ns = NSString::from_str(key_equivalent);
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &title_ns,
            Some(action),
            &key_ns,
        );
        if !key_equivalent.is_empty() {
            item.setKeyEquivalentModifierMask(objc2_app_kit::NSEventModifierFlags::Command);
        }
        item
    }
}

/// Shows or hides the Dock icon while keeping the menu-bar extra alive.
///
/// macOS reports the accessory policy as a permanent one-way transition, so the
/// app stays an accessory (menu-bar-only) once the window is parked there and
/// restores `Regular` when the window comes back.
pub fn set_dock_icon_visible(visible: bool) {
    let Some(mtm) = main_thread() else {
        return;
    };
    if DOCK_VISIBLE.load(Ordering::Acquire) == visible {
        return;
    }
    objc2::rc::autoreleasepool(|_pool| {
        let app = NSApplication::sharedApplication(mtm);
        let policy = if visible {
            NSApplicationActivationPolicy::Regular
        } else {
            NSApplicationActivationPolicy::Accessory
        };
        if app.setActivationPolicy(policy) {
            DOCK_VISIBLE.store(visible, Ordering::Release);
            if visible {
                activate();
            }
        }
    });
}

/// Brings the app (and its window) to the front after being restored from the
/// menu bar.
pub fn activate() {
    let Some(mtm) = main_thread() else {
        return;
    };
    objc2::rc::autoreleasepool(|_pool| {
        let app = NSApplication::sharedApplication(mtm);
        // Explicit user restoration (menu bar Show click or second-instance launch)
        // must bring the window above other apps cleanly on macOS 14+ as well.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    });
}

/// Prevents macOS App Nap and background timer/network/CPU throttling while audio
/// is playing (even when occluded, minimized to Dock, or parked in the menu bar),
/// and releases the assertion immediately when playback pauses or stops so idle
/// battery consumption remains minimal.
pub fn set_playback_activity(active: bool) {
    let slot = PLAYBACK_ACTIVITY.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    match (active, guard.is_some()) {
        (true, false) => {
            objc2::rc::autoreleasepool(|_pool| {
                let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                    NSActivityOptions::UserInitiated | NSActivityOptions::LatencyCritical,
                    ns_string!("Playing SoundCloud audio in background"),
                );
                *guard = Some(SendActivity(token));
            });
        }
        (false, true) => {
            if let Some(SendActivity(token)) = guard.take() {
                objc2::rc::autoreleasepool(|_pool| {
                    // SAFETY: `token` was created by `beginActivityWithOptions_reason` on
                    // `NSProcessInfo::processInfo()` and is ended at most once.
                    unsafe {
                        NSProcessInfo::processInfo().endActivity(&token);
                    }
                });
            }
        }
        _ => {}
    }
}
