//! Codex backend: `codex app-server`, the Codex CLI's JSON-RPC protocol over stdio (one
//! JSON object per line, no "jsonrpc" field). One process per console agent, signed in
//! with the user's own Codex login ("Sign in with ChatGPT"); OpenAI keys in the console's
//! environment are removed (ENGINE_ENV_UNSET).
//!
//! - A console agent is one Codex thread: thread/start (or thread/resume with the stored
//!   session id, which is the thread id), then one turn/start per message.
//! - Approvals: by default the thread runs with full bypass, approvalPolicy "never" and sandbox
//!   "danger-full-access" (like `codex --dangerously-bypass-approvals-and-sandbox`), so Codex
//!   never asks. Switched off (Settings > Engines, or per chat), the thread runs with
//!   approvalPolicy "untrusted" and no sandbox of its own, so
//!   every command that is not a known-safe read and every patch asks first
//!   (item/commandExecution/requestApproval, item/fileChange/requestApproval). Those become
//!   EngineEvent::Permission and the console's rules or the user's card answer them, as for
//!   Claude. MCP elicitations (Codex asking before an MCP tool call) are approvals too.
//! - Console tools: the console's /mcp endpoint is added as the MCP server "console" with
//!   -c overrides; the bearer token goes through an environment variable, never argv.
//!   Codex's own subagents are left alone: the console never manages a harness's subagents.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::{content_text, read_lines, spawn_stderr, spawn_waiter, spawn_writer, Block, Cmd, CodexPolicy, Emitter, EngineEvent, Handle, PermOption, StartOpts};

/// Codex's default model for ChatGPT sign-ins (model/list, codex-cli 0.177).
pub const DEFAULT_MODEL: &str = "gpt-6.3-astra";
pub const MODELS: &[&str] = &["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra", "gpt-6.1-sol", "gpt-6-luna", "gpt-5.6-sol", "gpt-5.5"];
/// The environment variable that carries the console's MCP bearer token to Codex.
const MCP_TOKEN_ENV: &str = "AGENT_CONSOLE_MCP_TOKEN";

pub fn find_codex(override_bin: Option<&str>) -> Option<String> {
    if let Some(b) = override_bin {
        return Some(b.to_string());
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let mut candidates: Vec<PathBuf> = vec![
        Path::new(&home).join(".bun/bin/codex.exe"),
        Path::new(&home).join(".bun/bin/codex"),
        Path::new(&home).join(".local/bin/codex"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("codex.exe"));
            candidates.push(dir.join("codex"));
        }
    }
    candidates.into_iter().find(|c| c.is_file()).map(|c| c.to_string_lossy().to_string())
}

/// The console's effort names as Codex reasoning efforts (None: the model's default).
pub fn effort(e: &str) -> Option<&'static str> {
    Some(match e.trim().to_ascii_lowercase().as_str() {
        "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        "max" => "max",
        "ultra" => "ultra",
        _ => return None,
    })
}

/// The -c overrides that add the console's MCP server (the token itself is passed in the
/// environment). The agent's node id goes in a header so the console knows who is calling
/// (scopes for memory facts, tasks and the subtree rules), as it does for Claude and omp.
pub fn mcp_args(url: &str, node: &str) -> Vec<String> {
    vec![
        "-c".into(),
        format!("mcp_servers.console.url={}", toml_str(url)),
        "-c".into(),
        format!("mcp_servers.console.http_headers={{ \"X-Console-Node\" = {} }}", toml_str(node)),
        "-c".into(),
        format!("mcp_servers.console.bearer_token_env_var={}", toml_str(MCP_TOKEN_ENV)),
        "-c".into(),
        "mcp_servers.console.startup_timeout_sec=30".into(),
        "-c".into(),
        "mcp_servers.console.tool_timeout_sec=600".into(),
    ]
}

fn toml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Who a Codex sign-in belongs to: (email, plan), asked of a short-lived app-server
/// (account/read). Nothing else of the account is kept, and never a token.
pub async fn account_info(bin: &str, dir: &Path) -> Option<(Option<String>, Option<String>)> {
    let account = account_query(bin, dir, false).await?;
    let s = |key: &str| account.get(key).and_then(Value::as_str).map(String::from);
    Some((s("email"), s("planType")))
}

/// Read only the active console login. This process has no thread, turn or MCP server.
pub(crate) async fn rate_limits(bin: &str, dir: &Path) -> Option<Value> {
    account_query(bin, dir, true).await
}

async fn account_query(bin: &str, dir: &Path, limits: bool) -> Option<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut cmd = Command::new(bin);
    cmd.arg("app-server").current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    super::scrub_env(&mut cmd, "codex");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().ok()?;
    let pid = child.id();
    let mut stdin = child.stdin.take()?;
    let mut lines = BufReader::new(child.stdout.take()?).lines();
    let ask = async {
        let init = json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "agent-console", "title": "Agent Console", "version": env!("CARGO_PKG_VERSION")}, "capabilities": null}});
        stdin.write_all(format!("{init}\n").as_bytes()).await.ok()?;
        let mut sent = false;
        while let Ok(Some(l)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
            if v.get("method").is_some() {
                continue;
            }
            match v.get("id").and_then(Value::as_u64) {
                Some(1) if !sent && v.get("result").is_some() => {
                    sent = true;
                    stdin.write_all(b"{\"method\":\"initialized\"}\n{\"id\":2,\"method\":\"account/read\",\"params\":{}}\n").await.ok()?;
                }
                Some(2) if sent => {
                    let account = v.pointer("/result/account")?;
                    if !limits {
                        return Some(account.clone());
                    }
                    if account["type"] != "chatgpt" {
                        return None;
                    }
                    // Default provider, no thread scope or reset-credit detail lookup.
                    let read = json!({"id":3, "method":"account/rateLimits/read", "params":{"excludeResetCreditDetails":true}});
                    stdin.write_all(format!("{read}\n").as_bytes()).await.ok()?;
                }
                Some(3) if limits && sent => return v.get("result").cloned(),
                _ => {}
            }
        }
        None
    };
    let out = tokio::time::timeout(Duration::from_secs(15), ask).await.ok().flatten();
    drop(stdin);
    if let Some(p) = pid {
        let _ = tokio::task::spawn_blocking(move || super::kill_tree(p)).await;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    Command,
    Patch,
    Elicit,
}

enum Pending {
    Initialize,
    Start,
    Resume,
    Turn,
    Interrupt,
}

struct Driver {
    em: Emitter,
    raw_tx: mpsc::UnboundedSender<String>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    thread_id: Option<String>,
    resume_id: Option<String>,
    turn_id: Option<String>,
    cwd: String,
    model: String,
    effort: Option<&'static str>,
    instructions: Option<String>,
    queued: Vec<(String, Vec<crate::server::uploads::Image>)>,
    in_turn: bool,
    started: Option<Instant>,
    /// Streamed text of the agent message / reasoning item in progress.
    text_buf: String,
    think_buf: String,
    /// Patch items by id (their changes are not repeated in the approval request).
    patches: HashMap<String, Value>,
    /// Open approvals: console id -> (JSON-RPC id, what was asked).
    perms: HashMap<String, (Value, Ask)>,
    /// Open request_user_input questions: console id -> (JSON-RPC id, question ids by text).
    asks: HashMap<String, (Value, Vec<(String, String)>)>,
    /// The live permission policy and this agent's node with its ancestors (None: bypass).
    policy: Option<(Arc<CodexPolicy>, Vec<String>)>,
}

impl Driver {
    fn write(&self, v: Value) {
        let _ = self.raw_tx.send(v.to_string());
    }

    fn request(&mut self, method: &str, params: Value, kind: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.write(json!({"id": id, "method": method, "params": params}));
    }

    fn handshake(&mut self) {
        self.request(
            "initialize",
            json!({ "clientInfo": { "name": "agent-console", "title": "Agent Console", "version": env!("CARGO_PKG_VERSION") }, "capabilities": null }),
            Pending::Initialize,
        );
    }

    /// Full bypass unless the policy says otherwise for this chat.
    fn bypass(&self) -> bool {
        self.policy.as_ref().is_none_or(|(p, chain)| p.bypass_for(chain))
    }

    fn thread_params(&self) -> Value {
        let mut p = json!({
            "model": self.model,
            "cwd": self.cwd,
            "approvalPolicy": if self.bypass() { "never" } else { "untrusted" },
            "sandbox": "danger-full-access",
        });
        if let Some(i) = &self.instructions {
            p["developerInstructions"] = json!(i);
        }
        p
    }

    fn start_thread(&mut self) {
        let p = self.thread_params();
        self.request("thread/start", p, Pending::Start);
    }

    fn ready(&mut self, result: &Value) {
        let Some(tid) = result.pointer("/thread/id").and_then(Value::as_str).map(String::from) else {
            self.em.emit(EngineEvent::Error { message: format!("codex returned no thread id: {result}") });
            return;
        };
        let model = result.get("model").and_then(Value::as_str).map(String::from).unwrap_or_else(|| self.model.clone());
        self.thread_id = Some(tid.clone());
        self.em.emit(EngineEvent::Init { session_id: tid, model: Some(model) });
        for (text, images) in std::mem::take(&mut self.queued) {
            self.prompt(text, images);
        }
    }

    fn prompt(&mut self, text: String, images: Vec<crate::server::uploads::Image>) {
        let Some(tid) = self.thread_id.clone() else {
            self.queued.push((text, images));
            return;
        };
        if !self.in_turn {
            self.in_turn = true;
            self.started = Some(Instant::now());
        }
        // Sent on every turn: a policy changed since the thread started applies from this turn on.
        let mut p = json!({ "threadId": tid, "input": [{ "type": "text", "text": text, "text_elements": [] }], "approvalPolicy": if self.bypass() { "never" } else { "untrusted" }, "sandboxPolicy": { "type": "dangerFullAccess" } });
        if let Some(e) = self.effort {
            p["effort"] = json!(e);
        }
        p["input"].as_array_mut().unwrap().extend(images.iter().filter_map(|i| i.block("codex")));
        self.request("turn/start", p, Pending::Turn);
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

    fn stop(&mut self, reason: &str, duration_ms: Option<u64>) {
        self.flush_text();
        self.in_turn = false;
        self.turn_id = None;
        let d = duration_ms.or_else(|| self.started.take().map(|s| s.elapsed().as_millis() as u64));
        self.started = None;
        self.em.emit(EngineEvent::Stop { reason: reason.into(), cost: None, duration_ms: d });
    }

    fn on_response(&mut self, id: u64, result: Option<Value>, error: Option<Value>) {
        let Some(kind) = self.pending.remove(&id) else { return };
        let err_text = |e: &Value| e.get("message").and_then(Value::as_str).map(String::from).unwrap_or_else(|| e.to_string());
        match kind {
            Pending::Initialize => {
                if let Some(e) = error {
                    self.em.emit(EngineEvent::Error { message: format!("codex initialize failed: {}", err_text(&e)) });
                    return;
                }
                self.write(json!({ "method": "initialized" }));
                if let Some(tid) = self.resume_id.clone() {
                    let mut p = self.thread_params();
                    p["threadId"] = json!(tid);
                    p["excludeTurns"] = json!(true);
                    self.request("thread/resume", p, Pending::Resume);
                } else {
                    self.start_thread();
                }
            }
            Pending::Resume => match (result, error) {
                (Some(r), None) => self.ready(&r),
                (_, e) => {
                    let why = e.as_ref().map(err_text).unwrap_or_default();
                    self.em.emit(EngineEvent::Status { text: format!("could not resume the Codex thread ({why}), starting a new one") });
                    self.start_thread();
                }
            },
            Pending::Start => match (result, error) {
                (Some(r), None) => self.ready(&r),
                (_, e) => self.em.emit(EngineEvent::Error { message: format!("codex thread/start failed: {}", e.as_ref().map(err_text).unwrap_or_default()) }),
            },
            Pending::Turn => match (result, error) {
                (Some(r), None) => {
                    if let Some(t) = r.pointer("/turn/id").and_then(Value::as_str) {
                        self.turn_id = Some(t.to_string());
                    }
                }
                (_, e) => {
                    let msg = e.as_ref().map(err_text).unwrap_or_else(|| "turn/start failed".into());
                    self.em.emit(EngineEvent::Error { message: login_hint(&msg) });
                    if self.in_turn {
                        self.stop("error", None);
                    }
                }
            },
            Pending::Interrupt => {}
        }
    }

    fn on_item_started(&mut self, item: &Value) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let s = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (name, input, title, kind): (String, Value, Option<String>, Option<&str>) = match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "commandExecution" => {
                let c = s("command");
                ("shell".into(), json!({ "command": c, "cwd": s("cwd") }), Some(c), Some("execute"))
            }
            "fileChange" => {
                let input = patch_input(item);
                self.patches.insert(id.clone(), input.clone());
                let title = input["paths"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
                ("apply_patch".into(), input, title, Some("edit"))
            }
            "mcpToolCall" => (format!("mcp__{}__{}", s("server"), s("tool")), item.get("arguments").cloned().unwrap_or(json!({})), None, None),
            "dynamicToolCall" => (s("tool"), item.get("arguments").cloned().unwrap_or(json!({})), None, None),
            "webSearch" => ("web_search".into(), json!({ "query": s("query") }), Some(s("query")), Some("search")),
            "collabAgentToolCall" => (format!("codex {}", s("tool")), item.clone(), None, Some("harness_task")),
            "agentMessage" | "reasoning" => {
                self.flush_text();
                return;
            }
            _ => return,
        };
        self.flush_text();
        self.em.emit(EngineEvent::ToolCall { id, name, input, title, tool_kind: kind.map(String::from), parent: None });
    }

    fn on_item_completed(&mut self, item: &Value) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let status = item.get("status").and_then(Value::as_str).unwrap_or("completed");
        let failed = matches!(status, "failed" | "declined");
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "agentMessage" => {
                let full = item.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                self.text_buf.clear();
                self.flush_text();
                if !full.is_empty() {
                    self.em.emit(EngineEvent::Text { text: full, parent: None });
                }
            }
            "reasoning" => {
                let sum: Vec<String> = item.get("summary").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
                self.think_buf.clear();
                let t = sum.join("\n\n");
                if !t.trim().is_empty() {
                    self.em.emit(EngineEvent::Thinking { text: t, parent: None });
                }
            }
            "commandExecution" => {
                let out = item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or("").to_string();
                let code = item.get("exitCode").and_then(Value::as_i64);
                let is_error = failed || code.is_some_and(|c| c != 0);
                let out = if out.is_empty() && status == "declined" { "declined".into() } else { out };
                self.em.emit(EngineEvent::ToolResult { id, output: out, is_error, parent: None });
            }
            "fileChange" => {
                self.patches.remove(&id);
                let lines: Vec<String> = item
                    .get("changes")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().map(|c| format!("{} {}", kind_word(c.get("kind")), c.get("path").and_then(Value::as_str).unwrap_or(""))).collect())
                    .unwrap_or_default();
                let out = if failed { format!("{status}: {}", lines.join("\n")) } else { lines.join("\n") };
                self.em.emit(EngineEvent::ToolResult { id, output: out, is_error: failed, parent: None });
            }
            "mcpToolCall" => {
                let (out, is_error) = match (item.get("result").filter(|r| !r.is_null()), item.get("error").filter(|e| !e.is_null())) {
                    (_, Some(e)) => (e.get("message").and_then(Value::as_str).map(String::from).unwrap_or_else(|| e.to_string()), true),
                    (Some(r), None) => (content_text(r.get("content").unwrap_or(&Value::Null)), failed),
                    _ => (String::new(), failed),
                };
                self.em.emit(EngineEvent::ToolResult { id, output: out, is_error, parent: None });
            }
            "dynamicToolCall" => {
                let out = content_text(item.get("contentItems").unwrap_or(&Value::Null));
                let ok = item.get("success").and_then(Value::as_bool).unwrap_or(!failed);
                self.em.emit(EngineEvent::ToolResult { id, output: out, is_error: !ok, parent: None });
            }
            "webSearch" | "collabAgentToolCall" => {
                self.em.emit(EngineEvent::ToolResult { id, output: String::new(), is_error: failed, parent: None });
            }
            _ => {}
        }
    }

    fn on_approval(&mut self, msg: &Value, ask: Ask) {
        let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
        let p = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = format!("cx-{}", rpc_id.to_string().trim_matches('"'));
        let reason = p.get("reason").and_then(Value::as_str).map(String::from);
        let (name, input, title, kind) = match ask {
            Ask::Command => {
                let c = p.get("command").and_then(Value::as_str).unwrap_or("").to_string();
                let mut input = json!({ "command": c, "cwd": p.get("cwd").cloned().unwrap_or(Value::Null) });
                if let Some(r) = &reason {
                    input["reason"] = json!(r);
                }
                ("shell".to_string(), input, Some(c), "execute")
            }
            Ask::Patch => {
                let item = p.get("itemId").and_then(Value::as_str).unwrap_or("");
                let mut input = self.patches.get(item).cloned().unwrap_or_else(|| json!({ "paths": [] }));
                if let Some(r) = &reason {
                    input["reason"] = json!(r);
                }
                if let Some(g) = p.get("grantRoot").and_then(Value::as_str) {
                    input["path"] = json!(g);
                }
                let title = input["paths"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
                ("apply_patch".to_string(), input, title, "edit")
            }
            Ask::Elicit => {
                let server = p.get("serverName").and_then(Value::as_str).unwrap_or("mcp");
                let meta = p.get("_meta").cloned().unwrap_or(Value::Null);
                let tool = ["tool_name", "toolName", "tool"].iter().find_map(|k| meta.get(*k).and_then(Value::as_str)).unwrap_or("");
                let name = if tool.is_empty() { format!("mcp__{server}") } else { format!("mcp__{server}__{tool}") };
                let args = ["tool_params", "arguments", "tool_arguments"].iter().find_map(|k| meta.get(*k).cloned()).unwrap_or(json!({}));
                let msg = p.get("message").and_then(Value::as_str).map(String::from);
                (name, args, msg, "mcp")
            }
        };
        self.flush_text();
        self.perms.insert(id.clone(), (rpc_id, ask));
        let options = vec![
            PermOption { option_id: "accept".into(), kind: "allow_once".into() },
            PermOption { option_id: "acceptForSession".into(), kind: "allow_always".into() },
            PermOption { option_id: "decline".into(), kind: "reject_once".into() },
        ];
        let tool_kind = if kind == "mcp" { None } else { Some(kind.to_string()) };
        self.em.emit(EngineEvent::Permission { id, name, input, title, tool_kind, options, parent: None });
    }

    fn answer_permission(&mut self, id: &str, allow: bool, always: bool, cancel: bool) {
        let Some((rpc_id, ask)) = self.perms.remove(id) else { return };
        let result = match ask {
            Ask::Elicit => json!({ "action": if cancel { "cancel" } else if allow { "accept" } else { "decline" }, "content": null, "_meta": null }),
            _ => json!({ "decision": if cancel { "cancel" } else if !allow { "decline" } else if always { "acceptForSession" } else { "accept" } }),
        };
        self.write(json!({ "id": rpc_id, "result": result }));
    }

    fn on_question(&mut self, msg: &Value) {
        let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
        let id = format!("ask-{}", rpc_id.to_string().trim_matches('"'));
        let qs = msg.pointer("/params/questions").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut ids = vec![];
        let questions: Vec<Value> = qs
            .iter()
            .map(|q| {
                let text = q.get("question").and_then(Value::as_str).unwrap_or("").to_string();
                ids.push((text.clone(), q.get("id").and_then(Value::as_str).unwrap_or("").to_string()));
                json!({
                    "question": text,
                    "header": q.get("header").cloned().unwrap_or(json!("")),
                    "options": q.get("options").filter(|o| !o.is_null()).cloned().unwrap_or(json!([])),
                    "multiSelect": false,
                })
            })
            .collect();
        self.asks.insert(id.clone(), (rpc_id, ids));
        self.em.emit(EngineEvent::Question { id, questions: json!(questions), parent: None });
    }

    fn answer_question(&mut self, id: &str, answers: Option<Value>) {
        let Some((rpc_id, ids)) = self.asks.remove(id) else { return };
        let mut out = serde_json::Map::new();
        if let Some(a) = answers {
            for (text, qid) in ids {
                let list: Vec<String> = match a.get(&text) {
                    Some(Value::String(s)) => vec![s.clone()],
                    Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).map(String::from).collect(),
                    Some(other) if !other.is_null() => vec![other.to_string()],
                    _ => vec![],
                };
                out.insert(qid, json!({ "answers": list }));
            }
        }
        self.write(json!({ "id": rpc_id, "result": { "answers": out } }));
    }

    fn on_line(&mut self, line: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(line) else { return };
        let method = msg.get("method").and_then(Value::as_str);
        if method.is_none() && msg.get("id").is_some() {
            if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                self.on_response(id, msg.get("result").cloned(), msg.get("error").cloned());
            }
            return;
        }
        let p = msg.get("params").cloned().unwrap_or(Value::Null);
        // only this agent's thread (a resumed thread can carry others' notifications)
        if let (Some(t), Some(mine)) = (p.get("threadId").and_then(Value::as_str), self.thread_id.as_deref()) {
            if t != mine && msg.get("id").is_none() {
                return;
            }
        }
        match method.unwrap_or("") {
            // Updates are sparse and may belong to a different login. Never
            // forward their contents. Refresh the console's own snapshot.
            "account/rateLimits/updated" | "account/updated" => self.em.emit(EngineEvent::CodexLimitsChanged),
            "turn/started" => {
                if let Some(t) = p.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn_id = Some(t.to_string());
                }
                if !self.in_turn {
                    self.in_turn = true;
                    self.started = Some(Instant::now());
                }
            }
            "item/agentMessage/delta" => {
                let d = p.get("delta").and_then(Value::as_str).unwrap_or("").to_string();
                if !self.think_buf.is_empty() {
                    let t = std::mem::take(&mut self.think_buf);
                    self.em.emit(EngineEvent::Thinking { text: t, parent: None });
                }
                if !d.is_empty() {
                    self.text_buf.push_str(&d);
                    self.em.emit(EngineEvent::Delta { block: Block::Text, text: d, parent: None });
                }
            }
            "item/reasoning/summaryTextDelta" => {
                let d = p.get("delta").and_then(Value::as_str).unwrap_or("").to_string();
                if !d.is_empty() {
                    self.think_buf.push_str(&d);
                    self.em.emit(EngineEvent::Delta { block: Block::Thinking, text: d, parent: None });
                }
            }
            "item/started" => self.on_item_started(p.get("item").unwrap_or(&Value::Null)),
            "item/completed" => self.on_item_completed(p.get("item").unwrap_or(&Value::Null)),
            "thread/tokenUsage/updated" => {
                let u = p.get("tokenUsage").cloned().unwrap_or(Value::Null);
                let last = |k: &str| u.pointer(&format!("/last/{k}")).and_then(Value::as_u64);
                self.em.emit(EngineEvent::Usage {
                    context: last("totalTokens"),
                    window: u.get("modelContextWindow").and_then(Value::as_u64),
                    input: last("inputTokens"),
                    output: last("outputTokens"),
                    cost: None,
                });
            }
            "turn/completed" => {
                let turn = p.get("turn").cloned().unwrap_or(Value::Null);
                let d = turn.get("durationMs").and_then(Value::as_u64);
                match turn.get("status").and_then(Value::as_str).unwrap_or("completed") {
                    "interrupted" => self.stop("stopped", d),
                    "failed" => {
                        let m = turn.pointer("/error/message").and_then(Value::as_str).unwrap_or("the Codex turn failed").to_string();
                        self.em.emit(EngineEvent::Error { message: login_hint(&m) });
                        self.stop("error", d);
                    }
                    _ => self.stop("end_turn", d),
                }
            }
            "error" => {
                let m = p.pointer("/error/message").and_then(Value::as_str).unwrap_or("Codex error").to_string();
                if p.get("willRetry").and_then(Value::as_bool).unwrap_or(false) {
                    self.em.emit(EngineEvent::Status { text: format!("Codex is retrying: {m}") });
                } else {
                    self.em.emit(EngineEvent::Error { message: login_hint(&m) });
                }
            }
            "thread/compacted" => self.em.emit(EngineEvent::Status { text: "Codex compacted its context".into() }),
            "item/commandExecution/requestApproval" | "execCommandApproval" => self.on_approval(&msg, Ask::Command),
            "item/fileChange/requestApproval" | "applyPatchApproval" => self.on_approval(&msg, Ask::Patch),
            "mcpServer/elicitation/request" => {
                if p.get("mode").and_then(Value::as_str) == Some("url") {
                    self.write(json!({ "id": msg["id"], "result": { "action": "decline", "content": null, "_meta": null } }));
                } else {
                    self.on_approval(&msg, Ask::Elicit);
                }
            }
            "item/tool/requestUserInput" => self.on_question(&msg),
            m if msg.get("id").is_some() => {
                // a server request we do not handle (extra permissions, token refresh, ...): refuse
                self.write(json!({ "id": msg["id"], "error": { "code": -32601, "message": format!("unsupported by Agent Console: {m}") } }));
            }
            _ => {}
        }
    }

    fn interrupt(&mut self) {
        for id in self.asks.keys().cloned().collect::<Vec<_>>() {
            self.answer_question(&id, None);
            self.em.emit(EngineEvent::PermissionCancel { id });
        }
        for id in self.perms.keys().cloned().collect::<Vec<_>>() {
            self.answer_permission(&id, false, false, true);
            self.em.emit(EngineEvent::PermissionCancel { id });
        }
        if let (Some(tid), Some(turn)) = (self.thread_id.clone(), self.turn_id.clone()) {
            self.request("turn/interrupt", json!({ "threadId": tid, "turnId": turn }), Pending::Interrupt);
        }
    }
}

fn kind_word(k: Option<&Value>) -> String {
    match k {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(o)) => o.get("type").and_then(Value::as_str).unwrap_or("update").to_string(),
        _ => "update".into(),
    }
}

/// A patch item as the console's rules read it: the paths it touches and its diff.
fn patch_input(item: &Value) -> Value {
    let changes = item.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    let paths: Vec<String> = changes.iter().filter_map(|c| c.get("path").and_then(Value::as_str).map(String::from)).collect();
    let mut patch = String::new();
    for c in &changes {
        patch.push_str(c.get("diff").and_then(Value::as_str).unwrap_or(""));
        patch.push('\n');
    }
    let mut v = json!({ "paths": paths, "patch": patch.chars().take(20_000).collect::<String>() });
    if let Some(p) = paths.first() {
        v["file_path"] = json!(p);
    }
    v
}

/// What a Codex error that means "no usable login" starts with: the console turns it into the
/// sign-in card at the top of the chat and re-checks the login.
pub const LOGIN_ERROR: &str = "Codex is not signed in.";

pub fn is_login_error(m: &str) -> bool {
    let l = m.to_ascii_lowercase();
    l.contains("not logged in") || l.contains("login") && l.contains("required") || l.contains("401") || l.contains("unauthorized") || l.contains("auth") && l.contains("token")
}

/// Adds the sign-in step to errors that mean Codex has no usable login.
fn login_hint(m: &str) -> String {
    if is_login_error(m) {
        format!("{LOGIN_ERROR} Use the Sign in to Codex button at the top of this chat. ({})", m.chars().take(160).collect::<String>())
    } else {
        m.to_string()
    }
}

pub fn start(override_bin: Option<&str>, em: Emitter, opts: StartOpts) -> Handle {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    let alive = Arc::new(AtomicBool::new(false));
    let Some(bin) = find_codex(override_bin) else {
        em.emit(EngineEvent::Error { message: "codex CLI not found (set CODEX_BIN)".into() });
        em.emit(EngineEvent::Exit { code: None });
        return Handle::new(tx, alive, None);
    };
    let mut cmd = Command::new(&bin);
    cmd.arg("app-server");
    if let Some((url, token)) = &opts.console_mcp {
        cmd.args(mcp_args(url, &em.node));
        cmd.env(MCP_TOKEN_ENV, token);
    }
    // Its own ChatGPT login, not OpenAI keys from the shell that started the console.
    super::scrub_env(&mut cmd, "codex");
    cmd.current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            em.emit(EngineEvent::Error { message: format!("could not start codex ({bin}): {e}") });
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
            thread_id: None,
            resume_id: opts.resume_session_id.clone(),
            turn_id: None,
            cwd: opts.cwd.clone(),
            policy: opts.codex_policy.clone(),
            model: if opts.model.is_empty() { DEFAULT_MODEL.to_string() } else { opts.model.clone() },
            effort: effort(&opts.effort),
            instructions: opts.system_prompt_append.clone(),
            queued: vec![],
            in_turn: false,
            started: None,
            text_buf: String::new(),
            think_buf: String::new(),
            patches: HashMap::new(),
            perms: HashMap::new(),
            asks: HashMap::new(),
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
                    Some(Cmd::Send(text, images)) => d.prompt(text, images),
                    Some(Cmd::Interrupt) => d.interrupt(),
                    Some(Cmd::Permission { id, .. }) if id.starts_with("ask-") => d.answer_question(&id, None),
                    Some(Cmd::Permission { id, allow, always, .. }) => d.answer_permission(&id, allow, always, false),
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

    fn driver() -> (Driver, mpsc::UnboundedReceiver<super::super::Envelope>, mpsc::UnboundedReceiver<String>) {
        let (sink, evs) = mpsc::unbounded_channel();
        let (raw_tx, raw_rx) = mpsc::unbounded_channel();
        let d = Driver {
            em: Emitter { node: "a1".into(), generation: 1, sink },
            raw_tx,
            next_id: 1,
            pending: HashMap::new(),
            thread_id: None,
            resume_id: None,
            turn_id: None,
            cwd: ".".into(),
            policy: None,
            model: DEFAULT_MODEL.into(),
            effort: effort("high"),
            instructions: Some("be brief".into()),
            queued: vec![],
            in_turn: false,
            started: None,
            text_buf: String::new(),
            think_buf: String::new(),
            patches: HashMap::new(),
            perms: HashMap::new(),
            asks: HashMap::new(),
        };
        (d, evs, raw_rx)
    }

    fn drain<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> Vec<T> {
        let mut v = vec![];
        while let Ok(x) = rx.try_recv() {
            v.push(x);
        }
        v
    }

    // Exercise the actual RPC writer without starting Codex or sending anything.
    fn serialized_turn(text: String) -> String {
        let (mut d, _evs, mut raw) = driver();
        d.thread_id = Some("00000000-0000-0000-0000-000000000001".into());
        d.prompt(text, vec![]);
        let line = raw.try_recv().unwrap();
        assert!(line.len() < 1_048_576, "serialized request: {} bytes", line.len());
        let rpc: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(rpc["method"], "turn/start");
        rpc["params"]["input"][0]["text"].as_str().unwrap().to_owned()
    }

    #[test]
    fn oversized_history_fits_serialized_turn_start() {
        use crate::context::*;
        let mut events = vec![json!({"kind":"user","seq":1,"text":"Preserve the bridge"})];
        for seq in 2..=1152 {
            events.push(json!({"kind":"tool_call","seq":seq,"title":"\\\"".repeat(650),"output":"z".repeat(1600)}));
        }
        let tools = bounded_tail(&events, 1, 258400);
        assert!(tools.contains("history shortened") && tools.contains("Tool "));
        assert!(wire_len(&tools) <= 258400);
        events.push(json!({"kind":"text","seq":1153,"text":"\u{0001}".repeat(500000)}));
        events.push(json!({"kind":"user","seq":1154,"text":"Keep the dam"}));
        let tail = bounded_tail(&events, 1, 258400);
        assert!(wire_len(&tail) <= 258400);
        let wc = working_context(None, Some("SUMMARY"), &tail, true, true).unwrap();
        let sent = serialized_turn(prepend(&wc, "READY".into()));
        assert!(sent.contains("Preserve the bridge") && sent.contains("Keep the dam"));
        assert!(sent.contains("history shortened") && sent.ends_with("\n\nREADY"));
        let queue = ["first".to_string(), "x".repeat(550000), "last".into()];
        assert_eq!(batch_len(&queue), 1);
        assert_eq!(batch_len(&queue[1..]), 1);
        let sent = serialized_turn(prepend(&"\u{0001}".repeat(500000), queue[1].clone()));
        assert!(sent.ends_with(&queue[1]));
    }

    #[test]
    fn rolling_limits_only_signal_a_refresh() {
        let (mut d, mut evs, mut raw) = driver();
        d.on_line(r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":91}}}}"#);
        assert!(matches!(drain(&mut evs).as_slice(), [super::super::Envelope { ev: EngineEvent::CodexLimitsChanged, .. }]));
        assert!(drain(&mut raw).is_empty());
    }

    #[test]
    fn resume_and_fallback_send_current_developer_instructions() {
        let (mut d, _evs, mut raw) = driver();
        d.resume_id = Some("old".into());
        d.instructions = crate::agents::session_prompts("codex", Some("Console tools".into()), "Current role".into()).0;
        d.handshake();
        d.on_line(r#"{"id":1,"result":{"userAgent":"x"}}"#);
        let resume: Value = serde_json::from_str(&drain(&mut raw).pop().unwrap()).unwrap();
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "old");
        assert_eq!(resume["params"]["developerInstructions"], "Console tools\n\nCurrent role");
        d.on_line(r#"{"id":2,"error":{"message":"unknown thread"}}"#);
        let fresh: Value = serde_json::from_str(&drain(&mut raw).pop().unwrap()).unwrap();
        assert_eq!(fresh["method"], "thread/start");
        assert_eq!(fresh["params"]["developerInstructions"], resume["params"]["developerInstructions"]);
    }

    #[test]
    fn handshake_thread_and_turn() {
        let (mut d, mut evs, mut raw) = driver();
        d.handshake();
        d.prompt("hi".into(), vec![]); // queued until the thread exists
        d.on_line(r#"{"id":1,"result":{"userAgent":"x"}}"#);
        let out: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(out[0]["method"], "initialize");
        assert_eq!(out[1]["method"], "initialized");
        assert_eq!(out[2]["method"], "thread/start");
        assert_eq!(out[2]["params"]["approvalPolicy"], "never", "full bypass by default");
        assert_eq!(out[2]["params"]["sandbox"], "danger-full-access");
        assert_eq!(out[2]["params"]["developerInstructions"], "be brief");
        d.on_line(r#"{"id":2,"result":{"thread":{"id":"th1"},"model":"gpt-6.3-astra"}}"#);
        let out: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(out[0]["method"], "turn/start");
        assert_eq!(out[0]["params"]["threadId"], "th1");
        assert_eq!(out[0]["params"]["effort"], "high");
        assert_eq!(out[0]["params"]["input"][0]["text"], "hi");
        assert_eq!(out[0]["params"]["approvalPolicy"], "never");
        assert_eq!(out[0]["params"]["sandboxPolicy"]["type"], "dangerFullAccess");
        d.on_line(r#"{"method":"item/agentMessage/delta","params":{"threadId":"th1","turnId":"t1","itemId":"m1","delta":"Hel"}}"#);
        d.on_line(r#"{"method":"item/completed","params":{"threadId":"th1","turnId":"t1","item":{"type":"agentMessage","id":"m1","text":"Hello"}}}"#);
        d.on_line(r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"th1","turnId":"t1","tokenUsage":{"last":{"totalTokens":120,"inputTokens":100,"outputTokens":20},"total":{},"modelContextWindow":400000}}}"#);
        d.on_line(r#"{"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"t1","status":"completed","durationMs":5}}}"#);
        let ev: Vec<EngineEvent> = drain(&mut evs).into_iter().map(|e| e.ev).collect();
        assert!(matches!(&ev[0], EngineEvent::Init { session_id, .. } if session_id == "th1"));
        assert!(matches!(&ev[1], EngineEvent::Delta { text, .. } if text == "Hel"));
        assert!(matches!(&ev[2], EngineEvent::Text { text, .. } if text == "Hello"));
        assert!(matches!(&ev[3], EngineEvent::Usage { context: Some(120), window: Some(400000), .. }));
        assert!(matches!(&ev[4], EngineEvent::Stop { reason, duration_ms: Some(5), .. } if reason == "end_turn"), "{:?}", ev[4]);
    }

    #[test]
    fn approvals_round_trip() {
        let (mut d, mut evs, mut raw) = driver();
        d.thread_id = Some("th1".into());
        d.on_line(r#"{"method":"item/started","params":{"threadId":"th1","turnId":"t1","item":{"type":"fileChange","id":"p1","changes":[{"path":"src/a.rs","kind":"update","diff":"@@"}],"status":"inProgress"}}}"#);
        d.on_line(r#"{"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"th1","turnId":"t1","itemId":"p1"}}"#);
        d.on_line(r#"{"id":8,"method":"item/commandExecution/requestApproval","params":{"threadId":"th1","turnId":"t1","itemId":"c1","command":"bun test","cwd":"."}}"#);
        let ev: Vec<EngineEvent> = drain(&mut evs).into_iter().map(|e| e.ev).collect();
        assert!(matches!(&ev[0], EngineEvent::ToolCall { name, tool_kind: Some(k), .. } if name == "apply_patch" && k == "edit"));
        assert!(matches!(&ev[1], EngineEvent::Permission { id, input, .. } if id == "cx-7" && input["file_path"] == "src/a.rs"));
        assert!(matches!(&ev[2], EngineEvent::Permission { id, input, tool_kind: Some(k), .. } if id == "cx-8" && input["command"] == "bun test" && k == "execute"));
        d.answer_permission("cx-7", true, false, false);
        d.answer_permission("cx-8", false, false, false);
        let out: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(out[0], json!({"id": 7, "result": {"decision": "accept"}}));
        assert_eq!(out[1], json!({"id": 8, "result": {"decision": "decline"}}));
    }


    #[test]
    fn policy_switches_apply_on_the_next_turn() {
        let (mut d, _evs, mut raw) = driver();
        let policy = Arc::new(CodexPolicy::default());
        d.policy = Some((policy.clone(), vec!["a2".into(), "a1".into()]));
        d.thread_id = Some("th1".into());
        d.prompt("one".into(), vec![]);
        policy.set_default(false);
        d.prompt("two".into(), vec![]);
        policy.set_overrides(HashMap::from([("a1".to_string(), "bypass".to_string())]));
        d.prompt("three".into(), vec![]);
        policy.set_overrides(HashMap::from([("a1".to_string(), "bypass".to_string()), ("a2".to_string(), "console".to_string())]));
        assert_eq!(d.thread_params()["approvalPolicy"], "untrusted", "the chat's own choice beats its parent's");
        d.prompt("four".into(), vec![]);
        let out: Vec<Value> = drain(&mut raw).iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        let pol: Vec<&str> = out.iter().map(|m| m["params"]["approvalPolicy"].as_str().unwrap()).collect();
        assert_eq!(pol, vec!["never", "untrusted", "never", "untrusted"]);
    }

    #[test]
    fn mcp_args_keep_the_token_out() {
        let a = mcp_args("http://127.0.0.1:4833/mcp", "a7").join(" ");
        assert!(a.contains(r#"mcp_servers.console.url="http://127.0.0.1:4833/mcp""#), "{a}");
        assert!(a.contains(r#"mcp_servers.console.http_headers={ "X-Console-Node" = "a7" }"#), "{a}");
        assert!(a.contains(MCP_TOKEN_ENV));
        assert_eq!(effort("max"), Some("max"));
        assert_eq!(effort(""), None);
    }
}
