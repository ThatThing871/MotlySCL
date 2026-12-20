// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Ultra-low-RAM LAN HTTP/1.1 Range relay server for Google Cast and DLNA speakers.
//!
//! Binds on `0.0.0.0:0` ONLY while a speaker session is active, authenticates requests
//! with a 128-bit random session token, limits concurrency to 4 sockets, and streams
//! audio files or growing `.part` cache files via a single 32 KiB buffer.

use std::io::SeekFrom;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};

use crate::audio::cache::LiveDownload;
use crate::cast::CastAudioFormat;

const MAX_RELAY_HEADER_BYTES: usize = 8192;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const LIVE_STALL_TIMEOUT: Duration = Duration::from_secs(25);
const STREAM_CHUNK_BYTES: usize = 32 * 1024;
const MAX_CONCURRENT_CONNS: usize = 4;

/// Active track file/stream registered for LAN speaker HTTP fetching.
#[derive(Clone)]
pub struct RelayEntry {
    pub gen: u64,
    pub track_id: u64,
    pub path: PathBuf,
    pub live: Option<Arc<LiveDownload>>,
    pub format: CastAudioFormat,
    pub known_len: Option<u64>,
}

struct RelayState {
    token: String,
    allowed_peer: Option<Ipv4Addr>,
    current: RwLock<Option<RelayEntry>>,
    first_fetch_seen: AtomicBool,
    conn_limit: Arc<Semaphore>,
}

/// Ephemeral LAN HTTP/1.1 server scoped strictly to an active cast session.
pub struct CastRelayServer {
    port: u16,
    state: Arc<RelayState>,
    shutdown_tx: watch::Sender<bool>,
}

impl CastRelayServer {
    /// Starts a loopback HTTP relay listener on an ephemeral port (for local tests).
    #[cfg(test)]
    pub fn start(rt: &tokio::runtime::Handle) -> Result<Self, String> {
        Self::start_scoped(rt, Ipv4Addr::LOCALHOST, None)
    }

    /// Starts the LAN HTTP relay listener bound strictly to `bind_ip:0`, optionally
    /// restricting incoming TCP peers to `allowed_peer` (the connected speaker IP).
    pub fn start_scoped(
        rt: &tokio::runtime::Handle,
        bind_ip: Ipv4Addr,
        allowed_peer: Option<Ipv4Addr>,
    ) -> Result<Self, String> {
        let mut raw_tok = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut raw_tok)
            .map_err(|_| "Failed to generate cast relay token".to_string())?;
        let mut token = String::with_capacity(32);
        for b in raw_tok {
            use std::fmt::Write as _;
            let _ = write!(&mut token, "{b:02x}");
        }

        let std_listener = std::net::TcpListener::bind((bind_ip, 0))
            .map_err(|e| format!("Failed to bind cast relay listener: {e}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to configure nonblocking relay socket: {e}"))?;
        let port = std_listener
            .local_addr()
            .map_err(|e| format!("Failed to read cast relay port: {e}"))?
            .port();

        let listener = {
            let _guard = rt.enter();
            TcpListener::from_std(std_listener)
                .map_err(|e| format!("Failed to register cast relay listener with Tokio: {e}"))?
        };

        let state = Arc::new(RelayState {
            token,
            allowed_peer,
            current: RwLock::new(None),
            first_fetch_seen: AtomicBool::new(false),
            conn_limit: Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS)),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let loop_state = state.clone();
        rt.spawn(async move {
            accept_loop(listener, loop_state, shutdown_rx).await;
        });

        Ok(Self {
            port,
            state,
            shutdown_tx,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Registers the active track entry and returns its secret relative URL path.
    pub fn set_entry(&self, entry: RelayEntry) -> String {
        let path = format!(
            "/s/{}/{}/{}.{}",
            self.state.token, entry.gen, entry.track_id, entry.format.extension
        );
        self.state.first_fetch_seen.store(false, Ordering::Release);
        *self
            .state
            .current
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(entry);
        path
    }

    pub fn clear_entry(&self) {
        *self
            .state
            .current
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Promotes a completed `.part` relay entry to its finalized cache file without
    /// resetting `first_fetch_seen`, so DLNA end-detection and firewall hints remain accurate.
    pub fn promote_completed_path(&self, gen: u64, final_path: PathBuf, known_len: Option<u64>) {
        let mut guard = self
            .state
            .current
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut cur) = *guard {
            if cur.gen == gen {
                cur.path = final_path;
                cur.live = None;
                cur.known_len = known_len;
            }
        }
    }

    pub fn first_fetch_seen(&self) -> bool {
        self.state.first_fetch_seen.load(Ordering::Acquire)
    }

    pub fn shutdown(&self) {
        self.clear_entry();
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for CastRelayServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn is_transient_accept_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut
    )
}

async fn accept_loop(
    listener: TcpListener,
    state: Arc<RelayState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(err) if is_transient_accept_error(&err) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                    Err(_) => break,
                };
                if state
                    .allowed_peer
                    .is_some_and(|allowed| peer.ip() != std::net::IpAddr::V4(allowed))
                {
                    drop(stream);
                    continue;
                }
                let Ok(permit) = state.conn_limit.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let conn_state = state.clone();
                let conn_shutdown = shutdown_rx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = handle_connection(stream, conn_state, conn_shutdown).await;
                });
            }
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedRange {
    FromTo(u64, u64),
    From(u64),
    Suffix(u64),
}

fn parse_range_header(val: &str) -> Option<ParsedRange> {
    let trimmed = val.trim();
    let spec = trimmed.strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        (suffix > 0).then_some(ParsedRange::Suffix(suffix))
    } else if end_s.is_empty() {
        let start: u64 = start_s.parse().ok()?;
        Some(ParsedRange::From(start))
    } else {
        let start: u64 = start_s.parse().ok()?;
        let end: u64 = end_s.parse().ok()?;
        (start <= end).then_some(ParsedRange::FromTo(start, end))
    }
}

fn resolve_range(req_range: Option<ParsedRange>, total_len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(r) = req_range else {
        return Ok(None);
    };
    if total_len == 0 {
        return Err(());
    }
    match r {
        ParsedRange::From(start) => {
            if start >= total_len {
                Err(())
            } else {
                Ok(Some((start, total_len - 1)))
            }
        }
        ParsedRange::FromTo(start, end) => {
            if start >= total_len {
                Err(())
            } else {
                Ok(Some((start, end.min(total_len - 1))))
            }
        }
        ParsedRange::Suffix(suffix) => {
            let take = suffix.min(total_len);
            Ok(Some((total_len - take, total_len - 1)))
        }
    }
}

async fn read_http_head(stream: &mut TcpStream) -> Result<String, ()> {
    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 1024];
    let read_fut = async {
        loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(String::from_utf8_lossy(&buf[..pos]).into_owned());
            }
            if buf.len() >= MAX_RELAY_HEADER_BYTES {
                return Err(());
            }
            let n = stream.read(&mut tmp).await.map_err(|_| ())?;
            if n == 0 {
                return Err(());
            }
            let take = (MAX_RELAY_HEADER_BYTES - buf.len()).min(n);
            buf.extend_from_slice(&tmp[..take]);
            if take < n {
                return Err(());
            }
        }
    };
    tokio::time::timeout(HEADER_READ_TIMEOUT, read_fut)
        .await
        .map_err(|_| ())?
}

async fn write_simple_status(stream: &mut TcpStream, status: &str) {
    let resp = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

fn match_entry_path(
    target: &str,
    expected_token: &str,
    entry: &RelayEntry,
) -> bool {
    let path_only = target.split('?').next().unwrap_or(target);
    let Some(rest) = path_only.strip_prefix("/s/") else {
        return false;
    };
    let mut parts = rest.split('/');
    let Some(tok) = parts.next() else {
        return false;
    };
    let Some(gen_s) = parts.next() else {
        return false;
    };
    let Some(file_s) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    if !constant_time_eq(tok.as_bytes(), expected_token.as_bytes()) {
        return false;
    }
    let Ok(req_gen) = gen_s.parse::<u64>() else {
        return false;
    };
    if req_gen != entry.gen {
        return false;
    }
    let expected_file = format!("{}.{}", entry.track_id, entry.format.extension);
    file_s == expected_file
}

async fn handle_connection(
    mut stream: TcpStream,
    state: Arc<RelayState>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), ()> {
    let head = read_http_head(&mut stream).await?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(())?;
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().ok_or(())?;
    let target = req_parts.next().ok_or(())?;
    let _version = req_parts.next().ok_or(())?;

    if method != "GET" && method != "HEAD" {
        write_simple_status(&mut stream, "405 Method Not Allowed").await;
        return Ok(());
    }

    let mut req_range: Option<ParsedRange> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                req_range = parse_range_header(v);
            }
        }
    }

    let entry = state
        .current
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(mut entry) = entry else {
        write_simple_status(&mut stream, "404 Not Found").await;
        return Ok(());
    };
    if !match_entry_path(target, &state.token, &entry) {
        write_simple_status(&mut stream, "404 Not Found").await;
        return Ok(());
    }

    state.first_fetch_seen.store(true, Ordering::Release);

    // If `.part` was promoted to its finalized cache file right as this request arrived,
    // refresh `entry` before probing file metadata or writing response headers.
    if tokio::fs::metadata(&entry.path).await.is_err() {
        if let Some(promoted) = state
            .current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cur| cur.gen == entry.gen && cur.path != entry.path)
            .cloned()
        {
            entry = promoted;
        }
    }

    let live_ref = entry.live.as_ref();
    let is_live_active = live_ref.is_some_and(|l| l.is_running());

    // Determine authoritative total byte length when known.
    let known_total: Option<u64> = if let Some(live) = live_ref {
        if live.is_done() {
            tokio::fs::metadata(&entry.path)
                .await
                .ok()
                .map(|m| m.len())
                .or(entry.known_len.filter(|&n| n > 0))
        } else {
            let lt = live.total();
            if lt > 0 {
                Some(lt)
            } else {
                entry.known_len.filter(|&n| n > 0)
            }
        }
    } else {
        tokio::fs::metadata(&entry.path)
            .await
            .ok()
            .map(|m| m.len())
            .or(entry.known_len)
    };

    let (start_offset, end_inclusive, status_line, content_length, content_range_hdr) =
        if let Some(total) = known_total {
            match resolve_range(req_range, total) {
                Ok(Some((start, end))) => (
                    start,
                    Some(end),
                    "206 Partial Content",
                    Some(end - start + 1),
                    Some(format!("Content-Range: bytes {start}-{end}/{total}\r\n")),
                ),
                Ok(None) => (
                    0,
                    total.checked_sub(1),
                    "200 OK",
                    Some(total),
                    None,
                ),
                Err(()) => {
                    let hdr = format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    return Ok(());
                }
            }
        } else {
            // Unknown final size on an active HLS `.part` download: advertise `Accept-Ranges: none`
            // and always stream from byte 0 with `200 OK` (per RFC 9110) so speakers never treat
            // a non-zero offset as byte 0.
            let _ = (req_range, is_live_active);
            (0, None, "200 OK", None, None)
        };

    let mut headers = format!(
        "HTTP/1.1 {status_line}\r\n\
Content-Type: {}\r\n\
Accept-Ranges: {}\r\n\
transferMode.dlna.org: Streaming\r\n\
contentFeatures.dlna.org: {}\r\n\
Connection: close\r\n",
        entry.format.content_type,
        if known_total.is_some() { "bytes" } else { "none" },
        entry.format.dlna_profile
    );
    if let Some(cl) = content_length {
        headers.push_str(&format!("Content-Length: {cl}\r\n"));
    }
    if let Some(cr) = content_range_hdr {
        headers.push_str(&cr);
    }
    headers.push_str("\r\n");

    if stream.write_all(headers.as_bytes()).await.is_err() {
        return Ok(());
    }
    if method == "HEAD" {
        let _ = stream.flush().await;
        return Ok(());
    }

    let mut file = match tokio::fs::File::open(&entry.path).await {
        Ok(f) => f,
        Err(_) => {
            // If `finalize_to` moved `.part` -> `.audio` right as the speaker opened it,
            // re-read the promoted path once before failing.
            let promoted = state
                .current
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .filter(|cur| cur.gen == entry.gen)
                .map(|cur| cur.path.clone());
            match promoted {
                Some(p) if p != entry.path => match tokio::fs::File::open(&p).await {
                    Ok(f) => f,
                    Err(_) => return Ok(()),
                },
                _ => return Ok(()),
            }
        }
    };

    // If start_offset is ahead of written live bytes, await LiveDownload notifications
    // instead of busy-sleeping at 40 Hz.
    if start_offset > 0 {
        if let Some(live) = live_ref {
            let wait_start = Instant::now();
            while live.written() < start_offset {
                if *shutdown_rx.borrow()
                    || !live.is_running()
                    || wait_start.elapsed() >= LIVE_STALL_TIMEOUT
                {
                    break;
                }
                let notified = live.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if live.written() >= start_offset || !live.is_running() {
                    break;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = &mut notified => {}
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            }
        }
        if file.seek(SeekFrom::Start(start_offset)).await.is_err() {
            return Ok(());
        }
    }

    let mut pos = start_offset;
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut stall_started: Option<Instant> = None;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let still_current = state
            .current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|cur| cur.gen == entry.gen);
        if !still_current {
            break;
        }

        let max_read = if let Some(end) = end_inclusive {
            if pos > end {
                break;
            }
            ((end - pos) + 1).min(buf.len() as u64) as usize
        } else {
            buf.len()
        };

        let n = match file.read(&mut buf[..max_read]).await {
            Ok(n) => n,
            Err(_) => break,
        };

        if n > 0 {
            stall_started = None;
            let write_ok = tokio::select! {
                _ = shutdown_rx.changed() => false,
                res = tokio::time::timeout(Duration::from_secs(15), stream.write_all(&buf[..n])) => {
                    matches!(res, Ok(Ok(())))
                }
            };
            if !write_ok {
                break;
            }
            pos += n as u64;
            continue;
        }

        // n == 0: check whether live writer is still producing bytes.
        let Some(live) = live_ref else {
            break;
        };
        let keep_waiting = live.is_running() || pos < live.written();
        if !keep_waiting {
            break;
        }
        let stalled_at = stall_started.get_or_insert_with(Instant::now);
        if stalled_at.elapsed() >= LIVE_STALL_TIMEOUT {
            break;
        }
        let notified = live.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if pos < live.written() || !live.is_running() {
            continue;
        }
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = &mut notified => {}
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }

    let _ = stream.flush().await;
    Ok(())
}

/// Keeps `RelayState` / `SocketAddr` references explicit for diagnostics without exposing secrets.
pub fn format_lan_media_url(lan_ip: Ipv4Addr, port: u16, rel_path: &str) -> String {
    format!("http://{}:{}{}", SocketAddr::from((lan_ip, port)).ip(), port, rel_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::cache::register_live;
    use crate::cast::sniff_audio_format;

    #[tokio::test]
    async fn relay_serves_get_head_range_and_rejects_bad_tokens() {
        let rt = tokio::runtime::Handle::current();
        let server = CastRelayServer::start(&rt).expect("start relay");

        let dir = std::env::temp_dir().join(format!("motly_relay_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file_path = dir.join("track_99.mp3");
        let mut payload = b"ID3".to_vec();
        payload.extend((0..1021).map(|i| (i % 251) as u8));
        std::fs::write(&file_path, &payload).expect("write test audio");

        let rel_path = server.set_entry(RelayEntry {
            gen: 7,
            track_id: 99,
            path: file_path.clone(),
            live: None,
            format: sniff_audio_format(&payload),
            known_len: Some(payload.len() as u64),
        });
        assert!(!server.first_fetch_seen());

        let client = reqwest::Client::new();
        let base_url = format!("http://127.0.0.1:{}", server.port());

        // 1. Valid GET
        let resp = client
            .get(format!("{base_url}{rel_path}"))
            .send()
            .await
            .expect("GET relay");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("audio/mpeg")
        );
        let got = resp.bytes().await.expect("GET body");
        assert_eq!(got.as_ref(), payload.as_slice());
        assert!(server.first_fetch_seen());

        // 2. HEAD
        let head_resp = client
            .head(format!("{base_url}{rel_path}"))
            .send()
            .await
            .expect("HEAD relay");
        assert_eq!(head_resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            head_resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok()),
            Some("1024")
        );
        assert!(head_resp.bytes().await.expect("HEAD body").is_empty());

        // 3. Range 206
        let range_resp = client
            .get(format!("{base_url}{rel_path}"))
            .header("Range", "bytes=100-199")
            .send()
            .await
            .expect("Range GET");
        assert_eq!(range_resp.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_resp
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok()),
            Some("bytes 100-199/1024")
        );
        let slice = range_resp.bytes().await.expect("range body");
        assert_eq!(slice.as_ref(), &payload[100..200]);

        // 4. Invalid token / wrong gen / traversal
        let bad1 = client
            .get(format!("{base_url}/s/00000000000000000000000000000000/7/99.mp3"))
            .send()
            .await
            .expect("bad token GET");
        assert_eq!(bad1.status(), reqwest::StatusCode::NOT_FOUND);

        let bad2 = client
            .get(format!("{base_url}/s/../etc/passwd"))
            .send()
            .await
            .expect("traversal GET");
        assert_eq!(bad2.status(), reqwest::StatusCode::NOT_FOUND);

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn relay_streams_growing_live_part_file_without_whole_track_buffering() {
        let rt = tokio::runtime::Handle::current();
        let server = CastRelayServer::start(&rt).expect("start relay");

        let dir = std::env::temp_dir().join(format!("motly_relay_live_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let part_path = dir.join("live_55.part");

        let mut initial = b"ID3".to_vec();
        initial.extend_from_slice(&[0x55; 509]);
        std::fs::write(&part_path, &initial).expect("write initial part");

        let guard = register_live(55, part_path.clone());
        guard.live.add_written(initial.len() as u64);

        let rel_path = server.set_entry(RelayEntry {
            gen: 12,
            track_id: 55,
            path: part_path.clone(),
            live: Some(guard.live.clone()),
            format: sniff_audio_format(&initial),
            known_len: None,
        });

        let writer_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&part_path)
                .expect("open append");
            let tail = vec![0x77u8; 512];
            f.write_all(&tail).expect("append tail");
            f.flush().expect("flush tail");
            guard.live.add_written(tail.len() as u64);
            guard.complete();
        });

        let url = format!("http://127.0.0.1:{}{}", server.port(), rel_path);
        let resp = reqwest::Client::new().get(url).send().await.expect("GET live");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        let body = resp.bytes().await.expect("read live body");
        assert_eq!(body.len(), 1024);
        assert_eq!(&body[..3], b"ID3");
        assert!(body[512..].iter().all(|&b| b == 0x77));

        writer_handle.await.expect("writer task");
        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transient_accept_errors_are_classified_separately_from_fatal_errors() {
        for kind in [
            std::io::ErrorKind::ConnectionAborted,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::Interrupted,
            std::io::ErrorKind::WouldBlock,
            std::io::ErrorKind::TimedOut,
        ] {
            assert!(is_transient_accept_error(&std::io::Error::new(
                kind,
                "transient"
            )));
        }
        for kind in [
            std::io::ErrorKind::InvalidInput,
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::BrokenPipe,
        ] {
            assert!(!is_transient_accept_error(&std::io::Error::new(
                kind, "fatal"
            )));
        }
    }

    #[tokio::test]
    async fn relay_keeps_part_readable_through_publish_and_promotion_without_gap() {
        use crate::api::stream::StreamSink as _;
        use crate::audio::cache::DiskStreamSink;

        let rt = tokio::runtime::Handle::current();
        let server = CastRelayServer::start(&rt).expect("start relay");

        let dir = std::env::temp_dir().join(format!("motly_relay_promote_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let part_path = dir.join("track_88.part");
        let final_path = dir.join("track_88.audio");

        let guard = register_live(88, part_path.clone());
        let live = guard.live.clone();
        let sink = DiskStreamSink::create(part_path.clone(), live.clone()).expect("sink");

        let mut payload = b"ID3".to_vec();
        payload.extend((0..(16 * 1024 - 3)).map(|i| ((i * 7) % 251) as u8));
        sink.on_start(payload.len() as u64);
        sink.on_chunk(&payload).expect("write payload");
        sink.flush_remaining().expect("flush");
        guard.complete();

        let rel_path = server.set_entry(RelayEntry {
            gen: 21,
            track_id: 88,
            path: part_path.clone(),
            live: Some(live),
            format: sniff_audio_format(&payload),
            known_len: Some(payload.len() as u64),
        });

        // 1. Publish completed audio to `final_path` while keeping `.part` readable.
        let published_len = sink
            .publish_to_keeping_part(&final_path)
            .expect("publish keeping part");
        assert_eq!(published_len, payload.len() as u64);
        assert!(part_path.exists(), ".part must stay readable until relay promotion");
        assert!(final_path.exists(), "final cache file must already be published");

        // 2. Speaker Range GET arriving BEFORE `promote_completed_path` still reads cleanly.
        let url = format!("http://127.0.0.1:{}{}", server.port(), rel_path);
        let client = reqwest::Client::new();
        let pre_resp = client
            .get(&url)
            .header("Range", "bytes=0-1023")
            .send()
            .await
            .expect("pre-promotion Range GET");
        assert_eq!(pre_resp.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        let pre_bytes = pre_resp.bytes().await.expect("pre-promotion bytes");
        assert_eq!(&pre_bytes[..], &payload[..1024]);
        assert!(server.first_fetch_seen());

        // 3. Promote relay entry BEFORE removing `.part`, then verify post-removal Range GET.
        server.promote_completed_path(21, final_path.clone(), Some(published_len));
        drop(sink);
        std::fs::remove_file(&part_path).expect("remove part after promotion");

        let post_resp = client
            .get(&url)
            .header("Range", "bytes=4096-8191")
            .send()
            .await
            .expect("post-promotion Range GET");
        assert_eq!(post_resp.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        let post_bytes = post_resp.bytes().await.expect("post-promotion bytes");
        assert_eq!(&post_bytes[..], &payload[4096..8192]);
        assert!(server.first_fetch_seen());

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
