//! Update channels in the console (the mechanics are updater.rs): Settings > Updates (channel,
//! daily auto-update at a local time, check now, what an update brings), the daily check,
//! staging off the actor, waiting until no agent turn is running (at most a few hours, then
//! a note in the main chat), handing over to the applier, and the card in the main chat
//! after an update, a rollback or a failure.
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Manager;
use crate::bus::Client;
use crate::protocol::{now_ms, ClientOp};
use crate::updater::{self, Build, Manifest, Outcome, Plan, Settings, Source, CHANNELS};

/// A newer build for the chosen channel.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Candidate {
    pub build: Build,
    pub changes: Vec<String>,
    /// "artifact" (a prebuilt archive) or "source" (built from the channel's branch)
    pub how: String,
    #[serde(skip)]
    pub manifest: Option<Manifest>,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    last_day: String,
    #[serde(default)]
    last_check: u64,
}

pub(super) struct UpdState {
    settings: Settings,
    last_day: String,
    last_check: u64,
    /// idle, checking, up_to_date, available, downloading, waiting, applying, error
    status: String,
    message: String,
    available: Option<Candidate>,
    staged: Option<PathBuf>,
    /// Apply as soon as no agent is in a turn (since when it waits).
    waiting_since: Option<u64>,
    busy: bool,
    tick: Instant,
    reported: bool,
    src: Source,
    health_secs: u64,
    max_wait_ms: u64,
    port: u16,
    static_dir: PathBuf,
}

impl UpdState {
    pub(super) fn new(cfg: &crate::config::Config) -> UpdState {
        let saved: Saved = std::fs::read_to_string(cfg.state_dir.join("update.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        UpdState {
            settings: saved.settings,
            last_day: saved.last_day,
            last_check: saved.last_check,
            status: "idle".into(),
            message: String::new(),
            available: None,
            staged: None,
            waiting_since: None,
            busy: false,
            tick: Instant::now(),
            reported: false,
            src: Source::new(&cfg.update_repo, cfg.update_base.as_deref()),
            health_secs: cfg.update_health_secs,
            max_wait_ms: cfg.update_max_wait_mins * 60_000,
            port: cfg.port,
            static_dir: cfg.static_dir.clone(),
        }
    }
}

impl Manager {
    fn updates_dir(&self) -> PathBuf {
        self.state_dir.join("updates")
    }

    fn save_update_settings(&self) {
        let s = Saved { settings: self.upd.settings.clone(), last_day: self.upd.last_day.clone(), last_check: self.upd.last_check };
        let _ = std::fs::write(self.state_dir.join("update.json"), serde_json::to_string_pretty(&s).unwrap_or_default());
    }

    pub(super) fn update_json(&self) -> Value {
        let cur = updater::current();
        json!({
            "type": "update_status",
            "current": cur, "current_label": cur.label(),
            "settings": self.upd.settings,
            "status": self.upd.status, "message": self.upd.message,
            "available": self.upd.available.as_ref().map(|c| json!({"build": c.build, "label": c.build.label(), "changes": c.changes, "how": c.how})),
            "last_check": self.upd.last_check,
            "target": updater::target(),
            "can_apply": self.upd.port != 0,
            "waiting_since": self.upd.waiting_since,
        })
    }

    fn emit_update(&mut self) {
        let v = self.update_json();
        self.emit(v);
    }

    fn set_update(&mut self, status: &str, message: &str) {
        self.upd.status = status.into();
        self.upd.message = message.into();
        self.emit_update();
    }

    /// The chat the update cards go to: the main bot, else the first top-level agent.
    fn update_chat(&self) -> Option<String> {
        let nodes = &self.store.tree.nodes;
        nodes.iter().find(|n| n.main && !n.archived).or_else(|| nodes.iter().find(|n| n.parent.is_none() && !n.archived && !n.readonly)).map(|n| n.id.clone())
    }

    fn update_card(&mut self, card: Value) {
        if let Some(c) = self.update_chat() {
            self.record(&c, card);
        }
    }

    pub(super) fn update_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::UpdateGet => client.send(&self.update_json()),
            ClientOp::UpdateSettings { channel, auto, time } => {
                if let Some(c) = channel {
                    if !CHANNELS.contains(&c.as_str()) {
                        return Err("channel must be stable or nightly".into());
                    }
                    if c != self.upd.settings.channel {
                        // what was found for the other channel no longer applies
                        self.upd.available = None;
                        self.upd.staged = None;
                        self.upd.waiting_since = None;
                        self.upd.status = "idle".into();
                        self.upd.message.clear();
                    }
                    self.upd.settings.channel = c;
                }
                if let Some(a) = auto {
                    self.upd.settings.auto = a;
                }
                if let Some(t) = time {
                    if updater::parse_time(&t).is_none() {
                        return Err("time must be HH:MM".into());
                    }
                    self.upd.settings.time = t;
                }
                self.save_update_settings();
                self.emit_update();
            }
            ClientOp::UpdateCheck => self.update_check(false),
            ClientOp::UpdateInstall => self.update_install()?,
            _ => {}
        }
        Ok(())
    }

    /// Looks for a newer build on the channel, off the actor. `auto`: install it if found.
    pub(super) fn update_check(&mut self, auto: bool) {
        if self.upd.busy {
            return;
        }
        self.upd.busy = true;
        let channel = self.upd.settings.channel.clone();
        self.set_update("checking", &format!("checking the {channel} channel"));
        let src = self.upd.src.clone();
        let dir = self.updates_dir();
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            let cur = updater::current();
            let r = (|| -> Result<Option<Candidate>, String> {
                match updater::check(&src, &channel, &dir)? {
                    // a release that is not newer: up to date
                    Some(m) if !updater::is_newer(&cur, &m.build) => return Ok(None),
                    Some(m) if m.assets.contains_key(updater::target()) => {
                        return Ok(Some(Candidate { build: m.build.clone(), changes: m.changes.clone(), how: "artifact".into(), manifest: Some(m) }));
                    }
                    _ => {}
                }
                // no release (or none for this platform): the channel's source
                let Some(url) = src.git_url() else { return Ok(None) };
                Ok(updater::source_check(&url, &channel, &dir, &cur)?.map(|(build, changes)| Candidate { build, changes, how: "source".into(), manifest: None }))
            })();
            let _ = tx.send(Box::new(move |m: &mut Manager| m.update_checked(r, auto)));
        });
    }

    fn update_checked(&mut self, r: Result<Option<Candidate>, String>, auto: bool) {
        self.upd.busy = false;
        self.upd.last_check = now_ms();
        self.save_update_settings();
        match r {
            Ok(Some(c)) => {
                let msg = format!("{} is available ({} change{})", c.build.label(), c.changes.len(), if c.changes.len() == 1 { "" } else { "s" });
                self.upd.available = Some(c);
                self.set_update("available", &msg);
                if auto {
                    let _ = self.update_install();
                }
            }
            Ok(None) => {
                self.upd.available = None;
                let m = format!("up to date with the {} channel", self.upd.settings.channel);
                self.set_update("up_to_date", &m);
            }
            Err(e) => {
                // console status (Settings > Updates) and a notification, never an agent's
                // chat: a failed check is not the agent's business (B34)
                self.set_update("error", &format!("check failed: {e}"));
                if auto {
                    self.notify("update", "Update check failed".into(), crate::tasks::one_line(&e.to_string(), 200), None);
                }
            }
        }
    }

    /// Downloads (or builds) the available build, then installs it once no agent is busy.
    pub(super) fn update_install(&mut self) -> Result<(), String> {
        let c = self.upd.available.clone().ok_or("no update is available; check first")?;
        if self.upd.port == 0 {
            return Err("this console was started with PORT=0, so it cannot restart itself; set PORT".into());
        }
        if self.upd.busy {
            return Err("an update check or download is already running".into());
        }
        if self.upd.staged.is_some() {
            self.upd.waiting_since.get_or_insert(now_ms());
            return Ok(());
        }
        self.upd.busy = true;
        self.set_update("downloading", &if c.how == "source" { format!("building {} from source", c.build.label()) } else { format!("downloading {}", c.build.label()) });
        let src = self.upd.src.clone();
        let dir = self.updates_dir();
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            let r = match &c.manifest {
                Some(m) => updater::stage(&src, m, &dir),
                None => updater::source_build(&dir, &c.build),
            };
            let _ = tx.send(Box::new(move |m: &mut Manager| m.update_staged(r)));
        });
        Ok(())
    }

    fn update_staged(&mut self, r: Result<PathBuf, String>) {
        self.upd.busy = false;
        match r {
            Ok(p) => {
                self.upd.staged = Some(p);
                self.upd.waiting_since = Some(now_ms());
                let label = self.upd.available.as_ref().map(|c| c.build.label()).unwrap_or_default();
                self.set_update("waiting", &format!("{label} is ready; it installs as soon as no agent is in a turn"));
            }
            Err(e) => {
                self.set_update("error", &format!("could not get the update: {e}"));
                self.update_card(json!({"kind": "update", "state": "error", "from": updater::current().label(), "message": format!("Could not get the update: {e}")}));
            }
        }
    }

    /// Every few seconds: the daily check, a staged update waiting for a quiet moment, and
    /// (once, at start) the outcome of the update that started this host.
    pub(super) fn tick_updates(&mut self) {
        // the applier writes the outcome after its health check, so after this host started:
        // look every few seconds
        if !self.upd.reported || self.upd.tick.elapsed().as_secs() >= 5 {
            self.upd.reported = true;
            self.report_last_update();
        }
        if self.upd.tick.elapsed().as_secs() < 5 {
            return;
        }
        self.upd.tick = Instant::now();
        let now = chrono::Local::now();
        let day = now.format("%Y-%m-%d").to_string();
        let minute = now.format("%H").to_string().parse::<u32>().unwrap_or(0) * 60 + now.format("%M").to_string().parse::<u32>().unwrap_or(0);
        if updater::due(&self.upd.settings, &self.upd.last_day, &day, minute) && !self.upd.busy {
            self.upd.last_day = day;
            self.save_update_settings();
            if self.upd.staged.is_some() {
                self.upd.waiting_since = Some(now_ms());
            } else {
                self.update_check(true);
            }
        }
        let Some(since) = self.upd.waiting_since else { return };
        if self.upd.staged.is_none() {
            return;
        }
        let busy: Vec<String> = self.rt.iter().filter(|(_, r)| r.turn).map(|(id, _)| id.clone()).collect();
        if busy.is_empty() && self.closing.is_empty() {
            self.apply_update();
        } else if now_ms().saturating_sub(since) > self.upd.max_wait_ms {
            self.upd.waiting_since = None;
            let label = self.upd.available.as_ref().map(|c| c.build.label()).unwrap_or_default();
            let msg = format!("{label} is downloaded but agents have been busy for {} hours, so it was not installed. It tries again at the next daily check, or install it from Settings > Updates.", self.upd.max_wait_ms / 3_600_000);
            self.set_update("available", &msg);
            self.update_card(json!({"kind": "update", "state": "waiting", "from": updater::current().label(), "to": label, "message": msg}));
        }
    }

    fn apply_update(&mut self) {
        self.upd.waiting_since = None;
        let (Some(c), Some(staged)) = (self.upd.available.clone(), self.upd.staged.clone()) else { return };
        let install_dir = match std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
            Some(d) => d,
            None => return self.set_update("error", "cannot tell where the console is installed"),
        };
        let key = |p: &std::path::Path| crate::workdir::key(&p.to_string_lossy());
        let static_dir = key(&self.upd.static_dir).starts_with(&key(&install_dir)).then(|| self.upd.static_dir.clone());
        let dir = self.updates_dir();
        let plan = Plan {
            install_dir,
            staged_dir: staged,
            backup_dir: dir.join("backup"),
            static_dir,
            port: self.upd.port,
            cwd: std::env::current_dir().unwrap_or_else(|_| self.state_dir.clone()),
            log: self.state_dir.join("web.log"),
            result: dir.join("last.json"),
            from: updater::current(),
            to: c.build.clone(),
            changes: c.changes.clone(),
            health_secs: self.upd.health_secs,
            how: c.how.clone(),
        };
        match updater::start_apply(&plan, &dir) {
            Ok(()) => {
                self.set_update("applying", &format!("installing {}; the console restarts in a moment", c.build.label()));
                self.emit(json!({"type": "toast", "level": "info", "text": format!("Updating to {}: the console restarts in a moment", c.build.label())}));
            }
            Err(e) => {
                self.upd.staged = None;
                self.set_update("error", &format!("could not start the update: {e}"));
            }
        }
    }

    /// The outcome of the last update, once: a card in the main chat.
    fn report_last_update(&mut self) {
        let p = self.updates_dir().join("last.json");
        let Some(mut o) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Outcome>(&t).ok()) else { return };
        if o.reported {
            return;
        }
        o.reported = true;
        let _ = std::fs::write(&p, serde_json::to_string_pretty(&o).unwrap_or_default());
        let n = o.changes.len();
        self.update_card(json!({
            "kind": "update", "state": o.state, "from": o.from.label(), "to": o.to.label(), "channel": o.to.channel,
            "changes": o.changes, "count": n, "message": o.message, "how": o.how, "at": o.at,
        }));
        let msg = match o.state.as_str() {
            "updated" => format!("updated to {}", o.to.label()),
            _ => format!("the update to {} was rolled back: {}", o.to.label(), o.message),
        };
        self.upd.message = msg;
        self.upd.status = if o.state == "updated" { "up_to_date".into() } else { "error".into() };
    }
}
