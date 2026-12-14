// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! On-demand SSDP discovery and UPnP AVTransport / RenderingControl SOAP client.
//!
//! Strictly validates RFC1918 LAN IPv4 addresses, disables HTTP redirects, enforces
//! same-origin `(http, ip, port)` for UPnP `controlURL`s, and caps XML fetches at 128 KiB.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::net::UdpSocket;
use url::Url;

use crate::cast::{is_safe_lan_ipv4, CastAudioFormat, CastDevice, CastProtocol, CastTrackMeta};

const SSDP_MCAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SSDP_PORT: u16 = 1900;
const MAX_SSDP_PACKET_BYTES: usize = 4096;
const MAX_DLNA_LOCATIONS: usize = 32;
const MAX_DLNA_XML_BYTES: usize = 128 * 1024;
const MAX_SOAP_RESP_BYTES: usize = 64 * 1024;

const SERVICE_AV_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
const SERVICE_RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

/// Transport state reported by UPnP `GetTransportInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DlnaTransportState {
    Playing,
    Paused,
    Transitioning,
    Stopped,
    NoMedia,
    Unknown,
}

/// Position and duration reported by UPnP `GetPositionInfo`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DlnaPositionInfo {
    pub rel_time_secs: f64,
    pub duration_secs: Option<f64>,
}

/// Builds a no-redirect HTTP client strictly for local LAN UPnP XML & SOAP requests.
pub fn build_lan_http_client() -> Result<Client, String> {
    Client::builder()
        .no_proxy()
        .tls_built_in_root_certs(false)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .connect_timeout(Duration::from_secs(3))
        .pool_max_idle_per_host(1)
        .build()
        .map_err(|e| format!("Failed to build DLNA HTTP client: {e}"))
}

/// Validates that `raw` is a plain `http://` URL pointing directly to an RFC1918 IPv4 LAN host.
pub fn validate_lan_http_url(raw: &str) -> Result<(Url, Ipv4Addr, u16), String> {
    let url = Url::parse(raw.trim()).map_err(|e| format!("Invalid DLNA URL: {e}"))?;
    if url.scheme() != "http" {
        return Err("DLNA URL must use http://".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("DLNA URL must not contain userinfo".to_string());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "DLNA URL missing host".to_string())?;
    let ip: Ipv4Addr = host
        .parse()
        .map_err(|_| format!("DLNA URL host must be an IPv4 address: {host}"))?;
    if !is_safe_lan_ipv4(ip) {
        return Err(format!("Refusing non-LAN DLNA IPv4 address: {ip}"));
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if port == 0 {
        return Err("DLNA URL port cannot be 0".to_string());
    }
    Ok((url, ip, port))
}

fn resolve_same_origin_url(base: &Url, base_ip: Ipv4Addr, base_port: u16, raw_ref: &str) -> Option<String> {
    let trimmed = raw_ref.trim();
    if trimmed.is_empty() {
        return None;
    }
    let resolved = base.join(trimmed).ok()?;
    let (checked, ip, port) = validate_lan_http_url(resolved.as_str()).ok()?;
    if ip == base_ip && port == base_port {
        Some(checked.to_string())
    } else {
        None
    }
}

/// Extracts a safe `LOCATION` header URL from an SSDP `M-SEARCH` reply.
pub fn extract_ssdp_location(packet: &str) -> Option<String> {
    for line in packet.lines() {
        if let Some((key, val)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case("location") {
                let loc = val.trim();
                if validate_lan_http_url(loc).is_ok() {
                    return Some(loc.to_string());
                }
            }
        }
    }
    None
}

fn unescape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            let entity = &after[1..semi];
            let decoded = match entity {
                "amp" => Some("&"),
                "lt" => Some("<"),
                "gt" => Some(">"),
                "quot" => Some("\""),
                "apos" => Some("'"),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push_str(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[amp + 1..];
    }
    out.push_str(rest);
    out
}

/// Escapes XML special characters so arbitrary metadata never breaks SOAP / DIDL-Lite payloads.
pub fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\t' && c != '\n' && c != '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn tag_matches_local_name(tag_inner: &str, local_name: &str) -> bool {
    let name = tag_inner
        .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("");
    let local = name.rsplit_once(':').map_or(name, |(_, l)| l);
    local.eq_ignore_ascii_case(local_name)
}

/// Extracts the inner text of the first XML element matching `local_name` (namespace-agnostic).
pub fn extract_xml_tag(xml: &str, local_name: &str) -> Option<String> {
    let mut idx = 0usize;
    while let Some(open_rel) = xml[idx..].find('<') {
        let open_pos = idx + open_rel;
        let after_lt = &xml[open_pos + 1..];
        if after_lt.starts_with('/') || after_lt.starts_with('!') || after_lt.starts_with('?') {
            idx = open_pos + 1;
            continue;
        }
        let Some(gt_rel) = after_lt.find('>') else {
            break;
        };
        let tag_header = &after_lt[..gt_rel];
        if tag_header.ends_with('/') {
            idx = open_pos + 1 + gt_rel + 1;
            continue;
        }
        if tag_matches_local_name(tag_header, local_name) {
            let content_start = open_pos + 1 + gt_rel + 1;
            // Find matching closing tag </...local_name>
            let mut scan = content_start;
            while let Some(close_rel) = xml[scan..].find("</") {
                let close_pos = scan + close_rel;
                let after_close = &xml[close_pos + 2..];
                if let Some(close_gt) = after_close.find('>') {
                    let close_name = after_close[..close_gt].trim();
                    if tag_matches_local_name(close_name, local_name) {
                        return Some(unescape_xml(xml[content_start..close_pos].trim()));
                    }
                    scan = close_pos + 2 + close_gt + 1;
                } else {
                    break;
                }
            }
            return None;
        }
        idx = open_pos + 1 + gt_rel + 1;
    }
    None
}

fn iter_service_blocks(xml: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(start_rel) = lower[pos..].find("<service") {
        let start = pos + start_rel;
        let Some(next_char) = lower.as_bytes().get(start + 8).copied() else {
            break;
        };
        if !matches!(next_char, b'>' | b' ' | b'\t' | b'\r' | b'\n') {
            pos = start + 8;
            continue;
        }
        let Some(end_rel) = lower[start..].find("</service>") else {
            break;
        };
        let end = start + end_rel + "</service>".len();
        blocks.push(&xml[start..end]);
        pos = end;
    }
    blocks
}

/// Parses a UPnP device description XML document into a validated `CastDevice`.
pub fn parse_dlna_description(location: &str, xml: &str) -> Option<CastDevice> {
    let (loc_url, ip, port) = validate_lan_http_url(location).ok()?;

    let origin_url = extract_xml_tag(xml, "URLBase")
        .and_then(|ub| {
            let (u, u_ip, u_port) = validate_lan_http_url(&ub).ok()?;
            (u_ip == ip && u_port == port).then_some(u)
        })
        .unwrap_or(loc_url);

    let mut av_transport_url = None;
    let mut rendering_control_url = None;

    for svc in iter_service_blocks(xml) {
        let Some(svc_type) = extract_xml_tag(svc, "serviceType") else {
            continue;
        };
        let Some(ctrl) = extract_xml_tag(svc, "controlURL") else {
            continue;
        };
        if svc_type.starts_with("urn:schemas-upnp-org:service:AVTransport:") && av_transport_url.is_none()
        {
            av_transport_url = resolve_same_origin_url(&origin_url, ip, port, &ctrl);
        } else if svc_type.starts_with("urn:schemas-upnp-org:service:RenderingControl:")
            && rendering_control_url.is_none()
        {
            rendering_control_url = resolve_same_origin_url(&origin_url, ip, port, &ctrl);
        }
    }

    let av_transport_url = av_transport_url?;
    let name = extract_xml_tag(xml, "friendlyName")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("DLNA Speaker ({ip})"));
    let model = extract_xml_tag(xml, "modelName")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let id = extract_xml_tag(xml, "UDN")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("dlna:{ip}:{port}"));

    Some(CastDevice {
        id,
        name,
        model,
        ip,
        port,
        protocol: CastProtocol::Dlna,
        av_transport_url: Some(av_transport_url),
        rendering_control_url,
    })
}

async fn read_capped_text(resp: reqwest::Response, max_bytes: usize) -> Result<String, String> {
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            return Err(format!("Response exceeded {max_bytes} byte cap"));
        }
    }
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("HTTP read error: {e}"))?;
        if out.len().saturating_add(bytes.len()) > max_bytes {
            return Err(format!("Response body exceeded {max_bytes} byte cap"));
        }
        out.extend_from_slice(&bytes);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn build_ssdp_msearch(st: &str) -> Vec<u8> {
    format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: {SSDP_MCAST_ADDR}:{SSDP_PORT}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\n\r\n"
    )
    .into_bytes()
}

/// Runs an on-demand SSDP scan for UPnP MediaRenderer devices until `timeout` or `cancel`.
pub async fn discover_dlna(
    http: &Client,
    cancel: Arc<AtomicBool>,
    timeout: Duration,
) -> Vec<CastDevice> {
    let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return Vec::new();
    };
    let dest = SocketAddr::V4(SocketAddrV4::new(SSDP_MCAST_ADDR, SSDP_PORT));
    let msg_renderer = build_ssdp_msearch("urn:schemas-upnp-org:device:MediaRenderer:1");
    let msg_av = build_ssdp_msearch(SERVICE_AV_TRANSPORT);

    let _ = sock.send_to(&msg_renderer, dest).await;
    let _ = sock.send_to(&msg_av, dest).await;

    let mut seen_locations = HashSet::new();
    let mut locations = Vec::new();
    let mut buf = [0u8; MAX_SSDP_PACKET_BYTES];
    let started = Instant::now();
    let mut sent_second = false;

    while !cancel.load(Ordering::Acquire) {
        let elapsed = started.elapsed();
        if elapsed >= timeout || locations.len() >= MAX_DLNA_LOCATIONS {
            break;
        }
        if !sent_second && elapsed >= Duration::from_millis(900) {
            sent_second = true;
            let _ = sock.send_to(&msg_renderer, dest).await;
            let _ = sock.send_to(&msg_av, dest).await;
        }
        let step_wait = timeout.saturating_sub(elapsed).min(Duration::from_millis(120));
        tokio::select! {
            res = sock.recv_from(&mut buf) => {
                if let Ok((n, SocketAddr::V4(src_v4))) = res {
                    if is_safe_lan_ipv4(*src_v4.ip()) {
                        let pkt_str = String::from_utf8_lossy(&buf[..n]);
                        if let Some(loc) = extract_ssdp_location(&pkt_str) {
                            if seen_locations.insert(loc.clone()) {
                                locations.push(loc);
                            }
                        }
                    }
                }
            }
            _ = tokio::time::sleep(step_wait) => {}
        }
    }
    drop(sock);

    if cancel.load(Ordering::Acquire) || locations.is_empty() {
        return Vec::new();
    }

    let mut devices = Vec::new();
    for loc in locations {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let Ok(resp) = http.get(&loc).timeout(Duration::from_secs(3)).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(xml) = read_capped_text(resp, MAX_DLNA_XML_BYTES).await else {
            continue;
        };
        if let Some(dev) = parse_dlna_description(&loc, &xml) {
            if !devices
                .iter()
                .any(|d: &CastDevice| d.id == dev.id || d.av_transport_url == dev.av_transport_url)
            {
                devices.push(dev);
            }
        }
    }
    devices
}

/// Formats seconds into `HH:MM:SS` for UPnP `Seek` and DIDL-Lite metadata.
pub fn format_hms(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Parses `HH:MM:SS` or `H:MM:SS.fff` duration/position strings returned by UPnP `GetPositionInfo`.
pub fn parse_hms(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NOT_IMPLEMENTED") {
        return None;
    }
    let mut parts = trimmed.split(':');
    let h: f64 = parts.next()?.trim().parse().ok()?;
    let m: f64 = parts.next()?.trim().parse().ok()?;
    let sec_str = parts.next()?.trim();
    if parts.next().is_some() {
        return None;
    }
    let sec: f64 = sec_str.parse().ok()?;
    if !h.is_finite() || !m.is_finite() || !sec.is_finite() {
        return None;
    }
    Some((h * 3600.0 + m * 60.0 + sec).max(0.0))
}

/// Builds XML-escaped DIDL-Lite metadata for UPnP `SetAVTransportURI`.
pub fn build_didl_metadata(
    meta: &CastTrackMeta,
    media_url: &str,
    format: CastAudioFormat,
) -> String {
    let title = escape_xml(&meta.title);
    let artist = escape_xml(&meta.artist);
    let url = escape_xml(media_url);
    let art_tag = meta
        .artwork_url
        .as_deref()
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(|u| format!("<upnp:albumArtURI>{}</upnp:albumArtURI>", escape_xml(u)))
        .unwrap_or_default();
    let dur_attr = if meta.duration_secs > 1.0 {
        format!(" duration=\"{}\"", format_hms(meta.duration_secs))
    } else {
        String::new()
    };
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" \
xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">\
<item id=\"0\" parentID=\"-1\" restricted=\"1\">\
<dc:title>{title}</dc:title>\
<upnp:artist>{artist}</upnp:artist>\
{art_tag}\
<upnp:class>object.item.audioItem.musicTrack</upnp:class>\
<res protocolInfo=\"http-get:*:{}:{}\"{dur_attr}>{url}</res>\
</item>\
</DIDL-Lite>",
        format.content_type, format.dlna_profile
    )
}

/// Parses UPnP `GetTransportInfo` response XML into `DlnaTransportState`.
pub fn parse_transport_state_xml(xml: &str) -> DlnaTransportState {
    match extract_xml_tag(xml, "CurrentTransportState")
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "PLAYING" => DlnaTransportState::Playing,
        "PAUSED_PLAYBACK" | "PAUSED_RECORDING" => DlnaTransportState::Paused,
        "TRANSITIONING" => DlnaTransportState::Transitioning,
        "STOPPED" => DlnaTransportState::Stopped,
        "NO_MEDIA_PRESENT" => DlnaTransportState::NoMedia,
        _ => DlnaTransportState::Unknown,
    }
}

/// Parses UPnP `GetPositionInfo` response XML into `DlnaPositionInfo`.
pub fn parse_position_info_xml(xml: &str) -> Option<DlnaPositionInfo> {
    let rel = extract_xml_tag(xml, "RelTime").and_then(|s| parse_hms(&s))?;
    let dur = extract_xml_tag(xml, "TrackDuration").and_then(|s| parse_hms(&s));
    Some(DlnaPositionInfo {
        rel_time_secs: rel,
        duration_secs: dur,
    })
}

async fn send_soap_action(
    http: &Client,
    control_url: &str,
    service_urn: &str,
    action: &str,
    body_xml: &str,
) -> Result<String, String> {
    let _ = validate_lan_http_url(control_url)?;
    let envelope = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
<s:Body>\
<u:{action} xmlns:u=\"{service_urn}\">{body_xml}</u:{action}>\
</s:Body>\
</s:Envelope>"
    );
    let resp = http
        .post(control_url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{service_urn}#{action}\""))
        .body(envelope)
        .send()
        .await
        .map_err(|e| format!("DLNA {action} request error: {e}"))?;
    let status = resp.status();
    let text = read_capped_text(resp, MAX_SOAP_RESP_BYTES).await?;
    if !status.is_success() {
        return Err(format!("DLNA {action} failed with HTTP {status}"));
    }
    Ok(text)
}

/// Stateless UPnP SOAP controller for a validated DLNA MediaRenderer.
#[derive(Clone)]
pub struct DlnaClient {
    http: Client,
    av_transport_url: String,
    rendering_control_url: Option<String>,
}

impl DlnaClient {
    pub fn new(device: &CastDevice, http: Client) -> Result<Self, String> {
        let av_url = device
            .av_transport_url
            .as_deref()
            .ok_or_else(|| "DLNA device missing AVTransport controlURL".to_string())?;
        let _ = validate_lan_http_url(av_url)?;
        if let Some(ref rc) = device.rendering_control_url {
            let _ = validate_lan_http_url(rc)?;
        }
        Ok(Self {
            http,
            av_transport_url: av_url.to_string(),
            rendering_control_url: device.rendering_control_url.clone(),
        })
    }

    pub async fn set_av_transport_uri(
        &self,
        media_url: &str,
        meta: &CastTrackMeta,
        format: CastAudioFormat,
    ) -> Result<(), String> {
        let didl = build_didl_metadata(meta, media_url, format);
        let body = format!(
            "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI><CurrentURIMetaData>{}</CurrentURIMetaData>",
            escape_xml(media_url),
            escape_xml(&didl)
        );
        let _ = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "SetAVTransportURI",
            &body,
        )
        .await?;
        Ok(())
    }

    pub async fn play(&self) -> Result<(), String> {
        let _ = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "Play",
            "<InstanceID>0</InstanceID><Speed>1</Speed>",
        )
        .await?;
        Ok(())
    }

    pub async fn pause(&self) -> Result<(), String> {
        let _ = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "Pause",
            "<InstanceID>0</InstanceID>",
        )
        .await?;
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let _ = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "Stop",
            "<InstanceID>0</InstanceID>",
        )
        .await?;
        Ok(())
    }

    pub async fn seek(&self, secs: f64) -> Result<(), String> {
        let target = format_hms(secs);
        let body = format!(
            "<InstanceID>0</InstanceID><Unit>REL_TIME</Unit><Target>{target}</Target>"
        );
        let _ = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "Seek",
            &body,
        )
        .await?;
        Ok(())
    }

    pub async fn set_volume(&self, vol: f32) -> Result<(), String> {
        let Some(ref rc_url) = self.rendering_control_url else {
            return Ok(());
        };
        let pct = (vol.clamp(0.0, 1.0) * 100.0).round() as u32;
        let body = format!(
            "<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredVolume>{pct}</DesiredVolume>"
        );
        let _ = send_soap_action(
            &self.http,
            rc_url,
            SERVICE_RENDERING_CONTROL,
            "SetVolume",
            &body,
        )
        .await?;
        Ok(())
    }

    pub async fn get_transport_info(&self) -> Result<DlnaTransportState, String> {
        let xml = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "GetTransportInfo",
            "<InstanceID>0</InstanceID>",
        )
        .await?;
        Ok(parse_transport_state_xml(&xml))
    }

    pub async fn get_position_info(&self) -> Result<Option<DlnaPositionInfo>, String> {
        let xml = send_soap_action(
            &self.http,
            &self.av_transport_url,
            SERVICE_AV_TRANSPORT,
            "GetPositionInfo",
            "<InstanceID>0</InstanceID>",
        )
        .await?;
        Ok(parse_position_info_xml(&xml))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssdp_location_enforces_safe_lan_http() {
        let ok_pkt = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLocation: http://192.168.1.44:1400/xml/device_description.xml\r\n\r\n";
        assert_eq!(
            extract_ssdp_location(ok_pkt).as_deref(),
            Some("http://192.168.1.44:1400/xml/device_description.xml")
        );

        let metadata_pkt = "HTTP/1.1 200 OK\r\nLOCATION: http://169.254.169.254/latest/meta-data/\r\n\r\n";
        assert_eq!(extract_ssdp_location(metadata_pkt), None);

        let loopback_pkt = "HTTP/1.1 200 OK\r\nLOCATION: http://127.0.0.1:8080/desc.xml\r\n\r\n";
        assert_eq!(extract_ssdp_location(loopback_pkt), None);

        let https_pkt = "HTTP/1.1 200 OK\r\nLOCATION: https://evil.example.com/desc.xml\r\n\r\n";
        assert_eq!(extract_ssdp_location(https_pkt), None);
    }

    #[test]
    fn parses_dlna_description_and_rejects_cross_origin_control_url() {
        let xml = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <device>
    <friendlyName>Living Room &amp; Den</friendlyName>
    <modelName>Sonos One</modelName>
    <UDN>uuid:RINCON_12345</UDN>
    <serviceList>
      <service>
        <serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
        <controlURL>/MediaRenderer/AVTransport/Control</controlURL>
      </service>
      <service>
        <serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType>
        <controlURL>http://10.0.0.99:9000/evil</controlURL>
      </service>
    </serviceList>
  </device>
</root>"#;

        let dev = parse_dlna_description("http://192.168.1.77:1400/desc.xml", xml)
            .expect("parse valid DLNA description");
        assert_eq!(dev.name, "Living Room & Den");
        assert_eq!(dev.model.as_deref(), Some("Sonos One"));
        assert_eq!(dev.id, "uuid:RINCON_12345");
        assert_eq!(
            dev.av_transport_url.as_deref(),
            Some("http://192.168.1.77:1400/MediaRenderer/AVTransport/Control")
        );
        // Cross-origin RenderingControl controlURL must be dropped!
        assert_eq!(dev.rendering_control_url, None);
    }

    #[test]
    fn didl_xml_escape_and_soap_parsers_work() {
        let meta = CastTrackMeta {
            title: "Song <Remix> & \"Dub\"".to_string(),
            artist: "DJ 'Test'".to_string(),
            artwork_url: Some("https://i1.sndcdn.com/art.jpg?a=1&b=2".to_string()),
            duration_secs: 195.0,
        };
        let fmt = crate::cast::sniff_audio_format(b"ID3");
        let didl = build_didl_metadata(&meta, "http://192.168.1.2:4555/s/tok/1/99.mp3", fmt);
        assert!(didl.contains("Song &lt;Remix&gt; &amp; &quot;Dub&quot;"));
        assert!(didl.contains("DJ &apos;Test&apos;"));
        assert!(didl.contains("duration=\"00:03:15\""));

        let pos_xml = r#"<s:Envelope><s:Body><u:GetPositionInfoResponse>
            <TrackDuration>0:03:15</TrackDuration>
            <RelTime>00:01:02.5</RelTime>
        </u:GetPositionInfoResponse></s:Body></s:Envelope>"#;
        let info = parse_position_info_xml(pos_xml).expect("parse GetPositionInfo");
        assert!((info.rel_time_secs - 62.5).abs() < 0.01);
        assert!((info.duration_secs.unwrap() - 195.0).abs() < 0.01);

        let st_xml = r#"<CurrentTransportState>PAUSED_PLAYBACK</CurrentTransportState>"#;
        assert_eq!(parse_transport_state_xml(st_xml), DlnaTransportState::Paused);
    }
}
