// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Wi-Fi speaker discovery and playback (Google Cast + DLNA/UPnP).
//!
//! Designed for strict zero-RAM idle footprint: no sockets, tasks, or buffers are
//! allocated until the user explicitly opens device discovery or starts casting.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

pub mod cast_proto;
pub mod dlna;
pub mod google_cast;
pub mod manager;
pub mod mdns;
pub mod relay;

pub use manager::CastManager;

/// Streaming protocol used by a discovered LAN speaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastProtocol {
    GoogleCast,
    Dlna,
}

impl CastProtocol {
    /// Short uppercase badge label shown in the device picker UI.
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::GoogleCast => "CAST",
            Self::Dlna => "DLNA",
        }
    }
}

/// A validated RFC1918 LAN speaker endpoint discovered via mDNS or SSDP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastDevice {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    pub ip: Ipv4Addr,
    pub port: u16,
    pub protocol: CastProtocol,
    pub av_transport_url: Option<String>,
    pub rendering_control_url: Option<String>,
}

/// Active connection status exposed to the UI and audio engine.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CastConnectionState {
    #[default]
    Disconnected,
    Connecting {
        device_name: String,
        protocol: CastProtocol,
    },
    Connected {
        device: CastDevice,
    },
}

/// Track metadata forwarded to Google Cast / DLNA DIDL-Lite receivers.
#[derive(Debug, Clone)]
pub struct CastTrackMeta {
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub duration_secs: f64,
}

/// MIME type, file extension, and DLNA profile string inferred from audio bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CastAudioFormat {
    pub content_type: &'static str,
    pub extension: &'static str,
    pub dlna_profile: &'static str,
}

const DLNA_MP3_PROFILE: &str =
    "DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
const DLNA_GENERIC_PROFILE: &str =
    "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";

/// Infers audio MIME type, relay extension, and DLNA profile from header bytes.
pub fn sniff_audio_format(prefix: &[u8]) -> CastAudioFormat {
    if prefix.starts_with(b"ID3") {
        return CastAudioFormat {
            content_type: "audio/mpeg",
            extension: "mp3",
            dlna_profile: DLNA_MP3_PROFILE,
        };
    }
    if prefix.get(4..8) == Some(b"ftyp") {
        return CastAudioFormat {
            content_type: "audio/mp4",
            extension: "m4a",
            dlna_profile: DLNA_GENERIC_PROFILE,
        };
    }
    if prefix.starts_with(b"OggS") {
        return CastAudioFormat {
            content_type: "audio/ogg",
            extension: "ogg",
            dlna_profile: DLNA_GENERIC_PROFILE,
        };
    }
    if prefix.len() >= 2 && prefix[0] == 0xFF {
        if (prefix[1] & 0xF6) == 0xF0 {
            return CastAudioFormat {
                content_type: "audio/aac",
                extension: "aac",
                dlna_profile: DLNA_GENERIC_PROFILE,
            };
        }
        if (prefix[1] & 0xE0) == 0xE0 {
            return CastAudioFormat {
                content_type: "audio/mpeg",
                extension: "mp3",
                dlna_profile: DLNA_MP3_PROFILE,
            };
        }
    }
    CastAudioFormat {
        content_type: "audio/mpeg",
        extension: "mp3",
        dlna_profile: DLNA_MP3_PROFILE,
    }
}

/// Returns `true` strictly for private RFC1918 LAN IPv4 addresses.
///
/// Rejects loopback (`127.0.0.0/8`), link-local / cloud metadata (`169.254.0.0/16`),
/// unspecified (`0.0.0.0`), multicast, and public internet addresses.
pub fn is_safe_lan_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

/// Resolves the outbound local LAN IPv4 address used to reach `target_ip:target_port`.
///
/// Uses a disconnected-at-wire UDP `connect` so no packet is transmitted while the
/// OS routing table chooses the right interface address.
pub fn local_ipv4_for_target(target_ip: Ipv4Addr, target_port: u16) -> Result<Ipv4Addr, String> {
    if !is_safe_lan_ipv4(target_ip) {
        return Err(format!("Refusing non-LAN speaker address: {target_ip}"));
    }
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|e| format!("Failed to bind local route probe socket: {e}"))?;
    sock.connect(SocketAddr::from((target_ip, target_port)))
        .map_err(|e| format!("Failed to probe route to {target_ip}:{target_port}: {e}"))?;
    match sock
        .local_addr()
        .map_err(|e| format!("Failed to read local interface address: {e}"))?
    {
        SocketAddr::V4(v4) => {
            let ip = *v4.ip();
            if ip.is_unspecified() {
                Err("OS returned unspecified local IPv4 address".to_string())
            } else {
                Ok(ip)
            }
        }
        SocketAddr::V6(_) => Err("Unexpected IPv6 local socket address".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_lan_ipv4_accepts_rfc1918_and_rejects_others() {
        assert!(is_safe_lan_ipv4(Ipv4Addr::new(10, 0, 0, 1)));
        assert!(is_safe_lan_ipv4(Ipv4Addr::new(10, 255, 255, 254)));
        assert!(is_safe_lan_ipv4(Ipv4Addr::new(172, 16, 0, 1)));
        assert!(is_safe_lan_ipv4(Ipv4Addr::new(172, 31, 255, 254)));
        assert!(is_safe_lan_ipv4(Ipv4Addr::new(192, 168, 1, 42)));

        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(169, 254, 169, 254)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(0, 0, 0, 0)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(224, 0, 0, 251)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(172, 15, 255, 255)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(172, 32, 0, 1)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!is_safe_lan_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
    }

    #[test]
    fn sniff_audio_format_detects_supported_containers() {
        let id3 = sniff_audio_format(b"ID3\x04\x00\x00\x00\x00\x00\x10");
        assert_eq!(id3.content_type, "audio/mpeg");
        assert_eq!(id3.extension, "mp3");

        let mp3_sync = sniff_audio_format(&[0xFF, 0xFB, 0x90, 0x00]);
        assert_eq!(mp3_sync.content_type, "audio/mpeg");
        assert_eq!(mp3_sync.extension, "mp3");

        let adts_aac = sniff_audio_format(&[0xFF, 0xF1, 0x50, 0x80]);
        assert_eq!(adts_aac.content_type, "audio/aac");
        assert_eq!(adts_aac.extension, "aac");

        let mp4 = sniff_audio_format(b"\x00\x00\x00\x18ftypmp42");
        assert_eq!(mp4.content_type, "audio/mp4");
        assert_eq!(mp4.extension, "m4a");

        let ogg = sniff_audio_format(b"OggS\x00\x02\x00\x00");
        assert_eq!(ogg.content_type, "audio/ogg");
        assert_eq!(ogg.extension, "ogg");
    }
}
