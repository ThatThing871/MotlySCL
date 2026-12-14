// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! On-demand pure-Rust mDNS / DNS-SD scanner for `_googlecast._tcp.local`.
//!
//! Opens UDP sockets strictly for the duration of an explicit scan (up to 3.5s)
//! and drops all sockets immediately on completion or cancellation.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use tokio::net::UdpSocket;

use crate::cast::{is_safe_lan_ipv4, CastDevice, CastProtocol};

const MDNS_MCAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const MAX_MDNS_PACKET_BYTES: usize = 4096;
const MAX_DNS_PTR_JUMPS: usize = 16;
const MAX_RECORDS_PER_PACKET: usize = 64;
const MAX_DISCOVERED_DEVICES: usize = 32;
const GOOGLECAST_SERVICE_SUFFIX: &str = "._googlecast._tcp.local";
const GOOGLECAST_SERVICE_NAME: &str = "_googlecast._tcp.local";

const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_PTR: u16 = 12;
const DNS_TYPE_TXT: u16 = 16;
const DNS_TYPE_SRV: u16 = 33;

/// Builds a DNS-SD PTR query for `_googlecast._tcp.local` with the QU bit (`0x8000`)
/// set so speakers reply directly via unicast to our ephemeral UDP socket.
pub fn build_googlecast_ptr_query() -> Vec<u8> {
    let mut pkt = Vec::with_capacity(48);
    // Transaction ID = 0, Flags = 0 (Standard Query), QDCOUNT = 1, AN/NS/AR = 0
    pkt.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    for label in ["_googlecast", "_tcp", "local"] {
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0x00);
    pkt.extend_from_slice(&DNS_TYPE_PTR.to_be_bytes());
    // Class IN (0x0001) | QU unicast-response bit (0x8000)
    pkt.extend_from_slice(&0x8001u16.to_be_bytes());
    pkt
}

#[derive(Default)]
struct MdnsAccumulator {
    instances: Vec<String>,
    srv: HashMap<String, (String, u16)>,
    txt: HashMap<String, HashMap<String, String>>,
    a_records: HashMap<String, Ipv4Addr>,
    fallback_ips: HashMap<String, Ipv4Addr>,
}

fn read_u16_be(pkt: &[u8], pos: &mut usize) -> Result<u16, String> {
    let end = pos
        .checked_add(2)
        .filter(|&e| e <= pkt.len())
        .ok_or_else(|| "Truncated DNS u16".to_string())?;
    let val = u16::from_be_bytes([pkt[*pos], pkt[*pos + 1]]);
    *pos = end;
    Ok(val)
}

fn read_u32_be(pkt: &[u8], pos: &mut usize) -> Result<u32, String> {
    let end = pos
        .checked_add(4)
        .filter(|&e| e <= pkt.len())
        .ok_or_else(|| "Truncated DNS u32".to_string())?;
    let val = u32::from_be_bytes([pkt[*pos], pkt[*pos + 1], pkt[*pos + 2], pkt[*pos + 3]]);
    *pos = end;
    Ok(val)
}

/// Decodes a DNS domain name with strict compression pointer jump bounding.
fn read_dns_name(pkt: &[u8], pos: &mut usize) -> Result<String, String> {
    let mut cur = *pos;
    let mut jumped = false;
    let mut jumps = 0usize;
    let mut out = String::new();

    loop {
        let Some(&len) = pkt.get(cur) else {
            return Err("Unexpected EOF inside DNS name".to_string());
        };
        if len == 0 {
            if !jumped {
                *pos = cur + 1;
            }
            return Ok(out);
        }
        let tag = len & 0xC0;
        if tag == 0xC0 {
            let Some(&b2) = pkt.get(cur + 1) else {
                return Err("Truncated DNS compression pointer".to_string());
            };
            let ptr = ((usize::from(len & 0x3F)) << 8) | usize::from(b2);
            if ptr < 12 || ptr >= pkt.len() {
                return Err("Out-of-bounds DNS compression pointer".to_string());
            }
            jumps += 1;
            if jumps > MAX_DNS_PTR_JUMPS {
                return Err("DNS compression pointer loop detected".to_string());
            }
            if !jumped {
                *pos = cur + 2;
                jumped = true;
            }
            cur = ptr;
        } else if tag == 0 {
            let label_len = usize::from(len);
            let start = cur + 1;
            let end = start
                .checked_add(label_len)
                .filter(|&e| e <= pkt.len())
                .ok_or_else(|| "Truncated DNS label".to_string())?;
            if !out.is_empty() {
                out.push('.');
            }
            let label = String::from_utf8_lossy(&pkt[start..end]);
            out.push_str(&label);
            cur = end;
        } else {
            return Err("Unsupported DNS label type bits".to_string());
        }
    }
}

fn parse_txt_rdata(rdata: &[u8]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut i = 0usize;
    while i < rdata.len() {
        let len = usize::from(rdata[i]);
        i += 1;
        if len == 0 {
            continue;
        }
        let end = i.saturating_add(len).min(rdata.len());
        let entry = String::from_utf8_lossy(&rdata[i..end]);
        if let Some((k, v)) = entry.split_once('=') {
            map.insert(k.to_ascii_lowercase(), v.to_string());
        }
        i = end;
    }
    map
}

fn record_instance(acc: &mut MdnsAccumulator, name: &str) {
    if acc.instances.len() >= MAX_DISCOVERED_DEVICES * 2 {
        return;
    }
    let key = name.to_ascii_lowercase();
    if key.ends_with(GOOGLECAST_SERVICE_SUFFIX) && !acc.instances.iter().any(|s| s == &key) {
        acc.instances.push(key);
    }
}

/// Parses an mDNS packet into accumulated PTR / SRV / TXT / A records.
fn parse_mdns_packet(
    pkt: &[u8],
    sender_ip: Option<Ipv4Addr>,
    acc: &mut MdnsAccumulator,
) -> Result<(), String> {
    if pkt.len() < 12 || pkt.len() > MAX_MDNS_PACKET_BYTES {
        return Err("mDNS packet out of size bounds".to_string());
    }
    let mut pos = 2usize;
    let flags = read_u16_be(pkt, &mut pos)?;
    if (flags & 0x8000) == 0 {
        // Ignore queries; only process responses (QR=1).
        return Ok(());
    }
    let qdcount = usize::from(read_u16_be(pkt, &mut pos)?);
    let ancount = usize::from(read_u16_be(pkt, &mut pos)?);
    let nscount = usize::from(read_u16_be(pkt, &mut pos)?);
    let arcount = usize::from(read_u16_be(pkt, &mut pos)?);

    if qdcount > 16 {
        return Err("Excessive mDNS question count".to_string());
    }
    for _ in 0..qdcount {
        let _ = read_dns_name(pkt, &mut pos)?;
        pos = pos
            .checked_add(4)
            .filter(|&e| e <= pkt.len())
            .ok_or_else(|| "Truncated mDNS question".to_string())?;
    }

    let total_rr = ancount
        .saturating_add(nscount)
        .saturating_add(arcount)
        .min(MAX_RECORDS_PER_PACKET);

    for _ in 0..total_rr {
        if pos >= pkt.len() {
            break;
        }
        let name = read_dns_name(pkt, &mut pos)?;
        let rtype = read_u16_be(pkt, &mut pos)?;
        let _rclass = read_u16_be(pkt, &mut pos)?;
        let ttl = read_u32_be(pkt, &mut pos)?;
        let rdlen = usize::from(read_u16_be(pkt, &mut pos)?);
        let rdata_end = pos
            .checked_add(rdlen)
            .filter(|&e| e <= pkt.len())
            .ok_or_else(|| "Truncated mDNS RDATA".to_string())?;
        let rdata_start = pos;
        pos = rdata_end;

        if ttl == 0 {
            continue;
        }

        let name_lc = name.to_ascii_lowercase();
        match rtype {
            DNS_TYPE_PTR if rdlen >= 1 => {
                if name_lc == GOOGLECAST_SERVICE_NAME {
                    let mut p = rdata_start;
                    match read_dns_name(pkt, &mut p) {
                        Ok(target) if p <= rdata_end => {
                            record_instance(acc, &target);
                            if let Some(ip) = sender_ip.filter(|&ip| is_safe_lan_ipv4(ip)) {
                                let key = target.to_ascii_lowercase();
                                if acc.fallback_ips.len() < MAX_DISCOVERED_DEVICES * 4
                                    || acc.fallback_ips.contains_key(&key)
                                {
                                    acc.fallback_ips.entry(key).or_insert(ip);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            DNS_TYPE_SRV if rdlen >= 7 => {
                let mut p = rdata_start + 4; // skip priority + weight
                if let Ok(port) = read_u16_be(pkt, &mut p) {
                    match read_dns_name(pkt, &mut p) {
                        Ok(target_host) if p <= rdata_end => {
                            record_instance(acc, &name_lc);
                            if acc.srv.len() < MAX_DISCOVERED_DEVICES * 4
                                || acc.srv.contains_key(&name_lc)
                            {
                                acc.srv
                                    .insert(name_lc.clone(), (target_host.to_ascii_lowercase(), port));
                            }
                            if let Some(ip) = sender_ip.filter(|&ip| is_safe_lan_ipv4(ip)) {
                                if acc.fallback_ips.len() < MAX_DISCOVERED_DEVICES * 4
                                    || acc.fallback_ips.contains_key(&name_lc)
                                {
                                    acc.fallback_ips.entry(name_lc).or_insert(ip);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            DNS_TYPE_TXT => {
                let txt_map = parse_txt_rdata(&pkt[rdata_start..rdata_end]);
                if !txt_map.is_empty() {
                    record_instance(acc, &name_lc);
                    if acc.txt.len() < MAX_DISCOVERED_DEVICES * 4
                        || acc.txt.contains_key(&name_lc)
                    {
                        acc.txt.insert(name_lc, txt_map);
                    }
                }
            }
            DNS_TYPE_A if rdlen == 4 => {
                let ip = Ipv4Addr::new(
                    pkt[rdata_start],
                    pkt[rdata_start + 1],
                    pkt[rdata_start + 2],
                    pkt[rdata_start + 3],
                );
                if is_safe_lan_ipv4(ip)
                    && (acc.a_records.len() < MAX_DISCOVERED_DEVICES * 4
                        || acc.a_records.contains_key(&name_lc))
                {
                    acc.a_records.insert(name_lc, ip);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn assemble_devices(acc: &MdnsAccumulator) -> Vec<CastDevice> {
    let mut devices: Vec<CastDevice> = Vec::new();
    for inst in &acc.instances {
        if devices.len() >= MAX_DISCOVERED_DEVICES {
            break;
        }
        let Some((target_host, port)) = acc.srv.get(inst) else {
            continue;
        };
        if *port == 0 {
            continue;
        }
        let ip = acc
            .a_records
            .get(target_host)
            .copied()
            .or_else(|| acc.fallback_ips.get(inst).copied());
        let Some(ip) = ip.filter(|&addr| is_safe_lan_ipv4(addr)) else {
            continue;
        };

        let txt = acc.txt.get(inst);
        let friendly = txt
            .and_then(|m| m.get("fn"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                inst.strip_suffix(GOOGLECAST_SERVICE_SUFFIX)
                    .unwrap_or(inst)
                    .to_string()
            });
        let model = txt
            .and_then(|m| m.get("md"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let id = txt
            .and_then(|m| m.get("id"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("cast:{ip}:{port}"));

        if !devices
            .iter()
            .any(|d| d.protocol == CastProtocol::GoogleCast && (d.id == id || (d.ip == ip && d.port == *port)))
        {
            devices.push(CastDevice {
                id,
                name: friendly,
                model,
                ip,
                port: *port,
                protocol: CastProtocol::GoogleCast,
                av_transport_url: None,
                rendering_control_url: None,
            });
        }
    }
    devices
}

fn open_best_effort_multicast_listener() -> Option<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    sock.set_reuse_address(true).ok()?;
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT));
    sock.bind(&SockAddr::from(addr)).ok()?;
    sock.join_multicast_v4(&MDNS_MCAST_ADDR, &Ipv4Addr::UNSPECIFIED)
        .ok()?;
    sock.set_nonblocking(true).ok()?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).ok()
}

/// Runs an on-demand mDNS scan for Google Cast devices until `timeout` or `cancel`.
pub async fn discover_google_cast(cancel: Arc<AtomicBool>, timeout: Duration) -> Vec<CastDevice> {
    let Ok(unicast_sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return Vec::new();
    };
    let mcast_sock = open_best_effort_multicast_listener();

    let query = build_googlecast_ptr_query();
    let mcast_dest = SocketAddr::V4(SocketAddrV4::new(MDNS_MCAST_ADDR, MDNS_PORT));
    let _ = unicast_sock.send_to(&query, mcast_dest).await;
    if let Some(ref ms) = mcast_sock {
        let _ = ms.send_to(&query, mcast_dest).await;
    }

    let mut acc = MdnsAccumulator::default();
    let mut buf_u = [0u8; MAX_MDNS_PACKET_BYTES];
    let mut buf_m = [0u8; MAX_MDNS_PACKET_BYTES];
    let started = Instant::now();
    let mut sent_second = false;

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            break;
        }
        if !sent_second && elapsed >= Duration::from_millis(900) {
            sent_second = true;
            let _ = unicast_sock.send_to(&query, mcast_dest).await;
            if let Some(ref ms) = mcast_sock {
                let _ = ms.send_to(&query, mcast_dest).await;
            }
        }

        let remaining = timeout.saturating_sub(elapsed);
        let step_wait = remaining.min(Duration::from_millis(120));

        tokio::select! {
            res = unicast_sock.recv_from(&mut buf_u) => {
                if let Ok((n, src)) = res {
                    let src_ip = match src {
                        SocketAddr::V4(v4) => Some(*v4.ip()),
                        SocketAddr::V6(_) => None,
                    };
                    let _ = parse_mdns_packet(&buf_u[..n], src_ip, &mut acc);
                }
            }
            res = async {
                match mcast_sock {
                    Some(ref ms) => ms.recv_from(&mut buf_m).await,
                    None => std::future::pending().await,
                }
            } => {
                if let Ok((n, src)) = res {
                    let src_ip = match src {
                        SocketAddr::V4(v4) => Some(*v4.ip()),
                        SocketAddr::V6(_) => None,
                    };
                    let _ = parse_mdns_packet(&buf_m[..n], src_ip, &mut acc);
                }
            }
            _ = tokio::time::sleep(step_wait) => {}
        }
    }

    assemble_devices(&acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_dns_labels(out: &mut Vec<u8>, name: &str) {
        for part in name.split('.') {
            out.push(part.len() as u8);
            out.extend_from_slice(part.as_bytes());
        }
        out.push(0);
    }

    #[test]
    fn parses_synthetic_mdns_response_with_compressed_names() {
        let mut pkt = Vec::new();
        // Header: QR=1 (0x8400), QD=0, AN=1, NS=0, AR=3
        pkt.extend_from_slice(&[0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x03]);

        // Answer 1: PTR _googlecast._tcp.local -> LivingRoom._googlecast._tcp.local
        let svc_offset = pkt.len();
        push_dns_labels(&mut pkt, "_googlecast._tcp.local");
        pkt.extend_from_slice(&DNS_TYPE_PTR.to_be_bytes());
        pkt.extend_from_slice(&0x0001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let ptr_rdlen_idx = pkt.len();
        pkt.extend_from_slice(&[0, 0]);
        let inst_offset = pkt.len();
        pkt.push(10);
        pkt.extend_from_slice(b"LivingRoom");
        // Compress pointer to _googlecast._tcp.local
        pkt.extend_from_slice(&(0xC000u16 | (svc_offset as u16)).to_be_bytes());
        let ptr_rdlen = (pkt.len() - (ptr_rdlen_idx + 2)) as u16;
        pkt[ptr_rdlen_idx..ptr_rdlen_idx + 2].copy_from_slice(&ptr_rdlen.to_be_bytes());

        // Additional 1: SRV for LivingRoom._googlecast._tcp.local -> nest-audio.local:8009
        pkt.extend_from_slice(&(0xC000u16 | (inst_offset as u16)).to_be_bytes());
        pkt.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let srv_rdlen_idx = pkt.len();
        pkt.extend_from_slice(&[0, 0]);
        pkt.extend_from_slice(&[0, 0, 0, 0]); // prio, weight
        pkt.extend_from_slice(&8009u16.to_be_bytes());
        let host_offset = pkt.len();
        push_dns_labels(&mut pkt, "nest-audio.local");
        let srv_rdlen = (pkt.len() - (srv_rdlen_idx + 2)) as u16;
        pkt[srv_rdlen_idx..srv_rdlen_idx + 2].copy_from_slice(&srv_rdlen.to_be_bytes());

        // Additional 2: TXT for LivingRoom._googlecast._tcp.local
        pkt.extend_from_slice(&(0xC000u16 | (inst_offset as u16)).to_be_bytes());
        pkt.extend_from_slice(&DNS_TYPE_TXT.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let txt_items: [&[u8]; 3] = [b"fn=Living Room Nest", b"md=Nest Audio", b"id=uuid-1234"];
        let txt_rdlen: usize = txt_items.iter().map(|t| 1 + t.len()).sum();
        pkt.extend_from_slice(&(txt_rdlen as u16).to_be_bytes());
        for item in txt_items {
            pkt.push(item.len() as u8);
            pkt.extend_from_slice(item);
        }

        // Additional 3: A for nest-audio.local -> 192.168.1.55
        pkt.extend_from_slice(&(0xC000u16 | (host_offset as u16)).to_be_bytes());
        pkt.extend_from_slice(&DNS_TYPE_A.to_be_bytes());
        pkt.extend_from_slice(&0x8001u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        pkt.extend_from_slice(&4u16.to_be_bytes());
        pkt.extend_from_slice(&[192, 168, 1, 55]);

        let mut acc = MdnsAccumulator::default();
        parse_mdns_packet(&pkt, Some(Ipv4Addr::new(192, 168, 1, 55)), &mut acc)
            .expect("parse valid mDNS packet");
        let devs = assemble_devices(&acc);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "Living Room Nest");
        assert_eq!(devs[0].model.as_deref(), Some("Nest Audio"));
        assert_eq!(devs[0].id, "uuid-1234");
        assert_eq!(devs[0].ip, Ipv4Addr::new(192, 168, 1, 55));
        assert_eq!(devs[0].port, 8009);
        assert_eq!(devs[0].protocol, CastProtocol::GoogleCast);
    }

    #[test]
    fn rejects_cyclic_dns_pointer_and_non_lan_ips() {
        // Cyclic pointer at offset 12 pointing back to offset 12
        let mut bad_pkt = vec![0x00, 0x00, 0x84, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        bad_pkt.extend_from_slice(&[0xC0, 0x0C, 0x00, 0x0C, 0x00, 0x01]);
        let mut acc = MdnsAccumulator::default();
        assert!(parse_mdns_packet(&bad_pkt, None, &mut acc).is_err());

        // Public IP rejected even if A record exists
        acc.instances
            .push("evil._googlecast._tcp.local".to_string());
        acc.srv.insert(
            "evil._googlecast._tcp.local".to_string(),
            ("evil.local".to_string(), 8009),
        );
        acc.a_records
            .insert("evil.local".to_string(), Ipv4Addr::new(8, 8, 8, 8));
        assert!(assemble_devices(&acc).is_empty());
    }
}
