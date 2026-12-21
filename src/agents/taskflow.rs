//! Tasks in the tree (see tasks.rs for the record): their status follows the agents doing
//! them, the main chat gets a short progress note when one starts, needs the user, finishes
//! or fails, and the main bot is woken once when one needs the user. Also the two steering
//! tools that look at or change a child's work: `inspect_child` and `redirect_child`.
use serde_json::{json, Value};

use super::Manager;
use crate::protocol::now_ms;
use crate::tasks::{is_open, one_line, Task, STATUSES};

/// A child's own progress updates reach the main chat at most this often (the task panel
/// line always changes).
const PROGRESS_NOTE_MS: u64 = 120_000;

fn ago(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

impl Manager {
    pub(super) fn tasks_json(&self) -> Value {
        json!(self.tasks.list)
    }

    pub(super) fn emit_tasks(&mut self) {
        self.tasks.save();
        let v = json!({"type": "tasks", "tasks": self.tasks_json()});
        self.emit(v);
    }

    /// The top-level agent above `id` (itself if it is one): the chat its progress notes go to.
    pub(super) fn root_of(&self, id: &str) -> Option<String> {
        let mut cur = self.store.get(id)?;
        while let Some(p) = cur.parent.as_deref().and_then(|p| self.store.get(p)) {
            cur = p;
        }
        Some(cur.id.clone())
    }

    /// A short progress row in the main chat. A direct child of that chat already has its
    /// delegation card and report card there, so its start and finish are not repeated.
    fn progress_note(&mut self, t: &Task, state: &str, text: &str) {
        let Some(owner) = t.owner.clone() else { return };
        let Some(root) = self.root_of(&owner) else { return };
        let direct = self.store.get(&owner).and_then(|n| n.parent.clone()).as_deref() == Some(root.as_str()) && t.auto;
        if direct && matches!(state, "started" | "done" | "failed") {
            return;
        }
        self.record(&root, json!({"kind": "progress", "task": t.id, "child": owner, "title": t.title, "state": state, "text": one_line(text, 240)}));
    }

    /// Moves a task, with the progress note that goes with the move.
    pub(super) fn move_task(&mut self, tid: &str, status: &str, why: &str) {
        let Some(old) = self.tasks.set_status(tid, status) else { return };
        let t = self.tasks.get(tid).cloned().unwrap();
        if !why.is_empty() {
            if let Some(m) = self.tasks.get_mut(tid) {
                m.update = one_line(why, 200);
            }
        }
        match status {
            "working" if old == "queued" => self.progress_note(&t, "started", why),
            "done" | "failed" if is_open(&old) => self.progress_note(&t, status, why),
            _ => {}
        }
        self.emit_tasks();
    }

    /// The delegated task this agent works on, if it is open or the agent starts on it again.
    fn own_task(&self, id: &str) -> Option<Task> {
        self.tasks.of_owner(id).cloned()
    }

    /// A turn started: its task is being worked on (again).
    pub(super) fn task_turn_started(&mut self, id: &str) {
        if let Some(t) = self.own_task(id) {
            if t.status != "working" {
                let why = if t.status == "queued" { "started" } else { "working again" };
                self.move_task(&t.id, "working", why);
            }
        }
    }

    /// The agent waits on an approval or a question: its task needs the user. The note goes
    /// to the main chat each time; the main bot is woken to mention it only the first time.
    pub(super) fn task_needs_you(&mut self, id: &str, what: &str) {
        let Some(t) = self.own_task(id) else { return };
        if t.status == "needs_you" {
            return;
        }
        self.tasks.set_status(&t.id, "needs_you");
        if let Some(m) = self.tasks.get_mut(&t.id) {
            m.needs = Some(one_line(what, 160));
        }
        self.progress_note(&t, "needs_you", what);
        let first = !t.mentioned;
        if let Some(m) = self.tasks.get_mut(&t.id) {
            m.mentioned = true;
        }
        self.emit_tasks();
        if !first {
            return;
        }
        let Some(root) = self.root_of(id).filter(|r| r != id) else { return };
        let title = self.store.get(id).map(|n| n.title.clone()).unwrap_or_default();
        let text = format!(
            "[needs you] \"{title}\" ({id}), task {}, is waiting for the user: {what}. Tell the user in one line that it needs them and for what; they can open it from the task panel or the card. Do not answer it for them.",
            t.id
        );
        if let Some(r) = self.store.get_mut(&root) {
            r.inbox.push(json!({"kind": "needs_you", "child": id, "text": text, "wake": true, "at": now_ms()}));
        }
        let _ = self.save_work(&root);
        let busy = self.rt.get(&root).map(|r| r.turn).unwrap_or(false);
        if !busy && !self.held_for_compaction(&root) {
            self.flush_queue(&root);
        }
    }

    /// Its approvals and questions are all answered and the turn goes on.
    pub(super) fn task_unblocked(&mut self, id: &str) {
        if let Some(t) = self.own_task(id).filter(|t| t.status == "needs_you") {
            self.move_task(&t.id, "working", "working");
        }
    }

    /// The turn ended without a report: interrupted (stopped by the user or the parent) or
    /// waiting for its own children.
    pub(super) fn task_turn_quiet(&mut self, id: &str, interrupted: bool, held: &[String]) {
        let Some(t) = self.own_task(id).filter(|t| is_open(&t.status)) else { return };
        // interrupted to send something new (a redirect, message now): the work goes on
        let next = !self.held(id) && self.store.get(id).is_some_and(|n| !n.queue.is_empty());
        if interrupted && next {
            if t.status == "needs_you" {
                self.tasks.set_status(&t.id, "working");
                self.emit_tasks();
            }
        } else if interrupted {
            self.move_task(&t.id, "stopped", "stopped");
        } else if !held.is_empty() {
            let why = format!("waiting for {} to finish", held.join(", "));
            if t.status == "needs_you" {
                self.tasks.set_status(&t.id, "working");
            }
            if let Some(m) = self.tasks.get_mut(&t.id) {
                m.update = why;
            }
            self.emit_tasks();
        }
    }

    /// The child's report went up: the task is done (or failed).
    pub(super) fn task_reported(&mut self, id: &str, ok: bool, report: &str) {
        let Some(t) = self.own_task(id) else { return };
        // its draft PR is still open: the task goes back to waiting in review (a question
        // or a revision since does not close it); merged or closed comes from GitHub
        if let Some(pr) = t.pr.as_ref().filter(|p| matches!(p["state"].as_str(), Some("draft" | "ready"))) {
            let n = pr["number"].as_u64().unwrap_or(0);
            if t.status != "review" {
                self.move_task(&t.id, "review", &format!("draft PR #{n} open for review"));
            }
            return;
        }
        let first = report.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        self.move_task(&t.id, if ok { "done" } else { "failed" }, first);
    }

    /// The agent's process ended (by the user, a parent, archiving): open work stops.
    pub(super) fn task_ended(&mut self, id: &str, why: &str) {
        if let Some(t) = self.own_task(id).filter(|t| is_open(&t.status)) {
            self.move_task(&t.id, "stopped", why);
        }
    }

    /// A task on the user's own list, added from the task panel.
    pub(super) fn user_task_add(&mut self, title: &str, due: Option<&str>, workspace: crate::protocol::Workspace) -> Result<(), String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("a task needs a title".into());
        }
        let due = crate::tasks::check_due(due.unwrap_or(""))?;
        let t = self.tasks.create(title, None, None, false, "queued", "");
        let m = self.tasks.get_mut(&t.id).unwrap();
        m.scope = Some("user".into());
        m.workspace = workspace;
        m.due = due;
        self.emit_tasks();
        Ok(())
    }

    /// `task_create`, `task_update`, `task_list`, `inspect_child`, `redirect_child`.
    pub(super) fn task_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let workspace = caller.and_then(|id| self.store.get(id)).map(|n| n.workspace).unwrap_or_default();
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        match tool {
            "task_create" if s("scope").as_deref() == Some("user") => {
                // the user's own list: any agent may add to it; nobody owns it
                let title = s("title").ok_or("missing required argument: title")?;
                let status = s("status").unwrap_or_else(|| "queued".into());
                if !STATUSES.contains(&status.as_str()) {
                    return Err(format!("status must be one of {}", STATUSES.join(", ")));
                }
                let due = crate::tasks::check_due(&s("due").unwrap_or_default())?;
                let t = self.tasks.create(&title, None, caller, false, "queued", "");
                let m = self.tasks.get_mut(&t.id).unwrap();
                m.scope = Some("user".into());
                m.workspace = workspace;
                m.due = due;
                if let Some(u) = s("update") {
                    m.update = one_line(&u, 200);
                }
                if status != "queued" {
                    self.tasks.set_status(&t.id, &status);
                }
                self.emit_tasks();
                Ok(json!(self.tasks.get(&t.id)))
            }
            "task_create" => {
                if let Some(sc) = s("scope").filter(|sc| sc != "self") {
                    return Err(format!("scope must be user or self, not {sc:?}"));
                }
                let owner = s("owner").or_else(|| caller.map(String::from)).ok_or("missing required argument: owner")?;
                self.need(&owner)?;
                if let Some(c) = caller {
                    if !self.store.in_subtree(c, &owner) {
                        return Err(format!("{owner} is outside your subtree"));
                    }
                }
                let title = s("title").ok_or("missing required argument: title")?;
                let status = s("status").unwrap_or_else(|| "working".into());
                if !STATUSES.contains(&status.as_str()) {
                    return Err(format!("status must be one of {}", STATUSES.join(", ")));
                }
                let due = crate::tasks::check_due(&s("due").unwrap_or_default())?;
                let t = self.tasks.create(&title, Some(&owner), caller, false, "queued", "");
                self.tasks.get_mut(&t.id).unwrap().due = due;
                if let Some(u) = s("update") {
                    self.tasks.get_mut(&t.id).unwrap().update = one_line(&u, 200);
                }
                let why = s("update").unwrap_or_default();
                if status == "queued" {
                    self.emit_tasks();
                } else {
                    self.move_task(&t.id, &status, &why);
                }
                Ok(json!(self.tasks.get(&t.id)))
            }
            "task_update" => {
                let tid = match s("task") {
                    Some(t) => t,
                    None => caller
                        .and_then(|c| self.tasks.of_owner(c))
                        .map(|t| t.id.clone())
                        .ok_or("you have no delegated task of your own; pass task (task_list shows them)")?,
                };
                let t = self.tasks.get(&tid).cloned().ok_or_else(|| format!("no such task: {tid}"))?;
                let mine = if t.is_user() { t.workspace == workspace } else { caller.is_none_or(|c| t.owner.as_deref().is_some_and(|o| self.store.in_subtree(c, o)) || t.creator.as_deref() == Some(c)) };
                if !mine {
                    return Err(format!("{tid} is not yours or one of your descendants'"));
                }
                if let Some(title) = s("title") {
                    self.tasks.get_mut(&tid).unwrap().title = one_line(&title, 80);
                }
                if let Some(d) = args.get("due").and_then(|v| v.as_str()) {
                    let due = crate::tasks::check_due(d)?;
                    self.tasks.get_mut(&tid).unwrap().due = due;
                }
                let update = s("update");
                if let Some(u) = &update {
                    let m = self.tasks.get_mut(&tid).unwrap();
                    m.update = one_line(u, 200);
                    m.updated = now_ms();
                }
                match s("status") {
                    Some(st) if !STATUSES.contains(&st.as_str()) => return Err(format!("status must be one of {}", STATUSES.join(", "))),
                    // Repeating the current status still needs to save and broadcast edits.
                    Some(st) if st == t.status => self.emit_tasks(),
                    Some(st) => self.move_task(&tid, &st, update.as_deref().unwrap_or("")),
                    None => {
                        // The owner's own progress update: a note in the main chat, throttled.
                        let by_owner = caller.is_some() && caller == t.owner.as_deref();
                        let now = now_ms();
                        if let (true, Some(u)) = (by_owner, &update) {
                            let t = self.tasks.get(&tid).cloned().unwrap();
                            if now.saturating_sub(t.noted) >= PROGRESS_NOTE_MS {
                                self.tasks.get_mut(&tid).unwrap().noted = now;
                                self.progress_note(&t, "update", u);
                            }
                            self.note_progress_to_parent(&t, u);
                        }
                        self.emit_tasks();
                    }
                }
                Ok(json!(self.tasks.get(&tid)))
            }
            "task_list" => {
                let all = args.get("closed").and_then(|v| v.as_bool()).unwrap_or(false);
                let now = now_ms();
                let list: Vec<&Task> = self
                    .tasks
                    .list
                    .iter()
                    .filter(|t| if t.is_user() { t.workspace == workspace } else { caller.is_none_or(|c| t.owner.as_deref().is_some_and(|o| self.store.in_subtree(c, o)) || t.creator.as_deref() == Some(c)) })
                    .filter(|t| match args.get("scope").and_then(|v| v.as_str()) {
                        Some("user") => t.is_user(),
                        Some("tree") => !t.is_user(),
                        _ => true,
                    })
                    .filter(|t| is_open(&t.status) || all || t.closed.is_some_and(|c| now.saturating_sub(c) < 24 * 3600 * 1000))
                    .collect();
                Ok(json!({"tasks": list}))
            }
            "inspect_child" => {
                let id = s("node").ok_or("missing required argument: node")?;
                self.need(&id)?;
                if let Some(c) = caller {
                    if c == id || !self.store.in_subtree(c, &id) {
                        return Err(format!("{id} is not one of your children or descendants"));
                    }
                }
                let n_tools = args.get("tools").and_then(|v| v.as_u64()).unwrap_or(8).clamp(1, 40) as usize;
                let n_log = args.get("log").and_then(|v| v.as_u64()).unwrap_or(12).clamp(1, 60) as usize;
                Ok(self.inspect(&id, n_tools, n_log))
            }
            "redirect_child" => {
                let id = s("node").ok_or("missing required argument: node")?;
                let brief = s("brief").ok_or("missing required argument: brief")?;
                let n = self.need(&id)?;
                if let Some(c) = caller {
                    if c == id || !self.store.in_subtree(c, &id) {
                        return Err(format!("{id} is not one of your children or descendants"));
                    }
                }
                if n.readonly {
                    return Err("subagent nodes are read-only".into());
                }
                self.redirect(caller, &id, &brief)
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    /// A child's update also goes to its parent's inbox (read with the parent's next turn);
    /// only its latest one waits there.
    fn note_progress_to_parent(&mut self, t: &Task, update: &str) {
        let Some(owner) = t.owner.clone() else { return };
        let Some(parent) = self.store.get(&owner).and_then(|n| n.parent.clone()) else { return };
        let title = t.title.clone();
        if let Some(p) = self.store.get_mut(&parent) {
            p.inbox.retain(|i| !(i["kind"] == "progress" && i["child"] == owner.as_str()));
            p.inbox.push(json!({"kind": "progress", "child": owner, "text": format!("[progress] \"{title}\" ({owner}): {}", one_line(update, 200)), "wake": false}));
        }
    }

    /// What a descendant is doing right now: status, the running tool or what it waits on,
    /// its recent tool calls and the tail of its log.
    fn inspect(&mut self, id: &str, n_tools: usize, n_log: usize) -> Value {
        let n = self.store.get(id).cloned().unwrap();
        let now = now_ms();
        let (turn, turn_ms) = self.rt.get(id).map(|r| (r.turn, r.turn_started.map(|t| t.elapsed().as_millis() as u64))).unwrap_or((false, None));
        let running: Vec<(String, u64)> = self.rt.get(id).map(|r| r.tools.values().cloned().collect()).unwrap_or_default();
        let mut now_doing = vec![];
        for (node, seq) in running {
            if let Some(e) = self.store.range(&node, seq, seq).into_iter().next() {
                let since = now.saturating_sub(e["ts"].as_u64().unwrap_or(now));
                now_doing.push(json!({"tool": e["name"], "title": e["title"], "running_for": ago(since), "subagent": (node != id).then_some(node)}));
            }
        }
        let pending = self.pending_json(Some(id));
        let events = self.store.page(id, 400, None, None).0;
        let last_ts = events.last().and_then(|e| e["ts"].as_u64());
        let tools: Vec<Value> = events
            .iter()
            .rev()
            .filter(|e| e["kind"] == "tool_call")
            .take(n_tools)
            .map(|e| json!({"seq": e["seq"], "tool": e["name"], "title": e["title"], "status": e["status"], "ago": ago(now.saturating_sub(e["ts"].as_u64().unwrap_or(now)))}))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let log: Vec<Value> = events[events.len().saturating_sub(n_log)..]
            .iter()
            .map(|e| {
                let mut v = super::tools::compact_event(e);
                if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
                    v["text"] = json!(one_line(t, 400));
                }
                v
            })
            .collect();
        let summary = if !pending.is_empty() {
            let p = &pending[0];
            if p["question"] == true {
                format!("waiting for the user to answer a question: {}", p["title"].as_str().unwrap_or(""))
            } else {
                format!("waiting for the user to approve {}: {}", p["tool"].as_str().unwrap_or(""), p["title"].as_str().unwrap_or(""))
            }
        } else if turn {
            let doing = now_doing.first().map(|d| format!("; running {}: {} for {}", d["tool"].as_str().unwrap_or(""), d["title"].as_str().unwrap_or(""), d["running_for"].as_str().unwrap_or(""))).unwrap_or_else(|| "; thinking or writing".into());
            format!("working for {}{doing}", ago(turn_ms.unwrap_or(0)))
        } else {
            let since = last_ts.map(|t| format!(" (last activity {} ago)", ago(now.saturating_sub(t)))).unwrap_or_default();
            format!("{}{since}", if n.status == "ended" { "ended" } else { "idle" })
        };
        let children: Vec<Value> = self
            .store
            .tree
            .nodes
            .iter()
            .filter(|c| c.parent.as_deref() == Some(id) && !c.readonly && !c.archived)
            .map(|c| json!({"id": c.id, "title": c.title, "status": c.status}))
            .collect();
        json!({
            "id": id,
            "title": n.title,
            "status": n.status,
            "summary": summary,
            "task": self.own_task(id),
            "turn_running_for": turn_ms.filter(|_| turn).map(ago),
            "now": now_doing,
            "waiting_on": pending,
            "queued_messages": n.queue,
            "recent_tools": tools,
            "log": log,
            "children": children,
            "cwd": n.cwd,
            "branch": n.branch,
            "usage": {"context": n.usage.context, "window": n.usage.window, "cost": n.usage.cost},
        })
    }

    /// Stops what the child is doing and gives it a replacement brief: the interrupted turn
    /// does not report, its busy children are stopped too, the old and new briefs go into its
    /// history, and the new brief starts its next turn.
    pub(super) fn redirect(&mut self, caller: Option<&str>, id: &str, brief: &str) -> Result<Value, String> {
        let from = caller.and_then(|c| self.store.get(c)).map(|c| c.title.clone()).unwrap_or_else(|| "the console".into());
        let task = self.own_task(id);
        let old = task.as_ref().map(|t| t.brief.clone()).filter(|b| !b.is_empty()).unwrap_or_else(|| "(no brief on record)".into());
        self.record(id, json!({"kind": "redirect", "by": from, "old": old, "new": brief}));
        if let Some(t) = &task {
            if let Some(m) = self.tasks.get_mut(&t.id) {
                m.brief = brief.to_string();
                m.mentioned = false;
            }
        }
        // the old work stops, down the subtree
        let mut stopped = vec![];
        for d in self.store.descendants(id) {
            if self.rt.get(&d).map(|r| r.turn).unwrap_or(false) && !self.store.get(&d).map(|n| n.readonly).unwrap_or(true) {
                self.interrupt(&d);
                self.record(&d, json!({"kind": "status", "text": format!("stopped: {from} redirected its parent")}));
                stopped.push(d);
            }
        }
        let busy = self.rt.get(id).map(|r| r.turn).unwrap_or(false);
        let text = format!("[from {from}] Redirect: drop the previous brief and stop what you were doing for it. Your new brief:\n\n{brief}");
        if busy {
            self.interrupt(id);
            if let Some(n) = self.store.get_mut(id) {
                n.queue.insert(0, text);
                if n.queue_solo > 0 { n.queue_solo += 1; }
                n.queue_changed();
            }
            self.store.tree.recovery.insert(id.into(), crate::protocol::Recovery::Queued { attempts: 0 });
            self.save_work(id)?;
            self.touch(id);
        } else {
            self.send(id, text)?;
        }
        if let Some(t) = &task {
            if let Some(m) = self.tasks.get_mut(&t.id) {
                m.update = format!("redirected by {from}");
            }
            self.emit_tasks();
        }
        Ok(json!({"ok": true, "interrupted": busy, "stopped_children": stopped, "old_brief": old, "task": task.map(|t| t.id)}))
    }
}
