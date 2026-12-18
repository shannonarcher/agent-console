//! Grok backend: `grok agent --no-leader -m <model> --effort <e> stdio`, speaking
//! ACP (JSON-RPC 2.0 over stdio). One process per console agent for now.
//! A single driver task owns the protocol state machine (handshake, pending
//! requests, permission options, text buffers).
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::{read_lines, spawn_stderr, spawn_waiter, spawn_writer, Block, Cmd, Emitter, EngineEvent, Handle, PermOption, StartOpts, ToolStatus};

pub fn find_grok(override_bin: Option<&str>) -> Option<String> {
    if let Some(b) = override_bin {
        return Some(b.to_string());
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let mut candidates: Vec<PathBuf> = vec![
        Path::new(&home).join(".grok/bin/grok.exe"),
        Path::new(&home).join(".grok/bin/grok"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("grok.exe"));
            candidates.push(dir.join("grok"));
        }
    }
    candidates.into_iter().find(|c| c.is_file()).map(|c| c.to_string_lossy().to_string())
}

enum Pending {
    Initialize,
    Resume,
    Load,
    New,
    Prompt { started: Instant },
}

struct Driver {
    em: Emitter,
    raw_tx: mpsc::UnboundedSender<String>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    session_id: Option<String>,
    resume_id: Option<String>,
    cwd: String,
    model: String,
    loading: bool,
    in_turn: bool,
    queued: Vec<String>,
    text_buf: String,
    think_buf: String,
    perms: HashMap<String, (Value, Vec<PermOption>)>,
    /// The console's MCP server as an ACP McpServer (http), given to every session/new, load and
    /// resume once initialize says the agent takes HTTP MCP servers.
    console_mcp: Option<Value>,
    mcp_http: bool,
    /// Open `_x.ai/ask_user_question` requests: console id -> JSON-RPC id.
    asks: HashMap<String, Value>,
}

impl Driver {
    fn write(&self, v: Value) {
        let _ = self.raw_tx.send(v.to_string());
    }

    fn request(&mut self, method: &str, params: Value, kind: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    fn notify(&self, method: &str, params: Value) {
        self.write(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn base(&self) -> Value {
        json!({ "cwd": self.cwd, "mcpServers": mcp_servers(self.mcp_http, self.console_mcp.as_ref()) })
    }

    fn handshake(&mut self) {
        self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "agent-console", "version": env!("CARGO_PKG_VERSION") }
            }),
            Pending::Initialize,
        );
    }

    fn flush_text(&mut self) {
        if !self.think_buf.is_empty() {
            let t = std::mem::take(&mut self.think_buf);
            self.em.emit(EngineEvent::Thinking { text: t, parent: None });
        }
        if !self.text_buf.is_empty() {
            let t = std::mem::take(&mut self.text_buf);
            self.em.emit(EngineEvent::Text { text: t, parent: None });
        }
    }

    fn ready(&mut self) {
        if let Some(sid) = &self.session_id {
            self.em.emit(EngineEvent::Init { session_id: sid.clone(), model: Some(self.model.clone()) });
        }
        let queued = std::mem::take(&mut self.queued);
        for text in queued {
            self.prompt(text);
        }
    }

    fn prompt(&mut self, text: String) {
        let Some(sid) = self.session_id.clone() else {
            self.queued.push(text);
            return;
        };
        self.in_turn = true;
        let started = Instant::now();
        let mut base = self.base();
        base["sessionId"] = json!(sid);
        base["prompt"] = json!([{ "type": "text", "text": text }]);
        base.as_object_mut().map(|o| o.remove("cwd"));
        base.as_object_mut().map(|o| o.remove("mcpServers"));
        self.request("session/prompt", base, Pending::Prompt { started });
    }

    fn on_response(&mut self, id: u64, result: Option<Value>, error: Option<Value>) {
        let Some(kind) = self.pending.remove(&id) else { return };
        match kind {
            Pending::Initialize => {
                if let Some(e) = error {
                    self.em.emit(EngineEvent::Error { message: format!("grok initialize failed: {e}") });
                    return;
                }
                self.mcp_http = result.as_ref().and_then(|r| r.pointer("/agentCapabilities/mcpCapabilities/http")).and_then(|v| v.as_bool()).unwrap_or(false);
                if self.console_mcp.is_some() && !self.mcp_http {
                    self.em.emit(EngineEvent::Status { text: "this grok version does not take HTTP MCP servers: console tools are off for this session".into() });
                }
                if let Some(sid) = self.resume_id.clone() {
                    let mut p = self.base();
                    p["sessionId"] = json!(sid);
                    self.request("session/resume", p, Pending::Resume);
                } else {
                    let p = self.base();
                    self.request("session/new", p, Pending::New);
                }
            }
            Pending::Resume => {
                if error.is_none() {
                    self.session_id = self.resume_id.clone();
                    self.ready();
                } else {
                    self.loading = true; // suppress replayed history
                    let mut p = self.base();
                    p["sessionId"] = json!(self.resume_id.clone());
                    self.request("session/load", p, Pending::Load);
                }
            }
            Pending::Load => {
                self.loading = false;
                if error.is_none() {
                    self.session_id = self.resume_id.clone();
                    self.ready();
                } else {
                    self.em.emit(EngineEvent::Status { text: "could not resume the Grok session, starting a new one".into() });
                    let p = self.base();
                    self.request("session/new", p, Pending::New);
                }
            }
            Pending::New => {
                match result.as_ref().and_then(|r| r.get("sessionId")).and_then(|s| s.as_str()) {
                    Some(sid) => {
                        self.session_id = Some(sid.to_string());
                        self.ready();
                    }
                    None => self.em.emit(EngineEvent::Error { message: format!("grok session/new failed: {}", error.unwrap_or(Value::Null)) }),
                }
            }
            Pending::Prompt { started } => {
                self.in_turn = false;
                self.flush_text();
                let duration_ms = Some(started.elapsed().as_millis() as u64);
                if let Some(e) = error {
                    self.em.emit(EngineEvent::Error { message: e.get("message").and_then(|m| m.as_str()).unwrap_or(&e.to_string()).to_string() });
                    self.em.emit(EngineEvent::Stop { reason: "error".into(), cost: None, duration_ms });
                } else {
                    let reason = result.as_ref().and_then(|r| r.get("stopReason")).and_then(|s| s.as_str()).unwrap_or("end_turn").to_string();
                    self.em.emit(EngineEvent::Stop { reason, cost: None, duration_ms });
                }
            }
        }
    }

    fn on_update(&mut self, u: &Value) {
        if self.loading {
            return;
        }
        let kind = u.get("sessionUpdate").and_then(|k| k.as_str()).unwrap_or("");
        let text = u
            .get("content")
            .filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("text"))
            .and_then(|c| c.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        match kind {
            "agent_message_chunk" => {
                if !self.think_buf.is_empty() {
                    self.flush_text();
                }
                self.text_buf.push_str(&text);
                if !text.is_empty() {
                    self.em.emit(EngineEvent::Delta { block: Block::Text, text, parent: None });
                }
            }
            "agent_thought_chunk" => {
                if !self.text_buf.is_empty() {
                    self.flush_text();
                }
                self.think_buf.push_str(&text);
                if !text.is_empty() {
                    self.em.emit(EngineEvent::Delta { block: Block::Thinking, text, parent: None });
                }
            }
            "tool_call" => {
                self.flush_text();
                let id = u.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let title = u.get("title").and_then(|v| v.as_str()).map(String::from);
                let tk = u.get("kind").and_then(|v| v.as_str()).map(String::from);
                self.em.emit(EngineEvent::ToolCall {
                    id: id.clone(),
                    name: title.clone().or_else(|| tk.clone()).unwrap_or_else(|| "tool".into()),
                    input: u.get("rawInput").cloned().unwrap_or(json!({})),
                    title,
                    tool_kind: tk,
                    parent: None,
                });
                match u.get("status").and_then(|s| s.as_str()) {
                    Some("completed") => self.em.emit(EngineEvent::ToolUpdate { id, status: Some(ToolStatus::Done), output: Some(acp_content(u)), title: None }),
                    Some("failed") => self.em.emit(EngineEvent::ToolUpdate { id, status: Some(ToolStatus::Failed), output: Some(acp_content(u)), title: None }),
                    _ => {}
                }
            }
            "tool_call_update" => {
                let id = u.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let status = match u.get("status").and_then(|s| s.as_str()) {
                    Some("completed") => Some(ToolStatus::Done),
                    Some("failed") => Some(ToolStatus::Failed),
                    Some(_) => Some(ToolStatus::Running),
                    None => None,
                };
                let out = acp_content(u);
                if status.is_some() || !out.is_empty() {
                    self.em.emit(EngineEvent::ToolUpdate {
                        id,
                        status,
                        output: if out.is_empty() { None } else { Some(out) },
                        title: u.get("title").and_then(|v| v.as_str()).map(String::from),
                    });
                }
            }
            "usage_update" | "response_completed" => {
                let usage = u.get("usage").unwrap_or(u);
                let ctx = ["contextTokens", "context_tokens", "totalTokens", "total_tokens"].iter().find_map(|k| usage.get(k).and_then(|v| v.as_u64()));
                let win = ["contextWindow", "context_window"].iter().find_map(|k| usage.get(k).and_then(|v| v.as_u64())).unwrap_or(256_000);
                if let Some(c) = ctx {
                    self.em.emit(EngineEvent::Usage { context: Some(c), window: Some(win), input: None, output: None, cost: None });
                }
            }
            _ => {}
        }
    }

    fn on_permission(&mut self, msg: &Value) {
        let p = msg.get("params").cloned().unwrap_or(Value::Null);
        let tc = p.get("toolCall").cloned().unwrap_or(Value::Null);
        let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
        let id = rpc_id.to_string();
        let options: Vec<PermOption> = p
            .get("options")
            .and_then(|o| o.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|o| PermOption {
                        option_id: o.get("optionId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        kind: o.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.perms.insert(id.clone(), (rpc_id, options.clone()));
        let title = tc.get("title").and_then(|v| v.as_str()).map(String::from);
        let tk = tc.get("kind").and_then(|v| v.as_str()).map(String::from);
        self.em.emit(EngineEvent::Permission {
            id,
            name: title.clone().or_else(|| tk.clone()).unwrap_or_else(|| "tool".into()),
            input: tc.get("rawInput").cloned().unwrap_or(json!({})),
            title,
            tool_kind: tk,
            options,
            parent: None,
        });
    }

    /// Grok's ask_user_question (verified live with grok 1.0.96): a request with
    /// {sessionId, toolCallId, questions: [{question, options: [{label, description}],
    /// multiSelect}], mode}, answered with {outcome: "accepted", answers: {question: label}}
    /// or {outcome: "cancelled"}.
    fn on_question(&mut self, msg: &Value) {
        let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
        let id = format!("ask-{}", rpc_id);
        let mut questions = msg.get("params").and_then(|p| p.get("questions")).cloned().unwrap_or(json!([]));
        if let Some(qs) = questions.as_array_mut() {
            for q in qs {
                if q.get("multiSelect").map(|m| m.is_null()).unwrap_or(true) {
                    q["multiSelect"] = json!(false);
                }
            }
        }
        self.asks.insert(id.clone(), rpc_id);
        self.em.emit(EngineEvent::Question { id, questions, parent: None });
    }

    fn answer_question(&mut self, id: &str, answers: Option<Value>) {
        let Some(rpc_id) = self.asks.remove(id) else { return };
        let result = match answers {
            Some(a) => json!({ "outcome": "accepted", "answers": a }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.write(json!({"jsonrpc": "2.0", "id": rpc_id, "result": result}));
    }

    fn answer_permission(&mut self, id: &str, allow: bool, always: bool) {
        let Some((rpc_id, options)) = self.perms.remove(id) else { return };
        let pick = |kinds: &[&str]| options.iter().find(|o| kinds.contains(&o.kind.as_str())).map(|o| o.option_id.clone());
        let opt = if allow {
            if always { pick(&["allow_always", "allow_once"]) } else { pick(&["allow_once", "allow_always"]) }
        } else {
            pick(&["reject_once", "reject_always"])
        };
        let outcome = match opt {
            Some(o) => json!({ "outcome": "selected", "optionId": o }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.write(json!({"jsonrpc": "2.0", "id": rpc_id, "result": { "outcome": outcome }}));
    }

    fn on_line(&mut self, line: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(line) else { return };
        let method = msg.get("method").and_then(|m| m.as_str());
        if method.is_none() && msg.get("id").is_some() && (msg.get("result").is_some() || msg.get("error").is_some()) {
            if let Some(id) = msg.get("id").and_then(|i| i.as_u64()) {
                self.on_response(id, msg.get("result").cloned(), msg.get("error").cloned());
            }
            return;
        }
        match method {
            Some("session/update") => {
                let u = msg.get("params").and_then(|p| p.get("update")).cloned().unwrap_or(Value::Null);
                self.on_update(&u);
            }
            Some("session/request_permission") => self.on_permission(&msg),
            Some("_x.ai/ask_user_question") if msg.get("id").is_some() => self.on_question(&msg),
            Some(m) if msg.get("id").is_some() => {
                // A request we do not support (fs/terminal); we declared no such capabilities.
                self.write(json!({"jsonrpc": "2.0", "id": msg["id"], "error": { "code": -32601, "message": format!("unsupported: {m}") }}));
            }
            _ => {}
        }
    }

    fn interrupt(&mut self) {
        if let (Some(sid), true) = (self.session_id.clone(), self.in_turn) {
            self.notify("session/cancel", json!({ "sessionId": sid }));
        }
        for id in self.asks.keys().cloned().collect::<Vec<_>>() {
            self.answer_question(&id, None);
        }
        let ids: Vec<String> = self.perms.keys().cloned().collect();
        for id in ids {
            if let Some((rpc_id, _)) = self.perms.remove(&id) {
                self.write(json!({"jsonrpc": "2.0", "id": rpc_id, "result": { "outcome": { "outcome": "cancelled" } }}));
            }
            self.em.emit(EngineEvent::PermissionCancel { id });
        }
    }
}

fn acp_content(u: &Value) -> String {
    let mut parts: Vec<String> = vec![];
    if let Some(arr) = u.get("content").and_then(|c| c.as_array()) {
        for c in arr {
            match c.get("type").and_then(|t| t.as_str()) {
                Some("content") => {
                    if let Some(t) = c.get("content").filter(|cc| cc.get("type").and_then(|t| t.as_str()) == Some("text")).and_then(|cc| cc.get("text")).and_then(|t| t.as_str()) {
                        parts.push(t.to_string());
                    }
                }
                Some("diff") => parts.push(format!("diff {}", c.get("path").and_then(|p| p.as_str()).unwrap_or(""))),
                Some("terminal") => parts.push("[terminal]".into()),
                _ => {}
            }
        }
    }
    if parts.is_empty() {
        if let Some(r) = u.get("rawOutput") {
            parts.push(match r {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
    }
    parts.join("\n")
}

/// The console's MCP endpoint as an ACP McpServer: streamable HTTP with the bearer token and the
/// agent's node id as headers (sent over the agent's stdin, never on its command line).
pub fn acp_mcp_server(url: &str, token: &str, node: &str) -> Value {
    json!({
        "type": "http",
        "name": "console",
        "url": url,
        "headers": [
            {"name": "Authorization", "value": format!("Bearer {token}")},
            {"name": "X-Console-Node", "value": node}
        ]
    })
}

/// The mcpServers of a session request: the console's server when the agent takes HTTP ones.
fn mcp_servers(http: bool, server: Option<&Value>) -> Value {
    match server {
        Some(s) if http => json!([s]),
        _ => json!([]),
    }
}

pub fn start(override_bin: Option<&str>, em: Emitter, opts: StartOpts) -> Handle {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    let console_mcp = opts.console_mcp.as_ref().map(|(u, t)| acp_mcp_server(u, t, &em.node));
    let alive = Arc::new(AtomicBool::new(false));
    let Some(bin) = find_grok(override_bin) else {
        em.emit(EngineEvent::Error { message: "grok CLI not found (set GROK_BIN)".into() });
        em.emit(EngineEvent::Exit { code: None });
        return Handle::new(tx, alive, None);
    };
    let mut cmd = Command::new(&bin);
    cmd.args(["agent", "--no-leader", "-m", &opts.model]);
    if !opts.effort.is_empty() {
        cmd.args(["--effort", &opts.effort]);
    }
    cmd.arg("stdio");
    // Its own login, not provider keys from the shell that started the console.
    super::scrub_env(&mut cmd, "grok");
    cmd.current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            em.emit(EngineEvent::Error { message: format!("could not start grok ({bin}): {e}") });
            em.emit(EngineEvent::Exit { code: None });
            return Handle::new(tx, alive, None);
        }
    };
    alive.store(true, std::sync::atomic::Ordering::SeqCst);
    let pid = child.id();
    let stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");
    let stderr_tail = Arc::new(Mutex::new(Vec::<String>::new()));
    spawn_stderr(stderr, stderr_tail.clone());
    let (raw_tx, raw_rx) = mpsc::unbounded_channel::<String>();
    let (end_tx, end_rx) = oneshot::channel::<()>();
    spawn_writer(stdin, raw_rx, end_tx);
    spawn_waiter(child, end_rx, alive.clone(), em.clone(), stderr_tail);

    // stdout lines -> driver
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        read_lines(stdout, |l| {
            let _ = line_tx.send(l);
        })
        .await;
    });

    tokio::spawn(async move {
        let mut d = Driver {
            em,
            raw_tx: raw_tx.clone(),
            next_id: 1,
            pending: HashMap::new(),
            session_id: None,
            resume_id: opts.resume_session_id.clone(),
            cwd: opts.cwd.clone(),
            model: opts.model.clone(),
            loading: false,
            in_turn: false,
            queued: vec![],
            text_buf: String::new(),
            think_buf: String::new(),
            perms: HashMap::new(),
            asks: HashMap::new(),
            console_mcp,
            mcp_http: false,
        };
        d.handshake();
        loop {
            tokio::select! {
                biased;
                line = line_rx.recv() => match line {
                    Some(l) => d.on_line(&l),
                    None => break,
                },
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Send(text)) => d.prompt(text),
                    Some(Cmd::Interrupt) => d.interrupt(),
                    Some(Cmd::Permission { id, .. }) if id.starts_with("ask-") => d.answer_question(&id, None),
                    Some(Cmd::Permission { id, allow, always, .. }) => d.answer_permission(&id, allow, always),
                    Some(Cmd::Answer { id, answers }) => d.answer_question(&id, Some(answers)),
                    Some(Cmd::Raw(s)) => { let _ = raw_tx.send(s); }
                    Some(Cmd::End) | None => { let _ = raw_tx.send(String::new()); break; }
                }
            }
        }
    });

    Handle::new(tx, alive, pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_mcp_server_for_acp() {
        let s = acp_mcp_server("http://127.0.0.1:4810/mcp", "tok", "a7");
        assert_eq!(s["type"], "http");
        assert_eq!(s["name"], "console");
        assert_eq!(s["url"], "http://127.0.0.1:4810/mcp");
        let h = s["headers"].as_array().unwrap();
        assert!(h.iter().any(|x| x["name"] == "Authorization" && x["value"] == "Bearer tok"));
        assert!(h.iter().any(|x| x["name"] == "X-Console-Node" && x["value"] == "a7"));
        // only when initialize said the agent takes HTTP MCP servers
        assert_eq!(mcp_servers(true, Some(&s)).as_array().unwrap().len(), 1);
        assert_eq!(mcp_servers(false, Some(&s)), json!([]));
        assert_eq!(mcp_servers(true, None), json!([]));
    }
}
