//! MCP tool implementations. A child module of `agents` so it can use the manager's
//! private state; every tool runs on the manager task, in order with UI ops and
//! engine events, so there is exactly one code path for "the UI did it" and "a bot did it".
use serde_json::{json, Value};

use super::Manager;
use crate::protocol::TreeNode;

pub const CONSOLE_PROMPT: &str = "You are running inside Agent Console. To hand off work, use the console MCP tools. \
`delegate` (project, brief) starts a child in its own git worktree and returns at once; the child's final message comes back into \
your chat as a [child finished] message when it is done, so you never wait for it. message_child, stop_child and resume_child steer \
your children; inspect_child shows what one is doing right now, redirect_child stops it and replaces its brief. Delegations are tasks in \
the user's Tasks panel. Use task_create for your own longer work. \
Tasks is the project roadmap. When asked to add something to the roadmap, call task_list(scope='tree') first. \
Use task_update with the matching project task's id if it exists, preserving its status. Otherwise call task_create \
with scope='self', status='queued' and a short title naming the project and item. Use the project's agent as owner when it is a descendant. \
Keep project work out of personal Mine (scope='user') and never make a parallel roadmap. A planning request alone only records the item. \
Do not start or delegate the work until asked. \
Each child is a real, interactive agent in the user's console tree, and the user can open it and talk to it. The \
built-in Task/Agent subagent tool is disabled here. Main stays available by using `delegate` for handoffs and answering quick questions directly. \
To act on a timetable or on outside events, use routines (routine_create: a cron schedule, a one-off time or a webhook; each run's report lands in the owner's chat). \
The skills library (list_skills, load_skill, save_skill) holds reusable how-tos shared by every agent: load one before a task it fits, \
and save a procedure that worked and will be needed again. A coding child in its own worktree closes out with open_draft_pr: the console runs \
the checks, pushes its agent/* branch and opens a draft PR. archive_finished tidies up children whose job is \
done (report delivered or draft PR pushed): it stops them and archives them, keeping branch, transcript and memory. \
The console keeps your full history: when your context is compacted you continue from a summary plus the recent turns, and history_search (full-text) and \
history_read (raw events by seq) find any earlier detail, also in your children's histories. Keep durable notes with memory_read / memory_write. Typed memory facts (memory_remember, memory_recall, memory_forget, memory_list) are shared by every agent and every harness: save one short fact per call when you learn something lasting about the user (type user_profile), how they want work done (behavior), a person, or a workstream; recall before asking the user something they may have told another agent. compact asks for a compaction at the end of your turn. \
Your standing doc (standing_doc) is pinned above your chat for the user to come back to: when you start a dev server or game, get a localhost or \
Vercel preview URL, or work out the command that starts or restarts what you are building, record it there (upsert_link, upsert_action with its \
folder) and keep it current, removing what is stale; short notes on how to run and test things go in set_notes. The user runs actions with one \
click after confirming them, so they never have to ask you for the link again.";

fn clip_to(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let cut = s.char_indices().map(|(i, _)| i).take_while(|&i| i <= max).last().unwrap_or(0);
    format!("{}\n... ({} more chars)", &s[..cut], s.len() - cut)
}

/// One transcript event, trimmed for a tool result.
pub(super) fn compact_event(ev: &Value) -> Value {
    let kind = ev.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    let mut out = json!({"seq": ev.get("seq"), "kind": kind});
    let o = out.as_object_mut().unwrap();
    let text = |k: &str| ev.get(k).and_then(|v| v.as_str()).map(|s| json!(clip_to(s, 3000)));
    match kind {
        "user" | "text" | "thinking" | "status" | "error" | "compaction" | "child_report" | "child_note" | "progress" => {
            if let Some(t) = text("text") {
                o.insert("text".into(), t);
            }
        }
        "tool_call" | "approval" => {
            for k in ["name", "title", "status"] {
                if let Some(v) = ev.get(k) {
                    o.insert(k.into(), v.clone());
                }
            }
        }
        "stop" => {
            if let Some(v) = ev.get("reason") {
                o.insert("reason".into(), v.clone());
            }
        }
        _ => {}
    }
    out
}

impl Manager {
    /// Writes the per-agent MCP config (url, bearer token, node id) and returns its path.
    /// A file, not command-line text, so the token never shows up in a process list.
    pub(super) fn write_mcp_config(&self, id: &str, url: &str, token: &str) -> Option<String> {
        let dir = self.state_dir.join("mcp");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{id}.json"));
        let cfg = json!({"mcpServers": {"console": {
            "type": "http",
            "url": url,
            "headers": {"Authorization": format!("Bearer {token}"), "X-Console-Node": id},
        }}});
        std::fs::write(&path, cfg.to_string()).ok()?;
        Some(path.to_string_lossy().to_string())
    }

    pub(super) fn node_json(&self, n: &TreeNode) -> Value {
        let rt = self.rt.get(&n.id);
        json!({
            "id": n.id,
            "parent": n.parent,
            "workspace": n.workspace,
            "title": n.title,
            "engine": n.engine,
            "model": n.model,
            "effort": n.effort,
            "mode": n.perm_mode,
            "status": n.status,
            "archived": n.archived,
            "readonly": n.readonly,
            "origin": n.origin,
            "main": n.main,
            "delegated": n.delegated,
            "cwd": n.cwd,
            "branch": n.branch,
            "queued": n.queue.len(),
            "pending_approvals": rt.map(|r| r.approvals.len()).unwrap_or(0),
            "usage": {"context": n.usage.context, "window": n.usage.window, "cost": n.usage.cost, "turns": n.usage.turns},
            "updated": n.updated,
        })
    }

    pub(super) fn need(&self, id: &str) -> Result<TreeNode, String> {
        self.store.get(id).cloned().ok_or_else(|| format!("no such agent: {id}"))
    }

    /// The last assistant text since the most recent user message.
    fn last_reply(&mut self, id: &str) -> Option<String> {
        let (events, _) = self.store.page(id, 200, None, None);
        for ev in events.iter().rev() {
            match ev.get("kind").and_then(|k| k.as_str()) {
                Some("text") => return ev.get("text").and_then(|t| t.as_str()).map(|t| clip_to(t, 8000)),
                Some("user") => return None,
                _ => {}
            }
        }
        None
    }

    fn depth(&self, id: &str) -> usize {
        let mut d = 0;
        let mut cur = self.store.get(id).and_then(|n| n.parent.clone());
        while let Some(p) = cur {
            d += 1;
            cur = self.store.get(&p).and_then(|n| n.parent.clone());
        }
        d
    }

    /// History tools: an agent may look at itself and its descendants (removed ones
    /// included), never outside its subtree. Calls without a caller (the console's own
    /// token, no agent header) may look anywhere.
    pub(super) fn visible(&self, caller: Option<&str>, target: &str) -> Result<(), String> {
        if !self.store.known(target) {
            return Err(format!("no such agent: {target}"));
        }
        match caller {
            Some(c) if !self.store.in_subtree(c, target) => Err(format!("{target} is outside your subtree; you can see your own history and your descendants'")),
            _ => Ok(()),
        }
    }

    /// MCP `history_search`: answered by the index thread.
    pub(super) fn mcp_history_search(&mut self, caller: Option<&str>, args: &Value, reply: tokio::sync::oneshot::Sender<Result<Value, String>>) {
        let r = (|| -> Result<crate::history::SearchReq, String> {
            let query = args.get("query").and_then(|v| v.as_str()).map(str::trim).filter(|q| !q.is_empty()).ok_or("missing required argument: query")?;
            let node = args.get("node").and_then(|v| v.as_str()).map(String::from).or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
            self.visible(caller, &node)?;
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("self");
            let nodes = match scope {
                "self" => vec![node],
                "subtree" => self.store.subtree(&node),
                _ => return Err("scope must be self or subtree".into()),
            };
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 50) as usize;
            let after = args.get("after").and_then(|v| v.as_u64());
            let before = args.get("before").and_then(|v| v.as_u64());
            Ok(crate::history::SearchReq { nodes, query: query.to_string(), limit, after, before })
        })();
        match r {
            Ok(req) => self.history.search(
                req,
                Box::new(move |r| {
                    let _ = reply.send(r);
                }),
            ),
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    /// MCP `spawn_agent`: answered once the new agent's folder is ready (see spawn.rs).
    pub(super) fn mcp_spawn(&mut self, caller: Option<&str>, args: &Value, reply: tokio::sync::oneshot::Sender<Result<Value, String>>) {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let engine = s("engine").unwrap_or_default();
        let model = match super::choice::child_model(&engine, args) {
            Ok(model) => model,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let parent = s("parent").or_else(|| caller.map(String::from));
        let mode = s("mode");
        let check = || -> Result<(), String> {
            if let Some(p) = &parent {
                self.need(p)?;
            }
            if let Some(m) = &mode {
                if m != "auto" && m != "ask" {
                    return Err("mode must be auto or ask".into());
                }
            }
            let live = self.store.tree.nodes.iter().filter(|n| n.origin.as_deref() == Some("mcp") && !n.archived).count();
            if live >= self.mcp_max_agents {
                return Err(format!("limit reached: {live} agents spawned through MCP are open (MCP_MAX_AGENTS={}). Archive or delete some first", self.mcp_max_agents));
            }
            if let Some(p) = &parent {
                if self.depth(p) + 1 > self.mcp_max_depth {
                    return Err(format!("depth limit reached (MCP_MAX_DEPTH={})", self.mcp_max_depth));
                }
            }
            Ok(())
        };
        if let Err(e) = check() {
            let _ = reply.send(Err(e));
            return;
        }
        let r = super::spawn::SpawnReply::Mcp { prompt: s("prompt"), reply };
        let git_init = args.get("git_init").and_then(Value::as_bool).unwrap_or(true);
        self.begin_spawn(parent, &engine, model, s("effort"), s("title"), s("cwd"), git_init, mode, Some("mcp"), None, r);
    }

    pub(super) fn mcp_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let node = || s("node").ok_or_else(|| "missing required argument: node".to_string());
        match tool {
            // Private IPC query for tools/list. Only the host knows which CLIs it can launch.
            "_available_engines" => Ok(json!(self.registry.infos().into_iter().filter(|e| e.available).map(|e| e.name).collect::<Vec<_>>())),
            "get_projects_dir" => Ok(self.projects.info()),
            // Private web-to-host operations. Never exposed through MCP tools/call.
            "_upload_target" | "_send_upload" if caller.is_none() => {
                let id = node()?;
                let n = self.need(&id)?;
                if n.readonly || n.archived || !std::path::Path::new(&n.cwd).is_absolute() {
                    return Err("Open a writable agent to send files".into());
                }
                if tool == "_upload_target" { return Ok(json!(n.cwd)); }
                if args["cwd"] != n.cwd { return Err("Agent folder changed".into()); }
                let text = s("text").ok_or("Missing attachment message")?;
                if n.engine == "codex" && crate::context::batch_len(std::slice::from_ref(&text)) == 0 {
                    return Err("Message too long. Shorten the text and retry.".into());
                }
                let images: Vec<crate::server::uploads::Image> = serde_json::from_value(args["images"].clone()).map_err(|_| "Invalid images")?;
                let old = n.queued_images.len();
                self.store.get_mut(&id).unwrap().queued_images.extend(images);
                if let Err(e) = self.send(&id, text.clone()) {
                    self.store.get_mut(&id).unwrap().queued_images.truncate(old);
                    return Err(e);
                }
                self.note_step_in(&id, &format!("wrote: \"{}\"", super::excerpt(&text)));
                Ok(json!({"sent":true}))
            }
            "show_image" => {
                let id = caller.ok_or("show_image requires an agent identity")?;
                let n = self.need(id)?;
                let path = s("path").ok_or("missing required argument: path")?;
                let alt = s("alt").unwrap_or_else(|| "Screenshot".into()).chars().take(160).collect::<String>();
                let hash = crate::screenshots::capture(&self.state_dir, &n.cwd, &path).map_err(|e| e.to_string())?;
                self.record(id, json!({"kind":"screenshot", "screenshots":[{"id":hash, "alt":alt}]}));
                Ok(json!({"attached":true, "alt":alt}))
            }
            "list_agents" => {
                let all = args.get("include_archived").and_then(|v| v.as_bool()).unwrap_or(false);
                let parent = s("parent");
                let workspace = caller.and_then(|c| self.store.get(c)).map(|n| n.workspace);
                let list: Vec<Value> = self
                    .store
                    .tree
                    .nodes
                    .iter()
                    .filter(|n| workspace.is_none_or(|w| n.workspace == w))
                    .filter(|n| (all || !n.archived) && parent.as_ref().map(|p| n.parent.as_ref() == Some(p)).unwrap_or(true))
                    .map(|n| self.node_json(n))
                    .collect();
                Ok(json!({"agents": list, "you": caller}))
            }
            "get_agent" => {
                let id = node()?;
                let n = self.need(&id)?;
                let mut v = self.node_json(&n);
                v["working"] = json!(self.rt.get(&id).map(|r| r.turn).unwrap_or(false));
                v["last_reply"] = json!(self.last_reply(&id));
                v["approvals"] = json!(self.pending_json(Some(&id)));
                Ok(v)
            }
            "read_transcript" => {
                let id = node()?;
                self.need(&id)?;
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 200) as usize;
                let before = args.get("before").and_then(|v| v.as_u64());
                let (events, has_more) = self.store.page(&id, limit, before, None);
                Ok(json!({"events": events.iter().map(compact_event).collect::<Vec<_>>(), "has_more": has_more}))
            }
            "spawn_agent" | "delegate" => Err(format!("{tool} is answered when the agent's folder is ready")),
            "message_child" | "stop_child" | "resume_child" | "list_projects" => self.child_call(caller, tool, args),
            "task_create" | "task_update" | "task_list" | "inspect_child" | "redirect_child" => self.task_call(caller, tool, args),
            "knowledge_read" | "learn" | "learning_writeup" | "library_doc" | "library_doc_propose" | "library_create" | "learning_set" | "dream_material" | "dreaming_set" => self.knowledge_call(caller, tool, args),
            "list_skills" | "load_skill" | "save_skill" | "delete_skill" => self.skill_call(caller, tool, args),
            "list_sections" | "section_create" | "section_rename" | "section_delete" | "move_to_section" | "reorder_sections" => self.layout_call(caller, tool, args),
            "standing_doc" => self.doc_call(caller, args),
            "memory_remember" | "memory_recall" | "memory_forget" | "memory_list" => self.fact_call(caller, tool, args),
            "open_draft_pr" => Err("open_draft_pr is answered when the close-out is done".into()),
            "archive_finished" => Err("archive_finished is answered when its checks are done".into()),
            "history_read" => {
                let id = s("node").or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
                self.visible(caller, &id)?;
                let u = |k: &str| args.get(k).and_then(|v| v.as_u64());
                const CAP: u64 = 80;
                let (from, to) = match (u("seq"), u("from_seq"), u("to_seq")) {
                    (Some(seq), _, _) => {
                        let around = u("around").unwrap_or(10).min(CAP / 2);
                        (seq.saturating_sub(around), seq + around)
                    }
                    (None, Some(f), t) => (f, t.unwrap_or(f + CAP - 1).min(f + CAP - 1)),
                    (None, None, Some(t)) => (t.saturating_sub(CAP - 1), t),
                    (None, None, None) => return Err("pass seq (with optional around) or from_seq/to_seq".into()),
                };
                let last = self.store.all(&id).last().map(crate::store::seq_of).unwrap_or(0);
                let events = self.store.range(&id, from, to);
                Ok(json!({"node": id, "events": events.iter().map(compact_event).collect::<Vec<_>>(), "from_seq": from, "to_seq": to, "last_seq": last}))
            }
            "memory_read" => {
                let id = s("node").or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
                // an ancestor's memory (the shared one) is readable too
                if !caller.is_some_and(|c| self.store.in_subtree(&id, c)) {
                    self.visible(caller, &id)?;
                }
                let n = self.need(&id)?;
                let (text, path) = self.read_memory(&n);
                Ok(json!({"node": id, "path": path.display().to_string(), "text": text}))
            }
            "memory_write" => {
                let id = s("node").or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
                self.visible(caller, &id)?;
                let text = args.get("text").and_then(|v| v.as_str()).ok_or("missing required argument: text")?;
                let n = self.need(&id)?;
                let path = self.write_memory(&n, text)?;
                self.memory_changed(&id, text, caller == Some(id.as_str()));
                Ok(json!({"ok": true, "path": path.display().to_string(), "bytes": text.len()}))
            }
            "compact" => {
                let id = s("node").or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
                self.visible(caller, &id)?;
                // Another agent's context (a descendant's) only when it is over the threshold itself.
                if caller.is_some_and(|c| c != id) && self.usage_pct(&id) < self.compact_pct {
                    return Err(format!("{id} is at {}% of its context; only agents at or above {}% can be compacted by another agent", self.usage_pct(&id), self.compact_pct));
                }
                self.request_compact(&id)
            }
            "send_message" => {
                let id = node()?;
                let text = s("text").ok_or("missing required argument: text")?;
                let busy = self.rt.get(&id).map(|r| r.turn).unwrap_or(false);
                self.send(&id, text)?;
                Ok(json!({"ok": true, "queued": busy}))
            }
            "interrupt" => {
                let id = node()?;
                self.need(&id)?;
                self.interrupt(&id);
                Ok(json!({"ok": true}))
            }
            "end_agent" => {
                let id = node()?;
                self.need(&id)?;
                self.end(&id, "ended");
                self.task_ended(&id, "ended");
                Ok(json!({"ok": true}))
            }
            "resume_agent" => {
                let id = node()?;
                self.resume(&id)?;
                Ok(json!({"ok": true}))
            }
            "archive_agent" => {
                let id = node()?;
                self.need(&id)?;
                self.archive(&id, args.get("archived").and_then(|v| v.as_bool()).unwrap_or(true));
                Ok(json!({"ok": true}))
            }
            "delete_agent" => {
                let id = node()?;
                let n = self.need(&id)?;
                if n.origin.as_deref() != Some("mcp") {
                    return Err("only agents spawned through MCP can be deleted this way; delete others in the console".into());
                }
                self.delete(&id);
                Ok(json!({"ok": true}))
            }
            "rename_agent" => {
                let id = node()?;
                let title = s("title").ok_or("missing required argument: title")?;
                self.need(&id)?;
                if let Some(n) = self.store.get_mut(&id) {
                    n.title = title;
                }
                self.touch(&id);
                Ok(json!({"ok": true}))
            }
            "set_mode" => {
                let id = node()?;
                let mode = s("mode").filter(|m| m == "auto" || m == "ask").ok_or("mode must be auto or ask")?;
                self.need(&id)?;
                self.set_mode(&id, &mode);
                Ok(json!({"ok": true}))
            }
            "set_model" => {
                let id = node()?;
                self.set_model(&id, s("model"), s("effort"))?;
                Ok(json!({"ok": true}))
            }
            "set_cwd" => {
                let id = node()?;
                let cwd = s("cwd").ok_or("missing required argument: cwd")?;
                self.set_cwd(&id, &cwd)?;
                Ok(json!({"ok": true, "cwd": self.need(&id)?.cwd}))
            }
            "list_pending_approvals" => Ok(json!({"approvals": self.pending_json(s("node").as_deref())})),
            "approve" => {
                let id = node()?;
                let req = s("id").ok_or("missing required argument: id")?;
                let decision = s("decision").filter(|d| ["allow", "always", "deny"].contains(&d.as_str())).ok_or("decision must be allow, always or deny")?;
                if caller == Some(id.as_str()) {
                    return Err("an agent cannot answer its own approval requests".into());
                }
                let hard = match self.rt.get(&id).and_then(|r| r.approvals.get(&req)) {
                    Some(p) if p.question => return Err("that is a question; answer it with answer_question".into()),
                    Some(p) => p.hard,
                    None => return Err("no such pending approval".into()),
                };
                if hard && decision != "deny" {
                    return Err("this request is on the hard-deny list; only the user can allow it, in the console".into());
                }
                // a bot's "no" is the bot's, not the user's
                let who = caller.and_then(|c| self.store.get(c)).map(|c| format!("The agent \"{}\"", c.title)).unwrap_or_else(|| "A supervising agent".into());
                let message = s("message").or_else(|| (decision == "deny").then(|| format!("{who} denied this request on the user's behalf. Do not retry it.")));
                self.approve(&id, &req, &decision, message)?;
                Ok(json!({"ok": true}))
            }
            "routine_create" | "routine_update" | "routine_pause" | "routine_resume" | "routine_delete" | "routine_list" | "routine_run" => self.routine_call(caller, tool, args),
            // internal: a webhook delivery forwarded by the web server (not in tools/list,
            // so the MCP endpoint refuses it)
            "_webhook" => self.routine_webhook(args),
            "answer_question" => {
                let id = node()?;
                let req = s("id").ok_or("missing required argument: id")?;
                if caller == Some(id.as_str()) {
                    return Err("an agent cannot answer its own questions".into());
                }
                let answers = args.get("answers").cloned().ok_or("missing required argument: answers")?;
                self.answer(&id, &req, answers, "bot")?;
                Ok(json!({"ok": true}))
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    /// http://host:port of the web server (from the MCP endpoint it announced).
    pub(super) fn hooks_base(&self) -> String {
        self.mcp.as_ref().map(|(url, _)| url.trim_end_matches("/mcp").to_string()).unwrap_or_default()
    }

    pub(super) fn pending_json(&self, only: Option<&str>) -> Vec<Value> {
        let mut out = vec![];
        for (node, r) in &self.rt {
            if only.map(|o| o != node).unwrap_or(false) {
                continue;
            }
            for (id, p) in &r.approvals {
                out.push(json!({
                    "node": node,
                    "id": id,
                    "tool": p.name,
                    "kind": p.tool_kind,
                    "title": p.title,
                    "input": p.input,
                    "hard_deny": p.hard,
                    "question": p.question,
                }));
            }
        }
        out
    }
}
