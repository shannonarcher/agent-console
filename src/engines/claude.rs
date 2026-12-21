//! Claude Code backend: `claude -p` speaking stream-json on stdin/stdout.
//! Permission prompts arrive as control_request/can_use_tool and are answered
//! with control_response. Interrupts are control_request/interrupt.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::{content_text, read_lines, spawn_stderr, spawn_waiter, spawn_writer, Block, Cmd, Emitter, EngineEvent, Handle, StartOpts};

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        vec![".exe".into(), ".cmd".into(), String::new()]
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let p = dir.join(format!("{name}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn find_claude(override_bin: Option<&str>) -> Option<String> {
    if let Some(b) = override_bin {
        return Some(b.to_string());
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let mut candidates: Vec<PathBuf> = vec![];
    if let Some(w) = which("claude") {
        let dir = w.parent().map(Path::to_path_buf).unwrap_or_default();
        // npm's POSIX shim on Windows is a shell script; prefer the native exe next to it.
        candidates.push(dir.join("node_modules/@anthropic-ai/claude-code/bin/claude.exe"));
        candidates.push(dir.join("node_modules/@anthropic-ai/claude-code/bin/claude"));
        candidates.push(w.clone());
    }
    candidates.push(Path::new(&home).join(".local/bin/claude.exe"));
    candidates.push(Path::new(&home).join(".local/bin/claude"));
    for c in candidates {
        if !c.is_file() {
            continue;
        }
        if cfg!(windows) {
            let s = c.to_string_lossy().to_ascii_lowercase();
            if !(s.ends_with(".exe") || s.ends_with(".cmd")) {
                continue; // extensionless shim cannot be spawned on Windows
            }
        }
        return Some(c.to_string_lossy().to_string());
    }
    None
}

pub fn start(override_bin: Option<&str>, em: Emitter, opts: StartOpts) -> Handle {
    let (tx, rx) = mpsc::unbounded_channel::<Cmd>();
    let alive = Arc::new(AtomicBool::new(false));
    let Some(bin) = find_claude(override_bin) else {
        em.emit(EngineEvent::Error { message: "claude CLI not found (set CLAUDE_BIN)".into() });
        em.emit(EngineEvent::Exit { code: None });
        return Handle::new(tx, alive, None);
    };
    let mut cmd = Command::new(&bin);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        "--model",
        &opts.model,
    ]);
    if !opts.effort.is_empty() {
        cmd.args(["--effort", &opts.effort]);
    }
    if let Some(sid) = &opts.resume_session_id {
        cmd.args(["--resume", sid]);
    }
    if let Some(s) = &opts.system_prompt_append {
        cmd.args(["--append-system-prompt", s]);
    }
    if let Some(p) = &opts.mcp_config {
        // Children are real console agents (the console's spawn_agent tool), so the built-in
        // Task/Agent subagent tool, which cannot be steered, is switched off.
        cmd.args(["--mcp-config", p, "--disallowedTools", "Task,Agent"]);
    }
    // Do not let a console that itself runs inside Claude Code confuse the child.
    cmd.env_remove("CLAUDECODE").env_remove("CLAUDE_CODE_ENTRYPOINT");
    // Its own login, not provider keys from the shell that started the console.
    super::scrub_env(&mut cmd, "claude");
    cmd.current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            em.emit(EngineEvent::Error { message: format!("could not start claude ({bin}): {e}") });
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

    let pending_inputs: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));

    // Reader: stdout lines -> engine events.
    {
        let em = em.clone();
        let raw_tx = raw_tx.clone();
        let pending_inputs = pending_inputs.clone();
        tokio::spawn(async move {
            let mut parser = Parser { em, raw_tx, pending_inputs, seen: HashSet::new(), window: 200_000, cost: 0.0 };
            read_lines(stdout, |line| parser.on_line(&line)).await;
        });
    }

    // Commands -> stdin lines.
    {
        let mut rx = rx;
        let raw_tx = raw_tx.clone();
        let pending_inputs = pending_inputs.clone();
        tokio::spawn(async move {
            let mut req = 0u64;
            while let Some(cmd) = rx.recv().await {
                let line = match cmd {
                    Cmd::Send(text, images) => {
                        let mut content = vec![json!({"type":"text","text":text})];
                        content.extend(images.iter().filter_map(|i| i.block("claude")));
                        json!({"type":"user","message":{"role":"user","content":content}}).to_string()
                    }
                    Cmd::Interrupt => {
                        req += 1;
                        json!({"type": "control_request", "request_id": format!("int-{req}"), "request": {"subtype": "interrupt"}}).to_string()
                    }
                    Cmd::Permission { id, allow, message, .. } => {
                        let input = pending_inputs.lock().remove(&id).unwrap_or_else(|| json!({}));
                        let response = if allow {
                            json!({"behavior": "allow", "updatedInput": input})
                        } else {
                            json!({"behavior": "deny", "message": message.unwrap_or_else(|| "The user denied this request.".into())})
                        };
                        json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}}).to_string()
                    }
                    Cmd::Answer { id, answers } => {
                        // Verified against Claude Code 2.1: allow, with the original input plus
                        // an `answers` map (question text -> label) as updatedInput.
                        let mut input = pending_inputs.lock().remove(&id).unwrap_or_else(|| json!({}));
                        if let Some(o) = input.as_object_mut() {
                            o.insert("answers".into(), answers);
                        }
                        let response = json!({"behavior": "allow", "updatedInput": input});
                        json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}}).to_string()
                    }
                    Cmd::Raw(s) => s,
                    Cmd::End => String::new(),
                };
                let stop = line.is_empty();
                let _ = raw_tx.send(line);
                if stop {
                    break;
                }
            }
        });
    }

    Handle::new(tx, alive, pid)
}

struct Parser {
    em: Emitter,
    raw_tx: mpsc::UnboundedSender<String>,
    pending_inputs: Arc<Mutex<HashMap<String, Value>>>,
    seen: HashSet<String>,
    window: u64,
    cost: f64,
}

impl Parser {
    fn emit_context(&self, u: &Value, parent: &Option<String>) {
        if parent.is_some() {
            return;
        }
        let g = |k: &str| u.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        let context = g("input_tokens") + g("cache_creation_input_tokens") + g("cache_read_input_tokens");
        if context > 0 {
            self.em.emit(EngineEvent::Usage { context: Some(context), window: Some(self.window), input: None, output: None, cost: None });
        }
    }

    fn on_line(&mut self, line: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(line) else { return };
        let parent: Option<String> = msg.get("parent_tool_use_id").and_then(|p| p.as_str()).map(String::from);
        let ty = msg.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ty {
            "system" => match msg.get("subtype").and_then(|s| s.as_str()) {
                Some("init") => {
                    if let Some(sid) = msg.get("session_id").and_then(|s| s.as_str()) {
                        self.em.emit(EngineEvent::Init {
                            session_id: sid.to_string(),
                            model: msg.get("model").and_then(|m| m.as_str()).map(String::from),
                        });
                    }
                }
                Some("compact_boundary") => self.em.emit(EngineEvent::Status { text: "context compacted".into() }),
                _ => {}
            },
            "stream_event" => {
                let ev = msg.get("event").cloned().unwrap_or(Value::Null);
                match ev.get("type").and_then(|t| t.as_str()) {
                    Some("content_block_delta") => {
                        let d = ev.get("delta").cloned().unwrap_or(Value::Null);
                        match d.get("type").and_then(|t| t.as_str()) {
                            Some("text_delta") => {
                                if let Some(t) = d.get("text").and_then(|t| t.as_str()) {
                                    if !t.is_empty() {
                                        self.em.emit(EngineEvent::Delta { block: Block::Text, text: t.to_string(), parent });
                                    }
                                }
                            }
                            Some("thinking_delta") => {
                                if let Some(t) = d.get("thinking").and_then(|t| t.as_str()) {
                                    if !t.is_empty() {
                                        self.em.emit(EngineEvent::Delta { block: Block::Thinking, text: t.to_string(), parent });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Some("message_start") => {
                        if let Some(u) = ev.get("message").and_then(|m| m.get("usage")) {
                            self.emit_context(u, &parent);
                        }
                    }
                    _ => {}
                }
            }
            "assistant" => {
                let m = msg.get("message").cloned().unwrap_or(Value::Null);
                let mid = m.get("id").and_then(|i| i.as_str()).unwrap_or("?").to_string();
                if let Some(blocks) = m.get("content").and_then(|c| c.as_array()) {
                    for (i, b) in blocks.iter().enumerate() {
                        let bt = b.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        let len = b
                            .get("text")
                            .or_else(|| b.get("thinking"))
                            .or_else(|| b.get("id"))
                            .map(|v| v.as_str().map(|s| s.len()).unwrap_or(0))
                            .unwrap_or(0);
                        let key = format!("{mid}:{bt}:{i}:{len}");
                        if !self.seen.insert(key) {
                            continue;
                        }
                        match bt {
                            "text" => {
                                if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                                    if !t.is_empty() {
                                        self.em.emit(EngineEvent::Text { text: t.to_string(), parent: parent.clone() });
                                    }
                                }
                            }
                            "thinking" => {
                                if let Some(t) = b.get("thinking").and_then(|t| t.as_str()) {
                                    if !t.is_empty() {
                                        self.em.emit(EngineEvent::Thinking { text: t.to_string(), parent: parent.clone() });
                                    }
                                }
                            }
                            "tool_use" => self.em.emit(EngineEvent::ToolCall {
                                id: b.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                name: b.get("name").and_then(|v| v.as_str()).unwrap_or("tool").to_string(),
                                input: b.get("input").cloned().unwrap_or(json!({})),
                                title: None,
                                tool_kind: None,
                                parent: parent.clone(),
                            }),
                            _ => {}
                        }
                    }
                }
                if let Some(u) = m.get("usage") {
                    self.emit_context(u, &parent);
                }
            }
            "user" => {
                if let Some(blocks) = msg.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_array()) {
                    for b in blocks {
                        if b.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                            self.em.emit(EngineEvent::ToolResult {
                                id: b.get("tool_use_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                output: content_text(b.get("content").unwrap_or(&Value::Null)),
                                is_error: b.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false),
                                parent: parent.clone(),
                            });
                        }
                    }
                }
            }
            "result" => {
                if let Some(mu) = msg.get("modelUsage").and_then(|m| m.as_object()) {
                    for v in mu.values() {
                        if let Some(w) = v.get("contextWindow").and_then(|w| w.as_u64()) {
                            self.window = w;
                        }
                    }
                }
                let cost = msg.get("total_cost_usd").and_then(|c| c.as_f64());
                if let Some(c) = cost {
                    self.cost = c;
                }
                let u = msg.get("usage").cloned().unwrap_or(Value::Null);
                self.em.emit(EngineEvent::Usage {
                    context: None,
                    window: Some(self.window),
                    input: u.get("input_tokens").and_then(|v| v.as_u64()),
                    output: u.get("output_tokens").and_then(|v| v.as_u64()),
                    cost: Some(self.cost),
                });
                if msg.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false) {
                    if let Some(r) = msg.get("result").and_then(|r| r.as_str()) {
                        if !r.is_empty() {
                            self.em.emit(EngineEvent::Error { message: r.to_string() });
                        }
                    }
                }
                self.em.emit(EngineEvent::Stop {
                    reason: msg.get("subtype").and_then(|s| s.as_str()).unwrap_or("end_turn").to_string(),
                    cost,
                    duration_ms: msg.get("duration_ms").and_then(|d| d.as_u64()),
                });
            }
            "control_request" => {
                let r = msg.get("request").cloned().unwrap_or(Value::Null);
                let rid = msg.get("request_id").and_then(|i| i.as_str()).unwrap_or("").to_string();
                match r.get("subtype").and_then(|s| s.as_str()) {
                    Some("can_use_tool") => {
                        let input = r.get("input").cloned().unwrap_or(json!({}));
                        self.pending_inputs.lock().insert(rid.clone(), input.clone());
                        let tool = r.get("tool_name").and_then(|v| v.as_str()).unwrap_or("");
                        if tool == "AskUserQuestion" {
                            let questions = input.get("questions").cloned().unwrap_or(json!([]));
                            self.em.emit(EngineEvent::Question { id: rid, questions, parent });
                            return;
                        }
                        self.em.emit(EngineEvent::Permission {
                            id: rid,
                            name: r.get("tool_name").and_then(|v| v.as_str()).unwrap_or("tool").to_string(),
                            input,
                            title: None,
                            tool_kind: None,
                            options: vec![],
                            parent,
                        });
                    }
                    Some(_) => {
                        // Not supported by the console; answer with an error so the CLI moves on.
                        let _ = self.raw_tx.send(
                            json!({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "unsupported"}}).to_string(),
                        );
                    }
                    None => {}
                }
            }
            "control_cancel_request" => {
                if let Some(rid) = msg.get("request_id").and_then(|i| i.as_str()) {
                    self.pending_inputs.lock().remove(rid);
                    self.em.emit(EngineEvent::PermissionCancel { id: rid.to_string() });
                }
            }
            _ => {}
        }
    }
}
