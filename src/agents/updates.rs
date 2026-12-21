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
    now: bool,
    last_counts: (usize, usize),
    last_progress: Instant,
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
            now: false,
            last_counts: (0, 0),
            last_progress: Instant::now(),
            tick: Instant::now(),
            reported: false,
            src: Source::new(&cfg.update_repo, cfg.update_base.as_deref()),
            health_secs: cfg.update_health_secs,
            max_wait_ms: cfg.update_max_wait_mins * 60_000,
            port: if cfg.host_addr.is_some() || cfg.host_bin.is_some() { 0 } else { cfg.port },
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
        let (active, held) = self.update_counts();
        json!({
            "type": "update_status",
            "current": cur, "current_label": cur.label(),
            "settings": self.upd.settings,
            "status": self.upd.status, "message": self.upd.message,
            "available": self.upd.available.as_ref().map(|c| json!({"build": c.build, "label": c.build.label(), "changes": c.changes, "how": c.how})),
            "last_check": self.upd.last_check,
            "target": updater::target(),
            "can_apply": self.upd.port != 0, "supports_restart": true,
            "active": active, "held": held, "now": self.upd.now,
            "recovering": self.store.tree.upgrade.is_some() && self.upd.status != "applying",
            "waiting_since": self.upd.waiting_since,
        })
    }

    fn update_counts(&self) -> (usize, usize) {
        let mut active = 0;
        let mut held = 0;
        for r in self.rt.values() {
            active += usize::from(r.turn);
            held += r.approvals.len();
        }
        (active, held)
    }

    fn emit_update(&mut self) {
        self.upd.last_counts = self.update_counts();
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
                if self.upd.busy || self.upd.waiting_since.is_some() {
                    return Err("Finish or cancel the pending upgrade first".into());
                }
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
            ClientOp::UpdateInstall { now } => self.update_install(now)?,
            ClientOp::UpdateRestart { now } => {
                if self.upd.port == 0 {
                    return Err("Restart requires a fixed port and bundled engine host".into());
                }
                if self.upd.busy || self.upd.available.is_some() || !matches!(self.upd.status.as_str(), "up_to_date" | "error" | "waiting") {
                    return Err("Check for updates before restarting the current version".into());
                }
                self.upd.now = now;
                self.upd.waiting_since.get_or_insert(now_ms());
                self.set_update("waiting", "Restart ready");
            }
            ClientOp::UpdateCancel if self.upd.waiting_since.take().is_some() => {
                self.upd.now = false;
                if self.upd.available.is_some() {
                    self.set_update("available", "Upgrade cancelled. The downloaded build is ready.");
                } else {
                    self.set_update("idle", "Restart cancelled. Check again to restart.");
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Looks for a newer build on the channel, off the actor. `auto`: install it if found.
    pub(super) fn update_check(&mut self, auto: bool) {
        if self.upd.busy || self.upd.waiting_since.is_some() {
            return;
        }
        self.upd.staged = None;
        self.upd.available = None;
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
                    Some(m) if m.build.commit.is_empty() => {
                        return Err(format!("Incomplete {channel} release information"));
                    }
                    // a release that is not newer: up to date
                    Some(m) if !updater::is_newer(&cur, &m.build) => return Ok(None),
                    Some(m) if m.assets.contains_key(updater::target()) => {
                        return Ok(Some(Candidate { build: m.build.clone(), changes: m.changes.clone(), how: "artifact".into(), manifest: Some(m) }));
                    }
                    _ => {}
                }
                // no release (or none for this platform): the channel's source
                let url = src.git_url().ok_or_else(|| format!("No {channel} release for {}", updater::target()))?;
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
                    let _ = self.update_install(false);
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
    pub(super) fn update_install(&mut self, now: bool) -> Result<(), String> {
        let c = self.upd.available.clone().ok_or("no update is available; check first")?;
        if self.upd.port == 0 {
            return Err("this console was started with PORT=0, so it cannot restart itself; set PORT".into());
        }
        if self.upd.busy {
            return Err("an update check or download is already running".into());
        }
        self.upd.now = now;
        if self.upd.staged.is_some() {
            self.upd.waiting_since.get_or_insert(now_ms());
            self.set_update("waiting", "Upgrade ready");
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
                self.set_update("waiting", "Upgrade ready");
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
        let actionable = self.upd.available.is_some() || matches!(self.upd.status.as_str(), "up_to_date" | "error" | "waiting");
        if actionable && self.upd.last_progress.elapsed().as_millis() >= 500 {
            self.upd.last_progress = Instant::now();
            if self.upd.last_counts != self.update_counts() { self.emit_update(); }
        }
        if self.upd.tick.elapsed().as_millis() < if self.upd.waiting_since.is_some() { 300 } else { 5000 } {
            return;
        }
        self.upd.tick = Instant::now();
        let now = chrono::Local::now();
        let day = now.format("%Y-%m-%d").to_string();
        let minute = now.format("%H").to_string().parse::<u32>().unwrap_or(0) * 60 + now.format("%M").to_string().parse::<u32>().unwrap_or(0);
        if updater::due(&self.upd.settings, &self.upd.last_day, &day, minute) && !self.upd.busy && self.upd.waiting_since.is_none() {
            self.upd.last_day = day;
            self.save_update_settings();
            if self.upd.staged.is_some() {
                self.upd.now = false;
                self.upd.waiting_since = Some(now_ms());
                self.set_update("waiting", "Upgrade ready");
            } else {
                self.update_check(true);
            }
        }
        let Some(since) = self.upd.waiting_since else { return };
        // Never abandon an approval, question, explicit stop, or in-flight folder operation.
        let blocked = self.spawning > 0 || !self.closing.is_empty() || self.rt.values().any(|r|
            !r.approvals.is_empty() || r.compacting.is_some() || (r.turn && (!self.upd.now || r.interrupted)));
        if !blocked {
            self.apply_update();
        } else if now_ms().saturating_sub(since) > self.upd.max_wait_ms {
            self.upd.waiting_since = None;
            self.upd.now = false;
            let Some(c) = &self.upd.available else {
                self.set_update("idle", "Restart timed out waiting for agents. Check again to restart.");
                return;
            };
            let label = c.build.label();
            let msg = format!("{label} is downloaded but agents have been busy for {} hours, so it was not installed. It tries again at the next daily check, or install it from Settings > Updates.", self.upd.max_wait_ms / 3_600_000);
            self.set_update("available", &msg);
            self.update_card(json!({"kind": "update", "state": "waiting", "from": updater::current().label(), "to": label, "message": msg}));
        }
    }

    fn apply_update(&mut self) {
        self.upd.waiting_since = None;
        let from = updater::current();
        let (to, changes, how) = match (&self.upd.available, &self.upd.staged) {
            (Some(c), Some(_)) => (c.build.clone(), c.changes.clone(), c.how.clone()),
            (None, None) => (from.clone(), vec![], "restart".into()),
            _ => return self.set_update("error", "Update changed. Check again before restarting."),
        };
        let install_dir = match std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
            Some(d) => d,
            None => return self.set_update("error", "cannot tell where the console is installed"),
        };
        let key = |p: &std::path::Path| crate::workdir::key(&p.to_string_lossy());
        let static_dir = key(&self.upd.static_dir).starts_with(&format!("{}/", key(&install_dir))).then(|| self.upd.static_dir.clone());
        let dir = self.updates_dir();
        let plan = Plan {
            install_dir,
            state_dir: self.state_dir.clone(),
            host_pid: std::process::id(),
            staged_dir: self.upd.staged.clone(),
            backup_dir: dir.join("backup"),
            static_dir,
            port: self.upd.port,
            cwd: std::env::current_dir().unwrap_or_else(|_| self.state_dir.clone()),
            log: self.state_dir.join("web.log"),
            result: dir.join("last.json"),
            from,
            to,
            changes,
            health_secs: self.upd.health_secs,
            how,
        };
        let active = self.rt.iter().filter(|(_, r)| r.turn && !r.interrupted).map(|(id, r)| {
            let last = r.last_send.as_ref();
            let images = last.map(|(_, images)| images.clone()).unwrap_or_default();
            let report = last.filter(|_| r.report_only).map(|(text, _)| text.clone());
            (id.clone(), crate::protocol::UpgradeTurn { images, report })
        }).collect();
        // The actor stops accepting mutations at this boundary. The same atomic
        // tree write covers active turns, queued messages, their images and inboxes.
        self.store.tree.upgrade = Some(crate::protocol::UpgradeCheckpoint { at: now_ms(), active });
        match self.store.write_tree().and_then(|_| updater::start_apply(&plan, &dir)) {
            Ok(()) => {
                self.set_update("applying", "Saving chats and backing up state before restarting both services");
                self.emit(json!({"type": "toast", "level": "info", "text": format!("Restarting Agent Console with {}", plan.to.label())}));
            }
            Err(e) => {
                self.store.tree.upgrade = None;
                self.store.mark_dirty();
                self.upd.staged = None;
                self.set_update("error", &format!("could not prepare to restart: {e}"));
            }
        }
    }

    // The old actor is frozen until shutdown. A new actor waits for the
    // applier's verdict, so a build about to roll back never executes a prompt.
    pub(super) fn tick_recovery(&mut self) {
        if self.mcp.is_none() || self.upd.last_progress.elapsed().as_millis() < 200 { return; }
        self.upd.last_progress = Instant::now();
        let Some(checkpoint) = &self.store.tree.upgrade else { return };
        let old = self.upd.status == "applying";
        let dir = self.updates_dir();
        if !old && !self.upd.reported {
            let ready = json!({"pid":std::process::id(), "commit":updater::current().commit});
            if std::fs::write(dir.join("ready.json"), ready.to_string()).is_err() { return; }
            self.upd.reported = true;
        }
        let verdict = std::fs::read(dir.join("last.json")).ok()
            .and_then(|v|serde_json::from_slice::<Outcome>(&v).ok())
            .filter(|o|o.at >= checkpoint.at);
        // A machine reboot can interrupt the applier. Once its grace period
        // has elapsed a manually restarted healthy host can still recover.
        if verdict.is_none() && now_ms().saturating_sub(checkpoint.at) < (self.upd.health_secs * 2 + 180) * 1000 { return; }
        if !old {
            let ids: Vec<_> = checkpoint.active.keys().cloned().collect();
            // Close interrupted tool rows, without offering a second manual Resume.
            for id in ids { self.store.all(&id); }
        }
        let checkpoint = self.store.tree.upgrade.take().unwrap();
        if !old {
            // Also cover upgrades from releases without crash checkpoints.
            for (id, turn) in &checkpoint.active {
                self.store.tree.recovery.entry(id.clone()).or_insert_with(|| crate::protocol::Recovery::Active {
                    user: None, turn: turn.clone(), attempts: 0, blocked: false,
                });
            }
        }
        if let Err(e) = self.store.write_tree() {
            self.store.tree.upgrade = Some(checkpoint);
            tracing::error!("cannot claim upgrade checkpoint: {e}");
            return;
        }
        if !old {
            let pending: Vec<_> = self.store.tree.nodes.iter()
                .filter(|n| !n.archived && !n.readonly && (!n.queue.is_empty() || n.inbox.iter().any(|i| i["wake"] == true)))
                .filter(|n| !checkpoint.active.contains_key(&n.id))
                .map(|n| n.id.clone()).collect();
            for (id, turn) in checkpoint.active {
                let restart = verdict.as_ref().is_some_and(|o| o.how == "restart");
                self.resume_saved_turn(&id, turn, if restart { "Resumed after console restart" } else { "Resumed after console upgrade" });
            }
            for id in pending { self.flush_queue(&id); }
            self.store.flush_tree();
        }
        self.upd.staged = None;
        self.upd.available = None;
        self.upd.now = false;
        if verdict.is_some() { self.report_last_update(); }
        else { self.set_update("error", "Upgrade result unavailable. Check the running version."); }
    }

    pub(super) fn resume_saved_turn(&mut self, id: &str, turn: crate::protocol::UpgradeTurn, status: &str) {
        let Some(n) = self.store.get_mut(id).filter(|n| !n.archived && !n.readonly) else { return };
        // Refresh the bounded summary and transcript tail even for native sessions.
        // Dispatch a continuation, never a second copy of the user's request.
        n.context_mark = None;
        let resume = n.session_id.is_some();
        self.start(id, resume);
        if !self.alive(id) {
            self.recovery_failed(id, "The engine could not start after restarting.");
            return;
        }
        let r = self.rt.get_mut(id).unwrap();
        r.turn = true;
        r.turn_started = Some(Instant::now());
        r.live_index += 1;
        self.record(id, json!({"kind":"status", "text":status}));
        self.set_status(id, "working");
        self.emit(json!({"type":"turn","node":id,"state":"start"}));
        self.task_turn_started(id);
        let instruction = "The console restarted during your turn. Continue the unfinished request from the conversation above. Check completed work and any interrupted tool results before proceeding. Do not repeat completed actions. If the outcome of any side effect is uncertain, stop and get user confirmation before retrying. Respect all existing approval holds.";
        let mut text = instruction.to_owned();
        if let Some(report) = turn.report {
            // Keep just the original report across successive upgrades.
            let report = report.strip_suffix(instruction).unwrap_or(&report).trim_end();
            text = crate::context::prepend(report, text);
            self.rt.get_mut(id).unwrap().report_only = true;
        }
        self.dispatch(id, text, turn.images);
        self.arm_idle(id);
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
            "restarted" => format!("Restarted {}", o.to.label()),
            "failed" => o.message,
            _ => format!("the update to {} was rolled back: {}", o.to.label(), o.message),
        };
        let status = match o.state.as_str() {
            "updated" => "up_to_date",
            "restarted" => "idle",
            _ => "error",
        };
        self.set_update(status, &msg);
    }
}
