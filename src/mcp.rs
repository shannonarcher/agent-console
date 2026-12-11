//! MCP endpoint: `POST /mcp`, Streamable HTTP with plain JSON responses (no SSE).
//! Hand-rolled JSON-RPC, since the surface is small: initialize, ping, tools/list,
//! tools/call. Every tool is executed by the agent manager, the same actor the
//! browser talks to, so whatever a bot does shows up in the console immediately.
//!
//! Security: bearer token (stored in `state/mcp-token`, never in the repo), any
//! request carrying an Origin header is refused (browsers), and the Host header
//! must be a loopback name on the server's own port (DNS rebinding).
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::server::AppState;

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Reads `state/mcp-token`, creating it on first run. 256 bits from the OS-seeded
/// hasher state; no extra dependency needed for a loopback token.
pub fn load_or_create_token(state_dir: &Path) -> String {
    let path = state_dir.join("mcp-token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            return t;
        }
    }
    let mut token = String::new();
    for _ in 0..4 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        token.push_str(&format!("{:016x}", h.finish()));
    }
    let _ = std::fs::create_dir_all(state_dir);
    if let Err(e) = std::fs::write(&path, &token) {
        tracing::error!("could not save {}: {e}", path.display());
    }
    token
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn host_ok(headers: &HeaderMap, port: u16) -> bool {
    let Some(h) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else { return false };
    let (name, p) = match h.rsplit_once(':') {
        Some((n, p)) if !p.contains(']') => (n, p.parse::<u16>().ok()),
        _ => (h, None),
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]") && p == Some(port)
}

fn tool(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": desc, "inputSchema": {"type": "object", "properties": props, "required": required}})
}

/// The names of the console's MCP tools.
pub fn tool_names() -> Vec<String> {
    tools().as_array().map(|a| a.iter().filter_map(|t| t["name"].as_str().map(String::from)).collect()).unwrap_or_default()
}

fn tools() -> Value {
    let node = json!({"type": "string", "description": "Agent id, e.g. a3"});
    let s = |d: &str| json!({"type": "string", "description": d});
    json!([
        tool("list_agents", "List the agents in the console tree (id, parent, title, engine, model, status, pending approvals).",
            json!({"include_archived": {"type": "boolean"}, "parent": s("Only children of this agent id")}), &[]),
        tool("get_agent", "Status of one agent: state, usage, pending approvals and its latest reply since the last user message.",
            json!({"node": node}), &["node"]),
        tool("read_transcript", "Recent transcript events of an agent, oldest first. Use `before` (a seq number) to page back. For older history prefer history_search and history_read.",
            json!({"node": node, "limit": {"type": "integer", "description": "1-200, default 20"}, "before": {"type": "integer"}}), &["node"]),
        tool("history_search", "Full-text search (SQLite FTS5) of the full, never-compacted history of an agent (default: you). scope=subtree also searches its descendants, including removed ones. Words must all match; the last word matches as a prefix; \"quoted phrases\" match exactly. Hits: {node, seq, ts, kind, snippet}; read around one with history_read.",
            json!({
                "query": s("Words or \"a phrase\""),
                "node": s("Agent id (default: you). Must be you or one of your descendants"),
                "scope": {"type": "string", "enum": ["self", "subtree"], "description": "Default self"},
                "limit": {"type": "integer", "description": "1-50, default 20"},
                "after": {"type": "integer", "description": "Only events after this seq (or unix ms timestamp)"},
                "before": {"type": "integer", "description": "Only events before this seq (or unix ms timestamp)"}
            }), &["query"]),
        tool("history_read", "Raw events of an agent's full history (default: you), oldest first, tool results trimmed. Pass seq (and around, default 10) or from_seq/to_seq (at most 80 events).",
            json!({
                "node": s("Agent id (default: you); you or a descendant, removed ones included"),
                "seq": {"type": "integer"}, "around": {"type": "integer"},
                "from_seq": {"type": "integer"}, "to_seq": {"type": "integer"}
            }), &[]),
        tool("memory_read", "Read an agent's notes file (default: yours, state/agents/<id>/memory.md).",
            json!({"node": s("Agent id (default: you)")}), &[]),
        tool("memory_write", "Replace an agent's notes file (default: yours) with `text`. Read it first and keep what is still true.",
            json!({"node": s("Agent id (default: you)"), "text": s("The whole new file")}), &["text"]),
        tool("compact", "Compact the working context: older turns are folded into a summary, the recent turns stay verbatim, and the next message starts a fresh engine session from that. Starts at the end of the current turn (or now, if the agent is idle); a model writes the summary in the background and the switch to the new session happens at the next turn boundary. The full history stays searchable. Another agent can be compacted only if it is at or above the compaction threshold itself.",
            json!({"node": s("Agent id (default: you)")}), &[]),
        tool("spawn_agent", "Start a new interactive agent in the console and optionally give it a first prompt. It appears as a child of the calling agent (or of `parent`) and the user can open and steer it. Use wait_for_agent to collect its reply.",
            json!({
                "prompt": s("First message for the agent"),
                "title": s("Tab title"),
                "engine": {"type": "string", "enum": ["claude", "grok", "omp", "mock"], "description": "Defaults to the caller's engine"},
                "model": s("Model name, engine specific"),
                "effort": {"type": "string", "enum": ["low", "medium", "high"]},
                "cwd": s("Project folder. The agent works in its own git worktree of it (default: the parent's folder; none and no parent: a new project folder). A missing or empty folder is used directly"),
                "git_init": {"type": "boolean", "description": "Whether a missing or empty cwd is git-initialised (default true). false: use it as a plain folder"},
                "mode": {"type": "string", "enum": ["auto", "ask"], "description": "Permission mode; defaults to the parent's"},
                "parent": s("Parent agent id; defaults to the caller")
            }), &[]),
        tool("delegate", "Hand a task to a new Claude Code child that works in its own git worktree of a project, and keep going: this returns at once. When the child's turn ends, its final message is posted into your chat as a [child finished] message and you get a turn to relay it. Do not wait or watch. The user can open the child from the tree and talk to it; you get a [note] when they do.",
            json!({
                "brief": s("The task, self-contained: goal, constraints, what done means. Ask it to commit on its branch and report."),
                "project": s("Project folder: a name under the projects folder (see list_projects) or an absolute path. The child gets its own worktree; the main checkout is never touched. Default: your own project"),
                "title": s("Short human title, a few words with the project first, e.g. \"units-cli: --list flag\". It names the child's tab and branch; always pass one"),
                "model": s("Model, e.g. opus, sonnet, haiku (default: opus)"),
                "effort": {"type": "string", "enum": ["low", "medium", "high"]},
                "mode": {"type": "string", "enum": ["auto", "ask"], "description": "Permission mode; defaults to yours"}
            }), &["brief"]),
        tool("message_child", "Send a message to one of your children (or deeper descendants), prefixed with your name so it knows it is from you. If it is mid-turn the message waits for the turn to end; now=true interrupts the turn and sends it at once.",
            json!({"node": node, "text": s("Message text"), "now": {"type": "boolean"}}), &["node", "text"]),
        tool("stop_child", "Stop a child's current turn (an interrupted turn does not report). end=true also ends its process; resume_child continues it later.",
            json!({"node": node, "end": {"type": "boolean"}}), &["node"]),
        tool("resume_child", "Resume an ended child (its session continues), optionally with a message.",
            json!({"node": node, "text": s("Optional message")}), &["node"]),
        tool("list_projects", "Project folders under the console's projects folder (name, path, whether it is a git repo).", json!({}), &[]),
        tool("inspect_child", "What one of your children (or deeper descendants) is doing right now, without messaging it: a one-line summary, its status and task, the tool running now (and for how long) or the approval or question it is waiting on, its last tool calls, the tail of its log, queued messages and its own children. Use it to answer \"what is it doing / stuck on?\".",
            json!({"node": node, "tools": {"type": "integer", "description": "Recent tool calls to list, 1-40, default 8"}, "log": {"type": "integer", "description": "Recent log events, 1-60, default 12"}}), &["node"]),
        tool("redirect_child", "Change a child's course in one go: stops its current turn (it does not report; its busy children stop too) and gives it a replacement brief, which starts its next turn. The old and new brief are recorded in its history and its task keeps going under the new brief. An ended child is resumed.",
            json!({"node": node, "brief": s("The replacement brief, self-contained")}), &["node", "brief"]),
        tool("task_list", "Tasks of you and your descendants: every delegation is one (status queued, working, needs_you, done, failed, stopped, plus a one-line update). Open ones and those closed in the last day; closed=true for all.",
            json!({"closed": {"type": "boolean"}}), &[]),
        tool("task_create", "Create a task for work you do yourself (delegations get one automatically), shown in the user's task panel. Set it done with task_update when finished.",
            json!({"title": s("Short title"), "update": s("One-line status update"), "status": {"type": "string", "enum": ["queued", "working"], "description": "Default working"}}), &["title"]),
        tool("task_update", "Rewrite a task's one-line update and/or status. Without task: your own delegated task (children: use this for progress updates at real milestones, not every step). A parent may update its descendants' tasks.",
            json!({"task": s("Task id, e.g. t3 (default: your own task)"), "update": s("One-line status update"), "status": {"type": "string", "enum": ["queued", "working", "needs_you", "done", "failed", "stopped"]}, "title": s("New title")}), &[]),
        tool("send_message", "Send a message to an agent. If it is mid-turn the message is queued and goes out when the turn ends. Ended agents are resumed.",
            json!({"node": node, "text": s("Message text")}), &["node", "text"]),
        tool("wait_for_agent", "Block until an agent stops working (idle, waiting for approval, or ended) or the timeout passes, then return get_agent's result.",
            json!({"node": node, "timeout_seconds": {"type": "integer", "description": "1-300, default 60"}}), &["node"]),
        tool("interrupt", "Interrupt the agent's current turn.", json!({"node": node}), &["node"]),
        tool("end_agent", "Stop the agent's process. It can be resumed later.", json!({"node": node}), &["node"]),
        tool("resume_agent", "Restart an ended agent, resuming its session.", json!({"node": node}), &["node"]),
        tool("archive_agent", "Archive an agent and its children (ends them first). Pass archived=false to restore.",
            json!({"node": node, "archived": {"type": "boolean"}}), &["node"]),
        tool("delete_agent", "Delete an agent and its children from the console. Only agents spawned through MCP can be deleted.",
            json!({"node": node}), &["node"]),
        tool("list_sections", "The user's sidebar sections in order (id, name, collapsed, agents) and the top-level agents in no section. Only top-level agents are placed; children show under their parent, the main bot in Pinned.",
            json!({}), &[]),
        tool("section_create", "Create a sidebar section, optionally moving top-level agents into it. Returns its id.",
            json!({"name": s("Section name"), "agents": {"type": "array", "items": {"type": "string"}, "description": "Top-level agent ids to move in"}, "position": {"type": "integer", "description": "0-based place among the sections (default: last)"}}), &["name"]),
        tool("section_rename", "Rename a sidebar section.", json!({"section": s("Section id, or its name if unique"), "name": s("New name")}), &["section", "name"]),
        tool("section_delete", "Delete a sidebar section. Its agents move to the unsectioned list; nothing is archived or deleted.",
            json!({"section": s("Section id, or its name if unique")}), &["section"]),
        tool("move_to_section", "Move a top-level agent into a section, or out of every section (section omitted or \"none\"). A child id is refused: children stay under their parent.",
            json!({"node": node, "section": s("Section id or unique name; omit or \"none\" for no section"), "position": {"type": "integer", "description": "0-based place in that list (default: last)"}}), &["node"]),
        tool("reorder_sections", "Put sidebar sections in this order; sections left out follow in their current order.",
            json!({"order": {"type": "array", "items": {"type": "string"}, "description": "Section ids or unique names"}}), &["order"]),
        tool("rename_agent", "Change an agent's tab title.", json!({"node": node, "title": s("New title")}), &["node", "title"]),
        tool("set_mode", "Set permission mode for an agent and its children.",
            json!({"node": node, "mode": {"type": "string", "enum": ["auto", "ask"]}}), &["node", "mode"]),
        tool("set_model", "Change an agent's model and/or effort; takes effect on its next start.",
            json!({"node": node, "model": s("Model name"), "effort": {"type": "string", "enum": ["low", "medium", "high"]}}), &["node"]),
        tool("set_cwd", "Change an agent's working directory (absolute, or relative to its current one). The directory must exist. Takes effect on its next start; the session resumes there. An agent mid-turn, including the caller itself, keeps its old directory until it is restarted (end_agent then resume_agent).",
            json!({"node": node, "cwd": s("New working directory")}), &["node", "cwd"]),
        tool("list_pending_approvals", "Approval requests and questions waiting on an answer, optionally for one agent. Questions have kind \"question\" and their questions in input.questions; answer them with answer_question.",
            json!({"node": node}), &[]),
        tool("approve", "Answer a pending approval request of another agent. Hard-deny requests (git push, env files, rm -rf ...) can only be denied here; the user must allow them in the console.",
            json!({"node": node, "id": s("Approval id from list_pending_approvals"), "decision": {"type": "string", "enum": ["allow", "always", "deny"]}, "message": s("Optional note back to the agent on deny")}),
            &["node", "id", "decision"]),
        tool("routine_create", "Create a routine: a saved prompt plus a trigger, owned by you (or `owner`). When it fires, a fresh short-lived child of the owner does the work with the owner's memory, and its final message lands in the owner's chat as a routine report (mode=direct instead sends the prompt into the owner's own conversation). Turn natural language into a trigger yourself: \"every weekday at 8am\" is schedule \"0 8 * * 1-5\"; \"every 10 minutes\" is \"*/10 * * * *\"; \"in 2 minutes\" is in_minutes 2; \"tomorrow at 9\" is at \"YYYY-MM-DD 09:00\". Times are in `timezone` (default America/Chicago). quiet=true lets a run end silently when there is nothing worth reporting. A webhook routine returns its URL, its secret (shown once) and a curl line. A poll trigger (a command checked for new events) can only be set up by the user, in the console.",
            json!({
                "name": s("Short name, e.g. pin-drop CI check"),
                "prompt": s("What each run should do and report, self-contained"),
                "schedule": s("5-field cron: minute hour day-of-month month day-of-week"),
                "timezone": s("IANA timezone for schedule and at (default America/Chicago)"),
                "flexible_minutes": {"type": "integer", "description": "Random delay of up to this many minutes per fire; also how late a fire missed while the console was down may still run"},
                "at": s("One-off time: \"YYYY-MM-DD HH:MM\" in the timezone, or RFC 3339"),
                "in_minutes": {"type": "number", "description": "One-off, this many minutes from now"},
                "webhook": {"type": "boolean", "description": "Fire on POST /hooks/{id}; the request body is passed into the run"},
                "trigger": {"type": "object", "description": "A trigger object instead of schedule/at/webhook. Watch: {\"kind\": \"watch\", \"source\": \"http\", \"url\": \"https://...\", \"pointer\": \"/total_count\", \"every\": 5, \"on\": \"change\"|\"increase\"} or {\"kind\": \"watch\", \"source\": \"command\", \"command\": \"git -C C:/repo rev-parse main\", \"cwd\": \"...\", \"every\": 5}: checks every `every` minutes (default 5, at least 1) and fires when the value changes (or only goes up); the first watch only records a baseline; the run gets the old and new value. Message: {\"kind\": \"message\", \"node\": \"a1\", \"pattern\": \"deploy|release\", \"from\": \"user\"|\"agent\"|\"any\"}: fires when a matching message (case-insensitive regex) lands in that agent's chat; the run gets the message"},
                "headers": s("Watch (http) only: request headers, \"Name: value\" per line, stored as a secret (never shown again); empty removes them"),
                "quiet": {"type": "boolean", "description": "End silently when there is nothing to report"},
                "card_timeout_minutes": {"type": "number", "description": "A run waiting this long on an approval card is stopped and fails (default 10; 0 waits for the user). Questions in a run are answered \"decide yourself\" at once"},
                "mode": {"type": "string", "enum": ["child", "direct"], "description": "child (default): a fresh child reports into the chat; direct: a turn in the owner's conversation"},
                "model": s("Model for run children (default: sonnet for Claude)"),
                "project": s("Run in a git worktree of this project (default: the routine's scratch folder)"),
                "expires": s("Switch off after this time (\"YYYY-MM-DD HH:MM\" or RFC 3339)"),
                "expires_in_days": {"type": "number"},
                "enabled": {"type": "boolean"},
                "owner": s("Agent id that owns it (default: you)")
            }), &["prompt"]),
        tool("routine_update", "Change a routine (any field of routine_create; give a new trigger to replace the old one).",
            json!({
                "id": s("Routine id, e.g. rt-1a2b3c4d"),
                "name": s("New name"), "prompt": s("New prompt"), "schedule": s("New cron"), "timezone": s("Timezone"),
                "flexible_minutes": {"type": "integer"}, "at": s("New one-off time"), "in_minutes": {"type": "number"},
                "webhook": {"type": "boolean"}, "quiet": {"type": "boolean"}, "mode": {"type": "string", "enum": ["child", "direct"]},
                "trigger": {"type": "object", "description": "A trigger object instead of schedule/at/webhook. Watch: {\"kind\": \"watch\", \"source\": \"http\", \"url\": \"https://...\", \"pointer\": \"/total_count\", \"every\": 5, \"on\": \"change\"|\"increase\"} or {\"kind\": \"watch\", \"source\": \"command\", \"command\": \"git -C C:/repo rev-parse main\", \"cwd\": \"...\", \"every\": 5}: checks every `every` minutes (default 5, at least 1) and fires when the value changes (or only goes up); the first watch only records a baseline; the run gets the old and new value. Message: {\"kind\": \"message\", \"node\": \"a1\", \"pattern\": \"deploy|release\", \"from\": \"user\"|\"agent\"|\"any\"}: fires when a matching message (case-insensitive regex) lands in that agent's chat; the run gets the message"},
                "headers": s("Watch (http) only: request headers, \"Name: value\" per line, stored as a secret (never shown again); empty removes them"),
                "model": s("Model (empty: default)"), "project": s("Project (empty: scratch folder)"), "expires": s("Expiry (empty: none)"), "enabled": {"type": "boolean"},
                "card_timeout_minutes": {"type": "number", "description": "Minutes a run may wait on an approval card (null: default 10; 0: no limit)"}
            }), &["id"]),
        tool("routine_pause", "Pause a routine (it keeps its settings and history).", json!({"id": s("Routine id")}), &["id"]),
        tool("routine_resume", "Resume a paused routine.", json!({"id": s("Routine id")}), &["id"]),
        tool("routine_delete", "Delete a routine.", json!({"id": s("Routine id")}), &["id"]),
        tool("routine_list", "Your routines (and your descendants'): trigger in plain words, next run, enabled, and the last few runs with their outcome (reported, quiet, failed, skipped) and summary.", json!({}), &[]),
        tool("routine_run", "Run a routine now (its schedule is unchanged).", json!({"id": s("Routine id")}), &["id"]),
        tool("list_skills", "The shared skills library: reusable how-tos every agent can load (name, description, when to use). `query` filters by words.",
            json!({"query": s("Optional words to filter by")}), &[]),
        tool("load_skill", "Load a skill before doing a task it fits: returns its steps (body), its folder and its helper files (read them with your file tools). Recorded as a use.",
            json!({"name": s("Skill name, e.g. repo-status-check")}), &["name"]),
        tool("save_skill", "Create or rewrite a skill in the shared library (every agent sees it in its catalog from its next start, and the main chat gets a card). Save a procedure that worked and will be needed again; improve one that was wrong or incomplete. Fields left out keep their old value.",
            json!({
                "name": s("Kebab-case name, e.g. release-notes (a name with spaces is turned into one)"),
                "title": s("Human title (default: the name)"),
                "description": s("One line: what it does"),
                "when_to_use": s("One line: when an agent should load it"),
                "body": s("The steps, in Markdown: concrete commands, checks, pitfalls, what to report"),
                "files": {"type": "object", "description": "Helper files to write in the skill's folder: relative path -> text (null removes one)"},
                "why": s("Why you are saving or changing it (shown to the user)")
            }), &["name", "why"]),
        tool("delete_skill", "Delete a skill from the shared library.", json!({"name": s("Skill name"), "why": s("Why")}), &["name", "why"]),
        tool("archive_finished", "Tidy up: archive your descendants whose job is done (task done after their report, or a draft PR opened and pushed). Archiving stops the child's process; its branch, transcript and memory stay, its worktree is removed only if nothing in it would be lost (all on a remote, or the repo has no remote and it is clean), and the user can restore it. Never archives one that is working, waiting on the user, has messages queued or children still working, or (in a repo with a remote) has uncommitted or unpushed changes; those are listed under `kept` with the reason. Pass node for one child; dry_run to only see what would happen.",
            json!({"node": s("One descendant (default: all your finished descendants)"), "dry_run": {"type": "boolean"}}), &[]),
        tool("open_draft_pr", "Close out finished coding work as a DRAFT pull request. For an agent in its own git worktree (a delegated coding child): commits anything uncommitted, runs the package's checks (its `check` script, else lint/typecheck/test, else cargo test; `checks` overrides), pushes only your own agent/* branch and opens a draft PR into the branch your work started from (or updates your open PR). Returns when done (checks can take minutes). Never marks the PR ready and never merges. Failing checks: nothing is pushed. Push or gh problems are reported plainly; the branch is kept.",
            json!({
                "title": s("Readable title saying what the change does, e.g. \"Show the country next to each capital\" (no bare numbers or branch names)"),
                "summary": s("Two or three sentences: the problem and the fix"),
                "changes": {"type": "array", "items": {"type": "string"}, "description": "What changed, one line each"},
                "follow_ups": {"type": "array", "items": {"type": "string"}, "description": "Left for later, open questions, risks"},
                "dir": s("Package folder to run the checks in (default: your working folder; the nearest package.json or Cargo.toml up from it)"),
                "checks": {"type": "array", "items": {"type": "string"}, "description": "Commands to run instead of the detected checks"},
                "base": s("Branch to open the PR against (default: the branch your worktree started from)"),
                "allow_failing": {"type": "boolean", "description": "Open the draft even if checks fail (say why in follow_ups)"},
                "node": s("Agent id (default: you; a parent may close out a descendant)")
            }), &["title", "summary"]),
        tool("answer_question", "Answer another agent's pending question (from list_pending_approvals, kind \"question\"). An agent cannot answer its own.",
            json!({"node": node, "id": s("Question id from list_pending_approvals"), "answers": {"type": "object", "description": "Question text -> chosen option label (a list of labels for multi-select, or free text)"}}),
            &["node", "id", "answers"]),
    ])
}

fn rpc_ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_err(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn call_manager(s: &AppState, caller: Option<String>, tool: &str, args: Value) -> Result<Value, String> {
    s.link.mcp(caller, tool, args).await
}

async fn wait_for_agent(s: &AppState, caller: Option<String>, args: &Value) -> Result<Value, String> {
    let secs = args.get("timeout_seconds").and_then(|v| v.as_u64()).unwrap_or(60).clamp(1, 300);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let get_args = json!({"node": args.get("node")});
    loop {
        let mut v = call_manager(s, caller.clone(), "get_agent", get_args.clone()).await?;
        let status = v.get("status").and_then(|x| x.as_str()).unwrap_or("");
        if status != "working" || Instant::now() >= deadline {
            v["timed_out"] = json!(status == "working");
            return Ok(v);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn handle_one(s: &AppState, caller: Option<String>, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let Some(id) = id else { return None }; // a notification: no reply
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let want = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
            let version = PROTOCOL_VERSIONS.iter().find(|v| **v == want).unwrap_or(&PROTOCOL_VERSIONS[0]);
            rpc_ok(&id, json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "agent-console", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Control Agent Console: spawn, steer and supervise agents. Everything you do appears live in the user's console tree.",
            }))
        }
        "ping" => rpc_ok(&id, json!({})),
        "tools/list" => rpc_ok(&id, json!({"tools": tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let known = tools().as_array().map(|a| a.iter().any(|t| t["name"] == name.as_str())).unwrap_or(false);
            if !known {
                return Some(rpc_err(&id, -32602, &format!("unknown tool: {name}")));
            }
            let res = if name == "wait_for_agent" { wait_for_agent(s, caller, &args).await } else { call_manager(s, caller, &name, args).await };
            match res {
                Ok(v) => rpc_ok(&id, json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}], "isError": false})),
                Err(e) => rpc_ok(&id, json!({"content": [{"type": "text", "text": e}], "isError": true})),
            }
        }
        _ => rpc_err(&id, -32601, &format!("method not found: {method}")),
    })
}

pub async fn handle(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if headers.contains_key(header::ORIGIN) || !host_ok(&headers, s.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let bearer = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !ct_eq(bearer, &s.mcp_token) {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")]).into_response();
    }
    let caller = headers.get("x-console-node").and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return json_response(&rpc_err(&Value::Null, -32700, "parse error"));
    };
    let reply = match &msg {
        Value::Array(items) => {
            let mut out = vec![];
            for m in items {
                if let Some(r) = handle_one(&s, caller.clone(), m).await {
                    out.push(r);
                }
            }
            if out.is_empty() { None } else { Some(Value::Array(out)) }
        }
        m => handle_one(&s, caller, m).await,
    };
    match reply {
        Some(v) => json_response(&v),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn json_response(v: &Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_stable_and_long() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create_token(dir.path());
        assert_eq!(a.len(), 64);
        assert_eq!(a, load_or_create_token(dir.path()));
        let other = tempfile::tempdir().unwrap();
        assert_ne!(a, load_or_create_token(other.path()));
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "abcd"));
    }

    #[test]
    fn host_header() {
        let mk = |h: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::HOST, h.parse().unwrap());
            m
        };
        assert!(host_ok(&mk("127.0.0.1:4810"), 4810));
        assert!(host_ok(&mk("localhost:4810"), 4810));
        assert!(!host_ok(&mk("evil.example:4810"), 4810));
        assert!(!host_ok(&mk("127.0.0.1:4811"), 4810));
    }

    #[test]
    fn every_tool_has_a_schema() {
        for t in tools().as_array().unwrap() {
            assert!(t["name"].is_string() && t["description"].is_string());
            assert_eq!(t["inputSchema"]["type"], "object");
        }
    }
}
