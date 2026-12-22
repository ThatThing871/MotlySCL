// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Modular cross-platform audio output device discovery, server-aware routing,
//! friendly endpoint naming, and resilient stream recovery helpers.

use std::collections::BTreeSet;
use std::num::NonZeroU16;
#[cfg(any(target_os = "linux", test))]
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{BufferSize, DeviceDescription, SampleFormat, StreamError};
use rodio::stream::{supported_output_configs, DeviceSinkBuilder, MixerDeviceSink};

/// Preferred output channel count for music playback.
///
/// Opening virtual 5.1/7.1 surround endpoints (e.g. Razer 7.1 Surround Sound) at 2 channels
/// lets Windows/APO apply surround virtualization cleanly without 8-bit driver distortion.
pub const PREFERRED_OUTPUT_CHANNELS: u16 = 2;

/// Pure metadata describing one supported output stream configuration for deterministic ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputConfigCandidate {
    pub index: usize,
    pub channels: u16,
    pub sample_rate: u32,
    pub is_f32: bool,
    pub is_i16: bool,
}

/// Returns `true` when the device's OS default configuration exposes more than 2 channels
/// (e.g. virtual 5.1/7.1 headsets), indicating we should try opening 2-channel stereo first.
pub fn should_prefer_stereo_override(default_channels: u16) -> bool {
    default_channels > PREFERRED_OUTPUT_CHANNELS
}

/// Ranks supported output configurations, preferring 2-channel stereo configs (matching
/// `target_sample_rate`, then 48 kHz / 44.1 kHz, F32 > I16 > other) ahead of mono and >2ch
/// surround configs. Zero-channel entries are ignored.
pub fn rank_output_configs_stereo_first(
    candidates: &[OutputConfigCandidate],
    target_sample_rate: Option<u32>,
) -> Vec<usize> {
    let mut ranked: Vec<((u8, u8, u8, usize), usize)> = candidates
        .iter()
        .filter(|c| c.channels > 0)
        .map(|c| {
            let channel_rank = match c.channels {
                PREFERRED_OUTPUT_CHANNELS => 0,
                1 => 1,
                _ => 2,
            };
            let rate_rank = match target_sample_rate {
                Some(target) if c.sample_rate == target => 0,
                _ if c.sample_rate == 48_000 => 1,
                _ if c.sample_rate == 44_100 => 2,
                _ if (48_001..=96_000).contains(&c.sample_rate) => 3,
                _ => 4,
            };
            let format_rank = if c.is_f32 {
                0
            } else if c.is_i16 {
                1
            } else {
                2
            };
            ((channel_rank, rate_rank, format_rank, c.index), c.index)
        })
        .collect();

    ranked.sort_by_key(|&(key, _)| key);
    ranked.into_iter().map(|(_, idx)| idx).collect()
}

/// Formats an actionable error message when Linux audio output cannot be opened.
#[cfg(any(target_os = "linux", test))]
pub fn format_linux_no_output_error(
    server: SoundServerState,
    has_pipewire_hint: bool,
    has_pulse_hint: bool,
) -> String {
    if server.pipewire && !has_pipewire_hint {
        "PipeWire is running, but no ALSA PipeWire bridge was found. Install 'pipewire-alsa' \
         (e.g. 'sudo pacman -S pipewire-alsa' on Arch/CachyOS or 'sudo apt install pipewire-alsa' \
         on Debian/Ubuntu) and restart MotlySCL."
            .to_string()
    } else if server.pipewire {
        "PipeWire audio output is temporarily unavailable; waiting to reconnect.".to_string()
    } else if server.pulse && !has_pulse_hint {
        "PulseAudio is running, but no ALSA PulseAudio bridge was found. Install 'alsa-plugins' / \
         'pulseaudio-alsa' and restart MotlySCL."
            .to_string()
    } else if server.pulse {
        "PulseAudio sound server output unavailable; waiting to reconnect.".to_string()
    } else {
        "No usable audio output device available.".to_string()
    }
}

/// Detected user-space sound servers in the active Linux desktop session.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SoundServerState {
    pub pipewire: bool,
    pub pulse: bool,
}

#[cfg(any(target_os = "linux", test))]
impl SoundServerState {
    pub fn any_active(self) -> bool {
        self.pipewire || self.pulse
    }
}

/// Pure classifier for ALSA `pcm_id` and hint description strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinuxDeviceClass {
    /// Sound-server routed default (`default` mentioning PipeWire/Pulse) or `pipewire`.
    PipeWireServer = 0,
    /// `pulse` or `default` routed through PulseAudio.
    PulseServer = 1,
    /// Virtual `default` / `sysdefault` alias (without explicit `CARD=`).
    SystemDefaultAlias = 2,
    /// Software-mixed ALSA plugin (`dmix*`, `plug*` without `plughw`).
    SharedPlugin = 3,
    /// Card-level converted output (`plughw:*`, `front:*`, `sysdefault:CARD=*`).
    CardPlugin = 4,
    /// Raw exclusive/unusable endpoints (`hw:*`, `dsnoop:*`, `surround*`, `iec958*`, `hdmi*`, `null`, `discard`).
    RawOrExcluded = 5,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxDeviceDescriptor {
    pub index: usize,
    pub driver_id: String,
    pub name: String,
    pub extended_lower: String,
}

/// Resolves whether a `cpal::StreamError` indicates lost/invalidated audio output
/// requiring stream teardown & reconnect vs a recoverable glitch (`BufferUnderrun`).
pub fn is_fatal_stream_error(err: &StreamError) -> bool {
    !matches!(err, StreamError::BufferUnderrun)
}

/// Computes bounded backoff delay (in milliseconds) after an output open/reconnect failure.
pub fn reconnect_backoff_ms(consecutive_failures: u32) -> u64 {
    let shift = consecutive_failures.min(4);
    (600u64.saturating_mul(1u64 << shift)).min(4_000)
}

/// Selects the display name shown in Settings and saved in `config.output_device`.
///
/// On Windows WASAPI, `cpal` puts `DeviceDesc` (often identical across endpoints of the
/// same audio chip, e.g. `"Realtek(R) Audio"`) in `desc.name()` and puts the distinct
/// Windows endpoint `FriendlyName` (e.g. `"Speakers (Realtek(R) Audio)"` vs
/// `"Headphones (Realtek(R) Audio)"`) in `desc.extended().first()`.
pub fn format_device_display_name(
    raw_name: &str,
    extended_lines: &[String],
    is_windows: bool,
) -> String {
    if is_windows {
        if let Some(friendly) = extended_lines.first().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return friendly.to_string();
        }
    }
    raw_name.trim().to_string()
}

pub fn device_display_name(desc: &DeviceDescription) -> String {
    format_device_display_name(desc.name(), desc.extended(), cfg!(target_os = "windows"))
}

fn extended_lower_joined(desc: &DeviceDescription) -> String {
    desc.extended()
        .iter()
        .map(|l| l.trim().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

fn device_matches_preferred(desc: &DeviceDescription, target_name: &str) -> bool {
    device_display_name(desc) == target_name || desc.name().trim() == target_name
}

/// Classifies an ALSA device using its `driver()` (`pcm_id`), `name()`, and lowercased `extended()` lines.
pub fn classify_linux_device(driver_id: &str, name: &str, extended_lower: &str) -> LinuxDeviceClass {
    let drv = driver_id.trim().to_ascii_lowercase();
    let base_id = drv.split(':').next().unwrap_or(&drv);
    let name_lower = name.trim().to_ascii_lowercase();

    if drv.is_empty() || base_id == "null" || base_id == "discard" || base_id == "dsnoop" {
        return LinuxDeviceClass::RawOrExcluded;
    }

    if base_id == "pipewire" || drv.contains("pipewire") || name_lower.contains("pipewire") {
        return LinuxDeviceClass::PipeWireServer;
    }

    if base_id == "pulse" || drv.contains("pulse") || name_lower.contains("pulseaudio") {
        return LinuxDeviceClass::PulseServer;
    }

    if base_id == "default" {
        if extended_lower.contains("pipewire") {
            return LinuxDeviceClass::PipeWireServer;
        }
        if extended_lower.contains("pulseaudio") || extended_lower.contains("pulse sound server") {
            return LinuxDeviceClass::PulseServer;
        }
        if extended_lower.contains("direct hardware")
            || extended_lower.contains("hardware device")
            || drv.contains("card=")
        {
            return LinuxDeviceClass::CardPlugin;
        }
        return LinuxDeviceClass::SystemDefaultAlias;
    }

    if base_id == "sysdefault" && !drv.contains("card=") {
        return LinuxDeviceClass::SystemDefaultAlias;
    }

    if matches!(base_id, "dmix" | "plug") {
        return LinuxDeviceClass::SharedPlugin;
    }

    if matches!(base_id, "plughw" | "front" | "sysdefault") {
        return LinuxDeviceClass::CardPlugin;
    }

    if matches!(
        base_id,
        "hw" | "surround21"
            | "surround40"
            | "surround41"
            | "surround50"
            | "surround51"
            | "surround71"
            | "iec958"
            | "spdif"
            | "hdmi"
    ) || extended_lower.contains("direct hardware device")
    {
        return LinuxDeviceClass::RawOrExcluded;
    }

    LinuxDeviceClass::CardPlugin
}

/// Ranks Linux device indices for automatic ("System Default") playback.
///
/// When PipeWire or PulseAudio is running, raw hardware (`hw:`, `plughw:`, `sysdefault:CARD=`,
/// `front:`, `dmix`, etc.) is NEVER included, preventing PipeWire master-volume bypass and
/// exclusive card locks against browsers like Chrome/Firefox.
#[cfg(any(target_os = "linux", test))]
pub fn rank_linux_auto_devices(
    devices: &[LinuxDeviceDescriptor],
    server: SoundServerState,
) -> Vec<usize> {
    let mut ranked: Vec<(u8, usize)> = devices
        .iter()
        .filter_map(|dev| {
            let class = classify_linux_device(&dev.driver_id, &dev.name, &dev.extended_lower);
            let is_default_pcm = dev.driver_id.trim().eq_ignore_ascii_case("default");
            let priority = if server.any_active() {
                match class {
                    // Explicit PipeWire/Pulse `default` keeps user's custom PipeWire routing first.
                    LinuxDeviceClass::PipeWireServer if is_default_pcm => 0,
                    LinuxDeviceClass::PipeWireServer => 1,
                    LinuxDeviceClass::PulseServer if is_default_pcm => 0,
                    LinuxDeviceClass::PulseServer => 2,
                    // Ambiguous `default` only after verified `pipewire` / `pulse` server endpoints.
                    LinuxDeviceClass::SystemDefaultAlias if is_default_pcm => 3,
                    _ => return None,
                }
            } else {
                match class {
                    LinuxDeviceClass::SystemDefaultAlias => 0,
                    _ if is_default_pcm => 0,
                    LinuxDeviceClass::SharedPlugin => 1,
                    LinuxDeviceClass::CardPlugin => 2,
                    LinuxDeviceClass::PipeWireServer | LinuxDeviceClass::PulseServer => 3,
                    LinuxDeviceClass::RawOrExcluded => {
                        let drv_lower = dev.driver_id.trim().to_ascii_lowercase();
                        let base = drv_lower.split(':').next().unwrap_or("");
                        if matches!(base, "null" | "discard" | "dsnoop" | "") {
                            return None;
                        }
                        4
                    }
                }
            };
            Some((priority, dev.index))
        })
        .collect();

    ranked.sort_by_key(|&(prio, idx)| (prio, idx));
    ranked.into_iter().map(|(_, idx)| idx).collect()
}

#[cfg(any(target_os = "linux", test))]
fn trim_non_empty(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

/// Checks whether PipeWire or PulseAudio runtime sockets exist given env inputs and a path checker.
#[cfg(any(target_os = "linux", test))]
pub fn detect_sound_servers_with<F>(
    pipewire_remote: Option<&str>,
    pipewire_runtime_dir: Option<&str>,
    pulse_server: Option<&str>,
    pulse_runtime_path: Option<&str>,
    xdg_runtime_dir: Option<&str>,
    uid: Option<u32>,
    socket_exists: F,
) -> SoundServerState
where
    F: Fn(&Path) -> bool,
{
    let run_user_fallback = uid.map(|u| format!("/run/user/{u}"));
    let runtime_root = trim_non_empty(xdg_runtime_dir).or(run_user_fallback.as_deref());

    let pw_remote = trim_non_empty(pipewire_remote);
    let pw_dir = trim_non_empty(pipewire_runtime_dir).or(runtime_root);
    let pipewire = pw_remote.is_some()
        || pw_dir.is_some_and(|dir| socket_exists(&Path::new(dir).join("pipewire-0")));

    let pulse_env = trim_non_empty(pulse_server).is_some();
    let pulse_dir = trim_non_empty(pulse_runtime_path).map(Path::new);
    let pulse = pulse_env
        || pulse_dir.is_some_and(|p| socket_exists(&p.join("native")) || socket_exists(p))
        || runtime_root.is_some_and(|dir| socket_exists(&Path::new(dir).join("pulse/native")));

    SoundServerState { pipewire, pulse }
}

/// Detects active PipeWire / PulseAudio user-session servers on the current Linux host.
#[cfg(target_os = "linux")]
pub fn detect_linux_sound_servers() -> SoundServerState {
    let pw_remote = std::env::var("PIPEWIRE_REMOTE").ok();
    let pw_dir = std::env::var("PIPEWIRE_RUNTIME_DIR").ok();
    let pulse_srv = std::env::var("PULSE_SERVER").ok();
    let pulse_dir = std::env::var("PULSE_RUNTIME_PATH").ok();
    let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
    let uid = std::fs::metadata("/proc/self").ok().map(|m| {
        use std::os::unix::fs::MetadataExt;
        m.uid()
    });
    detect_sound_servers_with(
        pw_remote.as_deref(),
        pw_dir.as_deref(),
        pulse_srv.as_deref(),
        pulse_dir.as_deref(),
        xdg.as_deref(),
        uid,
        |p| p.exists(),
    )
}

/// Returns `false` on Linux when PipeWire or PulseAudio is running (sound servers
/// route `"default"` across sinks transparently, whereas polling CPAL/ALSA every 3s
/// reparses `/usr/share/alsa/*.conf` and probes `/dev/snd/controlC*` FDs).
pub fn should_poll_default_output_route() -> bool {
    #[cfg(target_os = "linux")]
    {
        !detect_linux_sound_servers().any_active()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

fn select_output_signature(id: String, name_fallback: impl FnOnce() -> String) -> Option<(String, String)> {
    if !id.is_empty() {
        return Some((id, String::new()));
    }
    let name = name_fallback();
    if name.is_empty() {
        None
    } else {
        Some((String::new(), name))
    }
}

/// Returns a lightweight unique signature for the OS default output device.
///
/// Prefers `Device::id()` (on Windows WASAPI, `IMMDevice::GetId` returns the unique endpoint
/// GUID without opening `IPropertyStore` / `PROPSYS.dll` COM property buffers) and falls back
/// to `Device::description()` only if the backend provides no device ID.
pub fn default_output_signature() -> Option<(String, String)> {
    let dev = cpal::default_host().default_output_device()?;
    let id = dev.id().map(|id| id.1).unwrap_or_default();
    select_output_signature(id, || {
        dev.description()
            .ok()
            .map(|d| device_display_name(&d))
            .unwrap_or_default()
    })
}

fn is_excluded_sink_device(desc: &DeviceDescription) -> bool {
    let drv = desc.driver().unwrap_or("");
    let base = drv.trim().split(':').next().unwrap_or("").to_ascii_lowercase();
    matches!(base.as_str(), "null" | "discard" | "dsnoop")
}

/// Lists available OS audio output device names for the Settings device selector.
pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names = BTreeSet::new();
    for dev in devices {
        if let Ok(desc) = dev.description() {
            if is_excluded_sink_device(&desc) {
                continue;
            }
            if cfg!(target_os = "linux") {
                let drv = desc.driver().unwrap_or("");
                let ext = extended_lower_joined(&desc);
                if classify_linux_device(drv, desc.name(), &ext) == LinuxDeviceClass::RawOrExcluded {
                    continue;
                }
            }
            let name = device_display_name(&desc);
            if !name.is_empty() {
                names.insert(name);
            }
        }
    }
    names.into_iter().collect()
}

fn make_error_cb<F>(on_fatal: F) -> impl FnMut(StreamError) + Send + Clone + 'static
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    let sent = Arc::new(AtomicBool::new(false));
    move |err: StreamError| {
        if !is_fatal_stream_error(&err) {
            return;
        }
        if !sent.swap(true, Ordering::AcqRel) {
            on_fatal();
        }
    }
}

fn try_open_ranked_configs<F>(
    dev: &cpal::Device,
    target_sr: Option<u32>,
    stereo_only: bool,
    on_fatal: &F,
) -> Option<MixerDeviceSink>
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    let configs: Vec<_> = supported_output_configs(dev).ok()?.collect();
    let cands: Vec<OutputConfigCandidate> = configs
        .iter()
        .enumerate()
        .filter(|(_, cfg)| !stereo_only || cfg.channels() == PREFERRED_OUTPUT_CHANNELS)
        .map(|(index, cfg)| OutputConfigCandidate {
            index,
            channels: cfg.channels(),
            sample_rate: cfg.sample_rate(),
            is_f32: matches!(cfg.sample_format(), SampleFormat::F32),
            is_i16: matches!(cfg.sample_format(), SampleFormat::I16),
        })
        .collect();
    for idx in rank_output_configs_stereo_first(&cands, target_sr) {
        if let Some(cfg) = configs.get(idx) {
            let cb = make_error_cb(on_fatal.clone());
            if let Ok(mut sink) = DeviceSinkBuilder::default()
                .with_device(dev.clone())
                .with_supported_config(cfg)
                .with_buffer_size(BufferSize::Default)
                .with_error_callback(cb)
                .open_stream()
            {
                sink.log_on_drop(false);
                return Some(sink);
            }
        }
    }
    None
}

fn try_open_device<F>(dev: cpal::Device, on_fatal: &F) -> Result<MixerDeviceSink, String>
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    let default_cfg = dev.default_output_config().ok();
    let target_sr = default_cfg.as_ref().map(|c| c.sample_rate());
    let prefer_stereo = default_cfg
        .as_ref()
        .is_some_and(|c| should_prefer_stereo_override(c.channels()));

    if prefer_stereo {
        if let Some(stereo_ch) = NonZeroU16::new(PREFERRED_OUTPUT_CHANNELS) {
            let cb = make_error_cb(on_fatal.clone());
            if let Ok(mut sink) = DeviceSinkBuilder::from_device(dev.clone()).and_then(|b| {
                b.with_channels(stereo_ch)
                    .with_error_callback(cb)
                    .open_stream()
            }) {
                sink.log_on_drop(false);
                return Ok(sink);
            }

            let cb_def = make_error_cb(on_fatal.clone());
            if let Ok(mut sink) = DeviceSinkBuilder::from_device(dev.clone()).and_then(|b| {
                b.with_channels(stereo_ch)
                    .with_buffer_size(BufferSize::Default)
                    .with_error_callback(cb_def)
                    .open_stream()
            }) {
                sink.log_on_drop(false);
                return Ok(sink);
            }
        }

        if let Some(sink) = try_open_ranked_configs(&dev, target_sr, true, on_fatal) {
            return Ok(sink);
        }
    }

    let cb = make_error_cb(on_fatal.clone());
    if let Ok(mut sink) = DeviceSinkBuilder::from_device(dev.clone())
        .and_then(|b| b.with_error_callback(cb).open_sink_or_fallback())
    {
        sink.log_on_drop(false);
        return Ok(sink);
    }

    // Fallback when `default_output_config()` fails or Fixed buffer size is rejected by a
    // USB DAC / Bluetooth profile / virtual node: walk `supported_output_configs` ranked
    // stereo-first with `BufferSize::Default`.
    if let Some(sink) = try_open_ranked_configs(&dev, target_sr, false, on_fatal) {
        return Ok(sink);
    }

    Err("Could not open audio output stream on device".to_string())
}

fn try_open_preferred_device<F>(target_name: &str, on_fatal: &F) -> Option<MixerDeviceSink>
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    let host = cpal::default_host();
    let devs = host.output_devices().ok()?;
    let mut matches: Vec<(u8, cpal::Device)> = devs
        .filter_map(|dev| {
            let desc = dev.description().ok()?;
            if !device_matches_preferred(&desc, target_name) || is_excluded_sink_device(&desc) {
                return None;
            }
            let exact_display = device_display_name(&desc) == target_name;
            let prio = if cfg!(target_os = "linux") {
                let drv = desc.driver().unwrap_or("");
                let ext = extended_lower_joined(&desc);
                let base_prio = classify_linux_device(drv, desc.name(), &ext) as u8;
                if exact_display {
                    base_prio
                } else {
                    base_prio.saturating_add(8)
                }
            } else if exact_display {
                0
            } else {
                1
            };
            Some((prio, dev))
        })
        .collect();
    matches.sort_by_key(|(prio, _)| *prio);
    for (_, dev) in matches {
        if let Ok(sink) = try_open_device(dev, on_fatal) {
            return Some(sink);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn open_auto_linux<F>(on_fatal: &F) -> Result<MixerDeviceSink, String>
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    let host = cpal::default_host();
    let server = detect_linux_sound_servers();
    let mut raw_devs = Vec::new();
    let mut descriptors = Vec::new();

    if let Ok(devs) = host.output_devices() {
        for (idx, dev) in devs.enumerate() {
            let Ok(desc) = dev.description() else {
                continue;
            };
            let driver_id = desc.driver().unwrap_or("").trim().to_string();
            let name = desc.name().trim().to_string();
            let extended_lower = extended_lower_joined(&desc);
            descriptors.push(LinuxDeviceDescriptor {
                index: idx,
                driver_id,
                name,
                extended_lower,
            });
            raw_devs.push((idx, dev));
        }
    }

    let ranked = rank_linux_auto_devices(&descriptors, server);
    let has_pipewire_hint = descriptors.iter().any(|d| {
        classify_linux_device(&d.driver_id, &d.name, &d.extended_lower)
            == LinuxDeviceClass::PipeWireServer
    });
    let has_pulse_hint = descriptors.iter().any(|d| {
        classify_linux_device(&d.driver_id, &d.name, &d.extended_lower)
            == LinuxDeviceClass::PulseServer
    });
    let has_server_hint = has_pipewire_hint || has_pulse_hint;
    let has_default_hint = descriptors
        .iter()
        .any(|d| d.driver_id.trim().eq_ignore_ascii_case("default"));

    for target_idx in ranked {
        if let Some((_, dev)) = raw_devs.iter().find(|(idx, _)| *idx == target_idx) {
            if let Ok(sink) = try_open_device(dev.clone(), on_fatal) {
                return Ok(sink);
            }
        }
    }

    // Only query synthetic `default` when no PipeWire/Pulse hint existed or no server is running,
    // so an active PipeWire desktop never silently drops into raw ALSA hardware (`hw:`).
    if !has_default_hint && (!server.any_active() || !has_server_hint) {
        if let Some(def) = host.default_output_device() {
            if let Ok(sink) = try_open_device(def, on_fatal) {
                return Ok(sink);
            }
        }
    }

    Err(format_linux_no_output_error(
        server,
        has_pipewire_hint,
        has_pulse_hint,
    ))
}

/// Opens the preferred output device or falls back cleanly without bypassing active Linux sound servers.
pub fn open_device_sink_resilient<F>(
    preferred_name: Option<&str>,
    on_fatal_error: F,
) -> Result<MixerDeviceSink, String>
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    if let Some(target_name) = preferred_name.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(sink) = try_open_preferred_device(target_name, &on_fatal_error) {
            return Ok(sink);
        }
    }

    #[cfg(target_os = "linux")]
    {
        open_auto_linux(&on_fatal_error)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let host = cpal::default_host();
        if let Some(def) = host.default_output_device() {
            if let Ok(sink) = try_open_device(def, &on_fatal_error) {
                return Ok(sink);
            }
        }
        if let Ok(devs) = host.output_devices() {
            for dev in devs {
                if dev
                    .description()
                    .map(|d| is_excluded_sink_device(&d))
                    .unwrap_or(false)
                {
                    continue;
                }
                if let Ok(sink) = try_open_device(dev, &on_fatal_error) {
                    return Ok(sink);
                }
            }
        }
        Err("No usable audio output device available".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::BackendSpecificError;

    #[test]
    fn buffer_underrun_is_non_fatal_while_disconnect_and_invalidated_are_fatal() {
        assert!(!is_fatal_stream_error(&StreamError::BufferUnderrun));
        assert!(is_fatal_stream_error(&StreamError::DeviceNotAvailable));
        assert!(is_fatal_stream_error(&StreamError::StreamInvalidated));
        assert!(is_fatal_stream_error(&StreamError::BackendSpecific {
            err: BackendSpecificError {
                description: "POLLERR".to_string(),
            }
        }));
    }

    #[test]
    fn windows_display_name_prefers_friendly_endpoint_while_linux_keeps_raw_name() {
        let win_ext = vec!["Speakers (Realtek(R) Audio)".to_string()];
        assert_eq!(
            format_device_display_name("Realtek(R) Audio", &win_ext, true),
            "Speakers (Realtek(R) Audio)"
        );
        let win_hp = vec!["Headphones (Realtek(R) Audio)".to_string()];
        assert_eq!(
            format_device_display_name("Realtek(R) Audio", &win_hp, true),
            "Headphones (Realtek(R) Audio)"
        );
        assert_eq!(
            format_device_display_name("USB Audio", &[], true),
            "USB Audio"
        );

        let linux_ext = vec![
            "HDA Intel PCH, ALC256 Analog".to_string(),
            "Direct hardware device without any conversions".to_string(),
        ];
        assert_eq!(
            format_device_display_name("HDA Intel PCH, ALC256 Analog", &linux_ext, false),
            "HDA Intel PCH, ALC256 Analog"
        );
    }

    #[test]
    fn linux_auto_ranking_excludes_raw_hardware_when_pipewire_or_pulse_runs() {
        let devs = vec![
            LinuxDeviceDescriptor {
                index: 0,
                driver_id: "hw:CARD=PCH,DEV=0".to_string(),
                name: "HDA Intel PCH, ALC256 Analog".to_string(),
                extended_lower: "direct hardware device without any conversions".to_string(),
            },
            LinuxDeviceDescriptor {
                index: 1,
                driver_id: "plughw:CARD=PCH,DEV=0".to_string(),
                name: "HDA Intel PCH, ALC256 Analog".to_string(),
                extended_lower: "hardware device with all software conversions".to_string(),
            },
            LinuxDeviceDescriptor {
                index: 2,
                driver_id: "sysdefault:CARD=PCH".to_string(),
                name: "HDA Intel PCH, ALC256 Analog".to_string(),
                extended_lower: "default audio device".to_string(),
            },
            LinuxDeviceDescriptor {
                index: 3,
                driver_id: "pulse".to_string(),
                name: "PulseAudio Sound Server".to_string(),
                extended_lower: "playback/recording through the pulseaudio sound server"
                    .to_string(),
            },
            LinuxDeviceDescriptor {
                index: 4,
                driver_id: "pipewire".to_string(),
                name: "PipeWire Sound Server".to_string(),
                extended_lower: "playback/recording through the pipewire sound server"
                    .to_string(),
            },
            LinuxDeviceDescriptor {
                index: 5,
                driver_id: "default".to_string(),
                name: "Default Audio Device".to_string(),
                extended_lower: "default alsa output (currently pipewire media server)"
                    .to_string(),
            },
            LinuxDeviceDescriptor {
                index: 6,
                driver_id: "null".to_string(),
                name: "Discard all samples (playback) or generate zero samples (capture)"
                    .to_string(),
                extended_lower: "null".to_string(),
            },
        ];

        let pw_ranked = rank_linux_auto_devices(
            &devs,
            SoundServerState {
                pipewire: true,
                pulse: true,
            },
        );
        // Must ONLY allow PipeWire/Pulse/PipeWire-backed default, NEVER hw/plughw/sysdefault/null!
        assert_eq!(pw_ranked, vec![5, 4, 3]);

        // If `default` does NOT mention PipeWire/Pulse, prefer explicit `pipewire` then `pulse` before generic `default`!
        let mut ambiguous_devs = devs.clone();
        ambiguous_devs[5].extended_lower = "default audio device".to_string();
        let pw_ambiguous = rank_linux_auto_devices(
            &ambiguous_devs,
            SoundServerState {
                pipewire: true,
                pulse: false,
            },
        );
        assert_eq!(pw_ambiguous, vec![4, 3, 5]);

        // Bare ALSA (no PipeWire, no Pulse): allows default/card plugins safely, puts `default` first,
        // skips null/raw hw last
        let bare = rank_linux_auto_devices(&devs, SoundServerState::default());
        assert!(!bare.contains(&6));
        assert_eq!(bare.first().copied(), Some(5));
        assert_eq!(bare.last().copied(), Some(0));
    }

    #[test]
    fn detect_sound_servers_identifies_xdg_and_run_user_sockets() {
        let state = detect_sound_servers_with(
            None,
            None,
            None,
            None,
            Some("/run/user/1000"),
            Some(1000),
            |p| p == Path::new("/run/user/1000/pipewire-0"),
        );
        assert_eq!(
            state,
            SoundServerState {
                pipewire: true,
                pulse: false,
            }
        );

        let uid_fallback = detect_sound_servers_with(None, None, None, None, None, Some(1000), |p| {
            p == Path::new("/run/user/1000/pulse/native")
        });
        assert_eq!(
            uid_fallback,
            SoundServerState {
                pipewire: false,
                pulse: true,
            }
        );
    }

    #[test]
    fn reconnect_backoff_grows_smoothly_and_caps() {
        assert_eq!(reconnect_backoff_ms(0), 600);
        assert_eq!(reconnect_backoff_ms(1), 1200);
        assert_eq!(reconnect_backoff_ms(2), 2400);
        assert_eq!(reconnect_backoff_ms(3), 4000);
        assert_eq!(reconnect_backoff_ms(10), 4000);
    }

    #[test]
    fn select_output_signature_skips_property_store_when_device_id_present() {
        let mut fallback_called = false;
        let sig = select_output_signature("{0.0.0.00000000}.{abc}".to_string(), || {
            fallback_called = true;
            "Speakers".to_string()
        });
        assert!(!fallback_called);
        assert_eq!(sig, Some(("{0.0.0.00000000}.{abc}".to_string(), String::new())));

        let fallback_sig = select_output_signature(String::new(), || "Headphones".to_string());
        assert_eq!(fallback_sig, Some((String::new(), "Headphones".to_string())));

        assert_eq!(select_output_signature(String::new(), String::new), None);
    }

    #[test]
    fn stereo_override_triggers_only_for_multichannel_surround_defaults() {
        assert!(!should_prefer_stereo_override(0));
        assert!(!should_prefer_stereo_override(1));
        assert!(!should_prefer_stereo_override(2));
        assert!(should_prefer_stereo_override(4));
        assert!(should_prefer_stereo_override(6));
        assert!(should_prefer_stereo_override(8));
    }

    #[test]
    fn rank_output_configs_prefers_stereo_over_surround_and_matches_sample_rate() {
        let cands = vec![
            OutputConfigCandidate {
                index: 0,
                channels: 8,
                sample_rate: 48_000,
                is_f32: true,
                is_i16: false,
            },
            OutputConfigCandidate {
                index: 1,
                channels: 6,
                sample_rate: 48_000,
                is_f32: true,
                is_i16: false,
            },
            OutputConfigCandidate {
                index: 2,
                channels: 2,
                sample_rate: 44_100,
                is_f32: false,
                is_i16: true,
            },
            OutputConfigCandidate {
                index: 3,
                channels: 2,
                sample_rate: 48_000,
                is_f32: false,
                is_i16: true,
            },
            OutputConfigCandidate {
                index: 4,
                channels: 2,
                sample_rate: 48_000,
                is_f32: true,
                is_i16: false,
            },
            OutputConfigCandidate {
                index: 5,
                channels: 1,
                sample_rate: 48_000,
                is_f32: true,
                is_i16: false,
            },
            OutputConfigCandidate {
                index: 6,
                channels: 0,
                sample_rate: 48_000,
                is_f32: true,
                is_i16: false,
            },
        ];

        // With 48 kHz target (e.g. Razer 7.1 default 8ch @ 48 kHz):
        // 2ch 48k F32 -> 2ch 48k I16 -> 2ch 44.1k I16 -> 1ch -> 8ch/6ch surround (0ch dropped).
        assert_eq!(
            rank_output_configs_stereo_first(&cands, Some(48_000)),
            vec![4, 3, 2, 5, 0, 1]
        );

        // If device target is 44.1 kHz, stereo 44.1 kHz jumps ahead of stereo 48 kHz.
        assert_eq!(
            rank_output_configs_stereo_first(&cands, Some(44_100)),
            vec![2, 4, 3, 5, 0, 1]
        );

        // Surround-only device still falls back cleanly in stable order.
        let surround_only = &cands[0..2];
        assert_eq!(
            rank_output_configs_stereo_first(surround_only, Some(48_000)),
            vec![0, 1]
        );
    }

    #[test]
    fn linux_no_output_error_guides_pipewire_alsa_installation_when_bridge_missing() {
        // Even if a stale Pulse ALSA hint exists, PipeWire without a PipeWire ALSA bridge
        // still guides users to install `pipewire-alsa`.
        let missing_pw_alsa = format_linux_no_output_error(
            SoundServerState {
                pipewire: true,
                pulse: false,
            },
            false,
            true,
        );
        assert!(missing_pw_alsa.contains("pipewire-alsa"));
        assert!(missing_pw_alsa.contains("pacman"));

        let pw_busy = format_linux_no_output_error(
            SoundServerState {
                pipewire: true,
                pulse: true,
            },
            true,
            true,
        );
        assert!(!pw_busy.contains("pipewire-alsa"));
        assert!(pw_busy.contains("PipeWire"));

        let missing_pulse_alsa = format_linux_no_output_error(
            SoundServerState {
                pipewire: false,
                pulse: true,
            },
            false,
            false,
        );
        assert!(missing_pulse_alsa.contains("pulseaudio-alsa"));

        let bare_alsa = format_linux_no_output_error(SoundServerState::default(), false, false);
        assert!(bare_alsa.contains("No usable audio output device"));
    }
}
