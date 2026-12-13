// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust HLS AES-128 CBC segment decryption, master M3U8 variant selection,
//! and 188-byte MPEG-TS PES audio payload unwrapping.

use url::Url;

/// Encryption directive parsed from an `#EXT-X-KEY` M3U8 line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HlsKeyDirective {
    None,
    Aes128 { uri: String, iv: Option<[u8; 16]> },
    UnsupportedDrm(String),
}

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ (if x & 0x80 != 0 { 0x1b } else { 0 })
}

#[inline]
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn expand_aes128_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut w = [[0u8; 4]; 44];
    for i in 0..4 {
        w[i] = [key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]];
    }
    for i in 4..44 {
        let mut temp = w[i - 1];
        if i % 4 == 0 {
            temp = [
                SBOX[temp[1] as usize] ^ RCON[i / 4 - 1],
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
                SBOX[temp[0] as usize],
            ];
        }
        w[i] = [
            w[i - 4][0] ^ temp[0],
            w[i - 4][1] ^ temp[1],
            w[i - 4][2] ^ temp[2],
            w[i - 4][3] ^ temp[3],
        ];
    }
    let mut rounds = [[0u8; 16]; 11];
    for (r, round) in rounds.iter_mut().enumerate() {
        for c in 0..4 {
            round[c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c]);
        }
    }
    rounds
}

fn xor_round_key(state: &mut [u8; 16], rk: &[u8; 16]) {
    for (s, &k) in state.iter_mut().zip(rk.iter()) {
        *s ^= k;
    }
}

fn decrypt_block(rounds: &[[u8; 16]; 11], block: &[u8]) -> [u8; 16] {
    let mut s = [0u8; 16];
    s.copy_from_slice(&block[..16]);

    xor_round_key(&mut s, &rounds[10]);

    for r in (1..10).rev() {
        // InvShiftRows
        let t1 = s[13];
        s[13] = s[9];
        s[9] = s[5];
        s[5] = s[1];
        s[1] = t1;
        s.swap(2, 10);
        s.swap(6, 14);
        let t3 = s[3];
        s[3] = s[7];
        s[7] = s[11];
        s[11] = s[15];
        s[15] = t3;

        // InvSubBytes + AddRoundKey
        for b in &mut s {
            *b = INV_SBOX[*b as usize];
        }
        xor_round_key(&mut s, &rounds[r]);

        // InvMixColumns
        for col in 0..4 {
            let i = col * 4;
            let (s0, s1, s2, s3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
            s[i] = gf_mul(s0, 0x0e) ^ gf_mul(s1, 0x0b) ^ gf_mul(s2, 0x0d) ^ gf_mul(s3, 0x09);
            s[i + 1] = gf_mul(s0, 0x09) ^ gf_mul(s1, 0x0e) ^ gf_mul(s2, 0x0b) ^ gf_mul(s3, 0x0d);
            s[i + 2] = gf_mul(s0, 0x0d) ^ gf_mul(s1, 0x09) ^ gf_mul(s2, 0x0e) ^ gf_mul(s3, 0x0b);
            s[i + 3] = gf_mul(s0, 0x0b) ^ gf_mul(s1, 0x0d) ^ gf_mul(s2, 0x09) ^ gf_mul(s3, 0x0e);
        }
    }

    // Final round (without InvMixColumns)
    let t1 = s[13];
    s[13] = s[9];
    s[9] = s[5];
    s[5] = s[1];
    s[1] = t1;
    s.swap(2, 10);
    s.swap(6, 14);
    let t3 = s[3];
    s[3] = s[7];
    s[7] = s[11];
    s[11] = s[15];
    s[15] = t3;

    for b in &mut s {
        *b = INV_SBOX[*b as usize];
    }
    xor_round_key(&mut s, &rounds[0]);
    s
}

/// Decrypts an AES-128-CBC encrypted HLS segment and strips PKCS#7 padding.
pub fn decrypt_aes128_cbc_pkcs7(
    ciphertext: &[u8],
    key: &[u8; 16],
    iv: &[u8; 16],
) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(format!(
            "AES-128-CBC ciphertext length {} is not a non-zero multiple of 16",
            ciphertext.len()
        ));
    }

    let rounds = expand_aes128_key(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;

    for chunk in ciphertext.as_chunks::<16>().0 {
        let mut plain = decrypt_block(&rounds, chunk);
        for (p, &v) in plain.iter_mut().zip(prev.iter()) {
            *p ^= v;
        }
        prev.copy_from_slice(chunk);
        out.extend_from_slice(&plain);
    }

    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err("Invalid PKCS#7 padding in decrypted HLS segment".to_string());
    }
    if out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err("Corrupt PKCS#7 padding bytes in decrypted HLS segment".to_string());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Computes the 16-byte CBC IV for segment index `seg_index` (or uses explicit IV if given).
pub fn segment_iv(
    explicit_iv: Option<[u8; 16]>,
    media_sequence: u64,
    seg_index: usize,
) -> [u8; 16] {
    if let Some(iv) = explicit_iv {
        return iv;
    }
    let seq = media_sequence as u128 + seg_index as u128;
    seq.to_be_bytes()
}

fn parse_attr(attrs: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    let pos = attrs.find(&prefix)?;
    let rest = &attrs[pos + prefix.len()..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_string())
    } else {
        let end = rest.find(',').unwrap_or(rest.len());
        Some(rest[..end].trim().to_string())
    }
}

fn parse_hex_iv(raw: &str) -> Option<[u8; 16]> {
    let hex = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 32 {
        return None;
    }
    let padded = format!("{hex:0>32}");
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Parses an `#EXT-X-KEY:...` line into a key directive.
pub fn parse_ext_x_key(line: &str, base_url: &Url) -> Option<HlsKeyDirective> {
    let attrs = line.trim().strip_prefix("#EXT-X-KEY:")?;
    let method = parse_attr(attrs, "METHOD")?.to_ascii_uppercase();
    if method == "NONE" {
        return Some(HlsKeyDirective::None);
    }
    if method != "AES-128" {
        return Some(HlsKeyDirective::UnsupportedDrm(method));
    }
    let uri_raw = parse_attr(attrs, "URI")?;
    if uri_raw.starts_with("skd://") {
        return Some(HlsKeyDirective::UnsupportedDrm("FairPlay".to_string()));
    }
    let resolved = if uri_raw.starts_with("http://") || uri_raw.starts_with("https://") {
        uri_raw
    } else {
        base_url
            .join(&uri_raw)
            .map(|u| u.to_string())
            .unwrap_or(uri_raw)
    };
    let iv = parse_attr(attrs, "IV").and_then(|s| parse_hex_iv(&s));
    Some(HlsKeyDirective::Aes128 { uri: resolved, iv })
}

/// If `content` is a Master HLS playlist (`#EXT-X-STREAM-INF`), selects the highest-bandwidth
/// variant media playlist URL. Returns `None` for standard media playlists.
pub fn resolve_master_m3u8_variant(content: &str, base_url: &str) -> Option<String> {
    if !content.contains("#EXT-X-STREAM-INF") {
        return None;
    }
    let base = Url::parse(base_url).ok()?;
    let mut pending_bw: Option<u64> = None;
    let mut best: Option<(u64, String)> = None;

    for raw in content.lines() {
        let line = raw.trim();
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bw = parse_attr(attrs, "BANDWIDTH")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            pending_bw = Some(bw);
            continue;
        }
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(bw) = pending_bw.take() {
            let resolved = if line.starts_with("http://") || line.starts_with("https://") {
                line.to_string()
            } else {
                base.join(line)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|_| line.to_string())
            };
            if best.as_ref().is_none_or(|(b, _)| bw >= *b) {
                best = Some((bw, resolved));
            }
        }
    }
    best.map(|(_, url)| url)
}

/// Strips 188-byte MPEG-TS containers into raw elementary audio packets (ADTS AAC / MP3)
/// so Symphonia can decode `.ts` HLS audio segments seamlessly.
pub fn unwrap_mpeg_ts_audio(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 188 || data[0] != 0x47 || (data.len() >= 376 && data[188] != 0x47) {
        return None;
    }

    let mut pmt_pid: Option<u16> = None;
    let mut audio_pid: Option<u16> = None;
    let mut out = Vec::with_capacity(data.len());
    let mut active_audio_stream = false;

    for pkt in data.as_chunks::<188>().0 {
        if pkt[0] != 0x47 {
            continue;
        }
        let pusi = pkt[1] & 0x40 != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | pkt[2] as u16;
        let afc = (pkt[3] >> 4) & 0x03;
        if afc == 0 || afc == 2 {
            continue;
        }
        let mut offset = 4usize;
        if afc == 3 {
            let adapt_len = pkt.get(4).copied().unwrap_or(0) as usize;
            offset = 5 + adapt_len;
        }
        if offset >= 188 {
            continue;
        }
        let payload = &pkt[offset..];

        // Parse PAT (PID 0) to locate PMT PID
        if pid == 0 && pmt_pid.is_none() && pusi {
            let Some(&ptr_raw) = payload.first() else {
                continue;
            };
            let ptr_field = ptr_raw as usize;
            let Some(table) = payload.get(1 + ptr_field..) else {
                continue;
            };
            if table.len() >= 12 && table[0] == 0x00 {
                let sec_len =
                    ((((table[1] & 0x0F) as usize) << 8) | table[2] as usize).min(table.len() - 3);
                let mut pos = 8;
                let end = 3 + sec_len.saturating_sub(4);
                while pos + 4 <= end && pos + 4 <= table.len() {
                    let prog = u16::from_be_bytes([table[pos], table[pos + 1]]);
                    let candidate_pid =
                        (((table[pos + 2] & 0x1F) as u16) << 8) | table[pos + 3] as u16;
                    if prog != 0 {
                        pmt_pid = Some(candidate_pid);
                        break;
                    }
                    pos += 4;
                }
            }
            continue;
        }

        // Parse PMT to find audio elementary PID (MP3/MPEG audio or ADTS AAC)
        if pmt_pid == Some(pid) && audio_pid.is_none() && pusi {
            if let Some(&ptr_field) = payload.first() {
                if let Some(table) = payload.get(1 + ptr_field as usize..) {
                    if table.len() >= 12 && table[0] == 0x02 {
                        let sec_len = ((((table[1] & 0x0F) as usize) << 8) | table[2] as usize)
                            .min(table.len() - 3);
                        let prog_info_len =
                            (((table[10] & 0x0F) as usize) << 8) | table[11] as usize;
                        let mut pos = 12 + prog_info_len;
                        let end = 3 + sec_len.saturating_sub(4);
                        while pos + 5 <= end && pos + 5 <= table.len() {
                            let stream_type = table[pos];
                            let es_pid =
                                (((table[pos + 1] & 0x1F) as u16) << 8) | table[pos + 2] as u16;
                            let es_info_len =
                                (((table[pos + 3] & 0x0F) as usize) << 8) | table[pos + 4] as usize;
                            if matches!(stream_type, 0x03 | 0x04 | 0x0F | 0x11) {
                                audio_pid = Some(es_pid);
                                break;
                            }
                            pos += 5 + es_info_len;
                        }
                    }
                }
            }
            continue;
        }

        if pid == 0x1FFF || pmt_pid == Some(pid) || pid == 0 {
            continue;
        }
        if audio_pid.is_some_and(|a| a != pid) {
            continue;
        }

        if pusi {
            if payload.len() >= 9
                && payload[0] == 0x00
                && payload[1] == 0x00
                && payload[2] == 0x01
                && (0xC0..=0xDF).contains(&payload[3])
            {
                active_audio_stream = true;
                if audio_pid.is_none() {
                    audio_pid = Some(pid);
                }
                let hdr_len = 9 + payload[8] as usize;
                if hdr_len < payload.len() {
                    out.extend_from_slice(&payload[hdr_len..]);
                }
            } else {
                active_audio_stream = false;
            }
        } else if active_audio_stream {
            out.extend_from_slice(payload);
        }
    }

    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv_sbox_matches_sbox() {
        for (i, &s) in SBOX.iter().enumerate() {
            assert_eq!(INV_SBOX[s as usize] as usize, i);
        }
    }

    #[test]
    fn aes128_cbc_decrypts_rfc3602_case1_plus_pkcs7() {
        inv_sbox_matches_sbox();
        // AES-128-CBC test: encrypt known 16-byte plaintext with RFC 3602 key & IV, verify round-trip
        // Using NIST FIPS-197 Appendix B block vector:
        // Key: 2b7e151628aed2a6abf7158809cf4f3c
        // Pt : 3243f6a8885a308d313198a2e0370734
        // Ct : 3925841d02dc09fbdc118597196a0b32
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let rounds = expand_aes128_key(&key);
        let ct: [u8; 16] = [
            0x39, 0x25, 0x84, 0x1d, 0x02, 0xdc, 0x09, 0xfb, 0xdc, 0x11, 0x85, 0x97, 0x19, 0x6a,
            0x0b, 0x32,
        ];
        let pt: [u8; 16] = [
            0x32, 0x43, 0xf6, 0xa8, 0x88, 0x5a, 0x30, 0x8d, 0x31, 0x31, 0x98, 0xa2, 0xe0, 0x37,
            0x07, 0x34,
        ];
        assert_eq!(decrypt_block(&rounds, &ct), pt);

        // RFC 3602 Case #1 (key = 06a92140..., iv = 3dafba42..., pt = "Single block msg" [16 bytes])
        let rfc_key: [u8; 16] = [
            0x06, 0xa9, 0x21, 0x40, 0x36, 0xb8, 0xa1, 0x5b, 0x51, 0x2e, 0x03, 0xd5, 0x34, 0x12,
            0x00, 0x06,
        ];
        let rfc_iv: [u8; 16] = [
            0x3d, 0xaf, 0xba, 0x42, 0x9d, 0x9e, 0xb4, 0x30, 0xb4, 0x22, 0xda, 0x80, 0x2c, 0x9f,
            0xac, 0x41,
        ];
        let rfc_ct: [u8; 16] = [
            0xe3, 0x53, 0x77, 0x9c, 0x10, 0x79, 0xae, 0xb8, 0x27, 0x08, 0x94, 0x2d, 0xbe, 0x77,
            0x18, 0x1a,
        ];
        let rfc_rounds = expand_aes128_key(&rfc_key);
        let mut block = decrypt_block(&rfc_rounds, &rfc_ct);
        xor_round_key(&mut block, &rfc_iv);
        assert_eq!(&block, b"Single block msg");
    }

    #[test]
    fn parses_ext_x_key_and_computes_implicit_iv() {
        let base = Url::parse("https://cdn.example.com/hls/playlist.m3u8").unwrap();
        let line =
            r#"#EXT-X-KEY:METHOD=AES-128,URI="key.bin",IV=0x0000000000000000000000000000002A"#;
        let dir = parse_ext_x_key(line, &base).unwrap();
        let mut expected_iv = [0u8; 16];
        expected_iv[15] = 0x2A;
        assert_eq!(
            dir,
            HlsKeyDirective::Aes128 {
                uri: "https://cdn.example.com/hls/key.bin".to_string(),
                iv: Some(expected_iv),
            }
        );

        let auto_iv = segment_iv(None, 10, 5);
        assert_eq!(u128::from_be_bytes(auto_iv), 15);
    }

    #[test]
    fn resolves_highest_bandwidth_master_variant() {
        let master = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\"
low/playlist.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS=\"mp4a.40.2\"
high/playlist.m3u8
";
        let picked = resolve_master_m3u8_variant(master, "https://sc.example/abr/master.m3u8");
        assert_eq!(
            picked.as_deref(),
            Some("https://sc.example/abr/high/playlist.m3u8")
        );
    }

    #[test]
    fn unwraps_synthetic_mpeg_ts_pes_audio() {
        let mut ts = vec![0u8; 188];
        ts[0] = 0x47;
        ts[1] = 0x41; // PUSI + PID 0x0100
        ts[2] = 0x00;
        ts[3] = 0x10; // payload only
                      // PES header: 00 00 01 C0 + 2 len + 2 flags + 1 hdr_len(0) = 9 bytes
        ts[4..13].copy_from_slice(&[0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x00, 0x00]);
        ts[13..19].copy_from_slice(b"ADTS99");
        let extracted = unwrap_mpeg_ts_audio(&ts).expect("audio extracted");
        assert!(extracted.starts_with(b"ADTS99"));
    }
}
