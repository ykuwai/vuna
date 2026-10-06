//! The wire format of CASTV2: a 4 byte big endian length, then a protobuf `CastMessage`.
//!
//! `CastMessage` is a proto2 message with required fields 1 to 5, and a required field is
//! written even when it is 0 (`protocol_version = CASTV2_1_0 = 0`, `payload_type = STRING = 0`).
//! A proto3 style encoder that skips zeros is rejected by a real device, so [`encode`] always
//! writes all of them and [`decode_strict`] (used by the fake receiver) refuses a message
//! without them.
//!
//! ```text
//! message CastMessage {
//!   required ProtocolVersion protocol_version = 1;  // varint, CASTV2_1_0 = 0
//!   required string source_id = 2;
//!   required string destination_id = 3;
//!   required string namespace = 4;
//!   required PayloadType payload_type = 5;          // STRING = 0, BINARY = 1
//!   optional string payload_utf8 = 6;
//!   optional bytes payload_binary = 7;
//! }
//! ```
//! Only the few lines of protobuf this needs are written by hand, so no protobuf crate is built.

use crate::receiver::CastError;

/// The largest frame accepted. A real device sends well under 64 KiB.
pub const MAX_FRAME: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Utf8(String),
    Binary(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastMessage {
    pub source: String,
    pub destination: String,
    pub namespace: String,
    pub payload: Payload,
}

impl CastMessage {
    pub fn json(
        source: &str,
        destination: &str,
        namespace: &str,
        payload: &serde_json::Value,
    ) -> Self {
        CastMessage {
            source: source.into(),
            destination: destination.into(),
            namespace: namespace.into(),
            payload: Payload::Utf8(payload.to_string()),
        }
    }

    /// The JSON payload, `None` for a binary one or text that is not JSON.
    pub fn parse_json(&self) -> Option<serde_json::Value> {
        match &self.payload {
            Payload::Utf8(s) => serde_json::from_str(s).ok(),
            Payload::Binary(_) => None,
        }
    }
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    put_varint(out, u64::from(field) << 3 | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// The protobuf encoding of a message (no length prefix).
pub fn encode(msg: &CastMessage) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + payload_len(&msg.payload));
    // protocol_version = CASTV2_1_0
    put_varint(&mut out, 1 << 3);
    put_varint(&mut out, 0);
    put_bytes(&mut out, 2, msg.source.as_bytes());
    put_bytes(&mut out, 3, msg.destination.as_bytes());
    put_bytes(&mut out, 4, msg.namespace.as_bytes());
    match &msg.payload {
        Payload::Utf8(s) => {
            put_varint(&mut out, 5 << 3);
            put_varint(&mut out, 0);
            put_bytes(&mut out, 6, s.as_bytes());
        }
        Payload::Binary(b) => {
            put_varint(&mut out, 5 << 3);
            put_varint(&mut out, 1);
            put_bytes(&mut out, 7, b);
        }
    }
    out
}

fn payload_len(p: &Payload) -> usize {
    match p {
        Payload::Utf8(s) => s.len(),
        Payload::Binary(b) => b.len(),
    }
}

/// [`encode`] with the 4 byte length in front.
pub fn frame(msg: &CastMessage) -> Vec<u8> {
    let body = encode(msg);
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn bad(what: &str) -> CastError {
    CastError::Protocol(format!("bad CastMessage: {what}"))
}

fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64, CastError> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
        let b = *buf.get(*pos).ok_or_else(|| bad("truncated varint"))?;
        *pos += 1;
        if shift >= 64 {
            return Err(bad("varint too long"));
        }
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
    }
}

/// Reads a message. Unknown fields are skipped, as protobuf requires. With `strict`, a message
/// lacking one of the required fields 1 to 5 is an error.
fn decode_with(buf: &[u8], strict: bool) -> Result<CastMessage, CastError> {
    let (mut version, mut ptype) = (None, None);
    let (mut source, mut dest, mut ns) = (None, None, None);
    let (mut utf8, mut binary) = (None, None);
    let mut pos = 0;
    while pos < buf.len() {
        let key = get_varint(buf, &mut pos)?;
        let (field, wire) = ((key >> 3) as u32, (key & 7) as u8);
        match wire {
            0 => {
                let v = get_varint(buf, &mut pos)?;
                match field {
                    1 => version = Some(v),
                    5 => ptype = Some(v),
                    _ => {}
                }
            }
            2 => {
                let len = get_varint(buf, &mut pos)? as usize;
                let end = pos
                    .checked_add(len)
                    .filter(|e| *e <= buf.len())
                    .ok_or_else(|| bad("truncated field"))?;
                let bytes = &buf[pos..end];
                pos = end;
                match field {
                    2 | 3 | 4 | 6 => {
                        let s = String::from_utf8(bytes.to_vec())
                            .map_err(|_| bad("text is not UTF-8"))?;
                        match field {
                            2 => source = Some(s),
                            3 => dest = Some(s),
                            4 => ns = Some(s),
                            _ => utf8 = Some(s),
                        }
                    }
                    7 => binary = Some(bytes.to_vec()),
                    _ => {}
                }
            }
            1 => {
                pos = pos
                    .checked_add(8)
                    .filter(|p| *p <= buf.len())
                    .ok_or_else(|| bad("truncated fixed64"))?
            }
            5 => {
                pos = pos
                    .checked_add(4)
                    .filter(|p| *p <= buf.len())
                    .ok_or_else(|| bad("truncated fixed32"))?
            }
            _ => return Err(bad("unsupported wire type")),
        }
    }
    if strict {
        if version.is_none() {
            return Err(bad("protocol_version is missing"));
        }
        if ptype.is_none() {
            return Err(bad("payload_type is missing"));
        }
    }
    let payload = match (ptype.unwrap_or(0), utf8, binary) {
        (1, _, Some(b)) => Payload::Binary(b),
        (0, Some(s), _) => Payload::Utf8(s),
        (0, None, _) if !strict => Payload::Utf8(String::new()),
        _ => return Err(bad("payload does not match payload_type")),
    };
    let need = |v: Option<String>, name: &str| v.ok_or_else(|| bad(&format!("{name} is missing")));
    Ok(CastMessage {
        source: need(source, "source_id")?,
        destination: need(dest, "destination_id")?,
        namespace: need(ns, "namespace")?,
        payload,
    })
}

/// For a sender: lenient about what a device omits.
pub fn decode(buf: &[u8]) -> Result<CastMessage, CastError> {
    decode_with(buf, false)
}

/// For the fake receiver: everything a sender must write has to be there.
pub fn decode_strict(buf: &[u8]) -> Result<CastMessage, CastError> {
    decode_with(buf, true)
}

/// Collects bytes from a socket and hands out whole messages.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
    strict: bool,
}

impl FrameReader {
    pub fn new() -> FrameReader {
        FrameReader::default()
    }

    pub fn strict() -> FrameReader {
        FrameReader {
            buf: Vec::new(),
            strict: true,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete message, `Ok(None)` when more bytes are needed.
    pub fn next_message(&mut self) -> Result<Option<CastMessage>, CastError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > MAX_FRAME {
            return Err(bad("frame too large"));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let msg = decode_with(&self.buf[4..4 + len], self.strict);
        self.buf.drain(..4 + len);
        msg.map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CastMessage {
        CastMessage {
            source: "sender-0".into(),
            destination: "receiver-0".into(),
            namespace: "urn:x-cast:com.google.cast.tp.heartbeat".into(),
            payload: Payload::Utf8(r#"{"type":"PING"}"#.into()),
        }
    }

    #[test]
    fn matches_the_known_encoding() {
        // Hand-checked against protobuf's wire format: tag 0x08 0x00 is protocol_version = 0
        // and tag 0x28 0x00 is payload_type = STRING, both present although zero.
        let m = CastMessage {
            source: "a".into(),
            destination: "b".into(),
            namespace: "n".into(),
            payload: Payload::Utf8("{}".into()),
        };
        assert_eq!(
            encode(&m),
            [
                0x08, 0x00, 0x12, 1, b'a', 0x1a, 1, b'b', 0x22, 1, b'n', 0x28, 0x00, 0x32, 2, b'{',
                b'}'
            ]
        );
        let bin = CastMessage {
            payload: Payload::Binary(vec![1, 2]),
            ..m
        };
        assert_eq!(&encode(&bin)[11..], [0x28, 0x01, 0x3a, 2, 1, 2]);
    }

    #[test]
    fn round_trips_text_and_binary() {
        let m = sample();
        assert_eq!(decode_strict(&encode(&m)).unwrap(), m);
        let b = CastMessage {
            payload: Payload::Binary(vec![0, 255, 7]),
            ..sample()
        };
        assert_eq!(decode_strict(&encode(&b)).unwrap(), b);
        let long = CastMessage {
            payload: Payload::Utf8("x".repeat(20_000)),
            ..sample()
        };
        assert_eq!(decode_strict(&encode(&long)).unwrap(), long);
    }

    #[test]
    fn a_strict_decoder_refuses_missing_required_fields() {
        // Version and payload type left out, as a proto3 encoder would for zeros.
        let mut raw = Vec::new();
        put_bytes(&mut raw, 2, b"s");
        put_bytes(&mut raw, 3, b"d");
        put_bytes(&mut raw, 4, b"n");
        put_bytes(&mut raw, 6, b"{}");
        assert!(decode_strict(&raw).is_err());
        assert!(decode(&raw).is_ok());
        let mut no_type = vec![0x08, 0x00];
        no_type.extend_from_slice(&raw);
        assert!(decode_strict(&no_type).is_err());
    }

    #[test]
    fn unknown_fields_are_skipped() {
        let mut raw = encode(&sample());
        put_varint(&mut raw, 9 << 3);
        put_varint(&mut raw, 5);
        put_bytes(&mut raw, 10, b"future");
        assert_eq!(decode_strict(&raw).unwrap(), sample());
    }

    #[test]
    fn frames_arrive_in_pieces_and_in_pairs() {
        let a = frame(&sample());
        let mut both = a.clone();
        both.extend_from_slice(&a);
        let mut r = FrameReader::strict();
        for chunk in both.chunks(7) {
            r.push(chunk);
        }
        assert_eq!(r.next_message().unwrap().unwrap(), sample());
        assert_eq!(r.next_message().unwrap().unwrap(), sample());
        assert_eq!(r.next_message().unwrap(), None);
    }

    #[test]
    fn an_oversized_or_broken_frame_is_an_error() {
        let mut r = FrameReader::new();
        r.push(&(MAX_FRAME as u32 + 1).to_be_bytes());
        assert!(r.next_message().is_err());
        let mut r = FrameReader::new();
        r.push(&[0, 0, 0, 3, 0x12, 0x09, 0x01]);
        assert!(r.next_message().is_err());
    }
}
