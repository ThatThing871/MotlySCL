// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Unified lazy Wi-Fi speaker session manager (Google Cast + DLNA/UPnP).
//!
//! Zero background activity and zero heap sockets/buffers when disconnected:
//! `active` stays `None` until the user explicitly initiates a connection.

use std::fs::{self, File};
use std::io::Read as _;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender as CbSender;
use tokio::sync::{mpsc, watch};

use crate::api::SoundCloudClient;
use crate::audio::cache::{register_live, AudioCache, DiskStreamSink, LiveDownload};
use crate::audio::{PlayTrackRequest, PlaybackSnapshot};
use crate::cast::cast_proto::CastMessage;
use crate::cast::dlna::{build_lan_http_client, discover_dlna, DlnaClient, DlnaTransportState};
use crate::cast::google_cast::{
    build_close_payload, build_connect_payload, build_get_status_payload, build_launch_payload,
    build_load_payload, build_media_control_payload, build_ping_payload, build_pong_payload,
    build_seek_payload, build_set_volume_payload, parse_cast_message, CastPlayerState,
    GoogleCastTransport, NS_CONNECTION, NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER, RECEIVER_ID,
};
use crate::cast::mdns::discover_google_cast;
use crate::cast::relay::{format_lan_media_url, CastRelayServer, RelayEntry};
use crate::cast::{
    is_safe_lan_ipv4, local_ipv4_for_target, sniff_audio_format, CastAudioFormat,
    CastConnectionState, CastDevice, CastProtocol, CastTrackMeta,
};
use crate::models::{AppEvent, StreamQuality};

const DISCOVERY_TIMEOUT: Duration = Duration::from_millis(3500);
const CAST_STARTUP_BYTES: u64 = 16 * 1024;
const FIREWALL_HINT_DELAY: Duration = Duration::from_secs(6);

#[derive(Debug, Clone)]
enum CastSessionCmd {
    Load {
        gen: u64,
        media_url: String,
        format: CastAudioFormat,
        meta: CastTrackMeta,
        start_secs: f64,
    },
    Play,
    Pause,
    Stop,
    Seek(f64),
    SetVolume(f32),
    Disconnect,
}

#[derive(Debug, Clone)]
struct CastPlaybackState {
    track_id: Option<u64>,
    has_track: bool,
    is_playing: bool,
    has_ever_played: bool,
    ended_emitted_for_gen: u64,
    position_secs: f64,
    duration_secs: f64,
    last_sync: Instant,
    volume: f32,
    active_gen: u64,
    loading_gen: u64,
    pending_seek_until: Option<Instant>,
}

impl CastPlaybackState {
    fn new(volume: f32) -> Self {
        Self {
            track_id: None,
            has_track: false,
            is_playing: false,
            has_ever_played: false,
            ended_emitted_for_gen: 0,
            position_secs: 0.0,
            duration_secs: 0.0,
            last_sync: Instant::now(),
            volume: volume.clamp(0.0, 1.0),
            active_gen: 0,
            loading_gen: 0,
            pending_seek_until: None,
        }
    }
}

/// Computes smoothly interpolated playback position between speaker status updates.
pub fn compute_interpolated_position(
    position_secs: f64,
    duration_secs: f64,
    is_playing: bool,
    last_sync: Instant,
    now: Instant,
    pending_seek_until: Option<Instant>,
) -> f64 {
    let frozen = pending_seek_until.is_some_and(|until| now < until);
    if !is_playing || frozen {
        return position_secs.max(0.0);
    }
    let elapsed = now.saturating_duration_since(last_sync).as_secs_f64();
    let raw = (position_secs + elapsed).max(0.0);
    if duration_secs > 1.0 {
        raw.min(duration_secs)
    } else {
        raw
    }
}

struct ActiveCastLoad {
    gen: u64,
    live: Arc<LiveDownload>,
    abort_handle: tokio::task::AbortHandle,
}

struct ActiveCastSession {
    session_id: u64,
    state: CastConnectionState,
    lan_ip: Ipv4Addr,
    relay: Arc<CastRelayServer>,
    cmd_tx: mpsc::UnboundedSender<CastSessionCmd>,
    snap: Arc<Mutex<CastPlaybackState>>,
    load_gen: Arc<AtomicU64>,
    part_seq: Arc<AtomicU64>,
    download_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    active_load: Arc<Mutex<Option<ActiveCastLoad>>>,
    shutdown_tx: watch::Sender<bool>,
}

/// Lazy Wi-Fi speaker manager (`Google Cast` + `DLNA/UPnP`).
pub struct CastManager {
    rt: tokio::runtime::Handle,
    active: Arc<Mutex<Option<ActiveCastSession>>>,
    next_session_id: AtomicU64,
    load_gen: Arc<AtomicU64>,
    event_tx: CbSender<AppEvent>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
    on_ended: Arc<dyn Fn() + Send + Sync>,
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl CastManager {
    /// Creates an idle manager with zero active threads, sockets, or heap buffers.
    pub fn new(
        rt: tokio::runtime::Handle,
        load_gen: Arc<AtomicU64>,
        event_tx: CbSender<AppEvent>,
        repaint_notify: Arc<dyn Fn() + Send + Sync>,
        on_ended: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            rt,
            active: Arc::new(Mutex::new(None)),
            next_session_id: AtomicU64::new(1),
            load_gen,
            event_tx,
            repaint_notify,
            on_ended,
        }
    }

    /// Runs a one-shot bounded 3.5s mDNS + SSDP scan and immediately drops all sockets.
    pub fn discover_devices(
        rt: &tokio::runtime::Handle,
        cancel: Arc<AtomicBool>,
        scan_gen: u64,
        event_tx: CbSender<AppEvent>,
        repaint_notify: Arc<dyn Fn() + Send + Sync>,
    ) {
        rt.spawn(async move {
            let dlna_http = build_lan_http_client().ok();
            let (cast_devs, dlna_devs) = tokio::join!(
                discover_google_cast(cancel.clone(), DISCOVERY_TIMEOUT),
                async {
                    match dlna_http {
                        Some(ref client) => {
                            discover_dlna(client, cancel.clone(), DISCOVERY_TIMEOUT).await
                        }
                        None => Vec::new(),
                    }
                }
            );
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let mut merged = cast_devs;
            for dev in dlna_devs {
                if !merged
                    .iter()
                    .any(|d| d.protocol == dev.protocol && d.ip == dev.ip && d.port == dev.port)
                {
                    merged.push(dev);
                }
            }
            merged.sort_by(|a, b| {
                let pa = match a.protocol {
                    CastProtocol::GoogleCast => 0u8,
                    CastProtocol::Dlna => 1u8,
                };
                let pb = match b.protocol {
                    CastProtocol::GoogleCast => 0u8,
                    CastProtocol::Dlna => 1u8,
                };
                pa.cmp(&pb)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            let _ = event_tx.send(AppEvent::CastDevicesDiscovered {
                scan_gen,
                devices: merged,
            });
            (repaint_notify)();
        });
    }

    /// Returns `true` when connected or actively connecting to a Wi-Fi speaker.
    pub fn is_active(&self) -> bool {
        lock_unpoisoned(&self.active).is_some()
    }

    pub fn connection_state(&self) -> CastConnectionState {
        lock_unpoisoned(&self.active)
            .as_ref()
            .map(|s| s.state.clone())
            .unwrap_or(CastConnectionState::Disconnected)
    }

    /// Connects to a validated RFC1918 LAN speaker and lazily starts the LAN HTTP relay.
    pub fn connect(&self, device: CastDevice, initial_volume: f32) -> Result<(), String> {
        if !is_safe_lan_ipv4(device.ip) || device.port == 0 {
            return Err("Invalid or non-LAN speaker endpoint".to_string());
        }
        let lan_ip = local_ipv4_for_target(device.ip, device.port)?;
        self.disconnect();

        let relay = Arc::new(CastRelayServer::start_scoped(
            &self.rt,
            lan_ip,
            Some(device.ip),
        )?);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let snap = Arc::new(Mutex::new(CastPlaybackState::new(initial_volume)));
        let session_id = self.next_session_id.fetch_add(1, Ordering::AcqRel);
        let firewall_hinted = Arc::new(AtomicBool::new(false));

        let connecting_state = CastConnectionState::Connecting {
            device_name: device.name.clone(),
            protocol: device.protocol,
        };

        {
            let mut guard = lock_unpoisoned(&self.active);
            *guard = Some(ActiveCastSession {
                session_id,
                state: connecting_state,
                lan_ip,
                relay: relay.clone(),
                cmd_tx,
                snap: snap.clone(),
                load_gen: self.load_gen.clone(),
                part_seq: Arc::new(AtomicU64::new(1)),
                download_cancel: Arc::new(Mutex::new(None)),
                active_load: Arc::new(Mutex::new(None)),
                shutdown_tx,
            });
        }

        let active_ref = self.active.clone();
        let event_tx = self.event_tx.clone();
        let repaint = self.repaint_notify.clone();
        let on_ended = self.on_ended.clone();
        let initial_vol = initial_volume.clamp(0.0, 1.0);

        self.rt.spawn(async move {
            match device.protocol {
                CastProtocol::GoogleCast => {
                    run_google_cast_session(
                        session_id,
                        device,
                        initial_vol,
                        relay,
                        snap,
                        active_ref,
                        cmd_rx,
                        shutdown_rx,
                        event_tx,
                        repaint,
                        on_ended,
                        firewall_hinted,
                    )
                    .await;
                }
                CastProtocol::Dlna => {
                    run_dlna_session(
                        session_id,
                        device,
                        initial_vol,
                        relay,
                        snap,
                        active_ref,
                        cmd_rx,
                        shutdown_rx,
                        event_tx,
                        repaint,
                        on_ended,
                        firewall_hinted,
                    )
                    .await;
                }
            }
        });

        Ok(())
    }

    /// Disconnects immediately and drops all sockets, relay servers, and pending downloads.
    pub fn disconnect(&self) {
        let taken = lock_unpoisoned(&self.active).take();
        if let Some(sess) = taken {
            abort_cast_session_load(&self.rt, &sess);
            let _ = sess.cmd_tx.send(CastSessionCmd::Disconnect);
            let _ = sess.shutdown_tx.send(true);
            sess.relay.shutdown();
        }
    }

    /// Returns `(track_id, position_secs, is_playing)` before disconnecting for local handoff.
    pub fn active_playback_for_handoff(&self) -> Option<(u64, f64, bool)> {
        let guard = lock_unpoisoned(&self.active);
        let sess = guard.as_ref()?;
        let st = lock_unpoisoned(&sess.snap);
        if !st.has_track {
            return None;
        }
        let tid = st.track_id?;
        let pos = compute_interpolated_position(
            st.position_secs,
            st.duration_secs,
            st.is_playing,
            st.last_sync,
            Instant::now(),
            st.pending_seek_until,
        );
        Some((tid, pos, st.is_playing))
    }

    /// Resolves/caches a track and pushes its LAN HTTP relay URL to the active speaker.
    pub fn load_track(
        &self,
        client: SoundCloudClient,
        cache: AudioCache,
        req: PlayTrackRequest,
        start_secs: f64,
    ) -> u64 {
        let (
            session_id,
            prefer_mp3,
            lan_ip,
            relay,
            cmd_tx,
            snap,
            load_gen,
            part_seq,
            dl_cancel,
            active_load,
        ) = {
            let guard = lock_unpoisoned(&self.active);
            let Some(sess) = guard.as_ref() else {
                return 0;
            };
            let prefer_mp3 = matches!(
                sess.state,
                CastConnectionState::Connecting {
                    protocol: CastProtocol::Dlna,
                    ..
                } | CastConnectionState::Connected {
                    device: CastDevice {
                        protocol: CastProtocol::Dlna,
                        ..
                    }
                }
            );
            (
                sess.session_id,
                prefer_mp3,
                sess.lan_ip,
                sess.relay.clone(),
                sess.cmd_tx.clone(),
                sess.snap.clone(),
                sess.load_gen.clone(),
                sess.part_seq.clone(),
                sess.download_cancel.clone(),
                sess.active_load.clone(),
            )
        };

        let gen = load_gen.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(prev) = lock_unpoisoned(&dl_cancel).take() {
            prev.store(true, Ordering::Release);
        }
        if let Some(prev) = lock_unpoisoned(&active_load).take() {
            prev.live.abort();
            prev.abort_handle.abort();
            let part = prev.live.part_path.clone();
            self.rt.spawn(remove_part_with_retry(part));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *lock_unpoisoned(&dl_cancel) = Some(cancel.clone());
        relay.clear_entry();

        let dur_secs = (req.duration_hint_ms as f64) / 1000.0;
        {
            let mut st = lock_unpoisoned(&snap);
            st.track_id = Some(req.track_id);
            st.has_track = true;
            st.is_playing = false;
            st.has_ever_played = false;
            st.ended_emitted_for_gen = 0;
            st.position_secs = start_secs.max(0.0);
            st.duration_secs = dur_secs;
            st.last_sync = Instant::now();
            st.active_gen = gen;
            st.loading_gen = gen;
            st.pending_seek_until = Some(Instant::now() + Duration::from_secs(2));
        }

        let active_ref = self.active.clone();
        let event_tx = self.event_tx.clone();
        let repaint = self.repaint_notify.clone();

        self.rt.spawn(async move {
            let _ = event_tx.send(AppEvent::TrackBuffering {
                generation: gen,
                buffering: true,
            });
            (repaint)();

            let still_active = || {
                !cancel.load(Ordering::Acquire)
                    && load_gen.load(Ordering::Acquire) == gen
                    && lock_unpoisoned(&active_ref)
                        .as_ref()
                        .is_some_and(|s| s.session_id == session_id)
            };

            let meta = CastTrackMeta {
                title: req.title.clone(),
                artist: req.artist.clone(),
                artwork_url: req.artwork_url.clone(),
                duration_secs: dur_secs,
            };

            // 1. Fast path: already cached on disk (run sync FS probe off the 1-worker async thread).
            let probe_cache = cache.clone();
            let probe_track_id = req.track_id;
            let cached_probe = tokio::task::spawn_blocking(move || {
                let cached_path = probe_cache.resolve_valid_cached(probe_track_id)?;
                let fmt = sniff_file_format(&cached_path);
                let len = fs::metadata(&cached_path).ok().map(|m| m.len());
                let quality = probe_cache.read_quality(probe_track_id);
                Some((cached_path, fmt, len, quality))
            })
            .await
            .ok()
            .flatten();

            if !still_active() {
                return;
            }

            if let Some((cached_path, fmt, len, quality)) = cached_probe {
                let rel_path = relay.set_entry(RelayEntry {
                    gen,
                    track_id: req.track_id,
                    path: cached_path,
                    live: None,
                    format: fmt,
                    known_len: len,
                });
                let media_url = format_lan_media_url(lan_ip, relay.port(), &rel_path);
                let _ = cmd_tx.send(CastSessionCmd::Load {
                    gen,
                    media_url,
                    format: fmt,
                    meta,
                    start_secs: start_secs.max(0.0),
                });
                let _ = event_tx.send(AppEvent::TrackLoadReady {
                    generation: gen,
                    quality,
                });
                (repaint)();
                return;
            }

            // 2. Streaming download to disk (`32 KiB` DiskStreamSink, zero full-track RAM).
            let seq = part_seq.fetch_add(1, Ordering::AcqRel);
            let part_path = cache.part_path(req.track_id, seq);
            let guard = register_live(req.track_id, part_path.clone());
            let live = guard.live.clone();
            let dl_sink = match DiskStreamSink::create(part_path.clone(), live.clone()) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    drop(guard);
                    remove_part_with_retry(part_path).await;
                    if still_active() {
                        lock_unpoisoned(&snap).loading_gen = 0;
                        let _ = event_tx.send(AppEvent::TrackLoadFailed {
                            generation: gen,
                            error: e,
                        });
                        (repaint)();
                    }
                    return;
                }
            };

            let dl_client = client.clone();
            let dl_live = live.clone();
            let dl_cancel = cancel.clone();
            let dl_part = part_path.clone();
            let dl_cache = cache.clone();
            let dl_track_id = req.track_id;
            let dl_limit = req.cache_limit_mb;
            let dl_prefer_hq = req.prefer_hq;
            let dl_dur = dur_secs;

            let dl_handle = tokio::spawn(async move {
                let res = dl_client
                    .stream_track_for_cast(
                        dl_track_id,
                        dl_prefer_hq,
                        prefer_mp3,
                        dl_dur,
                        dl_sink.as_ref(),
                    )
                    .await;
                if dl_cancel.load(Ordering::Acquire) {
                    drop(dl_sink);
                    drop(guard);
                    dl_live.abort();
                    remove_part_with_retry(dl_part).await;
                    return Err("Cancelled".to_string());
                }
                match res {
                    Ok(outcome) => {
                        let _ = dl_sink.flush_remaining();
                        guard.complete();
                        Ok((outcome, dl_sink))
                    }
                    Err(e) => {
                        drop(dl_sink);
                        drop(guard);
                        remove_part_with_retry(dl_part).await;
                        Err(e)
                    }
                }
            });

            let registered = if still_active() {
                let mut slot = lock_unpoisoned(&active_load);
                // Re-check atomic generation & cancel under `active_load` so an older
                // task can never race past and abort a newer track's active download.
                if !cancel.load(Ordering::Acquire) && load_gen.load(Ordering::Acquire) == gen {
                    if let Some(prev) = slot.replace(ActiveCastLoad {
                        gen,
                        live: live.clone(),
                        abort_handle: dl_handle.abort_handle(),
                    }) {
                        prev.live.abort();
                        prev.abort_handle.abort();
                        tokio::spawn(remove_part_with_retry(prev.live.part_path.clone()));
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !registered {
                cancel.store(true, Ordering::Release);
                live.abort();
                dl_handle.abort();
                remove_part_with_retry(part_path).await;
                return;
            }

            // Wait until initial audio header bytes hit disk (`>= 16 KiB` or download finished).
            let startup_wait = Instant::now();
            loop {
                if !still_active() {
                    cancel.store(true, Ordering::Release);
                    live.abort();
                    dl_handle.abort();
                    remove_part_with_retry(part_path).await;
                    return;
                }
                if live.written() >= CAST_STARTUP_BYTES || !live.is_running() {
                    break;
                }
                if startup_wait.elapsed() >= Duration::from_secs(25) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }

            if !still_active() {
                cancel.store(true, Ordering::Release);
                live.abort();
                dl_handle.abort();
                remove_part_with_retry(part_path).await;
                return;
            }
            if live.written() == 0 {
                if let Ok(Err(err)) = dl_handle.await {
                    if still_active() {
                        lock_unpoisoned(&snap).loading_gen = 0;
                        let _ = event_tx.send(AppEvent::TrackLoadFailed {
                            generation: gen,
                            error: err,
                        });
                        (repaint)();
                    }
                }
                let mut slot = lock_unpoisoned(&active_load);
                if slot.as_ref().is_some_and(|cur| cur.gen == gen) {
                    slot.take();
                }
                return;
            }

            let sniff_path = part_path.clone();
            let fmt = tokio::task::spawn_blocking(move || sniff_file_format(&sniff_path))
                .await
                .unwrap_or_else(|_| sniff_audio_format(&[]));
            if !still_active() {
                cancel.store(true, Ordering::Release);
                live.abort();
                dl_handle.abort();
                remove_part_with_retry(part_path).await;
                let mut slot = lock_unpoisoned(&active_load);
                if slot.as_ref().is_some_and(|cur| cur.gen == gen) {
                    slot.take();
                }
                return;
            }
            let known_len = {
                let t = live.total();
                (t > 0).then_some(t)
            };
            let rel_path = relay.set_entry(RelayEntry {
                gen,
                track_id: req.track_id,
                path: part_path.clone(),
                live: Some(live.clone()),
                format: fmt,
                known_len,
            });
            let media_url = format_lan_media_url(lan_ip, relay.port(), &rel_path);
            let _ = cmd_tx.send(CastSessionCmd::Load {
                gen,
                media_url,
                format: fmt,
                meta,
                start_secs: start_secs.max(0.0),
            });

            // Wait for download completion to report final quality and finalize into cache.
            if let Ok(res) = dl_handle.await {
                match res {
                    Ok((outcome, sink)) => {
                        if let Some(resolved_dur) = outcome.resolved_duration_secs {
                            let mut st = lock_unpoisoned(&snap);
                            if st.active_gen == gen && resolved_dur > 1.0 {
                                st.duration_secs = resolved_dur;
                            }
                        }
                        let quality = if live.is_preview() {
                            StreamQuality::Preview
                        } else {
                            outcome.quality
                        };
                        if still_active() {
                            let _ = event_tx.send(AppEvent::TrackLoadReady {
                                generation: gen,
                                quality,
                            });
                            (repaint)();
                        }
                        if outcome.is_complete_from_zero
                            && !live.is_preview()
                            && !cancel.load(Ordering::Acquire)
                        {
                            let final_path = dl_cache.track_path(dl_track_id);
                            let fin_path_clone = final_path.clone();
                            let fin_cancel = cancel.clone();
                            let finalized = tokio::task::spawn_blocking(move || {
                                if fin_cancel.load(Ordering::Acquire) {
                                    return None;
                                }
                                sink.publish_to_keeping_part(&fin_path_clone).ok()
                            })
                            .await
                            .ok()
                            .flatten();
                            if let Some(final_len) = finalized {
                                // Publish the completed cache path to the relay BEFORE removing
                                // `.part` or running cache eviction so speaker GET/Range requests
                                // never see a missing-file window during finalization.
                                if still_active() {
                                    relay.promote_completed_path(
                                        gen,
                                        final_path,
                                        Some(final_len),
                                    );
                                }
                                remove_part_with_retry(part_path).await;
                                let evict_cache = dl_cache.clone();
                                tokio::task::spawn_blocking(move || {
                                    evict_cache.write_quality(dl_track_id, quality);
                                    evict_cache.enforce_limit(dl_limit, Some(dl_track_id));
                                });
                            } else if should_remove_part_after_failed_publish(
                                still_active(),
                                cancel.load(Ordering::Acquire),
                            ) {
                                remove_part_with_retry(part_path).await;
                            }
                        } else if cancel.load(Ordering::Acquire) {
                            drop(sink);
                            remove_part_with_retry(part_path).await;
                        }
                    }
                    Err(err) => {
                        if still_active() {
                            lock_unpoisoned(&snap).loading_gen = 0;
                            let _ = event_tx.send(AppEvent::TrackLoadFailed {
                                generation: gen,
                                error: err,
                            });
                            (repaint)();
                        }
                    }
                }
            }
            let mut slot = lock_unpoisoned(&active_load);
            if slot.as_ref().is_some_and(|cur| cur.gen == gen) {
                slot.take();
            }
        });

        gen
    }

    pub fn play(&self) {
        let guard = lock_unpoisoned(&self.active);
        if let Some(sess) = guard.as_ref() {
            {
                let mut st = lock_unpoisoned(&sess.snap);
                if st.has_track {
                    st.is_playing = true;
                    st.last_sync = Instant::now();
                }
            }
            let _ = sess.cmd_tx.send(CastSessionCmd::Play);
        }
    }

    pub fn pause(&self) {
        let guard = lock_unpoisoned(&self.active);
        if let Some(sess) = guard.as_ref() {
            {
                let mut st = lock_unpoisoned(&sess.snap);
                if st.is_playing {
                    st.position_secs = compute_interpolated_position(
                        st.position_secs,
                        st.duration_secs,
                        true,
                        st.last_sync,
                        Instant::now(),
                        st.pending_seek_until,
                    );
                    st.is_playing = false;
                    st.last_sync = Instant::now();
                }
            }
            let _ = sess.cmd_tx.send(CastSessionCmd::Pause);
        }
    }

    pub fn toggle_pause(&self) -> bool {
        let guard = lock_unpoisoned(&self.active);
        let Some(sess) = guard.as_ref() else {
            return false;
        };
        let now_playing = {
            let mut st = lock_unpoisoned(&sess.snap);
            if !st.has_track {
                return false;
            }
            let now = Instant::now();
            if st.is_playing {
                st.position_secs = compute_interpolated_position(
                    st.position_secs,
                    st.duration_secs,
                    true,
                    st.last_sync,
                    now,
                    st.pending_seek_until,
                );
                st.is_playing = false;
                st.last_sync = now;
                false
            } else {
                st.is_playing = true;
                st.last_sync = now;
                true
            }
        };
        let _ = sess.cmd_tx.send(if now_playing {
            CastSessionCmd::Play
        } else {
            CastSessionCmd::Pause
        });
        now_playing
    }

    pub fn seek(&self, secs: f64) {
        let guard = lock_unpoisoned(&self.active);
        if let Some(sess) = guard.as_ref() {
            let target = secs.max(0.0);
            {
                let mut st = lock_unpoisoned(&sess.snap);
                st.position_secs = target;
                st.last_sync = Instant::now();
                st.pending_seek_until = Some(Instant::now() + Duration::from_millis(1200));
            }
            let _ = sess.cmd_tx.send(CastSessionCmd::Seek(target));
        }
    }

    pub fn set_volume(&self, vol: f32) {
        let clamped = vol.clamp(0.0, 1.0);
        let guard = lock_unpoisoned(&self.active);
        if let Some(sess) = guard.as_ref() {
            lock_unpoisoned(&sess.snap).volume = clamped;
            let _ = sess.cmd_tx.send(CastSessionCmd::SetVolume(clamped));
        }
    }

    pub fn stop(&self) {
        let guard = lock_unpoisoned(&self.active);
        if let Some(sess) = guard.as_ref() {
            abort_cast_session_load(&self.rt, sess);
            sess.load_gen.fetch_add(1, Ordering::AcqRel);
            sess.relay.clear_entry();
            {
                let mut st = lock_unpoisoned(&sess.snap);
                st.has_track = false;
                st.track_id = None;
                st.is_playing = false;
                st.has_ever_played = false;
                st.loading_gen = 0;
                st.position_secs = 0.0;
            }
            let _ = sess.cmd_tx.send(CastSessionCmd::Stop);
        }
    }

    pub fn snapshot(&self) -> Option<PlaybackSnapshot> {
        let guard = lock_unpoisoned(&self.active);
        let sess = guard.as_ref()?;
        let st = lock_unpoisoned(&sess.snap);
        if !st.has_track {
            return Some(PlaybackSnapshot::default());
        }
        let pos = compute_interpolated_position(
            st.position_secs,
            st.duration_secs,
            st.is_playing,
            st.last_sync,
            Instant::now(),
            st.pending_seek_until,
        );
        Some(PlaybackSnapshot {
            has_track: true,
            is_playing: st.is_playing,
            position_secs: pos,
            duration_secs: st.duration_secs,
            sleep_timer: None,
            ab_loop: None,
            automix_badge: None,
        })
    }
}

fn sniff_file_format(path: &Path) -> CastAudioFormat {
    let mut buf = [0u8; 16];
    if let Ok(mut f) = File::open(path) {
        if let Ok(n) = f.read(&mut buf) {
            return sniff_audio_format(&buf[..n]);
        }
    }
    sniff_audio_format(&[])
}

fn abort_cast_session_load(rt: &tokio::runtime::Handle, sess: &ActiveCastSession) {
    if let Some(cancel) = lock_unpoisoned(&sess.download_cancel).take() {
        cancel.store(true, Ordering::Release);
    }
    if let Some(prev) = lock_unpoisoned(&sess.active_load).take() {
        prev.live.abort();
        prev.abort_handle.abort();
        let part = prev.live.part_path.clone();
        rt.spawn(remove_part_with_retry(part));
    }
}

fn mark_session_connected(
    active_ref: &Arc<Mutex<Option<ActiveCastSession>>>,
    session_id: u64,
    device: &CastDevice,
    event_tx: &CbSender<AppEvent>,
    repaint: &Arc<dyn Fn() + Send + Sync>,
) {
    let connected = {
        let mut guard = lock_unpoisoned(active_ref);
        if let Some(sess) = guard.as_mut() {
            if sess.session_id == session_id {
                sess.state = CastConnectionState::Connected {
                    device: device.clone(),
                };
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if connected {
        let _ = event_tx.send(AppEvent::CastConnected(device.clone()));
        (repaint)();
    }
}

fn clear_session_if_current(
    active_ref: &Arc<Mutex<Option<ActiveCastSession>>>,
    session_id: u64,
) -> bool {
    let taken = {
        let mut guard = lock_unpoisoned(active_ref);
        if guard
            .as_ref()
            .is_some_and(|s| s.session_id == session_id)
        {
            guard.take()
        } else {
            None
        }
    };
    if let Some(sess) = taken {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            abort_cast_session_load(&rt, &sess);
        } else {
            if let Some(cancel) = lock_unpoisoned(&sess.download_cancel).take() {
                cancel.store(true, Ordering::Release);
            }
            if let Some(prev) = lock_unpoisoned(&sess.active_load).take() {
                prev.live.abort();
                prev.abort_handle.abort();
            }
        }
        sess.relay.shutdown();
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_google_cast_session(
    session_id: u64,
    device: CastDevice,
    initial_vol: f32,
    relay: Arc<CastRelayServer>,
    snap: Arc<Mutex<CastPlaybackState>>,
    active_ref: Arc<Mutex<Option<ActiveCastSession>>>,
    mut cmd_rx: mpsc::UnboundedReceiver<CastSessionCmd>,
    mut shutdown_rx: watch::Receiver<bool>,
    event_tx: CbSender<AppEvent>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    on_ended: Arc<dyn Fn() + Send + Sync>,
    firewall_hinted: Arc<AtomicBool>,
) {
    let transport = match GoogleCastTransport::connect(device.ip, device.port).await {
        Ok(t) => t,
        Err(err) => {
            if clear_session_if_current(&active_ref, session_id) {
                let _ = event_tx.send(AppEvent::CastConnectFailed {
                    device_name: device.name.clone(),
                    error: err,
                });
                (repaint)();
            }
            return;
        }
    };

    let mut reader = transport.reader;
    let mut writer = transport.writer;
    let mut req_id = 1u64;
    let mut next_req = || {
        let cur = req_id;
        req_id += 1;
        cur
    };

    if GoogleCastTransport::send_json(&mut writer, RECEIVER_ID, NS_CONNECTION, build_connect_payload())
        .await
        .is_err()
        || GoogleCastTransport::send_json(
            &mut writer,
            RECEIVER_ID,
            NS_RECEIVER,
            build_launch_payload(next_req()),
        )
        .await
        .is_err()
    {
        if clear_session_if_current(&active_ref, session_id) {
            let _ = event_tx.send(AppEvent::CastConnectFailed {
                device_name: device.name.clone(),
                error: "Failed to initialize Google Cast receiver".to_string(),
            });
            (repaint)();
        }
        return;
    }

    let _ = GoogleCastTransport::send_json(
        &mut writer,
        RECEIVER_ID,
        NS_RECEIVER,
        build_set_volume_payload(next_req(), initial_vol),
    )
    .await;

    mark_session_connected(&active_ref, session_id, &device, &event_tx, &repaint);

    let mut transport_id: Option<String> = None;
    let mut media_session_id: Option<i64> = None;
    let mut pending_load: Option<CastSessionCmd> = None;
    let mut firewall_deadline: Option<Instant> = None;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut disconnect_reason: Option<String> = None;

    let mut read_buf: Vec<u8> = Vec::with_capacity(512);
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        if let Some(dl) = firewall_deadline {
            if Instant::now() >= dl {
                firewall_deadline = None;
                if !relay.first_fetch_seen() && !firewall_hinted.swap(true, Ordering::AcqRel) {
                    let _ = event_tx.send(AppEvent::CastFirewallHint);
                    (repaint)();
                }
            }
        }

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = heartbeat.tick() => {
                if GoogleCastTransport::send_json(&mut writer, RECEIVER_ID, NS_HEARTBEAT, build_ping_payload()).await.is_err() {
                    disconnect_reason = Some("Speaker connection lost".to_string());
                    break;
                }
                if let Some(ref tid) = transport_id {
                    let playing = lock_unpoisoned(&snap).is_playing;
                    if playing {
                        let _ = GoogleCastTransport::send_json(
                            &mut writer,
                            tid,
                            NS_MEDIA,
                            build_get_status_payload(next_req()),
                        )
                        .await;
                    }
                }
            }
            cmd_opt = cmd_rx.recv() => {
                let Some(cmd) = cmd_opt else { break };
                match cmd {
                    CastSessionCmd::Disconnect => {
                        if let Some(ref tid) = transport_id {
                            if let Some(msid) = media_session_id {
                                let _ = GoogleCastTransport::send_json(
                                    &mut writer,
                                    tid,
                                    NS_MEDIA,
                                    build_media_control_payload(next_req(), "STOP", msid),
                                ).await;
                            }
                            let _ = GoogleCastTransport::send_json(&mut writer, tid, NS_CONNECTION, build_close_payload()).await;
                        }
                        let _ = GoogleCastTransport::send_json(&mut writer, RECEIVER_ID, NS_CONNECTION, build_close_payload()).await;
                        break;
                    }
                    CastSessionCmd::Load { gen, ref media_url, format, ref meta, start_secs } => {
                        if let Some(ref tid) = transport_id {
                            let payload = build_load_payload(
                                next_req(),
                                media_url,
                                format.content_type,
                                meta,
                                start_secs,
                                true,
                            );
                            if GoogleCastTransport::send_json(&mut writer, tid, NS_MEDIA, payload).await.is_err() {
                                disconnect_reason = Some("Speaker disconnected while loading".to_string());
                                break;
                            }
                            lock_unpoisoned(&snap).loading_gen = 0;
                            let _ = event_tx.send(AppEvent::TrackBuffering { generation: gen, buffering: false });
                            (repaint)();
                            firewall_deadline = Some(Instant::now() + FIREWALL_HINT_DELAY);
                        } else {
                            pending_load = Some(cmd);
                        }
                    }
                    CastSessionCmd::Play => {
                        if let (Some(ref tid), Some(msid)) = (&transport_id, media_session_id) {
                            let _ = GoogleCastTransport::send_json(
                                &mut writer,
                                tid,
                                NS_MEDIA,
                                build_media_control_payload(next_req(), "PLAY", msid),
                            ).await;
                        }
                    }
                    CastSessionCmd::Pause => {
                        if let (Some(ref tid), Some(msid)) = (&transport_id, media_session_id) {
                            let _ = GoogleCastTransport::send_json(
                                &mut writer,
                                tid,
                                NS_MEDIA,
                                build_media_control_payload(next_req(), "PAUSE", msid),
                            ).await;
                        }
                    }
                    CastSessionCmd::Stop => {
                        if let (Some(ref tid), Some(msid)) = (&transport_id, media_session_id) {
                            let _ = GoogleCastTransport::send_json(
                                &mut writer,
                                tid,
                                NS_MEDIA,
                                build_media_control_payload(next_req(), "STOP", msid),
                            ).await;
                        }
                        media_session_id = None;
                        pending_load = None;
                    }
                    CastSessionCmd::Seek(secs) => {
                        if let (Some(ref tid), Some(msid)) = (&transport_id, media_session_id) {
                            let _ = GoogleCastTransport::send_json(
                                &mut writer,
                                tid,
                                NS_MEDIA,
                                build_seek_payload(next_req(), msid, secs),
                            ).await;
                        }
                    }
                    CastSessionCmd::SetVolume(vol) => {
                        let _ = GoogleCastTransport::send_json(
                            &mut writer,
                            RECEIVER_ID,
                            NS_RECEIVER,
                            build_set_volume_payload(next_req(), vol),
                        ).await;
                    }
                }
            }
            frame_res = GoogleCastTransport::read_next_buffered(&mut reader, &mut read_buf) => {
                let msg: CastMessage = match frame_res {
                    Ok(m) => m,
                    Err(_) => {
                        disconnect_reason = Some("Speaker disconnected".to_string());
                        break;
                    }
                };
                let upd = parse_cast_message(&msg);
                if upd.is_ping {
                    let _ = GoogleCastTransport::send_json(&mut writer, RECEIVER_ID, NS_HEARTBEAT, build_pong_payload()).await;
                    continue;
                }
                if let Some(tid) = upd.transport_id {
                    if transport_id.as_deref() != Some(tid.as_str()) {
                        let _ = GoogleCastTransport::send_json(&mut writer, &tid, NS_CONNECTION, build_connect_payload()).await;
                        transport_id = Some(tid.clone());
                        if let Some(CastSessionCmd::Load { gen, media_url, format, meta, start_secs }) = pending_load.take() {
                            let payload = build_load_payload(
                                next_req(),
                                &media_url,
                                format.content_type,
                                &meta,
                                start_secs,
                                true,
                            );
                            match GoogleCastTransport::send_json(&mut writer, &tid, NS_MEDIA, payload).await {
                                Ok(()) => {
                                    lock_unpoisoned(&snap).loading_gen = 0;
                                    let _ = event_tx.send(AppEvent::TrackBuffering { generation: gen, buffering: false });
                                    (repaint)();
                                    firewall_deadline = Some(Instant::now() + FIREWALL_HINT_DELAY);
                                }
                                Err(err) => {
                                    lock_unpoisoned(&snap).loading_gen = 0;
                                    let _ = event_tx.send(AppEvent::TrackBuffering { generation: gen, buffering: false });
                                    let _ = event_tx.send(AppEvent::TrackLoadFailed { generation: gen, error: err });
                                    (repaint)();
                                }
                            }
                        }
                    }
                }
                if upd.load_failed
                    && !relay.first_fetch_seen()
                    && !firewall_hinted.swap(true, Ordering::AcqRel)
                {
                    let _ = event_tx.send(AppEvent::CastFirewallHint);
                    (repaint)();
                }
                if upd.has_media_status {
                    if let Some(msid) = upd.media_session_id {
                        media_session_id = Some(msid);
                    }
                    let mut emit_ended = false;
                    {
                        let mut st = lock_unpoisoned(&snap);
                        let now = Instant::now();
                        let seek_frozen = st.pending_seek_until.is_some_and(|u| now < u);
                        if let Some(ct) = upd.current_time {
                            if !seek_frozen {
                                st.position_secs = ct.max(0.0);
                                st.last_sync = now;
                            }
                        }
                        if let Some(dur) = upd.duration.filter(|&d| d > 1.0) {
                            st.duration_secs = dur;
                        }
                        match upd.player_state {
                            Some(CastPlayerState::Playing) => {
                                st.is_playing = true;
                                st.has_ever_played = true;
                                st.last_sync = now;
                            }
                            Some(CastPlayerState::Paused) => {
                                st.is_playing = false;
                                st.last_sync = now;
                            }
                            Some(CastPlayerState::Buffering) => {}
                            Some(CastPlayerState::Idle) => {
                                st.is_playing = false;
                                st.last_sync = now;
                                if upd.idle_reason.as_deref() == Some("FINISHED")
                                    && st.has_track
                                    && st.has_ever_played
                                    && st.ended_emitted_for_gen != st.active_gen
                                {
                                    st.ended_emitted_for_gen = st.active_gen;
                                    emit_ended = true;
                                }
                            }
                            None => {}
                        }
                    }
                    if emit_ended {
                        (on_ended)();
                    }
                }
            }
        }
    }

    relay.shutdown();
    if clear_session_if_current(&active_ref, session_id) {
        let _ = event_tx.send(AppEvent::CastDisconnected {
            reason: disconnect_reason,
        });
        (repaint)();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_dlna_session(
    session_id: u64,
    device: CastDevice,
    initial_vol: f32,
    relay: Arc<CastRelayServer>,
    snap: Arc<Mutex<CastPlaybackState>>,
    active_ref: Arc<Mutex<Option<ActiveCastSession>>>,
    mut cmd_rx: mpsc::UnboundedReceiver<CastSessionCmd>,
    mut shutdown_rx: watch::Receiver<bool>,
    event_tx: CbSender<AppEvent>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    on_ended: Arc<dyn Fn() + Send + Sync>,
    firewall_hinted: Arc<AtomicBool>,
) {
    let http = match build_lan_http_client() {
        Ok(c) => c,
        Err(err) => {
            if clear_session_if_current(&active_ref, session_id) {
                let _ = event_tx.send(AppEvent::CastConnectFailed {
                    device_name: device.name.clone(),
                    error: err,
                });
                (repaint)();
            }
            return;
        }
    };
    let dlna = match DlnaClient::new(&device, http) {
        Ok(d) => d,
        Err(err) => {
            if clear_session_if_current(&active_ref, session_id) {
                let _ = event_tx.send(AppEvent::CastConnectFailed {
                    device_name: device.name.clone(),
                    error: err,
                });
                (repaint)();
            }
            return;
        }
    };

    if let Err(err) = dlna.get_transport_info().await {
        if clear_session_if_current(&active_ref, session_id) {
            let _ = event_tx.send(AppEvent::CastConnectFailed {
                device_name: device.name.clone(),
                error: err,
            });
            (repaint)();
        }
        return;
    }
    let _ = dlna.set_volume(initial_vol).await;
    mark_session_connected(&active_ref, session_id, &device, &event_tx, &repaint);

    let mut firewall_deadline: Option<Instant> = None;
    let mut poll_interval = tokio::time::interval(Duration::from_millis(1200));
    poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut paused_poll_skip: u8 = 0;
    let mut disconnect_reason: Option<String> = None;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        if let Some(dl) = firewall_deadline {
            if Instant::now() >= dl {
                firewall_deadline = None;
                if !relay.first_fetch_seen() && !firewall_hinted.swap(true, Ordering::AcqRel) {
                    let _ = event_tx.send(AppEvent::CastFirewallHint);
                    (repaint)();
                }
            }
        }

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            cmd_opt = cmd_rx.recv() => {
                let Some(cmd) = cmd_opt else { break };
                match cmd {
                    CastSessionCmd::Disconnect => {
                        let _ = dlna.stop().await;
                        break;
                    }
                    CastSessionCmd::Load { gen, media_url, format, meta, start_secs } => {
                        if let Err(err) = dlna.set_av_transport_uri(&media_url, &meta, format).await {
                            lock_unpoisoned(&snap).loading_gen = 0;
                            let _ = event_tx.send(AppEvent::TrackBuffering { generation: gen, buffering: false });
                            let _ = event_tx.send(AppEvent::TrackLoadFailed { generation: gen, error: err });
                            (repaint)();
                            continue;
                        }
                        if let Err(err) = dlna.play().await {
                            lock_unpoisoned(&snap).loading_gen = 0;
                            let _ = event_tx.send(AppEvent::TrackBuffering { generation: gen, buffering: false });
                            let _ = event_tx.send(AppEvent::TrackLoadFailed { generation: gen, error: err });
                            (repaint)();
                            continue;
                        }
                        if start_secs > 1.0 {
                            tokio::time::sleep(Duration::from_millis(350)).await;
                            let _ = dlna.seek(start_secs).await;
                        }
                        {
                            let mut st = lock_unpoisoned(&snap);
                            st.loading_gen = 0;
                            st.is_playing = true;
                            st.has_ever_played = true;
                            st.last_sync = Instant::now();
                        }
                        let _ = event_tx.send(AppEvent::TrackBuffering { generation: gen, buffering: false });
                        (repaint)();
                        paused_poll_skip = 0;
                        firewall_deadline = Some(Instant::now() + FIREWALL_HINT_DELAY);
                    }
                    CastSessionCmd::Play => {
                        paused_poll_skip = 0;
                        let _ = dlna.play().await;
                    }
                    CastSessionCmd::Pause => {
                        paused_poll_skip = 0;
                        let _ = dlna.pause().await;
                    }
                    CastSessionCmd::Stop => {
                        paused_poll_skip = 0;
                        let _ = dlna.stop().await;
                    }
                    CastSessionCmd::Seek(secs) => {
                        paused_poll_skip = 0;
                        let _ = dlna.seek(secs).await;
                    }
                    CastSessionCmd::SetVolume(vol) => {
                        let _ = dlna.set_volume(vol).await;
                    }
                }
            }
            _ = poll_interval.tick() => {
                let (should_poll, is_playing) = {
                    let st = lock_unpoisoned(&snap);
                    (st.has_track && st.loading_gen == 0, st.is_playing)
                };
                if !should_poll {
                    paused_poll_skip = 0;
                    continue;
                }
                if is_playing {
                    paused_poll_skip = 0;
                } else {
                    // While paused or stopped, back off DLNA SOAP polling to every 4th tick (~4.8s)
                    // instead of polling every 1.2s on an idle speaker.
                    paused_poll_skip = paused_poll_skip.wrapping_add(1);
                    if paused_poll_skip < 4 {
                        continue;
                    }
                    paused_poll_skip = 0;
                }
                let Ok(t_state) = dlna.get_transport_info().await else {
                    disconnect_reason = Some("DLNA speaker unreachable".to_string());
                    break;
                };
                let pos_info = if t_state == DlnaTransportState::Playing {
                    dlna.get_position_info().await.ok().flatten()
                } else {
                    None
                };

                let mut emit_ended = false;
                {
                    let mut st = lock_unpoisoned(&snap);
                    let now = Instant::now();
                    let seek_frozen = st.pending_seek_until.is_some_and(|u| now < u);
                    if let Some(info) = pos_info {
                        if !seek_frozen {
                            st.position_secs = info.rel_time_secs;
                            st.last_sync = now;
                        }
                        if let Some(dur) = info.duration_secs.filter(|&d| d > 1.0) {
                            st.duration_secs = dur;
                        }
                    }
                    match t_state {
                        DlnaTransportState::Playing => {
                            st.is_playing = true;
                            st.has_ever_played = true;
                        }
                        DlnaTransportState::Paused => {
                            st.is_playing = false;
                            st.last_sync = now;
                        }
                        DlnaTransportState::Stopped | DlnaTransportState::NoMedia => {
                            st.is_playing = false;
                            st.last_sync = now;
                            if st.has_track
                                && st.has_ever_played
                                && !seek_frozen
                                && relay.first_fetch_seen()
                                && st.ended_emitted_for_gen != st.active_gen
                            {
                                st.ended_emitted_for_gen = st.active_gen;
                                emit_ended = true;
                            }
                        }
                        DlnaTransportState::Transitioning | DlnaTransportState::Unknown => {}
                    }
                }
                if emit_ended {
                    (on_ended)();
                }
            }
        }
    }

    relay.shutdown();
    if clear_session_if_current(&active_ref, session_id) {
        let _ = event_tx.send(AppEvent::CastDisconnected {
            reason: disconnect_reason,
        });
        (repaint)();
    }
}

fn should_remove_part_after_failed_publish(still_active: bool, cancelled: bool) -> bool {
    cancelled || !still_active
}

async fn remove_part_with_retry(path: std::path::PathBuf) {
    for _ in 0..6 {
        match tokio::fs::remove_file(&path).await {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => tokio::time::sleep(Duration::from_millis(80)).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_manager_idle_starts_disconnected_with_no_snapshot() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mgr = CastManager::new(
            rt.handle().clone(),
            Arc::new(AtomicU64::new(0)),
            tx,
            Arc::new(|| {}),
            Arc::new(|| {}),
        );
        assert!(!mgr.is_active());
        assert_eq!(mgr.connection_state(), CastConnectionState::Disconnected);
        assert!(mgr.snapshot().is_none());
        assert!(mgr.active_playback_for_handoff().is_none());
    }

    #[test]
    fn interpolated_position_advances_only_when_playing_and_not_frozen() {
        let base = Instant::now();
        let later = base + Duration::from_secs(4);
        assert!(
            (compute_interpolated_position(10.0, 200.0, true, base, later, None) - 14.0).abs()
                < 0.001
        );
        assert!(
            (compute_interpolated_position(198.0, 200.0, true, base, later, None) - 200.0).abs()
                < 0.001
        );
        assert!(
            (compute_interpolated_position(10.0, 200.0, false, base, later, None) - 10.0).abs()
                < 0.001
        );
        let frozen_until = base + Duration::from_secs(6);
        assert!(
            (compute_interpolated_position(50.0, 200.0, true, base, later, Some(frozen_until))
                - 50.0)
                .abs()
                < 0.001
        );
    }

    #[test]
    fn failed_publish_keeps_part_readable_while_cast_track_is_still_active() {
        assert!(!should_remove_part_after_failed_publish(true, false));
        assert!(should_remove_part_after_failed_publish(false, false));
        assert!(should_remove_part_after_failed_publish(true, true));
        assert!(should_remove_part_after_failed_publish(false, true));
    }
}
