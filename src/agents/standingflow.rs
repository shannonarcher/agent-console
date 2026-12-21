//! Standing docs on the manager (see standing.rs for the doc itself): the `standing_doc`
//! tool, the user's edits from the browser, and running a doc's actions. An action runs as a
//! child process of the engine host; its output reaches browsers as appended chunks over the
//! websocket, at most every 200 ms per action (no polling: chunks arrive as the process
//! writes them and the actor's existing tick flushes a held-back one).
use std::collections::HashMap;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use super::{Job, Manager};
use crate::approvals::{hard_deny_reason, ToolRequest};
use crate::bus::Client;
use crate::protocol::{now_ms, ClientOp};
use crate::standing::{protected_reason, Doc, PROTECTED_PIDS};

/// Output kept per action run (the tail).
const OUT_KEEP: usize = 16 * 1024;
/// Output chunks of one run go out at most this often.
const EMIT_EVERY: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(crate) struct DocRuns {
    pub map: HashMap<String, ActionRun>,
    token: u64,
}

pub(crate) struct ActionRun {
    node: String,
    action: String,
    token: u64,
    pid: Option<u32>,
    /// running, exited (code 0), failed, stopped
    state: String,
    started: u64,
    ended: Option<u64>,
    code: Option<i32>,
    stopping: bool,
    out: String,
    /// Output not sent yet.
    pending: String,
    last_emit: Instant,
}

impl ActionRun {
    fn json(&self, with_out: bool) -> Value {
        let mut v = json!({"state": self.state, "started": self.started, "ended": self.ended, "code": self.code, "pid": self.pid});
        if with_out {
            v["out"] = json!(self.out);
        }
        v
    }
}

fn key(node: &str, action: &str) -> String {
    format!("{node}/{action}")
}

/// Keeps the last `max` bytes of `s`, cut at a character boundary.
fn keep_tail(s: &mut String, max: usize) {
    if s.len() > max {
        let mut cut = s.len() - max;
        while !s.is_char_boundary(cut) {
            cut += 1;
        }
        s.drain(..cut);
    }
}

/// The shell an action runs in: ACTION_SHELL, else PowerShell on Windows and sh elsewhere.
fn shell_command(command: &str) -> tokio::process::Command {
    let shell = std::env::var("ACTION_SHELL").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| if cfg!(windows) { "powershell".into() } else { "sh".into() });
    let base = std::path::Path::new(&shell).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mut cmd = tokio::process::Command::new(&shell);
    match base.as_str() {
        "cmd" => {
            cmd.arg("/C");
            #[cfg(windows)]
            cmd.raw_arg(command);
            #[cfg(not(windows))]
            cmd.arg(command);
        }
        "powershell" | "pwsh" => {
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        }
        _ => {
            cmd.args(["-c", command]);
        }
    }
    cmd
}

/// Stops a run's whole process tree (off the actor: taskkill takes a moment).
fn kill_tree(pid: u32) {
    if PROTECTED_PIDS.contains(&pid) || pid == std::process::id() {
        return;
    }
    tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        crate::kill_process_tree(pid);
        #[cfg(not(windows))]
        {
            // the action runs in its own process group: end all of it
            let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
            crate::kill_process_tree(pid);
        }
    });
}

impl Manager {
    pub(super) fn docs_json(&self) -> Value {
        self.docs.public_json()
    }

    /// Every action run the console knows of (running or the last one of each action), with output.
    pub(super) fn doc_runs_json(&self) -> Value {
        json!(self.doc_runs.map.values().map(|r| json!({"node": r.node, "action": r.action, "run": r.json(true)})).collect::<Vec<_>>())
    }

    fn emit_doc(&mut self, node: &str) {
        let v = json!({"type": "doc", "node": node, "doc": self.docs.get(node).public_json()});
        self.emit(v);
    }

    /// MCP `standing_doc`: read or edit the caller's doc (or a descendant's).
    pub(super) fn doc_call(&mut self, caller: Option<&str>, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let op = s("op").ok_or("missing required argument: op (read, set_notes, upsert_link, remove_link, upsert_action, remove_action)")?;
        let id = s("node").or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
        self.visible(caller, &id)?;
        let need = |k: &str| s(k).ok_or_else(|| format!("{op} needs {k}"));
        let mut note = None;
        let doc = match op.as_str() {
            "read" => self.docs.get(&id),
            "set_notes" => {
                let notes = args.get("notes").and_then(Value::as_str).ok_or("set_notes needs notes (the whole Markdown text; empty clears it)")?.to_string();
                self.docs.edit(&id, |d| d.set_notes(&notes))?.1
            }
            "upsert_link" => {
                let (label, url) = (need("label")?, need("url")?);
                let lid = s("id");
                self.docs.edit(&id, |d| d.upsert_link(lid.as_deref(), &label, &url))?.1
            }
            "remove_link" => {
                let k = s("id").or_else(|| s("label")).ok_or("remove_link needs id or label")?;
                self.docs.edit(&id, |d| d.remove_link(&k))?.1
            }
            "upsert_action" => {
                let (label, command) = (need("label")?, need("command")?);
                let (aid, cwd) = (s("id"), args.get("cwd").and_then(Value::as_str).map(String::from));
                let (a, d) = self.docs.edit(&id, |d| d.upsert_action(aid.as_deref(), &label, &command, cwd.as_deref(), "agent"))?;
                if !a.is_trusted() {
                    note = Some("The user confirms this action in the console before it first runs (and again after its command or folder changes). You cannot run it yourself.");
                }
                d
            }
            "remove_action" => {
                let k = s("id").or_else(|| s("label")).ok_or("remove_action needs id or label")?;
                self.docs.edit(&id, |d| d.remove_action(&k))?.1
            }
            _ => return Err(format!("unknown op {op:?}: read, set_notes, upsert_link, remove_link, upsert_action or remove_action")),
        };
        if op != "read" {
            self.emit_doc(&id);
        }
        let mut v = json!({"node": id, "doc": doc.public_json()});
        if let Some(n) = note {
            v["note"] = json!(n);
        }
        // running actions, so the agent can tell the user what is up
        let running: Vec<Value> = self.doc_runs.map.values().filter(|r| r.node == id).map(|r| json!({"action": r.action, "state": r.state, "code": r.code})).collect();
        if !running.is_empty() {
            v["runs"] = json!(running);
        }
        Ok(v)
    }

    pub(super) fn doc_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::DocSave { node, doc } => {
                self.need(&node)?;
                self.docs.edit(&node, |d| d.replace_from_user(&doc))?;
                self.emit_doc(&node);
            }
            ClientOp::DocRun { node, action, confirm } => self.doc_run(client, &node, &action, confirm)?,
            ClientOp::DocStop { node, action } => self.doc_stop(&node, &action)?,
            _ => {}
        }
        Ok(())
    }

    /// Runs an action. One the user has not confirmed (new, or its command changed since) or
    /// one the danger check flags gets a confirmation in the browser first; one that would
    /// kill a protected port or process never runs.
    fn doc_run(&mut self, client: &Client, node: &str, action: &str, confirm: bool) -> Result<(), String> {
        let n = self.need(node)?;
        let doc: Doc = self.docs.get(node);
        let a = doc.actions.iter().find(|a| a.id == action).cloned().ok_or("no such action")?;
        if let Some(why) = protected_reason(&a.command) {
            return Err(format!("refused: {why}"));
        }
        let k = key(node, action);
        if self.doc_runs.map.get(&k).is_some_and(|r| r.state == "running") {
            return Err(format!("\"{}\" is already running; stop it first", a.label));
        }
        let base = std::path::PathBuf::from(&n.cwd);
        let dir = if a.cwd.trim().is_empty() { base } else { base.join(a.cwd.trim()) };
        let input = json!({"command": a.command});
        let danger = hard_deny_reason(&ToolRequest { name: "Bash", kind: "execute", input: &input });
        if !confirm && (!a.is_trusted() || danger.is_some()) {
            client.send(&json!({
                "type": "doc_confirm", "node": node, "action": a.id, "label": a.label, "command": a.command,
                "cwd": dir.display().to_string(), "by": a.by, "reason": danger, "changed": a.trusted.is_some(),
            }));
            return Ok(());
        }
        if !dir.is_dir() {
            return Err(format!("the folder {} does not exist", dir.display()));
        }
        if !a.is_trusted() {
            let id = a.id.clone();
            self.docs.edit(node, |d| {
                if let Some(x) = d.actions.iter_mut().find(|x| x.id == id) {
                    x.trusted = Some(x.fingerprint());
                }
                Ok(())
            })?;
            self.emit_doc(node);
        }
        let mut cmd = shell_command(&a.command);
        cmd.current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(false);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| format!("could not start \"{}\": {e}", a.label))?;
        self.doc_runs.token += 1;
        let token = self.doc_runs.token;
        let pid = child.id();
        let run = ActionRun {
            node: node.to_string(),
            action: action.to_string(),
            token,
            pid,
            state: "running".into(),
            started: now_ms(),
            ended: None,
            code: None,
            stopping: false,
            out: String::new(),
            pending: String::new(),
            last_emit: Instant::now(),
        };
        let v = json!({"type": "doc_run", "node": node, "action": action, "run": run.json(true)});
        self.doc_runs.map.insert(k.clone(), run);
        self.emit(v);
        let tx = self.job_tx.clone();
        let readers: Vec<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = [
            child.stdout.take().map(|r| Box::new(r) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            child.stderr.take().map(|r| Box::new(r) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        ]
        .into_iter()
        .flatten()
        .collect();
        for mut r in readers {
            let (tx, k) = (tx.clone(), k.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                loop {
                    match r.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(got) => {
                            let text = String::from_utf8_lossy(&buf[..got]).into_owned();
                            let k = k.clone();
                            let job: Job = Box::new(move |m: &mut Manager| m.doc_output(&k, token, &text));
                            if tx.send(job).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
        tokio::spawn(async move {
            let code = child.wait().await.ok().and_then(|s| s.code());
            let job: Job = Box::new(move |m: &mut Manager| m.doc_exit(&k, token, code));
            let _ = tx.send(job);
        });
        Ok(())
    }

    fn doc_output(&mut self, k: &str, token: u64, text: &str) {
        let Some(r) = self.doc_runs.map.get_mut(k).filter(|r| r.token == token) else { return };
        r.out.push_str(text);
        keep_tail(&mut r.out, OUT_KEEP);
        r.pending.push_str(text);
        keep_tail(&mut r.pending, OUT_KEEP);
        if r.last_emit.elapsed() >= EMIT_EVERY {
            self.emit_run(k, false);
        }
    }

    /// Sends a run's held-back output (and its state when it changed).
    fn emit_run(&mut self, k: &str, with_state: bool) {
        let Some(r) = self.doc_runs.map.get_mut(k) else { return };
        if r.pending.is_empty() && !with_state {
            return;
        }
        let append = std::mem::take(&mut r.pending);
        r.last_emit = Instant::now();
        let v = json!({"type": "doc_run", "node": r.node, "action": r.action, "run": r.json(false), "append": append});
        self.emit(v);
    }

    /// Called from the actor's existing tick: output held back by the throttle goes out.
    pub(super) fn flush_doc_runs(&mut self) {
        if self.doc_runs.map.is_empty() {
            return;
        }
        let due: Vec<String> = self.doc_runs.map.iter().filter(|(_, r)| !r.pending.is_empty() && r.last_emit.elapsed() >= EMIT_EVERY).map(|(k, _)| k.clone()).collect();
        for k in due {
            self.emit_run(&k, false);
        }
    }

    fn doc_exit(&mut self, k: &str, token: u64, code: Option<i32>) {
        let Some(r) = self.doc_runs.map.get_mut(k).filter(|r| r.token == token) else { return };
        r.state = if r.stopping { "stopped" } else if code == Some(0) { "exited" } else { "failed" }.into();
        r.code = code;
        r.ended = Some(now_ms());
        r.pid = None;
        self.emit_run(k, true);
    }

    fn doc_stop(&mut self, node: &str, action: &str) -> Result<(), String> {
        let r = self.doc_runs.map.get_mut(&key(node, action)).filter(|r| r.state == "running").ok_or("it is not running")?;
        r.stopping = true;
        if let Some(pid) = r.pid {
            kill_tree(pid);
        }
        Ok(())
    }

    /// An agent is deleted: its doc goes, and its running actions stop.
    pub(super) fn doc_forget(&mut self, node: &str) {
        let prefix = format!("{node}/");
        let keys: Vec<String> = self.doc_runs.map.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
        for k in keys {
            if let Some(pid) = self.doc_runs.map.get(&k).and_then(|r| r.pid) {
                kill_tree(pid);
            }
            self.doc_runs.map.remove(&k);
        }
        self.docs.remove(node);
    }

    /// The host stops: running actions stop with it (nothing it started outlives the console).
    pub(super) fn doc_shutdown(&mut self) {
        for r in self.doc_runs.map.values() {
            if let Some(pid) = r.pid.filter(|p| !PROTECTED_PIDS.contains(p)) {
                crate::kill_process_tree(pid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_is_cut_at_a_char_boundary() {
        let mut s = "ab€cd".to_string();
        keep_tail(&mut s, 4);
        assert_eq!(s, "cd");
        let mut s = "hello".to_string();
        keep_tail(&mut s, 10);
        assert_eq!(s, "hello");
    }
}
