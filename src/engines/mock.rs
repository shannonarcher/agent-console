//! Mock engine: a scripted agent that streams thinking and text, calls tools,
//! asks for approvals and spawns a subagent, so the UI can be tested and
//! benchmarked without API keys. Behaviour is keyed off words in the prompt:
//!   "tools"   -> a run of four tool calls (exercises collapsing)
//!   "ask"     -> asks a question with two options (question card), then says the pick
//!   "approve" -> asks permission to run `bun test` (card in ask mode)
//!   "danger"  -> asks permission to run `rm -rf node_modules` (hard-deny card)
//!   "writefile:<absolute path>" -> asks permission to Write that file, and writes it if allowed
//!   "child"   -> spawns a Task subagent with its own events
//!   "error"   -> the turn fails
//!   "long"    -> a long answer
//!   "slow"    -> streams slowly (good for testing Interrupt and the queue)
//!   "fast"    -> no pacing at all (for wire-latency benchmarks)
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use super::{Block, Cmd, Emitter, EngineEvent, Handle, StartOpts};

const LOREM: &str = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.";

struct Shared {
    pending: Mutex<HashMap<String, oneshot::Sender<(bool, Option<String>)>>>,
    questions: Mutex<HashMap<String, oneshot::Sender<Option<Value>>>>,
    cancelled: AtomicBool,
}

struct Script {
    em: Emitter,
    shared: Arc<Shared>,
    step: Duration,
    cwd: String,
    context: u64,
    tool: u64,
}

impl Script {
    fn cancelled(&self) -> bool {
        self.shared.cancelled.load(Ordering::SeqCst)
    }

    async fn pause(&self, d: Duration) {
        if d.is_zero() {
            // "fast" mode: no pacing, but still yield between frames like a real
            // engine does between pipe reads, so the writer can run.
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(d).await;
        }
    }

    async fn stream(&mut self, block: Block, text: &str, parent: Option<&str>, step: Duration) {
        let mut acc = String::new();
        for w in split_keep(text) {
            if self.cancelled() {
                break;
            }
            acc.push_str(w);
            self.em.emit(EngineEvent::Delta { block, text: w.to_string(), parent: parent.map(String::from) });
            self.pause(step).await;
        }
        if !acc.is_empty() {
            let parent = parent.map(String::from);
            self.em.emit(match block {
                Block::Text => EngineEvent::Text { text: acc, parent },
                Block::Thinking => EngineEvent::Thinking { text: acc, parent },
            });
        }
        self.context += (text.len() / 4) as u64;
    }

    async fn tool(&mut self, name: &str, input: Value, output: &str, parent: Option<&str>) {
        self.tool += 1;
        let id = format!("mock-tool-{}", self.tool);
        self.em.emit(EngineEvent::ToolCall {
            id: id.clone(),
            name: name.into(),
            input,
            title: None,
            tool_kind: None,
            parent: parent.map(String::from),
        });
        self.pause(self.step * 8).await;
        if self.cancelled() {
            return;
        }
        self.em.emit(EngineEvent::ToolResult { id, output: output.into(), is_error: false, parent: parent.map(String::from) });
        self.context += 300;
    }

    /// An AskUserQuestion-style question with two options; None when cancelled.
    async fn question(&mut self) -> Option<Value> {
        self.tool += 1;
        let id = format!("mock-ask-{}", self.tool);
        let (tx, rx) = oneshot::channel();
        self.shared.questions.lock().insert(id.clone(), tx);
        self.em.emit(EngineEvent::Question {
            id,
            questions: json!([{
                "question": MOCK_QUESTION,
                "header": "Color",
                "options": [{"label": "Red", "description": "Warm"}, {"label": "Blue", "description": "Cool"}],
                "multiSelect": false
            }]),
            parent: None,
        });
        rx.await.ok().flatten()
    }

    /// Whether it was allowed, and the deny message (which Claude Code returns as the tool result).
    async fn ask(&mut self, name: &str, input: Value) -> (bool, Option<String>) {
        self.tool += 1;
        let id = format!("mock-perm-{}", self.tool);
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().insert(id.clone(), tx);
        self.em.emit(EngineEvent::Permission {
            id,
            name: name.into(),
            input,
            title: None,
            tool_kind: None,
            options: vec![],
            parent: None,
        });
        rx.await.unwrap_or((false, None))
    }

    async fn run(&mut self, text: String, turns: u64, model: &str) -> String {
        // Keywords come from the user's message only, not from the working context in front of it.
        // (and not from a memory update in front of it)
        let own = text.rsplit_once("[End of working context]").map(|(_, m)| m).unwrap_or(&text);
        let own = own.rsplit_once("[end of memory]").map(|(_, m)| m).unwrap_or(own);
        let own = own.rsplit_once("[end of profile]").map(|(_, m)| m).unwrap_or(own);
        let t = own.to_ascii_lowercase();
        let step = if t.contains("fast") {
            Duration::ZERO
        } else if t.contains("slow") {
            self.step * 6
        } else {
            self.step
        };
        if turns == 0 {
            // init is emitted by the driver before the first turn
        }
        self.context += (text.len() / 4) as u64 + 50;
        self.em.emit(EngineEvent::Usage { context: Some(self.context), window: Some(200_000), input: None, output: None, cost: None });
        let _ = model;

        self.stream(Block::Thinking, "The user wants a demo turn. I will show thinking, a tool call, and an answer.", None, step).await;
        if self.cancelled() {
            return "interrupted".into();
        }

        if t.contains("error") {
            self.pause(self.step * 6).await;
            self.em.emit(EngineEvent::Error { message: "Simulated failure: the model returned an error (mock).".into() });
            return "error".into();
        }

        let spec = format!("{}/SPEC.md", self.cwd);
        if t.contains("tools") {
            self.tool("Read", json!({ "file_path": spec }), "# Agent Console spec\n(18 KB)", None).await;
            self.tool("Grep", json!({ "pattern": "approval", "path": self.cwd }), "server/approvals.ts:12\nstatic/app.js:40", None).await;
            self.tool("Glob", json!({ "pattern": "static/*.js" }), "static/app.js", None).await;
            self.tool("Read", json!({ "file_path": format!("{}/static/app.js", self.cwd) }), "(1200 lines)", None).await;
        } else if !t.contains("fast") {
            self.tool("Read", json!({ "file_path": spec }), "# Agent Console spec\n(18 KB)", None).await;
        }
        if self.cancelled() {
            return "interrupted".into();
        }

        if t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "ask") {
            let answers = self.question().await;
            if self.cancelled() {
                return "interrupted".into();
            }
            let pick = answers
                .as_ref()
                .and_then(|a| a.get(MOCK_QUESTION))
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| "nothing".into());
            self.stream(Block::Text, &format!("You picked {pick}. "), None, step).await;
        }

        if t.contains("approve") || t.contains("danger") {
            let input = if t.contains("danger") {
                json!({ "command": "rm -rf node_modules" })
            } else if t.contains("wide") {
                // one long line, wider than the thread column
                json!({ "command": format!("bun test {}", ["tests/a-very-long-test-file-name.test.ts"; 12].join(" ")) })
            } else {
                json!({ "command": "bun test" })
            };
            // Like Claude Code: the tool call is announced (running), then permission is asked.
            self.tool += 1;
            let tid = format!("mock-tool-{}", self.tool);
            self.em.emit(EngineEvent::ToolCall { id: tid.clone(), name: "Bash".into(), input: input.clone(), title: None, tool_kind: None, parent: None });
            let (allowed, denied) = self.ask("Bash", input.clone()).await;
            if self.cancelled() {
                return "interrupted".into();
            }
            if allowed {
                let out = if t.contains("danger") { "removed 412 files" } else { "12 pass, 0 fail" };
                self.pause(self.step * 8).await;
                self.em.emit(EngineEvent::ToolResult { id: tid, output: out.into(), is_error: false, parent: None });
                self.context += 300;
            } else {
                self.em.emit(EngineEvent::ToolResult { id: tid, output: denied.unwrap_or_else(|| "denied".into()), is_error: true, parent: None });
                self.stream(Block::Text, "Understood, I will not run that command. ", None, step).await;
            }
        }

        if let Some(path) = own.split_whitespace().find_map(|w| w.strip_prefix("writefile:")).filter(|p| !p.is_empty()) {
            let input = json!({ "file_path": path, "content": "a note from the mock engine
" });
            let (write_ok, _) = self.ask("Write", input.clone()).await;
            if write_ok {
                if let Some(dir) = std::path::Path::new(path).parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(path, "a note from the mock engine
");
                self.tool("Write", input, "written", None).await;
            }
            if self.cancelled() {
                return "interrupted".into();
            }
        }

        if t.contains("child") {
            self.tool += 1;
            let id = format!("mock-task-{}", self.tool);
            self.em.emit(EngineEvent::ToolCall {
                id: id.clone(),
                name: "Task".into(),
                input: json!({ "description": "Explore the repo", "prompt": "List the main modules" }),
                title: None,
                tool_kind: None,
                parent: None,
            });
            self.pause(self.step * 4).await;
            self.stream(Block::Thinking, "Scanning the module layout.", Some(&id), step).await;
            self.tool("Glob", json!({ "pattern": "src/**/*.rs" }), "src/main.rs\nsrc/agents.rs\nsrc/store.rs", Some(&id)).await;
            self.stream(Block::Text, "The server has four modules: index, agents, store and approvals.", Some(&id), step).await;
            if self.cancelled() {
                return "interrupted".into();
            }
            self.em.emit(EngineEvent::ToolResult { id, output: "Found 4 modules.".into(), is_error: false, parent: None });
        }

        // "fill": the context grows to 80% of the window (forces a compaction at the default threshold).
        if t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "fill") {
            self.context = 160_000;
        }
        // "brim": 92% of the window, over the hard cap (sends wait for the compaction).
        if t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "brim") {
            self.context = 184_000;
        }
        // "silent": a routine run with nothing to report
        if t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "silent") {
            self.stream(Block::Text, "[quiet]", None, step).await;
            return if self.cancelled() { "interrupted".into() } else { "end_turn".into() };
        }
        // "echo": answer with exactly what the engine was sent (shows the working context in tests).
        if t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "echo") {
            self.stream(Block::Text, &format!("ECHO<<{text}>>"), None, step).await;
            return if self.cancelled() { "interrupted".into() } else { "end_turn".into() };
        }

        let head: String = own.trim().chars().take(60).collect();
        // a one-line answer (a short report)
        if t.contains("oneliner") {
            self.stream(Block::Text, &format!("Done: {head}."), None, step).await;
            return if self.cancelled() { "interrupted".into() } else { "end_turn".into() };
        }
        let mut answer = format!(
            "Here is what I found for **\"{head}\"**.\n\n- The spec describes a tree of agent tabs with approvals and themes.\n- This answer streamed from the *mock* engine, so no tokens were spent.\n\n```ts\nconst ready = true; // try: tools, approve, danger, child, error, long, slow, fast\n```\n"
        );
        if t.contains("long") {
            for i in 1..=12 {
                answer.push_str(&format!("\nParagraph {i}: {LOREM}\n"));
            }
        }
        self.stream(Block::Text, &answer, None, step).await;
        if self.cancelled() { "interrupted".into() } else { "end_turn".into() }
    }
}

/// The mock's question text ("ask" keyword); the answer comes back keyed by it.
const MOCK_QUESTION: &str = "Which color should the demo use?";

fn split_keep(s: &str) -> Vec<&str> {
    // split after each whitespace run, keeping the whitespace attached to the preceding word
    let mut out = vec![];
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            out.push(&s[start..i]);
            start = i;
        } else {
            i += 1;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

pub fn start(step_ms: u64, em: Emitter, opts: StartOpts) -> Handle {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    let alive = Arc::new(AtomicBool::new(true));
    let alive2 = alive.clone();
    let shared = Arc::new(Shared { pending: Mutex::new(HashMap::new()), questions: Mutex::new(HashMap::new()), cancelled: AtomicBool::new(false) });
    let session_id = opts.resume_session_id.clone().unwrap_or_else(|| format!("mock-{:08x}", rand_u32()));

    tokio::spawn(async move {
        let mut script = Script {
            em: em.clone(),
            shared: shared.clone(),
            step: Duration::from_millis(step_ms),
            cwd: opts.cwd.clone(),
            context: 1200,
            tool: 0,
        };
        let mut turns = 0u64;
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Send(text, _) => {
                    // A resumed session the engine no longer knows: exit before init, like claude --resume.
                    if turns == 0 && opts.resume_session_id.as_deref().is_some_and(|s| s.contains("expired")) {
                        alive2.store(false, Ordering::SeqCst);
                        em.emit(EngineEvent::Error { message: "No conversation found with that session ID (mock)".into() });
                        em.emit(EngineEvent::Exit { code: Some(1) });
                        return;
                    }
                    if turns == 0 {
                        em.emit(EngineEvent::Init { session_id: session_id.clone(), model: Some(opts.model.clone()) });
                    }
                    turns += 1;
                    shared.cancelled.store(false, Ordering::SeqCst);
                    let started = Instant::now();
                    let reason = {
                    let fut = script.run(text, turns - 1, &opts.model);
                    tokio::pin!(fut);
                    loop {
                        tokio::select! {
                            biased;
                            r = &mut fut => break r,
                            cmd = rx.recv() => match cmd {
                                Some(Cmd::Interrupt) => {
                                    shared.cancelled.store(true, Ordering::SeqCst);
                                    cancel_pending(&shared, &em);
                                    // let the script observe the flag and unwind
                                }
                                Some(Cmd::Permission { id, allow, message, .. }) => {
                                    if let Some(tx) = shared.pending.lock().remove(&id) {
                                        let _ = tx.send((allow, message));
                                    }
                                }
                                Some(Cmd::End) | None => {
                                    shared.cancelled.store(true, Ordering::SeqCst);
                                    cancel_pending(&shared, &em);
                                    alive2.store(false, Ordering::SeqCst);
                                    em.emit(EngineEvent::Exit { code: Some(0) });
                                    return;
                                }
                                Some(Cmd::Answer { id, answers }) => {
                                    if let Some(tx) = shared.questions.lock().remove(&id) {
                                        let _ = tx.send(Some(answers));
                                    }
                                }
                                Some(Cmd::Send(..)) | Some(Cmd::Raw(_)) => {}
                            }
                        }
                    }
                    };
                    let cost = 0.0004 * turns as f64;
                    em.emit(EngineEvent::Usage { context: Some(script.context), window: Some(200_000), input: None, output: None, cost: Some(cost) });
                    em.emit(EngineEvent::Stop { reason, cost: Some(cost), duration_ms: Some(started.elapsed().as_millis() as u64) });
                }
                Cmd::Interrupt => {}
                Cmd::Permission { .. } => {}
                Cmd::Answer { .. } => {}
                Cmd::Raw(_) => {}
                Cmd::End => {
                    alive2.store(false, Ordering::SeqCst);
                    em.emit(EngineEvent::Exit { code: Some(0) });
                    return;
                }
            }
        }
        alive2.store(false, Ordering::SeqCst);
    });
    Handle::new(tx, alive, None)
}

fn cancel_pending(shared: &Shared, em: &Emitter) {
    let questions: Vec<(String, oneshot::Sender<Option<Value>>)> = shared.questions.lock().drain().collect();
    for (id, tx) in questions {
        em.emit(EngineEvent::PermissionCancel { id });
        let _ = tx.send(None);
    }
    let pending: Vec<(String, oneshot::Sender<(bool, Option<String>)>)> = shared.pending.lock().drain().collect();
    for (id, tx) in pending {
        em.emit(EngineEvent::PermissionCancel { id });
        let _ = tx.send((false, None));
    }
}

fn rand_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let h = std::collections::hash_map::RandomState::new().build_hasher();
    (h.finish() & 0xffff_ffff) as u32
}
