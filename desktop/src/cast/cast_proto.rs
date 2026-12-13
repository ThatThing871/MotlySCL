// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Minimal pure-Rust protobuf wire encoder/decoder for CastV2 `CastMessage` frames.
//!
//! Avoids pulling `prost`/`protoc` into the build while enforcing a hard 256 KiB
//! frame size limit.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_CAST_FRAME_BYTES: usize = 256 * 1024;
pub const PROTOCOL_VERSION_CASTV2_1_0: u32 = 0;
pub const PAYLOAD_TYPE_STRING: u32 = 0;
#[cfg(test)]
pub const PAYLOAD_TYPE_BINARY: u32 = 1;

/// Wire representation of `extensions.api.cast_channel.CastMessage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastMessage {
    pub protocol_version: u32,
    pub source_id: String,
    pub destination_id: String,
    pub namespace: String,
    pub payload_type: u32,
    pub payload_utf8: Option<String>,
    pub payload_binary: Option<Vec<u8>>,
}

impl CastMessage {
    /// Builds a UTF-8 JSON CastV2 message with `CASTV2_1_0`.
    pub fn string(
        source_id: impl Into<String>,
        destination_id: impl Into<String>,
        namespace: impl Into<String>,
        payload: impl Into<String>,
    ) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION_CASTV2_1_0,
            source_id: source_id.into(),
            destination_id: destination_id.into(),
            namespace: namespace.into(),
            payload_type: PAYLOAD_TYPE_STRING,
            payload_utf8: Some(payload.into()),
            payload_binary: None,
        }
    }
}

fn push_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

fn push_tag(out: &mut Vec<u8>, field_num: u32, wire_type: u8) {
    push_varint(out, ((field_num as u64) << 3) | (wire_type as u64));
}

fn push_bytes(out: &mut Vec<u8>, field_num: u32, bytes: &[u8]) {
    push_tag(out, field_num, 2);
    push_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut val = 0u64;
    for shift_idx in 0..10 {
        let Some(&b) = buf.get(*pos) else {
            return Err("Unexpected EOF while reading protobuf varint".to_string());
        };
        *pos += 1;
        if shift_idx == 9 && b > 1 {
            return Err("Malformed 64-bit protobuf varint overflow".to_string());
        }
        val |= u64::from(b & 0x7F) << (shift_idx * 7);
        if (b & 0x80) == 0 {
            return Ok(val);
        }
    }
    Err("Protobuf varint exceeded 10 bytes".to_string())
}

fn read_len_delimited<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let len_u64 = read_varint(buf, pos)?;
    let len = usize::try_from(len_u64).map_err(|_| "Length-delimited field too large".to_string())?;
    let end = pos
        .checked_add(len)
        .filter(|&e| e <= buf.len())
        .ok_or_else(|| "Truncated length-delimited protobuf field".to_string())?;
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

fn skip_unknown_field(buf: &[u8], pos: &mut usize, wire_type: u8) -> Result<(), String> {
    match wire_type {
        0 => {
            let _ = read_varint(buf, pos)?;
            Ok(())
        }
        1 => {
            if buf.len().saturating_sub(*pos) < 8 {
                return Err("Truncated 64-bit fixed protobuf field".to_string());
            }
            *pos += 8;
            Ok(())
        }
        2 => {
            let _ = read_len_delimited(buf, pos)?;
            Ok(())
        }
        5 => {
            if buf.len().saturating_sub(*pos) < 4 {
                return Err("Truncated 32-bit fixed protobuf field".to_string());
            }
            *pos += 4;
            Ok(())
        }
        other => Err(format!("Unsupported protobuf wire type: {other}")),
    }
}

/// Encodes a `CastMessage` into protobuf wire bytes (without the 4-byte length prefix).
pub fn encode_cast_message(msg: &CastMessage) -> Vec<u8> {
    let payload_len = msg
        .payload_utf8
        .as_ref()
        .map_or(0, String::len)
        .saturating_add(msg.payload_binary.as_ref().map_or(0, Vec::len));
    let est = 16
        + msg.source_id.len()
        + msg.destination_id.len()
        + msg.namespace.len()
        + payload_len;
    let mut out = Vec::with_capacity(est);

    push_tag(&mut out, 1, 0);
    push_varint(&mut out, u64::from(msg.protocol_version));

    push_bytes(&mut out, 2, msg.source_id.as_bytes());
    push_bytes(&mut out, 3, msg.destination_id.as_bytes());
    push_bytes(&mut out, 4, msg.namespace.as_bytes());

    push_tag(&mut out, 5, 0);
    push_varint(&mut out, u64::from(msg.payload_type));

    if let Some(ref text) = msg.payload_utf8 {
        push_bytes(&mut out, 6, text.as_bytes());
    }
    if let Some(ref bin) = msg.payload_binary {
        push_bytes(&mut out, 7, bin);
    }
    out
}

/// Decodes a `CastMessage` from protobuf wire bytes.
pub fn decode_cast_message(buf: &[u8]) -> Result<CastMessage, String> {
    let mut pos = 0usize;
    let mut protocol_version = None;
    let mut source_id = None;
    let mut destination_id = None;
    let mut namespace = None;
    let mut payload_type = None;
    let mut payload_utf8 = None;
    let mut payload_binary = None;

    while pos < buf.len() {
        let tag = read_varint(buf, &mut pos)?;
        let field_num = u32::try_from(tag >> 3).map_err(|_| "Field number overflow".to_string())?;
        let wire_type = (tag & 0x07) as u8;
        if field_num == 0 {
            return Err("Invalid protobuf field number 0".to_string());
        }

        match (field_num, wire_type) {
            (1, 0) => {
                let v = read_varint(buf, &mut pos)?;
                protocol_version =
                    Some(u32::try_from(v).map_err(|_| "protocol_version out of range".to_string())?);
            }
            (2, 2) => {
                let b = read_len_delimited(buf, &mut pos)?;
                let s = std::str::from_utf8(b)
                    .map_err(|_| "source_id is not valid UTF-8".to_string())?;
                source_id = Some(s.to_string());
            }
            (3, 2) => {
                let b = read_len_delimited(buf, &mut pos)?;
                let s = std::str::from_utf8(b)
                    .map_err(|_| "destination_id is not valid UTF-8".to_string())?;
                destination_id = Some(s.to_string());
            }
            (4, 2) => {
                let b = read_len_delimited(buf, &mut pos)?;
                let s = std::str::from_utf8(b)
                    .map_err(|_| "namespace is not valid UTF-8".to_string())?;
                namespace = Some(s.to_string());
            }
            (5, 0) => {
                let v = read_varint(buf, &mut pos)?;
                payload_type =
                    Some(u32::try_from(v).map_err(|_| "payload_type out of range".to_string())?);
            }
            (6, 2) => {
                let b = read_len_delimited(buf, &mut pos)?;
                let s = std::str::from_utf8(b)
                    .map_err(|_| "payload_utf8 is not valid UTF-8".to_string())?;
                payload_utf8 = Some(s.to_string());
            }
            (7, 2) => {
                let b = read_len_delimited(buf, &mut pos)?;
                payload_binary = Some(b.to_vec());
            }
            _ => skip_unknown_field(buf, &mut pos, wire_type)?,
        }
    }

    Ok(CastMessage {
        protocol_version: protocol_version.unwrap_or(PROTOCOL_VERSION_CASTV2_1_0),
        source_id: source_id.ok_or_else(|| "Missing CastMessage.source_id".to_string())?,
        destination_id: destination_id
            .ok_or_else(|| "Missing CastMessage.destination_id".to_string())?,
        namespace: namespace.ok_or_else(|| "Missing CastMessage.namespace".to_string())?,
        payload_type: payload_type.unwrap_or(PAYLOAD_TYPE_STRING),
        payload_utf8,
        payload_binary,
    })
}

/// Writes a 4-byte big-endian length-prefixed CastV2 frame.
pub async fn write_cast_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &CastMessage,
) -> Result<(), String> {
    let body = encode_cast_message(msg);
    if body.len() > MAX_CAST_FRAME_BYTES {
        return Err(format!(
            "CastV2 outbound frame exceeds {MAX_CAST_FRAME_BYTES} bytes"
        ));
    }
    let len_be = (body.len() as u32).to_be_bytes();
    writer
        .write_all(&len_be)
        .await
        .map_err(|e| format!("CastV2 frame header write error: {e}"))?;
    writer
        .write_all(&body)
        .await
        .map_err(|e| format!("CastV2 frame body write error: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("CastV2 frame flush error: {e}"))?;
    Ok(())
}

/// Reads a 4-byte big-endian length-prefixed CastV2 frame capped at `MAX_CAST_FRAME_BYTES`.
#[allow(dead_code)]
pub async fn read_cast_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<CastMessage, String> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| format!("CastV2 frame length read error: {e}"))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CAST_FRAME_BYTES {
        return Err(format!("Invalid CastV2 frame length: {len}"));
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|e| format!("CastV2 frame body read error: {e}"))?;
    decode_cast_message(&body)
}

/// Cancel-safe buffered CastV2 frame reader safe to poll inside `tokio::select!`.
pub async fn read_cast_frame_buffered<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<CastMessage, String> {
    loop {
        if buf.len() >= 4 {
            let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if len == 0 || len > MAX_CAST_FRAME_BYTES {
                return Err(format!("Invalid CastV2 frame length: {len}"));
            }
            if buf.len() >= 4 + len {
                let msg = decode_cast_message(&buf[4..4 + len])?;
                buf.drain(..4 + len);
                return Ok(msg);
            }
        }
        let n = reader
            .read_buf(buf)
            .await
            .map_err(|e| format!("CastV2 frame read error: {e}"))?;
        if n == 0 {
            return Err("CastV2 stream closed".to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_message_string_and_binary_round_trip() {
        let s_msg = CastMessage::string(
            "sender-0",
            "receiver-0",
            "urn:x-cast:com.google.cast.tp.heartbeat",
            r#"{"type":"PING"}"#,
        );
        let encoded = encode_cast_message(&s_msg);
        let decoded = decode_cast_message(&encoded).expect("decode string cast message");
        assert_eq!(decoded, s_msg);

        let b_msg = CastMessage {
            protocol_version: PROTOCOL_VERSION_CASTV2_1_0,
            source_id: "sender-1".to_string(),
            destination_id: "transport-9".to_string(),
            namespace: "urn:x-cast:com.google.cast.media".to_string(),
            payload_type: PAYLOAD_TYPE_BINARY,
            payload_utf8: None,
            payload_binary: Some(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        };
        let encoded_bin = encode_cast_message(&b_msg);
        let decoded_bin = decode_cast_message(&encoded_bin).expect("decode binary cast message");
        assert_eq!(decoded_bin, b_msg);
    }

    #[test]
    fn decode_skips_unknown_wire_types_and_rejects_bad_varints() {
        let base = CastMessage::string("s", "d", "ns", "{}");
        let mut wire = encode_cast_message(&base);
        // Field 99 varint (wire 0)
        push_tag(&mut wire, 99, 0);
        push_varint(&mut wire, 42);
        // Field 100 fixed64 (wire 1)
        push_tag(&mut wire, 100, 1);
        wire.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        // Field 101 length-delimited (wire 2)
        push_bytes(&mut wire, 101, b"ignored");
        // Field 102 fixed32 (wire 5)
        push_tag(&mut wire, 102, 5);
        wire.extend_from_slice(&[9, 10, 11, 12]);

        let decoded = decode_cast_message(&wire).expect("decode with unknown fields");
        assert_eq!(decoded, base);

        // Truncated varint
        assert!(decode_cast_message(&[0x80]).is_err());
        // Oversized varint (> 10 bytes)
        assert!(decode_cast_message(&[0x80; 11]).is_err());
    }

    #[tokio::test]
    async fn frame_io_round_trip_and_rejects_oversized_frame() {
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        let msg = CastMessage::string("sender", "receiver", "ns", r#"{"type":"CONNECT"}"#);
        write_cast_frame(&mut tx, &msg)
            .await
            .expect("write frame");
        let got = read_cast_frame(&mut rx).await.expect("read frame");
        assert_eq!(got, msg);

        let (mut bad_tx, mut bad_rx) = tokio::io::duplex(64);
        let too_big = ((MAX_CAST_FRAME_BYTES as u32) + 1).to_be_bytes();
        bad_tx.write_all(&too_big).await.expect("write bad length");
        let err = read_cast_frame(&mut bad_rx)
            .await
            .expect_err("must reject oversized frame");
        assert!(err.contains("Invalid CastV2 frame length"));
    }
}
