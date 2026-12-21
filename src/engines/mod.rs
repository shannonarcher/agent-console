//! Engine backends. Each engine runs as tokio tasks and reports back through an
//! unbounded channel of `Envelope`s into the agent manager; commands go the other
//! way through a `Handle`.
mod acp;
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod grok;
pub mod mock;
pub mod omp;
pub mod omp_config;
pub mod summarize;

use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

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
    CodexLimitsChanged,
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

/// Codex permissions (full bypass by default). Shared by
/// the manager, which changes it, and every running Codex process, which reads it before each
/// thread/start, thread/resume and turn/start. So a change applies from the next turn, even
/// on a process that is already running.
///
/// Bypass on: approvalPolicy "never" and sandbox "danger-full-access", what
/// `codex --dangerously-bypass-approvals-and-sandbox` does. Off: the old behaviour,
/// approvalPolicy "untrusted", so Codex asks and the console's own rules and cards decide.
#[derive(Debug)]
pub struct CodexPolicy {
    bypass_default: std::sync::atomic::AtomicBool,
    /// Per-chat choices ("bypass" or "console") that differ from the default; children follow
    /// their nearest ancestor with one.
    overrides: Mutex<HashMap<String, String>>,
}

pub const BYPASS: &str = "bypass";
pub const CONSOLE: &str = "console";

impl Default for CodexPolicy {
    fn default() -> Self {
        CodexPolicy { bypass_default: std::sync::atomic::AtomicBool::new(true), overrides: Mutex::new(HashMap::new()) }
    }
}

impl CodexPolicy {
    pub fn set_default(&self, bypass: bool) {
        self.bypass_default.store(bypass, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn default_bypass(&self) -> bool {
        self.bypass_default.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Replaces the per-chat choices (node id -> "bypass" | "console").
    pub fn set_overrides(&self, map: HashMap<String, String>) {
        *self.overrides.lock() = map;
    }

    /// Whether the chat `node` runs with full bypass. `chain` lists the node and then its ancestors.
    pub fn bypass_for(&self, chain: &[String]) -> bool {
        let o = self.overrides.lock();
        for id in chain {
            if let Some(v) = o.get(id) {
                return v == BYPASS;
            }
        }
        self.default_bypass()
    }
}

#[derive(Clone, Debug)]
pub struct StartOpts {
    /// Codex only: the live permission policy (`CodexPolicy`) and this agent's node with its
    /// ancestors, nearest first.
    pub codex_policy: Option<(Arc<CodexPolicy>, Vec<String>)>,
    pub model: String,
    pub effort: String,
    pub cwd: String,
    pub resume_session_id: Option<String>,
    pub system_prompt_append: Option<String>,
    /// Path of a per-agent MCP config file pointing at the console's /mcp endpoint (Claude only).
    pub mcp_config: Option<String>,
    /// The console's MCP endpoint and bearer token, for engines that write their own MCP
    /// config (omp).
    pub console_mcp: Option<(String, String)>,
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum Cmd {
    Send(String, Vec<crate::server::uploads::Image>),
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
        self.send_with_images(text, Vec::new());
    }
    pub fn send_with_images(&self, text: String, images: Vec<crate::server::uploads::Image>) -> bool {
        self.is_alive() && self.tx.send(Cmd::Send(text, images)).is_ok()
    }
    pub fn interrupt(&self) {
        let _ = self.try_interrupt();
    }
    pub fn try_interrupt(&self) -> bool {
        self.is_alive() && self.tx.send(Cmd::Interrupt).is_ok()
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

/// Provider credential and endpoint variables that would make an engine CLI bypass its own
/// login (another account, billing or endpoint). Removed from engine processes by default.
pub fn default_env_unset(engine: &str) -> &'static [&'static str] {
    match engine {
        "claude" => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_BEDROCK_BASE_URL",
            "ANTHROPIC_VERTEX_BASE_URL",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ],
        "antigravity" => &[
            "GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_APPLICATION_CREDENTIALS", "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_LOCATION", "GOOGLE_GEMINI_BASE_URL", "GOOGLE_VERTEX_BASE_URL",
        ],
        "grok" => &["XAI_API_KEY", "XAI_BASE_URL", "GROK_API_KEY", "GROK_BASE_URL"],
        // Codex signs in with ChatGPT; an OpenAI key would bill an API account instead.
        "codex" => &["OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_API_KEY", "OPENAI_ORG_ID", "OPENAI_PROJECT_ID"],
        // omp reads many providers' keys from the environment; it gets only the key of the
        // provider an agent uses, handed over on purpose (omp.rs), never these.
        "omp" => &[
            "AI_GATEWAY_API_KEY",
            "VERCEL_AI_GATEWAY_API_KEY",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "XAI_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "OPENROUTER_API_KEY",
            "GROQ_API_KEY",
            "MISTRAL_API_KEY",
            "DEEPSEEK_API_KEY",
            "CLOUDFLARE_AI_GATEWAY_API_KEY",
        ],
        _ => &[],
    }
}

/// Variables that change which credentials an engine uses but are kept by default (a
/// long-lived token set up on purpose for headless use). Only reported, never removed
/// unless ENGINE_ENV_UNSET names them.
fn watched_env(engine: &str) -> &'static [&'static str] {
    match engine {
        "claude" => &["CLAUDE_CODE_OAUTH_TOKEN"],
        _ => &[],
    }
}

/// The variables removed from `engine`'s processes. `setting` is ENGINE_ENV_UNSET: unset
/// means the engine's defaults; otherwise a comma or space separated list of names, where
/// `default` stands for the defaults and `none` (or an empty value) removes nothing.
pub fn env_unset(engine: &str, setting: Option<&str>) -> Vec<String> {
    let Some(s) = setting else {
        return default_env_unset(engine).iter().map(|v| v.to_string()).collect();
    };
    let mut out: Vec<String> = vec![];
    for name in s.split([',', ' ', ';']).map(str::trim).filter(|n| !n.is_empty()) {
        let names: Vec<String> = match name.to_ascii_lowercase().as_str() {
            "none" => vec![],
            "default" => default_env_unset(engine).iter().map(|v| v.to_string()).collect(),
            _ => vec![name.to_string()],
        };
        for n in names {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(&n)) {
                out.push(n);
            }
        }
    }
    out
}

fn env_setting() -> Option<String> {
    std::env::var("ENGINE_ENV_UNSET").ok()
}

fn env_present(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Remove the credential variables (ENGINE_ENV_UNSET) from an engine process about to start.
pub fn scrub_env(cmd: &mut tokio::process::Command, engine: &str) {
    for v in env_unset(engine, env_setting().as_deref()) {
        cmd.env_remove(v);
    }
}

/// A plain-words warning for the engine list when the console's environment holds
/// provider credentials: which ones are removed from sessions, and which ones sessions use.
pub fn env_warning(engine: &str, setting: Option<&str>, present: impl Fn(&str) -> bool) -> Option<String> {
    let unset = env_unset(engine, setting);
    let removed: Vec<&str> = unset.iter().map(String::as_str).filter(|v| present(v)).collect();
    let used: Vec<&str> = default_env_unset(engine)
        .iter()
        .chain(watched_env(engine))
        .copied()
        .filter(|v| present(v) && !unset.iter().any(|u| u.eq_ignore_ascii_case(v)))
        .collect();
    let label = Registry::label(engine);
    let mut parts = vec![];
    if !used.is_empty() {
        parts.push(format!(
            "{label} sessions use {} from the console's environment instead of the CLI login (add {} to ENGINE_ENV_UNSET to remove {}).",
            used.join(", "),
            if used.len() == 1 { "it" } else { "them" },
            if used.len() == 1 { "it" } else { "them" }
        ));
    }
    if !removed.is_empty() {
        parts.push(format!("{} {} set where the console started; removed from {label} sessions, which use the CLI login (ENGINE_ENV_UNSET).", removed.join(", "), if removed.len() == 1 { "is" } else { "are" }));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Which engines are enabled and where their binaries are.
#[derive(Clone, Debug)]
pub struct Registry {
    pub enabled: Vec<String>,
    pub claude_bin: Option<String>,
    pub agy: antigravity::Catalog,
    pub grok_bin: Option<String>,
    pub omp_bin: Option<String>,
    pub codex_bin: Option<String>,
    /// The console's state folder (omp keeps its per-agent folders and settings there).
    pub state_dir: std::path::PathBuf,
    pub mock_step_ms: u64,
    /// Codex permissions, shared with every running Codex process.
    pub codex_policy: Arc<CodexPolicy>,
}

impl Registry {
    pub fn has(&self, name: &str) -> bool {
        name == "mock" || self.enabled.iter().any(|e| e == name)
    }

    pub fn label(name: &str) -> &'static str {
        match name {
            "claude" => "Claude Code",
            "antigravity" => "Google Antigravity",
            "grok" => "Grok",
            "omp" => "omp (Oh My Pi)",
            "codex" => "Codex (OpenAI)",
            _ => "Mock (no keys)",
        }
    }

    pub fn default_model(name: &str) -> &'static str {
        match name {
            "claude" => "sonnet",
            "antigravity" => "", // dynamic, see infos()
            "grok" => "grok-4.7",
            "omp" => omp_config::DEFAULT_MODEL,
            "codex" => codex::DEFAULT_MODEL,
            _ => "mock-1",
        }
    }

    /// Known models even for disabled engines, so a stale pair can be recognized.
    pub fn models(name: &str) -> &'static [&'static str] {
        match name {
            "claude" => &["opus", "sonnet", "haiku", "claude-fable-5-1", "claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
            "codex" => codex::MODELS,
            "grok" => &["grok-4.7", "grok-4.7-fast", "grok-4"],
            "mock" => &["mock-1", "mock-fast"],
            _ => &[],
        }
    }

    pub fn infos(&self) -> Vec<EngineInfo> {
        let mut out = vec![];
        for name in ["claude", "codex", "grok", "omp", "antigravity", "mock"] {
            if !self.has(name) {
                continue;
            }
            if name == "antigravity" {
                out.push(self.agy.info());
                continue;
            }
            if name == "omp" {
                let cfg = omp_config::OmpConfig::load(&self.state_dir);
                let bin = omp::find_omp(self.omp_bin.as_deref());
                out.push(EngineInfo {
                    name: name.into(),
                    label: Self::label(name).into(),
                    models: cfg.model_names(),
                    default_model: cfg.default_model(),
                    available: bin.is_some(),
                    note: Some(bin.unwrap_or_else(|| "omp CLI not found (set OMP_BIN)".into())),
                    warning: env_warning(name, env_setting().as_deref(), env_present),
                    settings: Some(cfg.public_json(|n| std::env::var(n).ok())),
                });
                continue;
            }
            let bin = match name {
                "claude" => claude::find_claude(self.claude_bin.as_deref()),
                "grok" => grok::find_grok(self.grok_bin.as_deref()),
                "codex" => codex::find_codex(self.codex_bin.as_deref()),
                _ => None,
            };
            let available = name == "mock" || bin.is_some();
            let note = bin.or_else(|| (!available).then(|| format!("{name} CLI not found (set {}_BIN)", name.to_uppercase())));
            out.push(EngineInfo {
                name: name.into(),
                label: Self::label(name).into(),
                models: Self::models(name).iter().copied().map(String::from).collect(),
                default_model: Self::default_model(name).into(),
                available,
                note,
                warning: env_warning(name, env_setting().as_deref(), env_present),
                settings: None,
            });
        }
        out
    }

    pub fn start(&self, engine: &str, emitter: Emitter, opts: StartOpts) -> Handle {
        match engine {
            "claude" => claude::start(self.claude_bin.as_deref(), emitter, opts),
            "antigravity" => antigravity::start(self, emitter, opts),
            "grok" => grok::start(self.grok_bin.as_deref(), emitter, opts),
            "codex" => codex::start(self.codex_bin.as_deref(), emitter, opts),
            "omp" => omp::start(self.omp_bin.as_deref(), &self.state_dir, emitter, opts),
            _ => mock::start(self.mock_step_ms, emitter, opts),
        }
    }
}

/// Kills a process and everything it started (the Codex CLI is a launcher that starts the real
/// program, which a plain kill leaves running).
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000).output();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill").arg(pid.to_string()).output();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_env_unset() {
        assert!(env_unset("claude", None).contains(&"ANTHROPIC_API_KEY".to_string()));
        assert!(env_unset("grok", None).contains(&"XAI_API_KEY".to_string()));
        assert!(env_unset("mock", None).is_empty());
        assert!(env_unset("claude", Some("")).is_empty());
        assert!(env_unset("claude", Some("none")).is_empty());
        assert_eq!(env_unset("claude", Some("FOO, BAR")), vec!["FOO", "BAR"]);
        let d = env_unset("claude", Some("default,CLAUDE_CODE_OAUTH_TOKEN,anthropic_api_key"));
        assert_eq!(d.len(), default_env_unset("claude").len() + 1, "{d:?}");
        assert!(d.contains(&"CLAUDE_CODE_OAUTH_TOKEN".to_string()));
    }

    #[test]
    fn engine_env_warnings() {
        let set = |names: &'static [&'static str]| move |v: &str| names.contains(&v);
        assert_eq!(env_warning("claude", None, set(&[])), None);
        assert_eq!(env_warning("claude", None, set(&["OPENAI_API_KEY"])), None);
        let w = env_warning("claude", None, set(&["ANTHROPIC_API_KEY"])).unwrap();
        assert!(w.contains("ANTHROPIC_API_KEY is set") && w.contains("removed from Claude Code sessions"), "{w}");
        // kept on purpose: reported as in use
        let w = env_warning("claude", Some("none"), set(&["ANTHROPIC_BASE_URL"])).unwrap();
        assert!(w.contains("use ANTHROPIC_BASE_URL") && !w.contains("removed"), "{w}");
        let w = env_warning("claude", None, set(&["CLAUDE_CODE_OAUTH_TOKEN"])).unwrap();
        assert!(w.contains("use CLAUDE_CODE_OAUTH_TOKEN"), "{w}");
        let w = env_warning("grok", None, set(&["XAI_API_KEY", "XAI_BASE_URL"])).unwrap();
        assert!(w.contains("XAI_API_KEY, XAI_BASE_URL are set"), "{w}");
    }

    #[tokio::test]
    async fn scrubbed_from_processes() {
        // the variable set for the console is gone in the child, others stay
        let mut cmd = if cfg!(windows) {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/C", "echo [%XAI_API_KEY%] [%KEEP_ME%]"]);
            c
        } else {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", "echo [${XAI_API_KEY:-%XAI_API_KEY%}] [$KEEP_ME]"]);
            c
        };
        cmd.env("XAI_API_KEY", "secret").env("KEEP_ME", "yes");
        scrub_env(&mut cmd, "grok");
        let out = cmd.output().await.unwrap();
        let s = String::from_utf8_lossy(&out.stdout);
        assert!(s.contains("[%XAI_API_KEY%]") && s.contains("[yes]"), "{s}");
    }
}
