//! Google Antigravity. One native ACP process per agent, no shared CLI configuration edits.
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::mpsc,
    time::Instant,
};

use super::{Cmd, Emitter, EngineEvent, Handle, Registry, StartOpts, acp};
use crate::{
    health::EngineHealth,
    protocol::{EngineInfo, now_ms},
};

const ENGINE: &str = "antigravity";
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Catalog {
    pub bin: String,
    pub refreshing: bool,
    models: Vec<String>,
    note: String,
}

impl Catalog {
    pub fn new(bin: Option<String>) -> Self {
        Self {
            bin: bin.unwrap_or_else(|| "agy".into()),
            refreshing: false,
            models: vec![],
            note: "Loading Google Antigravity models".into(),
        }
    }

    pub fn finish(&mut self, result: Result<Vec<String>, String>) -> EngineHealth {
        self.refreshing = false;
        let mut health = EngineHealth {
            engine: ENGINE.into(),
            checked: now_ms(),
            ..Default::default()
        };
        match result {
            Ok(models) => {
                self.models = models;
                self.note = format!("Loaded {} Google Antigravity models", self.models.len());
                health.note = Some(self.note.clone());
            }
            Err(error) => {
                self.models.clear();
                self.note = error.clone();
                health.error = Some(error);
            }
        }
        health
    }

    pub fn info(&self) -> EngineInfo {
        EngineInfo {
            name: ENGINE.into(),
            label: Registry::label(ENGINE).into(),
            models: self.models.clone(),
            default_model: self.models.first().cloned().unwrap_or_default(),
            available: !self.models.is_empty(),
            note: Some(self.note.clone()),
            warning: super::env_warning(ENGINE, super::env_setting().as_deref(), super::env_present),
            settings: None,
        }
    }
}

impl Registry {
    pub fn validate_agy(&self, engine: &str, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        if engine != ENGINE {
            return Ok(());
        }
        if !self.has(ENGINE) {
            return Err("Include antigravity in ENGINES to enable Google Antigravity".into());
        }
        if effort.is_some_and(|e| !e.is_empty()) {
            return Err("Google Antigravity embeds effort in its model ID. Omit separate effort.".into());
        }
        let model = model.filter(|m| !m.is_empty()).ok_or("Choose an exact Google Antigravity model ID")?;
        if self.agy.models.is_empty() {
            return Err(self.agy.note.clone());
        }
        if !self.agy.models.iter().any(|m| m == model) {
            return Err(format!("Google Antigravity model {model} unavailable. Refresh models."));
        }
        Ok(())
    }
}

fn command(bin: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new(bin);
    super::scrub_env(&mut cmd, ENGINE);
    cmd.current_dir(cwd).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// Read-only CLI invocation. Never include diagnostics in a host response.
pub(crate) async fn read_quota(bin: &str, dir: &Path) -> Option<std::process::Output> {
    tokio::fs::create_dir_all(dir).await.ok()?;
    let mut cmd = command(bin, dir);
    // The native CLI must use Windows Credential Manager even in a shell inherited from WSL.
    #[cfg(windows)]
    cmd.env_remove("WSL_DISTRO_NAME");
    let output = tokio::time::timeout(TIMEOUT, cmd.arg("usage").stdin(Stdio::null()).output()).await.ok()?.ok()?;
    output.status.success().then_some(output)
}

// agy 1.6.1 prints ID<TAB>label, with a separate progress line. Never echo diagnostics.
fn parse_models(output: &str) -> Vec<String> {
    let mut models = vec![];
    for line in output.lines() {
        let Some((id, label)) = line.trim().split_once('\t') else { continue };
        if !id.is_empty()
            && !label.trim().is_empty()
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
            && !id.contains("://")
            && !models.iter().any(|v| v == id)
        {
            models.push(id.to_string());
        }
    }
    models
}

pub async fn discover(bin: &str, dir: &Path) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dir).map_err(|_| "Cannot create Antigravity discovery folder")?;
    let output = tokio::time::timeout(TIMEOUT, command(bin, dir).arg("models").stdin(Stdio::null()).output())
        .await
        .map_err(|_| "agy models timed out. Check the CLI login and refresh models.")?
        .map_err(|_| "Cannot run agy models. Install Google Antigravity or set AGY_BIN.")?;
    if output.status.success() {
        for data in [&output.stdout, &output.stderr] {
            let models = parse_models(&String::from_utf8_lossy(data));
            if !models.is_empty() {
                return Ok(models);
            }
        }
    }
    Err("agy models did not return a catalog. Check the CLI login and refresh models.".into())
}

fn model_option(r: &Value) -> Option<&Value> {
    let opts = r["configOptions"].as_array()?;
    opts.iter()
        .find(|v| v["id"] == "model")
        .or_else(|| opts.iter().find(|v| v["category"] == "model" && v["id"] != "thought_level"))
}

fn thought_option(r: &Value) -> Option<&Value> {
    r["configOptions"].as_array()?.iter().find(|v| v["id"] == "thought_level")
}

fn includes(list: &Value, key: &str, model: &str) -> bool {
    list.as_array()
        .is_some_and(|a| a.iter().any(|v| v[key] == model || includes(&v["options"], key, model)))
}

#[derive(Clone, Copy, PartialEq)]
enum Selection {
    Combined,
    Base,
    Thought,
}

#[derive(Clone, Copy, PartialEq)]
enum Confirmation {
    Missing,
    SetThought,
    Exact,
}

fn set_option(sid: &str, id: &str, value: &str) -> Value {
    json!({"sessionId":sid,"configId":id,"value":value,"type":"value"})
}

fn selection(r: &Value, sid: &str, model: &str) -> Result<(Selection, &'static str, Value), String> {
    let available = &r["models"]["availableModels"];
    let offered = includes(available, "modelId", model);
    if let Some(opt) = model_option(r) {
        if let Some(id) = opt["id"].as_str()
            && includes(&opt["options"], "value", model)
        {
            return Ok((Selection::Combined, "session/set_config_option", set_option(sid, id, model)));
        }
        // agy lists exact IDs but exposes separate selectors. The available
        // thought levels can change when the base model changes.
        if opt["id"] == "model"
            && thought_option(r).is_some()
            && let Some((base, level)) = model.rsplit_once('-')
            && !base.is_empty()
            && !level.is_empty()
            && (available.is_null() || offered)
            && (includes(&opt["options"], "value", base) || (opt["options"].is_null() && offered))
        {
            return Ok((Selection::Base, "session/set_config_option", set_option(sid, "model", base)));
        }
    } else if offered {
        return Ok((Selection::Combined, "session/set_model", json!({"sessionId":sid,"modelId":model})));
    }
    Err(format!("Antigravity ACP did not offer model {model}"))
}

impl Selection {
    // None means this message has no model information. A split selection
    // needs a complete snapshot after each write, never two stale halves.
    fn observe(self, r: &Value, model: &str) -> Option<Confirmation> {
        let opt = model_option(r);
        let combined = [r["models"]["currentModelId"].as_str(), r["currentModelId"].as_str()];
        let conflict = combined.iter().flatten().any(|&id| id != model);
        if self == Self::Combined {
            let current = opt.and_then(|v| v["currentValue"].as_str()).or(combined[0]).or(combined[1])?;
            return Some(if current == model && !conflict { Confirmation::Exact } else { Confirmation::Missing });
        }
        let thought = thought_option(r);
        if opt.is_none() && thought.is_none() && combined == [None, None] {
            return None;
        }
        let (base, level) = model.rsplit_once('-')?;
        if opt.is_some_and(|v| v["currentValue"] == base)
            && let Some(t) = thought
        {
            if t["currentValue"] == level && !conflict {
                return Some(Confirmation::Exact);
            }
            if self == Self::Base
                && t["currentValue"] != level
                && (t["options"].is_null() || includes(&t["options"], "value", level))
            {
                return Some(Confirmation::SetThought);
            }
        }
        Some(Confirmation::Missing)
    }

    fn changed(self, r: &Value, model: &str) -> bool {
        if self == Self::Combined {
            return self.observe(r, model) == Some(Confirmation::Missing);
        }
        let Some((base, level)) = model.rsplit_once('-') else { return true };
        model_option(r).is_some_and(|v| v["currentValue"] != base)
            || thought_option(r).is_some_and(|v| v["currentValue"] != level)
            || r["models"]["currentModelId"].as_str().is_some_and(|id| id != model)
            || r["currentModelId"].as_str().is_some_and(|id| id != model)
    }
}

fn usage(em: &Emitter, r: &Value) {
    let u = r
        .pointer("/_meta/antigravity/turnUsage")
        .or_else(|| r.pointer("/_meta/antigravity/usage"))
        .or_else(|| r.get("usage"))
        .unwrap_or(r);
    let number = |keys: &[&str]| keys.iter().find_map(|k| u[k].as_u64());
    let context = number(&["used", "contextTokens", "context_tokens"]);
    let window = number(&["size", "contextWindow", "context_window"]);
    let input = number(&["inputTokens", "input_tokens", "promptTokenCount"]);
    let output = number(&["outputTokens", "output_tokens", "candidatesTokenCount"]);
    if context.or(window).or(input).or(output).is_some() {
        em.emit(EngineEvent::Usage {
            context,
            window,
            input,
            output,
            cost: None,
        });
    }
}

struct Session {
    em: Emitter,
    opts: StartOpts,
    write: mpsc::UnboundedSender<String>,
    stream: acp::Stream,
    sid: String,
    images: bool,
    pending: &'static str,
    id: u64,
    selection: Selection,
    confirmation: Confirmation,
    deadline: Option<Instant>,
    started: Option<Instant>,
    cancelling: bool,
}

impl Session {
    fn new(em: Emitter, opts: StartOpts, write: mpsc::UnboundedSender<String>) -> Self {
        Self {
            em,
            opts,
            write,
            stream: Default::default(),
            sid: String::new(),
            images: false,
            pending: "",
            id: 0,
            selection: Selection::Combined,
            confirmation: Confirmation::Missing,
            deadline: None,
            started: None,
            cancelling: false,
        }
    }

    fn send(&self, message: Value) {
        let _ = self.write.send(message.to_string());
    }

    fn request(&mut self, method: &'static str, params: Value) {
        self.id += 1;
        self.pending = method;
        self.deadline = (method != "session/prompt").then(|| Instant::now() + TIMEOUT);
        self.send(json!({"jsonrpc":"2.0","method":method,"id":self.id,"params":params}));
    }

    fn initialize(&mut self) {
        self.request(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{},
            "clientInfo":{"name":"agent-console","version":env!("CARGO_PKG_VERSION")}}),
        );
    }

    fn open(&mut self, r: &Value) -> Result<(), String> {
        if r["protocolVersion"] != 1 {
            return Err("Antigravity requires ACP protocol version 1".into());
        }
        let caps = &r["agentCapabilities"];
        self.images = caps["promptCapabilities"]["image"] == true;
        let server = self
            .opts
            .console_mcp
            .as_ref()
            .map(|(url, token)| acp::acp_mcp_server(url, token, &self.em.node));
        let http = caps["mcpCapabilities"]["http"] == true;
        if server.is_some() && !http {
            self.em.emit(EngineEvent::Status {
                text: "Antigravity lacks HTTP MCP support. Console tools unavailable.".into(),
            });
        }
        let mut params = json!({"cwd":self.opts.cwd,"mcpServers":acp::mcp_servers(http,server.as_ref())});
        if let Some(sid) = &self.opts.resume_session_id {
            self.sid = sid.clone();
            params["sessionId"] = json!(sid);
            if caps["sessionCapabilities"]["resume"].is_object() {
                self.request("session/resume", params);
            } else if caps["loadSession"] == true {
                self.request("session/load", params);
            } else {
                return Err("Antigravity ACP cannot resume this session".into());
            }
        } else {
            self.request("session/new", params);
        }
        Ok(())
    }

    fn response(&mut self, msg: &Value) -> Result<(), String> {
        if msg["id"] != self.id || self.pending.is_empty() {
            return Ok(());
        }
        let method = std::mem::take(&mut self.pending);
        self.deadline = None;
        let r = &msg["result"];
        if !msg["error"].is_null() && !self.cancelling {
            // Provider messages and stderr can contain headers or complete prompt text.
            let code = msg["error"]["code"].as_i64().unwrap_or_default();
            return Err(format!(
                "Antigravity ACP {method} failed (code {code}). Check agy login and model availability."
            ));
        }
        if !r.is_object() && !self.cancelling {
            return Err(format!("Antigravity ACP {method} returned an invalid result"));
        }
        match method {
            "initialize" => self.open(r)?,
            "session/new" | "session/resume" | "session/load" => {
                if let Some(sid) = r["sessionId"].as_str() {
                    if !self.sid.is_empty() && self.sid != sid {
                        return Err("Antigravity returned a different session".into());
                    }
                    self.sid = sid.into();
                }
                if self.sid.is_empty() {
                    return Err("Antigravity ACP omitted the session ID".into());
                }
                let (selection, method, params) = selection(r, &self.sid, &self.opts.model)?;
                self.selection = selection;
                if selection == Selection::Combined {
                    self.confirmation = selection.observe(r, &self.opts.model).unwrap_or(Confirmation::Missing);
                }
                self.request(method, params);
            }
            "session/set_config_option" | "session/set_model" => {
                self.confirmation = self.selection.observe(r, &self.opts.model).unwrap_or(self.confirmation);
                match self.confirmation {
                    Confirmation::SetThought => {
                        let (_, level) = self.opts.model.rsplit_once('-').ok_or("Missing Antigravity thought level")?;
                        self.selection = Selection::Thought;
                        self.confirmation = Confirmation::Missing;
                        self.request("session/set_config_option", set_option(&self.sid, "thought_level", level));
                        return Ok(());
                    }
                    Confirmation::Missing => {
                        return Err(format!("Antigravity ACP did not confirm requested model {}", self.opts.model));
                    }
                    Confirmation::Exact => {}
                }
                self.em.emit(EngineEvent::Init {
                    session_id: self.sid.clone(),
                    model: Some(self.opts.model.clone()),
                });
            }
            "session/prompt" => {
                if self.selection.changed(r, &self.opts.model) {
                    return Err("Antigravity reported a different model".into());
                }
                self.finish_permissions();
                self.stream.flush_text(&self.em);
                usage(&self.em, r);
                let reason = if self.cancelling {
                    "cancelled"
                } else {
                    r["stopReason"].as_str().ok_or("Antigravity returned no stop reason")?
                };
                self.cancelling = false;
                self.em.emit(EngineEvent::Stop {
                    reason: reason.into(),
                    cost: None,
                    duration_ms: self.started.take().map(|t| t.elapsed().as_millis() as u64),
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn receive(&mut self, line: &str) -> Result<(), String> {
        let msg: Value = serde_json::from_str(line).map_err(|_| "Invalid Antigravity ACP message")?;
        let Some(method) = msg["method"].as_str() else {
            return self.response(&msg);
        };
        let p = &msg["params"];
        let same = !self.sid.is_empty() && p["sessionId"] == self.sid;
        match method {
            "session/update" if same => {
                let u = &p["update"];
                if matches!(self.pending, "session/set_config_option" | "session/set_model") {
                    if let Some(state) = self.selection.observe(u, &self.opts.model) {
                        self.confirmation = state;
                    }
                } else if (self.pending.is_empty() || self.pending == "session/prompt")
                    && self.selection.changed(u, &self.opts.model)
                {
                    return Err("Antigravity changed the selected model".into());
                } else if self.pending == "session/prompt" && !self.cancelling {
                    match u["sessionUpdate"].as_str() {
                        Some("usage_update" | "response_completed") => usage(&self.em, u),
                        _ => self.stream.on_update(&self.em, u),
                    }
                }
            }
            "session/request_permission" if !msg["id"].is_null() => {
                if same && self.pending == "session/prompt" && !self.cancelling {
                    self.stream.on_permission(&self.em, &msg);
                } else {
                    self.permission_result(&msg["id"], None);
                }
            }
            _ if !msg["id"].is_null() => {
                self.send(json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"unsupported method"}}))
            }
            _ => {}
        }
        Ok(())
    }

    fn permission_result(&self, id: &Value, option: Option<&str>) {
        let outcome = match option {
            Some(id) => json!({"outcome":"selected","optionId":id}),
            None => json!({"outcome":"cancelled"}),
        };
        self.send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}));
    }

    fn answer(&mut self, id: &str, allow: bool) {
        if let Some((rpc, options)) = self.stream.perms.remove(id) {
            // Persistent rules belong to Console. Never elevate one approval to allow_always.
            let kind = if allow { "allow_once" } else { "reject_once" };
            let option = options.iter().find(|o| o.kind == kind && !o.option_id.is_empty());
            self.permission_result(&rpc, option.map(|o| o.option_id.as_str()));
        }
    }

    fn finish_permissions(&mut self) {
        for (id, (rpc, _)) in std::mem::take(&mut self.stream.perms) {
            self.permission_result(&rpc, None);
            self.em.emit(EngineEvent::PermissionCancel { id });
        }
    }

    fn cancel(&mut self) {
        if self.started.is_some() && !self.cancelling {
            self.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.sid}}));
            self.deadline = Some(Instant::now() + Duration::from_secs(5));
            self.cancelling = true;
        }
        self.finish_permissions();
    }

    async fn drive(&mut self, stdout: impl tokio::io::AsyncRead + Unpin, mut rx: mpsc::UnboundedReceiver<Cmd>) -> Result<(), String> {
        let mut lines = BufReader::new(stdout).lines();
        let mut queued = std::collections::VecDeque::new();
        self.initialize();
        loop {
            if self.pending.is_empty()
                && self.confirmation == Confirmation::Exact
                && let Some(Cmd::Send(text, images)) = queued.pop_front()
            {
                let mut prompt = vec![json!({"type":"text","text":text})];
                for image in images {
                    if !self.images {
                        return Err("Antigravity does not support images".into());
                    }
                    prompt.push(image.block(ENGINE).ok_or("Antigravity image unavailable")?);
                }
                self.started = Some(Instant::now());
                self.request("session/prompt", json!({"sessionId":self.sid,"prompt":prompt}));
            }
            let deadline = self.deadline;
            tokio::select! {
                _ = async { if let Some(t) = deadline { tokio::time::sleep_until(t).await } }, if deadline.is_some() =>
                    return Err(format!("Antigravity ACP {} timed out",self.pending)),
                cmd = rx.recv() => match cmd {
                    Some(cmd @ Cmd::Send(..)) => queued.push_back(cmd),
                    Some(Cmd::Permission{id,allow,..}) => self.answer(&id,allow),
                    Some(Cmd::Interrupt) => {
                        queued.clear();
                        if self.started.is_none() { return Ok(()); }
                        self.cancel();
                    }
                    Some(Cmd::End) | None => return Ok(()),
                    _ => {}
                },
                line = lines.next_line() => match line {
                    Ok(Some(line)) if line.trim().is_empty() => {}
                    Ok(Some(line)) => self.receive(&line)?,
                    _ => return Err("Antigravity ACP disconnected. Check agy login and version.".into()),
                }
            }
        }
    }
}

pub fn start(registry: &Registry, em: Emitter, opts: StartOpts) -> Handle {
    let (tx, rx) = mpsc::unbounded_channel();
    let alive = Arc::new(AtomicBool::new(false));
    let launch = registry.validate_agy(ENGINE, Some(&opts.model), Some(&opts.effort)).and_then(|_| {
        command(&registry.agy.bin, Path::new(&opts.cwd))
            .args(["acp", "--stdio", "--disable-telemetry", "--include-default-customizations=false"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Cannot start Antigravity ACP. Check AGY_BIN and the agent folder.".into())
    });
    let mut child = match launch {
        Ok(child) => child,
        Err(message) => {
            em.emit(EngineEvent::Error { message });
            em.emit(EngineEvent::Exit { code: None });
            return Handle::new(tx, alive, None);
        }
    };
    alive.store(true, Ordering::SeqCst);
    let handle = Handle::new(tx, alive.clone(), child.id());
    let stdout = child.stdout.take().unwrap();
    let (write, raw) = mpsc::unbounded_channel();
    let (done, closed) = tokio::sync::oneshot::channel();
    super::spawn_writer(child.stdin.take().unwrap(), raw, done);
    tokio::spawn(async move {
        let mut session = Session::new(em, opts, write);
        let result = session.drive(stdout, rx).await;
        session.cancel();
        session.stream.flush_text(&session.em);
        if let Err(message) = result
            && alive.load(Ordering::SeqCst)
        {
            session.em.emit(EngineEvent::Error { message });
        }
        drop(session.write);
        let _ = tokio::time::timeout(Duration::from_millis(500), closed).await;
        let code = match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
            Ok(status) => status.ok().and_then(|s| s.code()),
            Err(_) => {
                let _ = child.kill().await;
                None
            }
        };
        alive.store(false, Ordering::SeqCst);
        session.em.emit(EngineEvent::Exit { code });
    });
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::Envelope;

    fn fixture() -> (Session, mpsc::UnboundedReceiver<String>, mpsc::UnboundedReceiver<Envelope>) {
        let (sink, events) = mpsc::unbounded_channel();
        let (write, wire) = mpsc::unbounded_channel();
        let em = Emitter {
            node: "a1".into(),
            generation: 1,
            sink,
        };
        let opts = StartOpts {
            model: "neon-high".into(),
            cwd: "/repo".into(),
            effort: String::new(),
            resume_session_id: None,
            system_prompt_append: None,
            console_mcp: Some(("http://localhost/mcp".into(), "test-token".into())),
            codex_policy: None,
            mcp_config: None,
        };
        (Session::new(em, opts, write), wire, events)
    }

    #[test]
    fn catalog_clears_on_failure() {
        let models = parse_models(
            "Fetching available models...\ngemini-helium-high\tGemini Helium (High)\r\ngemini-helium-high\tDuplicate\ninvalid row\n",
        );
        assert_eq!(models, ["gemini-helium-high"]);
        let mut catalog = Catalog::new(None);
        assert_eq!(catalog.bin, "agy");
        catalog.finish(Ok(models));
        assert!(catalog.info().available);
        catalog.finish(Err("offline".into()));
        assert!(!catalog.info().available);
        assert!(catalog.info().models.is_empty());
    }

    #[test]
    fn combined_model_selectors_keep_the_exact_id() {
        for (offer, method, result) in [
            (
                json!({"configOptions":[{"id":"chooser","category":"model","options":[{"options":[{"value":"neon-high"}]}]}]}),
                "session/set_config_option",
                json!({"configOptions":[{"id":"chooser","category":"model","currentValue":"neon-high"}]}),
            ),
            (
                json!({"models":{"availableModels":[{"modelId":"neon-high"}]}}),
                "session/set_model",
                json!({"currentModelId":"neon-high"}),
            ),
        ] {
            let (mut d, mut wire, mut events) = fixture();
            d.pending = "session/load";
            d.sid = "s".into();
            d.response(&json!({"id":0,"result":offer})).unwrap();
            let request: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
            assert_eq!(request["method"], method);
            let key = if method == "session/set_model" { "modelId" } else { "value" };
            assert_eq!(request["params"][key], "neon-high");
            d.response(&json!({"id":1,"result":result})).unwrap();
            assert!(matches!(events.try_recv().unwrap().ev, EngineEvent::Init { model: Some(m), .. } if m == "neon-high"));
        }
    }

    fn split(base: &str, level: &str) -> Value {
        json!({"configOptions":[
            {"id":"model","type":"select","currentValue":base,"options":[
                {"value":"gemini-helium"},{"value":"gemini-4-neon"},{"value":"gemini-4-carbon"}]},
            {"id":"thought_level","type":"select","currentValue":level,"options":[{"value":"medium"},{"value":"high"}]}
        ]})
    }

    fn offer() -> Value {
        let mut r = split("gemini-4-carbon", "medium");
        r["sessionId"] = json!("s");
        r["models"] = json!({"currentModelId":"gemini-4-carbon-medium","availableModels":[
            {"modelId":"gemini-helium-high"},{"modelId":"gemini-4-neon-high"},{"modelId":"gemini-4-carbon-medium"}]});
        r
    }

    fn update(d: &mut Session, mut snapshot: Value) -> Result<(), String> {
        snapshot["sessionUpdate"] = json!("config_option_update");
        d.receive(&json!({"method":"session/update","params":{"sessionId":"s","update":snapshot}}).to_string())
    }

    #[test]
    fn split_models_confirm_before_init_and_detect_drift() {
        for (model, base, level, initial) in [
            ("gemini-helium-high", "gemini-helium", "high", "medium"),
            ("gemini-4-neon-high", "gemini-4-neon", "high", "high"),
            ("gemini-4-carbon-medium", "gemini-4-carbon", "medium", "high"),
        ] {
            let (mut d, mut wire, mut events) = fixture();
            d.opts.model = model.into();
            d.pending = "session/new";
            d.response(&json!({"id":0,"result":offer()})).unwrap();
            let set: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
            assert_eq!(set["method"], "session/set_config_option");
            assert_eq!(set["params"], json!({"sessionId":"s","configId":"model","type":"value","value":base}));
            assert!(events.try_recv().is_err());
            d.response(&json!({"id":1,"result":split(base, initial)})).unwrap();
            if initial != level {
                assert!(events.try_recv().is_err());
                let set: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
                assert_eq!(set["method"], "session/set_config_option");
                assert_eq!(set["params"], json!({"sessionId":"s","configId":"thought_level","type":"value","value":level}));
                d.response(&json!({"id":2,"result":split(base, level)})).unwrap();
            }
            assert!(matches!(events.try_recv().unwrap().ev, EngineEvent::Init { model: Some(m), .. } if m == model));
            assert!(wire.try_recv().is_err());
            update(&mut d, split(base, level)).unwrap();
            d.pending = "session/prompt";
            update(&mut d, split(base, level)).unwrap();
            assert!(update(&mut d, json!({"configOptions":[{"id":"thought_level","currentValue":"low"}]})).is_err());
            assert!(update(&mut d, split("wrong", level)).is_err());
            assert!(d.response(&json!({"id":d.id,"result":{"stopReason":"end_turn","configOptions":[
                {"id":"model","currentValue":base},{"id":"thought_level","currentValue":"low"}]}})).is_err());
        }
    }

    #[test]
    fn resume_reselects_and_accepts_same_session_updates_with_empty_ack() {
        let (mut d, mut wire, mut events) = fixture();
        d.opts.model = "gemini-helium-high".into();
        d.opts.resume_session_id = Some("s".into());
        d.opts.console_mcp = None;
        d.open(&json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}})).unwrap();
        let resume: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
        assert_eq!(resume["method"], "session/resume");
        assert_eq!(resume["params"]["sessionId"], "s");
        update(&mut d, split("gemini-4-carbon", "medium")).unwrap();
        d.response(&json!({"id":1,"result":offer()})).unwrap();
        for (id, key, level) in [(2, "model", "medium"), (3, "thought_level", "high")] {
            let set: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
            assert_eq!(set["params"]["configId"], key);
            update(&mut d, split("gemini-helium", level)).unwrap();
            assert!(events.try_recv().is_err());
            d.response(&json!({"id":id,"result":{}})).unwrap();
        }
        assert!(matches!(events.try_recv().unwrap().ev, EngineEvent::Init { model: Some(m), .. } if m == "gemini-helium-high"));
    }

    #[test]
    fn split_selection_cannot_fall_back_or_start_with_incomplete_confirmation() {
        let model = "gemini-4-neon-high";
        let mut unavailable = offer();
        unavailable["models"]["availableModels"] = json!([{"modelId":"gemini-4-neon-medium"}]);
        assert!(selection(&unavailable, "s", model).is_err());
        let mut conflict = split("gemini-4-neon", "high");
        conflict["currentModelId"] = json!("gemini-4-carbon-medium");
        for result in [
            conflict,
            json!({}),
            json!({"currentModelId":model}),
            json!({"configOptions":[{"id":"model","currentValue":"gemini-4-neon"}]}),
            split("gemini-helium", "high"),
            split("gemini-4-neon", "medium"),
        ] {
            let (mut d, mut wire, mut events) = fixture();
            d.opts.model = model.into();
            d.pending = "session/new";
            d.response(&json!({"id":0,"result":offer()})).unwrap();
            wire.try_recv().unwrap();
            d.response(&json!({"id":1,"result":split("gemini-4-neon","medium")})).unwrap();
            wire.try_recv().unwrap();
            assert!(d.response(&json!({"id":2,"result":result})).is_err());
            assert!(wire.try_recv().is_err());
            assert!(events.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn queued_prompt_waits_for_both_values() {
        use tokio::io::AsyncWriteExt;
        for level in ["high", "medium"] {
            let (mut d, mut wire, _events) = fixture();
            d.opts.model = "gemini-4-neon-high".into();
            let (tx, rx) = mpsc::unbounded_channel();
            tx.send(Cmd::Send("queued".into(), vec![])).unwrap();
            let (stdout, mut server) = tokio::io::duplex(4096);
            let run = tokio::spawn(async move {
                tokio::time::timeout(Duration::from_secs(5), d.drive(stdout, rx)).await.unwrap()
            });
            for (method, result) in [
                ("initialize", json!({"protocolVersion":1})),
                ("session/new", offer()),
                ("session/set_config_option", split("gemini-4-neon", "medium")),
                ("session/set_config_option", split("gemini-4-neon", level)),
            ] {
                let request: Value = serde_json::from_str(&wire.recv().await.unwrap()).unwrap();
                assert_eq!(request["method"], method);
                let reply = json!({"id":request["id"],"result":result});
                server.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            }
            if level == "high" {
                let prompt: Value = serde_json::from_str(&wire.recv().await.unwrap()).unwrap();
                assert_eq!(prompt["method"], "session/prompt");
                assert_eq!(prompt["params"]["prompt"][0]["text"], "queued");
                tx.send(Cmd::End).unwrap();
                run.await.unwrap().unwrap();
            } else {
                assert!(run.await.unwrap().is_err());
                assert!(wire.try_recv().is_err());
            }
        }
    }

    #[test]
    fn missing_rejected_mismatched_or_unconfirmed_model_never_starts() {
        for reply in [
            json!({"result":{}}),
            json!({"result":{"currentModelId":"other"}}),
            json!({"error":{"code":-1,"message":"sensitive!"}}),
        ] {
            let (mut d, mut wire, mut events) = fixture();
            d.pending = "session/new";
            d.response(
                &json!({"id":0,"result":{"sessionId":"s","models":{"currentModelId":"other","availableModels":[{"modelId":"neon-high"}]}}}),
            )
            .unwrap();
            let set: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
            assert_eq!(set["method"], "session/set_model");
            assert_eq!(set["params"]["modelId"], "neon-high");
            let mut reply = reply;
            reply["id"] = json!(1);
            let err = d.response(&reply).unwrap_err();
            assert!(!err.contains("sensitive"));
            assert!(wire.try_recv().is_err());
            assert!(events.try_recv().is_err());
        }
        assert!(selection(&json!({"models":{"availableModels":[{"modelId":"wrong"}]}}), "s", "neon-high").is_err());
    }

    #[test]
    fn load_suppresses_replay_and_usage_maps_context_and_turn() {
        let (mut d, mut wire, mut events) = fixture();
        d.opts.resume_session_id = Some("session".into());
        d.open(&json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}})).unwrap();
        let load: Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["mcpServers"], json!([]));
        assert!(!load.to_string().contains("test-token"));
        assert!(matches!(events.try_recv().unwrap().ev, EngineEvent::Status { .. }));
        d.receive(r#"{"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"replay"}}}}"#).unwrap();
        assert!(events.try_recv().is_err());
        usage(&d.em, &json!({"used":42,"size":12345}));
        usage(&d.em, &json!({"_meta":{"antigravity":{"turnUsage":{"inputTokens":7,"outputTokens":2}}}}));
        assert!(matches!(
            events.try_recv().unwrap().ev,
            EngineEvent::Usage {
                context: Some(42),
                window: Some(12345),
                ..
            }
        ));
        assert!(matches!(
            events.try_recv().unwrap().ev,
            EngineEvent::Usage {
                input: Some(7),
                output: Some(2),
                ..
            }
        ));
    }
}
