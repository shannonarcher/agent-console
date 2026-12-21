//! Routines in the manager (the record is in routines.rs): firing them on their trigger,
//! the short-lived child that does a run's work and whose final message lands in the
//! owner's chat as a routine report (or nothing, in quiet mode), the direct mode that sends
//! the prompt into the owner's own conversation, catch-up after the console was down, the
//! webhook delivery, and the MCP tools and UI ops that manage routines.
use serde_json::{json, Value};

use super::spawn::SpawnReply;
use super::Manager;
use crate::automation::{now_ms, Zone};
use crate::bus::Client;
use crate::protocol::ClientOp;
use crate::routines::{Missed, Routine, Run, Spec, Trigger};

/// Finished run children kept per routine (older ones are removed; their history stays
/// searchable under archived/).
const KEEP_RUN_CHILDREN: usize = 5;

/// Runs per routine in hello and routine broadcasts.
const RUNS_SHOWN: usize = 5;

/// The answer a routine run gets to a question: nobody is there to answer it (B22).
pub(super) const UNATTENDED_ANSWER: &str = "No one is watching this routine run, so no one can answer. Decide yourself with your best judgment, say what you decided and why in your report, and carry on.";

/// What a routine's running run is waiting on: the oldest open card in the run's child or
/// its children.
pub(super) struct Waiting {
    pub node: String,
    pub title: String,
    pub since: std::time::Instant,
    pub since_ms: u64,
}

/// Routine reports waiting in an agent's inbox for its next turn: an owner that is not
/// talked to between runs would otherwise collect every one (B24). The reports themselves
/// stay in its chat; the next turn hears the latest few and how many more there were.
const INBOX_REPORTS: usize = 10;

pub(super) fn cap_routine_reports(inbox: &mut Vec<Value>) {
    let reports: Vec<usize> = inbox.iter().enumerate().filter(|(_, e)| e["kind"] == "routine").map(|(i, _)| i).collect();
    if reports.len() <= INBOX_REPORTS {
        return;
    }
    let drop: std::collections::HashSet<usize> = reports[..reports.len() - INBOX_REPORTS].iter().copied().collect();
    let mut more = inbox.iter().find(|e| e["kind"] == "routine_more").and_then(|e| e["n"].as_u64()).unwrap_or(0);
    more += drop.len() as u64;
    let mut i = 0;
    inbox.retain(|e| {
        let keep = !drop.contains(&i) && e["kind"] != "routine_more";
        i += 1;
        keep
    });
    let text = format!("[routine reports] {more} older routine report{} came in while you were not talking; they are in your chat. The latest follow.", if more == 1 { "" } else { "s" });
    inbox.insert(0, json!({"kind": "routine_more", "n": more, "text": text, "wake": false}));
}

/// A run's final message that means "nothing to report" (quiet mode).
pub(super) fn is_quiet(text: &str) -> bool {
    let t = text.trim();
    t.is_empty() || t.to_ascii_lowercase().starts_with("[quiet]")
}

/// "10 min", or "3 s" under a minute.
fn minutes_text(mins: f64) -> String {
    if mins < 1.0 {
        format!("{:.0} s", mins * 60.0)
    } else {
        format!("{mins:.0} min")
    }
}

fn one_line(s: &str, max: usize) -> String {
    crate::tasks::one_line(s, max)
}

/// A time: unix ms, RFC 3339, or "YYYY-MM-DD HH:MM" on the routine's clock.
fn parse_time(s: &str, zone: &Zone) -> Result<u64, String> {
    use chrono::{Datelike, Timelike};
    let s = s.trim();
    if let Ok(n) = s.parse::<u64>() {
        return Ok(n);
    }
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(t.timestamp_millis().max(0) as u64);
    }
    for f in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(n) = chrono::NaiveDateTime::parse_from_str(s, f) {
            return zone.at(n.year(), n.month(), n.day(), n.hour(), n.minute()).ok_or_else(|| format!("{s} does not exist on that clock"));
        }
    }
    Err(format!("cannot read the time {s:?}: use \"YYYY-MM-DD HH:MM\" (in the routine's timezone) or RFC 3339"))
}

/// The routine fields from a tool call or a UI op. Triggers: `schedule` (cron, with
/// `timezone` and `flexible_minutes`), `at` or `in_minutes` (a one-off), `webhook: true`,
/// or a `trigger` object as stored.
fn spec_from(args: &Value) -> Result<Spec, String> {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string());
    let b = |k: &str| args.get(k).and_then(|v| v.as_bool());
    let tz = s("timezone").or_else(|| s("tz")).unwrap_or_default();
    let zone = Zone::parse(&tz)?;
    let flexible = args.get("flexible_minutes").or_else(|| args.get("flexible")).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let trigger = if let Some(t) = args.get("trigger").filter(|t| t.is_object()) {
        let mut t = t.clone();
        if t["kind"] == "once" {
            if let Some(at) = t["at"].as_str() {
                let z = Zone::parse(t["tz"].as_str().unwrap_or(""))?;
                t["at"] = json!(parse_time(at, &z)?);
            }
        }
        Some(serde_json::from_value::<Trigger>(t).map_err(|e| format!("bad trigger: {e}"))?)
    } else if let Some(c) = s("schedule").or_else(|| s("cron")).filter(|c| !c.is_empty()) {
        Some(Trigger::Cron { cron: c.split_whitespace().collect::<Vec<_>>().join(" "), tz, flexible })
    } else if let Some(at) = s("at").filter(|a| !a.is_empty()) {
        Some(Trigger::Once { at: parse_time(&at, &zone)?, tz })
    } else if let Some(m) = args.get("in_minutes").and_then(|v| v.as_f64()) {
        Some(Trigger::Once { at: now_ms() + (m.max(0.0) * 60_000.0) as u64, tz })
    } else if b("webhook") == Some(true) {
        Some(Trigger::Webhook {})
    } else if let Some(p) = args.get("poll").filter(|p| p.is_object()) {
        let every = p.get("every_seconds").or_else(|| p.get("every")).and_then(|v| v.as_u64())
            .or_else(|| p.get("every_minutes").and_then(|v| v.as_f64()).map(|m| (m * 60.0).round() as u64))
            .unwrap_or(300);
        Some(Trigger::Poll {
            command: p.get("command").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
            every,
            backfill: p.get("backfill").and_then(|v| v.as_bool()).unwrap_or(false),
        })
    } else {
        None
    };
    let expires = match args.get("expires") {
        Some(Value::Null) => Some(None),
        Some(Value::String(x)) if x.trim().is_empty() => Some(None),
        Some(Value::String(x)) => Some(Some(parse_time(x, &zone)?)),
        Some(Value::Number(n)) => Some(n.as_u64()),
        _ => args.get("expires_in_days").and_then(|v| v.as_f64()).map(|d| Some(now_ms() + (d * 86_400_000.0) as u64)),
    };
    let opt = |k: &str| s(k).map(|v| Some(v).filter(|v| !v.is_empty()));
    Ok(Spec {
        name: s("name"),
        prompt: s("prompt"),
        trigger,
        enabled: b("enabled").or_else(|| b("paused").map(|p| !p)),
        expires,
        mode: s("mode").filter(|m| !m.is_empty()),
        quiet: b("quiet"),
        model: opt("model"),
        project: opt("project"),
        cursor: match args.get("cursor") {
            Some(Value::Null) => Some(None),
            Some(Value::String(c)) => Some(Some(c.trim().to_string()).filter(|c| !c.is_empty())),
            _ => None,
        },
        headers: args.get("headers").map(|h| h.as_str().map(|t| t.to_string()).filter(|t| !t.trim().is_empty())),
        card_timeout: match args.get("card_timeout_minutes") {
            Some(Value::Null) => Some(None),
            Some(Value::String(x)) if x.trim().is_empty() => Some(None),
            Some(Value::String(x)) => Some(Some(x.trim().parse::<f64>().map_err(|_| format!("card_timeout_minutes: {x:?} is not a number"))?)),
            Some(v) => Some(Some(v.as_f64().ok_or("card_timeout_minutes is a number of minutes")?)),
            None => None,
        },
    })
}

/// A poll trigger runs a command on this machine with no approval card, so only the user
/// sets one up (Routines tab or websocket), never an agent through MCP.
fn no_poll_from_agents(spec: &Spec) -> Result<(), String> {
    if matches!(spec.trigger, Some(Trigger::Poll { .. })) {
        return Err("a poll trigger runs a command on this machine, so only the user can set one up (in the console's Routines tab)".into());
    }
    Ok(())
}

/// A finished poll command: its output, or why it failed.
pub(crate) struct PollDone {
    pub id: String,
    pub result: Result<String, String>,
}

/// How long a poll command may run.
const POLL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Runs a poll routine's command in its scratch folder, with `shell` (POLL_SHELL): `sh -c`
/// by default, `cmd /C` on Windows; `powershell`/`pwsh` get `-NoProfile -Command`, any other
/// shell `-c` (e.g. `bash` from Git for Windows, for the same commands as macOS and Linux).
async fn run_poll(command: String, cwd: std::path::PathBuf, shell: Option<String>) -> Result<String, String> {
    use tokio::process::Command;
    let _ = std::fs::create_dir_all(&cwd);
    let shell = shell.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| if cfg!(windows) { "cmd".into() } else { "sh".into() });
    let base = std::path::Path::new(&shell).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mut cmd = Command::new(&shell);
    match base.as_str() {
        "cmd" => {
            cmd.arg("/C");
            // cmd.exe parses its own command line: hand it over exactly as written
            #[cfg(windows)]
            cmd.raw_arg(&command);
            #[cfg(not(windows))]
            cmd.arg(&command);
        }
        "powershell" | "pwsh" => {
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &command]);
        }
        _ => {
            cmd.args(["-c", &command]);
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd.current_dir(&cwd).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = match tokio::time::timeout(POLL_TIMEOUT, cmd.output()).await {
        Err(_) => return Err(format!("the poll command took longer than {}s", POLL_TIMEOUT.as_secs())),
        Ok(Err(e)) => return Err(format!("could not run the poll command: {e}")),
        Ok(Ok(o)) => o,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let why = err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no error output");
        return Err(format!("the poll command failed ({}): {}", out.status, one_line(why, 200)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Manager {
    /// "Run now" on a poll routine checks for new events at once (a run needs an event).
    fn poll_now(&mut self, rid: &str) -> bool {
        if !matches!(self.routines.get(rid).map(|r| &r.trigger), Some(Trigger::Poll { .. })) {
            return false;
        }
        self.start_polls(&[rid.to_string()]);
        true
    }

    /// Poll routines that are due: their commands start off the actor.
    fn start_polls(&mut self, due: &[String]) {
        for rid in due {
            if self.polling.contains(rid) {
                continue;
            }
            let Some(command) = self.routines.start_poll(rid) else { continue };
            self.polling.insert(rid.clone());
            let cwd = std::path::PathBuf::from(self.routine_folder(rid));
            let tx = self.poll_tx.clone();
            let id = rid.clone();
            let shell = std::env::var("POLL_SHELL").ok();
            tokio::spawn(async move {
                let result = run_poll(command, cwd, shell).await;
                let _ = tx.send(PollDone { id, result });
            });
        }
    }

    /// A poll finished: new events wait for runs (one at a time, in order).
    pub(super) fn finish_poll(&mut self, done: PollDone) {
        self.polling.remove(&done.id);
        let events = done.result.and_then(|out| crate::routines::parse_events(&out));
        if let Err(e) = &events {
            tracing::info!("routine {}: poll failed: {e}", done.id);
        }
        self.routines.poll_result(&done.id, events);
        self.fire_events();
        self.emit_routines();
    }

    /// Starts a run for the next waiting event of every poll routine that is free.
    fn fire_events(&mut self) -> bool {
        let mut fired = false;
        for rid in self.routines.with_events() {
            if let Some(ev) = self.routines.next_event(&rid) {
                let _ = self.fire_routine(&rid, "event", Some(serde_json::to_string_pretty(&ev).unwrap_or_default()));
                fired = true;
            }
        }
        fired
    }

    pub(super) fn routine_json(&self, r: &Routine) -> Value {
        let mut v = json!(r);
        // the ids a poll has seen stay on the server; the UI gets counts
        if let Some(p) = v.get_mut("poll") {
            *p = json!({"seen": r.poll.seen.len(), "queued": r.poll.queue.len(), "polled": r.poll.polled, "last_poll": r.poll.last_poll, "error": r.poll.error});
        }
        // the last few runs only (B25): the whole history is asked for with routine_runs
        if r.runs.len() > RUNS_SHOWN {
            v["runs"] = json!(r.runs[r.runs.len() - RUNS_SHOWN..]);
        }
        v["when"] = json!(r.when());
        if matches!(r.trigger, Trigger::Webhook {}) {
            v["url"] = json!(format!("{}/hooks/{}", self.hooks_base(), r.id));
        }
        if matches!(r.trigger, Trigger::Watch { .. }) {
            v["has_headers"] = json!(self.routines.headers_path(&r.id).is_some());
        }
        if let Some(n) = r.next_run {
            v["next_text"] = json!(r.zone().show(n));
        }
        // a run waiting on a card: the routine needs you (and stops waiting at stops_at)
        if let Some(w) = r.running().and_then(|run| self.run_waiting(run)) {
            let mins = self.card_timeout_of(r);
            v["waiting"] = json!({
                "node": w.node,
                "what": w.title,
                "since": w.since_ms,
                "since_text": r.zone().clock(w.since_ms),
                "stops_at": (mins > 0.0).then(|| w.since_ms + (mins * 60_000.0) as u64),
            });
        }
        v
    }

    /// The routine run `id` belongs to (it is the run's child, or one of that child's
    /// children): (the run's child, the run id).
    pub(super) fn routine_run_of(&self, id: &str) -> Option<(String, String)> {
        let mut at = self.store.get(id);
        for _ in 0..32 {
            let n = at?;
            if let Some(run) = &n.routine {
                return Some((n.id.clone(), run.clone()));
            }
            at = self.store.get(n.parent.as_deref()?);
        }
        None
    }

    /// The oldest open card of a running run (in its child or the child's children).
    pub(super) fn run_waiting(&self, run: &Run) -> Option<Waiting> {
        let child = run.child.as_deref()?;
        let mut ids = vec![child.to_string()];
        ids.extend(self.store.descendants(child));
        ids.iter()
            .filter_map(|id| self.rt.get(id).map(|r| (id, r)))
            .flat_map(|(id, r)| r.approvals.values().map(move |p| (id, p)))
            .min_by_key(|(_, p)| p.since_ms)
            .map(|(id, p)| Waiting { node: id.clone(), title: p.title.clone(), since: p.since, since_ms: p.since_ms })
    }

    /// Minutes a run of `r` may wait on a card (0: no limit).
    fn card_timeout_of(&self, r: &Routine) -> f64 {
        r.card_timeout.unwrap_or(self.routine_card_timeout_mins).max(0.0)
    }

    pub(super) fn routines_json(&self) -> Value {
        json!(self.routines.list.iter().map(|r| self.routine_json(r)).collect::<Vec<_>>())
    }

    pub(super) fn emit_routines(&mut self) {
        let v = json!({"type": "routines", "routines": self.routines_json()});
        self.emit(v);
    }

    /// The routine's scratch folder: reused by each run that has no project.
    fn routine_folder(&self, rid: &str) -> String {
        self.state_dir.join("routines").join(rid).join("work").to_string_lossy().to_string()
    }

    /// Fires a routine: a run in a fresh child of its owner (or, in direct mode, a turn in the
    /// owner's conversation). A run while the previous one still works is skipped.
    pub(super) fn fire_routine(&mut self, rid: &str, how: &str, payload: Option<String>) -> Result<Run, String> {
        let r = self.routines.get(rid).cloned().ok_or("no such routine")?;
        let Some(owner) = self.store.get(&r.owner).cloned().filter(|o| !o.archived) else {
            let run = self.routines.begin_run(rid, how, "failed", "its owner agent is gone or archived");
            self.emit_routines();
            return run.ok_or_else(|| "no such routine".into());
        };
        // dreaming runs only when the project's sessions have new user messages
        if let Some(why) = self.dream_skip_reason(&r.name, how) {
            let run = self.routines.begin_run(rid, how, "skipped", &why).unwrap();
            self.emit_routines();
            return Ok(run);
        }
        if let Some(prev) = r.running() {
            // say why, so a stuck routine is never skipped silently (B22)
            let why = match self.run_waiting(prev) {
                Some(w) => format!("the previous run is waiting on you since {}: {}", r.zone().clock(w.since_ms), one_line(&w.title, 120)),
                None => format!("the previous run is still working (started {})", r.zone().clock(prev.at)),
            };
            let run = self.routines.begin_run(rid, how, "skipped", &why).unwrap();
            self.emit_routines();
            return Ok(run);
        }
        // what fired it, for the run's prompt (a webhook body, watched values, a message)
        let text = match &payload {
            Some(p) if how == "watch" || how == "message" => format!("{}\n\n{p}", r.prompt),
            Some(p) => format!("{}\n\n{}:\n```json\n{p}\n```", r.prompt, if how == "event" { "New event" } else { "Webhook delivery" }),
            None => r.prompt.clone(),
        };
        if r.mode == "direct" {
            let run = self.routines.begin_run(rid, how, "sent", &format!("sent into {}'s conversation", owner.title)).unwrap();
            if let Err(e) = self.send(&owner.id, format!("[routine \"{}\"] {text}", r.name)) {
                self.routines.set_run(&run.id, |x| {
                    x.outcome = "failed".into();
                    x.summary = e.clone();
                });
            }
            self.emit_routines();
            return Ok(run);
        }
        let run = self.routines.begin_run(rid, how, "running", "").unwrap();
        // the run is the owner at work (B27): its model, effort and profile, in its folder
        // (or a worktree of the routine's project); the routine's model wins if it names one
        let model = r.model.clone().unwrap_or_else(|| owner.model.clone());
        let (cwd, direct) = match &r.project {
            Some(p) => (p.clone(), false),
            None => (owner.cwd.clone(), true),
        };
        // notes kept between runs: the routine's own folder, and the one all of the owner's routines share
        let _ = std::fs::create_dir_all(self.routine_folder(rid));
        let _ = std::fs::create_dir_all(self.shared_dir(&owner.id));
        let reply = SpawnReply::Routine { run: run.id.clone(), text, direct };
        self.begin_spawn(
            Some(owner.id.clone()),
            &owner.engine.clone(),
            Some(model),
            (owner.engine != "antigravity").then(|| owner.effort.clone()),
            Some(r.name.clone()),
            Some(cwd),
            false,
            None,
            Some("routine"),
            owner.profile.clone(),
            reply,
        );
        self.emit_routines();
        Ok(run)
    }

    /// The run's child exists: a task tracks it, and it gets the routine's prompt.
    pub(super) fn finish_routine_spawn(&mut self, id: &str, run_id: &str, text: &str) {
        let rid = run_id.split('#').next().unwrap_or("").to_string();
        let name = self.routines.get(&rid).map(|r| r.name.clone()).unwrap_or_default();
        let owner = self.store.get(id).and_then(|n| n.parent.clone());
        let task = self.tasks.create(&format!("Routine: {name}"), Some(id), owner.as_deref(), true, "queued", text).id;
        self.routines.set_run(run_id, |x| {
            x.child = Some(id.to_string());
            x.task = Some(task.clone());
        });
        self.emit_tasks();
        if let Err(e) = self.send(id, text.to_string()) {
            self.routine_failed(run_id, &e);
        }
        self.emit_routines();
    }

    pub(super) fn routine_failed(&mut self, run_id: &str, why: &str) {
        let task = self.routines.set_run(run_id, |x| {
            x.outcome = "failed".into();
            x.summary = one_line(why, 240);
            x.ended = Some(now_ms());
        });
        if let Some(t) = task.and_then(|(_, run)| run.task) {
            self.move_task(&t, "failed", why);
        }
        self.emit_routines();
    }

    /// The routine a run child is doing, for its system prompt.
    pub(super) fn routine_prompt(&self, n: &crate::protocol::TreeNode) -> Option<String> {
        let run_id = n.routine.as_deref()?;
        let r = self.routines.get(run_id.split('#').next()?)?;
        let how = r.runs.iter().find(|x| x.id == run_id).map(|x| x.how.clone()).unwrap_or_default();
        let owner = self.store.get(&r.owner).map(|o| o.title.clone()).unwrap_or_else(|| r.owner.clone());
        let mut s = format!(
            "You are one run of the routine \"{name}\" ({rid}), owned by \"{owner}\" ({oid}); this run was triggered by: {how}. Do the routine's work \
on your own (nobody is watching this chat), then end your turn with a short report. Your final message is posted into {owner}'s chat as a \
routine report the user reads, so write it for them: the result first, in a few lines, then anything that needs their decision. You work as \
{owner}, in {where_}. The folder {notes} is this routine's own and is kept between runs, so you can leave notes there for the next run (for \
example the last state you saw, to tell what changed). The folder {shared} is shared by every routine of {owner} and kept too: use it for notes \
other routines should see (for example a log one routine appends to and another reads); writing files there never asks for approval. The \
user's projects are under {projects}. Do not push, merge or change a project's main checkout unless the routine says to. The user's shared \
memory is below.",
            name = r.name,
            rid = r.id,
            oid = r.owner,
            where_ = if r.project.is_some() { format!("a worktree of the routine's project, {}", n.cwd) } else { format!("its folder {}", n.cwd) },
            notes = self.routine_folder(&r.id),
            shared = self.shared_dir(&r.owner).display(),
            projects = self.projects.path().display(),
        );
        s.push_str(" To resume where this run stops (for example after the last message you handled in a channel, or the newest item you saw), end your final message with a line `[cursor] <value>`; the next run is given it and the line is left out of the report.");
        match &r.cursor {
            Some(c) => s.push_str(&format!(" The previous run's cursor: `{c}`. Start after it.")),
            None => s.push_str(" There is no cursor yet: this is the first run, or no run left one."),
        }
        let mins = self.card_timeout_of(r);
        s.push_str(" Nobody can answer you during a run: questions to the user get the answer \"decide yourself\", and commands that need an approval wait for nobody");
        if mins > 0.0 {
            s.push_str(&format!(" (a run waiting {} on one is stopped and fails)", minutes_text(mins)));
        }
        s.push('.');
        if r.quiet {
            s.push_str(" Quiet mode: if there is nothing worth telling the user (nothing changed, nothing failed, nothing new), reply with exactly [quiet] and nothing else; the run then ends without a report.");
        }
        Some(s)
    }

    /// A run child's turn ended: its final message becomes the routine report in the
    /// owner's chat (or nothing, in quiet mode), the run and its task are closed, and the
    /// child is ended and tucked away.
    pub(super) fn routine_turn_ended(&mut self, id: &str, reason: &str, ok: bool) {
        let Some(n) = self.store.get(id).cloned() else { return };
        let Some(run_id) = n.routine.clone() else { return };
        let rid = run_id.split('#').next().unwrap_or("").to_string();
        let Some(r) = self.routines.get(&rid).cloned() else { return };
        let Some(run) = r.runs.iter().find(|x| x.id == run_id).cloned().filter(|x| x.outcome == "running") else { return };
        let interrupted = self.rt.get_mut(id).map(|x| std::mem::take(&mut x.interrupted)).unwrap_or(false);
        let stop_reason = self.rt.get_mut(id).and_then(|x| x.stop_reason.take());
        if !interrupted && stop_reason.is_none() && !self.busy_children_of(id).is_empty() {
            return; // its own children report to it first; their reports wake it
        }
        // a `[cursor] ...` line is for the next run, not for the report
        let (text, cursor) = crate::routines::take_cursor(&self.last_turn_text(id).unwrap_or_default());
        if let Some(c) = cursor.filter(|_| ok && !interrupted) {
            self.routines.set_cursor(&rid, c);
        }
        let (outcome, summary) = if interrupted || stop_reason.is_some() {
            ("failed", stop_reason.unwrap_or_else(|| "stopped before it finished".to_string()))
        } else if !ok {
            ("failed", format!("the run failed: {reason}"))
        } else if r.quiet && is_quiet(&text) {
            ("quiet", "nothing to report".to_string())
        } else {
            ("reported", one_line(text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(no message)"), 200))
        };
        let now = now_ms();
        self.routines.set_run(&run_id, |x| {
            x.outcome = outcome.into();
            x.summary = summary.clone();
            x.ended = Some(now);
        });
        if outcome != "quiet" && self.notify.reports {
            let title = if outcome == "failed" { format!("Routine \"{}\" failed", r.name) } else { format!("Routine \"{}\"", r.name) };
            self.notify("routine_report", title, summary.clone(), Some(&r.owner));
        }
        if outcome != "quiet" {
            let shown = if text.trim().is_empty() { summary.clone() } else { text.clone() };
            self.record(
                &r.owner,
                json!({"kind": "routine_report", "routine": rid, "name": r.name, "run": run_id, "how": run.how, "child": id, "text": shown, "ok": outcome == "reported"}),
            );
            if let Some(o) = self.store.get_mut(&r.owner) {
                o.inbox.push(json!({"kind": "routine", "child": id, "text": format!("[routine report] \"{}\" ({}, {}): {}", r.name, rid, run.how, one_line(&shown, 1500)), "wake": false}));
                cap_routine_reports(&mut o.inbox);
            }
        }
        if let Some(t) = run.task.clone().or_else(|| self.tasks.of_owner(id).map(|t| t.id.clone())) {
            let why = if outcome == "quiet" { "quiet: nothing to report".to_string() } else { summary.clone() };
            self.move_task(&t, if outcome == "failed" { "failed" } else { "done" }, &why);
            // a routine's closed run tasks stay at their cap however fast it runs (B24)
            if self.tasks.prune(now_ms()) {
                self.emit_tasks();
            }
        }
        // the run is over: end the child and keep it out of the way
        self.end(id, "routine run finished");
        if let Some(m) = self.store.get_mut(id) {
            m.archived = true;
        }
        // browsers see it archived before the tree broadcast that leaves it out (B25)
        self.emit_node(id);
        self.prune_run_children(&rid);
        self.emit_tree();
        self.emit_routines();
    }

    fn busy_children_of(&self, id: &str) -> Vec<String> {
        self.store
            .tree
            .nodes
            .iter()
            .filter(|c| c.parent.as_deref() == Some(id) && c.delegated && !c.archived)
            .filter(|c| self.rt.get(&c.id).map(|r| r.turn).unwrap_or(false) || !c.queue.is_empty())
            .map(|c| c.id.clone())
            .collect()
    }

    /// The last assistant message of the turn that just ended.
    fn last_turn_text(&mut self, id: &str) -> Option<String> {
        let (events, _) = self.store.page(id, 400, None, None);
        let mut stops = 0;
        for ev in events.iter().rev() {
            match ev.get("kind").and_then(|k| k.as_str()) {
                Some("stop") => {
                    stops += 1;
                    if stops == 2 {
                        return None;
                    }
                }
                Some("text") if stops == 1 => return ev.get("text").and_then(|t| t.as_str()).map(|t| t.chars().take(8000).collect()),
                _ => {}
            }
        }
        None
    }

    /// Keeps the last few finished run children of a routine; older ones are removed.
    fn prune_run_children(&mut self, rid: &str) {
        let prefix = format!("{rid}#");
        let mut done: Vec<(u64, String)> = self
            .store
            .tree
            .nodes
            .iter()
            .filter(|n| n.routine.as_deref().is_some_and(|r| r.starts_with(&prefix)) && n.archived && n.status == "ended")
            .map(|n| (n.created, n.id.clone()))
            .collect();
        if done.len() <= KEEP_RUN_CHILDREN {
            return;
        }
        done.sort();
        let cut = done.len() - KEEP_RUN_CHILDREN;
        for (_, id) in done.into_iter().take(cut) {
            self.delete(&id);
        }
    }

    /// Called from the actor's tick (about once a second): catch-up once after startup,
    /// expiry, and due fires.
    pub(super) fn tick_routines(&mut self) {
        if self.routine_check.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        self.routine_check = std::time::Instant::now();
        let now = now_ms();
        if !self.routines_ready {
            // children need the console's MCP endpoint: wait for it (or a few seconds)
            if self.mcp.is_none() && self.started.elapsed() < std::time::Duration::from_secs(5) {
                return;
            }
            self.routines_ready = true;
            let missed = self.routines.missed(now);
            for (rid, m) in missed {
                match m {
                    Missed::Run => {
                        let _ = self.fire_routine(&rid, "catch-up", None);
                    }
                    Missed::Skip(at) => {
                        let when = self.routines.get(&rid).map(|r| r.zone().show(at)).unwrap_or_default();
                        tracing::info!("routine {rid}: missed its {when} fire while the console was down; skipped");
                        self.routines.begin_run(&rid, "schedule", "skipped", &format!("missed {when} while the console was down (outside its flexible window)"));
                    }
                }
            }
            self.emit_routines();
        }
        self.start_watches(now);
        self.stop_stuck_runs();
        let mut changed = !self.routines.expire(now).is_empty();
        let (polls, due): (Vec<String>, Vec<String>) = self.routines.due(now).into_iter().partition(|rid| matches!(self.routines.get(rid).map(|r| &r.trigger), Some(Trigger::Poll { .. })));
        self.start_polls(&polls);
        for rid in due {
            let how = if matches!(self.routines.get(&rid).map(|r| &r.trigger), Some(Trigger::Once { .. })) { "once" } else { "schedule" };
            let _ = self.fire_routine(&rid, how, None);
            changed = true;
        }
        // an event waiting while the previous run worked goes now
        changed |= self.fire_events();
        if changed {
            self.emit_routines();
        }
    }

    /// A routine run whose card has waited longer than the routine's card timeout is
    /// stopped: its open cards are denied, and the run fails with what it waited on, so the
    /// next fire runs instead of being skipped (B22).
    fn stop_stuck_runs(&mut self) {
        let stuck: Vec<(String, String, String, f64)> = self
            .routines
            .list
            .iter()
            .filter_map(|r| {
                let run = r.running()?;
                let mins = self.card_timeout_of(r);
                let w = self.run_waiting(run).filter(|w| mins > 0.0 && w.since.elapsed() >= std::time::Duration::from_secs_f64(mins * 60.0))?;
                Some((run.child.clone()?, w.title, r.zone().clock(w.since_ms), mins))
            })
            .collect();
        for (child, title, since, mins) in stuck {
            let why = format!("stopped: it waited {} (since {since}) for an answer nobody gave: {}", minutes_text(mins), one_line(&title, 120));
            self.record(&child, json!({"kind": "status", "text": why.clone()}));
            let mut ids = vec![child.clone()];
            ids.extend(self.store.descendants(&child));
            for id in &ids {
                self.deny_cards(id, "No one answered this card in time: the routine run is being stopped.");
            }
            if let Some(r) = self.rt.get_mut(&child) {
                r.stop_reason = Some(why.clone());
            }
            for id in ids.iter().rev() {
                self.interrupt(id);
            }
            // the run's child may be between turns (waiting on its own children): end the run now
            if !self.rt.get(&child).is_some_and(|r| r.turn) {
                self.routine_turn_ended(&child, &why, false);
            }
        }
    }

    /// Watch routines that are due: each watch runs off the actor (curl or the shell, at most
    /// WATCH_TIMEOUT_SECS), and its value comes back here to fire the routine or not.
    fn start_watches(&mut self, now: u64) {
        for (rid, trigger, headers) in self.routines.watches_due(now, self.watch_minute_ms) {
            let tx = self.job_tx.clone();
            tokio::task::spawn_blocking(move || {
                let result = crate::routines::watch_once(&trigger, headers.as_deref());
                let _ = tx.send(Box::new(move |m: &mut Manager| m.watch_done(&rid, &trigger, result)));
            });
        }
    }

    fn watch_done(&mut self, rid: &str, trigger: &Trigger, result: Result<String, String>) {
        if let Err(e) = &result {
            tracing::info!("routine {rid}: watch failed: {e}");
        }
        if let Some((old, new)) = self.routines.watch_result(rid, trigger, result) {
            let shown = |v: &str| one_line(v, 2000);
            let payload = format!("The watched value changed.\nBefore: {}\nNow: {}", shown(old.as_deref().unwrap_or("")), shown(&new));
            let _ = self.fire_routine(rid, "watch", Some(payload));
        }
        self.emit_routines();
    }

    /// A message landed in `node`'s chat (`from`: "user" or "agent"): the message routines
    /// it matches fire. A routine's own prompt, the reply to it, and anything in a routine
    /// run's chat never fire one, so a routine cannot set itself off.
    pub(super) fn routine_message(&mut self, node: &str, from: &str, text: &str) {
        if text.trim_start().starts_with("[routine ") || self.store.get(node).is_some_and(|n| n.routine.is_some()) {
            return;
        }
        let mut fired = self.routines.message_matches(node, from, text);
        // one exchange (a message and the reply to it) fires an "any" routine once (B32)
        let is_any = |m: &Manager, rid: &str| m.routines.get(rid).is_some_and(|r| matches!(&r.trigger, Trigger::Message { from: f, .. } if f == "any"));
        if from == "user" {
            self.fired_on_user.retain(|(_, n)| n != node);
            let any: Vec<String> = fired.iter().filter(|rid| is_any(self, rid)).cloned().collect();
            self.fired_on_user.extend(any.into_iter().map(|rid| (rid, node.to_string())));
        } else {
            fired.retain(|rid| !self.fired_on_user.remove(&(rid.clone(), node.to_string())));
        }
        for rid in &fired {
            let who = if from == "user" { "a message from the user" } else { "the agent's reply" };
            let body: String = text.chars().take(8000).collect();
            let _ = self.fire_routine(rid, "message", Some(format!("It fired on {who}:\n\n{body}")));
        }
        if !fired.is_empty() {
            self.emit_routines();
        }
    }

    /// A turn ended: the agent's reply (the text after the turn's message) is a message too.
    pub(super) fn routine_reply(&mut self, node: &str) {
        let watched = self.routines.list.iter().any(|r| r.enabled && matches!(&r.trigger, Trigger::Message { node: n, from, .. } if n == node && from != "user"));
        if !watched {
            return;
        }
        let evs = self.store.all(node);
        let start = evs.iter().rposition(|e| e["kind"] == "user");
        if start.is_some_and(|i| evs[i]["text"].as_str().is_some_and(|t| t.trim_start().starts_with("[routine "))) {
            return; // the reply to a routine's own prompt
        }
        let reply = evs[start.map(|i| i + 1).unwrap_or(0)..]
            .iter()
            .filter(|e| e["kind"] == "text")
            .filter_map(|e| e["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !reply.trim().is_empty() {
            self.routine_message(node, "agent", &reply);
        }
    }

    /// A webhook delivery from the web server (POST /hooks/{id}). Errors start with the
    /// HTTP status to answer with.
    pub(super) fn routine_webhook(&mut self, args: &Value) -> Result<Value, String> {
        let a = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let r = self.routines.verify_delivery(a("id"), a("body").as_bytes(), a("signature"), a("secret")).map_err(|(code, m)| format!("{code} {m}"))?;
        if self.store.get(&r.owner).is_none() {
            return Err("410 the owner of this routine was deleted".into());
        }
        let body = a("body");
        let shown = match serde_json::from_str::<Value>(body) {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| body.to_string()),
            Err(_) => body.to_string(),
        };
        let mut payload: String = shown.chars().take(16_000).collect();
        if payload.len() < shown.len() {
            payload.push_str("\n… (truncated)");
        }
        let run = self.fire_routine(&r.id, "webhook", Some(format!("Webhook delivery:\n```json\n{payload}\n```"))).map_err(|e| format!("500 {e}"))?;
        Ok(json!({"ok": true, "routine": r.id, "run": run.id, "outcome": run.outcome}))
    }

    /// A routine the caller may manage: one owned by it or one of its descendants.
    fn routine_in_scope(&self, caller: Option<&str>, rid: &str) -> Result<Routine, String> {
        let r = self.routines.get(rid).cloned().ok_or_else(|| format!("no such routine: {rid}"))?;
        if let Some(c) = caller {
            if !self.store.in_subtree(c, &r.owner) {
                return Err(format!("{rid} belongs to {}, outside your subtree", r.owner));
            }
        }
        Ok(r)
    }

    fn resolve_spec(&self, mut spec: Spec) -> Result<Spec, String> {
        if let Some(Some(p)) = &spec.project {
            spec.project = Some(Some(self.resolve_project(p)?));
        }
        Ok(spec)
    }

    /// The answer to creating a routine: the routine, and for a webhook its URL, its secret
    /// (shown only now) and a curl line.
    fn created_json(&self, r: &Routine, secret: Option<String>) -> Value {
        let mut v = json!({"routine": self.routine_json(r)});
        if let Some(secret) = secret {
            let url = format!("{}/hooks/{}", self.hooks_base(), r.id);
            v["url"] = json!(url);
            v["secret"] = json!(secret);
            v["curl"] = json!(format!("curl -X POST {url} -H \"X-Routine-Secret: {secret}\" -H \"Content-Type: application/json\" -d '{{\"text\": \"hello\"}}'"));
            v["note"] = json!("The secret is shown only now. Send it in the X-Routine-Secret header, or sign the body with HMAC-SHA256 (X-Hub-Signature-256: sha256=<hex>).");
        }
        v
    }

    /// `routine_create`, `routine_update`, `routine_pause`, `routine_resume`, `routine_delete`,
    /// `routine_list`, `routine_run`.
    pub(super) fn routine_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let id = || s("id").or_else(|| s("routine")).ok_or_else(|| "missing required argument: id".to_string());
        match tool {
            "routine_create" => {
                let owner = s("owner").or_else(|| caller.map(String::from)).ok_or("missing required argument: owner")?;
                let o = self.need(&owner)?;
                if o.readonly {
                    return Err("subagent nodes cannot own routines".into());
                }
                if let Some(c) = caller {
                    if !self.store.in_subtree(c, &owner) {
                        return Err(format!("{owner} is outside your subtree"));
                    }
                }
                let spec = self.resolve_spec(spec_from(args)?)?;
                no_poll_from_agents(&spec)?;
                let (r, secret) = self.routines.create(&owner, caller, spec)?;
                self.emit_routines();
                Ok(self.created_json(&r, secret))
            }
            "routine_update" => {
                let rid = id()?;
                self.routine_in_scope(caller, &rid)?;
                let spec = self.resolve_spec(spec_from(args)?)?;
                no_poll_from_agents(&spec)?;
                let (r, secret) = self.routines.update(&rid, spec)?;
                self.emit_routines();
                Ok(self.created_json(&r, secret))
            }
            "routine_pause" | "routine_resume" => {
                let rid = id()?;
                self.routine_in_scope(caller, &rid)?;
                let (r, _) = self.routines.update(&rid, Spec { enabled: Some(tool == "routine_resume"), ..Spec::default() })?;
                self.emit_routines();
                Ok(self.routine_json(&r))
            }
            "routine_delete" => {
                let rid = id()?;
                self.routine_in_scope(caller, &rid)?;
                self.routines.delete(&rid);
                self.emit_routines();
                Ok(json!({"ok": true}))
            }
            "routine_list" => {
                let list: Vec<Value> = self
                    .routines
                    .list
                    .iter()
                    .filter(|r| caller.is_none_or(|c| self.store.in_subtree(c, &r.owner)))
                    .map(|r| {
                        let mut v = self.routine_json(r);
                        let recent: Vec<&Run> = r.runs.iter().rev().take(5).collect();
                        v["runs"] = json!(recent);
                        v
                    })
                    .collect();
                Ok(json!({"routines": list}))
            }
            "routine_run" => {
                let rid = id()?;
                self.routine_in_scope(caller, &rid)?;
                if self.poll_now(&rid) {
                    return Ok(json!({"ok": true, "note": "Checking for new events now; each new one starts a run."}));
                }
                let run = self.fire_routine(&rid, "manual", None)?;
                Ok(json!({"ok": true, "run": run, "note": "Started. Its report lands in the owner's chat when it is done."}))
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    /// The routine ops from the browser.
    pub(super) fn routine_op(&mut self, client: &Client, op: ClientOp, request_id: Option<Value>) -> Result<(), String> {
        match op {
            ClientOp::RoutineSave { id, routine } => {
                // the id may come inside the routine too ({routine: {id, ...}}): that is an edit, not a new routine
                let id = id.filter(|i| !i.trim().is_empty()).or_else(|| routine.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|i| !i.is_empty()).map(String::from));
                let spec = self.resolve_spec(spec_from(&routine)?)?;
                let created = id.is_none();
                let (r, secret) = match id {
                    Some(id) => self.routines.update(&id, spec)?,
                    None => {
                        let owner = routine.get("owner").and_then(|v| v.as_str()).ok_or("a new routine needs an owner")?.to_string();
                        let o = self.need(&owner)?;
                        if o.readonly {
                            return Err("subagent nodes cannot own routines".into());
                        }
                        self.routines.create(&owner, None, spec)?
                    }
                };
                if let Some(secret) = secret {
                    // the secret is shown once, to the browser that made the webhook routine
                    let url = format!("{}/hooks/{}", self.hooks_base(), r.id);
                    client.send(&json!({"type": "routine_secret", "id": r.id, "secret": secret, "url": url}));
                }
                // the new (or saved) id, for scripts; the browser ignores it
                let kind = if created { "created" } else { "saved" };
                client.send(&json!({"type": kind, "kind": "routine", "id": r.id, "request_id": request_id}));
                self.emit_routines();
            }
            ClientOp::RoutineToggle { id, enabled } => {
                self.routines.update(&id, Spec { enabled: Some(enabled), ..Spec::default() })?;
                self.emit_routines();
            }
            ClientOp::RoutineDelete { id } => {
                if self.routines.delete(&id) {
                    self.emit_routines();
                }
            }
            ClientOp::RoutineRuns { id } => {
                let r = self.routines.get(&id).ok_or("no such routine")?;
                client.send(&json!({"type": "routine_runs", "id": id, "runs": r.runs}));
            }
            ClientOp::RoutineRun { id } => {
                if self.poll_now(&id) {
                    client.send(&json!({"type": "toast", "level": "info", "text": "checking for new events now"}));
                    return Ok(());
                }
                let run = self.fire_routine(&id, "manual", None)?;
                if run.outcome == "skipped" {
                    client.send(&json!({"type": "toast", "level": "info", "text": "the previous run is still working"}));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn poll_shells() {
        let t = tempfile::tempdir().unwrap();
        let out = run_poll("echo pr-1".into(), t.path().to_path_buf(), None).await.unwrap();
        assert_eq!(out.trim(), "pr-1");
        let err = run_poll("exit 3".into(), t.path().to_path_buf(), None).await.unwrap_err();
        assert!(err.contains("the poll command failed"), "{err}");
        // the same single-quoted command as on macOS and Linux, through a POSIX shell
        let sh = if cfg!(windows) { "bash" } else { "sh" };
        if std::process::Command::new(sh).arg("-c").arg("true").output().is_ok_and(|o| o.status.success()) {
            let out = run_poll(r#"printf '%s
' '{"id": "a|b"}' | cat"#.into(), t.path().to_path_buf(), Some(sh.into())).await.unwrap();
            assert_eq!(out.trim(), r#"{"id": "a|b"}"#);
        }
    }

    /// B24: an owner nobody talks to keeps the latest routine reports and a count, not all.
    #[test]
    fn routine_reports_in_an_inbox_are_capped() {
        let mut inbox = vec![json!({"kind": "report", "text": "a child report", "wake": true})];
        for i in 0..25 {
            inbox.push(json!({"kind": "routine", "text": format!("r{i}"), "wake": false}));
            cap_routine_reports(&mut inbox);
        }
        let routine: Vec<&str> = inbox.iter().filter(|e| e["kind"] == "routine").map(|e| e["text"].as_str().unwrap()).collect();
        assert_eq!(routine, (15..25).map(|i| format!("r{i}")).collect::<Vec<_>>());
        assert_eq!(inbox[0]["n"], 15);
        assert!(inbox[0]["text"].as_str().unwrap().starts_with("[routine reports] 15 older"));
        assert!(inbox.iter().any(|e| e["kind"] == "report"), "other notes stay");
        assert_eq!(inbox.len(), 12);
    }

    #[test]
    fn quiet_and_times() {
        assert!(is_quiet("  [quiet] "));
        assert!(is_quiet("[QUIET]"));
        assert!(is_quiet(""));
        assert!(!is_quiet("pin-drop: 2 files changed"));
        let z = Zone::parse("").unwrap();
        assert_eq!(parse_time("2026-12-08 08:00", &z).unwrap(), z.at(2026, 12, 8, 8, 0).unwrap());
        assert_eq!(parse_time("2026-12-08T14:00:00Z", &z).unwrap(), z.at(2026, 12, 8, 8, 0).unwrap());
        assert!(parse_time("next tuesday", &z).is_err());
        let sp = spec_from(&json!({"schedule": "0  8 * * 1-5", "prompt": "check CI", "quiet": true, "flexible_minutes": 15})).unwrap();
        assert_eq!(sp.trigger, Some(Trigger::Cron { cron: "0 8 * * 1-5".into(), tz: String::new(), flexible: 15 }));
        assert_eq!(sp.quiet, Some(true));
        let sp = spec_from(&json!({"in_minutes": 2})).unwrap();
        assert!(matches!(sp.trigger, Some(Trigger::Once { at, .. }) if at > now_ms() + 100_000));
        assert_eq!(spec_from(&json!({"webhook": true})).unwrap().trigger, Some(Trigger::Webhook {}));
        assert_eq!(spec_from(&json!({"paused": true})).unwrap().enabled, Some(false));
        assert_eq!(spec_from(&json!({"expires": ""})).unwrap().expires, Some(None));
        assert!(spec_from(&json!({"timezone": "Nowhere/Land", "schedule": "* * * * *"})).is_err());
    }
}
