//! Engine backends. Each engine runs as tokio tasks and reports back through an
//! unbounded channel of `Envelope`s into the agent manager; commands go the other
//! way through a `Handle`.
pub mod claude;
pub mod grok;
pub mod mock;
pub mod summarize;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::mpsc;

use crate::protocol::EngineInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Text,
    Thinking,
}

impl Block {
    pub fn as_str(self) -> &'static str {
        match self {
            Block::Text => "text",
            Block::Thinking => "thinking",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolStatus::Running => "running",
            ToolStatus::Done => "done",
            ToolStatus::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PermOption {
    pub option_id: String,
    pub kind: String,
}

#[derive(Debug)]
#[allow(dead_code)] // fields such as `model`, `parent` and `options` are carried for later use
pub enum EngineEvent {
    Init { session_id: String, model: Option<String> },
    Delta { block: Block, text: String, parent: Option<String> },
    Text { text: String, parent: Option<String> },
    Thinking { text: String, parent: Option<String> },
    ToolCall { id: String, name: String, input: Value, title: Option<String>, tool_kind: Option<String>, parent: Option<String> },
    ToolUpdate { id: String, status: Option<ToolStatus>, output: Option<String>, title: Option<String> },
    ToolResult { id: String, output: String, is_error: bool, parent: Option<String> },
    Permission {
        id: String,
        name: String,
        input: Value,
        title: Option<String>,
        tool_kind: Option<String>,
        options: Vec<PermOption>,
        parent: Option<String>,
    },
    PermissionCancel { id: String },
    /// The agent asks the user (Claude AskUserQuestion): `questions` is its list of
    /// {question, header, options: [{label, description}], multiSelect}. Answered with
    /// Cmd::Answer, or cancelled with PermissionCancel like an approval.
    Question { id: String, questions: Value, parent: Option<String> },
    Usage { context: Option<u64>, window: Option<u64>, input: Option<u64>, output: Option<u64>, cost: Option<f64> },
    Stop { reason: String, cost: Option<f64>, duration_ms: Option<u64> },
    Status { text: String },
    Error { message: String },
    Exit { code: Option<i32> },
}

pub struct Envelope {
    pub node: String,
    pub generation: u64,
    pub ev: EngineEvent,
}

pub type Sink = mpsc::UnboundedSender<Envelope>;

/// Tags every event with the node and process generation it came from.
#[derive(Clone)]
pub struct Emitter {
    pub node: String,
    pub generation: u64,
    pub sink: Sink,
}

impl Emitter {
    pub fn emit(&self, ev: EngineEvent) {
        let _ = self.sink.send(Envelope { node: self.node.clone(), generation: self.generation, ev });
    }
}

#[derive(Clone, Debug)]
pub struct StartOpts {
    pub model: String,
    pub effort: String,
    pub cwd: String,
    pub resume_session_id: Option<String>,
    pub system_prompt_append: Option<String>,
    /// Path of a per-agent MCP config file pointing at the console's /mcp endpoint (Claude only).
    pub mcp_config: Option<String>,
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum Cmd {
    Send(String),
    Interrupt,
    Permission { id: String, allow: bool, message: Option<String>, always: bool },
    /// Answers to a Question: question text -> chosen label(s) or free text.
    Answer { id: String, answers: Value },
    End,
    /// Internal: a raw line for the process stdin.
    Raw(String),
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::UnboundedSender<Cmd>,
    alive: Arc<AtomicBool>,
    #[allow(dead_code)]
    pub pid: Option<u32>,
}

impl Handle {
    pub fn new(tx: mpsc::UnboundedSender<Cmd>, alive: Arc<AtomicBool>, pid: Option<u32>) -> Handle {
        Handle { tx, alive, pid }
    }
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
    pub fn send(&self, text: String) {
        let _ = self.tx.send(Cmd::Send(text));
    }
    pub fn interrupt(&self) {
        let _ = self.tx.send(Cmd::Interrupt);
    }
    pub fn permission(&self, id: &str, allow: bool, message: Option<String>, always: bool) {
        let _ = self.tx.send(Cmd::Permission { id: id.to_string(), allow, message, always });
    }
    pub fn answer(&self, id: &str, answers: Value) {
        let _ = self.tx.send(Cmd::Answer { id: id.to_string(), answers });
    }
    pub fn end(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::End);
    }
}

/// Which engines are enabled and where their binaries are.
#[derive(Clone, Debug)]
pub struct Registry {
    pub enabled: Vec<String>,
    pub claude_bin: Option<String>,
    pub grok_bin: Option<String>,
    pub mock_step_ms: u64,
}

impl Registry {
    pub fn has(&self, name: &str) -> bool {
        name == "mock" || self.enabled.iter().any(|e| e == name)
    }

    pub fn label(name: &str) -> &'static str {
        match name {
            "claude" => "Claude Code",
            "grok" => "Grok",
            _ => "Mock (no keys)",
        }
    }

    pub fn default_model(name: &str) -> &'static str {
        match name {
            "claude" => "sonnet",
            "grok" => "grok-4.7",
            _ => "mock-1",
        }
    }

    pub fn infos(&self) -> Vec<EngineInfo> {
        let mut out = vec![];
        for name in ["claude", "grok", "mock"] {
            if !self.has(name) {
                continue;
            }
            let (available, note, models): (bool, Option<String>, Vec<&str>) = match name {
                "claude" => {
                    let bin = claude::find_claude(self.claude_bin.as_deref());
                    (
                        bin.is_some(),
                        Some(bin.unwrap_or_else(|| "claude CLI not found (set CLAUDE_BIN)".into())),
                        vec!["opus", "sonnet", "haiku", "claude-fable-5-1", "claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
                    )
                }
                "grok" => {
                    let bin = grok::find_grok(self.grok_bin.as_deref());
                    (
                        bin.is_some(),
                        Some(bin.unwrap_or_else(|| "grok CLI not found (set GROK_BIN)".into())),
                        vec!["grok-4.7", "grok-4.7-fast", "grok-4"],
                    )
                }
                _ => (true, None, vec!["mock-1", "mock-fast"]),
            };
            out.push(EngineInfo {
                name: name.into(),
                label: Self::label(name).into(),
                models: models.into_iter().map(String::from).collect(),
                default_model: Self::default_model(name).into(),
                available,
                note,
            });
        }
        out
    }

    pub fn start(&self, engine: &str, emitter: Emitter, opts: StartOpts) -> Handle {
        match engine {
            "claude" => claude::start(self.claude_bin.as_deref(), emitter, opts),
            "grok" => grok::start(self.grok_bin.as_deref(), emitter, opts),
            _ => mock::start(self.mock_step_ms, emitter, opts),
        }
    }
}

/// Reads a stream line by line (stripping `\r`) and hands non-empty lines to `f`.
pub async fn read_lines<R: AsyncRead + Unpin>(r: R, mut f: impl FnMut(String)) {
    let mut lines = BufReader::with_capacity(1 << 16, r).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(mut line)) => {
                if line.ends_with('\r') {
                    line.pop();
                }
                if !line.trim().is_empty() {
                    f(line);
                }
            }
            Ok(None) => break,
            Err(e) => {
                tracing::debug!("line read error: {e}");
                break;
            }
        }
    }
}

/// Spawns the common stdin writer task: forwards raw lines to the process.
pub fn spawn_writer(
    mut stdin: tokio::process::ChildStdin,
    mut rx: mpsc::UnboundedReceiver<String>,
    end_tx: tokio::sync::oneshot::Sender<()>,
) {
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        while let Some(line) = rx.recv().await {
            if line.is_empty() {
                break; // End: close stdin so the process exits on its own
            }
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdin.write_all(b"\n").await.is_err() {
                break;
            }
            let _ = stdin.flush().await;
        }
        drop(stdin);
        let _ = end_tx.send(());
    });
}

/// Waits for the child, with a grace period after End before killing it.
pub fn spawn_waiter(mut child: tokio::process::Child, end_rx: tokio::sync::oneshot::Receiver<()>, alive: Arc<AtomicBool>, emitter: Emitter, stderr_tail: Arc<parking_lot::Mutex<Vec<String>>>) {
    tokio::spawn(async move {
        let code = tokio::select! {
            s = child.wait() => s.ok().and_then(|s| s.code()),
            _ = end_rx => {
                match tokio::time::timeout(std::time::Duration::from_millis(1500), child.wait()).await {
                    Ok(s) => s.ok().and_then(|s| s.code()),
                    Err(_) => {
                        let _ = child.start_kill();
                        child.wait().await.ok().and_then(|s| s.code())
                    }
                }
            }
        };
        let was_alive = alive.swap(false, Ordering::SeqCst);
        if was_alive && code.unwrap_or(0) != 0 {
            let tail = stderr_tail.lock();
            if !tail.is_empty() {
                let n = tail.len().saturating_sub(5);
                emitter.emit(EngineEvent::Error { message: tail[n..].join("\n") });
            }
        }
        emitter.emit(EngineEvent::Exit { code });
    });
}

pub fn spawn_stderr(stderr: tokio::process::ChildStderr, tail: Arc<parking_lot::Mutex<Vec<String>>>) {
    tokio::spawn(async move {
        read_lines(stderr, |line| {
            let mut t = tail.lock();
            t.push(line);
            if t.len() > 30 {
                t.remove(0);
            }
        })
        .await;
    });
}

pub fn content_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(|b| match b {
                Value::String(s) => s.clone(),
                Value::Object(o) => match o.get("type").and_then(|t| t.as_str()) {
                    Some("text") => o.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string(),
                    Some("image") => "[image]".to_string(),
                    _ => b.to_string(),
                },
                _ => b.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
