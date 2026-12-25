// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

pub const DEFAULT_DISCORD_APP_ID: &str = "1579086432742678710";
pub const DISCORD_LOGO_ASSET: &str = "motlyscl_logo";
pub const MOTLY_HOME_URL: &str = "https://motlysuana.org";

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_IO_TIMEOUT: Duration = Duration::from_millis(350);
const PAUSE_IDLE_CLEAR_AFTER: Duration = Duration::from_secs(60);
const RECONNECT_BACKOFF_SECS: [u64; 3] = [5, 15, 30];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresenceTrack {
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub artwork_url: Option<String>,
    pub permalink_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresenceSnapshot {
    pub track: Option<PresenceTrack>,
    pub is_playing: bool,
    pub position_secs: f64,
    pub is_preview: bool,
    pub artwork_off: bool,
    pub captured_at: Option<std::time::Instant>,
}

impl PresenceSnapshot {
    pub fn projected_position_secs(&self, now: std::time::Instant) -> f64 {
        let base = self.position_secs.max(0.0);
        let projected = match (self.is_playing, self.captured_at) {
            (true, Some(at)) => base + now.saturating_duration_since(at).as_secs_f64(),
            _ => base,
        };
        if let Some(track) = self.track.as_ref() {
            let dur = track.duration_ms as f64 / 1000.0;
            if dur > 0.0 {
                return projected.clamp(0.0, dur);
            }
        }
        projected
    }

    pub fn materialized_at(&self, now: std::time::Instant) -> Self {
        let mut out = self.clone();
        out.position_secs = self.projected_position_secs(now);
        out.captured_at = Some(now);
        out
    }
}

#[derive(Debug)]
pub enum DiscordCmd {
    Update(PresenceSnapshot),
    SetClientId(String),
    Shutdown(Option<oneshot::Sender<()>>),
}

/// Returns `true` when `raw` (after trimming) is a valid 17–22 ASCII digit Discord Application ID.
pub fn is_valid_client_id(raw: &str) -> bool {
    let s = raw.trim();
    (17..=22).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn normalize_client_id(raw: Option<&str>) -> String {
    match raw.map(str::trim).filter(|s| is_valid_client_id(s)) {
        Some(valid) => valid.to_string(),
        None => DEFAULT_DISCORD_APP_ID.to_string(),
    }
}

pub fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Sanitize a Discord Rich Presence text field to 2..=max_bytes valid UTF-8.
fn sanitize_text(raw: &str, max_bytes: usize) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut out = if trimmed.len() <= max_bytes {
        trimmed.to_string()
    } else {
        let budget = max_bytes.saturating_sub(3).max(1);
        let mut end = 0;
        for (idx, ch) in trimmed.char_indices() {
            let next = idx + ch.len_utf8();
            if next > budget {
                break;
            }
            end = next;
        }
        if end == 0 {
            String::new()
        } else {
            format!("{}...", trimmed[..end].trim_end())
        }
    };

    if out.chars().count() == 1 && out.len() + 3 <= max_bytes {
        // Discord validates most Rich Presence strings to be at least 2 characters.
        out.push('\u{200B}');
    }

    if out.chars().count() < 2 {
        None
    } else {
        Some(out)
    }
}

fn sanitize_http_url(raw: Option<&str>, max_bytes: usize) -> Option<String> {
    let url = raw?.trim();
    if url.len() > max_bytes || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(url.to_string())
}

/// Build the `SET_ACTIVITY` JSON arguments object. Returns `activity: None` when idle.
pub fn build_set_activity_payload(
    snapshot: &PresenceSnapshot,
    now_unix_secs: i64,
    pid: u32,
    req_seq: u64,
) -> Value {
    let Some(track) = snapshot.track.as_ref() else {
        return json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": pid,
                "activity": Value::Null
            },
            "nonce": format!("motly-{req_seq}")
        });
    };

    let details = sanitize_text(&track.title, 128).unwrap_or_else(|| "MotlySCL".to_string());
    let raw_artist = if track.artist.trim().is_empty() {
        "SoundCloud"
    } else {
        track.artist.trim()
    };
    let state_raw = if snapshot.is_playing {
        raw_artist.to_string()
    } else {
        format!("Paused · {raw_artist}")
    };
    let state = sanitize_text(&state_raw, 128).unwrap_or_else(|| "SoundCloud".to_string());

    let mut activity = serde_json::Map::new();
    // 2 = Listening ("Listening to MotlySCL"), status_display_type = 0 (Name).
    activity.insert("type".to_string(), json!(2));
    activity.insert("status_display_type".to_string(), json!(0));
    activity.insert("details".to_string(), json!(details));
    activity.insert("state".to_string(), json!(state));
    activity.insert("instance".to_string(), json!(false));

    let duration_secs = (track.duration_ms / 1000) as i64;
    if snapshot.is_playing && !snapshot.is_preview && duration_secs > 0 && now_unix_secs > 0 {
        let clamped_pos = snapshot
            .position_secs
            .clamp(0.0, duration_secs as f64)
            .floor() as i64;
        let start_unix = now_unix_secs.saturating_sub(clamped_pos);
        let end_unix = start_unix.saturating_add(duration_secs);
        activity.insert(
            "timestamps".to_string(),
            json!({
                "start": start_unix,
                "end": end_unix
            }),
        );
    }

    let track_art = if snapshot.artwork_off {
        None
    } else {
        sanitize_http_url(track.artwork_url.as_deref(), 256)
    };
    let large_text = sanitize_text(&track.title, 128).unwrap_or_else(|| "MotlySCL".to_string());
    let mut assets = serde_json::Map::new();
    match track_art {
        Some(url) => {
            assets.insert("large_image".to_string(), json!(url));
            assets.insert("large_text".to_string(), json!(large_text));
            assets.insert("small_image".to_string(), json!(DISCORD_LOGO_ASSET));
            assets.insert("small_text".to_string(), json!("MotlySCL"));
        }
        None => {
            assets.insert("large_image".to_string(), json!(DISCORD_LOGO_ASSET));
            assets.insert("large_text".to_string(), json!("MotlySCL"));
        }
    }
    activity.insert("assets".to_string(), Value::Object(assets));

    let mut buttons = Vec::with_capacity(2);
    if let Some(track_url) = sanitize_http_url(track.permalink_url.as_deref(), 512) {
        buttons.push(json!({
            "label": "Listen on SoundCloud",
            "url": track_url
        }));
    }
    buttons.push(json!({
        "label": "Get MotlySCL",
        "url": MOTLY_HOME_URL
    }));
    activity.insert("buttons".to_string(), Value::Array(buttons));

    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": Value::Object(activity)
        },
        "nonce": format!("motly-{req_seq}")
    })
}

/// Logical equality check comparing the projected playback position at `now` so
/// seeking backward/forward refreshes Discord without false-positive periodic ticks.
fn snapshot_equivalent(
    prev: &PresenceSnapshot,
    prev_at: std::time::Instant,
    next: &PresenceSnapshot,
    now: std::time::Instant,
) -> bool {
    if prev.track != next.track
        || prev.is_playing != next.is_playing
        || prev.is_preview != next.is_preview
        || prev.artwork_off != next.artwork_off
    {
        return false;
    }
    let prev_projected = if prev.is_playing {
        prev.position_secs + now.saturating_duration_since(prev_at).as_secs_f64()
    } else {
        prev.position_secs
    };
    let next_pos = next.projected_position_secs(now);
    (prev_projected - next_pos).abs() < 2.0
}

fn encode_frame(opcode: u32, payload: &[u8]) -> std::io::Result<Vec<u8>> {
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "discord ipc frame exceeds max size",
        ));
    }
    let len = payload.len() as u32;
    let mut buf = Vec::with_capacity(8 + payload.len());
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(payload);
    Ok(buf)
}

async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u32,
    value: &Value,
    timeout: Duration,
) -> std::io::Result<()> {
    let payload = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let packet = encode_frame(opcode, &payload)?;
    tokio::time::timeout(timeout, async {
        writer.write_all(&packet).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "discord ipc write timeout"))?
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 8];
    reader.read_exact(&mut header).await?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_IPC_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "discord ipc incoming frame too large",
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload).await?;
    }
    Ok((opcode, payload))
}

/// Cancel-safe buffered Discord IPC frame reader safe to poll inside `tokio::select!`.
async fn read_frame_buffered<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<(u32, Vec<u8>)> {
    loop {
        if buf.len() >= 8 {
            let opcode = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
            if len > MAX_IPC_FRAME_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "discord ipc incoming frame too large",
                ));
            }
            if buf.len() >= 8 + len {
                let payload = buf[8..8 + len].to_vec();
                buf.drain(..8 + len);
                return Ok((opcode, payload));
            }
        }
        let n = reader.read_buf(buf).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "discord ipc stream closed",
            ));
        }
    }
}

#[cfg(unix)]
type IpcStream = tokio::net::UnixStream;
#[cfg(windows)]
type IpcStream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
fn unix_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for key in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Some(val) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            let base = PathBuf::from(&val);
            if !dirs.contains(&base) {
                dirs.push(base.clone());
            }
            if key == "XDG_RUNTIME_DIR" {
                for extra in [
                    base.join("app/com.discordapp.Discord"),
                    base.join("app/com.discordapp.DiscordCanary"),
                    base.join("app/com.discordapp.DiscordPTB"),
                    base.join(".flatpak/com.discordapp.Discord/xdg-run"),
                    base.join("snap.discord"),
                    base.join("snap.discord-canary"),
                    base.join("snap.discord-ptb"),
                ] {
                    if !dirs.contains(&extra) {
                        dirs.push(extra);
                    }
                }
            }
        }
    }
    let tmp = PathBuf::from("/tmp");
    if !dirs.contains(&tmp) {
        dirs.push(tmp);
    }
    dirs
}

#[cfg(unix)]
async fn open_ipc_socket() -> Option<IpcStream> {
    // Run the ~110 candidate `path.exists()` probes off the 1-worker Tokio runtime.
    let existing = tokio::task::spawn_blocking(|| {
        let mut found = Vec::new();
        for dir in unix_candidate_dirs() {
            for slot in 0..10 {
                let path = dir.join(format!("discord-ipc-{slot}"));
                if path.exists() {
                    found.push(path);
                }
            }
        }
        found
    })
    .await
    .unwrap_or_default();

    for path in existing {
        if let Ok(Ok(stream)) = tokio::time::timeout(
            Duration::from_millis(400),
            tokio::net::UnixStream::connect(&path),
        )
        .await
        {
            return Some(stream);
        }
    }
    None
}

#[cfg(windows)]
async fn open_ipc_socket() -> Option<IpcStream> {
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;

    for slot in 0..10 {
        let pipe_name = format!(r"\\.\pipe\discord-ipc-{slot}");
        for attempt in 0..3 {
            match ClientOptions::new().open(&pipe_name) {
                Ok(client) => return Some(client),
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 2 => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(_) => break,
            }
        }
    }
    None
}

async fn connect_and_handshake(app_id: &str) -> Option<IpcStream> {
    let mut stream = open_ipc_socket().await?;
    let handshake = json!({
        "v": 1,
        "client_id": app_id
    });
    if write_frame(&mut stream, OP_HANDSHAKE, &handshake, IPC_IO_TIMEOUT)
        .await
        .is_err()
    {
        return None;
    }

    match tokio::time::timeout(IPC_IO_TIMEOUT, read_frame(&mut stream)).await {
        Ok(Ok((OP_FRAME, payload))) => {
            if let Ok(val) = serde_json::from_slice::<Value>(&payload) {
                if val.get("evt").and_then(Value::as_str) == Some("ERROR") {
                    return None;
                }
            }
            Some(stream)
        }
        _ => None,
    }
}

async fn close_ipc_writer<W: AsyncWrite + Unpin>(
    writer: &mut W,
    pid: u32,
    clear_activity: bool,
) {
    if clear_activity {
        let clear = build_set_activity_payload(&PresenceSnapshot::default(), 0, pid, 0);
        let _ = write_frame(writer, OP_FRAME, &clear, SHUTDOWN_IO_TIMEOUT).await;
    }
    let _ = write_frame(writer, OP_CLOSE, &json!({}), SHUTDOWN_IO_TIMEOUT).await;
    let _ = tokio::time::timeout(SHUTDOWN_IO_TIMEOUT, writer.shutdown()).await;
}

fn apply_worker_cmd(
    cmd: DiscordCmd,
    latest_snapshot: &mut PresenceSnapshot,
    new_client_id: &mut Option<String>,
) -> Option<Option<oneshot::Sender<()>>> {
    match cmd {
        DiscordCmd::Update(next) => {
            *latest_snapshot = next;
            None
        }
        DiscordCmd::SetClientId(id) => {
            *new_client_id = Some(id);
            None
        }
        DiscordCmd::Shutdown(ack) => Some(ack),
    }
}

fn drain_coalesced(
    rx: &mut mpsc::Receiver<DiscordCmd>,
    latest_snapshot: &mut PresenceSnapshot,
    new_client_id: &mut Option<String>,
) -> Option<Option<oneshot::Sender<()>>> {
    while let Ok(cmd) = rx.try_recv() {
        if let Some(ack) = apply_worker_cmd(cmd, latest_snapshot, new_client_id) {
            return Some(ack);
        }
    }
    None
}

async fn run_connected_session(
    stream: IpcStream,
    rx: &mut mpsc::Receiver<DiscordCmd>,
    app_id: &mut String,
    snapshot: &mut PresenceSnapshot,
    req_seq: &mut u64,
) -> SessionOutcome {
    let pid = std::process::id();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut activity_active = false;
    let mut last_sent: Option<(PresenceSnapshot, std::time::Instant)> = None;
    let mut paused_deadline = if snapshot.track.is_some() && !snapshot.is_playing {
        Some(tokio::time::Instant::now() + PAUSE_IDLE_CLEAR_AFTER)
    } else {
        None
    };

    if snapshot.track.is_some() {
        let now = std::time::Instant::now();
        let live = snapshot.materialized_at(now);
        *req_seq = req_seq.wrapping_add(1);
        let payload = build_set_activity_payload(&live, current_unix_secs(), pid, *req_seq);
        if write_frame(&mut writer, OP_FRAME, &payload, IPC_IO_TIMEOUT)
            .await
            .is_err()
        {
            return SessionOutcome::Disconnected;
        }
        last_sent = Some((live, now));
        activity_active = true;
    }

    let mut read_buf: Vec<u8> = Vec::with_capacity(256);
    loop {
        let pause_sleep = async {
            match paused_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            cmd = rx.recv() => {
                let Some(cmd) = cmd else {
                    close_ipc_writer(&mut writer, pid, activity_active).await;
                    return SessionOutcome::Shutdown(None);
                };

                let mut pending_id = None;
                let mut shutdown_ack = apply_worker_cmd(cmd, snapshot, &mut pending_id);
                if shutdown_ack.is_none() {
                    shutdown_ack = drain_coalesced(rx, snapshot, &mut pending_id);
                }

                if let Some(ack) = shutdown_ack {
                    close_ipc_writer(&mut writer, pid, activity_active).await;
                    return SessionOutcome::Shutdown(ack);
                }

                if let Some(next_id) = pending_id {
                    if next_id != *app_id {
                        *app_id = next_id;
                        close_ipc_writer(&mut writer, pid, activity_active).await;
                        return SessionOutcome::ReconnectImmediate;
                    }
                }

                let now = std::time::Instant::now();
                let dirty = match &last_sent {
                    Some((prev, prev_at)) => !snapshot_equivalent(prev, *prev_at, snapshot, now),
                    None => snapshot.track.is_some(),
                };

                if dirty {
                    paused_deadline = if snapshot.track.is_some() && !snapshot.is_playing {
                        Some(tokio::time::Instant::now() + PAUSE_IDLE_CLEAR_AFTER)
                    } else {
                        None
                    };

                    if snapshot.track.is_some() || activity_active {
                        let live = snapshot.materialized_at(now);
                        *req_seq = req_seq.wrapping_add(1);
                        let payload = build_set_activity_payload(&live, current_unix_secs(), pid, *req_seq);
                        if write_frame(&mut writer, OP_FRAME, &payload, IPC_IO_TIMEOUT)
                            .await
                            .is_err()
                        {
                            return SessionOutcome::Disconnected;
                        }
                        activity_active = live.track.is_some();
                        last_sent = if activity_active {
                            Some((live, now))
                        } else {
                            None
                        };
                        if !activity_active {
                            // Disconnect gracefully when playback is fully cleared to release socket FD.
                            close_ipc_writer(&mut writer, pid, false).await;
                            return SessionOutcome::IdleDisconnected;
                        }
                    }
                }
            }
            _ = pause_sleep => {
                close_ipc_writer(&mut writer, pid, activity_active).await;
                return SessionOutcome::IdleDisconnected;
            }
            frame = read_frame_buffered(&mut reader, &mut read_buf) => {
                match frame {
                    Ok((OP_PING, payload)) => {
                        let Ok(reply) = encode_frame(OP_PONG, &payload) else {
                            continue;
                        };
                        let write_res = tokio::time::timeout(IPC_IO_TIMEOUT, async {
                            writer.write_all(&reply).await?;
                            writer.flush().await
                        })
                        .await;
                        if !matches!(write_res, Ok(Ok(()))) {
                            return SessionOutcome::Disconnected;
                        }
                    }
                    Ok((OP_CLOSE, _)) | Err(_) => {
                        return SessionOutcome::Disconnected;
                    }
                    Ok((_op, _)) => {
                        // Drain SET_ACTIVITY ACKs / event frames so the OS IPC buffer never stalls.
                    }
                }
            }
        }
    }
}

enum SessionOutcome {
    Disconnected,
    IdleDisconnected,
    ReconnectImmediate,
    Shutdown(Option<oneshot::Sender<()>>),
}

pub async fn run_discord_worker(
    mut rx: mpsc::Receiver<DiscordCmd>,
    initial_client_id: String,
    initial_snapshot: PresenceSnapshot,
    window_hidden: Arc<AtomicBool>,
) {
    let mut app_id = initial_client_id;
    let mut snapshot = initial_snapshot;
    let mut backoff_idx = 0usize;
    let mut req_seq = 0u64;

    loop {
        if snapshot.track.is_none() || !snapshot.is_playing {
            break;
        }

        let stream_opt = 'connect: loop {
            let connect_id = app_id.clone();
            let connect_fut = connect_and_handshake(&connect_id);
            tokio::pin!(connect_fut);

            loop {
                tokio::select! {
                    biased;
                    cmd = rx.recv() => {
                        let Some(cmd) = cmd else {
                            return;
                        };
                        let mut pending_id = None;
                        let mut shutdown_ack = apply_worker_cmd(cmd, &mut snapshot, &mut pending_id);
                        if shutdown_ack.is_none() {
                            shutdown_ack = drain_coalesced(&mut rx, &mut snapshot, &mut pending_id);
                        }
                        if let Some(ack) = shutdown_ack {
                            if let Some(tx) = ack {
                                let _ = tx.send(());
                            }
                            return;
                        }
                        if let Some(next_id) = pending_id {
                            if next_id != app_id {
                                app_id = next_id;
                                backoff_idx = 0;
                                continue 'connect;
                            }
                        }
                        if snapshot.track.is_none() || !snapshot.is_playing {
                            return;
                        }
                    }
                    stream = &mut connect_fut => {
                        break 'connect stream;
                    }
                }
            }
        };

        if let Some(stream) = stream_opt {
            backoff_idx = 0;
            match run_connected_session(stream, &mut rx, &mut app_id, &mut snapshot, &mut req_seq)
                .await
            {
                SessionOutcome::Shutdown(ack) => {
                    if let Some(tx) = ack {
                        let _ = tx.send(());
                    }
                    break;
                }
                SessionOutcome::IdleDisconnected => {
                    // Reclaim Tokio/IPC pages touched by the 60s pause-idle disconnect
                    // when the window is already parked in System Tray / Minimize sleep.
                    if window_hidden.load(Ordering::Acquire) {
                        crate::platform::trim_process_memory();
                    }
                    break;
                }
                SessionOutcome::ReconnectImmediate => {
                    backoff_idx = 0;
                    continue;
                }
                SessionOutcome::Disconnected => {
                    // Fall through to smart backoff if still actively playing.
                    if snapshot.track.is_none() || !snapshot.is_playing {
                        break;
                    }
                }
            }
        }

        if snapshot.track.is_none() || !snapshot.is_playing {
            break;
        }

        let wait_secs = RECONNECT_BACKOFF_SECS[backoff_idx.min(RECONNECT_BACKOFF_SECS.len() - 1)];
        backoff_idx = (backoff_idx + 1).min(RECONNECT_BACKOFF_SECS.len() - 1);
        let sleep = tokio::time::sleep(Duration::from_secs(wait_secs));
        tokio::pin!(sleep);

        loop {
            tokio::select! {
                biased;
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else {
                        return;
                    };
                    let mut pending_id = None;
                    let mut shutdown_ack = apply_worker_cmd(cmd, &mut snapshot, &mut pending_id);
                    if shutdown_ack.is_none() {
                        shutdown_ack = drain_coalesced(&mut rx, &mut snapshot, &mut pending_id);
                    }
                    if let Some(ack) = shutdown_ack {
                        if let Some(tx) = ack {
                            let _ = tx.send(());
                        }
                        return;
                    }
                    if let Some(next_id) = pending_id {
                        if next_id != app_id {
                            app_id = next_id;
                            backoff_idx = 0;
                            break;
                        }
                    }
                    if snapshot.track.is_none() || !snapshot.is_playing {
                        return;
                    }
                }
                _ = &mut sleep => {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track() -> PresenceTrack {
        PresenceTrack {
            track_id: 42,
            title: "Midnight City".to_string(),
            artist: "M83".to_string(),
            duration_ms: 243_000,
            artwork_url: Some("https://i1.sndcdn.com/artworks-test-t500x500.jpg".to_string()),
            permalink_url: Some("https://soundcloud.com/m83/midnight-city".to_string()),
        }
    }

    #[test]
    fn normalize_client_id_falls_back_to_default() {
        assert_eq!(normalize_client_id(None), DEFAULT_DISCORD_APP_ID);
        assert_eq!(normalize_client_id(Some("  ")), DEFAULT_DISCORD_APP_ID);
        assert_eq!(normalize_client_id(Some("abc123")), DEFAULT_DISCORD_APP_ID);
        assert_eq!(
            normalize_client_id(Some("123456789012345678")),
            "123456789012345678"
        );
    }

    #[test]
    fn is_valid_client_id_enforces_digit_length_bounds() {
        assert!(!is_valid_client_id("1234567890123456")); // 16 digits
        assert!(is_valid_client_id("12345678901234567")); // 17 digits
        assert!(is_valid_client_id(" 1234567890123456789012 ")); // 22 digits
        assert!(!is_valid_client_id("12345678901234567890123")); // 23 digits
        assert!(!is_valid_client_id("12345678901234567a"));
    }

    #[test]
    fn sanitize_text_handles_short_and_long_utf8() {
        assert_eq!(sanitize_text("   ", 128), None);
        let one = sanitize_text("X", 128).expect("single char padded");
        assert!(one.chars().count() >= 2);
        let long = "a".repeat(200);
        let truncated = sanitize_text(&long, 128).expect("truncated");
        assert!(truncated.len() <= 128);
        assert!(truncated.ends_with("..."));
    }

    #[test]
    fn payload_playing_sets_listening_timestamps_assets_and_buttons() {
        let snap = PresenceSnapshot {
            track: Some(sample_track()),
            is_playing: true,
            position_secs: 43.7,
            is_preview: false,
            artwork_off: false,
            captured_at: None,
        };
        let payload = build_set_activity_payload(&snap, 1_700_000_100, 4242, 7);
        assert_eq!(payload["cmd"], "SET_ACTIVITY");
        assert_eq!(payload["args"]["pid"], 4242);
        let act = &payload["args"]["activity"];
        assert_eq!(act["type"], 2);
        assert_eq!(act["status_display_type"], 0);
        assert_eq!(act["details"], "Midnight City");
        assert_eq!(act["state"], "M83");
        assert_eq!(act["timestamps"]["start"], 1_700_000_057);
        assert_eq!(act["timestamps"]["end"], 1_700_000_300);
        assert_eq!(
            act["assets"]["large_image"],
            "https://i1.sndcdn.com/artworks-test-t500x500.jpg"
        );
        assert_eq!(act["assets"]["small_image"], DISCORD_LOGO_ASSET);
        assert_eq!(act["buttons"][0]["label"], "Listen on SoundCloud");
        assert_eq!(
            act["buttons"][0]["url"],
            "https://soundcloud.com/m83/midnight-city"
        );
        assert_eq!(act["buttons"][1]["label"], "Get MotlySCL");
        assert_eq!(act["buttons"][1]["url"], MOTLY_HOME_URL);
    }

    #[test]
    fn payload_paused_and_artwork_off_omit_timestamps_and_use_logo() {
        let snap = PresenceSnapshot {
            track: Some(sample_track()),
            is_playing: false,
            position_secs: 30.0,
            is_preview: false,
            artwork_off: true,
            captured_at: None,
        };
        let payload = build_set_activity_payload(&snap, 1_700_000_100, 11, 2);
        let act = &payload["args"]["activity"];
        assert!(act.get("timestamps").is_none());
        assert_eq!(act["state"], "Paused · M83");
        assert_eq!(act["assets"]["large_image"], DISCORD_LOGO_ASSET);
        assert!(act["assets"].get("small_image").is_none());
    }

    #[test]
    fn payload_idle_clears_activity() {
        let payload = build_set_activity_payload(&PresenceSnapshot::default(), 0, 99, 1);
        assert!(payload["args"]["activity"].is_null());
    }

    #[tokio::test]
    async fn ipc_frame_round_trip_works() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let handshake = json!({"v": 1, "client_id": DEFAULT_DISCORD_APP_ID});
        write_frame(&mut client, OP_HANDSHAKE, &handshake, Duration::from_secs(1))
            .await
            .expect("write frame");
        let (op, raw) = read_frame(&mut server).await.expect("read frame");
        assert_eq!(op, OP_HANDSHAKE);
        let parsed: Value = serde_json::from_slice(&raw).expect("valid json");
        assert_eq!(parsed["client_id"], DEFAULT_DISCORD_APP_ID);
    }

    #[test]
    fn snapshot_equivalent_detects_seek_back_to_start_after_playback() {
        let t0 = std::time::Instant::now();
        let t_60s = t0 + Duration::from_secs(60);
        let prev = PresenceSnapshot {
            track: Some(sample_track()),
            is_playing: true,
            position_secs: 0.0,
            is_preview: false,
            artwork_off: false,
            captured_at: Some(t0),
        };
        let normal_advance = PresenceSnapshot {
            position_secs: 60.5,
            captured_at: Some(t_60s),
            ..prev.clone()
        };
        assert!(snapshot_equivalent(&prev, t0, &normal_advance, t_60s));

        // Seeking back to 0.0s after 60s of playback must NOT be treated as equivalent.
        let seeked_back = PresenceSnapshot {
            position_secs: 0.0,
            captured_at: Some(t_60s),
            ..prev.clone()
        };
        assert!(!snapshot_equivalent(&prev, t0, &seeked_back, t_60s));
    }

    #[test]
    fn snapshot_equivalent_ignores_repeated_periodic_updates_without_double_counting() {
        let t0 = std::time::Instant::now();
        let t_30s = t0 + Duration::from_secs(30);
        let t_35s = t0 + Duration::from_secs(35);
        let sent = PresenceSnapshot {
            track: Some(sample_track()),
            is_playing: true,
            position_secs: 0.0,
            is_preview: false,
            artwork_off: false,
            captured_at: Some(t0),
        };
        let u_30s = PresenceSnapshot {
            position_secs: 30.2,
            captured_at: Some(t_30s),
            ..sent.clone()
        };
        let u_35s = PresenceSnapshot {
            position_secs: 35.1,
            captured_at: Some(t_35s),
            ..sent.clone()
        };
        assert!(snapshot_equivalent(&sent, t0, &u_30s, t_30s));
        assert!(snapshot_equivalent(&sent, t0, &u_35s, t_35s));
    }

    #[test]
    fn projected_position_advances_for_late_reconnect_and_clamps() {
        let t0 = std::time::Instant::now();
        let playing = PresenceSnapshot {
            track: Some(sample_track()), // duration_ms = 243_000 -> 243s
            is_playing: true,
            position_secs: 10.0,
            is_preview: false,
            artwork_off: false,
            captured_at: Some(t0),
        };
        assert!((playing.projected_position_secs(t0 + Duration::from_secs(90)) - 100.0).abs() < 1e-6);
        assert!((playing.projected_position_secs(t0 + Duration::from_secs(400)) - 243.0).abs() < 1e-6);

        let paused = PresenceSnapshot {
            is_playing: false,
            ..playing
        };
        assert!((paused.projected_position_secs(t0 + Duration::from_secs(90)) - 10.0).abs() < 1e-6);
    }

    #[test]
    fn sanitize_http_url_rejects_control_chars_and_empty_host() {
        assert_eq!(sanitize_http_url(Some("https://"), 256), None);
        assert_eq!(sanitize_http_url(Some("https:///path"), 256), None);
        assert_eq!(sanitize_http_url(Some("https://foo\nbar"), 256), None);
        assert_eq!(sanitize_http_url(Some("https://foo\x00bar"), 256), None);
        assert_eq!(sanitize_http_url(Some("javascript:alert(1)"), 256), None);
        assert_eq!(
            sanitize_http_url(Some("  https://i1.sndcdn.com/artworks-1-t500x500.jpg  "), 256),
            Some("https://i1.sndcdn.com/artworks-1-t500x500.jpg".to_string())
        );
    }
}
