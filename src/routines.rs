//! Routines: a saved prompt plus a trigger, owned by an agent (usually the main bot). When
//! one fires, its owner gets a turn's worth of work done: by default in a fresh, short-lived
//! child whose result is posted into the owner's chat as a routine report, or directly in
//! the owner's conversation. Saved in `state/routines.json`; webhook secrets live in
//! `state/webhook-secrets/<id>`, never in the JSON, the tree or the browser after they were
//! shown once.
//!
//! Triggers: a cron schedule in a timezone (default America/Chicago) with an optional
//! "flexible" window (a random delay of up to that many minutes, which is also how late a
//! missed fire may still be caught up after the console was down), a one-off time, a
//! webhook (`POST /hooks/{id}`, signed with HMAC-SHA256 or carrying the secret), or a
//! poll: a command run every so often that prints events with ids; each new id is one run
//! (no inbound network needed, e.g. pull requests merged, messages in a channel).
//!
//! The pre-routine schedules and webhooks (`automation.json`) are migrated on first start:
//! they become routines that run directly in their agent's conversation, as before.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::automation::{describe_cron, now_ms, random_hex, same_secret, verify, Cron, Zone};

/// Run history kept per routine.
const HISTORY: usize = 30;
/// A one-off that was missed while the console was down still runs within this many minutes.
const ONCE_GRACE_MIN: u64 = 60;
/// Event ids remembered per poll routine (oldest dropped first), and events waiting to run.
const POLL_SEEN: usize = 5000;
const POLL_QUEUE: usize = 200;

fn default_every() -> u64 {
    300
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    Cron {
        cron: String,
        #[serde(default)]
        tz: String,
        /// Minutes of random delay per fire (0: exact); also the catch-up window.
        #[serde(default)]
        flexible: u32,
    },
    Once {
        at: u64,
        #[serde(default)]
        tz: String,
    },
    Webhook {},
    /// Runs `command` every `every` seconds; each event it prints with an id not seen
    /// before becomes one run, with the event as its input. The first poll only notes the
    /// events already there, unless `backfill`.
    Poll {
        command: String,
        #[serde(default = "default_every")]
        every: u64,
        #[serde(default)]
        backfill: bool,
    },
    /// Watches a value every `every` minutes and fires when it changes (or only when it goes
    /// up). Sources: `http` (GET `url`, the JSON value at `pointer`) or `command` (a shell
    /// command's trimmed stdout). The first watch only records a baseline.
    Watch {
        source: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        url: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        pointer: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        command: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        cwd: String,
        #[serde(default = "watch_every")]
        every: u32,
        /// "change" or "increase"
        #[serde(default = "watch_on")]
        on: String,
    },
    /// Fires when a new message matching `pattern` (a case-insensitive regex) lands in agent
    /// `node`'s chat: from the user, the agent's final reply, or either (`from`).
    Message {
        node: String,
        pattern: String,
        #[serde(default = "message_from")]
        from: String,
    },
}

fn watch_every() -> u32 {
    5
}

/// A poll routine's state: ids already seen, events waiting for a run, the last error.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct PollState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<serde_json::Value>,
    /// The first poll happened (its events were noted, or queued with backfill).
    #[serde(default)]
    pub polled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_poll: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PollState {
    fn is_empty(&self) -> bool {
        *self == PollState::default()
    }
}

/// Events from a poll command's output: a JSON array, or one event per line. A JSON object
/// needs an `id` (string or number); any other line is an event whose id is the line itself.
pub fn parse_events(out: &str) -> Result<Vec<(String, serde_json::Value)>, String> {
    use serde_json::Value;
    let out = out.trim();
    if out.is_empty() {
        return Ok(vec![]);
    }
    let items: Vec<Value> = if out.starts_with('[') {
        serde_json::from_str::<Vec<Value>>(out).map_err(|e| format!("the output looks like a JSON array but does not parse: {e}"))?
    } else {
        out.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| serde_json::from_str::<Value>(l).ok().filter(Value::is_object).unwrap_or_else(|| Value::String(l.to_string()))).collect()
    };
    let mut events = vec![];
    for v in items {
        let id = match &v {
            Value::Object(o) => match o.get("id") {
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => return Err(format!("an event has no \"id\": {}", one_line_json(&v))),
            },
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            other => return Err(format!("an event is neither an object with an id nor a line of text: {}", one_line_json(other))),
        };
        if !events.iter().any(|(e, _): &(String, Value)| *e == id) {
            events.push((id, v));
        }
    }
    Ok(events)
}

fn one_line_json(v: &serde_json::Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 120 { format!("{}...", s.chars().take(117).collect::<String>()) } else { s }
}
fn watch_on() -> String {
    "change".into()
}
fn message_from() -> String {
    "any".into()
}

/// How long a watch may take before it counts as failed.
pub const WATCH_TIMEOUT_SECS: u64 = 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Run {
    pub id: String,
    pub at: u64,
    /// schedule, once, webhook, manual, catch-up
    pub how: String,
    /// running, reported, quiet, failed, skipped, sent
    pub outcome: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

fn child_mode() -> String {
    "child".into()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub prompt: String,
    pub trigger: Trigger,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    /// "child": a fresh child does the work and reports; "direct": a turn in the owner's chat.
    #[serde(default = "child_mode")]
    pub mode: String,
    /// End silently when there is nothing worth reporting.
    #[serde(default)]
    pub quiet: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Work in a git worktree of this project instead of the routine's own scratch folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub last_run: Option<u64>,
    #[serde(default)]
    pub next_run: Option<u64>,
    #[serde(default)]
    pub runs: Vec<Run>,
    #[serde(default)]
    pub created: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    #[serde(default, skip_serializing_if = "PollState::is_empty")]
    pub poll: PollState,
    /// Where the last run stopped, in its own words (a `[cursor] ...` line at the end of its
    /// report): given to the next run so it can resume there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Watch triggers: the last value seen (the baseline the next watch compares with).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_value: Option<String>,
    /// Watch triggers: when the next watch is due, and why the last one failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_watch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// A watch in flight (not saved).
    #[serde(skip)]
    pub watching: bool,
    /// How long a run may wait on an approval card before it is stopped and failed, in
    /// minutes (B22). None: the console default (ROUTINE_CARD_TIMEOUT_MINUTES, 10); 0: wait
    /// for the user however long it takes.
    #[serde(default, rename = "card_timeout_minutes", skip_serializing_if = "Option::is_none")]
    pub card_timeout: Option<f64>,
}

impl Routine {
    pub fn zone(&self) -> Zone {
        let tz = match &self.trigger {
            Trigger::Cron { tz, .. } | Trigger::Once { tz, .. } => tz.as_str(),
            _ => "",
        };
        Zone::parse(tz).unwrap_or(Zone::Tz(chrono_tz::America::Chicago))
    }

    /// The trigger in plain words: "every weekday at 8:00 AM (America/Chicago)".
    pub fn when(&self) -> String {
        match &self.trigger {
            Trigger::Cron { cron, tz, flexible } => {
                let tz = if tz.is_empty() { crate::automation::DEFAULT_TZ } else { tz.as_str() };
                let flex = if *flexible > 0 { format!(", within {flexible} min") } else { String::new() };
                format!("{} ({tz}{flex})", describe_cron(cron))
            }
            Trigger::Once { at, .. } => format!("once, {}", self.zone().show(*at)),
            Trigger::Webhook {} => "on a webhook POST".into(),
            Trigger::Poll { every, .. } => format!("on each new event, checked every {}", every_words(*every)),
            Trigger::Watch { source, url, pointer, command, every, on, .. } => {
                let what = if source == "http" { format!("{url} {pointer}").trim().to_string() } else { format!("`{command}`") };
                let when = if on == "increase" { "goes up" } else { "changes" };
                format!("every {every} min, when {what} {when}")
            }
            Trigger::Message { pattern, from, .. } => {
                let who = match from.as_str() {
                    "user" => "a message from the user",
                    "agent" => "a reply from the agent",
                    _ => "a message",
                };
                format!("on {who} matching /{pattern}/i")
            }
        }
    }

    pub fn running(&self) -> Option<&Run> {
        self.runs.iter().rev().find(|r| r.outcome == "running")
    }

    /// How late a missed fire may still run on startup.
    fn catch_up_window_ms(&self) -> u64 {
        match &self.trigger {
            Trigger::Cron { flexible, .. } => *flexible as u64 * 60_000,
            Trigger::Once { .. } => ONCE_GRACE_MIN * 60_000,
            _ => 0,
        }
    }
}

fn every_words(secs: u64) -> String {
    match secs {
        s if s % 3600 == 0 => format!("{} hour{}", s / 3600, if s == 3600 { "" } else { "s" }),
        s if s % 60 == 0 => format!("{} minute{}", s / 60, if s == 60 { "" } else { "s" }),
        s => format!("{s} seconds"),
    }
}

/// What to do on startup about a fire that was missed while the console was down.
#[derive(Debug, PartialEq)]
pub enum Missed {
    Run,
    Skip(u64),
}

/// The fields a routine is created or changed with (None: keep / default).
#[derive(Default, Debug, Clone)]
pub struct Spec {
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub trigger: Option<Trigger>,
    pub enabled: Option<bool>,
    /// Some(None) clears it.
    pub expires: Option<Option<u64>>,
    pub mode: Option<String>,
    pub quiet: Option<bool>,
    pub model: Option<Option<String>>,
    pub project: Option<Option<String>>,
    /// Some(None) clears it (the next run starts fresh).
    pub cursor: Option<Option<String>>,
    /// Watch (http) request headers, "Name: value" per line; kept like webhook secrets,
    /// never in routines.json or the browser. Some(None) removes them.
    pub headers: Option<Option<String>>,
    /// Minutes a run may wait on a card (Some(None): back to the default).
    pub card_timeout: Option<Option<f64>>,
}

/// A run's final message without its `[cursor] <value>` lines, and the last value given.
pub fn take_cursor(text: &str) -> (String, Option<String>) {
    let mut cursor = None;
    let mut kept = vec![];
    for line in text.lines() {
        let t = line.trim();
        let tag = t.get(..8).filter(|h| h.eq_ignore_ascii_case("[cursor]"));
        match tag {
            Some(_) => {
                let v: String = t[8..].trim().trim_matches('`').trim().chars().take(500).collect();
                cursor = Some(v).filter(|v| !v.is_empty());
            }
            None => kept.push(line),
        }
    }
    (kept.join("\n").trim_end().to_string(), cursor)
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    routines: Vec<Routine>,
}

pub struct Routines {
    path: PathBuf,
    secrets: PathBuf,
    pub list: Vec<Routine>,
}

fn jitter_ms(flexible: u32) -> u64 {
    if flexible == 0 {
        return 0;
    }
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).expect("OS random source");
    u64::from_le_bytes(b) % (flexible as u64 * 60_000)
}

/// When the trigger fires next after `after` (None: never, or only on a webhook).
pub fn next_fire(t: &Trigger, after: u64) -> Option<u64> {
    match t {
        Trigger::Cron { cron, tz, flexible } => {
            let c = Cron::parse(cron).ok()?;
            let z = Zone::parse(tz).ok()?;
            c.next_in(&z, after).map(|n| n + jitter_ms(*flexible))
        }
        Trigger::Once { at, .. } => (*at > after).then_some(*at),
        Trigger::Poll { every, .. } => Some(after + every * 1000),
        _ => None,
    }
}

pub fn validate(t: &Trigger) -> Result<(), String> {
    match t {
        Trigger::Cron { cron, tz, flexible } => {
            Cron::parse(cron)?;
            Zone::parse(tz)?;
            if *flexible > 24 * 60 {
                return Err("flexible is in minutes, at most a day (1440)".into());
            }
        }
        Trigger::Once { tz, .. } => {
            Zone::parse(tz)?;
        }
        Trigger::Webhook {} => {}
        Trigger::Poll { command, every, .. } => {
            if command.trim().is_empty() {
                return Err("a poll trigger needs a command that prints events".into());
            }
            if !(1..=86_400).contains(every) {
                return Err("poll every is in seconds, from 1 to 86400 (a day)".into());
            }
        }
        Trigger::Watch { source, url, pointer, command, every, on, .. } => {
            match source.as_str() {
                "http" => {
                    if !(url.starts_with("http://") || url.starts_with("https://")) {
                        return Err("a watch URL starts with http:// or https://".into());
                    }
                    let authority = url.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
                    if authority.contains('@') {
                        return Err("no credentials in the watch URL: put them in the headers, which are stored as a secret".into());
                    }
                    if !pointer.is_empty() && !pointer.starts_with('/') {
                        return Err("a JSON pointer starts with /, like /total_count".into());
                    }
                }
                "command" => {
                    if command.trim().is_empty() {
                        return Err("a command watch needs a command".into());
                    }
                }
                _ => return Err("a watch source is http or command".into()),
            }
            if *every < 1 {
                return Err("watch every 1 minute or more".into());
            }
            if on != "change" && on != "increase" {
                return Err("on is change or increase".into());
            }
        }
        Trigger::Message { node, pattern, from } => {
            if node.trim().is_empty() {
                return Err("a message trigger needs the agent whose chat it watches".into());
            }
            regex::RegexBuilder::new(pattern).case_insensitive(true).build().map_err(|e| format!("bad pattern: {e}"))?;
            if !["user", "agent", "any"].contains(&from.as_str()) {
                return Err("from is user, agent or any".into());
            }
        }
    }
    Ok(())
}

/// What a watch compares: the value now. Blocking (run it off the actor).
pub fn watch_once(t: &Trigger, headers: Option<&Path>) -> Result<String, String> {
    let Trigger::Watch { source, url, pointer, command, cwd, .. } = t else { return Err("not a watch trigger".into()) };
    if source == "http" {
        let mut c = std::process::Command::new("curl");
        c.args(["-sS", "-f", "-L", "--max-time", &WATCH_TIMEOUT_SECS.to_string()]);
        if let Some(h) = headers {
            // curl reads them from the file: the secret is never on a command line
            c.arg("-H").arg(format!("@{}", h.display()));
        }
        c.arg(url);
        let body = run_capture(c)?;
        if pointer.is_empty() {
            return Ok(body.trim().to_string());
        }
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| format!("the response is not JSON: {e}"))?;
        let at = v.pointer(pointer).ok_or_else(|| format!("nothing at {pointer} in the response"))?;
        return Ok(match at {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        });
    }
    let mut c = shell(command);
    if !cwd.trim().is_empty() {
        c.current_dir(cwd.trim());
    }
    Ok(run_capture(c)?.trim().to_string())
}

/// `cmd /S /C "<command>"` on Windows (the command passed verbatim), `sh -c` elsewhere.
fn shell(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd");
        c.raw_arg(format!("/S /C \"{command}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    }
}

/// Runs a command with no window, killed after the watch timeout: its stdout, or why it failed.
fn run_capture(c: std::process::Command) -> Result<String, String> {
    run_capture_for(c, std::time::Duration::from_secs(WATCH_TIMEOUT_SECS))
}

/// Kills a process and everything it started: a timed-out `cmd /C powershell ...` must not
/// leave the powershell running (B23).
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        // the child leads its own process group (run_capture_for): kill the group
        let _ = std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run_capture_for(mut c: std::process::Command, timeout: std::time::Duration) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("cannot start it: {e}"))?;
    let read = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = r.read_to_end(&mut s);
            s
        })
    };
    let out = read(Box::new(child.stdout.take().unwrap()));
    let err = read(Box::new(child.stderr.take().unwrap()));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
            Ok(None) => {
                kill_tree(&mut child);
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let out = String::from_utf8_lossy(&out.join().unwrap_or_default()).to_string();
    let err = String::from_utf8_lossy(&err.join().unwrap_or_default()).trim().to_string();
    if !status.success() {
        let why: String = if err.is_empty() { out.trim().chars().take(200).collect() } else { err.chars().take(200).collect() };
        let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into());
        return Err(if why.is_empty() { format!("exited with {code}") } else { format!("exited with {code}: {why}") });
    }
    Ok(out)
}

/// Whether a watch's new value fires the routine (never on the first, baseline watch).
pub fn watch_fires(on: &str, old: Option<&str>, new: &str) -> bool {
    let Some(old) = old else { return false };
    if old == new {
        return false;
    }
    if on == "increase" {
        return matches!((old.trim().parse::<f64>(), new.trim().parse::<f64>()), (Ok(a), Ok(b)) if b > a);
    }
    true
}

impl Routines {
    /// Loads `routines.json`, migrating `automation.json` the first time. A run that was in
    /// flight when the console stopped is marked failed.
    pub fn open(state_dir: &Path) -> Routines {
        Self::open_for_start(state_dir, false)
    }

    pub(crate) fn open_for_start(state_dir: &Path, upgrading: bool) -> Routines {
        let path = state_dir.join("routines.json");
        let secrets = state_dir.join("webhook-secrets");
        let existing = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<File>(&s).ok());
        let mut r = Routines { path, secrets, list: existing.map(|f| f.routines).unwrap_or_default() };
        let mut changed = false;
        if let Some(old) = crate::automation::load_legacy(state_dir) {
            let now = now_ms();
            for s in old.schedules {
                if r.list.iter().any(|x| x.id == s.id) {
                    continue;
                }
                let trigger = Trigger::Cron { cron: s.cron.clone(), tz: "local".into(), flexible: 0 };
                let next = if s.enabled { next_fire(&trigger, now) } else { None };
                r.list.push(Routine {
                    id: s.id,
                    name: s.prompt.lines().next().unwrap_or("schedule").chars().take(48).collect(),
                    owner: s.node,
                    prompt: s.prompt,
                    trigger,
                    enabled: s.enabled,
                    expires: None,
                    mode: "direct".into(),
                    quiet: false,
                    model: None,
                    project: None,
                    last_run: s.last_run,
                    next_run: next,
                    runs: vec![],
                    created: s.created,
                    creator: None,
                    run_count: 0,
                    poll: PollState::default(),
                    cursor: None,
                    watch_value: None,
                    next_watch: None,
                    last_error: None,
                    watching: false,
                    card_timeout: None,
                });
            }
            for h in old.hooks {
                if r.list.iter().any(|x| x.id == h.id) {
                    continue;
                }
                r.list.push(Routine {
                    id: h.id,
                    name: h.name,
                    owner: h.node,
                    prompt: h.prompt,
                    trigger: Trigger::Webhook {},
                    enabled: h.enabled,
                    expires: None,
                    mode: "direct".into(),
                    quiet: false,
                    model: None,
                    project: None,
                    last_run: h.last_fired,
                    next_run: None,
                    runs: vec![],
                    created: h.created,
                    creator: None,
                    run_count: 0,
                    poll: PollState::default(),
                    cursor: None,
                    watch_value: None,
                    next_watch: None,
                    last_error: None,
                    watching: false,
                    card_timeout: None,
                });
            }
            let _ = std::fs::rename(state_dir.join("automation.json"), state_dir.join("automation.json.migrated"));
            changed = true;
        }
        let now = now_ms();
        for rt in &mut r.list {
            for run in rt.runs.iter_mut().filter(|x| !upgrading && x.outcome == "running") {
                run.outcome = "failed".into();
                run.summary = "the console stopped during this run".into();
                run.ended = Some(now);
                changed = true;
            }
        }
        if changed {
            r.save();
        }
        r
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(&File { routines: self.list.clone() }) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<&Routine> {
        self.list.iter().find(|r| r.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Routine> {
        self.list.iter_mut().find(|r| r.id == id)
    }

    /// A new routine; a webhook routine also gets its secret (returned once).
    pub fn create(&mut self, owner: &str, creator: Option<&str>, spec: Spec) -> Result<(Routine, Option<String>), String> {
        let prompt = spec.prompt.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).ok_or("a routine needs a prompt")?;
        let trigger = spec.trigger.ok_or("a routine needs a trigger: a cron schedule, a one-off time, or a webhook")?;
        validate(&trigger)?;
        let mode = spec.mode.unwrap_or_else(child_mode);
        if mode != "child" && mode != "direct" {
            return Err("mode must be child or direct".into());
        }
        let now = now_ms();
        if let Trigger::Once { at, .. } = &trigger {
            if *at <= now {
                return Err("that one-off time is already past".into());
            }
        }
        let name = spec.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| prompt.lines().next().unwrap_or("routine").chars().take(48).collect());
        let enabled = spec.enabled.unwrap_or(true);
        let r = Routine {
            id: format!("rt-{}", random_hex(4)),
            name,
            owner: owner.into(),
            prompt,
            next_run: if enabled { next_fire(&trigger, now) } else { None },
            trigger,
            enabled,
            expires: spec.expires.flatten(),
            mode,
            quiet: spec.quiet.unwrap_or(false),
            model: spec.model.flatten(),
            project: spec.project.flatten(),
            last_run: None,
            runs: vec![],
            created: now,
            creator: creator.map(String::from),
            run_count: 0,
            poll: PollState::default(),
            cursor: spec.cursor.flatten(),
            watch_value: None,
            next_watch: None,
            last_error: None,
            watching: false,
            card_timeout: spec.card_timeout.flatten().map(|m| m.max(0.0)),
        };
        let secret = if matches!(r.trigger, Trigger::Webhook {}) { Some(self.new_secret(&r.id)?) } else { None };
        if let Some(h) = spec.headers {
            self.set_headers(&r.id, h.as_deref())?;
        }
        self.list.push(r.clone());
        self.save();
        Ok((r, secret))
    }

    /// The file holding a watch routine's request headers, if it has any.
    pub fn headers_path(&self, id: &str) -> Option<PathBuf> {
        let p = self.secrets.join(format!("{id}.headers"));
        p.exists().then_some(p)
    }

    fn set_headers(&self, id: &str, text: Option<&str>) -> Result<(), String> {
        let p = self.secrets.join(format!("{id}.headers"));
        match text.map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => {
                if t.lines().any(|l| !l.trim().is_empty() && !l.contains(':')) {
                    return Err("headers are \"Name: value\", one per line".into());
                }
                std::fs::create_dir_all(&self.secrets).map_err(|e| e.to_string())?;
                std::fs::write(&p, format!("{t}\n")).map_err(|e| format!("cannot store the headers: {e}"))
            }
            None => {
                let _ = std::fs::remove_file(&p);
                Ok(())
            }
        }
    }

    fn new_secret(&self, id: &str) -> Result<String, String> {
        let secret = random_hex(32);
        std::fs::create_dir_all(&self.secrets).map_err(|e| e.to_string())?;
        std::fs::write(self.secrets.join(id), &secret).map_err(|e| format!("cannot store the webhook secret: {e}"))?;
        Ok(secret)
    }

    /// Changes a routine. Turning one into a webhook routine creates its secret.
    pub fn update(&mut self, id: &str, spec: Spec) -> Result<(Routine, Option<String>), String> {
        if let Some(t) = &spec.trigger {
            validate(t)?;
        }
        if let Some(m) = &spec.mode {
            if m != "child" && m != "direct" {
                return Err("mode must be child or direct".into());
            }
        }
        let now = now_ms();
        let had_hook = self.get(id).map(|r| matches!(r.trigger, Trigger::Webhook {})).ok_or("no such routine")?;
        let r = self.get_mut(id).unwrap();
        if let Some(n) = spec.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
            r.name = n;
        }
        if let Some(p) = spec.prompt.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
            r.prompt = p;
        }
        if let Some(t) = spec.trigger {
            if t != r.trigger {
                // a different poll command or kind: start over with a fresh first poll
                r.poll = PollState::default();
                // something new to watch: the next watch takes a fresh baseline, now
                r.watch_value = None;
                r.last_error = None;
                r.next_watch = None;
            }
            r.trigger = t;
        }
        if let Some(e) = spec.enabled {
            r.enabled = e;
        }
        if let Some(x) = spec.expires {
            r.expires = x;
        }
        if let Some(m) = spec.mode {
            r.mode = m;
        }
        if let Some(q) = spec.quiet {
            r.quiet = q;
        }
        if let Some(m) = spec.model {
            r.model = m;
        }
        if let Some(p) = spec.project {
            r.project = p;
        }
        if let Some(c) = spec.cursor {
            r.cursor = c;
        }
        if let Some(c) = spec.card_timeout {
            r.card_timeout = c.map(|m| m.max(0.0));
        }
        r.next_run = if r.enabled { next_fire(&r.trigger, now) } else { None };
        let r = r.clone();
        let secret = if !had_hook && matches!(r.trigger, Trigger::Webhook {}) { Some(self.new_secret(id)?) } else { None };
        if let Some(h) = spec.headers {
            self.set_headers(id, h.as_deref())?;
        }
        self.save();
        Ok((r, secret))
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let n = self.list.len();
        self.list.retain(|r| r.id != id);
        let changed = n != self.list.len();
        if changed {
            let _ = std::fs::remove_file(self.secrets.join(id));
            let _ = std::fs::remove_file(self.secrets.join(format!("{id}.headers")));
            self.save();
        }
        changed
    }

    /// Watch routines whose next watch is due (and not already watching): marked watching, with
    /// the next watch scheduled. Returns (id, trigger, headers file).
    pub fn watches_due(&mut self, now: u64, minute_ms: u64) -> Vec<(String, Trigger, Option<PathBuf>)> {
        let mut out = vec![];
        for r in self.list.iter_mut().filter(|r| r.enabled && !r.watching) {
            let Trigger::Watch { every, .. } = &r.trigger else { continue };
            if r.next_watch.is_some_and(|n| n > now) {
                continue;
            }
            r.watching = true;
            r.next_watch = Some(now + (*every).max(1) as u64 * minute_ms);
            out.push((r.id.clone(), r.trigger.clone(), None));
        }
        for x in out.iter_mut() {
            x.2 = self.headers_path(&x.0);
        }
        out
    }

    /// A watch came back: the value is kept as the next baseline, a failure as last_error.
    /// Returns (old, new) when it fires the routine.
    pub fn watch_result(&mut self, id: &str, trigger: &Trigger, result: Result<String, String>) -> Option<(Option<String>, String)> {
        let r = self.get_mut(id)?;
        r.watching = false;
        if &r.trigger != trigger {
            return None; // changed while it ran: the next watch takes a fresh baseline
        }
        let Trigger::Watch { on, .. } = &r.trigger else { return None };
        let fire = match result {
            Ok(v) => {
                r.last_error = None;
                let old = r.watch_value.replace(v.clone());
                watch_fires(on, old.as_deref(), &v).then_some((old, v))
            }
            Err(e) => {
                r.last_error = Some(e.chars().take(300).collect());
                None
            }
        };
        self.save();
        fire
    }

    /// The message-trigger routines watching `node` that this message fires (`from` is
    /// "user" or "agent").
    pub fn message_matches(&self, node: &str, from: &str, text: &str) -> Vec<String> {
        self.list
            .iter()
            .filter(|r| r.enabled)
            .filter(|r| match &r.trigger {
                Trigger::Message { node: n, pattern, from: f } => {
                    n == node && (f == "any" || f == from) && regex::RegexBuilder::new(pattern).case_insensitive(true).build().is_ok_and(|re| re.is_match(text))
                }
                _ => false,
            })
            .map(|r| r.id.clone())
            .collect()
    }

    /// Routines whose time has come (not counting one still running: its run is skipped).
    pub fn due(&self, now: u64) -> Vec<String> {
        self.list.iter().filter(|r| r.enabled && r.next_run.is_some_and(|n| n <= now)).map(|r| r.id.clone()).collect()
    }

    /// Routines past their expiry: switched off. Returns their ids.
    pub fn expire(&mut self, now: u64) -> Vec<String> {
        let mut out = vec![];
        for r in self.list.iter_mut().filter(|r| r.enabled && r.expires.is_some_and(|e| e <= now)) {
            r.enabled = false;
            r.next_run = None;
            out.push(r.id.clone());
        }
        if !out.is_empty() {
            self.save();
        }
        out
    }

    /// On startup: every enabled routine whose next fire passed while the console was down.
    /// Within its flexible window it runs once (Missed::Run); otherwise the fire is skipped.
    /// Either way the routine moves on to its next fire after `now`.
    pub fn missed(&mut self, now: u64) -> Vec<(String, Missed)> {
        let mut out = vec![];
        for r in self.list.iter_mut().filter(|r| r.enabled) {
            if matches!(r.trigger, Trigger::Poll { .. }) {
                // polls just poll again now; the events since are still there to find
                r.next_run = Some(now);
                continue;
            }
            let Some(next) = r.next_run.filter(|n| *n <= now) else { continue };
            let late = now - next;
            out.push((r.id.clone(), if late <= r.catch_up_window_ms() { Missed::Run } else { Missed::Skip(next) }));
            r.next_run = next_fire(&r.trigger, now);
            if matches!(r.trigger, Trigger::Once { .. }) && late > r.catch_up_window_ms() {
                r.enabled = false;
            }
        }
        if !out.is_empty() {
            self.save();
        }
        out
    }

    /// Starts a run: recorded in the history, the routine advanced to its next fire (a
    /// one-off is done after this). `outcome` is "running" or, for a skip, "skipped".
    pub fn begin_run(&mut self, id: &str, how: &str, outcome: &str, summary: &str) -> Option<Run> {
        let now = now_ms();
        let r = self.get_mut(id)?;
        r.run_count += 1;
        let run = Run { id: format!("{}#{}", r.id, r.run_count), at: now, how: how.into(), outcome: outcome.into(), summary: summary.into(), child: None, task: None, ended: (outcome != "running").then_some(now) };
        if outcome != "skipped" {
            r.last_run = Some(now);
        }
        r.runs.push(run.clone());
        if r.runs.len() > HISTORY {
            let cut = r.runs.len() - HISTORY;
            r.runs.drain(..cut);
        }
        if how != "manual" && how != "webhook" && how != "event" {
            match r.trigger {
                Trigger::Once { .. } => {
                    r.enabled = false;
                    r.next_run = None;
                }
                _ => r.next_run = if r.enabled { next_fire(&r.trigger, now) } else { None },
            }
        }
        self.save();
        Some(run)
    }

    /// A run left a cursor for the next one.
    pub fn set_cursor(&mut self, id: &str, cursor: String) {
        if let Some(r) = self.get_mut(id) {
            r.cursor = Some(cursor);
            self.save();
        }
    }

    /// A poll is starting: the routine's next poll is scheduled, and its command returned.
    pub fn start_poll(&mut self, id: &str) -> Option<String> {
        let now = now_ms();
        let r = self.get_mut(id)?;
        let Trigger::Poll { command, every, .. } = &r.trigger else { return None };
        let command = command.clone();
        r.next_run = Some(now + every * 1000);
        Some(command)
    }

    /// A poll's events: new ids are remembered and queued (the first poll only remembers
    /// them, unless backfill). Returns how many were queued.
    pub fn poll_result(&mut self, id: &str, result: Result<Vec<(String, serde_json::Value)>, String>) -> usize {
        let Some(r) = self.get_mut(id) else { return 0 };
        let Trigger::Poll { backfill, .. } = r.trigger else { return 0 };
        let p = &mut r.poll;
        p.last_poll = Some(now_ms());
        let events = match result {
            Ok(e) => e,
            Err(e) => {
                p.error = Some(e);
                self.save();
                return 0;
            }
        };
        p.error = None;
        let queue = p.polled || backfill;
        let mut queued = 0;
        for (eid, ev) in events {
            if p.seen.contains(&eid) {
                continue;
            }
            p.seen.push(eid.clone());
            if queue && p.queue.len() < POLL_QUEUE {
                let ev = match ev {
                    serde_json::Value::Object(o) => serde_json::Value::Object(o),
                    other => serde_json::json!({"id": eid, "text": other}),
                };
                p.queue.push(ev);
                queued += 1;
            }
        }
        p.polled = true;
        if p.seen.len() > POLL_SEEN {
            let cut = p.seen.len() - POLL_SEEN;
            p.seen.drain(..cut);
        }
        self.save();
        queued
    }

    /// The next waiting event of an enabled poll routine that is not running.
    pub fn next_event(&mut self, id: &str) -> Option<serde_json::Value> {
        let r = self.get_mut(id).filter(|r| r.enabled && r.running().is_none() && !r.poll.queue.is_empty())?;
        let ev = r.poll.queue.remove(0);
        self.save();
        Some(ev)
    }

    /// Poll routines with events waiting.
    pub fn with_events(&self) -> Vec<String> {
        self.list.iter().filter(|r| r.enabled && !r.poll.queue.is_empty() && r.running().is_none()).map(|r| r.id.clone()).collect()
    }

    /// Fills in a run (its child, task, outcome and summary).
    pub fn set_run(&mut self, run_id: &str, f: impl FnOnce(&mut Run)) -> Option<(Routine, Run)> {
        let rid = run_id.split('#').next()?;
        let r = self.get_mut(rid)?;
        let run = r.runs.iter_mut().find(|x| x.id == run_id)?;
        f(run);
        let out = run.clone();
        let r = r.clone();
        self.save();
        Some((r, out))
    }

    /// Checks a webhook delivery: an HMAC-SHA256 signature of the body, or the secret
    /// itself in a header. Errors carry the HTTP status to answer with.
    pub fn verify_delivery(&self, id: &str, body: &[u8], signature: &str, secret_header: &str) -> Result<Routine, (u16, String)> {
        let Some(r) = self.get(id).filter(|r| matches!(r.trigger, Trigger::Webhook {})).cloned() else { return Err((404, "no such webhook routine".into())) };
        let secret = std::fs::read_to_string(self.secrets.join(id)).map_err(|_| (500, "webhook secret missing".to_string()))?;
        let secret = secret.trim();
        let ok = (!signature.is_empty() && verify(secret.as_bytes(), body, signature)) || (!secret_header.is_empty() && same_secret(secret_header.trim(), secret));
        if !ok {
            return Err((401, "bad signature or secret".into()));
        }
        if !r.enabled {
            return Err((403, "this routine is paused".into()));
        }
        Ok(r)
    }

    /// Drops the routines of a deleted agent (and their secrets).
    pub fn forget_owner(&mut self, node: &str) -> bool {
        let ids: Vec<String> = self.list.iter().filter(|r| r.owner == node).map(|r| r.id.clone()).collect();
        for id in &ids {
            let _ = std::fs::remove_file(self.secrets.join(id));
            let _ = std::fs::remove_file(self.secrets.join(format!("{id}.headers")));
        }
        self.list.retain(|r| r.owner != node);
        if !ids.is_empty() {
            self.save();
        }
        !ids.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::sign;

    #[test]
    fn cursors() {
        assert_eq!(take_cursor("All quiet.\n\n[cursor] 1733600000.0012"), ("All quiet.".to_string(), Some("1733600000.0012".to_string())));
        assert_eq!(take_cursor("[CURSOR] `a`\nmiddle\n  [cursor] b  "), ("middle".to_string(), Some("b".to_string())), "the last one wins");
        assert_eq!(take_cursor("no cursor here"), ("no cursor here".to_string(), None));
        assert_eq!(take_cursor("x\n[cursor]   "), ("x".to_string(), None));
        let t = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(t.path());
        let (r, _) = rs.create("a1", None, Spec { prompt: Some("p".into()), trigger: Some(Trigger::Webhook {}), ..Spec::default() }).unwrap();
        rs.set_cursor(&r.id, "m-42".into());
        assert_eq!(Routines::open(t.path()).get(&r.id).unwrap().cursor.as_deref(), Some("m-42"));
        rs.update(&r.id, Spec { cursor: Some(None), ..Spec::default() }).unwrap();
        assert_eq!(rs.get(&r.id).unwrap().cursor, None);
    }

    #[test]
    fn poll_events() {
        use serde_json::json;
        assert_eq!(parse_events("").unwrap(), vec![]);
        let e = parse_events("pr-1\n\n pr-2 \npr-1\n").unwrap();
        assert_eq!(e.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["pr-1", "pr-2"], "lines, trimmed, deduped");
        let e = parse_events("{\"id\": 7, \"title\": \"x\"}\n{\"id\": \"a@1\"}").unwrap();
        assert_eq!((e[0].0.as_str(), e[0].1["title"].as_str()), ("7", Some("x")));
        assert_eq!(e[1].0, "a@1");
        let e = parse_events(r#"[{"id": "m1", "text": "hi"}, {"id": 2}]"#).unwrap();
        assert_eq!(e.len(), 2);
        assert!(parse_events(r#"{"title": "no id"}"#).unwrap_err().contains("no \"id\""));
        assert!(parse_events("[1, 2").is_err());

        let t = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(t.path());
        let spec = |backfill| Spec { prompt: Some("p".into()), trigger: Some(Trigger::Poll { command: "x".into(), every: 60, backfill }), ..Spec::default() };
        let (r, _) = rs.create("a1", None, spec(false)).unwrap();
        assert!(r.next_run.is_some());
        let evs = |ids: &[&str]| Ok(ids.iter().map(|i| (i.to_string(), json!({"id": i}))).collect());
        // first poll: what is there already is noted, not run
        assert_eq!(rs.poll_result(&r.id, evs(&["1", "2"])), 0);
        assert_eq!(rs.poll_result(&r.id, evs(&["1", "2", "3"])), 1);
        assert_eq!(rs.poll_result(&r.id, evs(&["2", "3", "4", "5"])), 2);
        assert_eq!(rs.with_events(), vec![r.id.clone()]);
        assert_eq!(rs.next_event(&r.id).unwrap()["id"], "3");
        // an error is kept for the UI and clears on the next good poll
        assert_eq!(rs.poll_result(&r.id, Err("boom".into())), 0);
        assert_eq!(rs.get(&r.id).unwrap().poll.error.as_deref(), Some("boom"));
        rs.poll_result(&r.id, evs(&[]));
        assert_eq!(rs.get(&r.id).unwrap().poll.error, None);
        // saved: the state survives a restart
        let rs2 = Routines::open(t.path());
        assert_eq!(rs2.get(&r.id).unwrap().poll.queue.len(), 2);
        // backfill runs the first poll's events too; a new command starts over
        let (b, _) = rs.create("a1", None, spec(true)).unwrap();
        assert_eq!(rs.poll_result(&b.id, evs(&["1", "2"])), 2);
        rs.update(&b.id, Spec { trigger: Some(Trigger::Poll { command: "y".into(), every: 60, backfill: false }), ..Spec::default() }).unwrap();
        assert!(rs.get(&b.id).unwrap().poll.seen.is_empty());
        assert!(validate(&Trigger::Poll { command: " ".into(), every: 60, backfill: false }).is_err());
        assert!(validate(&Trigger::Poll { command: "x".into(), every: 0, backfill: false }).is_err());
    }

    fn cron(c: &str) -> Trigger {
        Trigger::Cron { cron: c.into(), tz: String::new(), flexible: 0 }
    }
    fn spec(prompt: &str, t: Trigger) -> Spec {
        Spec { prompt: Some(prompt.into()), trigger: Some(t), ..Spec::default() }
    }

    /// B23: a timed-out watch command is killed with everything it started.
    #[test]
    fn watch_timeout_kills_the_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker");
        // the grandchild writes the marker after the timeout, unless it was killed too
        #[cfg(windows)]
        let cmd = format!("powershell -NoProfile -Command \"Start-Sleep 4; Set-Content -Path '{}' -Value x\"", marker.display());
        #[cfg(not(windows))]
        let cmd = format!("sh -c 'sleep 4; echo x > {}' & wait", marker.display());
        let t = std::time::Instant::now();
        let r = run_capture_for(shell(&cmd), std::time::Duration::from_secs(1));
        assert_eq!(r, Err("timed out after 1 s".to_string()));
        assert!(t.elapsed() < std::time::Duration::from_secs(4), "the timeout returns promptly");
        std::thread::sleep(std::time::Duration::from_secs(6));
        assert!(!marker.exists(), "the grandchild outlived the timeout");
    }

    #[test]
    fn create_validate_and_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(dir.path());
        assert!(rs.create("a1", None, spec("x", cron("61 * * * *"))).is_err());
        assert!(rs.create("a1", None, spec("x", Trigger::Cron { cron: "* * * * *".into(), tz: "Nowhere/Land".into(), flexible: 0 })).is_err());
        assert!(rs.create("a1", None, spec("", cron("* * * * *"))).is_err());
        assert!(rs.create("a1", None, spec("x", Trigger::Once { at: 5, tz: String::new() })).unwrap_err().contains("past"));
        let (r, secret) = rs.create("a1", Some("a1"), spec("check CI\nand say", cron("0 8 * * 1-5"))).unwrap();
        assert!(secret.is_none());
        assert_eq!(r.name, "check CI");
        assert_eq!(r.mode, "child");
        assert_eq!(r.when(), "every weekday at 8:00 AM (America/Chicago)");
        assert!(r.next_run.unwrap() > now_ms());
        let (h, secret) = rs.create("a1", None, Spec { name: Some("CI hook".into()), ..spec("a build finished", Trigger::Webhook {}) }).unwrap();
        let secret = secret.unwrap();
        assert_eq!(secret.len(), 64);
        assert_eq!(h.when(), "on a webhook POST");
        assert!(h.next_run.is_none());
        assert!(!std::fs::read_to_string(dir.path().join("routines.json")).unwrap().contains(&secret), "secret never in routines.json");
        // pause and resume
        let (p, _) = rs.update(&r.id, Spec { enabled: Some(false), ..Spec::default() }).unwrap();
        assert!(p.next_run.is_none());
        let (p, _) = rs.update(&r.id, Spec { enabled: Some(true), quiet: Some(true), ..Spec::default() }).unwrap();
        assert!(p.next_run.is_some() && p.quiet);
        // reload
        let rs2 = Routines::open(dir.path());
        assert_eq!(rs2.list.len(), 2);
        assert!(rs.delete(&h.id));
        assert!(!dir.path().join("webhook-secrets").join(&h.id).exists());
    }

    #[test]
    fn webhook_auth() {
        let dir = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(dir.path());
        let (h, secret) = rs.create("a1", None, spec("deploys", Trigger::Webhook {})).unwrap();
        let secret = secret.unwrap();
        let body = br#"{"status":"red"}"#;
        assert_eq!(rs.verify_delivery(&h.id, body, "sha256=00", "").unwrap_err().0, 401);
        assert_eq!(rs.verify_delivery(&h.id, body, "", "wrong").unwrap_err().0, 401);
        assert_eq!(rs.verify_delivery(&h.id, body, "", "").unwrap_err().0, 401);
        assert_eq!(rs.verify_delivery("rt-nope", body, "", &secret).unwrap_err().0, 404);
        assert!(rs.verify_delivery(&h.id, body, &sign(secret.as_bytes(), body), "").is_ok());
        assert!(rs.verify_delivery(&h.id, body, "", &secret).is_ok());
        rs.update(&h.id, Spec { enabled: Some(false), ..Spec::default() }).unwrap();
        assert_eq!(rs.verify_delivery(&h.id, body, "", &secret).unwrap_err().0, 403);
        // a cron routine is not a webhook
        let (c, _) = rs.create("a1", None, spec("x", cron("* * * * *"))).unwrap();
        assert_eq!(rs.verify_delivery(&c.id, body, "", &secret).unwrap_err().0, 404);
    }

    #[test]
    fn runs_advance_and_once_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(dir.path());
        let (r, _) = rs.create("a1", None, spec("tick", cron("* * * * *"))).unwrap();
        let first = r.next_run.unwrap();
        assert!(rs.due(first - 1).is_empty());
        assert_eq!(rs.due(first), vec![r.id.clone()]);
        let run = rs.begin_run(&r.id, "schedule", "running", "").unwrap();
        assert_eq!(run.id, format!("{}#1", r.id));
        assert!(rs.get(&r.id).unwrap().next_run.unwrap() > first - 60_000);
        assert!(rs.get(&r.id).unwrap().running().is_some());
        rs.set_run(&run.id, |x| {
            x.outcome = "quiet".into();
            x.ended = Some(1);
        })
        .unwrap();
        assert!(rs.get(&r.id).unwrap().running().is_none());
        // a manual run keeps the schedule
        let next = rs.get(&r.id).unwrap().next_run;
        rs.begin_run(&r.id, "manual", "running", "").unwrap();
        assert_eq!(rs.get(&r.id).unwrap().next_run, next);
        // history is capped
        for _ in 0..40 {
            rs.begin_run(&r.id, "manual", "skipped", "x").unwrap();
        }
        assert_eq!(rs.get(&r.id).unwrap().runs.len(), HISTORY);
        // a one-off runs once
        let (o, _) = rs.create("a1", None, spec("later", Trigger::Once { at: now_ms() + 60_000, tz: String::new() })).unwrap();
        assert!(o.when().starts_with("once, "));
        rs.begin_run(&o.id, "once", "running", "").unwrap();
        let o = rs.get(&o.id).unwrap();
        assert!(!o.enabled && o.next_run.is_none());
        // expiry switches a routine off
        rs.update(&r.id, Spec { expires: Some(Some(5)), ..Spec::default() }).unwrap();
        assert_eq!(rs.expire(now_ms()), vec![r.id.clone()]);
        assert!(!rs.get(&r.id).unwrap().enabled);
    }

    #[test]
    fn missed_fires_on_startup() {
        let dir = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(dir.path());
        let (a, _) = rs.create("a1", None, spec("flexible", Trigger::Cron { cron: "0 8 * * *".into(), tz: String::new(), flexible: 30 })).unwrap();
        let (b, _) = rs.create("a1", None, spec("exact", cron("0 8 * * *"))).unwrap();
        let (c, _) = rs.create("a1", None, spec("one-off", Trigger::Once { at: now_ms() + 60_000, tz: String::new() })).unwrap();
        let (d, _) = rs.create("a1", None, spec("paused", cron("0 8 * * *"))).unwrap();
        rs.update(&d.id, Spec { enabled: Some(false), ..Spec::default() }).unwrap();
        let now = now_ms();
        // the console was down: a fired 10 min ago (inside its 30 min window), b too (no window),
        // c's one-off was 2 hours ago (outside its hour of grace)
        for (id, ago) in [(&a.id, 10), (&b.id, 10), (&c.id, 120)] {
            rs.list.iter_mut().find(|r| &r.id == id).unwrap().next_run = Some(now - ago * 60_000);
        }
        let m = rs.missed(now);
        assert_eq!(m.len(), 3, "the paused one is left alone");
        assert_eq!(m.iter().find(|(id, _)| id == &a.id).unwrap().1, Missed::Run);
        assert!(matches!(m.iter().find(|(id, _)| id == &b.id).unwrap().1, Missed::Skip(_)));
        assert!(matches!(m.iter().find(|(id, _)| id == &c.id).unwrap().1, Missed::Skip(_)));
        assert!(rs.get(&a.id).unwrap().next_run.unwrap() > now, "moved on");
        assert!(!rs.get(&c.id).unwrap().enabled, "a skipped one-off is over");
        assert!(rs.missed(now).is_empty(), "at most once");
    }

    #[test]
    fn migrates_schedules_and_webhooks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("automation.json"),
            r#"{"schedules":[{"id":"sch-1","node":"a1","cron":"0 9 * * 1-5","prompt":"standup","enabled":true,"runs":3}],
                "hooks":[{"id":"hook-1","node":"a1","name":"GitHub","prompt":"Review this","enabled":true,"fires":2}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("webhook-secrets")).unwrap();
        std::fs::write(dir.path().join("webhook-secrets").join("hook-1"), "s3cret").unwrap();
        let rs = Routines::open(dir.path());
        assert_eq!(rs.list.len(), 2);
        let s = rs.get("sch-1").unwrap();
        assert_eq!((s.mode.as_str(), s.owner.as_str(), s.name.as_str()), ("direct", "a1", "standup"));
        assert!(matches!(&s.trigger, Trigger::Cron { tz, .. } if tz == "local"));
        assert!(s.next_run.is_some());
        let h = rs.get("hook-1").unwrap();
        assert_eq!(h.trigger, Trigger::Webhook {});
        assert!(rs.verify_delivery("hook-1", b"{}", "", "s3cret").is_ok(), "the old secret still works");
        assert!(!dir.path().join("automation.json").exists());
        assert!(dir.path().join("automation.json.migrated").exists());
        assert_eq!(Routines::open(dir.path()).list.len(), 2, "migrated once");
    }

    fn watch(source: &str, url: &str, command: &str, on: &str) -> Trigger {
        Trigger::Watch { source: source.into(), url: url.into(), pointer: String::new(), command: command.into(), cwd: String::new(), every: 5, on: on.into() }
    }

    #[test]
    fn watch_and_message_triggers_validate_and_describe() {
        let dir = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(dir.path());
        let bad = |rs: &mut Routines, t: Trigger| rs.create("a1", None, spec("x", t)).unwrap_err();
        assert!(bad(&mut rs, watch("http", "ftp://x", "", "change")).contains("http"));
        assert!(bad(&mut rs, watch("http", "https://me:pw@api.example.com/x", "", "change")).contains("no credentials"));
        assert!(bad(&mut rs, watch("command", "", " ", "change")).contains("needs a command"));
        assert!(bad(&mut rs, watch("command", "", "echo", "sometimes")).contains("change or increase"));
        assert!(bad(&mut rs, Trigger::Message { node: "a1".into(), pattern: "(".into(), from: "any".into() }).contains("bad pattern"));
        let (p, _) = rs.create("a1", None, spec("x", watch("command", "", "git rev-parse main", "change"))).unwrap();
        assert_eq!(p.when(), "every 5 min, when `git rev-parse main` changes");
        assert_eq!(p.next_run, None);
        let (m, _) = rs.create("a1", None, spec("x", Trigger::Message { node: "a2".into(), pattern: "deploy|release".into(), from: "user".into() })).unwrap();
        assert_eq!(m.when(), "on a message from the user matching /deploy|release/i");
        assert_eq!(rs.message_matches("a2", "user", "Please DEPLOY it"), vec![m.id.clone()]);
        assert!(rs.message_matches("a2", "agent", "deploy").is_empty(), "only the user's messages");
        assert!(rs.message_matches("a1", "user", "deploy").is_empty(), "another agent's chat");
        // headers are a secret next to the webhook secrets, never in routines.json
        let (h, _) = rs.create("a1", None, Spec { headers: Some(Some("Authorization: Bearer xyz".into())), ..spec("x", watch("http", "https://api.example.com/q", "", "increase")) }).unwrap();
        assert!(rs.headers_path(&h.id).is_some());
        assert!(!std::fs::read_to_string(dir.path().join("routines.json")).unwrap().contains("Bearer"));
        rs.delete(&h.id);
        assert!(!dir.path().join("webhook-secrets").join(format!("{}.headers", h.id)).exists());
    }

    #[test]
    fn watches_take_a_baseline_then_fire_on_change_or_increase() {
        assert!(!watch_fires("change", None, "5"), "the first watch is a baseline");
        assert!(!watch_fires("change", Some("5"), "5"));
        assert!(watch_fires("change", Some("5"), "4"));
        assert!(watch_fires("increase", Some("5"), "6"));
        assert!(!watch_fires("increase", Some("5"), "4"));
        assert!(!watch_fires("increase", Some("abc"), "abd"), "increase needs numbers");

        let dir = tempfile::tempdir().unwrap();
        let mut rs = Routines::open(dir.path());
        let t = watch("command", "", "echo 1", "change");
        let (r, _) = rs.create("a1", None, spec("x", t.clone())).unwrap();
        let due = rs.watches_due(1_000, 60_000);
        assert_eq!(due.len(), 1);
        assert!(rs.watches_due(1_000, 60_000).is_empty(), "one watch at a time");
        assert_eq!(rs.watch_result(&r.id, &t, Ok("7".into())), None, "baseline");
        assert!(rs.watches_due(200_000, 60_000).is_empty(), "not due yet");
        assert_eq!(rs.watches_due(301_000, 60_000).len(), 1);
        assert_eq!(rs.watch_result(&r.id, &t, Err("exited with 1".into())), None, "a failure never fires");
        assert_eq!(rs.get(&r.id).unwrap().last_error.as_deref(), Some("exited with 1"));
        rs.watches_due(700_000, 60_000);
        assert_eq!(rs.watch_result(&r.id, &t, Ok("8".into())), Some((Some("7".into()), "8".into())));
        let back = Routines::open(dir.path());
        let r2 = back.get(&r.id).unwrap();
        assert_eq!((r2.watch_value.as_deref(), r2.last_error.as_deref()), (Some("8"), None), "kept in routines.json");
        // a new trigger starts over with a fresh baseline
        rs.update(&r.id, spec("x", watch("command", "", "echo 2", "change"))).unwrap();
        assert_eq!(rs.get(&r.id).unwrap().watch_value, None);
    }

    #[test]
    fn command_watches_read_trimmed_stdout() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("v.txt"), "41
").unwrap();
        let read = if cfg!(windows) { "type v.txt" } else { "cat v.txt" };
        let t = Trigger::Watch { source: "command".into(), url: String::new(), pointer: String::new(), command: read.into(), cwd: dir.path().to_string_lossy().into(), every: 1, on: "change".into() };
        assert_eq!(watch_once(&t, None).unwrap(), "41");
        let quoted = Trigger::Watch { source: "command".into(), url: String::new(), pointer: String::new(), command: r#"echo "a b""#.into(), cwd: String::new(), every: 1, on: "change".into() };
        assert!(watch_once(&quoted, None).unwrap().contains("a b"));
        let fails = Trigger::Watch { source: "command".into(), url: String::new(), pointer: String::new(), command: "exit 3".into(), cwd: String::new(), every: 1, on: "change".into() };
        assert!(watch_once(&fails, None).unwrap_err().starts_with("exited with 3"));
    }
}
