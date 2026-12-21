//! The host's outbound bus: broadcast frames carry a global sequence number and
//! are kept in a ring so a web server (or browser) that reconnects can replay what
//! it missed, which is what lets an in-flight stream survive a web restart.
use std::collections::VecDeque;

use bytes::Bytes;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::ipc::OutFrame;

// The replay ring only bridges short reconnects (a browser further back gets a resync),
// and it is held for the life of the host: kept small (B24).
const RING_MAX_FRAMES: usize = 10_000;
const RING_MAX_BYTES: usize = 8 << 20;

/// One browser tab, as seen from the host: its id on the web server plus that
/// server's connection writer.
#[derive(Clone)]
pub struct Client {
    pub id: u32,
    pub tx: mpsc::UnboundedSender<OutFrame>,
}

impl Client {
    pub fn send(&self, v: &Value) {
        self.send_bytes(Bytes::from(v.to_string()));
    }
    pub fn send_bytes(&self, bytes: Bytes) {
        let _ = self.tx.send(OutFrame::To { client: self.id, bytes });
    }
    pub fn resync(&self) {
        let _ = self.tx.send(OutFrame::Resync { client: self.id });
    }
}

#[derive(Default)]
pub struct Bus {
    conns: Vec<(u32, mpsc::UnboundedSender<OutFrame>)>,
    next_conn: u32,
    seq: u64,
    ring: VecDeque<(u64, Bytes)>,
    ring_bytes: usize,
}

impl Bus {
    pub fn connect(&mut self, tx: mpsc::UnboundedSender<OutFrame>) -> u32 {
        self.next_conn += 1;
        self.conns.push((self.next_conn, tx));
        self.next_conn
    }

    pub fn disconnect(&mut self, id: u32) {
        self.conns.retain(|(c, _)| *c != id);
    }

    pub fn connections(&self) -> usize {
        self.conns.len()
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Stamps the frame with the next sequence number (`s`), serializes it once,
    /// keeps it in the ring and hands it to every connected web server.
    pub fn emit(&mut self, mut v: Value) -> u64 {
        self.seq += 1;
        let seq = self.seq;
        if let Some(o) = v.as_object_mut() {
            o.insert("s".into(), json!(seq));
        }
        let bytes = Bytes::from(v.to_string());
        self.ring_bytes += bytes.len();
        self.ring.push_back((seq, bytes.clone()));
        while self.ring.len() > RING_MAX_FRAMES || self.ring_bytes > RING_MAX_BYTES {
            if let Some((_, b)) = self.ring.pop_front() {
                self.ring_bytes -= b.len();
            }
        }
        self.conns.retain(|(_, tx)| tx.send(OutFrame::Bcast { seq, bytes: bytes.clone() }).is_ok());
        seq
    }

    /// Sends the client every broadcast frame after `since`. Returns false when
    /// the ring no longer covers that point (or `since` is from another host
    /// lifetime), in which case the client must refresh.
    pub fn replay(&self, client: &Client, since: u64) -> bool {
        if since == 0 || since == self.seq {
            return true;
        }
        if since > self.seq {
            return false;
        }
        let oldest = self.ring.front().map(|(s, _)| *s).unwrap_or(self.seq + 1);
        if oldest > since + 1 {
            return false;
        }
        for (s, b) in &self.ring {
            if *s > since {
                client.send_bytes(b.clone());
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(rx: &mut mpsc::UnboundedReceiver<OutFrame>) -> Vec<String> {
        let mut out = vec![];
        while let Ok(f) = rx.try_recv() {
            out.push(match f {
                OutFrame::To { client, bytes } => format!("to:{client}:{}", String::from_utf8_lossy(&bytes)),
                OutFrame::Bcast { seq, bytes } => format!("bcast:{seq}:{}", String::from_utf8_lossy(&bytes)),
                OutFrame::Reply { req, .. } => format!("reply:{req}"),
                OutFrame::Resync { client } => format!("resync:{client}"),
            });
        }
        out
    }

    #[test]
    fn emit_stamps_and_replays() {
        let mut bus = Bus::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        bus.connect(tx.clone());
        bus.emit(json!({"type": "a"}));
        bus.emit(json!({"type": "b"}));
        bus.emit(json!({"type": "c"}));
        assert_eq!(frames(&mut rx), vec![r#"bcast:1:{"s":1,"type":"a"}"#, r#"bcast:2:{"s":2,"type":"b"}"#, r#"bcast:3:{"s":3,"type":"c"}"#]);
        let client = Client { id: 9, tx };
        assert!(bus.replay(&client, 1));
        assert_eq!(frames(&mut rx), vec![r#"to:9:{"s":2,"type":"b"}"#, r#"to:9:{"s":3,"type":"c"}"#]);
        assert!(bus.replay(&client, 3)); // up to date
        assert!(bus.replay(&client, 0)); // fresh client: nothing to replay
        assert!(frames(&mut rx).is_empty());
        assert!(!bus.replay(&client, 7)); // from another host lifetime
    }
}
