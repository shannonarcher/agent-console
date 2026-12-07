//! Framing for the loopback link between the engine host and the web server.
//! Binary, length-prefixed, so the web server copies broadcast frames to the
//! browser sockets byte for byte without parsing them.
//!
//! header (17 bytes, little endian): kind u8 | client u32 | seq u64 | len u32
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt};

pub const HEADER: usize = 17;
pub const MAX_PAYLOAD: usize = 64 << 20;

// host -> web
pub const K_BCAST: u8 = 1; // seq = host broadcast sequence
pub const K_TO: u8 = 2; // client = target client id
pub const K_REPLY: u8 = 3; // seq = request id
pub const K_RESYNC: u8 = 4; // client = target; replay impossible, refresh

// web -> host
pub const K_CLIENT_OPEN: u8 = 10; // client
pub const K_CLIENT_CLOSE: u8 = 11; // client
pub const K_OP: u8 = 12; // client, payload = ClientOp json
pub const K_ATTACH: u8 = 13; // client, seq = last broadcast seq the browser saw
pub const K_METRICS: u8 = 14; // seq = request id
pub const K_MCP: u8 = 15; // seq = request id, payload = {caller, tool, args}
pub const K_MCP_ENDPOINT: u8 = 16; // payload = {url, token}
pub const K_SHUTDOWN: u8 = 17; // seq = request id

/// A frame queued for the socket writer on the host side.
#[derive(Debug)]
pub enum OutFrame {
    To { client: u32, bytes: Bytes },
    Bcast { seq: u64, bytes: Bytes },
    Reply { req: u64, bytes: Bytes },
    Resync { client: u32 },
}

impl OutFrame {
    pub fn encode(&self, buf: &mut Vec<u8>) {
        match self {
            OutFrame::To { client, bytes } => encode(buf, K_TO, *client, 0, bytes),
            OutFrame::Bcast { seq, bytes } => encode(buf, K_BCAST, 0, *seq, bytes),
            OutFrame::Reply { req, bytes } => encode(buf, K_REPLY, 0, *req, bytes),
            OutFrame::Resync { client } => encode(buf, K_RESYNC, *client, 0, &[]),
        }
    }
}

#[derive(Debug)]
pub struct Frame {
    pub kind: u8,
    pub client: u32,
    pub seq: u64,
    pub payload: Bytes,
}

pub fn encode(buf: &mut Vec<u8>, kind: u8, client: u32, seq: u64, payload: &[u8]) {
    buf.push(kind);
    buf.extend_from_slice(&client.to_le_bytes());
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Frame> {
    let mut h = [0u8; HEADER];
    r.read_exact(&mut h).await?;
    let kind = h[0];
    let client = u32::from_le_bytes([h[1], h[2], h[3], h[4]]);
    let seq = u64::from_le_bytes([h[5], h[6], h[7], h[8], h[9], h[10], h[11], h[12]]);
    let len = u32::from_le_bytes([h[13], h[14], h[15], h[16]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    Ok(Frame { kind, client, seq, payload: Bytes::from(payload) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip() {
        let mut buf = Vec::new();
        encode(&mut buf, K_OP, 7, 0, br#"{"op":"end_idle"}"#);
        OutFrame::Bcast { seq: 42, bytes: Bytes::from_static(b"{}") }.encode(&mut buf);
        let mut cur = std::io::Cursor::new(buf);
        let a = read_frame(&mut cur).await.unwrap();
        assert_eq!((a.kind, a.client, a.seq, &a.payload[..]), (K_OP, 7, 0, &br#"{"op":"end_idle"}"#[..]));
        let b = read_frame(&mut cur).await.unwrap();
        assert_eq!((b.kind, b.seq, &b.payload[..]), (K_BCAST, 42, &b"{}"[..]));
        assert!(read_frame(&mut cur).await.is_err());
    }
}
