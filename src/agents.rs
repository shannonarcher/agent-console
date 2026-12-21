//! The agent manager: one actor task that owns the tree, the live engine handles,
//! the transcript store and the broadcast channel. Engine events and client ops
//! are processed in order on this task; nothing else touches the state, so there
//! are no locks on the hot path.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::approvals::{decide, describe_tool, infer_kind, Decision, ToolRequest};
use crate::config::Config;
use crate::context;
use crate::engines::{Emitter, EngineEvent, Envelope, Handle, Registry, StartOpts, ToolStatus};
use crate::metrics::Metrics;
use crate::protocol::{now_ms, now_ms_f64, ClientOp, ThemeSettings, TreeNode, Usage};
use crate::store::Store;

mod choice;
mod cleanup;
mod codexlogin;
mod compact;
mod delegate;
mod factflow;
mod prflow;
mod layout;
mod knowledgeflow;
mod profile;
mod projects;
mod quota;
mod recovery;
mod queue;
mod runs;
mod skillflow;
mod spawn;
mod standingflow;
mod taskflow;
mod tools;
mod updates;

pub use crate::bus::Client;
use crate::bus::Bus;
use crate::ipc::OutFrame;

pub enum ManagerMsg {
    /// A web server attached; it gets every broadcast frame from now on.
    Connect { tx: mpsc::UnboundedSender<OutFrame>, reply: oneshot::Sender<u32> },
    Disconnect(u32),
    Hello(Client),
    /// A browser reconnected: replay the broadcast frames after `since` to it.
    Attach { client: Client, since: u64 },
    /// `request_id`: a script's tag for the op, echoed in the `created` / `saved` / `ok` /
    /// `error` reply (see PROGRESS.md, "Websocket ops for scripts").
    Op { client: Client, op: ClientOp, request_id: Option<Value> },
    Metrics(oneshot::Sender<Value>),
    Shutdown(oneshot::Sender<()>),
    /// The HTTP front learned its address; agents started from now on get the console MCP server.
    McpEndpoint { url: String, token: String },
    /// A tool call from the MCP endpoint. `caller` is the node whose agent made it, if any.
    Mcp { caller: Option<String>, tool: String, args: Value, reply: oneshot::Sender<Result<Value, String>> },
}

struct PendingApproval {
    seq: u64,
    name: String,
    title: String,
    tool_kind: String,
    input: Value,
    /// On the hard-deny list: only the user may allow it, never a bot.
    hard: bool,
    /// A question for the user (answered with `answer`, never by approval rules).
    question: bool,
    /// The running tool_call this card stands for: hidden while the card is open, so the
    /// command shows once, in the card.
    tool_seq: Option<u64>,
    /// When the card opened (a routine run waiting too long on one is stopped).
    since: Instant,
    since_ms: u64,
}

#[derive(Default)]
struct Runtime {
    handle: Option<Handle>,
    generation: u64,
    turn: bool,
    turn_started: Option<Instant>,
    first_token_seen: bool,
    first_frame_seen: bool,
    subagents: HashMap<String, String>,
    tools: HashMap<String, (String, u64)>,
    approvals: HashMap<String, PendingApproval>,
    idle_deadline: Option<Instant>,
    live_index: u64,
    /// The working context (profile for engines without a system-prompt flag, latest
    /// summary, recent turns) sent ahead of the first message of a new engine session.
    /// With the compaction number it was built from.
    preamble: Option<(String, u64)>,
    /// The compaction number of the working context sent to this process, until the
    /// engine names its session (then it becomes the node's context_mark).
    ctx_pending: Option<u64>,
    /// A compaction asked for during a turn: runs when the turn ends.
    compact_requested: bool,
    /// A compaction whose summary a model is writing.
    compacting: Option<compact::CompactJob>,
    /// A compaction whose summary is ready, applied when the turn in flight ends.
    compact_ready: Option<compact::ReadyCompaction>,
    /// The process was started with --resume and has not confirmed the session yet.
    resumed: bool,
    got_init: bool,
    /// The text of the current turn, to resend if the engine could not resume its session.
    last_send: Option<(String, Vec<crate::server::uploads::Image>)>,
    report_only: bool,
    unsafe_tools: HashSet<String>,
    /// The current turn was interrupted (by the user or a parent): it does not report up.
    interrupted: bool,
    /// Why the console stopped this routine run's turn (its run is marked failed with it).
    stop_reason: Option<String>,
    /// The user clicked Stop on the current turn.
    user_stop: bool,
    /// The engine process's own running cost (it starts at 0 with every process).
    cost_seen: f64,
    /// Hash of the memory text this engine session was given (system prompt or an update).
    memory_seen: Option<u64>,
    /// Hash of the profile prompt this engine session was given (at start or as an update).
    profile_seen: Option<u64>,
    /// The role in the live engine's instructions. It can change mid-turn.
    coordinator_at_start: Option<delegate::Coordinator>,
}

/// A transcript nobody read or wrote for this long leaves memory (unless its agent runs).
const TRANSCRIPT_IDLE_SECS: u64 = 600;

/// Work done off the actor, applied on it (see `job_tx`).
type Job = Box<dyn FnOnce(&mut Manager) + Send>;

pub struct Manager {
    store: Store,
    rt: HashMap<String, Runtime>,
    bus: Bus,
    engine_tx: mpsc::UnboundedSender<Envelope>,
    engine_rx: mpsc::UnboundedReceiver<Envelope>,
    /// New agents whose folder is being prepared off the actor (see spawn.rs).
    spawn_tx: mpsc::UnboundedSender<spawn::SpawnDone>,
    spawn_rx: mpsc::UnboundedReceiver<spawn::SpawnDone>,
    /// Folders chosen for in-flight spawns (workdir::key), so two cannot claim one.
    reserved: HashSet<String>,
    spawning: usize,
    /// Tasks: one per delegation, plus the ones agents make for their own work (tasks.rs).
    tasks: crate::tasks::Tasks,
    /// Typed memory facts shared by every agent and harness (facts.rs, agents/factflow.rs).
    facts: crate::facts::Facts,
    /// The learning system: project knowledge, libraries, proposals (knowledge.rs, agents/knowledgeflow.rs),
    /// and where each delegated child stands with its end-of-task write-up.
    knowledge: crate::knowledge::Knowledge,
    writeups: HashMap<String, knowledgeflow::Writeup>,
    /// Routines (routines.rs, agents/runs.rs), when due ones were last checked, whether the
    /// startup catch-up has run, and when the manager started.
    routines: crate::routines::Routines,
    routine_check: Instant,
    /// The last memory housekeeping (B24).
    housekept: Instant,
    /// (routine, agent): an "any" message routine that already fired on the user's message
    /// of this exchange, so the agent's reply to it does not fire it again (B32).
    fired_on_user: HashSet<(String, String)>,
    /// Default minutes a routine run's card may wait (config; a routine can set its own).
    routine_card_timeout_mins: f64,
    watch_minute_ms: u64,
    routines_ready: bool,
    started: Instant,
    /// The shared skills library (skills.rs, agents/skillflow.rs).
    skills: crate::skills::Skills,
    /// Draft-PR close-outs (closeout.rs, agents/prflow.rs): the gh binary, agents with one
    /// running, and when review tasks were last checked against GitHub.
    gh_bin: String,
    closing: HashSet<String>,
    pr_check: u64,
    pr_poll_ms: u64,
    /// Work finished off the actor (a close-out, a PR check), applied on it.
    job_tx: mpsc::UnboundedSender<Job>,
    job_rx: mpsc::UnboundedReceiver<Job>,
    /// Update channels and self-update (updater.rs, agents/updates.rs).
    upd: updates::UpdState,
    /// Cleaning up finished children (agents/cleanup.rs): an auto pass in flight, when the
    /// last one ran, and how often.
    cleanup_busy: bool,
    cleanup_tick: Instant,
    cleanup_every: u64,
    /// Outbound notifications (notify.rs), and when each agent last sent a "needs you" one.
    notify: crate::notify::NotifySettings,
    notified: HashMap<String, Instant>,
    /// Engine health (health.rs): the latest check per engine, checks in flight, when the
    /// last round started, and the problems already noted in the main chat.
    health: Vec<crate::health::EngineHealth>,
    health_pending: usize,
    quota: quota::Cache,
    agy_quota: quota::Cache,
    gateway_refresh: bool,
    /// The Codex sign-in under way or last finished (codexlogin.rs), and how to cancel it.
    codex_login: Value,
    codex_login_cancel: Option<oneshot::Sender<()>>,
    health_at: Option<Instant>,
    health_mins: u64,
    health_noted: HashSet<String>,
    registry: Registry,
    theme: ThemeSettings,
    default_cwd: String,
    projects: projects::Projects,
    idle_minutes: u64,
    history_page: usize,
    metrics: Metrics,
    agent_count: Arc<AtomicUsize>,
    state_dir: PathBuf,
    mcp: Option<(String, String)>,
    mcp_max_agents: usize,
    mcp_max_depth: usize,
    /// The FTS5 history index (history.rs).
    history: crate::history::History,
    /// Latest compaction per agent, read from `<id>.compactions.jsonl` once.
    compactions: HashMap<String, Option<crate::context::Compaction>>,
    compact_pct: u64,
    hard_pct: u64,
    compact_model: Option<String>,
    compact_timeout_secs: u64,
    /// Finished summary calls (compact.rs), and a counter that tells them apart.
    compact_tx: mpsc::UnboundedSender<compact::CompactDone>,
    compact_rx: mpsc::UnboundedReceiver<compact::CompactDone>,
    /// Finished poll commands of poll routines (runs.rs), and the routines polling now.
    health_tx: mpsc::UnboundedSender<crate::health::EngineHealth>,
    health_rx: mpsc::UnboundedReceiver<crate::health::EngineHealth>,
    poll_tx: mpsc::UnboundedSender<runs::PollDone>,
    poll_rx: mpsc::UnboundedReceiver<runs::PollDone>,
    polling: std::collections::HashSet<String>,
    compact_token: u64,
    /// Standing docs pinned to each agent (standing.rs), and their action runs (agents/standingflow.rs).
    docs: crate::standing::Docs,
    doc_runs: standingflow::DocRuns,
}

impl Manager {
    pub fn new(cfg: &Config, agent_count: Arc<AtomicUsize>) -> Manager {
        let store = Store::open(&cfg.state_dir);
        let upgrading = store.tree.upgrade.is_some();
        let mut theme = store.load_theme();
        choice::repair_saved_pairs(&mut theme);
        let codex_overrides: HashMap<String, String> = store.tree.nodes.iter().filter_map(|n| n.codex_perms.clone().map(|m| (n.id.clone(), m))).collect();
        let (engine_tx, engine_rx) = mpsc::unbounded_channel();
        let (spawn_tx, spawn_rx) = mpsc::unbounded_channel();
        let (compact_tx, compact_rx) = mpsc::unbounded_channel();
        let (poll_tx, poll_rx) = mpsc::unbounded_channel();
        let (health_tx, health_rx) = mpsc::unbounded_channel();
        let (job_tx, job_rx) = mpsc::unbounded_channel();
        agent_count.store(store.tree.nodes.len(), Ordering::Relaxed);
        // agents idle before a restart stay idle until their idle time is up, as if their
        // process had lived on (B28)
        let idle_deadline = (cfg.idle_minutes > 0).then(|| Instant::now() + Duration::from_secs(cfg.idle_minutes * 60));
        let rt = store.tree.nodes.iter().filter(|n| n.status == "idle").map(|n| (n.id.clone(), Runtime { idle_deadline, ..Runtime::default() })).collect();
        Manager {
            store,
            rt,
            bus: Bus::default(),
            engine_tx,
            engine_rx,
            spawn_tx,
            spawn_rx,
            reserved: HashSet::new(),
            spawning: 0,
            tasks: {
                let mut t = crate::tasks::Tasks::open_for_start(&cfg.state_dir, upgrading);
                if t.prune(now_ms()) {
                    t.save();
                }
                t
            },
            facts: crate::facts::Facts::open(&cfg.state_dir),
            knowledge: crate::knowledge::Knowledge::open(&cfg.state_dir),
            writeups: HashMap::new(),
            routines: crate::routines::Routines::open_for_start(&cfg.state_dir, upgrading),
            routine_check: Instant::now(),
            housekept: Instant::now(),
            fired_on_user: HashSet::new(),
            routine_card_timeout_mins: cfg.routine_card_timeout_mins,
            watch_minute_ms: cfg.watch_minute_ms,
            routines_ready: false,
            started: Instant::now(),
            skills: crate::skills::Skills::open(&cfg.state_dir),
            gh_bin: cfg.gh_bin.clone(),
            closing: HashSet::new(),
            // the first look at open PRs comes a minute after start (sooner with a short poll)
            pr_check: now_ms().saturating_sub(cfg.pr_poll_secs.saturating_sub(60).max(cfg.pr_poll_secs / 2) * 1000),
            pr_poll_ms: cfg.pr_poll_secs * 1000,
            job_tx,
            job_rx,
            upd: updates::UpdState::new(cfg),
            cleanup_busy: false,
            cleanup_tick: Instant::now(),
            cleanup_every: cfg.auto_archive_tick_secs,
            notify: crate::notify::NotifySettings::load(&cfg.state_dir),
            notified: HashMap::new(),
            health: vec![],
            health_pending: 0,
            quota: quota::Cache::default(),
            agy_quota: quota::Cache::default(),
            gateway_refresh: false,
            codex_login: json!({"state": "idle"}),
            codex_login_cancel: None,
            health_at: None,
            health_mins: cfg.health_check_mins,
            health_noted: std::fs::read_to_string(cfg.state_dir.join("health").join("noted.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
            registry: Registry {
                enabled: cfg.engines.clone(),
                claude_bin: cfg.claude_bin.clone(),
                agy: crate::engines::antigravity::Catalog::new(cfg.agy_bin.clone()),
                grok_bin: cfg.grok_bin.clone(),
                omp_bin: cfg.omp_bin.clone(),
                codex_bin: cfg.codex_bin.clone(),
                state_dir: cfg.state_dir.clone(),
                mock_step_ms: cfg.mock_step_ms,
                codex_policy: {
                    let p = crate::engines::CodexPolicy::default();
                    p.set_default(theme.codex_bypass);
                    p.set_overrides(codex_overrides);
                    Arc::new(p)
                },
            },
            theme,
            default_cwd: cfg.default_cwd.clone(),
            projects: projects::Projects::load(&cfg.state_dir, cfg.projects_dir.clone()),
            idle_minutes: cfg.idle_minutes,
            history_page: cfg.history_page,
            metrics: Metrics::default(),
            agent_count,
            state_dir: cfg.state_dir.clone(),
            mcp: None,
            mcp_max_agents: cfg.mcp_max_agents,
            mcp_max_depth: cfg.mcp_max_depth,
            history: crate::history::History::open(&cfg.state_dir),
            compactions: HashMap::new(),
            compact_pct: cfg.compact_pct,
            hard_pct: cfg.hard_pct.max(cfg.compact_pct),
            compact_model: cfg.compact_model.clone(),
            compact_timeout_secs: cfg.compact_timeout_secs,
            compact_tx,
            compact_rx,
            health_tx,
            health_rx,
            poll_tx,
            poll_rx,
            polling: Default::default(),
            compact_token: 0,
            docs: crate::standing::Docs::open(&cfg.state_dir),
            doc_runs: Default::default(),
        }
    }

    /// Test hook: wait until the history index has processed everything sent so far.
    pub fn history(&self) -> crate::history::History {
        self.history.clone()
    }

    pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<ManagerMsg>) {
        if self.registry.has("antigravity") {
            self.refresh_agy(None);
        }
        // A fresh connection discards broadcasts through its attach sequence. If the
        // catalog changed after its initial hello, send the updated snapshot directly.
        let mut awaiting_catalog = HashSet::new();
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        let mut quota_tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                biased;
                Some(env) = self.engine_rx.recv(), if self.store.tree.upgrade.is_none() => {
                    let t = Instant::now();
                    self.on_engine_event(env);
                    self.metrics.event.add(t.elapsed().as_secs_f64() * 1000.0);
                }
                Some(done) = self.spawn_rx.recv() => self.finish_spawn(done),
                Some(job) = self.job_rx.recv(), if self.store.tree.upgrade.is_none() => job(&mut self),
                Some(done) = self.compact_rx.recv() => self.finish_compact(done),
                Some(done) = self.poll_rx.recv(), if self.store.tree.upgrade.is_none() => self.finish_poll(done),
                Some(h) = self.health_rx.recv() => self.finish_health(h),
                msg = rx.recv() => match msg {
                    Some(ManagerMsg::Connect { tx, reply }) => { let _ = reply.send(self.bus.connect(tx)); }
                    Some(ManagerMsg::Disconnect(id)) => self.bus.disconnect(id),
                    Some(ManagerMsg::Hello(c)) => {
                        if self.registry.agy.refreshing {
                            awaiting_catalog.insert(c.id);
                        }
                        c.send(&self.hello());
                    }
                    Some(ManagerMsg::Attach { client, since }) => {
                        if awaiting_catalog.remove(&client.id) && since == 0 && !self.registry.agy.refreshing {
                            client.send(&self.hello());
                        }
                        if !self.bus.replay(&client, since) {
                            client.resync();
                        }
                        // Everything up to this sequence was replayed (or refreshed); the web
                        // server releases buffered live frames after it.
                        client.send_bytes(bytes::Bytes::from(format!("{{\"type\":\"attached\",\"s\":{}}}", self.bus.seq())));
                    }
                    Some(ManagerMsg::Op { client, op, request_id }) => {
                        // spawn and routine_save answer with the new id themselves
                        let ack = request_id.is_some() && !matches!(op, ClientOp::Spawn { .. } | ClientOp::RoutineSave { .. });
                        match self.on_op(&client, op, request_id.clone()) {
                            Err(e) => {
                                client.send(&json!({"type": "toast", "level": "error", "text": e}));
                                if let Some(rid) = request_id {
                                    client.send(&json!({"type": "error", "request_id": rid, "text": e}));
                                }
                            }
                            Ok(()) if ack => client.send(&json!({"type": "ok", "request_id": request_id})),
                            Ok(()) => {}
                        }
                    }
                    Some(ManagerMsg::Metrics(reply)) => { let _ = reply.send(self.metrics.to_json()); }
                    Some(ManagerMsg::McpEndpoint { url, token }) => {
                        let first = self.mcp.is_none();
                        self.mcp = Some((url, token));
                        if first && self.store.tree.upgrade.is_none() {
                            self.recover_work();
                            self.deliver_waiting_reports();
                        }
                    }
                    Some(ManagerMsg::Mcp { caller, tool, args, reply }) => {
                        if self.store.tree.upgrade.is_some() {
                            let _ = reply.send(Err("Upgrade in progress".into()));
                        } else if tool == "set_projects_dir" {
                            self.set_projects_dir(caller.as_deref(), args, reply);
                        } else if tool == "spawn_agent" {
                            // answered when the new agent's folder is ready
                            self.mcp_spawn(caller.as_deref(), &args, reply);
                        } else if tool == "delegate" {
                            self.mcp_delegate(caller.as_deref(), &args, reply);
                        } else if tool == "archive_finished" {
                            // answered when the git checks are done
                            self.mcp_archive_finished(caller.as_deref(), &args, reply);
                        } else if tool == "open_draft_pr" {
                            // answered when the close-out is done
                            self.mcp_open_draft_pr(caller.as_deref(), &args, reply);
                        } else if tool == "history_search" {
                            // answered by the index thread
                            self.mcp_history_search(caller.as_deref(), &args, reply);
                        } else {
                            let _ = reply.send(self.mcp_call(caller.as_deref(), &tool, &args));
                        }
                    }
                    Some(ManagerMsg::Shutdown(reply)) => {
                        self.shutdown();
                        let _ = reply.send(());
                        return;
                    }
                    None => { self.shutdown(); return; }
                },
                _ = quota_tick.tick(), if self.store.tree.upgrade.is_none() => self.tick_quota(),
                _ = tick.tick() => {
                    if self.store.tree.upgrade.is_some() {
                        self.tick_recovery();
                        continue;
                    }
                    self.store.flush_tree();
                    self.flush_doc_runs();
                    self.idle_sweep();
                    self.tick_routines();
                    self.tick_knowledge();
                    self.tick_health();
                    self.tick_prs();
                    self.tick_cleanup();
                    self.housekeep();
                    self.tick_health();
                    self.tick_updates();
                }
            }
        }
    }

    // ---- broadcast helpers ----
    fn emit(&mut self, v: Value) {
        self.bus.emit(v);
    }

    fn hello(&self) -> Value {
        json!({
            "type": "hello",
            "upgrade": self.update_json(),
            "tree": self.tree_json(),
            "theme": self.theme,
            "engines": self.registry.infos(),
            "cwd": self.default_cwd,
            "projects": self.projects.info(),
            "routines": self.routines_json(),
            "tasks": self.tasks_json(),
            "notify": self.notify.public_json(),
            "health": self.health,
            "skills": self.skills_json(),
            "layout": self.store.tree.layout,
            "notify": self.notify.public_json(),
            "health": self.health,
            "codex_login": self.codex_login,
            "codex_usage": self.quota.snapshot,
            "antigravity_usage": self.agy_quota.snapshot,
            "docs": self.docs_json(),
            "doc_runs": self.doc_runs_json(),
        })
    }

    /// Engine checks are due on start (after a few seconds) and then every HEALTH_CHECK_MINUTES.
    fn tick_health(&mut self) {
        if self.health_mins == 0 || self.health_pending > 0 {
            return;
        }
        let due = match self.health_at {
            None => self.started.elapsed() >= Duration::from_secs(3),
            Some(t) => t.elapsed() >= Duration::from_secs(self.health_mins * 60),
        };
        if due {
            self.start_health(self.health_at.is_some());
        }
    }

    /// Checks every enabled engine CLI off the actor; each result arrives on its own.
    fn start_health(&mut self, refresh_models: bool) {
        if self.health_pending > 0 {
            return;
        }
        self.health_at = Some(Instant::now());
        if refresh_models && self.registry.has("antigravity") && !self.registry.agy.refreshing {
            self.refresh_agy(None);
        }
        let dir = self.state_dir.join("health");
        for engine in ["claude", "codex", "grok", "omp"].into_iter().filter(|e| self.registry.has(e)) {
            let bin = match engine {
                "claude" => crate::engines::claude::find_claude(self.registry.claude_bin.as_deref()),
                "omp" => crate::engines::omp::find_omp(self.registry.omp_bin.as_deref()),
                "codex" => crate::engines::codex::find_codex(self.registry.codex_bin.as_deref()),
                _ => crate::engines::grok::find_grok(self.registry.grok_bin.as_deref()),
            };
            self.health_pending += 1;
            let (tx, dir) = (self.health_tx.clone(), dir.clone());
            tokio::spawn(async move {
                let _ = tx.send(crate::health::check(engine, bin, dir).await);
            });
        }
    }

    // Keep the CLI off the manager loop, even during initial catalog discovery.
    fn refresh_agy(&mut self, client: Option<Client>) {
        self.registry.agy.refreshing = true;
        self.health_pending += 1;
        let bin = self.registry.agy.bin.clone();
        let dir = self.state_dir.join("health");
        let tx = self.job_tx.clone();
        tokio::spawn(async move {
            let result = crate::engines::antigravity::discover(&bin, &dir).await;
            let _ = tx.send(Box::new(move |manager| {
                let health = manager.registry.agy.finish(result);
                if let Some(client) = client {
                    let level = if health.error.is_some() { "error" } else { "info" };
                    client.send(&json!({"type":"toast", "level":level, "text":health.error.as_ref().or(health.note.as_ref())}));
                }
                manager.finish_health(health);
                manager.emit(manager.hello());
            }));
        });
    }

    /// A check finished: shown in Settings; anything new that needs a sign-in is noted
    /// once in the main chat (and notified, when notifications are on).
    fn finish_health(&mut self, h: crate::health::EngineHealth) {
        self.health_pending = self.health_pending.saturating_sub(1);
        let problems = h.problems(now_ms());
        let engine = h.engine.clone();
        self.health.retain(|x| x.engine != engine);
        self.health.push(h);
        self.health.sort_by(|a, b| a.engine.cmp(&b.engine));
        // Problems show in Settings > Engines, never in an agent's chat (B35). New ones (not
        // noted before, across restarts too) make at most one notification; a problem that
        // went away may be notified again if it comes back.
        let prefix = format!("{engine}:");
        let before = self.health_noted.clone();
        self.health_noted.retain(|k| !k.starts_with(&prefix) || problems.iter().any(|p| *k == format!("{prefix}{p}")));
        let fresh: Vec<String> = problems.into_iter().filter(|p| self.health_noted.insert(format!("{prefix}{p}"))).collect();
        if !fresh.is_empty() && self.notify.needs_you {
            let label = crate::engines::Registry::label(&engine);
            let main = self.store.tree.nodes.iter().find(|n| n.main && !n.archived).map(|n| n.id.clone());
            self.notify("needs_you", format!("{label} needs you"), fresh.join("; "), main.as_deref());
        }
        if self.health_noted != before {
            let dir = self.state_dir.join("health");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("noted.json"), json!(self.health_noted).to_string());
        }
        let v = json!({"type": "health", "engines": self.health});
        self.emit(v);
    }

    /// Sends a notification about `agent` on the channels that are on (links open its chat).
    pub(crate) fn notify(&self, kind: &'static str, title: String, text: String, agent: Option<&str>) {
        if !self.notify.active() {
            return;
        }
        let base = self.hooks_base();
        let link = match agent {
            Some(a) if !base.is_empty() => format!("{base}/?chat={a}"),
            _ => base,
        };
        crate::notify::send(&self.notify, crate::notify::Note { kind, title, text, agent: agent.map(String::from), link });
    }

    /// An agent waits for the user (an approval or a question): at most one notification
    /// per agent every few minutes. A routine run's card names the routine.
    fn notify_needs_you(&mut self, id: &str, what: &str) {
        if !self.notify.active() || !self.notify.needs_you {
            return;
        }
        if self.notified.get(id).is_some_and(|t| t.elapsed() < Duration::from_secs(180)) {
            return;
        }
        self.notified.insert(id.to_string(), Instant::now());
        let title = match self.routine_run_of(id).and_then(|(_, run)| self.routines.get(run.split('#').next().unwrap_or("")).map(|r| r.name.clone())) {
            Some(name) => format!("Routine \"{name}\" needs you"),
            None => format!("\"{}\" needs you", self.store.get(id).map(|n| n.title.clone()).unwrap_or_else(|| id.to_string())),
        };
        self.notify("needs_you", title, what.to_string(), Some(id));
    }

    /// The tree the browsers see: every agent but the ended runs of routines, which pile up
    /// (B25); a browser asks for one of those with `node_get`.
    fn tree_json(&self) -> Value {
        json!(self.store.tree.nodes.iter().filter(|n| !(n.archived && n.routine.is_some())).map(node_for_browser).collect::<Vec<_>>())
    }

    /// The whole tree; the sidebar layout follows when the change moved, added or removed
    /// a top-level agent.
    fn emit_tree(&mut self) {
        self.emit(json!({"type": "tree", "tree": self.tree_json(), "last_agent": self.theme.last_agent}));
        if self.store.normalize_layout() {
            self.emit_layout();
        }
    }

    fn emit_node(&mut self, id: &str) {
        if let Some(n) = self.store.get(id) {
            let v = json!({"type": "node", "node": node_for_browser(n)});
            self.emit(v);
        }
    }

    fn set_status(&mut self, id: &str, status: &str) {
        let changed = match self.store.get_mut(id) {
            Some(n) if n.status != status => {
                n.status = status.into();
                n.updated = now_ms();
                true
            }
            _ => false,
        };
        if changed {
            self.emit_node(id);
        }
    }

    fn touch(&mut self, id: &str) {
        if let Some(n) = self.store.get_mut(id) {
            n.updated = now_ms();
        }
        self.emit_node(id);
    }

    fn record(&mut self, node: &str, ev: Value) -> Value {
        // Broadcast first, persist second: the browser should never wait for the disk.
        let stored = self.store.append_prepare(node, ev);
        self.emit(json!({"type": "event", "node": node, "event": stored}));
        self.store.append_commit(node, &stored);
        // the index thread picks it up after the line is on disk
        self.history.put(node, &stored);
        stored
    }

    fn update(&mut self, node: &str, seq: u64, changes: Map<String, Value>) {
        if let Some(ev) = self.store.patch(node, seq, changes) {
            self.emit(json!({"type": "update", "node": node, "event": ev}));
            self.history.put(node, &ev);
        }
    }

    // ---- client ops ----
    fn on_op(&mut self, client: &Client, op: ClientOp, request_id: Option<Value>) -> Result<(), String> {
        if self.store.tree.upgrade.is_some() && !matches!(op, ClientOp::Open { .. } | ClientOp::NodeGet { .. } | ClientOp::UpdateGet) {
            return Err("Upgrade in progress. Wait for the console to reconnect.".into());
        }
        match op {
            ClientOp::Spawn { workspace, parent, engine, model, effort, title, cwd, mode, prompt, profile, main, git_init, section } => {
                if let Some(p) = &profile {
                    Self::valid_profile(p)?;
                }
                if main && parent.is_some() {
                    return Err("only a top-level agent can be the main bot".into());
                }
                let section = section.filter(|_| parent.is_none());
                if let Some(s) = &section && !self.store.tree.layout.section(s).is_some_and(|s| s.workspace == workspace) {
                    return Err("Project unavailable in this workspace".into());
                }
                let reply = spawn::SpawnReply::Ui { workspace, client: client.clone(), prompt, main, request_id, section };
                self.begin_spawn(parent, &engine, model, effort, title, cwd, git_init.unwrap_or(true), mode, None, profile, reply);
            }
            ClientOp::HistorySearch { node, query } => {
                self.store.known(&node).then_some(()).ok_or("no such agent")?;
                let c = client.clone();
                // the query is echoed back: a key searched for is masked there too (B33)
                let q = crate::redact::mask(&query).into_owned();
                let n = node.clone();
                let req = crate::history::SearchReq { nodes: vec![node], query, limit: 50, after: None, before: None };
                self.history.search(
                    req,
                    Box::new(move |r| match r {
                        Ok(v) => c.send(&json!({"type": "history_hits", "node": n, "query": q, "hits": v["hits"]})),
                        Err(e) => c.send(&json!({"type": "toast", "level": "error", "text": e})),
                    }),
                );
            }
            ClientOp::Compact { node } => {
                let r = self.request_compact(&node)?;
                if r.get("scheduled").is_some() {
                    client.send(&json!({"type": "toast", "level": "info", "text": "compacts when the current turn ends"}));
                }
            }
            op @ (ClientOp::ProfileSave { .. }
            | ClientOp::MemoryGet { .. }
            | ClientOp::MemorySave { .. }) => self.profile_op(client, op)?,
            op @ (ClientOp::FactsList { .. } | ClientOp::FactSave { .. } | ClientOp::FactForget { .. }) => self.fact_op(client, op)?,
            op @ (ClientOp::KnowledgeGet { .. }
            | ClientOp::ProposalDecide { .. }
            | ClientOp::KnowledgeSave { .. }
            | ClientOp::LibraryDocSave { .. }
            | ClientOp::LibraryCreate { .. }
            | ClientOp::LearningSet { .. }
            | ClientOp::DreamingSet { .. }
            | ClientOp::DreamNow { .. }) => self.knowledge_op(client, op)?,
            ClientOp::TaskAdd { workspace, title, due } => self.user_task_add(&title, due.as_deref(), workspace)?,
            op @ (ClientOp::RoutineSave { .. } | ClientOp::RoutineToggle { .. } | ClientOp::RoutineDelete { .. } | ClientOp::RoutineRun { .. } | ClientOp::RoutineRuns { .. }) => self.routine_op(client, op, request_id)?,
            ClientOp::NodeGet { node } => {
                let n = self.store.get(&node).ok_or("no such agent")?;
                client.send(&json!({"type": "node", "node": node_for_browser(n)}));
            }
            op @ (ClientOp::SkillGet { .. } | ClientOp::SkillSave { .. } | ClientOp::SkillDelete { .. }) => self.skill_op(client, op)?,
            op @ (ClientOp::UpdateGet | ClientOp::UpdateSettings { .. } | ClientOp::UpdateCheck | ClientOp::UpdateInstall { .. } | ClientOp::UpdateRestart { .. } | ClientOp::UpdateCancel) => self.update_op(client, op)?,
            op @ (ClientOp::CleanupPreview | ClientOp::CleanupApply { .. } | ClientOp::ArchiveDone { .. }) => self.cleanup_op(client, op)?,
            op @ (ClientOp::WorkspaceMove { .. }
            | ClientOp::SectionCreate { .. }
            | ClientOp::SectionRename { .. }
            | ClientOp::SectionCollapse { .. }
            | ClientOp::SectionDelete { .. }
            | ClientOp::SectionMove { .. }
            | ClientOp::ProjectMerge { .. }
            | ClientOp::ProjectMove { .. }
            | ClientOp::AgentMove { .. }) => self.layout_op(op)?,
            op @ (ClientOp::DocSave { .. } | ClientOp::DocRun { .. } | ClientOp::DocStop { .. }) => self.doc_op(client, op)?,
            ClientOp::Redirect { node, brief } => {
                let brief = brief.trim().to_string();
                if brief.is_empty() {
                    return Err("say what to change".into());
                }
                self.redirect(None, &node, &brief)?;
            }
            ClientOp::Send { node, text } => {
                self.send(&node, text.clone())?;
                self.note_step_in(&node, &format!("wrote: \"{}\"", excerpt(&text)));
            }
            ClientOp::SendNow { node } => self.send_now(&node)?,
            ClientOp::SetMain { node, main } => self.set_main(&node, main)?,
            ClientOp::QueueAction { node, revision, index, action } => {
                self.queue_action(&node, Some(&revision), index, action)?;
            }
            ClientOp::Unqueue { node, index } => {
                self.queue_action(&node, None, index, crate::protocol::QueueAction::Remove)?;
            }
            ClientOp::Open { node, before, after, from } => {
                let t = Instant::now();
                let (events, has_more) = self.store.page_from(&node, self.history_page, before, after, from);
                let mut msg = json!({"type": "history", "node": node, "events": events, "hasMore": has_more});
                if let Some(b) = before {
                    msg["before"] = json!(b);
                }
                if let Some(a) = after {
                    msg["after"] = json!(a);
                }
                client.send(&msg);
                self.metrics.open.add(t.elapsed().as_secs_f64() * 1000.0);
            }
            ClientOp::Approve { node, id, decision, message } => self.approve(&node, &id, &decision, message)?,
            ClientOp::Answer { node, id, answers } => self.answer(&node, &id, answers, "user")?,
            ClientOp::Interrupt { node } => {
                if self.rt.get(&node).map(|r| r.turn).unwrap_or(false) {
                    self.note_step_in(&node, "interrupted its turn");
                    if let Some(r) = self.rt.get_mut(&node) {
                        r.user_stop = true;
                    }
                }
                self.interrupt(&node);
            }
            ClientOp::End { node } => {
                if self.alive(&node) {
                    self.note_step_in(&node, "ended it");
                }
                self.end(&node, "ended");
                self.task_ended(&node, "ended by the user");
            }
            ClientOp::TaskClose { id } => {
                let t = self.tasks.get(&id).cloned().ok_or("no such task")?;
                if t.is_user() {
                    // the user's own to-do: closing it checks it off
                    if crate::tasks::is_live(&t.status) {
                        self.move_task(&id, "done", "checked off by the user");
                    }
                } else if crate::tasks::is_live(&t.status) {
                    self.move_task(&id, "stopped", "closed by the user");
                }
            }
            ClientOp::Resume { node } => {
                self.resume(&node)?;
                self.note_step_in(&node, "resumed it");
            }
            ClientOp::Archive { node } => self.archive(&node, true),
            ClientOp::Restore { node } => self.archive(&node, false),
            ClientOp::Delete { node } => self.delete(&node),
            ClientOp::Rename { node, title } => {
                let n = self.store.get_mut(&node).ok_or("no such agent")?;
                let t = title.trim();
                if !t.is_empty() {
                    n.title = t.to_string();
                }
                self.touch(&node);
            }
            ClientOp::Mode { node, mode } => self.set_mode(&node, &mode),
            ClientOp::CodexPerms { node, mode } => self.set_codex_perms(&node, &mode)?,
            ClientOp::AskRules { node, rules } => self.set_ask_rules(&node, rules)?,
            ClientOp::Model { node, model, effort } => self.set_model(&node, model, effort)?,
            ClientOp::Engine { node, engine, model, effort } => self.set_engine(&node, &engine, model, effort)?,
            ClientOp::CodexLogin { device } => self.codex_login_start(device.unwrap_or(false))?,
            ClientOp::CodexUsageWatch => self.watch_quota("codex"),
            ClientOp::AntigravityUsageWatch => self.watch_quota("antigravity"),
            ClientOp::CodexLoginCancel => self.codex_login_cancel(),
            ClientOp::CodexLogout => self.codex_logout()?,
            ClientOp::Cwd { node, cwd } => self.set_cwd(&node, &cwd)?,
            ClientOp::Theme { settings } => {
                if let Some(t) = settings.get("theme").and_then(|v| v.as_str()) {
                    self.theme.theme = t.to_string();
                }
                if let Some(a) = settings.get("accent") {
                    self.theme.accent = a.as_str().map(String::from);
                }
                if let Some(s) = settings.get("stripe").and_then(|v| v.as_bool()) {
                    self.theme.stripe = s;
                }
                self.update_agent_defaults(&settings)?;
                if let Some(e) = settings.get("default_effort").and_then(|v| v.as_str()) {
                    if !["low", "medium", "high"].contains(&e) {
                        return Err(format!("effort must be low, medium or high, not {e}"));
                    }
                    self.theme.default_effort = e.to_string();
                }
                if let Some(a) = settings.get("auto_archive").and_then(|v| v.as_bool()) {
                    self.theme.auto_archive = a;
                }
                if let Some(b) = settings.get("codex_bypass").and_then(|v| v.as_bool()) {
                    self.theme.codex_bypass = b;
                    self.registry.codex_policy.set_default(b);
                }
                if let Some(m) = settings.get("archive_after_min").and_then(|v| v.as_u64()) {
                    if m > 24 * 60 {
                        return Err("archive after at most 1440 minutes".into());
                    }
                    self.theme.archive_after_min = m;
                }
                self.store.save_theme(&self.theme);
                let hello = self.hello();
                self.emit(hello);
            }
            ClientOp::NotifySave { settings } => {
                self.notify.apply(&settings)?;
                self.notify.save(&self.state_dir);
                let hello = self.hello();
                self.emit(hello);
            }
            ClientOp::HealthCheck => {
                if self.health_pending > 0 {
                    return Err("a check is already running".into());
                }
                if !["claude", "codex", "grok", "omp", "antigravity"].iter().any(|e| self.registry.has(e)) {
                    return Err("no engine CLI to check (only the mock engine is on)".into());
                }
                self.start_health(true);
            }
            ClientOp::EngineSettings { engine, settings } => {
                if engine == "antigravity" {
                    if !self.registry.has(&engine) || settings["refresh_models"] != true {
                        return Err("Enable antigravity in ENGINES and request refresh_models".into());
                    }
                    if self.registry.agy.refreshing {
                        return Err("Already refreshing Google Antigravity models".into());
                    }
                    self.refresh_agy(Some(client.clone()));
                    return Ok(());
                }
                if engine != "omp" {
                    return Err(format!("{engine} has no settings here"));
                }
                let mut cfg = crate::engines::omp_config::OmpConfig::load(&self.state_dir);
                if settings["refresh_gateway"] == true {
                    if !self.registry.has("omp") || cfg.settings.providers.iter().any(|p| p.id == "vercel") {
                        return Err("The built-in Vercel provider is disabled".into());
                    }
                    if self.gateway_refresh {
                        return Err("Already refreshing the Gateway catalog".into());
                    }
                    self.gateway_refresh = true;
                    let (tx, dir, client) = (self.job_tx.clone(), self.state_dir.clone(), client.clone());
                    client.send(&json!({"type":"toast", "level":"info", "text":"Refreshing Vercel models..."}));
                    tokio::spawn(async move {
                        let result = crate::engines::omp_config::refresh_gateway(&dir).await;
                        let _ = tx.send(Box::new(move |manager| {
                            manager.gateway_refresh = false;
                            match result {
                                Ok(count) => {
                                    manager.emit(manager.hello());
                                    client.send(&json!({"type":"toast", "level":"info", "text":format!("Loaded {count} Vercel language models")}));
                                }
                                Err(e) => client.send(&json!({"type":"toast", "level":"error", "text":format!("{e}. Kept the previous model list.")})),
                            }
                        }));
                    });
                    return Ok(());
                }
                cfg.apply(&settings)?;
                cfg.save(&self.state_dir).map_err(|e| format!("could not save the omp settings: {e}"))?;
                let hello = self.hello();
                self.emit(hello);
                if settings.get("key").is_some() {
                    // the key decides whether omp is ready: check again now
                    if self.health_pending == 0 {
                        self.start_health(true);
                    }
                }
            }
            ClientOp::NotifyTest => {
                if !self.notify.active() {
                    return Err("turn on desktop notifications or set a webhook first".into());
                }
                self.notify("test", "Agent Console".into(), "Notifications are working.".into(), None);
                client.send(&json!({"type": "toast", "level": "info", "text": "test notification sent"}));
            }
            ClientOp::EndIdle { workspace } => {
                let ids: Vec<String> = self.store.tree.nodes.iter()
                    .filter(|n| n.workspace == workspace && self.rt.get(&n.id).is_some_and(|r| {
                        !r.turn && r.handle.as_ref().is_some_and(|h| h.is_alive())
                    }))
                    .map(|n| n.id.clone())
                    .collect();
                for id in &ids {
                    self.end(id, "ended (idle sweep)");
                }
                client.send(&json!({"type": "toast", "level": "info", "text": format!("ended {} idle agent{}", ids.len(), if ids.len() == 1 { "" } else { "s" })}));
            }
            ClientOp::Perf { name, ms } => self.metrics.client(&name, ms),
        }
        Ok(())
    }

    fn start(&mut self, id: &str, resume: bool) {
        let Some(n) = self.store.get(id).cloned() else { return };
        if let Err(message) = self.registry.validate_agy(&n.engine, Some(&n.model), Some(&n.effort)) {
            self.record(id, json!({"kind":"error","text":message}));
            return;
        }
        let r = self.rt.entry(id.to_string()).or_default();
        if r.handle.as_ref().map(|h| h.is_alive()).unwrap_or(false) {
            return;
        }
        r.generation += 1;
        let generation = r.generation;
        let emitter = Emitter { node: id.to_string(), generation, sink: self.engine_tx.clone() };
        let (mcp_config, system_prompt_append) = match (&self.mcp, n.engine.as_str()) {
            (Some((url, token)), "claude") => match self.write_mcp_config(id, url, token) {
                Some(p) => (Some(p), Some(tools::CONSOLE_PROMPT.to_string())),
                None => (None, None),
            },
            // omp writes the console's MCP server into the agent's own omp folder (omp.rs)
            // so does Codex, through -c overrides (codex.rs)
            // and ACP engines via session/new or resume
            (Some(_), "omp" | "codex" | "grok" | "antigravity") => (None, Some(tools::CONSOLE_PROMPT.to_string())),
            _ => (None, None),
        };
        let console_mcp = if engine_writes_console_mcp(&n.engine) { self.mcp.clone().map(|(u, t)| (u.to_string(), t.to_string())) } else { None };
        // Engines without a system prompt receive their profile in the working context.
        // Every session also gets the latest summary and recent turns from Console. A resumed
        // session gets them unless it was already given this compaction's working context.
        let (memory, memory_hash) = self.memory_block(&n);
        let mut profile = self.profile_prompt(&n);
        let profile_hash = profile::text_hash(&profile);
        if let Some(c) = self.child_prompt(&n) {
            profile.push_str(&format!("\n\n{c}"));
        }
        if let Some(c) = self.routine_prompt(&n) {
            profile.push_str(&format!("\n\n{c}"));
        }
        let catalog = self.skill_catalog();
        if !catalog.is_empty() {
            profile.push_str(&format!("\n\n{catalog}"));
        }
        profile.push_str(&format!("\n\n{memory}"));
        // A rejected first turn may already have set context_mark. Discard that
        // unusable session on restart and rebuild from the intact console history.
        let resume = resume && n.session_id.is_some()
            && !(n.engine == "codex" && n.usage.context >= n.usage.window.max(1));
        let (system_prompt_append, profile_in_context) = session_prompts(&n.engine, system_prompt_append, profile);
        let preamble = if !resume || self.needs_context_on_resume(id) { self.working_context_for(id, profile_in_context.as_deref(), resume) } else { None };
        let k = self.context_n(id);
        let profile_in_context_was_used = profile_in_context.is_some();
        if let Some(r) = self.rt.get_mut(id) {
            r.ctx_pending = None;
            r.preamble = preamble.map(|p| (p, k));
            r.resumed = resume;
            r.got_init = false;
            // A resumed session that gets no working context and has no system prompt (grok,
            // mock) still holds the memory it was last given: keep that hash, so memory and facts
            // that changed while it was ended reach it with its next message.
            r.memory_seen = if r.preamble.is_none() && resume && profile_in_context_was_used { r.memory_seen.or(Some(memory_hash)) } else { Some(memory_hash) };
            r.profile_seen = Some(profile_hash);
            r.coordinator_at_start = delegate::coordinator(&n);
        }
        let handle = self.registry.start(
            &n.engine,
            emitter,
            StartOpts {
                model: n.model.clone(),
                effort: n.effort.clone(),
                cwd: n.cwd.clone(),
                resume_session_id: if resume { n.session_id.clone() } else { None },
                system_prompt_append,
                mcp_config,
                console_mcp,
                codex_policy: (n.engine == "codex").then(|| (self.registry.codex_policy.clone(), self.codex_chain(id))),
            },
        );
        let alive = handle.is_alive();
        let r = self.rt.get_mut(id).unwrap();
        r.handle = Some(handle);
        r.cost_seen = 0.0;
        self.set_status(id, if alive { "idle" } else { "ended" });
        self.arm_idle(id);
    }

    fn send(&mut self, id: &str, text: String) -> Result<(), String> {
        let n = self.store.get(id).ok_or("no such agent")?.clone();
        if n.readonly {
            return Err("subagent nodes are read-only".into());
        }
        self.registry.validate_agy(&n.engine, Some(&n.model), Some(&n.effort))?;
        let held = self.held(id);
        self.release_hold(id);
        if self.rt.get(id).map(|r| r.turn).unwrap_or(false) || self.held_for_compaction(id) {
            // Queue, never cancel: goes out as one prompt when the turn ends (or, near the
            // end of the window, when the compaction under way is applied).
            if let Some(m) = self.store.get_mut(id) {
                m.queue.push(text);
                m.queue_changed();
            }
            self.store.tree.recovery.entry(id.into()).or_insert(crate::protocol::Recovery::Queued { attempts: 0 });
            if let Err(e) = self.save_work(id) {
                *self.store.get_mut(id).unwrap() = n;
                if held { self.hold_work(id); }
                return Err(e);
            }
            self.touch(id);
            return Ok(());
        }
        if !self.alive(id) {
            self.claim_folder(id)?;
            self.start(id, n.session_id.is_some());
        }
        // through the queue, so notes waiting in the inbox go out with it
        if let Some(m) = self.store.get_mut(id) {
            m.queue.push(text);
            m.queue_changed();
        }
        if let Err(e) = self.try_flush_queue(id) {
            // The caller still owns a rejected message (including any upload).
            let m = self.store.get_mut(id).unwrap();
            m.queue.pop();
            m.queue_changed();
            if held || self.held(id) { self.hold_work(id); }
            self.touch(id);
            return Err(e);
        }
        Ok(())
    }

    fn alive(&self, id: &str) -> bool {
        self.rt.get(id).and_then(|r| r.handle.as_ref()).map(|h| h.is_alive()).unwrap_or(false)
    }

    /// Starts a turn: `shown` is recorded as the user's message (None for a turn that only
    /// carries child reports, which are in the log already); `text` goes to the engine.
    fn begin_turn(&mut self, id: &str, shown: Option<String>, text: String) -> Result<(), String> {
        {
            let r = self.rt.entry(id.to_string()).or_default();
            r.turn = true;
            r.report_only = shown.is_none();
            r.unsafe_tools.clear();
            r.interrupted = false;
            r.user_stop = false;
            r.live_index += 1;
            r.turn_started = Some(Instant::now());
            r.first_token_seen = false;
            r.first_frame_seen = false;
        }
        let message = shown;
        let row = message.as_ref().map(|t| self.store.append_prepare(id, json!({"kind":"user", "text":t})));
        if let Some(n) = self.store.get_mut(id) {
            n.usage.turns += 1;
        }
        let mut images = Vec::new();
        if let Some(t) = &message && let Some(n) = self.store.get_mut(id) {
            n.queued_images.retain(|img| {
                if !img.in_message(t) { return true; }
                if images.len() < 8 { images.push(img.clone()); }
                n.queue.iter().any(|s| img.in_message(s))
            });
        }
        let turn = crate::protocol::UpgradeTurn { images: images.clone(), report: message.is_none().then(|| text.clone()) };
        let saved = self.checkpoint_turn(id, row.clone(), turn).and_then(|_| {
            self.dispatch(id, text, images).then_some(()).ok_or_else(|| "Engine disconnected before delivery.".to_string())
        });
        if let Err(e) = saved {
            self.rt.get_mut(id).unwrap().turn = false;
            if row.is_some() { self.store.discard_prepared(id); }
            self.store.get_mut(id).unwrap().usage.turns -= 1;
            self.record(id, json!({"kind":"error","text":e}));
            return Err(e);
        }
        if let Some(row) = row {
            self.store.append_commit(id, &row);
            self.history.put(id, &row);
            self.emit(json!({"type":"event","node":id,"event":row}));
        }
        self.set_status(id, "working");
        self.emit(json!({"type": "turn", "node": id, "state": "start"}));
        self.task_turn_started(id);
        self.arm_idle(id);
        if let Some(t) = message {
            self.routine_message(id, "user", &t);
        }
        Ok(())
    }

    /// Hands the text to the engine, behind the working context on a new session's first message.
    fn dispatch(&mut self, id: &str, text: String, images: Vec<crate::server::uploads::Image>) -> bool {
        // Memory is live: a session whose memory changed since it was given it hears the new text.
        let fresh = self.store.get(id).cloned().map(|n| self.memory_block(&n));
        // So is the profile (persona, instructions, rules): a change saved while the process
        // is alive reaches it with the next message, not only at the next start.
        let fresh_profile = self.store.get(id).map(|n| self.profile_prompt(n));
        let Some(r) = self.rt.get_mut(id) else { return false };
        let text = match fresh {
            Some((block, h)) if r.memory_seen.is_some_and(|seen| seen != h) => {
                r.memory_seen = Some(h);
                context::prepend(&format!("[memory updated] Your memory changed since you last saw it. It now reads:\n\n{block}\n\n[end of memory]"), text)
            }
            _ => text,
        };
        let text = match fresh_profile.map(|p| (profile::text_hash(&p), p)) {
            Some((h, p)) if r.profile_seen.is_some_and(|seen| seen != h) => {
                r.profile_seen = Some(h);
                context::prepend(&format!("[profile updated] Your profile changed since this session started and replaces the one you were given. It now reads:\n\n{p}\n\n[end of profile]"), text)
            }
            _ => text,
        };
        r.last_send = Some((text.clone(), images.clone()));
        let preamble = r.preamble.take();
        if let Some(h) = r.handle.as_ref() {
            let prompt = match (&preamble, r.coordinator_at_start) {
                (Some((p, _)), _) => context::prepend(p, text),
                // A fresh working context already accompanies the full role. On
                // subsequent requests keep the default visible without classifying
                // user text or adding generated guidance to reports or history.
                (None, Some(role)) if !r.report_only => {
                    let reminder = context::working_context(Some(&role.reminder()), None, "", false, false).unwrap();
                    context::prepend(&reminder, text)
                }
                _ => text,
            };
            if !h.send_with_images(prompt, images) { return false; }
        } else { return false; }
        // The session now holds this working context: mark it once the engine has named it.
        if let Some((_, k)) = preamble {
            if r.got_init {
                if let Some(n) = self.store.get_mut(id) {
                    n.context_mark = n.session_id.as_ref().map(|s| compact::context_mark(s, k, &n.engine, r.coordinator_at_start));
                }
            } else {
                r.ctx_pending = Some(k);
            }
        }
        true
    }

    fn send_now(&mut self, id: &str) -> Result<(), String> {
        let n = self.store.get(id).ok_or("no such agent")?;
        if n.queue.is_empty() {
            return Ok(());
        }
        if self.rt.get(id).is_some_and(|r| r.turn) {
            return self.queue_action(id, None, 0, crate::protocol::QueueAction::StartQueue);
        }
        self.release_hold(id);
        self.try_flush_queue(id)
    }

    /// Sends what is waiting as one turn: child reports and notes first, then the user's
    /// queued messages. Notes alone wait for the next message; a report starts a turn.
    fn flush_queue(&mut self, id: &str) {
        // Background deliveries have no requester. Errors are recorded in the chat.
        let _ = self.try_flush_queue(id);
    }

    fn try_flush_queue(&mut self, id: &str) -> Result<(), String> {
        if self.held(id) || self.rt.get(id).is_some_and(|r| r.turn) { return Ok(()); }
        let Some(n) = self.store.get(id) else { return Ok(()) };
        if n.queue.is_empty() && !n.inbox.iter().any(|i| i["wake"] == true) { return Ok(()); }
        let batch = if n.queue_solo > 0 && !n.queue.is_empty() { &n.queue[..1] } else { &n.queue[..] };
        let count = if n.engine == "codex" { context::batch_len(batch) } else { batch.len() };
        if count == 0 && !n.queue.is_empty() {
            self.record(id, json!({"kind": "error", "text": "The first queued message alone exceeds the Codex input budget. It is still queued. Split it into smaller messages before retrying."}));
            self.touch(id);
            return Ok(());
        }
        // A promotion or demotion during a turn must reach even an already queued
        // message. Refresh the engine here, after the old turn has finished.
        if let Some(r) = self.rt.get_mut(id)
            && self.store.get(id).and_then(delegate::coordinator) != r.coordinator_at_start
            && let Some(h) = r.handle.take()
        {
            h.end();
        }
        if !self.alive(id) {
            if let Err(e) = self.claim_folder(id) {
                self.record(id, json!({"kind": "error", "text": format!("could not start to deliver messages: {e}")}));
                self.touch(id);
                return Err(e);
            }
            let has_session = self.store.get(id).and_then(|n| n.session_id.clone()).is_some();
            self.start(id, has_session);
        }
        if !self.alive(id) {
            self.record(id, json!({"kind":"error", "text":"The engine could not start."}));
            return Err("The engine could not start.".into());
        }
        // Leave the durable queue intact until startup succeeds. The checkpoint below
        // atomically replaces the dispatched prefix with its active turn.
        let n = self.store.get_mut(id).unwrap();
        let q: Vec<_> = n.queue.drain(..count).collect();
        let solo = n.queue_solo;
        n.queue_solo = solo.saturating_sub(count);
        if count > 0 { n.queue_changed(); }
        let shown = (!q.is_empty()).then(|| q.join("\n\n"));
        let inbox = if solo == 0 { std::mem::take(&mut n.inbox) } else { vec![] };
        let pre = Self::inbox_text(&inbox);
        let text = match &shown {
            Some(s) if !pre.is_empty() => {
                let prefix = format!("{pre}\n\nThe user's message:\n");
                let room = context::INPUT_BUDGET.saturating_sub(context::wire_len(s));
                context::excerpt(&prefix, room) + s
            }
            Some(s) => s.clone(),
            None => context::excerpt(&pre, context::INPUT_BUDGET),
        };
        let images = self.store.get(id).unwrap().queued_images.clone();
        if let Err(e) = self.begin_turn(id, shown, text) {
            let n = self.store.get_mut(id).unwrap();
            n.queue.splice(..0, q);
            n.queue_solo = solo;
            n.queued_images = images;
            if solo == 0 { n.inbox = inbox; }
            self.hold_work(id);
            self.touch(id);
            return Err(e);
        }
        Ok(())
    }

    fn end(&mut self, id: &str, reason: &str) {
        if self.store.get(id).is_none() {
            return;
        }
        if self.store.tree.recovery.contains_key(id) { self.hold_work(id); }
        let (was_turn, pending): (bool, Vec<String>) = {
            let r = self.rt.entry(id.to_string()).or_default();
            r.idle_deadline = None;
            if let Some(h) = r.handle.take() {
                h.end();
            }
            r.generation += 1;
            let was_turn = std::mem::replace(&mut r.turn, false);
            (was_turn, r.approvals.keys().cloned().collect())
        };
        if was_turn {
            self.emit(json!({"type": "turn", "node": id, "state": "end"}));
        }
        for p in pending {
            self.cancel_approval(id, &p);
        }
        if self.store.get(id).map(|n| n.status != "ended").unwrap_or(false) {
            self.record(id, json!({"kind": "stop", "reason": reason}));
        }
        self.set_status(id, "ended");
    }

    fn resume(&mut self, id: &str) -> Result<(), String> {
        let n = self.store.get(id).ok_or("no such agent")?.clone();
        if n.readonly {
            return Ok(());
        }
        self.registry.validate_agy(&n.engine, Some(&n.model), Some(&n.effort))?;
        if !self.alive(id) {
            self.claim_folder(id)?;
        }
        self.release_hold(id);
        self.start(id, n.session_id.is_some());
        self.record(id, json!({"kind": "status", "text": if n.session_id.is_some() { "resumed" } else { "started" }}));
        self.try_flush_queue(id)
    }

    fn archive(&mut self, id: &str, archived: bool) {
        if self.store.get(id).is_none() {
            return;
        }
        let mut ids = vec![id.to_string()];
        ids.extend(self.store.descendants(id));
        for m in &ids {
            let readonly = self.store.get(m).map(|n| n.readonly).unwrap_or(true);
            if archived && !readonly && self.alive(m) {
                self.end(m, "archived");
            }
            if archived {
                self.task_ended(m, "archived");
            }
            if let Some(n) = self.store.get_mut(m) {
                n.archived = archived;
                n.updated = now_ms();
            }
            if !archived {
                self.unpark(m);
            }
        }
        self.store.flush_tree();
        self.emit_tree();
    }

    /// Removes the agent from the tree. Engine session files are never touched, and the
    /// history moves to `archived/`, still searchable and readable by ancestors.
    fn delete(&mut self, id: &str) {
        if self.store.get(id).is_none() {
            return;
        }
        let mut ids = self.store.descendants(id);
        ids.push(id.to_string());
        // worktrees to drop when they hold nothing (after the processes have stopped)
        let mut folders: Vec<(String, String)> = ids.iter().filter_map(|m| self.store.get(m)).filter(|n| n.project.is_some() && !n.readonly).filter_map(|n| Some((n.cwd.clone(), n.branch.clone()?))).collect();
        // never one another agent still works in
        folders.retain(|(cwd, _)| !self.store.tree.nodes.iter().any(|n| !ids.contains(&n.id) && n.cwd == *cwd));
        for m in &ids {
            self.task_ended(m, "deleted");
            if let Some(r) = self.rt.remove(m) {
                if let Some(h) = r.handle {
                    h.end();
                }
            }
            self.store.remove(m);
            self.doc_forget(m);
            self.history.archive(m);
            self.compactions.remove(m);
            self.emit(json!({"type": "removed", "node": m}));
            if self.routines.forget_owner(m) {
                self.emit_routines();
            }
        }
        self.store.flush_tree();
        self.agent_count.store(self.store.tree.nodes.len(), Ordering::Relaxed);
        self.emit_tree();
        if folders.is_empty() {
            return;
        }
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            let notes: Vec<String> = folders.iter().filter_map(|(cwd, branch)| crate::cleanup::drop_if_empty(cwd, branch)).collect();
            if !notes.is_empty() {
                let _ = tx.send(Box::new(move |m: &mut Manager| m.emit(json!({"type": "toast", "level": "info", "text": format!("Deleted: {}", notes.join("; "))}))));
            }
        });
    }

    /// The node and its ancestors, nearest first.
    fn codex_chain(&self, id: &str) -> Vec<String> {
        let mut chain = vec![id.to_string()];
        let mut cur = self.store.get(id).and_then(|n| n.parent.clone());
        while let Some(p) = cur {
            if chain.contains(&p) {
                break;
            }
            cur = self.store.get(&p).and_then(|n| n.parent.clone());
            chain.push(p);
        }
        chain
    }

    /// A chat's own Codex permission choice: "bypass", "console" or "default".
    fn set_codex_perms(&mut self, id: &str, mode: &str) -> Result<(), String> {
        if !["bypass", "console", "default"].contains(&mode) {
            return Err("Codex permissions must be bypass, console or default".into());
        }
        let n = self.store.get_mut(id).ok_or("no such agent")?;
        n.codex_perms = (mode != "default").then(|| mode.to_string());
        n.updated = now_ms();
        self.store.mark_dirty();
        self.registry.codex_policy.set_overrides(self.store.tree.nodes.iter().filter_map(|n| n.codex_perms.clone().map(|m| (n.id.clone(), m))).collect());
        self.emit_node(id);
        Ok(())
    }

    fn set_mode(&mut self, id: &str, mode: &str) {
        if self.store.get(id).is_none() || !(mode == "auto" || mode == "ask") {
            return;
        }
        let mut ids = vec![id.to_string()];
        ids.extend(self.store.descendants(id));
        for m in &ids {
            if let Some(n) = self.store.get_mut(m) {
                n.perm_mode = mode.into();
                n.updated = now_ms();
            }
            if mode == "auto" {
                self.reconsider_approvals(m);
            }
        }
        self.emit_tree();
    }

    /// Replace an agent's "ask before" rules. Cards they no longer cover (here and below)
    /// are answered by the other rules again.
    fn set_ask_rules(&mut self, id: &str, rules: Vec<String>) -> Result<(), String> {
        let mut clean: Vec<String> = vec![];
        for r in rules.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            crate::approvals::check_ask_rule(r)?;
            if !clean.iter().any(|c| c == r) {
                clean.push(r.to_string());
            }
        }
        let n = self.store.get_mut(id).ok_or("no such agent")?;
        if n.readonly {
            return Err("subagent nodes are read-only".into());
        }
        n.ask_rules = clean;
        n.updated = now_ms();
        let mut ids = vec![id.to_string()];
        ids.extend(self.store.descendants(id));
        for m in &ids {
            self.reconsider_approvals(m);
        }
        self.emit_tree();
        Ok(())
    }

    /// The ask rules that apply to an agent: its own and every ancestor's.
    pub(crate) fn ask_rules_for(&self, id: &str) -> Vec<String> {
        let mut out = vec![];
        let mut cur = self.store.get(id);
        while let Some(n) = cur {
            out.extend(n.ask_rules.iter().cloned());
            cur = n.parent.as_deref().and_then(|p| self.store.get(p));
        }
        out
    }

    /// Moves an agent to another engine (and model): a fresh engine session in the same chat.
    /// The console's transcript stays; the new session starts from the working context (the latest
    /// compaction summary, or a summary built on the fly of what is older than the last turns, and
    /// those turns), the same path a restart or a compaction uses.
    fn set_engine(&mut self, id: &str, engine: &str, model: Option<String>, effort: Option<String>) -> Result<(), String> {
        if !self.registry.has(engine) {
            return Err(format!("engine {engine} is not enabled"));
        }
        let n = self.store.get(id).ok_or("no such agent")?;
        if n.readonly {
            return Err("this agent is read-only".into());
        }
        self.registry.validate_agy(engine, model.as_deref(), effort.as_deref())?;
        if n.engine == engine {
            return self.set_model(id, model, effort);
        }
        if self.rt.get(id).map(|r| r.turn).unwrap_or(false) || self.compaction_pending(id) {
            return Err("wait for the current turn to finish (or stop it) before switching engines".into());
        }
        let from = n.engine.clone();
        let model = model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| if self.theme.default_engine == engine && !self.theme.default_model.is_empty() { self.theme.default_model.clone() } else { Registry::default_model(engine).to_string() });
        if let Some(h) = self.rt.get_mut(id).and_then(|r| r.handle.take()) {
            h.end();
        }
        if let Some(n) = self.store.get_mut(id) {
            n.engine = engine.to_string();
            n.model = model.clone();
            if engine == "antigravity" {
                n.effort.clear();
            } else if let Some(e) = effort.filter(|e| ["low", "medium", "high"].contains(&e.as_str())) {
                n.effort = e;
            }
            n.session_id = None;
            n.context_mark = None;
            n.usage.context = 0;
        }
        self.compactions.remove(id);
        self.record(id, json!({"kind": "status", "text": format!("switched from {} to {} ({model}); the new session starts from a summary of this conversation, on the next message", Registry::label(&from), Registry::label(engine))}));
        self.touch(id);
        self.set_status(id, "ended");
        Ok(())
    }

    fn set_model(&mut self, id: &str, model: Option<String>, effort: Option<String>) -> Result<(), String> {
        let n = self.store.get_mut(id).ok_or("no such agent")?;
        self.registry.validate_agy(&n.engine, model.as_deref(), effort.as_deref())?;
        if n.engine == "antigravity" {
            if self.rt.get(id).is_some_and(|r| r.turn) {
                return Err("Wait for the current turn before changing Google Antigravity models".into());
            }
            n.effort.clear();
        }
        if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
            n.model = m.trim().to_string();
        }
        if let Some(e) = effort.filter(|e| ["low", "medium", "high"].contains(&e.as_str())) {
            n.effort = e;
        }
        let label = if n.effort.is_empty() { n.model.clone() } else { format!("{}@{}", n.model, n.effort) };
        self.touch(id);
        // Takes effect on the next start: end an idle process so the next message restarts with the new settings.
        let in_turn = self.rt.get(id).map(|r| r.turn).unwrap_or(false);
        if self.alive(id) && !in_turn {
            if let Some(h) = self.rt.get_mut(id).and_then(|r| r.handle.take()) {
                h.end();
            }
            self.record(id, json!({"kind": "status", "text": format!("model set to {label}; restarts on the next message")}));
            self.set_status(id, "ended");
        }
        Ok(())
    }

    /// The live agent (not ended, archived or a read-only subagent) working in `cwd`, if any.
    /// Routine runs work in their owner's folder and hold no claim on it (B27).
    fn folder_owner(&self, cwd: &str, except: &str) -> Option<&TreeNode> {
        let k = crate::workdir::key(cwd);
        self.store.tree.nodes.iter().find(|n| {
            n.id != except && !n.readonly && !n.archived && n.routine.is_none() && n.status != "ended" && crate::workdir::key(&n.cwd) == k
        })
    }

    /// Before an agent's process starts: its folder must not be held by another live agent.
    /// An agent from before worktrees moves into a worktree of its folder instead of failing
    /// (claude --resume keeps the conversation across folders).
    fn claim_folder(&mut self, id: &str) -> Result<(), String> {
        let n = self.store.get(id).ok_or("no such agent")?.clone();
        self.registry.validate_agy(&n.engine, Some(&n.model), Some(&n.effort))?;
        // a workspace folder (holding repos, not one) has no checkout to fight over
        if n.branch.is_none() && crate::workdir::is_workspace(&n.cwd) {
            return Ok(());
        }
        // a routine run works in its owner's folder (or the routine's project worktree)
        if n.routine.is_some() {
            return Ok(());
        }
        // a plain folder outside git has no checkout to fight over and gets no worktree:
        // its agents share it (B31)
        if n.branch.is_none() && !crate::workdir::in_repo(&n.cwd) {
            return Ok(());
        }
        let Some(owner) = self.folder_owner(&n.cwd, id).map(|o| (o.id.clone(), o.title.clone())) else {
            return Ok(());
        };
        if n.own_folder {
            return Err(format!("{} is in use by {} ({}); end or archive that agent first", n.cwd, owner.1, owner.0));
        }
        let wd = crate::workdir::worktree(self.projects.path(), &n.cwd, id, &n.title)
            .map_err(|e| format!("{} is in use by {} ({}) and a worktree could not be made: {e}", n.cwd, owner.1, owner.0))?;
        let text = format!("moved to its own worktree {} (branch {}): {} was in use by {}", wd.cwd, wd.branch.clone().unwrap_or_default(), n.cwd, owner.1);
        if let Some(m) = self.store.get_mut(id) {
            m.cwd = wd.cwd;
            m.project = wd.project;
            m.branch = wd.branch;
            m.own_folder = true;
        }
        self.touch(id);
        self.record(id, json!({"kind": "status", "text": text}));
        Ok(())
    }

    /// Moves an agent to another working directory. Like a model change it takes effect on the next start (the
    /// session id is kept, so the conversation resumes there). Relative paths resolve against the current one.
    fn set_cwd(&mut self, id: &str, cwd: &str) -> Result<(), String> {
        let n = self.store.get_mut(id).ok_or("no such agent")?;
        if n.readonly {
            return Err("subagent nodes are read-only".into());
        }
        let cwd = cwd.trim();
        if cwd.is_empty() {
            return Err("cwd must not be empty".into());
        }
        let path = std::path::Path::new(&n.cwd).join(cwd);
        if !path.is_dir() {
            return Err(format!("not a directory: {}", path.display()));
        }
        let path = path.to_string_lossy().to_string();
        if path == n.cwd {
            return Ok(());
        }
        if let Some(o) = self.folder_owner(&path, id) {
            return Err(format!("{path} is in use by {} ({}); end or archive that agent first", o.title, o.id));
        }
        let n = self.store.get_mut(id).ok_or("no such agent")?;
        n.cwd = path.clone();
        n.branch = crate::workdir::branch_of(&path);
        n.project = None;
        self.touch(id);
        let in_turn = self.rt.get(id).map(|r| r.turn).unwrap_or(false);
        if self.alive(id) && !in_turn {
            if let Some(h) = self.rt.get_mut(id).and_then(|r| r.handle.take()) {
                h.end();
            }
            self.record(id, json!({"kind": "status", "text": format!("working directory set to {path}; restarts on the next message")}));
            self.set_status(id, "ended");
        } else {
            self.record(id, json!({"kind": "status", "text": format!("working directory set to {path}; applies on the next restart")}));
        }
        Ok(())
    }

    fn approve(&mut self, id: &str, req_id: &str, decision: &str, message: Option<String>) -> Result<(), String> {
        match self.rt.get(id).and_then(|r| r.approvals.get(req_id)).map(|p| (p.question, p.hard)) {
            None => return Err("this request is no longer waiting: the agent's process has ended".into()),
            Some((true, _)) => return Err("that is a question, not an approval request".into()),
            // "always" would allow every tool of its kind; a hard-deny request is only ever allowed once
            Some((_, true)) if decision == "always" => return Err("this request always asks; allow it once or deny it".into()),
            Some(_) => {}
        }
        let Some(h) = self.rt.get(id).and_then(|r| r.handle.clone()) else {
            return Err("the agent is not running".into());
        };
        let p = self.rt.get_mut(id).and_then(|r| r.approvals.remove(req_id)).unwrap();
        if decision == "always" {
            let mut ids = vec![id.to_string()];
            ids.extend(self.store.descendants(id));
            for m in ids {
                if let Some(n) = self.store.get_mut(&m) {
                    if !n.allow_always.contains(&p.tool_kind) {
                        n.allow_always.push(p.tool_kind.clone());
                    }
                }
            }
            self.emit_tree();
        }
        let allow = decision != "deny";
        // The agent reports who said no: "you denied it", never "Agent Console denied it".
        let message = message.or_else(|| (!allow).then(|| format!("The user denied this {} request. Do not retry it; tell them it did not run.", p.name)));
        h.permission(req_id, allow, message, decision == "always");
        let mut changes = Map::new();
        changes.insert("status".into(), json!(if allow { "allowed" } else { "denied" }));
        changes.insert("by".into(), json!(if decision == "always" { "always" } else { "user" }));
        self.update(id, p.seq, changes);
        self.show_tool(id, p.tool_seq);
        if decision == "always" {
            self.reconsider_approvals(id);
        }
        self.after_approval_change(id);
        Ok(())
    }

    /// Answer a pending question. `answers` maps question text to a label, a list of
    /// labels (multi-select, sent joined with ", ") or free text.
    fn answer(&mut self, id: &str, req_id: &str, answers: Value, by: &str) -> Result<(), String> {
        match self.rt.get(id).and_then(|r| r.approvals.get(req_id)).map(|p| p.question) {
            None => return Err("no such pending question".into()),
            Some(false) => return Err("that is an approval request, not a question".into()),
            Some(true) => {}
        }
        let obj = answers.as_object().ok_or("answers must map each question to its answer")?;
        let mut norm = Map::new();
        for (q, a) in obj {
            let text = match a {
                Value::String(s) => s.trim().to_string(),
                Value::Array(xs) => xs.iter().filter_map(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", "),
                _ => return Err(format!("answer to {q:?} must be text or a list of labels")),
            };
            if text.is_empty() {
                return Err(format!("no answer given for {q:?}"));
            }
            norm.insert(q.clone(), json!(text));
        }
        let Some(h) = self.rt.get(id).and_then(|r| r.handle.clone()) else {
            return Err("the agent is not running".into());
        };
        let p = self.rt.get_mut(id).and_then(|r| r.approvals.remove(req_id)).unwrap();
        self.show_tool(id, p.tool_seq);
        h.answer(req_id, Value::Object(norm.clone()));
        let mut changes = Map::new();
        changes.insert("status".into(), json!("answered"));
        changes.insert("answers".into(), Value::Object(norm));
        changes.insert("by".into(), json!(by));
        self.update(id, p.seq, changes);
        self.after_approval_change(id);
        Ok(())
    }

    fn after_approval_change(&mut self, id: &str) {
        self.refresh_block(id);
        let (empty, turn) = self.rt.get(id).map(|r| (r.approvals.is_empty(), r.turn)).unwrap_or((true, false));
        if empty && turn {
            self.set_status(id, "working");
            self.task_unblocked(id);
        }
        if self.routine_run_of(id).is_some() {
            self.emit_routines();
        }
    }

    /// Answer any open cards that the current rules now allow (after "always" or a mode switch).
    fn reconsider_approvals(&mut self, id: &str) {
        let Some(n) = self.store.get(id).cloned() else { return };
        let Some(h) = self.rt.get(id).and_then(|r| r.handle.clone()) else { return };
        let rules = self.ask_rules_for(id);
        let pending: Vec<(String, u64, String, String, Value, Option<u64>)> = self
            .rt
            .get(id)
            .map(|r| r.approvals.iter().filter(|(_, p)| !p.question).map(|(k, p)| (k.clone(), p.seq, p.name.clone(), p.tool_kind.clone(), p.input.clone(), p.tool_seq)).collect())
            .unwrap_or_default();
        for (req_id, seq, name, kind, input, tool_seq) in pending {
            if let Decision::Allow(by) = decide(&n.perm_mode, &n.allow_always, &rules, &ToolRequest { name: &name, kind: &kind, input: &input }) {
                self.rt.get_mut(id).unwrap().approvals.remove(&req_id);
                self.show_tool(id, tool_seq);
                h.permission(&req_id, true, None, false);
                let mut changes = Map::new();
                changes.insert("status".into(), json!("allowed"));
                changes.insert("by".into(), json!(by));
                self.update(id, seq, changes);
            }
        }
        self.after_approval_change(id);
    }

    /// The engine announces a tool call, then asks about it: the running row of that call
    /// (same name and input, on this agent) is marked `card` until the card is decided.
    fn hide_tool_behind_card(&mut self, id: &str, name: &str, input: &Value) -> Option<u64> {
        let seqs: Vec<u64> = self.rt.get(id)?.tools.values().filter(|(node, _)| node == id).map(|(_, seq)| *seq).collect();
        let seq = self.store.all(id).iter().rev().take(200).find(|e| {
            e["kind"] == "tool_call" && e["status"] == "running" && e["card"] != true && e["name"] == name && seqs.contains(&crate::store::seq_of(e)) && {
                let i = &e["input"];
                i == input || (name == "AskUserQuestion" && i["questions"] == input["questions"])
            }
        })?;
        let seq = crate::store::seq_of(seq);
        let mut changes = Map::new();
        changes.insert("card".into(), json!(true));
        self.update(id, seq, changes);
        Some(seq)
    }

    fn show_tool(&mut self, id: &str, tool_seq: Option<u64>) {
        if let Some(seq) = tool_seq {
            let mut changes = Map::new();
            changes.insert("card".into(), json!(false));
            self.update(id, seq, changes);
        }
    }

    /// Denies every open card of `id` (a routine run that waited too long, B22): the agent
    /// hears `message`, the card shows it was denied on a timeout.
    fn deny_cards(&mut self, id: &str, message: &str) {
        let Some(h) = self.rt.get(id).and_then(|r| r.handle.clone()) else { return };
        let open: Vec<String> = self.rt.get(id).map(|r| r.approvals.keys().cloned().collect()).unwrap_or_default();
        for req_id in open {
            let Some(p) = self.rt.get_mut(id).and_then(|r| r.approvals.remove(&req_id)) else { continue };
            self.show_tool(id, p.tool_seq);
            let mut changes = Map::new();
            if p.question {
                h.answer(&req_id, json!({}));
                changes.insert("status".into(), json!("cancelled"));
            } else {
                h.permission(&req_id, false, Some(message.to_string()), false);
                changes.insert("status".into(), json!("denied"));
                changes.insert("by".into(), json!("timeout"));
                changes.insert("reason".into(), json!("nobody answered in time"));
            }
            self.update(id, p.seq, changes);
        }
    }

    fn cancel_approval(&mut self, id: &str, req_id: &str) {
        let Some(p) = self.rt.get_mut(id).and_then(|r| r.approvals.remove(req_id)) else { return };
        self.show_tool(id, p.tool_seq);
        let mut changes = Map::new();
        if p.question {
            changes.insert("status".into(), json!("cancelled"));
            self.update(id, p.seq, changes);
            return;
        }
        changes.insert("status".into(), json!("denied"));
        changes.insert("by".into(), json!("auto"));
        changes.insert("reason".into(), json!("cancelled"));
        self.update(id, p.seq, changes);
    }

    // ---- engine events ----
    fn on_engine_event(&mut self, env: Envelope) {
        let id = env.node;
        if self.store.get(&id).is_none() {
            return;
        }
        let r = self.rt.entry(id.clone()).or_default();
        if env.generation != r.generation {
            return; // a process that was already ended or replaced
        }
        // Events that belong to a subagent go to its own node.
        let target = |r: &Runtime, parent: &Option<String>| parent.as_ref().and_then(|p| r.subagents.get(p).cloned()).unwrap_or_else(|| id.clone());
        match env.ev {
            EngineEvent::Init { session_id, .. } => {
                let pending = self.rt.get_mut(&id).and_then(|r| {
                    r.got_init = true;
                    r.ctx_pending.take().map(|k| (k, r.coordinator_at_start))
                });
                let changed = match self.store.get_mut(&id) {
                    Some(n) => {
                        let old = n.session_id.replace(session_id.clone());
                        match (pending, &old) {
                            (Some((k, role)), _) => n.context_mark = Some(compact::context_mark(&session_id, k, &n.engine, role)),
                            // a resumed session under a new id still holds what the old one was given
                            (None, Some(o)) if *o != session_id => {
                                if let Some(k) = n.context_mark.as_deref().and_then(|m| m.strip_prefix(&format!("{o}#"))).map(String::from) {
                                    n.context_mark = Some(format!("{session_id}#{k}"));
                                }
                            }
                            _ => {}
                        }
                        old.as_deref() != Some(&session_id) || pending.is_some()
                    }
                    _ => false,
                };
                if changed {
                    if self.store.tree.recovery.contains_key(&id) {
                        let _ = self.save_work(&id);
                    }
                    self.touch(&id);
                }
            }
            EngineEvent::Delta { block, text, parent } => {
                let r = self.rt.get_mut(&id).unwrap();
                if !r.first_token_seen {
                    r.first_token_seen = true;
                    if let Some(t) = r.turn_started {
                        self.metrics.ttft.add(t.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                let index = r.live_index;
                let node = target(r, &parent);
                self.emit(json!({"type": "delta", "node": node, "block": block.as_str(), "text": text, "index": index, "t": now_ms_f64()}));
                self.note_first_frame(&id);
            }
            EngineEvent::Text { text, parent } => {
                let node = target(self.rt.get(&id).unwrap(), &parent);
                let mut event = json!({"kind":"text"});
                if text.contains("![") && let Some(n) = self.store.get(&id) {
                    let shots = crate::screenshots::scan(&self.state_dir, &n.cwd, &text);
                    if !shots.is_empty() {
                        event["screenshots"] = Value::Array(shots);
                    }
                }
                event["text"] = Value::String(text);
                self.record(&node, event);
                self.rt.get_mut(&id).unwrap().live_index += 1;
                self.note_first_frame(&id);
            }
            EngineEvent::Thinking { text, parent } => {
                let node = target(self.rt.get(&id).unwrap(), &parent);
                self.record(&node, json!({"kind": "thinking", "text": text}));
                self.rt.get_mut(&id).unwrap().live_index += 1;
                self.note_first_frame(&id);
            }
            EngineEvent::ToolCall { id: tid, name, input, title, tool_kind: hint, parent } => {
                let kind = infer_kind(&name, hint.as_deref(), &input);
                let title = title.unwrap_or_else(|| describe_tool(&name, &input));
                if !matches!(kind, "read" | "search") {
                    self.rt.get_mut(&id).unwrap().unsafe_tools.insert(tid.clone());
                    self.block_recovery(&id, true);
                }
                let node = target(self.rt.get(&id).unwrap(), &parent);
                let ev = self.record(
                    &node,
                    json!({"kind": "tool_call", "id": tid, "name": name, "toolKind": kind, "input": input, "title": title, "status": "running"}),
                );
                let seq = ev["seq"].as_u64().unwrap_or(0);
                self.rt.get_mut(&id).unwrap().tools.insert(tid.clone(), (node.clone(), seq));
                if kind == "delegate" && node == id {
                    self.create_subagent(&id, &tid, &input);
                }
                self.note_first_frame(&id);
            }
            EngineEvent::ToolUpdate { id: tid, status, output, title } => {
                if let Some((node, seq)) = self.rt.get(&id).and_then(|r| r.tools.get(&tid).cloned()) {
                    let mut changes = Map::new();
                    if let Some(s) = status {
                        changes.insert("status".into(), json!(s.as_str()));
                    }
                    if let Some(o) = output {
                        changes.insert("output".into(), json!(clip(&o)));
                    }
                    if let Some(t) = title {
                        changes.insert("title".into(), json!(t));
                    }
                    self.update(&node, seq, changes);
                    if matches!(status, Some(ToolStatus::Done) | Some(ToolStatus::Failed)) {
                        self.rt.get_mut(&id).unwrap().tools.remove(&tid);
                        self.rt.get_mut(&id).unwrap().unsafe_tools.remove(&tid);
                        self.refresh_block(&id);
                    }
                }
            }
            EngineEvent::ToolResult { id: tid, output, is_error, .. } => {
                // a tool cut off by a stop: the engine's rejection text is not for the user
                let stop = self.rt.get(&id).filter(|r| is_error && r.interrupted).map(|r| if r.user_stop { "Stopped by you" } else { "Stopped" });
                if let Some((node, seq)) = self.rt.get_mut(&id).and_then(|r| r.tools.remove(&tid)) {
                    let mut changes = Map::new();
                    changes.insert("status".into(), json!(if stop.is_some() { "stopped" } else if is_error { "failed" } else { "done" }));
                    changes.insert("output".into(), json!(stop.map(String::from).unwrap_or_else(|| clip(&output))));
                    self.update(&node, seq, changes);
                }
                self.rt.get_mut(&id).unwrap().unsafe_tools.remove(&tid);
                self.refresh_block(&id);
                if let Some(sub) = self.rt.get(&id).and_then(|r| r.subagents.get(&tid).cloned()) {
                    self.record(&sub, json!({"kind": "stop", "reason": if is_error { "failed" } else { "done" }}));
                    self.set_status(&sub, "ended");
                }
            }
            EngineEvent::Permission { id: req_id, name, input, title, tool_kind: hint, .. } => {
                let kind = infer_kind(&name, hint.as_deref(), &input);
                let title = title.unwrap_or_else(|| describe_tool(&name, &input));
                let n = self.store.get(&id).unwrap().clone();
                // An agent's own notes file and its routines' shared folder are always writable,
                // unless one of its ask rules covers the write.
                let rules = self.ask_rules_for(&id);
                let req = ToolRequest { name: &name, kind, input: &input };
                let rule = crate::approvals::ask_rule_match(&rules, &req).map(String::from);
                let d = match self.free_write(&id, kind, &input) {
                    Some(by) if rule.is_none() => Decision::Allow(by),
                    _ => decide(&n.perm_mode, &n.allow_always, &rules, &req),
                };
                let (status, by, reason) = match &d {
                    Decision::Allow(by) => ("allowed", Some(*by), None),
                    Decision::Ask(reason) => ("pending", None, *reason),
                };
                // Some providers request permission without a prior tool row.
                // No matching result can prove that side effect finished.
                if !matches!(kind, "read" | "search") && self.rt[&id].unsafe_tools.is_empty() {
                    self.rt.get_mut(&id).unwrap().unsafe_tools.insert(format!("permission:{req_id}"));
                }
                if matches!(d, Decision::Ask(_)) || !self.rt[&id].unsafe_tools.is_empty() {
                    self.block_recovery(&id, true);
                }
                let rule = rule.filter(|_| reason == Some(crate::approvals::ASK_RULE));
                let ev = self.record(
                    &id,
                    json!({"kind": "approval", "id": req_id, "name": name, "toolKind": kind, "input": input, "title": title, "reason": reason, "rule": rule, "status": status, "by": by}),
                );
                match d {
                    Decision::Allow(_) => {
                        if let Some(h) = self.rt.get(&id).and_then(|r| r.handle.as_ref()) {
                            h.permission(&req_id, true, None, false);
                        }
                    }
                    Decision::Ask(_) => {
                        let seq = ev["seq"].as_u64().unwrap_or(0);
                        let tool_seq = self.hide_tool_behind_card(&id, &name, &input);
                        self.rt.get_mut(&id).unwrap().approvals.insert(
                            req_id,
                            PendingApproval { seq, name: name.clone(), title: title.clone(), tool_kind: kind.into(), input, hard: reason.is_some(), question: false, tool_seq, since: Instant::now(), since_ms: now_ms() },
                        );
                        self.set_status(&id, "waiting");
                        self.task_needs_you(&id, &format!("approval to run {name}: {title}"));
                        self.notify_needs_you(&id, &format!("approval to run {name}: {title}"));
                        if self.routine_run_of(&id).is_some() {
                            self.emit_routines(); // the routine shows that its run needs you
                        }
                    }
                }
                self.note_first_frame(&id);
            }
            EngineEvent::Question { id: req_id, questions, .. } => {
                self.block_recovery(&id, true);
                // Never answered by rules or auto mode: the card waits for the user (or a bot).
                let title = questions.get(0).and_then(|q| q.get("question")).and_then(|q| q.as_str()).unwrap_or("question").to_string();
                let ev = self.record(&id, json!({"kind": "question", "id": req_id, "questions": questions, "status": "pending"}));
                let seq = ev["seq"].as_u64().unwrap_or(0);
                let input = json!({"questions": questions});
                let tool_seq = self.hide_tool_behind_card(&id, "AskUserQuestion", &input);
                self.rt.get_mut(&id).unwrap().approvals.insert(
                    req_id.clone(),
                    PendingApproval { seq, name: "AskUserQuestion".into(), title: title.clone(), tool_kind: "question".into(), input, hard: false, question: true, tool_seq, since: Instant::now(), since_ms: now_ms() },
                );
                // nobody watches a routine run: it decides for itself instead of waiting (B22)
                let answered = self.routine_run_of(&id).is_some() && {
                    let answers: Map<String, Value> = questions
                        .as_array()
                        .map(|qs| qs.iter().filter_map(|q| q["question"].as_str()).map(|q| (q.to_string(), json!(runs::UNATTENDED_ANSWER))).collect())
                        .unwrap_or_default();
                    self.answer(&id, &req_id, Value::Object(answers), "routine").is_ok()
                };
                if !answered {
                    self.set_status(&id, "waiting");
                    self.task_needs_you(&id, &format!("an answer to its question: {title}"));
                    self.notify_needs_you(&id, &format!("an answer to its question: {title}"));
                }
                self.note_first_frame(&id);
            }
            EngineEvent::PermissionCancel { id: req_id } => {
                self.cancel_approval(&id, &req_id);
                self.after_approval_change(&id);
            }
            EngineEvent::CodexLimitsChanged => self.quota.changed(),
            EngineEvent::Usage { context, window, input, output, cost } => {
                if let Some(n) = self.store.get_mut(&id) {
                    if let Some(c) = context {
                        n.usage.context = c;
                    }
                    if let Some(w) = window {
                        n.usage.window = w;
                    }
                    if let Some(i) = input {
                        n.usage.input = i;
                    }
                    if let Some(o) = output {
                        n.usage.output = o;
                    }
                    // the engine counts per process: add what it spent since its last count,
                    // so the agent's total runs on across sessions and compactions
                    if let (Some(c), Some(r)) = (cost, self.rt.get_mut(&id)) {
                        n.usage.cost += if c >= r.cost_seen { c - r.cost_seen } else { c };
                        r.cost_seen = c;
                    }
                }
                self.touch(&id);
            }
            EngineEvent::Stop { reason, cost, duration_ms } => {
                if !self.rt.get(&id).is_some_and(|r| r.turn) { return; }
                if reason.starts_with("error") && matches!(self.store.tree.recovery.get(&id),
                    Some(crate::protocol::Recovery::Active { attempts: 1.., .. }))
                {
                    self.recovery_failed(&id, "The engine could not complete the continuation.");
                } else {
                    self.finish_work(&id);
                }
                let stopped = self.rt.get(&id).is_some_and(|r| r.interrupted);
                let reason = if stopped { "stopped".to_string() } else { reason };
                let (tools, started) = {
                    let r = self.rt.get_mut(&id).unwrap();
                    r.turn = false;
                    r.unsafe_tools.clear();
                    r.live_index += 1;
                    (std::mem::take(&mut r.tools), r.turn_started.take())
                };
                if let Some(t) = started {
                    self.metrics.turn.add(t.elapsed().as_secs_f64() * 1000.0);
                }
                // Any tool still marked running is finished as far as the turn goes.
                for (_, (node, seq)) in tools {
                    let mut changes = Map::new();
                    changes.insert("status".into(), json!(if stopped { "stopped" } else { "failed" }));
                    self.update(&node, seq, changes);
                }
                let mut ev = json!({"kind": "stop", "reason": reason});
                if let Some(c) = cost {
                    ev["cost"] = json!(c);
                }
                if let Some(d) = duration_ms {
                    ev["duration_ms"] = json!(d);
                }
                self.record(&id, ev);
                self.emit(json!({"type": "turn", "node": id, "state": "end"}));
                // At the turn boundary, before anything queued goes out: apply a compaction
                // that is ready, or start one if the context is over the threshold or one was
                // asked for. Near the end of the window the queue waits for it.
                self.compact_at_turn_end(&id);
                let alive = self.alive(&id);
                self.set_status(&id, if alive { "idle" } else { "ended" });
                self.arm_idle(&id);
                // every finished turn reports, even when a queued message starts the next one
                let ok = !reason.starts_with("error");
                self.report_up(&id, &reason, ok, cost, duration_ms);
                self.routine_turn_ended(&id, &reason, ok);
                self.routine_reply(&id);
                let waiting = self.store.get(&id).map(|n| !n.queue.is_empty() || n.inbox.iter().any(|i| i["wake"] == true)).unwrap_or(false);
                if waiting && alive && !self.held_for_compaction(&id) {
                    self.flush_queue(&id);
                }
            }
            EngineEvent::Status { text } => {
                if text == "context compacted" {
                    // the engine squashed its own session: the next resume brings the working context back
                    if let Some(n) = self.store.get_mut(&id) {
                        n.context_mark = None;
                    }
                }
                self.record(&id, json!({"kind": "status", "text": text}));
            }
            EngineEvent::Error { message } => {
                if message.starts_with(crate::engines::codex::LOGIN_ERROR) {
                    self.codex_check_health(); // the sign-in card at the top of the chat follows the health
                }
                self.record(&id, json!({"kind": "error", "text": message}));
            }
            EngineEvent::Exit { code } => {
                let (was_turn, pending, retry) = {
                    let r = self.rt.get_mut(&id).unwrap();
                    r.handle = None;
                    let was_turn = std::mem::replace(&mut r.turn, false);
                    // --resume failed (unknown or expired session): the session id was only a hint
                    // ACP negotiation failures must never trigger a second launch with a fresh session.
                    let retry = if was_turn && !r.interrupted && r.resumed && !r.got_init && !self.store.get(&id).is_some_and(|n| n.engine == "antigravity") { r.last_send.take() } else { None };
                    (was_turn, r.approvals.keys().cloned().collect::<Vec<_>>(), retry)
                };
                if let Some((text, images)) = retry.filter(|_| pending.is_empty()) {
                    if let Some(n) = self.store.get_mut(&id) {
                        n.session_id = None;
                    }
                    self.record(&id, json!({"kind": "status", "text": "the engine could not resume its session; started a new one from the working context"}));
                    self.start(&id, false);
                    if self.alive(&id) {
                        self.rt.get_mut(&id).unwrap().turn = true;
                        self.set_status(&id, "working");
                        self.dispatch(&id, text, images);
                        return;
                    }
                }
                if was_turn {
                    self.hold_work(&id);
                    let reason = match code {
                        Some(c) => format!("process exited (code {c})"),
                        None => "process exited".into(),
                    };
                    self.record(&id, json!({"kind": "stop", "reason": reason}));
                    self.emit(json!({"type": "turn", "node": id, "state": "end"}));
                }
                for p in pending {
                    self.cancel_approval(&id, &p);
                }
                if was_turn {
                    let reason = match code {
                        Some(c) => format!("process exited (code {c})"),
                        None => "process exited".into(),
                    };
                    self.report_up(&id, &reason, false, None, None);
                    self.routine_turn_ended(&id, &reason, false);
                }
                // the turn ended without a Stop: a compaction waiting for it is applied now
                self.apply_ready_compaction(&id);
                self.set_status(&id, "ended");
            }
        }
    }

    fn note_first_frame(&mut self, id: &str) {
        let r = self.rt.get_mut(id).unwrap();
        if r.turn && !r.first_frame_seen {
            r.first_frame_seen = true;
            if let Some(t) = r.turn_started {
                self.metrics.first_frame.add(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }

    fn create_subagent(&mut self, parent_id: &str, tool_id: &str, input: &Value) {
        let Some(parent) = self.store.get(parent_id).cloned() else { return };
        let id = self.store.new_id(true);
        let title = input
            .get("description")
            .and_then(|d| d.as_str())
            .map(String::from)
            .or_else(|| input.get("prompt").and_then(|p| p.as_str()).map(|p| p.chars().take(60).collect()))
            .unwrap_or_else(|| "subagent".into());
        let t = now_ms();
        let s = TreeNode {
            workspace: parent.workspace,
            id: id.clone(),
            parent: Some(parent.id.clone()),
            title: title.clone(),
            engine: parent.engine.clone(),
            model: parent.model.clone(),
            effort: parent.effort.clone(),
            perm_mode: parent.perm_mode.clone(),
            allow_always: vec![],
            ask_rules: vec![],
            session_id: None,
            status: "working".into(),
            archived: false,
            readonly: true,
            cwd: parent.cwd.clone(),
            created: t,
            updated: t,
            usage: Usage { window: parent.usage.window, ..Usage::default() },
            queue: vec![],
            queue_revision: crate::automation::random_hex(12),
            queue_solo: 0,
            queued_images: vec![],
            origin: None,
            project: parent.project.clone(),
            branch: parent.branch.clone(),
            own_folder: false,
            profile: None,
            context_mark: None,
            main: false,
            delegated: false,
            codex_perms: None,
            inbox: vec![],
            routine: None,
            parked: None,
        };
        self.store.add(s);
        self.agent_count.store(self.store.tree.nodes.len(), Ordering::Relaxed);
        self.rt.get_mut(parent_id).unwrap().subagents.insert(tool_id.to_string(), id.clone());
        self.record(&id, json!({"kind": "subagent", "id": tool_id, "title": title, "status": "running"}));
        if let Some(p) = input.get("prompt").and_then(|p| p.as_str()) {
            self.record(&id, json!({"kind": "user", "text": p}));
        }
        self.emit_tree();
    }

    fn arm_idle(&mut self, id: &str) {
        let r = self.rt.entry(id.to_string()).or_default();
        r.idle_deadline = if self.idle_minutes == 0 { None } else { Some(Instant::now() + Duration::from_secs(self.idle_minutes * 60)) };
    }

    /// About once a minute: transcripts of agents without a process that nobody looked at for
    /// a while leave memory (they reload from disk), and old closed tasks are pruned (B24).
    fn housekeep(&mut self) {
        if self.housekept.elapsed() < Duration::from_secs(60) {
            return;
        }
        self.housekept = Instant::now();
        let live: HashSet<String> = self.rt.iter().filter(|(_, r)| r.handle.is_some() || r.turn || !r.approvals.is_empty()).map(|(id, _)| id.clone()).collect();
        let dropped = self.store.evict(Duration::from_secs(TRANSCRIPT_IDLE_SECS), |id| live.contains(id));
        if dropped > 0 {
            tracing::debug!("housekeeping: {dropped} idle transcripts left memory, {} loaded", self.store.loaded());
        }
        if self.tasks.prune(now_ms()) {
            self.emit_tasks();
        }
    }

    fn idle_sweep(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .rt
            .iter()
            .filter(|(_, r)| r.idle_deadline.map(|d| d <= now).unwrap_or(false) && !r.turn && r.approvals.is_empty() && r.handle.as_ref().map(|h| h.is_alive()).unwrap_or(false))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            let reason = format!("ended after {} idle minutes", self.idle_minutes);
            self.end(&id, &reason);
        }
        // idle after a restart, with no process yet: ended quietly when its idle time is up
        let restored: Vec<String> = self
            .rt
            .iter()
            .filter(|(id, r)| r.idle_deadline.is_some_and(|d| d <= now) && r.handle.is_none() && !r.turn && self.store.get(id).is_some_and(|n| n.status == "idle"))
            .map(|(id, _)| id.clone())
            .collect();
        for id in restored {
            self.set_status(&id, "ended");
        }
        for r in self.rt.values_mut() {
            if r.idle_deadline.map(|d| d <= now).unwrap_or(false) && r.handle.is_none() {
                r.idle_deadline = None;
            }
        }
    }

    /// The host is stopping: every engine is asked to end (its stdin closes); one still
    /// running after a moment is killed with everything it started, so no engine CLI, MCP
    /// server or tool process outlives the console (START).
    fn shutdown(&mut self) {
        self.doc_shutdown();
        if self.store.tree.upgrade.is_none() {
            for state in self.store.tree.recovery.values_mut() {
                *state = crate::protocol::Recovery::Held;
            }
            self.store.mark_dirty();
        }
        let mut ending = vec![];
        for (id, r) in self.rt.iter_mut() {
            if let Some(h) = r.handle.take() {
                h.end();
                ending.push(h);
                // an idle agent stays idle across the restart (B28)
                if let Some(n) = self.store.get_mut(id).filter(|n| n.status != "idle") {
                    n.status = "ended".into();
                }
            }
        }
        self.store.flush_tree();
        // waited on through the OS: this actor's runtime is blocked meanwhile
        let deadline = Instant::now() + Duration::from_millis(1500);
        for pid in ending.iter().filter_map(|h| h.pid) {
            if !crate::wait_process_exit(pid, deadline.saturating_duration_since(Instant::now())) {
                crate::kill_process_tree(pid);
            }
        }
    }
}

/// An agent as browsers get it: without its inbox (notes waiting for its next turn, which
/// the UI never shows and which grew every whole-tree frame, B24).
fn node_for_browser(n: &TreeNode) -> Value {
    let mut v = json!(n);
    if let Some(o) = v.as_object_mut() {
        o.remove("inbox");
        o.remove("queued_images");
    }
    v
}

/// A one-line excerpt of a message, for a note.
fn excerpt(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 200 {
        format!("{}Ã¢â‚¬Â¦", one.chars().take(200).collect::<String>())
    } else {
        one
    }
}

fn clip(s: &str) -> String {
    const MAX: usize = 4000;
    if s.len() > MAX {
        let cut = s.char_indices().map(|(i, _)| i).take_while(|&i| i <= MAX).last().unwrap_or(0);
        format!("{}\n... ({} more chars)", &s[..cut], s.len() - cut)
    } else {
        s.to_string()
    }
}

/// Engines that are handed the console's MCP endpoint and token and add it themselves: omp
/// (its own mcp.json), Codex (-c overrides, the token in an environment variable) and the ACP engines
/// (an ACP McpServer in session/new). Claude gets a per-agent --mcp-config file instead.
pub(crate) fn engine_writes_console_mcp(engine: &str) -> bool {
    matches!(engine, "omp" | "codex" | "grok" | "antigravity")
}

fn has_system_prompt(engine: &str) -> bool {
    matches!(engine, "claude" | "omp" | "codex")
}

/// The harness contract for prompts. Engines with a system-prompt slot (claude, omp, codex)
/// get the console's tool preamble and the profile (memory and facts included) there; the
/// others (grok, antigravity, mock) get both in the working context ahead of their first message.
/// Returns (system prompt, profile for the working context).
pub(crate) fn session_prompts(engine: &str, console_prompt: Option<String>, profile: String) -> (Option<String>, Option<String>) {
    let all = match console_prompt {
        Some(s) => format!("{s}\n\n{profile}"),
        None => profile,
    };
    if has_system_prompt(engine) {
        (Some(all), None)
    } else {
        (None, Some(all))
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn codex_project_role_uses_developer_instructions_without_replaying_history() {
        let node = json!({
            "id":"project", "title":"Codex Main", "parent":null, "main":false,
            "engine":"codex", "model":"mock", "effort":"", "perm_mode":"auto"
        });
        let root: TreeNode = serde_json::from_value(node.clone()).unwrap();
        let role = delegate::coordinator(&root).unwrap();
        let (sys, ctx) = session_prompts(&root.engine, Some(tools::CONSOLE_PROMPT.into()), role.prompt());
        let instructions = sys.unwrap();
        assert!(instructions.contains("this project's coordinator") && instructions.contains("actionable feedback"));
        assert!(ctx.is_none());
        assert_eq!(compact::context_mark("thread", 1, "codex", Some(role)), "thread#1");
        for (field, value) in [
            ("parent", json!("parent")), ("routine", json!("run")), ("readonly", json!(true)),
            ("delegated", json!(true)), ("title", json!("Main")), ("workspace", json!("life_admin")),
        ] {
            let mut variant = node.clone();
            variant[field] = value;
            let other: TreeNode = serde_json::from_value(variant).unwrap();
            assert!(delegate::coordinator(&other).is_none(), "{field}");
        }
    }

    #[test]
    fn roadmap_guidance_reaches_every_console_engine() {
        for engine in ["claude", "omp", "codex", "grok"] {
            let (sys, ctx) = session_prompts(engine, Some(tools::CONSOLE_PROMPT.into()), String::new());
            let prompt = sys.or(ctx).unwrap();
            for rule in ["roadmap", "task_list(scope='tree')", "task_update", "scope='self'", "status='queued'", "personal Mine", "Do not start or delegate"] {
                assert!(prompt.contains(rule), "{engine} missing {rule}");
            }
        }
    }

    /// Every real engine gets the console's tools, and the memory facts reach each one: in
    /// the system prompt where it has one, else in the working context.
    #[test]
    fn every_engine_gets_tools_and_the_facts_block() {
        let profile = "Persona: x\n\nYour memory (m.md):\n...\n\nMemory facts (1 saved, ...):\nBehavior rules:\n- [f1] Use bun".to_string();
        for e in ["claude", "omp", "codex"] {
            let (sys, ctx) = session_prompts(e, Some("You are running inside Agent Console.".into()), profile.clone());
            let sys = sys.unwrap();
            assert!(sys.starts_with("You are running inside Agent Console.") && sys.contains("- [f1] Use bun"), "{e}");
            assert!(ctx.is_none(), "{e}");
        }
        let (sys, ctx) = session_prompts("grok", Some("You are running inside Agent Console.".into()), profile.clone());
        assert!(sys.is_none());
        let ctx = ctx.unwrap();
        assert!(ctx.starts_with("You are running inside Agent Console.") && ctx.contains("- [f1] Use bun"));
        let (sys, ctx) = session_prompts("mock", None, profile.clone());
        assert!(sys.is_none() && ctx.unwrap().contains("Memory facts"));
        assert!(["omp", "codex", "grok", "antigravity"].iter().all(|e| engine_writes_console_mcp(e)));
        assert!(!engine_writes_console_mcp("claude") && !engine_writes_console_mcp("mock"));
    }
}
