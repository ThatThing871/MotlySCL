// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

pub mod discord;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};

use crate::config::{AppConfig, ArtworkMode};
use crate::models::Track;

use self::discord::{
    DiscordCmd, PresenceSnapshot, PresenceTrack, normalize_client_id, run_discord_worker,
};

const CMD_CHANNEL_CAP: usize = 32;

struct PresenceInner {
    rt: tokio::runtime::Handle,
    window_hidden: Arc<AtomicBool>,
    enabled: bool,
    discord_tx: Option<mpsc::Sender<DiscordCmd>>,
    discord_client_id: String,
    latest_snapshot: PresenceSnapshot,
}

impl Drop for PresenceInner {
    fn drop(&mut self) {
        if let Some(tx) = self.discord_tx.take() {
            let _ = tx.try_send(DiscordCmd::Shutdown(None));
        }
    }
}

fn ensure_worker_spawned(g: &mut PresenceInner) {
    if !g.enabled || g.latest_snapshot.track.is_none() || !g.latest_snapshot.is_playing {
        return;
    }
    let needs_spawn = g.discord_tx.as_ref().is_none_or(|tx| tx.is_closed());
    if needs_spawn {
        let (tx, rx) = mpsc::channel(CMD_CHANNEL_CAP);
        let client_id = g.discord_client_id.clone();
        let init_snap = g.latest_snapshot.clone();
        let hidden = g.window_hidden.clone();
        g.rt.spawn(run_discord_worker(rx, client_id, init_snap, hidden));
        g.discord_tx = Some(tx);
    }
}

#[derive(Clone)]
pub struct PresenceController {
    inner: Arc<Mutex<PresenceInner>>,
}

impl PresenceController {
    pub fn new(
        rt: tokio::runtime::Handle,
        config: &AppConfig,
        window_hidden: Arc<AtomicBool>,
    ) -> Self {
        let inner = PresenceInner {
            rt,
            window_hidden,
            enabled: config.enable_discord_rpc,
            discord_tx: None,
            discord_client_id: normalize_client_id(config.discord_client_id.as_deref()),
            latest_snapshot: PresenceSnapshot {
                artwork_off: config.artwork_mode == ArtworkMode::Off,
                ..PresenceSnapshot::default()
            },
        };
        Self {
            inner: Arc::new(Mutex::new(inner)),
        }
    }

    pub fn sync_config(&self, config: &AppConfig) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let next_client_id = normalize_client_id(config.discord_client_id.as_deref());
        let artwork_off = config.artwork_mode == ArtworkMode::Off;
        g.enabled = config.enable_discord_rpc;
        let artwork_changed = g.latest_snapshot.artwork_off != artwork_off;
        g.latest_snapshot.artwork_off = artwork_off;

        if !g.enabled {
            g.discord_client_id = next_client_id;
            if let Some(tx) = g.discord_tx.take() {
                let _ = tx.try_send(DiscordCmd::Shutdown(None));
            }
            return;
        }

        if g.discord_tx.as_ref().is_some_and(|tx| !tx.is_closed()) {
            let tx = g.discord_tx.clone().expect("checked alive above");
            if next_client_id != g.discord_client_id {
                g.discord_client_id = next_client_id.clone();
                let _ = tx.try_send(DiscordCmd::SetClientId(next_client_id));
            }
            if artwork_changed {
                let _ = tx.try_send(DiscordCmd::Update(g.latest_snapshot.clone()));
            }
        } else {
            g.discord_tx = None;
            g.discord_client_id = next_client_id;
            ensure_worker_spawned(&mut g);
        }
    }

    pub fn update_playback(
        &self,
        track: Option<&Track>,
        is_playing: bool,
        position_secs: f64,
        is_preview: bool,
        artwork_off: bool,
    ) {
        let next = PresenceSnapshot {
            track: track.map(|t| PresenceTrack {
                track_id: t.id,
                title: t.title.clone(),
                artist: t.artist.clone(),
                duration_ms: t.duration_ms,
                artwork_url: t.artwork_url.clone(),
                permalink_url: t.permalink_url.clone(),
            }),
            is_playing,
            position_secs: position_secs.max(0.0),
            is_preview,
            artwork_off,
            captured_at: Some(std::time::Instant::now()),
        };

        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.latest_snapshot = next.clone();

        if !g.enabled {
            return;
        }

        if let Some(tx) = g.discord_tx.as_ref().filter(|tx| !tx.is_closed()).cloned() {
            if let Err(TrySendError::Closed(_)) = tx.try_send(DiscordCmd::Update(next)) {
                g.discord_tx = None;
                ensure_worker_spawned(&mut g);
            }
        } else {
            g.discord_tx = None;
            if g.latest_snapshot.track.is_some() && g.latest_snapshot.is_playing {
                ensure_worker_spawned(&mut g);
            }
        }
    }

    pub fn shutdown(&self) {
        let (rt, tx_opt) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (g.rt.clone(), g.discord_tx.take())
        };
        let Some(tx) = tx_opt else {
            return;
        };

        let (ack_tx, ack_rx) = oneshot::channel();
        let outside_rt = tokio::runtime::Handle::try_current().is_err();
        let sent_ok = match tx.try_send(DiscordCmd::Shutdown(Some(ack_tx))) {
            Ok(()) => true,
            Err(TrySendError::Full(cmd)) if outside_rt => rt
                .block_on(tokio::time::timeout(Duration::from_millis(100), tx.send(cmd)))
                .is_ok_and(|res| res.is_ok()),
            Err(_) => false,
        };

        // Only block briefly when invoked from outside the Tokio runtime (e.g., eframe on_exit).
        if sent_ok && outside_rt {
            let _ = rt.block_on(tokio::time::timeout(Duration::from_millis(450), ack_rx));
        }
    }
}
