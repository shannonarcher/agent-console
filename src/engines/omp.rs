//! omp ("Oh My Pi") backend: `omp --mode rpc --approval-mode always-ask`, newline-delimited
//! JSON over stdio (omp's own protocol, not JSON-RPC). One process per console agent.
//!
//! Approvals: in always-ask mode every write or exec tool call pauses on an
//! `extension_ui_request` `select` dialog titled "Allow tool: <name>". The dialog carries no
//! tool-call id, so it is matched to the `tool_execution_start` before it by tool name, and
//! becomes an `EngineEvent::Permission` with that call's structured arguments. omp's own
//! subagents (its `task` tool) run headless: the console's `config.yml` sets every write/exec
//! tool to `prompt`, which a headless subagent cannot satisfy, so such calls are rejected
//! there instead of running without a card (see omp_config::policy_yml).
//!
//! Each agent runs with its own omp agent folder `state/omp/agents/<node>/agent`
//! (PI_CODING_AGENT_DIR): models.yml (providers), config.yml (approval policy), mcp.json (the
//! console's tools) and the omp sessions, so nothing of the user's own omp setup is used or
//! changed.
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::omp_config::{self, OmpConfig};
use super::{read_lines, spawn_stderr, spawn_waiter, spawn_writer, Block, Cmd, Emitter, EngineEvent, Handle, StartOpts, ToolStatus};

pub fn find_omp(override_bin: Option<&str>) -> Option<String> {
    if let Some(b) = override_bin {
        return Some(b.to_string());
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let mut candidates: Vec<PathBuf> = vec![];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(Path::new(&local).join("omp").join("omp.exe"));
    }
    candidates.push(Path::new(&home).join(".local/bin/omp"));
    candidates.push(Path::new(&home).join(".bun/bin/omp.exe"));
    candidates.push(Path::new(&home).join(".bun/bin/omp"));
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("omp.exe"));
            candidates.push(dir.join("omp"));
        }
    }
    candidates.into_iter().find(|c| c.is_file()).map(|c| c.to_string_lossy().to_string())
}

/// The console's name for an omp tool: its MCP tools become `mcp__console__<tool>` like
/// Claude's, so approval rules and ask rules match them the same way.
pub fn console_name(name: &str) -> String {
    match name.strip_prefix("mcp__console_") {
        Some(rest) if !rest.starts_with('_') => format!("mcp__console__{rest}"),
        _ => name.to_string(),
    }
}

/// The console tool kind for an omp tool (passed as the hint). omp's own `task` subagents are
/// not console agents: never "delegate", so the console does not make child nodes for them.
pub fn kind_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "read" => "read",
        "grep" | "glob" | "find" | "ast_grep" | "web_search" => "search",
        "edit" | "write" | "ast_edit" => "edit",
        "bash" | "eval" | "debug" => "execute",
        "todo" | "think" | "wait" => "think",
        "task" => "harness_task",
        _ => return None,
    })
}

static EDIT_HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\[([^\]\r\n]+?)#[0-9A-Fa-f]{4}\]").unwrap());
static EDIT_MOVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*MV\s+"?([^"\r\n]+?)"?\s*$"#).unwrap());

/// Arguments as the console's rules read them: eval code is checked like a shell command,
/// and the files a hashline `edit` patch touches are listed in `paths`.
pub fn rule_input(name: &str, args: &Value) -> Value {
    let mut v = args.clone();
    let Some(o) = v.as_object_mut() else { return v };
    match name {
        "eval" => {
            if let Some(code) = args.get("code").and_then(|c| c.as_str()) {
                o.insert("command".into(), json!(code));
            }
        }
        "edit" => {
            if let Some(patch) = args.get("input").and_then(|c| c.as_str()) {
                let mut paths: Vec<String> = EDIT_HEADER.captures_iter(patch).map(|c| c[1].trim().to_string()).collect();
                paths.extend(EDIT_MOVE.captures_iter(patch).map(|c| c[1].trim().to_string()));
                paths.dedup();
                if let Some(first) = paths.first() {
                    o.insert("path".into(), json!(first));
                }
                o.insert("paths".into(), json!(paths));
                o.insert("patch".into(), json!(patch));
            }
        }
        _ => {}
    }
    v
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| match b.get("type").and_then(|t| t.as_str()) {
                Some("text") => b.get("text").and_then(|t| t.as_str()).map(String::from),
                Some("image") => Some("[image]".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

struct Start {
    id: String,
    name: String,
    args: Value,
    asked: bool,
}

struct Dialog {
    options: Vec<String>,
    name: String,
}

struct Driver {
    em: Emitter,
    raw_tx: mpsc::UnboundedSender<String>,
    model: String,
    ready: bool,
    vision: bool,
    queued: Vec<(String, Vec<crate::server::uploads::Image>)>,
    in_run: bool,
    run_started: Option<Instant>,
    session_id: Option<String>,
    text_buf: String,
    /// this assistant message came as deltas (its message_end must not repeat it)
    streamed: bool,
    think_buf: String,
    /// Tool calls started and not finished, oldest first (for matching approval dialogs).
    starts: VecDeque<Start>,
    /// Open approval dialogs: dialog id -> options.
    dialogs: HashMap<String, Dialog>,
    cost: f64,
    last_stop: Option<(String, Option<String>)>,
    next_id: u64,
}

impl Driver {
    fn write(&self, v: Value) {
        let _ = self.raw_tx.send(v.to_string());
    }

    fn req(&mut self, prefix: &str, mut v: Value) {
        self.next_id += 1;
        v["id"] = json!(format!("{prefix}-{}", self.next_id));
        self.write(v);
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

    fn prompt(&mut self, text: String, images: Vec<crate::server::uploads::Image>) {
        if !self.ready {
            self.queued.push((text, images));
            return;
        }
        if self.run_started.is_none() {
            self.run_started = Some(Instant::now());
        }
        // during a run the message steers it; otherwise it starts one
        let mut p = json!({"type": "prompt", "message": text});
        if self.in_run {
            p["streamingBehavior"] = json!("steer");
        }
        if self.vision {
            let blocks: Vec<_> = images.iter().filter_map(|i| i.block("omp")).collect();
            if !blocks.is_empty() { p["images"] = Value::Array(blocks); }
        }
        self.req("prompt", p);
    }

    fn on_ready(&mut self) {
        self.ready = true;
        // small frames: deltas only, never the whole partial message each time
        self.req("filter", json!({"type": "set_event_filter", "events": null, "messageUpdates": "delta"}));
        self.req("state", json!({"type": "get_state"}));
        for (t, images) in std::mem::take(&mut self.queued) {
            self.prompt(t, images);
        }
    }

    fn on_state(&mut self, data: &Value) {
        if let Some(sid) = data.get("sessionId").and_then(|s| s.as_str()) {
            if self.session_id.as_deref() != Some(sid) {
                self.session_id = Some(sid.to_string());
                self.em.emit(EngineEvent::Init { session_id: sid.to_string(), model: Some(self.model.clone()) });
            }
        }
        let cu = data.get("contextUsage");
        let ctx = cu.and_then(|c| c.get("tokens")).and_then(|t| t.as_u64());
        let win = cu.and_then(|c| c.get("contextWindow")).and_then(|t| t.as_u64()).or_else(|| data.get("model").and_then(|m| m.get("contextWindow")).and_then(|t| t.as_u64()));
        if ctx.is_some() || win.is_some() {
            self.em.emit(EngineEvent::Usage { context: ctx, window: win, input: None, output: None, cost: None });
        }
    }

    fn on_response(&mut self, msg: &Value) {
        let cmd = msg.get("command").and_then(|c| c.as_str()).unwrap_or("");
        let ok = msg.get("success").and_then(|s| s.as_bool()).unwrap_or(false);
        match cmd {
            "get_state" if ok => {
                if let Some(d) = msg.get("data") {
                    self.on_state(d);
                }
            }
            "prompt" => {
                if !ok {
                    let e = msg.get("error").and_then(|e| e.as_str()).unwrap_or("omp refused the prompt").to_string();
                    self.em.emit(EngineEvent::Error { message: e });
                    if !self.in_run {
                        self.finish("error".into());
                    }
                } else if msg.get("data").and_then(|d| d.get("agentInvoked")) == Some(&json!(false)) && !self.in_run {
                    // handled without a model run (a slash command)
                    self.finish("end_turn".into());
                }
            }
            "set_event_filter" => {}
            _ if !ok => {
                if let Some(e) = msg.get("error").and_then(|e| e.as_str()) {
                    tracing::debug!("omp {cmd} failed: {e}");
                }
            }
            _ => {}
        }
    }

    fn finish(&mut self, reason: String) {
        self.flush_text();
        let duration_ms = self.run_started.take().map(|t| t.elapsed().as_millis() as u64);
        self.em.emit(EngineEvent::Stop { reason, cost: (self.cost > 0.0).then_some(self.cost), duration_ms });
        self.req("state", json!({"type": "get_state"}));
    }

    fn on_message_update(&mut self, ev: &Value) {
        let kind = ev.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let delta = ev.get("delta").and_then(|d| d.as_str()).unwrap_or("").to_string();
        match kind {
            "text_delta" if !delta.is_empty() => {
                self.streamed = true;
                if !self.think_buf.is_empty() {
                    self.flush_text();
                }
                self.text_buf.push_str(&delta);
                self.em.emit(EngineEvent::Delta { block: Block::Text, text: delta, parent: None });
            }
            "thinking_delta" if !delta.is_empty() => {
                self.streamed = true;
                if !self.text_buf.is_empty() {
                    self.flush_text();
                }
                self.think_buf.push_str(&delta);
                self.em.emit(EngineEvent::Delta { block: Block::Thinking, text: delta, parent: None });
            }
            "text_end" | "thinking_end" => self.flush_text(),
            _ => {}
        }
    }

    fn on_message_end(&mut self, m: &Value) {
        if m.get("role").and_then(|r| r.as_str()) != Some("assistant") {
            return;
        }
        // text that arrived without deltas (deltas already filled the buffers otherwise)
        if !std::mem::take(&mut self.streamed) {
            if let Some(blocks) = m.get("content").and_then(|c| c.as_array()) {
                for b in blocks {
                    match b.get("type").and_then(|t| t.as_str()) {
                        Some("text") => self.text_buf.push_str(b.get("text").and_then(|t| t.as_str()).unwrap_or("")),
                        Some("thinking") => self.think_buf.push_str(b.get("thinking").and_then(|t| t.as_str()).unwrap_or("")),
                        _ => {}
                    }
                }
            }
        }
        self.flush_text();
        if let Some(u) = m.get("usage") {
            let n = |k: &str| u.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
            let total = u.get("cost").and_then(|c| c.get("total")).and_then(|c| c.as_f64()).unwrap_or(0.0);
            self.cost += total;
            let context = n("input") + n("cacheRead") + n("cacheWrite") + n("output");
            self.em.emit(EngineEvent::Usage {
                context: (context > 0).then_some(context),
                window: None,
                input: Some(n("input") + n("cacheRead") + n("cacheWrite")),
                output: Some(n("output")),
                cost: Some(self.cost),
            });
        }
        let stop = m.get("stopReason").and_then(|s| s.as_str()).unwrap_or("").to_string();
        let err = m.get("errorMessage").and_then(|s| s.as_str()).map(String::from);
        self.last_stop = Some((stop, err));
    }

    fn on_tool_start(&mut self, msg: &Value) {
        self.flush_text();
        let id = msg.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let raw = msg.get("toolName").and_then(|v| v.as_str()).unwrap_or("tool").to_string();
        let args = msg.get("args").cloned().unwrap_or(json!({}));
        self.em.emit(EngineEvent::ToolCall {
            id: id.clone(),
            name: console_name(&raw),
            input: args.clone(),
            title: None,
            tool_kind: kind_hint(&raw).map(String::from),
            parent: None,
        });
        self.starts.push_back(Start { id, name: raw, args, asked: false });
    }

    fn on_tool_update(&mut self, msg: &Value) {
        let id = msg.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let out = msg.get("partialResult").and_then(|r| r.get("content")).map(text_of).unwrap_or_default();
        if !out.is_empty() {
            self.em.emit(EngineEvent::ToolUpdate { id, status: Some(ToolStatus::Running), output: Some(out), title: None });
        }
    }

    fn on_tool_end(&mut self, msg: &Value) {
        let id = msg.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        self.starts.retain(|s| s.id != id);
        let result = msg.get("result").cloned().unwrap_or(Value::Null);
        let output = result.get("content").map(text_of).unwrap_or_default();
        let is_error = msg.get("isError").and_then(|e| e.as_bool()).unwrap_or(false);
        self.em.emit(EngineEvent::ToolResult { id, output, is_error, parent: None });
    }

    fn on_ui_request(&mut self, msg: &Value) {
        let id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        match method {
            "select" => {
                let title = msg.get("title").and_then(|t| t.as_str()).unwrap_or("");
                let options: Vec<String> = msg.get("options").and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                let Some(rest) = title.strip_prefix("Allow tool: ") else {
                    // not an approval: nothing in the console can answer it
                    self.write(json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
                    return;
                };
                let first = rest.lines().next().unwrap_or("").trim().to_string();
                let detail = rest.split_once('\n').map(|(_, d)| d.trim().to_string()).filter(|d| !d.is_empty());
                let start = self.starts.iter_mut().find(|s| !s.asked && s.name == first);
                let (name, args) = match start {
                    Some(s) => {
                        s.asked = true;
                        (s.name.clone(), s.args.clone())
                    }
                    // a tool run as a command inside another call: only the dialog text is known
                    None => (first.clone(), json!({"description": detail.clone().unwrap_or_default()})),
                };
                self.dialogs.insert(id.clone(), Dialog { options: options.clone(), name: name.clone() });
                self.em.emit(EngineEvent::Permission {
                    id,
                    name: console_name(&name),
                    input: rule_input(&name, &args),
                    title: None,
                    tool_kind: kind_hint(&name).map(String::from),
                    options: vec![],
                    parent: None,
                });
            }
            "confirm" | "input" | "editor" | "form" => {
                self.write(json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
            }
            "cancel" => {
                if let Some(t) = msg.get("targetId").and_then(|t| t.as_str()) {
                    if self.dialogs.remove(t).is_some() {
                        self.em.emit(EngineEvent::PermissionCancel { id: t.to_string() });
                    }
                }
            }
            _ => {} // notify, setStatus, setWidget, setTitle: presentation only
        }
    }

    fn answer_permission(&mut self, id: &str, allow: bool, message: Option<String>, always: bool) {
        let Some(d) = self.dialogs.remove(id) else { return };
        let pick = |pred: &dyn Fn(&str) -> bool| d.options.iter().find(|o| pred(o)).cloned();
        let value = if allow {
            let session = if always { pick(&|o: &str| o.starts_with("Approve") && o.contains("session")) } else { None };
            session.or_else(|| pick(&|o: &str| o == "Approve")).or_else(|| pick(&|o: &str| o.starts_with("Approve")))
        } else {
            pick(&|o: &str| o.starts_with("Deny"))
        };
        match value {
            Some(v) => self.write(json!({"type": "extension_ui_response", "id": id, "value": v})),
            None => self.write(json!({"type": "extension_ui_response", "id": id, "cancelled": true})),
        }
        // omp's Deny carries no reason: the user's words go in as a steer
        if !allow {
            if let Some(m) = message.filter(|m| !m.trim().is_empty()) {
                self.req("steer", json!({"type": "steer", "message": format!("The user denied {}: {m}", console_name(&d.name))}));
            }
        }
    }

    fn interrupt(&mut self) {
        for (id, _) in std::mem::take(&mut self.dialogs) {
            self.write(json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
            self.em.emit(EngineEvent::PermissionCancel { id });
        }
        if self.in_run {
            self.req("abort", json!({"type": "abort"}));
        }
    }

    fn on_line(&mut self, line: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(line) else { return };
        let t = msg.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match t {
            "ready" => self.on_ready(),
            "response" => self.on_response(&msg),
            "agent_start" => {
                self.in_run = true;
                self.last_stop = None;
                if self.run_started.is_none() {
                    self.run_started = Some(Instant::now());
                }
            }
            "message_update" => {
                if let Some(ev) = msg.get("assistantMessageEvent") {
                    self.on_message_update(ev);
                }
            }
            "message_end" => {
                if let Some(m) = msg.get("message") {
                    self.on_message_end(m);
                }
            }
            "tool_execution_start" => self.on_tool_start(&msg),
            "tool_execution_update" => self.on_tool_update(&msg),
            "tool_execution_end" => self.on_tool_end(&msg),
            "extension_ui_request" => self.on_ui_request(&msg),
            "agent_end" if msg.get("isTerminal") != Some(&json!(false)) => {
                self.in_run = false;
                let (stop, err) = self.last_stop.take().unwrap_or_default();
                let reason = match stop.as_str() {
                    "aborted" => "stopped".to_string(),
                    "error" => {
                        if let Some(e) = err {
                            self.em.emit(EngineEvent::Error { message: e });
                        }
                        "error".to_string()
                    }
                    "length" => "max_tokens".to_string(),
                    _ => "end_turn".to_string(),
                };
                // the cards of a run that ended are void
                for (id, _) in std::mem::take(&mut self.dialogs) {
                    self.em.emit(EngineEvent::PermissionCancel { id });
                }
                self.starts.clear();
                self.finish(reason);
            }
            "auto_compaction_end" | "compaction_end" => {
                self.em.emit(EngineEvent::Status { text: "context compacted".into() });
            }
            "notice" => {
                let level = msg.get("level").and_then(|l| l.as_str()).unwrap_or("");
                let text = msg.get("message").or_else(|| msg.get("text")).and_then(|m| m.as_str()).unwrap_or("").to_string();
                if level == "error" && !text.is_empty() {
                    self.em.emit(EngineEvent::Error { message: text });
                }
            }
            _ => {}
        }
    }
}

/// Everything an omp agent needs besides the console: its model, key and files.
pub struct Launch {
    pub agent_dir: PathBuf,
    pub policy: PathBuf,
    pub omp_model: String,
    vision: bool,
    /// (env var, value) for the provider key.
    pub key: Option<(String, String)>,
    pub system_file: Option<PathBuf>,
}

/// Writes the agent's omp folder and resolves the model and its key. Err: a plain-words reason
/// the agent cannot start (no key for the provider).
pub fn prepare(state_dir: &Path, node: &str, cfg: &OmpConfig, opts: &StartOpts, console_tools: &[String], env: impl Fn(&str) -> Option<String>) -> Result<Launch, String> {
    let model = if opts.model.trim().is_empty() { cfg.default_model() } else { opts.model.clone() };
    let r = cfg.resolve(&model);
    let key = match &r.provider {
        Some(p) if p.needs_key() => match cfg.key(p, &env) {
            Some((k, _)) => Some((p.key_env.clone().unwrap_or_default(), k)),
            None => {
                let label = if p.label.is_empty() { p.id.clone() } else { p.label.clone() };
                return Err(format!(
                    "No key for {label}: add it in Settings > Engines (omp), or set {} where the console starts.",
                    p.key_env.as_deref().unwrap_or("its key variable")
                ));
            }
        },
        _ => None,
    };
    let base = omp_config::dir(state_dir).join("agents").join(node);
    let agent_dir = base.join("agent");
    std::fs::create_dir_all(&agent_dir).map_err(|e| format!("could not create {}: {e}", agent_dir.display()))?;
    let w = |p: PathBuf, s: String| std::fs::write(&p, s).map_err(|e| format!("could not write {}: {e}", p.display()));
    w(agent_dir.join("models.yml"), cfg.models_yml())?;
    let policy = omp_config::policy_yml(console_tools);
    w(agent_dir.join("config.yml"), policy.clone())?;
    w(base.join("policy.yml"), policy)?;
    let mcp = agent_dir.join("mcp.json");
    match &opts.console_mcp {
        Some((url, token)) => w(mcp, omp_config::mcp_json(url, token, node))?,
        None => {
            let _ = std::fs::remove_file(mcp);
        }
    }
    let system_file = match opts.system_prompt_append.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(s) => {
            let p = base.join("system.md");
            w(p.clone(), s.to_string())?;
            Some(p)
        }
        None => None,
    };
    let vision = r.provider.as_ref().and_then(|p| p.models.iter().find(|m| m.id == r.model_id))
        .and_then(|m| m.vision).unwrap_or(false);
    Ok(Launch { agent_dir, vision, policy: base.join("policy.yml"), omp_model: r.omp_model, key, system_file })
}

/// The command line (after the binary) for an agent.
pub fn args(l: &Launch, opts: &StartOpts) -> Vec<String> {
    let mut a: Vec<String> = ["--mode", "rpc", "--approval-mode", "always-ask", "--no-extensions", "--no-title", "--allow-home"].iter().map(|s| s.to_string()).collect();
    a.extend(["--config".into(), l.policy.to_string_lossy().to_string()]);
    a.extend(["--cwd".into(), opts.cwd.clone()]);
    a.extend(["--model".into(), l.omp_model.clone()]);
    if let Some(t) = omp_config::thinking_level(&opts.effort) {
        a.extend(["--thinking".into(), t.into()]);
    }
    if let Some(sid) = &opts.resume_session_id {
        a.extend(["--resume".into(), sid.clone()]);
    }
    if let Some(f) = &l.system_file {
        a.extend(["--append-system-prompt".into(), f.to_string_lossy().to_string()]);
    }
    a
}

pub fn start(override_bin: Option<&str>, state_dir: &Path, em: Emitter, opts: StartOpts) -> Handle {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    let alive = Arc::new(AtomicBool::new(false));
    let fail = |em: &Emitter, message: String| {
        em.emit(EngineEvent::Error { message });
        em.emit(EngineEvent::Exit { code: None });
    };
    let Some(bin) = find_omp(override_bin) else {
        fail(&em, "omp CLI not found (set OMP_BIN, or install it: bun install -g @oh-my-pi/pi-coding-agent)".into());
        return Handle::new(tx, alive, None);
    };
    let cfg = OmpConfig::load(state_dir);
    let launch = match prepare(state_dir, &em.node, &cfg, &opts, &crate::mcp::tool_names(), |n| std::env::var(n).ok()) {
        Ok(l) => l,
        Err(e) => {
            fail(&em, e);
            return Handle::new(tx, alive, None);
        }
    };
    let mut cmd = Command::new(&bin);
    cmd.args(args(&launch, &opts));
    // Provider keys from the shell that started the console are removed; the chosen
    // provider's key is handed over on purpose, in the variable its models.yml names.
    super::scrub_env(&mut cmd, "omp");
    cmd.env_remove("OMP_PROFILE").env_remove("PI_PROFILE").env_remove("PI_CONFIG_DIR");
    cmd.env("PI_CODING_AGENT_DIR", &launch.agent_dir);
    if let Some((name, value)) = &launch.key {
        if !name.is_empty() {
            cmd.env(name, value);
        }
    }
    cmd.current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            fail(&em, format!("could not start omp ({bin}): {e}"));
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

    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        read_lines(stdout, |l| {
            let _ = line_tx.send(l);
        })
        .await;
    });

    let model = opts.model.clone();
    tokio::spawn(async move {
        let mut d = Driver {
            em,
            raw_tx: raw_tx.clone(),
            model,
            vision: launch.vision,
            ready: false,
            queued: vec![],
            in_run: false,
            run_started: None,
            session_id: None,
            text_buf: String::new(),
            streamed: false,
            think_buf: String::new(),
            starts: VecDeque::new(),
            dialogs: HashMap::new(),
            cost: 0.0,
            last_stop: None,
            next_id: 0,
        };
        loop {
            tokio::select! {
                biased;
                line = line_rx.recv() => match line {
                    Some(l) => d.on_line(&l),
                    None => break,
                },
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Send(text, images)) => d.prompt(text, images),
                    Some(Cmd::Interrupt) => d.interrupt(),
                    Some(Cmd::Permission { id, allow, message, always }) => d.answer_permission(&id, allow, message, always),
                    Some(Cmd::Answer { .. }) => {}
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

    fn driver() -> (Driver, mpsc::UnboundedReceiver<super::super::Envelope>, mpsc::UnboundedReceiver<String>) {
        let (sink, evs) = mpsc::unbounded_channel();
        let (raw_tx, raw) = mpsc::unbounded_channel();
        let d = Driver {
            em: Emitter { node: "a1".into(), generation: 1, sink },
            raw_tx,
            model: "vercel/anthropic/claude-sonnet-5.5".into(),
            vision: true,
            ready: false,
            queued: vec![],
            in_run: false,
            run_started: None,
            session_id: None,
            text_buf: String::new(),
            streamed: false,
            think_buf: String::new(),
            starts: VecDeque::new(),
            dialogs: HashMap::new(),
            cost: 0.0,
            last_stop: None,
            next_id: 0,
        };
        (d, evs, raw)
    }

    fn drain<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> Vec<T> {
        let mut out = vec![];
        while let Ok(x) = rx.try_recv() {
            out.push(x);
        }
        out
    }

    #[test]
    fn a_turn_with_an_approval() {
        let (mut d, mut evs, mut raw) = driver();
        // a prompt before `ready` waits for it
        d.prompt("hello".into(), vec![]);
        assert!(drain(&mut raw).is_empty());
        d.on_line(r#"{"type":"ready","protocolVersion":1}"#);
        let sent: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(sent[0]["type"], "set_event_filter");
        assert_eq!(sent[0]["messageUpdates"], "delta");
        assert_eq!(sent[1]["type"], "get_state");
        assert_eq!(sent[2]["type"], "prompt");
        assert_eq!(sent[2]["message"], "hello");
        d.on_line(r#"{"id":"state-2","type":"response","command":"get_state","success":true,"data":{"sessionId":"01abc","model":{"contextWindow":1000000}}}"#);
        d.on_line(r#"{"type":"agent_start"}"#);
        d.on_line(r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"hmm"}}"#);
        d.on_line(r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Running it."}}"#);
        d.on_line(r#"{"type":"message_update","assistantMessageEvent":{"type":"text_end"}}"#);
        d.on_line(r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Running it."}],"usage":{"input":10,"output":5,"cacheRead":100,"cacheWrite":0,"cost":{"total":0.25}},"stopReason":"toolUse"}}"#);
        d.on_line(r#"{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"git push"}}"#);
        d.on_line(r#"{"type":"extension_ui_request","id":"u1","method":"select","title":"Allow tool: bash\nCommand: git push","options":["Approve","Approve bash for this session","Deny"]}"#);
        let ev: Vec<EngineEvent> = drain(&mut evs).into_iter().map(|e| e.ev).collect();
        assert!(matches!(&ev[0], EngineEvent::Init { session_id, .. } if session_id == "01abc"));
        assert!(matches!(&ev[1], EngineEvent::Usage { window: Some(1_000_000), .. }));
        assert!(matches!(&ev[2], EngineEvent::Delta { block: Block::Thinking, .. }));
        assert!(matches!(&ev[3], EngineEvent::Thinking { text, .. } if text == "hmm"));
        assert!(matches!(&ev[4], EngineEvent::Delta { block: Block::Text, .. }));
        assert!(matches!(&ev[5], EngineEvent::Text { text, .. } if text == "Running it."), "{:?}", ev[5]);
        assert_eq!(ev.iter().filter(|e| matches!(e, EngineEvent::Text { .. })).count(), 1, "streamed text is not repeated at message_end");
        assert!(matches!(&ev[6], EngineEvent::Usage { context: Some(115), cost: Some(c), .. } if (*c - 0.25).abs() < 1e-9));
        assert!(matches!(&ev[7], EngineEvent::ToolCall { id, name, tool_kind: Some(k), .. } if id == "c1" && name == "bash" && k == "execute"));
        match &ev[8] {
            EngineEvent::Permission { id, name, input, .. } => {
                assert_eq!((id.as_str(), name.as_str()), ("u1", "bash"));
                assert_eq!(input["command"], "git push", "the call's own arguments, not the dialog text");
            }
            e => panic!("{e:?}"),
        }
        // the console allows it for the session
        d.answer_permission("u1", true, None, true);
        let sent: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(sent[0], json!({"type": "extension_ui_response", "id": "u1", "value": "Approve bash for this session"}));
        d.on_line(r#"{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"pushed"}]},"isError":false}"#);
        d.on_line(r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Done."}],"usage":{"input":1,"output":1,"cost":{"total":0.05}},"stopReason":"stop"}}"#);
        d.on_line(r#"{"type":"agent_end","messages":[]}"#);
        let ev: Vec<EngineEvent> = drain(&mut evs).into_iter().map(|e| e.ev).collect();
        assert!(matches!(&ev[0], EngineEvent::ToolResult { id, output, is_error: false, .. } if id == "c1" && output == "pushed"));
        assert!(matches!(&ev[1], EngineEvent::Text { text, .. } if text == "Done."));
        assert!(matches!(&ev[3], EngineEvent::Stop { reason, cost: Some(c), .. } if reason == "end_turn" && (*c - 0.30).abs() < 1e-9), "{:?}", ev[3]);
        // a fresh get_state after the run (context use, a changed session id)
        let sent: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(sent.last().unwrap()["type"], "get_state");
    }

    #[test]
    fn deny_cancel_and_interrupt() {
        let (mut d, mut evs, mut raw) = driver();
        d.on_line(r#"{"type":"ready"}"#);
        d.on_line(r#"{"type":"agent_start"}"#);
        d.on_line(r#"{"type":"tool_execution_start","toolCallId":"c1","toolName":"mcp__console_spawn_agent","args":{"title":"x"}}"#);
        d.on_line(r#"{"type":"tool_execution_start","toolCallId":"c2","toolName":"write","args":{"path":"a.txt","content":"x"}}"#);
        d.on_line(r#"{"type":"extension_ui_request","id":"u2","method":"select","title":"Allow tool: write\nPath: a.txt","options":["Approve","Deny"]}"#);
        d.on_line(r#"{"type":"extension_ui_request","id":"u1","method":"select","title":"Allow tool: mcp__console_spawn_agent\nArguments: {}","options":["Approve","Deny"]}"#);
        let ev: Vec<EngineEvent> = drain(&mut evs).into_iter().map(|e| e.ev).collect();
        let perms: Vec<(String, String, Value)> = ev
            .iter()
            .filter_map(|e| match e {
                EngineEvent::Permission { id, name, input, .. } => Some((id.clone(), name.clone(), input.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(perms[0].0, "u2");
        assert_eq!(perms[0].2["path"], "a.txt", "matched by tool name, not order");
        assert_eq!(perms[1].1, "mcp__console__spawn_agent");
        drain(&mut raw);
        // deny with a reason: Deny, then the reason as a steer
        d.answer_permission("u2", false, Some("not that file".into()), false);
        let sent: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(sent[0]["value"], "Deny");
        assert_eq!(sent[1]["type"], "steer");
        assert!(sent[1]["message"].as_str().unwrap().contains("not that file"));
        // omp closes a dialog itself
        d.on_line(r#"{"type":"extension_ui_request","id":"x","method":"cancel","targetId":"u1"}"#);
        assert!(drain(&mut evs).iter().any(|e| matches!(&e.ev, EngineEvent::PermissionCancel { id } if id == "u1")));
        // a non-approval dialog is cancelled at once
        d.on_line(r#"{"type":"extension_ui_request","id":"q","method":"confirm","title":"Sure?"}"#);
        let sent: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(sent[0], json!({"type": "extension_ui_response", "id": "q", "cancelled": true}));
        // interrupt: open cards are cancelled, then abort
        d.on_line(r#"{"type":"tool_execution_start","toolCallId":"c3","toolName":"bash","args":{"command":"ls"}}"#);
        d.on_line(r#"{"type":"extension_ui_request","id":"u3","method":"select","title":"Allow tool: bash\nCommand: ls","options":["Approve","Deny"]}"#);
        drain(&mut evs);
        d.interrupt();
        let sent: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(sent[0], json!({"type": "extension_ui_response", "id": "u3", "cancelled": true}));
        assert_eq!(sent[1]["type"], "abort");
        assert!(drain(&mut evs).iter().any(|e| matches!(&e.ev, EngineEvent::PermissionCancel { id } if id == "u3")));
        d.on_line(r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"aborted"}}"#);
        d.on_line(r#"{"type":"agent_end"}"#);
        assert!(drain(&mut evs).iter().any(|e| matches!(&e.ev, EngineEvent::Stop { reason, .. } if reason == "stopped")));
    }

    #[test]
    fn errors_and_slash_commands() {
        let (mut d, mut evs, _raw) = driver();
        d.on_line(r#"{"type":"ready"}"#);
        d.on_line(r#"{"type":"agent_start"}"#);
        d.on_line(r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"401 invalid key"}}"#);
        d.on_line(r#"{"type":"agent_end"}"#);
        let ev: Vec<EngineEvent> = drain(&mut evs).into_iter().map(|e| e.ev).collect();
        assert!(ev.iter().any(|e| matches!(e, EngineEvent::Error { message } if message.contains("401"))));
        assert!(ev.iter().any(|e| matches!(e, EngineEvent::Stop { reason, .. } if reason == "error")));
        // a prompt that ran no model (a slash command) still ends the turn
        d.on_line(r#"{"id":"prompt-9","type":"response","command":"prompt","success":true,"data":{"agentInvoked":false}}"#);
        assert!(drain(&mut evs).iter().any(|e| matches!(&e.ev, EngineEvent::Stop { reason, .. } if reason == "end_turn")));
        // a non-terminal agent_end is not the end of the run
        d.on_line(r#"{"type":"agent_start"}"#);
        d.on_line(r#"{"type":"agent_end","isTerminal":false}"#);
        assert!(!drain(&mut evs).iter().any(|e| matches!(&e.ev, EngineEvent::Stop { .. })));
    }

    #[test]
    fn names_and_kinds() {
        assert_eq!(console_name("mcp__console_spawn_agent"), "mcp__console__spawn_agent");
        assert_eq!(console_name("mcp__other_x"), "mcp__other_x");
        assert_eq!(console_name("bash"), "bash");
        assert_eq!(crate::approvals::tool_kind("task", kind_hint("task")), "other", "omp's task subagents are not console children");
        assert_eq!(crate::approvals::tool_kind("bash", kind_hint("bash")), "execute");
        assert_eq!(crate::approvals::tool_kind("write", kind_hint("write")), "edit");
        assert_eq!(crate::approvals::tool_kind("grep", kind_hint("grep")), "search");
    }

    #[test]
    fn rules_see_eval_code_and_edit_paths() {
        let v = rule_input("eval", &json!({"language": "py", "code": "import os; os.system('git push')"}));
        assert_eq!(v["command"], "import os; os.system('git push')");
        let req = crate::approvals::ToolRequest { name: "eval", kind: "execute", input: &v };
        assert_eq!(crate::approvals::hard_deny_reason(&req), Some("git push"));
        let patch = "[src/main.rs#1a2b]\nPUT 3.=3:\n+fn x() {}\n[~/.omp/agent/config.yml#ffff]\nPUT 1.=1:\n+tools: {}\n";
        let v = rule_input("edit", &json!({"input": patch}));
        assert_eq!(v["paths"], json!(["src/main.rs", "~/.omp/agent/config.yml"]));
        let req = crate::approvals::ToolRequest { name: "edit", kind: "edit", input: &v };
        assert!(crate::approvals::hard_deny_reason(&req).is_some(), "a write under ~/.omp is a hard deny");
    }

    #[test]
    fn launch_files_and_args() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = OmpConfig::default();
        let opts = StartOpts {
            model: "vercel/anthropic/claude-opus-5.5".into(),
            effort: "high".into(),
            cwd: dir.path().to_string_lossy().to_string(),
            resume_session_id: Some("01abc".into()),
            system_prompt_append: Some("Be brief.".into()),
            mcp_config: None,
            console_mcp: Some(("http://127.0.0.1:4810/mcp".into(), "tok".into())),
            codex_policy: None,
        };
        // no key anywhere: a plain-words error, nothing started
        let err = prepare(dir.path(), "a1", &cfg, &opts, &["list_agents".into()], |_| None).err().unwrap();
        assert!(err.contains("Vercel AI Gateway") && err.contains("AI_GATEWAY_API_KEY"), "{err}");
        let l = prepare(dir.path(), "a1", &cfg, &opts, &["list_agents".into()], |n| (n == "AI_GATEWAY_API_KEY").then(|| "k".into())).unwrap();
        assert_eq!(l.omp_model, "ac-vercel/anthropic/claude-opus-5.5");
        assert_eq!(l.key, Some(("AI_GATEWAY_API_KEY".into(), "k".into())));
        let mcp = std::fs::read_to_string(l.agent_dir.join("mcp.json")).unwrap();
        assert!(mcp.contains("X-Console-Node") && mcp.contains("\"a1\""));
        assert!(std::fs::read_to_string(l.agent_dir.join("models.yml")).unwrap().contains("ai-gateway.vercel.sh"));
        assert!(std::fs::read_to_string(&l.policy).unwrap().contains("mcp__console_list_agents"));
        let a = args(&l, &opts);
        let s = a.join(" ");
        assert!(s.contains("--mode rpc") && s.contains("--approval-mode always-ask") && s.contains("--no-extensions"), "{s}");
        assert!(!s.contains("yolo") && !s.contains("--no-ui") && !s.contains("auto-approve"), "{s}");
        assert!(s.contains("--resume 01abc") && s.contains("--thinking high") && s.contains("--model ac-vercel/anthropic/claude-opus-5.5"), "{s}");
        // the key is never on the command line
        assert!(!a.iter().any(|x| x == "k"));
    }
}
