// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;

use crate::audio::headless::BgAction;

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    SeekTo(f64),
    SeekRelative(f64),
}

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum MediaCmd {
    SetMetadata {
        title: String,
        artist: String,
        duration_secs: f64,
        cover_url: Option<String>,
    },
    SetPlaying {
        playing: bool,
        position_secs: f64,
    },
}

#[derive(Clone)]
pub struct MediaController {
    tx: Option<std::sync::mpsc::Sender<MediaCmd>>,
    bg_tx: Arc<Mutex<Option<Sender<BgAction>>>>,
    allow_cover_url: Arc<AtomicBool>,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
fn safe_secs(secs: f64) -> f64 {
    if secs.is_finite() {
        secs.clamp(0.0, 86_400.0)
    } else {
        0.0
    }
}

fn sanitize_cover_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("file://")
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

impl MediaController {
    #[cfg(target_os = "windows")]
    pub fn start(
        hwnd: Option<*mut std::ffi::c_void>,
        action_tx: Sender<MediaAction>,
        window_hidden: Arc<AtomicBool>,
        repaint: Arc<dyn Fn() + Send + Sync>,
        _raise_window: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        use std::time::Duration;

        use souvlaki::{
            MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
            PlatformConfig, SeekDirection,
        };
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED,
        };

        let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
        let allow_cover_url = Arc::new(AtomicBool::new(true));

        let Some(hwnd_raw) = hwnd else {
            return Self {
                tx: None,
                bg_tx,
                allow_cover_url,
            };
        };
        let hwnd_addr = hwnd_raw as usize;
        if hwnd_addr == 0 {
            return Self {
                tx: None,
                bg_tx,
                allow_cover_url,
            };
        }

        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<MediaCmd>();
        let bg_tx_cb = bg_tx.clone();

        let spawned = std::thread::Builder::new()
            .name("media-controls".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let hr =
                        unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
                    let com_init = hr >= 0;

                    let config = PlatformConfig {
                        display_name: "MotlySCL",
                        dbus_name: "motly_scl",
                        hwnd: Some(hwnd_addr as *mut std::ffi::c_void),
                    };

                    if let Ok(mut controls) = MediaControls::new(config) {
                        let _ = controls.attach(move |event: MediaControlEvent| {
                            let mapped = match event {
                                MediaControlEvent::Play => Some(MediaAction::Play),
                                MediaControlEvent::Pause | MediaControlEvent::Stop => {
                                    Some(MediaAction::Pause)
                                }
                                MediaControlEvent::Toggle => Some(MediaAction::Toggle),
                                MediaControlEvent::Next => Some(MediaAction::Next),
                                MediaControlEvent::Previous => Some(MediaAction::Previous),
                                MediaControlEvent::SetPosition(MediaPosition(dur)) => {
                                    Some(MediaAction::SeekTo(dur.as_secs_f64()))
                                }
                                MediaControlEvent::Seek(dir) => {
                                    Some(MediaAction::SeekRelative(match dir {
                                        SeekDirection::Forward => 10.0,
                                        SeekDirection::Backward => -10.0,
                                    }))
                                }
                                _ => None,
                            };
                            if let Some(action) = mapped {
                                if window_hidden.load(Ordering::Acquire) {
                                    if let Some(ref tx) =
                                        *bg_tx_cb.lock().unwrap_or_else(|e| e.into_inner())
                                    {
                                        let _ = tx.send(BgAction::from(action));
                                    }
                                } else {
                                    let _ = action_tx.send(action);
                                    repaint();
                                }
                            }
                        });

                        while let Ok(cmd) = cmd_rx.recv() {
                            match cmd {
                                MediaCmd::SetMetadata {
                                    title,
                                    artist,
                                    duration_secs,
                                    cover_url,
                                } => {
                                    let dur = safe_secs(duration_secs);
                                    let dur_opt = (dur > 0.0).then(|| Duration::from_secs_f64(dur));
                                    let res = controls.set_metadata(MediaMetadata {
                                        title: Some(&title),
                                        artist: Some(&artist),
                                        duration: dur_opt,
                                        // SMTC thumbnail on Windows.
                                        cover_url: cover_url.as_deref(),
                                        ..Default::default()
                                    });
                                    if res.is_err() && cover_url.is_some() {
                                        let _ = controls.set_metadata(MediaMetadata {
                                            title: Some(&title),
                                            artist: Some(&artist),
                                            duration: dur_opt,
                                            cover_url: None,
                                            ..Default::default()
                                        });
                                    }
                                }
                                MediaCmd::SetPlaying {
                                    playing,
                                    position_secs,
                                } => {
                                    let pos = safe_secs(position_secs);
                                    let progress =
                                        Some(MediaPosition(Duration::from_secs_f64(pos)));
                                    let state = if playing {
                                        MediaPlayback::Playing { progress }
                                    } else {
                                        MediaPlayback::Paused { progress }
                                    };
                                    let _ = controls.set_playback(state);
                                }
                            }
                        }
                    }

                    if com_init {
                        unsafe {
                            CoUninitialize();
                        }
                    }
                }));
            });

        if spawned.is_ok() {
            Self {
                tx: Some(cmd_tx),
                bg_tx,
                allow_cover_url,
            }
        } else {
            Self {
                tx: None,
                bg_tx,
                allow_cover_url,
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub fn start(
        _hwnd: Option<*mut std::ffi::c_void>,
        action_tx: Sender<MediaAction>,
        window_hidden: Arc<AtomicBool>,
        repaint: Arc<dyn Fn() + Send + Sync>,
        raise_window: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        use souvlaki::{
            MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
            PlatformConfig, SeekDirection,
        };
        use std::time::Duration;

        let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
        let bg_tx_cb = bg_tx.clone();
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<MediaCmd>();
        let spawned = std::thread::Builder::new()
            .name("mpris-controls".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let config = PlatformConfig {
                        display_name: "MotlySCL",
                        dbus_name: "motly_scl",
                        hwnd: None,
                    };
                    if let Ok(mut controls) = MediaControls::new(config) {
                        let _ = controls.attach(move |event| {
                            if matches!(event, MediaControlEvent::Raise) {
                                raise_window();
                                return;
                            }
                            let action = match event {
                                MediaControlEvent::Play => Some(MediaAction::Play),
                                MediaControlEvent::Pause | MediaControlEvent::Stop => {
                                    Some(MediaAction::Pause)
                                }
                                MediaControlEvent::Toggle => Some(MediaAction::Toggle),
                                MediaControlEvent::Next => Some(MediaAction::Next),
                                MediaControlEvent::Previous => Some(MediaAction::Previous),
                                MediaControlEvent::SetPosition(MediaPosition(pos)) => {
                                    Some(MediaAction::SeekTo(pos.as_secs_f64()))
                                }
                                MediaControlEvent::Seek(dir) => {
                                    Some(MediaAction::SeekRelative(match dir {
                                        SeekDirection::Forward => 10.0,
                                        SeekDirection::Backward => -10.0,
                                    }))
                                }
                                _ => None,
                            };
                            if let Some(action) = action {
                                if window_hidden.load(Ordering::Acquire) {
                                    if let Some(tx) =
                                        bg_tx_cb.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                                    {
                                        let _ = tx.send(BgAction::from(action));
                                    }
                                } else {
                                    let _ = action_tx.send(action);
                                    repaint();
                                }
                            }
                        });
                        while let Ok(cmd) = cmd_rx.recv() {
                            match cmd {
                                MediaCmd::SetMetadata {
                                    title,
                                    artist,
                                    duration_secs,
                                    cover_url,
                                } => {
                                    let dur = safe_secs(duration_secs);
                                    let dur_opt = (dur > 0.0).then(|| Duration::from_secs_f64(dur));
                                    let res = controls.set_metadata(MediaMetadata {
                                        title: Some(&title),
                                        artist: Some(&artist),
                                        duration: dur_opt,
                                        // SMTC thumbnail on Windows.
                                        cover_url: cover_url.as_deref(),
                                        ..Default::default()
                                    });
                                    if res.is_err() && cover_url.is_some() {
                                        let _ = controls.set_metadata(MediaMetadata {
                                            title: Some(&title),
                                            artist: Some(&artist),
                                            duration: dur_opt,
                                            cover_url: None,
                                            ..Default::default()
                                        });
                                    }
                                }
                                MediaCmd::SetPlaying {
                                    playing,
                                    position_secs,
                                } => {
                                    let pos = Duration::from_secs_f64(safe_secs(position_secs));
                                    let progress = Some(MediaPosition(pos));
                                    let state = if playing {
                                        MediaPlayback::Playing { progress }
                                    } else {
                                        MediaPlayback::Paused { progress }
                                    };
                                    let _ = controls.set_playback(state);
                                }
                            }
                        }
                    }
                }));
            });
        Self {
            tx: spawned.is_ok().then_some(cmd_tx),
            bg_tx,
            allow_cover_url: Arc::new(AtomicBool::new(true)),
        }
    }

    /// macOS: `MPRemoteCommandCenter` (hardware media keys, AirPods, Control
    /// Center transport buttons) plus `MPNowPlayingInfoCenter` (title, artist,
    /// elapsed time and album art in Control Center and on the Lock Screen).
    #[cfg(target_os = "macos")]
    pub fn start(
        _hwnd: Option<*mut std::ffi::c_void>,
        action_tx: Sender<MediaAction>,
        window_hidden: Arc<AtomicBool>,
        repaint: Arc<dyn Fn() + Send + Sync>,
        _raise_window: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        use souvlaki::{
            MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
            PlatformConfig,
        };
        use std::time::Duration;

        let bg_tx: Arc<Mutex<Option<Sender<BgAction>>>> = Arc::new(Mutex::new(None));
        let bg_tx_cb = bg_tx.clone();
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<MediaCmd>();
        let spawned = std::thread::Builder::new()
            .name("now-playing-controls".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let config = PlatformConfig {
                        display_name: "MotlySCL",
                        dbus_name: "motly_scl",
                        hwnd: None,
                    };
                    let controls = objc2::rc::autoreleasepool(|_pool| {
                        let Ok(mut controls) = MediaControls::new(config) else {
                            return None;
                        };
                        // MPRemoteCommandCenter only surfaces the media widget while
                        // playback is claimed; start paused until the first track.
                        let _ = controls.set_playback(MediaPlayback::Stopped);
                        let _ = controls.attach(move |event: MediaControlEvent| {
                            objc2::rc::autoreleasepool(|_pool| {
                                let action = match event {
                                    MediaControlEvent::Play => Some(MediaAction::Play),
                                    MediaControlEvent::Pause | MediaControlEvent::Stop => {
                                        Some(MediaAction::Pause)
                                    }
                                    MediaControlEvent::Toggle => Some(MediaAction::Toggle),
                                    MediaControlEvent::Next => Some(MediaAction::Next),
                                    MediaControlEvent::Previous => Some(MediaAction::Previous),
                                    MediaControlEvent::SetPosition(MediaPosition(pos)) => {
                                        Some(MediaAction::SeekTo(pos.as_secs_f64()))
                                    }
                                    MediaControlEvent::Seek(dir) => Some(MediaAction::SeekRelative(
                                        if matches!(dir, souvlaki::SeekDirection::Forward) {
                                            10.0
                                        } else {
                                            -10.0
                                        },
                                    )),
                                    _ => None,
                                };
                                if let Some(action) = action {
                                    if window_hidden.load(Ordering::Acquire) {
                                        if let Some(tx) = bg_tx_cb
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .as_ref()
                                        {
                                            let _ = tx.send(BgAction::from(action));
                                        }
                                    } else {
                                        let _ = action_tx.send(action);
                                        repaint();
                                    }
                                }
                            });
                        });
                        Some(controls)
                    });
                    let Some(mut controls) = controls else {
                        return;
                    };
                    while let Ok(cmd) = cmd_rx.recv() {
                        objc2::rc::autoreleasepool(|_pool| match cmd {
                            MediaCmd::SetMetadata {
                                title,
                                artist,
                                duration_secs,
                                cover_url,
                            } => {
                                let dur = safe_secs(duration_secs);
                                let _ = controls.set_metadata(MediaMetadata {
                                    title: Some(&title),
                                    artist: Some(&artist),
                                    album: Some("SoundCloud"),
                                    duration: (dur > 0.0).then(|| Duration::from_secs_f64(dur)),
                                    cover_url: cover_url.as_deref(),
                                });
                            }
                            MediaCmd::SetPlaying {
                                playing,
                                position_secs,
                            } => {
                                let pos = Duration::from_secs_f64(safe_secs(position_secs));
                                let progress = Some(MediaPosition(pos));
                                let state = if playing {
                                    MediaPlayback::Playing { progress }
                                } else {
                                    MediaPlayback::Paused { progress }
                                };
                                let _ = controls.set_playback(state);
                            }
                        });
                    }
                }));
            });
        Self {
            tx: spawned.is_ok().then_some(cmd_tx),
            bg_tx,
            allow_cover_url: Arc::new(AtomicBool::new(true)),
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    pub fn start(
        _hwnd: Option<*mut std::ffi::c_void>,
        _action_tx: Sender<MediaAction>,
        _window_hidden: Arc<AtomicBool>,
        _repaint: Arc<dyn Fn() + Send + Sync>,
        _raise_window: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            tx: None,
            bg_tx: Arc::new(Mutex::new(None)),
            allow_cover_url: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn attach_headless_tx(&self, tx: Sender<BgAction>) {
        *self.bg_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    /// Controls whether artwork URLs are passed to the OS media integration
    /// (disabled when user chooses `ArtworkMode::Off` so external image fetches stay off).
    pub fn set_allow_cover_url(&self, allow: bool) {
        self.allow_cover_url.store(allow, Ordering::Relaxed);
    }

    /// Publishes the current track to the OS media controls.
    ///
    /// `cover_url` becomes the Control Center / Lock Screen artwork on macOS,
    /// the SMTC thumbnail on Windows and `mpris:artUrl` on Linux.
    pub fn set_metadata(
        &self,
        title: &str,
        artist: &str,
        duration_secs: f64,
        cover_url: Option<&str>,
    ) {
        if let Some(ref tx) = self.tx {
            let gated_cover = if self.allow_cover_url.load(Ordering::Relaxed) {
                sanitize_cover_url(cover_url)
            } else {
                None
            };
            let _ = tx.send(MediaCmd::SetMetadata {
                title: title.to_string(),
                artist: artist.to_string(),
                duration_secs,
                cover_url: gated_cover,
            });
        }
    }

    pub fn set_playback(&self, playing: bool, position_secs: f64) {
        if let Some(ref tx) = self.tx {
            let _ = tx.send(MediaCmd::SetPlaying {
                playing,
                position_secs,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_cover_url;

    #[test]
    fn sanitize_cover_url_filters_empty_and_unsupported_schemes() {
        assert_eq!(sanitize_cover_url(None), None);
        assert_eq!(sanitize_cover_url(Some("")), None);
        assert_eq!(sanitize_cover_url(Some("   ")), None);
        assert_eq!(sanitize_cover_url(Some("javascript:alert(1)")), None);
        assert_eq!(
            sanitize_cover_url(Some("  https://i1.sndcdn.com/artworks-001.jpg  ")),
            Some("https://i1.sndcdn.com/artworks-001.jpg".to_string())
        );
    }
}
