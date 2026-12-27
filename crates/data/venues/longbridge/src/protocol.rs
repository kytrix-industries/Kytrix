use std::io::Read;

use bytes::{BufMut, Bytes, BytesMut};
use flate2::read::GzDecoder;
use market_model::{error::MarketError, venue::VenueId};
use prost::Message;
use smol_str::{SmolStr, format_smolstr};

pub const PACKET_TYPE_REQUEST: u8 = 1;
pub const PACKET_TYPE_RESPONSE: u8 = 2;
pub const PACKET_TYPE_PUSH: u8 = 3;
pub const FLAG_VERIFY: u8 = 0x10;
pub const FLAG_GZIP: u8 = 0x20;
pub const FLAG_RESERVED_MASK: u8 = 0xC0;
pub const MAX_BODY_BYTES: usize = 0x00FF_FFFF;

pub const VERIFY_TAIL_BYTES: usize = 24;
pub(crate) const DEFAULT_FRAME_TIMEOUT_MS: u16 = 30_000;

const REQ_HEADER_BYTES: usize = 11;
const RESP_HEADER_BYTES: usize = 10;
const PUSH_HEADER_BYTES: usize = 5;

#[derive(Debug, Eq, PartialEq)]
pub enum DecodedFrame {
    Request {
        cmd: u8,
        req_id: u32,
        timeout_ms: u16,
        body: Bytes,
    },
    Response {
        cmd: u8,
        req_id: u32,
        status: u8,
        body: Bytes,
    },
    Push {
        cmd: u8,
        body: Bytes,
    },
}

enum ParsedHeader {
    Request {
        cmd: u8,
        req_id: u32,
        timeout_ms: u16,
        body_start: usize,
        body_end: usize,
        is_gzip: bool,
    },
    Response {
        cmd: u8,
        req_id: u32,
        status: u8,
        body_start: usize,
        body_end: usize,
        is_gzip: bool,
    },
    Push {
        cmd: u8,
        body_start: usize,
        body_end: usize,
        is_gzip: bool,
    },
}

pub fn encode_request(
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    body: &[u8],
) -> Result<Bytes, MarketError> {
    encode_request_with_limit(cmd, req_id, timeout_ms, body, MAX_BODY_BYTES)
}

pub(crate) fn encode_request_with_limit(
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    body: &[u8],
    max_body_bytes: usize,
) -> Result<Bytes, MarketError> {
    let body_len = body.len();
    if body_len > max_body_bytes {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("longbridge request body exceeds max frame size"),
        });
    }
    let mut buf = BytesMut::with_capacity(REQ_HEADER_BYTES + body_len);
    write_request_header(&mut buf, cmd, req_id, timeout_ms, body_len);
    buf.extend_from_slice(body);
    Ok(buf.freeze())
}

pub fn encode_proto_request<M: Message>(
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    msg: &M,
) -> Result<Bytes, MarketError> {
    encode_proto_request_with_limit(cmd, req_id, timeout_ms, msg, MAX_BODY_BYTES)
}

pub(crate) fn encode_proto_request_with_limit<M: Message>(
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    msg: &M,
    max_body_bytes: usize,
) -> Result<Bytes, MarketError> {
    let body_len = msg.encoded_len();
    if body_len > max_body_bytes {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("longbridge request body exceeds max frame size"),
        });
    }
    let mut buf = BytesMut::with_capacity(REQ_HEADER_BYTES + body_len);
    write_request_header(&mut buf, cmd, req_id, timeout_ms, body_len);
    msg.encode(&mut buf)
        .expect("BytesMut has sufficient capacity for protobuf request");
    Ok(buf.freeze())
}

fn write_request_header(
    buf: &mut BytesMut,
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    body_len: usize,
) {
    buf.put_u8(PACKET_TYPE_REQUEST);
    buf.put_u8(cmd);
    buf.put_u32(req_id);
    buf.put_u16(timeout_ms);
    buf.put_u8(((body_len >> 16) & 0xFF) as u8);
    buf.put_u8(((body_len >> 8) & 0xFF) as u8);
    buf.put_u8((body_len & 0xFF) as u8);
}

pub fn decode_frame(raw: &[u8]) -> Result<DecodedFrame, MarketError> {
    decode_frame_with_limit(raw, MAX_BODY_BYTES)
}

pub(crate) fn decode_frame_with_limit(
    raw: &[u8],
    max_body_bytes: usize,
) -> Result<DecodedFrame, MarketError> {
    let mut inflate_buf = Vec::new();
    match parse_frame_header(raw)? {
        ParsedHeader::Request {
            cmd,
            req_id,
            timeout_ms,
            body_start,
            body_end,
            is_gzip,
        } => {
            let body = decode_body_slice(
                &raw[body_start..body_end],
                is_gzip,
                &mut inflate_buf,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Request {
                cmd,
                req_id,
                timeout_ms,
                body,
            })
        }
        ParsedHeader::Response {
            cmd,
            req_id,
            status,
            body_start,
            body_end,
            is_gzip,
        } => {
            let body = decode_body_slice(
                &raw[body_start..body_end],
                is_gzip,
                &mut inflate_buf,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Response {
                cmd,
                req_id,
                status,
                body,
            })
        }
        ParsedHeader::Push {
            cmd,
            body_start,
            body_end,
            is_gzip,
        } => {
            let body = decode_body_slice(
                &raw[body_start..body_end],
                is_gzip,
                &mut inflate_buf,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Push { cmd, body })
        }
    }
}

pub fn decode_frame_bytes(raw: Bytes) -> Result<DecodedFrame, MarketError> {
    let mut inflate_buf = Vec::new();
    decode_frame_bytes_into(raw, &mut inflate_buf, MAX_BODY_BYTES)
}

pub fn decode_frame_bytes_into(
    raw: Bytes,
    inflate_buf: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<DecodedFrame, MarketError> {
    match parse_frame_header(&raw)? {
        ParsedHeader::Request {
            cmd,
            req_id,
            timeout_ms,
            body_start,
            body_end,
            is_gzip,
        } => {
            let body = decode_body_bytes(
                raw,
                body_start,
                body_end,
                is_gzip,
                inflate_buf,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Request {
                cmd,
                req_id,
                timeout_ms,
                body,
            })
        }
        ParsedHeader::Response {
            cmd,
            req_id,
            status,
            body_start,
            body_end,
            is_gzip,
        } => {
            let body = decode_body_bytes(
                raw,
                body_start,
                body_end,
                is_gzip,
                inflate_buf,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Response {
                cmd,
                req_id,
                status,
                body,
            })
        }
        ParsedHeader::Push {
            cmd,
            body_start,
            body_end,
            is_gzip,
        } => {
            let body = decode_body_bytes(
                raw,
                body_start,
                body_end,
                is_gzip,
                inflate_buf,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Push { cmd, body })
        }
    }
}

fn parse_frame_header(raw: &[u8]) -> Result<ParsedHeader, MarketError> {
    if raw.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("empty longbridge binary frame"),
        });
    }
    let flags = raw[0];
    if (flags & FLAG_RESERVED_MASK) != 0 {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("invalid longbridge frame reserved flags"),
        });
    }
    let pkt_type = flags & 0x0F;
    let tail_len = if (flags & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let is_gzip = (flags & FLAG_GZIP) != 0;

    match pkt_type {
        PACKET_TYPE_REQUEST => {
            if raw.len() < REQ_HEADER_BYTES + tail_len {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("truncated longbridge request frame"),
                });
            }
            let cmd = raw[1];
            let req_id = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]);
            let timeout_ms = u16::from_be_bytes([raw[6], raw[7]]);
            let body_len = read_u24(raw[8], raw[9], raw[10]);
            if REQ_HEADER_BYTES + body_len + tail_len != raw.len() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("longbridge request frame length mismatch"),
                });
            }
            Ok(ParsedHeader::Request {
                cmd,
                req_id,
                timeout_ms,
                body_start: REQ_HEADER_BYTES,
                body_end: REQ_HEADER_BYTES + body_len,
                is_gzip,
            })
        }
        PACKET_TYPE_RESPONSE => {
            if raw.len() < RESP_HEADER_BYTES + tail_len {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("truncated longbridge response frame"),
                });
            }
            let cmd = raw[1];
            let req_id = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]);
            let status = raw[6];
            let body_len = read_u24(raw[7], raw[8], raw[9]);
            if RESP_HEADER_BYTES + body_len + tail_len != raw.len() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("longbridge response frame length mismatch"),
                });
            }
            Ok(ParsedHeader::Response {
                cmd,
                req_id,
                status,
                body_start: RESP_HEADER_BYTES,
                body_end: RESP_HEADER_BYTES + body_len,
                is_gzip,
            })
        }
        PACKET_TYPE_PUSH => {
            if raw.len() < PUSH_HEADER_BYTES + tail_len {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("truncated longbridge push frame"),
                });
            }
            let cmd = raw[1];
            let body_len = read_u24(raw[2], raw[3], raw[4]);
            if PUSH_HEADER_BYTES + body_len + tail_len != raw.len() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("longbridge push frame length mismatch"),
                });
            }
            Ok(ParsedHeader::Push {
                cmd,
                body_start: PUSH_HEADER_BYTES,
                body_end: PUSH_HEADER_BYTES + body_len,
                is_gzip,
            })
        }
        _ => Err(MarketError::Protocol {
            reason: SmolStr::new_static("unknown longbridge packet type"),
        }),
    }
}

fn read_u24(b0: u8, b1: u8, b2: u8) -> usize {
    ((b0 as usize) << 16) | ((b1 as usize) << 8) | (b2 as usize)
}

fn decode_body_slice(
    slice: &[u8],
    is_gzip: bool,
    inflate_buf: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<Bytes, MarketError> {
    if !is_gzip {
        if slice.len() > max_body_bytes {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("longbridge frame body exceeds max size"),
            });
        }
        return Ok(Bytes::copy_from_slice(slice));
    }
    inflate_gzip_into(slice, inflate_buf, max_body_bytes)
}

fn decode_body_bytes(
    raw: Bytes,
    body_start: usize,
    body_end: usize,
    is_gzip: bool,
    inflate_buf: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<Bytes, MarketError> {
    if !is_gzip {
        if body_end - body_start > max_body_bytes {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("longbridge frame body exceeds max size"),
            });
        }
        return Ok(raw.slice(body_start..body_end));
    }
    inflate_gzip_into(&raw[body_start..body_end], inflate_buf, max_body_bytes)
}

fn inflate_gzip_into(
    slice: &[u8],
    inflate_buf: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<Bytes, MarketError> {
    inflate_buf.clear();
    let target_cap = slice.len().saturating_mul(2).min(max_body_bytes);
    if inflate_buf.capacity() < target_cap {
        inflate_buf.reserve(target_cap);
    }
    let mut decoder = GzDecoder::new(slice).take((max_body_bytes + 1) as u64);
    decoder
        .read_to_end(inflate_buf)
        .map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid gzip longbridge frame body"),
        })?;
    if inflate_buf.len() > max_body_bytes {
        inflate_buf.clear();
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("decompressed longbridge frame body exceeds max size"),
        });
    }
    Ok(Bytes::copy_from_slice(inflate_buf))
}

pub fn peek_proto_symbol(mut body: &[u8]) -> Option<&str> {
    while !body.is_empty() {
        let tag = read_varint(&mut body)?;
        let field_num = tag >> 3;
        let wire_type = (tag & 0x07) as u8;
        match wire_type {
            0 => {
                let _ = read_varint(&mut body)?;
            }
            1 => {
                if body.len() < 8 {
                    return None;
                }
                body = &body[8..];
            }
            2 => {
                let len = usize::try_from(read_varint(&mut body)?).ok()?;
                if body.len() < len {
                    return None;
                }
                let (slice, rest) = body.split_at(len);
                if field_num == 1 {
                    return std::str::from_utf8(slice).ok().filter(|s| !s.is_empty());
                }
                body = rest;
            }
            5 => {
                if body.len() < 4 {
                    return None;
                }
                body = &body[4..];
            }
            _ => return None,
        }
    }
    None
}

fn read_varint(buf: &mut &[u8]) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for (idx, &byte) in buf.iter().enumerate() {
        if shift >= 64 {
            return None;
        }
        let low = u64::from(byte & 0x7F);
        if shift == 63 && low > 1 {
            return None;
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            *buf = &buf[idx + 1..];
            return Some(result);
        }
        shift += 7;
    }
    None
}

pub(crate) fn map_proto_error(cmd: u8, status: u8, body: &[u8]) -> MarketError {
    if cmd == longbridge_proto::control::Command::CmdAuth as u8 {
        return MarketError::CredentialsRequired(VenueId::Longbridge);
    }
    match longbridge_proto::Error::decode(body) {
        Ok(err) => match err.code {
            301606 => MarketError::RateLimited,
            301602 => MarketError::Network {
                reason: format_smolstr!("longbridge server error {}: {}", err.code, err.msg),
                retryable: true,
            },
            _ => MarketError::Protocol {
                reason: format_smolstr!("longbridge error {}: {}", err.code, err.msg),
            },
        },
        Err(_) => MarketError::Protocol {
            reason: format_smolstr!("longbridge cmd {cmd} failed with status {status}"),
        },
    }
}
