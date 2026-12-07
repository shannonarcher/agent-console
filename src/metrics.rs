//! Latency metrics: time to first token per turn, turn duration, history page
//! time, and client-reported samples (tab switch). Served at /metrics.
use std::collections::HashMap;

use serde_json::{json, Value};

const CAP: usize = 4096;

#[derive(Default)]
pub struct Hist {
    samples: Vec<f64>,
    total: u64,
}

impl Hist {
    pub fn add(&mut self, ms: f64) {
        if self.samples.len() >= CAP {
            self.samples.remove(0);
        }
        self.samples.push(ms);
        self.total += 1;
    }

    fn pct(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return 0.0;
        }
        let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    }

    pub fn summary(&self) -> Value {
        let mut s = self.samples.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        json!({
            "count": self.total,
            "p50": round(Self::pct(&s, 0.5)),
            "p95": round(Self::pct(&s, 0.95)),
            "max": round(s.last().copied().unwrap_or(0.0)),
            "last": round(self.samples.last().copied().unwrap_or(0.0)),
        })
    }
}

#[derive(Default)]
pub struct Metrics {
    /// prompt written to the engine -> first streamed token from the engine
    pub ttft: Hist,
    /// prompt written -> first frame of the turn serialized for the wire
    pub first_frame: Hist,
    /// whole turn
    pub turn: Hist,
    /// `open` op received -> history frame serialized
    pub open: Hist,
    /// one engine event: parse + persist + serialize + broadcast
    pub event: Hist,
    pub client: HashMap<String, Hist>,
}

impl Metrics {
    pub fn client(&mut self, name: &str, ms: f64) {
        self.client.entry(name.to_string()).or_default().add(ms);
    }

    pub fn to_json(&self) -> Value {
        let mut client = serde_json::Map::new();
        for (k, h) in &self.client {
            client.insert(k.clone(), h.summary());
        }
        json!({
            "unit": "ms",
            "ttft": self.ttft.summary(),
            "first_frame": self.first_frame.summary(),
            "turn": self.turn.summary(),
            "open": self.open.summary(),
            "event": self.event.summary(),
            "client": client,
        })
    }
}
