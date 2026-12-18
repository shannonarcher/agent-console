//! Standing docs: one small document pinned to each agent, for the user to come back to.
//! Notes (Markdown), links (a localhost or Vercel preview) and actions (a command and the
//! folder it runs in, like "Start game" or "Restart dev server") that the user runs with
//! one click. The agent keeps it current with the console's `standing_doc` tool; the user
//! can edit it by hand. Saved in `state/standing.json`.
//!
//! Actions an agent writes are not trusted: the user confirms an action the first time it
//! runs and again whenever its command or folder changes (`trusted` holds the fingerprint of
//! the command the user confirmed). An action that would kill one of the protected ports or
//! processes is refused outright, whoever wrote it.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::protocol::now_ms;

pub const MAX_NOTES: usize = 20_000;
pub const MAX_LINKS: usize = 30;
pub const MAX_ACTIONS: usize = 20;
const MAX_LABEL: usize = 60;
const MAX_COMMAND: usize = 2_000;

/// Ports whose servers an action may never stop (the console instances, the dev servers).
pub const PROTECTED_PORTS: &[u32] = &[4810, 4833, 4837, 5173, 5174, 8090, 5180, 5181, 5182, 5190, 5195, 5210];
/// Process ids an action may never kill (long-lived bun servers on the user's machine).
pub const PROTECTED_PIDS: &[u32] = &[7008, 25848, 26584];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Link {
    pub id: String,
    pub label: String,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub command: String,
    /// The folder it runs in (empty: the agent's own folder).
    #[serde(default)]
    pub cwd: String,
    /// Fingerprint of the command and folder the user confirmed (None: not confirmed yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted: Option<String>,
    /// Who wrote the current command: "agent" or "user".
    #[serde(default)]
    pub by: String,
}

impl Action {
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.command, &self.cwd)
    }
    pub fn is_trusted(&self) -> bool {
        self.trusted.as_deref() == Some(self.fingerprint().as_str())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Doc {
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub updated: u64,
}

impl Doc {
    pub fn is_empty(&self) -> bool {
        self.notes.trim().is_empty() && self.links.is_empty() && self.actions.is_empty()
    }

    /// As browsers and agents see it: `trusted` becomes a yes/no for the current command.
    pub fn public_json(&self) -> Value {
        json!({
            "notes": self.notes,
            "links": self.links,
            "actions": self.actions.iter().map(|a| json!({
                "id": a.id, "label": a.label, "command": a.command, "cwd": a.cwd, "by": a.by,
                "trusted": a.is_trusted(),
            })).collect::<Vec<_>>(),
            "updated": self.updated,
        })
    }

    fn next_id(&self, prefix: &str) -> String {
        let n = self
            .links
            .iter()
            .map(|l| l.id.as_str())
            .chain(self.actions.iter().map(|a| a.id.as_str()))
            .filter_map(|id| id.strip_prefix(prefix)?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        format!("{prefix}{}", n + 1)
    }

    pub fn set_notes(&mut self, notes: &str) -> Result<(), String> {
        if notes.chars().count() > MAX_NOTES {
            return Err(format!("notes are limited to {MAX_NOTES} characters"));
        }
        self.notes = notes.trim_end().to_string();
        Ok(())
    }

    /// Adds a link, or replaces the one with this id (or, without an id, this label).
    pub fn upsert_link(&mut self, id: Option<&str>, label: &str, url: &str) -> Result<Link, String> {
        let label = clean_label(label)?;
        let url = normalize_url(url)?;
        let at = match id.filter(|i| !i.trim().is_empty()) {
            Some(id) => Some(self.links.iter().position(|l| l.id == id.trim()).ok_or_else(|| format!("no link with id {id}"))?),
            None => self.links.iter().position(|l| l.label.eq_ignore_ascii_case(&label)),
        };
        match at {
            Some(i) => {
                self.links[i].label = label;
                self.links[i].url = url;
                Ok(self.links[i].clone())
            }
            None => {
                if self.links.len() >= MAX_LINKS {
                    return Err(format!("at most {MAX_LINKS} links; remove one first"));
                }
                let l = Link { id: self.next_id("l"), label, url };
                self.links.push(l.clone());
                Ok(l)
            }
        }
    }

    /// Removes a link by id or label.
    pub fn remove_link(&mut self, key: &str) -> Result<(), String> {
        let n = self.links.len();
        self.links.retain(|l| l.id != key.trim() && !l.label.eq_ignore_ascii_case(key.trim()));
        if self.links.len() == n { Err(format!("no link {key:?}")) } else { Ok(()) }
    }

    /// Adds an action, or changes the one with this id (or, without an id, this label).
    /// `by` is who writes it: an agent's new or changed command needs the user's confirmation
    /// before it runs; the user's own is trusted as written.
    pub fn upsert_action(&mut self, id: Option<&str>, label: &str, command: &str, cwd: Option<&str>, by: &str) -> Result<Action, String> {
        let label = clean_label(label)?;
        let command = command.trim().to_string();
        if command.is_empty() {
            return Err("an action needs a command".into());
        }
        if command.chars().count() > MAX_COMMAND {
            return Err(format!("commands are limited to {MAX_COMMAND} characters"));
        }
        if let Some(why) = protected_reason(&command) {
            return Err(format!("refused: {why}. Actions may never stop the console or the protected dev servers"));
        }
        let at = match id.filter(|i| !i.trim().is_empty()) {
            Some(id) => Some(self.actions.iter().position(|a| a.id == id.trim()).ok_or_else(|| format!("no action with id {id}"))?),
            None => self.actions.iter().position(|a| a.label.eq_ignore_ascii_case(&label)),
        };
        let i = match at {
            Some(i) => i,
            None => {
                if self.actions.len() >= MAX_ACTIONS {
                    return Err(format!("at most {MAX_ACTIONS} actions; remove one first"));
                }
                let a = Action { id: self.next_id("x"), ..Action::default() };
                self.actions.push(a);
                self.actions.len() - 1
            }
        };
        let a = &mut self.actions[i];
        let cwd = cwd.map(|c| c.trim().to_string()).unwrap_or_else(|| a.cwd.clone());
        let changed = a.command != command || a.cwd != cwd;
        a.label = label;
        if changed || a.by.is_empty() {
            a.command = command;
            a.cwd = cwd;
            a.by = by.to_string();
            // an agent's change keeps the old (now stale) fingerprint: the user is told the
            // command changed since they confirmed it
            if by == "user" {
                a.trusted = Some(a.fingerprint());
            }
        }
        Ok(a.clone())
    }

    /// Removes an action by id or label.
    pub fn remove_action(&mut self, key: &str) -> Result<Action, String> {
        let i = self
            .actions
            .iter()
            .position(|a| a.id == key.trim() || a.label.eq_ignore_ascii_case(key.trim()))
            .ok_or_else(|| format!("no action {key:?}"))?;
        Ok(self.actions.remove(i))
    }

    /// The user saved the whole doc from the editor. Links and notes are taken as they are;
    /// an action the user did not change keeps its trust (an agent's unconfirmed command stays
    /// unconfirmed), a new or edited one is the user's own and trusted.
    pub fn replace_from_user(&mut self, v: &Value) -> Result<(), String> {
        let mut next = Doc { notes: String::new(), links: vec![], actions: vec![], updated: self.updated };
        next.set_notes(v.get("notes").and_then(Value::as_str).unwrap_or(""))?;
        for l in v.get("links").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
            let s = |k: &str| l.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            if s("label").trim().is_empty() && s("url").trim().is_empty() {
                continue;
            }
            let label = if s("label").trim().is_empty() { s("url") } else { s("label") };
            let l = next.upsert_link(None, &label, &s("url"))?;
            // keep the old id when the row had one
            let old = s("id");
            if !old.is_empty()
                && !next.links.iter().any(|x| x.id == old)
                && let Some(x) = next.links.iter_mut().find(|x| x.id == l.id)
            {
                x.id = old;
            }
        }
        for a in v.get("actions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
            let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            if s("label").trim().is_empty() && s("command").trim().is_empty() {
                continue;
            }
            let old = self.actions.iter().find(|x| !s("id").is_empty() && x.id == s("id")).cloned();
            let label = if s("label").trim().is_empty() { s("command") } else { s("label") };
            let cwd = s("cwd");
            let unchanged = old.as_ref().is_some_and(|o| o.command == s("command").trim() && o.cwd == cwd.trim());
            let by = if unchanged { old.as_ref().map(|o| o.by.clone()).unwrap_or_default() } else { "user".into() };
            let mut got = next.upsert_action(None, &label, &s("command"), Some(&cwd), &by)?;
            if unchanged {
                got.trusted = old.as_ref().and_then(|o| o.trusted.clone());
            }
            if let Some(o) = &old
                && !next.actions.iter().any(|x| x.id == o.id)
            {
                got.id = o.id.clone();
            }
            let last = next.actions.iter_mut().find(|x| x.label == got.label).unwrap();
            *last = got;
        }
        *self = next;
        Ok(())
    }
}

fn clean_label(label: &str) -> Result<String, String> {
    let one = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.is_empty() {
        return Err("a label is required".into());
    }
    Ok(if one.chars().count() > MAX_LABEL { one.chars().take(MAX_LABEL).collect() } else { one })
}

/// http(s) links only; "localhost:3000" and "127.0.0.1:5173/x" get http://.
pub fn normalize_url(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.is_empty() {
        return Err("a link needs a url".into());
    }
    if u.chars().any(char::is_whitespace) {
        return Err(format!("not a url: {u:?}"));
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(u.to_string());
    }
    if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("file:") {
        return Err("links must be http or https".into());
    }
    let local = lower.starts_with("localhost") || lower.starts_with("127.") || lower.starts_with("[::1]") || lower.starts_with("0.0.0.0");
    Ok(format!("{}://{u}", if local { "http" } else { "https" }))
}

/// FNV-1a of the command and folder: what the user confirmed.
pub fn fingerprint(command: &str, cwd: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in command.trim().bytes().chain([0u8]).chain(cwd.trim().bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
/// Kill tools that are not plain kill commands: kill-port, fuser -k, lsof | xargs kill etc.
static KILLISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bkill-port\b|\bfkill\b|\bfuser\b[^\n|;&]*\s-k\b|\bxargs\b[^\n|;&]*\bkill\b|\bstop-process\b|\btaskkill\b|\bpkill\b|\bkillall\b|\bkill\s+-|\bkill\s+\d|\bwmic\b[^\n]*\bdelete\b|\.kill\(|process\.kill|os\.kill").unwrap()
});
/// Killing by name: every bun, node or console process, the protected ones included.
static KILL_BY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:/im\s+"?|-name\s+"?|-processname\s+"?|pkill\s+(?:-\S+\s+)*|killall\s+(?:-\S+\s+)*|get-process\s+"?|name\s*=\s*'?)(?P<name>bun|node|agent-console|agent-console-host)(?:\.exe)?\b"#).unwrap()
});
/// A shutdown, restart or stop endpoint on some port (checked against the protected ports).
static STOP_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i):(\d+)/[^\s'\x22]*\b(shutdown|restart|stop|exit|quit)\b").unwrap());
/// Stopping or replacing the console itself.
static CONSOLE_STOP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)agent-console(-host)?(\.exe)?\b[^\n]*(\bstop\b|\brestart\b|\bshutdown\b|--replace\b)|tools[/\\]stop\.ts").unwrap()
});

fn protected_ports() -> Vec<u32> {
    let mut v = PROTECTED_PORTS.to_vec();
    v.extend(env_list("PROTECTED_PORTS"));
    v
}

fn protected_pids() -> Vec<u32> {
    let mut v = PROTECTED_PIDS.to_vec();
    v.extend(env_list("PROTECTED_PIDS"));
    v.push(std::process::id());
    v
}

fn env_list(name: &str) -> Vec<u32> {
    std::env::var(name).ok().map(|s| s.split([',', ' ', ';']).filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default()
}

/// Why an action's command may never run: it would kill a protected port or process (by
/// number, by killing every bun or node process, or by stopping the console). None: allowed
/// as far as this check goes (the user still confirms it).
pub fn protected_reason(command: &str) -> Option<String> {
    if CONSOLE_STOP.is_match(command) {
        return Some("it would stop Agent Console".into());
    }
    let ports = protected_ports();
    for c in STOP_URL.captures_iter(command) {
        if let Some(p) = c.get(1).and_then(|p| p.as_str().parse::<u32>().ok()).filter(|p| ports.contains(p)) {
            return Some(format!("it stops the server on protected port {p}"));
        }
    }
    if !(crate::approvals::kills_processes(command) || KILLISH.is_match(command)) {
        return None;
    }
    if let Some(m) = KILL_BY_NAME.captures(command) {
        return Some(format!("it kills every {} process, the protected ones included", m.name("name").map(|x| x.as_str().to_ascii_lowercase()).unwrap_or_default()));
    }
    let pids = protected_pids();
    for m in NUM.find_iter(command) {
        let Ok(n) = m.as_str().parse::<u32>() else { continue };
        if ports.contains(&n) {
            return Some(format!("it kills what runs on protected port {n}"));
        }
        if pids.contains(&n) {
            return Some(format!("it kills protected process {n}"));
        }
    }
    None
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    docs: BTreeMap<String, Doc>,
}

/// Every agent's doc, by agent id.
pub struct Docs {
    path: PathBuf,
    pub map: BTreeMap<String, Doc>,
}

impl Docs {
    pub fn open(state_dir: &Path) -> Docs {
        let path = state_dir.join("standing.json");
        let f: File = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Docs { path, map: f.docs }
    }

    pub fn save(&self) {
        let docs: BTreeMap<&String, &Doc> = self.map.iter().filter(|(_, d)| !d.is_empty()).collect();
        if let Ok(text) = serde_json::to_string_pretty(&json!({ "docs": docs })) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn get(&self, id: &str) -> Doc {
        self.map.get(id).cloned().unwrap_or_default()
    }

    /// Changes one doc and saves; returns the new doc.
    pub fn edit<T>(&mut self, id: &str, f: impl FnOnce(&mut Doc) -> Result<T, String>) -> Result<(T, Doc), String> {
        let mut d = self.get(id);
        let out = f(&mut d)?;
        d.updated = now_ms();
        if d.is_empty() {
            self.map.remove(id);
        } else {
            self.map.insert(id.to_string(), d.clone());
        }
        self.save();
        Ok((out, d))
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let had = self.map.remove(id).is_some();
        if had {
            self.save();
        }
        had
    }

    /// Non-empty docs for hello: agent id -> public doc.
    pub fn public_json(&self) -> Value {
        Value::Object(self.map.iter().filter(|(_, d)| !d.is_empty()).map(|(k, d)| (k.clone(), d.public_json())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_upsert_by_id_or_label() {
        let mut d = Doc::default();
        let a = d.upsert_link(None, "Local preview", "localhost:5173").unwrap();
        assert_eq!(a.url, "http://localhost:5173");
        assert_eq!(a.id, "l1");
        let b = d.upsert_link(None, "Vercel preview", "my-app-git-x.vercel.app").unwrap();
        assert_eq!(b.url, "https://my-app-git-x.vercel.app");
        // same label: replaced, not added
        d.upsert_link(None, "local PREVIEW", "http://127.0.0.1:3000").unwrap();
        assert_eq!(d.links.len(), 2);
        assert_eq!(d.links[0].url, "http://127.0.0.1:3000");
        d.upsert_link(Some("l2"), "Vercel", "https://x.vercel.app").unwrap();
        assert_eq!(d.links[1].label, "Vercel");
        assert!(d.upsert_link(Some("l9"), "x", "https://x").is_err());
        assert!(d.upsert_link(None, "bad", "javascript:alert(1)").is_err());
        assert!(d.upsert_link(None, "bad", "file:///etc/passwd").is_err());
        assert!(d.upsert_link(None, "", "https://x").is_err());
        d.remove_link("vercel").unwrap();
        d.remove_link("l1").unwrap();
        assert!(d.links.is_empty());
        assert!(d.remove_link("l1").is_err());
    }

    #[test]
    fn agent_actions_need_confirmation_until_unchanged() {
        let mut d = Doc::default();
        let a = d.upsert_action(None, "Start game", "cargo run --release", Some("C:/proj"), "agent").unwrap();
        assert_eq!(a.id, "x1");
        assert!(!a.is_trusted());
        // the user confirms it (what the run op does)
        let fp = d.actions[0].fingerprint();
        d.actions[0].trusted = Some(fp);
        assert!(d.actions[0].is_trusted());
        // relabelled only: still trusted
        d.upsert_action(Some("x1"), "Run game", "cargo run --release", None, "agent").unwrap();
        assert!(d.actions[0].is_trusted());
        assert_eq!(d.actions[0].cwd, "C:/proj");
        // a new command: confirm again
        d.upsert_action(Some("x1"), "Run game", "cargo run --release --features dev", None, "agent").unwrap();
        assert!(!d.actions[0].is_trusted());
        // a new folder: confirm again
        let fp = d.actions[0].fingerprint();
        d.actions[0].trusted = Some(fp);
        d.upsert_action(Some("x1"), "Run game", "cargo run --release --features dev", Some("D:/elsewhere"), "agent").unwrap();
        assert!(!d.actions[0].is_trusted());
        // the user's own action is trusted as written
        let u = d.upsert_action(None, "Dev server", "bun run dev", None, "user").unwrap();
        assert!(u.is_trusted());
        assert_eq!(d.remove_action("dev server").unwrap().id, "x2");
    }

    #[test]
    fn user_save_keeps_agent_actions_unconfirmed() {
        let mut d = Doc::default();
        d.upsert_action(None, "Start", "bun run dev", Some(""), "agent").unwrap();
        d.upsert_link(None, "Local", "localhost:3000").unwrap();
        let v = json!({
            "notes": "## Notes\nport 3000",
            "links": [{"id": "l1", "label": "Local", "url": "http://localhost:3000"}, {"label": "", "url": ""}],
            "actions": [
                {"id": "x1", "label": "Start dev", "command": "bun run dev", "cwd": ""},
                {"label": "Test", "command": "bun test", "cwd": ""}
            ]
        });
        d.replace_from_user(&v).unwrap();
        assert_eq!(d.notes, "## Notes\nport 3000");
        assert_eq!(d.links.len(), 1);
        assert_eq!(d.links[0].id, "l1");
        assert_eq!(d.actions.len(), 2);
        assert_eq!(d.actions[0].id, "x1");
        assert_eq!(d.actions[0].label, "Start dev");
        assert!(!d.actions[0].is_trusted(), "the agent's command is still unconfirmed");
        assert_eq!(d.actions[0].by, "agent");
        assert!(d.actions[1].is_trusted(), "the user's new action is trusted");
        // the user edits the agent's command: now it is the user's own
        let v = json!({"notes": "", "links": [], "actions": [{"id": "x1", "label": "Start dev", "command": "bun run dev --port 3001", "cwd": ""}]});
        d.replace_from_user(&v).unwrap();
        assert!(d.actions[0].is_trusted());
        assert_eq!(d.actions[0].by, "user");
    }

    #[test]
    fn protected_ports_and_processes_are_never_killed() {
        for cmd in [
            "npx kill-port 4833",
            "bunx kill-port 5173",
            "Stop-Process -Id 7008",
            "taskkill /F /PID 25848",
            "kill -9 26584",
            "Get-NetTCPConnection -LocalPort 4810 | ForEach-Object { Stop-Process -Id $_.OwningProcess -Force }",
            "fuser -k 8090/tcp",
            "lsof -ti :5180 | xargs kill -9",
            "taskkill /IM bun.exe /F",
            "Stop-Process -Name bun",
            "Get-Process node | Stop-Process",
            "pkill -f node",
            "killall bun",
            "curl -X POST http://127.0.0.1:4837/shutdown",
            "agent-console.exe --replace",
            "bun run tools/stop.ts",
        ] {
            assert!(protected_reason(cmd).is_some(), "{cmd}");
        }
        for cmd in [
            "bun run dev",
            "cargo run --release",
            "bun run dev -- --port 5173",
            "Start-Process target/release/game.exe",
            "taskkill /F /IM dead_air.exe; cargo run --release",
            "Stop-Process -Name dead_air -ErrorAction SilentlyContinue; Start-Process .\\target\\release\\dead_air.exe",
            "npx kill-port 3000 && bun run dev",
            "echo 4833",
            "curl -X POST http://127.0.0.1:3000/shutdown",
        ] {
            assert_eq!(protected_reason(cmd), None, "{cmd}");
        }
        let mut d = Doc::default();
        let e = d.upsert_action(None, "Restart console", "taskkill /F /IM agent-console.exe", None, "agent").unwrap_err();
        assert!(e.contains("refused"), "{e}");
    }

    #[test]
    fn saved_and_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let mut docs = Docs::open(dir.path());
        docs.edit("a1", |d| d.upsert_link(None, "Local", "localhost:5173")).unwrap();
        docs.edit("a2", |d| d.set_notes("  ")).unwrap();
        assert!(!docs.map.contains_key("a2"), "an empty doc is not kept");
        let again = Docs::open(dir.path());
        assert_eq!(again.get("a1").links[0].url, "http://localhost:5173");
        let pubj = again.public_json();
        assert_eq!(pubj["a1"]["links"][0]["label"], "Local");
        assert!(pubj.get("a2").is_none());
    }
}
