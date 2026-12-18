//! One read-only subscription snapshot per engine host. Codex threads can
//! outlive a login change, so their sparse notifications only invalidate it.
use super::Manager;
use crate::engines::codex;
use crate::protocol::now_ms;
use serde::Serialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_secs(300);
const MIN_INTERVAL: Duration = Duration::from_secs(60);

// Only these display fields cross the websocket. Never relay raw responses,
// account identifiers, credits, login details or provider errors.
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    checked_at: u64,
    allowed: Option<bool>,
    pools: Vec<Pool>,
}

#[derive(Serialize)]
struct Pool {
    label: String,
    primary: Option<Window>,
    secondary: Option<Window>,
}

#[derive(Serialize)]
struct Window {
    used: u64,
    minutes: Option<u64>,
    reset: Option<u64>,
}

fn window(v: &Value) -> Option<Window> {
    Some(Window {
        used: v["usedPercent"].as_u64().filter(|p| *p <= 100)?,
        minutes: v["windowDurationMins"].as_u64().filter(|m| *m > 0),
        reset: v["resetsAt"].as_u64().filter(|s| *s > 0 && *s < 253402300800).map(|s| s * 1000),
    })
}

fn pool(id: &str, v: &Value) -> Option<Pool> {
    let primary = window(&v["primary"]);
    let secondary = window(&v["secondary"]);
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    let label = v["limitName"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(if id == "codex" { "Codex" } else { id });
    Some(Pool { label: label.chars().filter(|c| !c.is_control()).take(80).collect(), primary, secondary })
}

impl Snapshot {
    fn read(v: &Value, checked_at: u64) -> Self {
        let legacy = &v["rateLimits"];
        let id = legacy["limitId"].as_str().unwrap_or("codex");
        let mut pools = Vec::new();
        let map = v["rateLimitsByLimitId"].as_object();
        // The legacy view mirrors a pool. Prefer the keyed view and keep
        // distinct pools separate, even when their window durations match.
        if let Some(p) = map.and_then(|m| m.get("codex")).and_then(|v| pool("codex", v)) {
            pools.push(p);
        } else if id == "codex"
            && let Some(p) = pool(id, legacy)
        {
            pools.push(p);
        }
        if let Some(map) = map {
            for (key, value) in map {
                if key != "codex"
                    && let Some(p) = pool(key, value)
                {
                    pools.push(p);
                }
            }
        }
        if id != "codex"
            && !map.is_some_and(|m| m.contains_key(id))
            && let Some(p) = pool(id, legacy)
        {
            pools.push(p);
        }
        Self { checked_at, allowed: v["ordinaryUsageAllowed"].as_bool(), pools }
    }

    fn next_reset(&self) -> Option<u64> {
        self.pools
            .iter()
            .flat_map(|p| [p.primary.as_ref(), p.secondary.as_ref()])
            .flatten()
            .filter_map(|w| w.reset)
            .filter(|t| *t > self.checked_at)
            .min()
    }
}

#[derive(Default)]
pub(super) struct Cache {
    pub(super) snapshot: Option<Snapshot>,
    watched: Option<Instant>,
    started: Option<Instant>,
    pending: bool,
    dirty: bool,
    generation: u64,
    reset: Option<u64>,
}

impl Cache {
    pub(super) fn changed(&mut self) {
        self.dirty = true;
    }

    fn due(&self, now: Instant, wall: u64) -> bool {
        if self.pending || self.watched.is_none_or(|t| now.duration_since(t) >= PERIOD) {
            return false;
        }
        let Some(start) = self.started else { return true };
        let age = now.duration_since(start);
        age >= PERIOD || (age >= MIN_INTERVAL && (self.dirty || self.reset.is_some_and(|t| wall >= t)))
    }
}

impl Manager {
    pub(super) fn watch_quota(&mut self) {
        if self.registry.has("codex") {
            self.quota.watched = Some(Instant::now());
        }
    }

    pub(super) fn invalidate_quota(&mut self) {
        self.quota.generation += 1;
        self.quota.started = None;
        self.quota.snapshot = None;
        self.emit(json!({"type":"codex_usage", "usage":null}));
    }

    pub(super) fn tick_quota(&mut self) {
        let now = Instant::now();
        if self.quota.watched.is_none() || !self.quota.due(now, now_ms()) {
            return;
        }
        self.quota.pending = true;
        self.quota.started = Some(now);
        self.quota.dirty = false;
        let generation = self.quota.generation;
        let tx = self.job_tx.clone();
        let bin = self.registry.codex_bin.clone();
        let dir = self.state_dir.join("health");
        tokio::spawn(async move {
            let result = async {
                let bin = codex::find_codex(bin.as_deref())?;
                tokio::fs::create_dir_all(&dir).await.ok()?;
                codex::rate_limits(&bin, &dir).await
            }
            .await;
            let snapshot = Snapshot::read(&result.unwrap_or(Value::Null), now_ms());
            let _ = tx.send(Box::new(move |m| {
                m.quota.pending = false;
                if generation != m.quota.generation {
                    return;
                }
                m.quota.reset = snapshot.next_reset();
                m.quota.snapshot = Some(snapshot);
                m.emit(json!({"type":"codex_usage", "usage":m.quota.snapshot}));
            }));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_primary_mirrored_in_codex_is_one_window() {
        let weekly = json!({
            "limitId": "codex",
            "primary": {"usedPercent": 37, "windowDurationMins": 10080, "resetsAt": 1800100000},
            "secondary": null
        });
        let response = json!({"rateLimits": weekly, "rateLimitsByLimitId": {"codex": weekly}});
        let snapshot = Snapshot::read(&response, 1800000000000);
        assert_eq!(snapshot.pools.len(), 1);
        let pool = &snapshot.pools[0];
        assert_eq!(pool.label, "Codex");
        assert!(pool.secondary.is_none());
        let primary = pool.primary.as_ref().unwrap();
        assert_eq!(primary.minutes, Some(10080));
        assert_eq!(primary.used, 37);
        assert_eq!(snapshot.next_reset(), Some(1800100000000));
    }

    #[test]
    fn scopes_and_allowlist() {
        let v = json!({
            "accountId":"SECRET", "ordinaryUsageAllowed":false,
            "rateLimits":{"primary":{"usedPercent":1}},
            "rateLimitsByLimitId":{
                "other":{"limitName":"Other", "secondary":{"usedPercent":26,"windowDurationMins":10080}},
                "codex":{"credits":{"balance":"SECRET"}, "primary":{"usedPercent":72,"windowDurationMins":300,"resetsAt":1234},
                    "secondary":{"usedPercent":100,"resetsAt":999}}
            }
        });
        let s = Snapshot::read(&v, 1000000);
        assert_eq!(s.next_reset(), Some(1234000));
        let out = json!(s);
        assert!(!out.to_string().contains("SECRET"));
        assert_eq!(out["allowed"], false);
        assert_eq!(out["pools"].as_array().unwrap().len(), 2);
        assert_eq!(out["pools"][0]["primary"]["used"], 72);
        assert_eq!(out["pools"][1]["label"], "Other");
        assert_eq!(out["pools"][1]["secondary"]["minutes"], 10080);
    }

    #[test]
    fn missing_values_are_not_zero() {
        let s = Snapshot::read(&json!({"rateLimits":{"primary":{"usedPercent":-2},"secondary":{"resetsAt":1}}}), 1);
        assert!(s.pools.is_empty());
        let s = Snapshot::read(&json!({"rateLimits":{"primary":{"usedPercent":0}}}), 1);
        assert_eq!(s.pools[0].primary.as_ref().unwrap().used, 0);
        assert_eq!(s.next_reset(), None);
        assert_eq!(s.allowed, None);
    }

    #[test]
    fn one_refresh_for_many_watchers_and_updates() {
        let now = Instant::now();
        let mut c = Cache::default();
        assert!(!c.due(now, 0));
        c.watched = Some(now);
        assert!(c.due(now, 0));
        c.started = Some(now);
        c.pending = true;
        c.changed();
        assert!(!c.due(now + MIN_INTERVAL, 0));
        c.pending = false;
        c.changed();
        assert!(!c.due(now, 0));
        assert!(c.due(now + MIN_INTERVAL, 0));
        c.dirty = false;
        c.reset = Some(123);
        assert!(!c.due(now + MIN_INTERVAL, 122));
        assert!(c.due(now + MIN_INTERVAL, 123));
        assert!(!c.due(now + PERIOD, 123));
    }
}
