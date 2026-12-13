// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust async Google Cast (CastV2) TLS client over port 8009.
//!
//! Uses `rustls 0.23` (`ring` crypto provider) with explicit LAN-only self-signed
//! certificate handling while still verifying TLS 1.2/1.3 handshake signatures.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as RustlsError, SignatureScheme};
use serde_json::{json, Value};
use tokio::io::{split, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

use crate::cast::cast_proto::{
    read_cast_frame_buffered, write_cast_frame, CastMessage,
};
use crate::cast::{is_safe_lan_ipv4, CastTrackMeta};

pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";

pub const RECEIVER_ID: &str = "receiver-0";
pub const SENDER_ID: &str = "sender-motlyscl";
pub const DEFAULT_MEDIA_RECEIVER_APP_ID: &str = "CC1AD845";

/// Chromecast / Nest LAN devices present self-signed or Cast-CA certificates on
/// port 8009 that are not issued by public WebPKI roots. This verifier is strictly
/// constructed for validated RFC1918 LAN CastV2 sessions and still verifies TLS
/// 1.2 / 1.3 handshake signatures using `ring`.
#[derive(Debug)]
struct CastCertVerifier {
    algs: WebPkiSupportedAlgorithms,
}

/// Returns the `ring` TLS crypto provider for RFC1918 LAN CastV2 sessions.
/// `rustls 0.23.48` deprecated `ring::default_provider` in favor of post-quantum
/// `aws-lc-rs`, which pulls CMake/C++ build tooling we deliberately avoid for
/// clean cross-platform static builds and LAN-only CastV2 speakers.
#[allow(deprecated)]
fn cast_crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

impl CastCertVerifier {
    fn new() -> Self {
        Self {
            algs: cast_crypto_provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for CastCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if end_entity.is_empty() {
            return Err(RustlsError::NoCertificatesPresented);
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastPlayerState {
    Playing,
    Buffering,
    Paused,
    Idle,
}

/// Parsed receiver or media status update from a CastV2 JSON message.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CastStatusUpdate {
    pub is_ping: bool,
    pub transport_id: Option<String>,
    pub receiver_volume: Option<f32>,
    pub has_media_status: bool,
    pub media_session_id: Option<i64>,
    pub player_state: Option<CastPlayerState>,
    pub idle_reason: Option<String>,
    pub current_time: Option<f64>,
    pub duration: Option<f64>,
    pub load_failed: bool,
}

/// Parses an inbound CastV2 frame into structured receiver/media state updates.
pub fn parse_cast_message(msg: &CastMessage) -> CastStatusUpdate {
    let mut out = CastStatusUpdate::default();
    let Some(raw) = msg.payload_utf8.as_deref() else {
        return out;
    };
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return out;
    };
    let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");

    if msg.namespace == NS_HEARTBEAT && msg_type == "PING" {
        out.is_ping = true;
        return out;
    }

    if msg.namespace == NS_RECEIVER && msg_type == "RECEIVER_STATUS" {
        if let Some(vol) = val
            .pointer("/status/volume/level")
            .and_then(Value::as_f64)
        {
            out.receiver_volume = Some((vol as f32).clamp(0.0, 1.0));
        }
        if let Some(apps) = val.pointer("/status/applications").and_then(Value::as_array) {
            let preferred = apps
                .iter()
                .find(|a| a.get("appId").and_then(Value::as_str) == Some(DEFAULT_MEDIA_RECEIVER_APP_ID))
                .or_else(|| apps.first());
            if let Some(tid) = preferred
                .and_then(|a| a.get("transportId"))
                .and_then(Value::as_str)
            {
                out.transport_id = Some(tid.to_string());
            }
        }
        return out;
    }

    if msg.namespace == NS_MEDIA {
        if msg_type == "LOAD_FAILED" || msg_type == "INVALID_REQUEST" {
            out.load_failed = true;
            return out;
        }
        if msg_type == "MEDIA_STATUS" {
            out.has_media_status = true;
            if let Some(item) = val.get("status").and_then(Value::as_array).and_then(|a| a.first())
            {
                out.media_session_id = item.get("mediaSessionId").and_then(Value::as_i64);
                out.player_state = item
                    .get("playerState")
                    .and_then(Value::as_str)
                    .and_then(|s| match s {
                        "PLAYING" => Some(CastPlayerState::Playing),
                        "BUFFERING" => Some(CastPlayerState::Buffering),
                        "PAUSED" => Some(CastPlayerState::Paused),
                        "IDLE" => Some(CastPlayerState::Idle),
                        _ => None,
                    });
                out.idle_reason = item
                    .get("idleReason")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                out.current_time = item.get("currentTime").and_then(Value::as_f64);
                out.duration = item.pointer("/media/duration").and_then(Value::as_f64);
            }
        }
    }

    out
}

pub fn build_connect_payload() -> String {
    r#"{"type":"CONNECT"}"#.to_string()
}

pub fn build_close_payload() -> String {
    r#"{"type":"CLOSE"}"#.to_string()
}

pub fn build_ping_payload() -> String {
    r#"{"type":"PING"}"#.to_string()
}

pub fn build_pong_payload() -> String {
    r#"{"type":"PONG"}"#.to_string()
}

pub fn build_launch_payload(request_id: u64) -> String {
    json!({
        "type": "LAUNCH",
        "requestId": request_id,
        "appId": DEFAULT_MEDIA_RECEIVER_APP_ID,
    })
    .to_string()
}

pub fn build_get_status_payload(request_id: u64) -> String {
    json!({
        "type": "GET_STATUS",
        "requestId": request_id,
    })
    .to_string()
}

pub fn build_set_volume_payload(request_id: u64, level: f32) -> String {
    json!({
        "type": "SET_VOLUME",
        "requestId": request_id,
        "volume": { "level": level.clamp(0.0, 1.0) },
    })
    .to_string()
}

pub fn build_load_payload(
    request_id: u64,
    media_url: &str,
    content_type: &str,
    meta: &CastTrackMeta,
    current_time: f64,
    autoplay: bool,
) -> String {
    let mut md = json!({
        "metadataType": 3,
        "title": meta.title,
        "artist": meta.artist,
    });
    if let Some(art) = meta
        .artwork_url
        .as_deref()
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
    {
        md["images"] = json!([{ "url": art }]);
    }
    let mut media = json!({
        "contentId": media_url,
        "streamType": "BUFFERED",
        "contentType": content_type,
        "metadata": md,
    });
    if meta.duration_secs > 1.0 {
        media["duration"] = json!(meta.duration_secs);
    }

    json!({
        "type": "LOAD",
        "requestId": request_id,
        "autoplay": autoplay,
        "currentTime": current_time.max(0.0),
        "media": media,
    })
    .to_string()
}

pub fn build_media_control_payload(
    request_id: u64,
    cmd_type: &str,
    media_session_id: i64,
) -> String {
    json!({
        "type": cmd_type,
        "requestId": request_id,
        "mediaSessionId": media_session_id,
    })
    .to_string()
}

pub fn build_seek_payload(request_id: u64, media_session_id: i64, current_time: f64) -> String {
    json!({
        "type": "SEEK",
        "requestId": request_id,
        "mediaSessionId": media_session_id,
        "currentTime": current_time.max(0.0),
    })
    .to_string()
}

/// Split CastV2 TLS transport allowing concurrent command writes and heartbeat/status reads.
pub struct GoogleCastTransport {
    pub reader: ReadHalf<TlsStream<TcpStream>>,
    pub writer: WriteHalf<TlsStream<TcpStream>>,
}

impl GoogleCastTransport {
    /// Connects to a validated RFC1918 Google Cast device on `ip:port` using TLS (`ring`).
    pub async fn connect(ip: Ipv4Addr, port: u16) -> Result<Self, String> {
        if !is_safe_lan_ipv4(ip) {
            return Err(format!("Refusing non-LAN Google Cast address: {ip}"));
        }

        let tcp = tokio::time::timeout(
            Duration::from_secs(5),
            TcpStream::connect(SocketAddr::from((ip, port))),
        )
        .await
        .map_err(|_| format!("Timed out connecting to speaker {ip}:{port}"))?
        .map_err(|e| format!("Speaker TCP connect failed ({ip}:{port}): {e}"))?;
        let _ = tcp.set_nodelay(true);

        let provider = Arc::new(cast_crypto_provider());
        let tls_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS protocol config error: {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(CastCertVerifier::new()))
            .with_no_client_auth();

        let connector = TlsConnector::from(Arc::new(tls_cfg));
        let server_name = ServerName::IpAddress(IpAddr::V4(ip).into());
        let tls_stream = tokio::time::timeout(
            Duration::from_secs(5),
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| "Timed out during Google Cast TLS handshake".to_string())?
        .map_err(|e| format!("Google Cast TLS handshake failed: {e}"))?;

        let (reader, writer) = split(tls_stream);
        Ok(Self { reader, writer })
    }

    pub async fn send_json(
        writer: &mut WriteHalf<TlsStream<TcpStream>>,
        destination_id: &str,
        namespace: &str,
        payload: String,
    ) -> Result<(), String> {
        let msg = CastMessage::string(SENDER_ID, destination_id, namespace, payload);
        write_cast_frame(writer, &msg).await
    }

    pub async fn read_next_buffered(
        reader: &mut ReadHalf<TlsStream<TcpStream>>,
        buf: &mut Vec<u8>,
    ) -> Result<CastMessage, String> {
        read_cast_frame_buffered(reader, buf).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_receiver_and_media_status_updates() {
        let recv_msg = CastMessage::string(
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            r#"{
                "type": "RECEIVER_STATUS",
                "status": {
                    "volume": { "level": 0.65 },
                    "applications": [
                        { "appId": "CC1AD845", "transportId": "web-42" }
                    ]
                }
            }"#,
        );
        let parsed = parse_cast_message(&recv_msg);
        assert_eq!(parsed.transport_id.as_deref(), Some("web-42"));
        assert!((parsed.receiver_volume.unwrap() - 0.65).abs() < 0.001);

        let playing_msg = CastMessage::string(
            "web-42",
            SENDER_ID,
            NS_MEDIA,
            r#"{
                "type": "MEDIA_STATUS",
                "status": [{
                    "mediaSessionId": 7,
                    "playerState": "PLAYING",
                    "currentTime": 42.5,
                    "media": { "duration": 210.0 }
                }]
            }"#,
        );
        let p_play = parse_cast_message(&playing_msg);
        assert!(p_play.has_media_status);
        assert_eq!(p_play.media_session_id, Some(7));
        assert_eq!(p_play.player_state, Some(CastPlayerState::Playing));
        assert_eq!(p_play.current_time, Some(42.5));
        assert_eq!(p_play.duration, Some(210.0));

        let finished_msg = CastMessage::string(
            "web-42",
            SENDER_ID,
            NS_MEDIA,
            r#"{
                "type": "MEDIA_STATUS",
                "status": [{
                    "mediaSessionId": 7,
                    "playerState": "IDLE",
                    "idleReason": "FINISHED"
                }]
            }"#,
        );
        let p_fin = parse_cast_message(&finished_msg);
        assert_eq!(p_fin.player_state, Some(CastPlayerState::Idle));
        assert_eq!(p_fin.idle_reason.as_deref(), Some("FINISHED"));

        let interrupted_msg = CastMessage::string(
            "web-42",
            SENDER_ID,
            NS_MEDIA,
            r#"{
                "type": "MEDIA_STATUS",
                "status": [{
                    "mediaSessionId": 7,
                    "playerState": "IDLE",
                    "idleReason": "INTERRUPTED"
                }]
            }"#,
        );
        let p_int = parse_cast_message(&interrupted_msg);
        assert_eq!(p_int.player_state, Some(CastPlayerState::Idle));
        assert_eq!(p_int.idle_reason.as_deref(), Some("INTERRUPTED"));
    }

    #[test]
    fn load_payload_includes_music_metadata() {
        let meta = CastTrackMeta {
            title: "Midnight City".to_string(),
            artist: "M83".to_string(),
            artwork_url: Some("https://i1.sndcdn.com/art.jpg".to_string()),
            duration_secs: 244.0,
        };
        let payload = build_load_payload(
            5,
            "http://192.168.1.5:50000/s/abc/1/123.mp3",
            "audio/mpeg",
            &meta,
            12.0,
            true,
        );
        let v: Value = serde_json::from_str(&payload).expect("valid load JSON");
        assert_eq!(v["type"], "LOAD");
        assert_eq!(v["media"]["metadata"]["metadataType"], 3);
        assert_eq!(v["media"]["metadata"]["title"], "Midnight City");
        assert_eq!(v["media"]["metadata"]["artist"], "M83");
        assert_eq!(v["media"]["metadata"]["images"][0]["url"], "https://i1.sndcdn.com/art.jpg");
    }
}
