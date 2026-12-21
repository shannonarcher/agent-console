//! The main bot and delegation. The main bot is the user's default chat; it hands long work
//! to reporting children (`delegate`), each an agent in its own git worktree, and
//! keeps chatting. When a child's turn ends, its final message goes up into the parent's
//! chat as a child report and the parent gets a turn to relay it, so results climb the tree
//! one level at a time (grandchildren report to their parent, which reports to the main bot).
//! When the user talks to a child directly, the parent gets a short note with its next turn.
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::spawn::SpawnReply;
use super::Manager;
use crate::protocol::{now_ms, TreeNode, Workspace};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Coordinator {
    Main,
    Project,
}

/// A workspace has just one Main. Development also uses named project roots
/// (e.g. "Codex Main"). Never infer a role from a user's message or a child title.
pub(super) fn coordinator(n: &TreeNode) -> Option<Coordinator> {
    if n.parent.is_some() || n.readonly || n.delegated || n.routine.is_some() {
        None
    } else if n.main {
        Some(Coordinator::Main)
    } else if n.workspace == Workspace::Development && n.title.trim().ends_with(" Main") {
        Some(Coordinator::Project)
    } else {
        None
    }
}

// Keep the same decision rules on fresh sessions and cached follow-ups.
const HANDOFF: &str = "By default, hand off project implementation and bug fixes, even small fixes. Treat actionable feedback, \
including terse bug reports and refinements, as requests for changes without waiting for another reminder. \
Do this before investigating the fix, editing files, building or testing. Check task_list(scope='tree') for existing work. \
Group related feedback and reuse a suitable existing child with message_child for active work. \
Otherwise promptly use console MCP `delegate` for a child in its own project worktree. Avoid duplicate assignments. \
Before claiming assignment, confirm tool success and identify the child and task IDs from delegate or Tasks. \
A message queued to a coordinator is not an assignment. Report a blocked handoff honestly. \
Answer quick questions yourself. For planning or roadmap-only requests, do not start or delegate work. \
Follow the user's explicit standing request for child sessions where present, respecting higher-priority harness rules \
and explicit user overrides such as 'do this yourself'.";

impl Coordinator {
    pub(super) fn prompt(self) -> String {
        match self {
            Self::Main => format!("You are the user's main bot in Agent Console. {HANDOFF}\n\n{MAIN_PROMPT}"),
            Self::Project => format!("You are this project's coordinator in Agent Console. Stay available for questions and coordination. {HANDOFF}"),
        }
    }

    pub(super) fn reminder(self) -> String {
        let role = match self {
            Self::Main => "Main",
            Self::Project => "Project coordinator",
        };
        format!("{role} role reminder from Agent Console. {HANDOFF}")
    }
}

const MAIN_PROMPT: &str = "Keep this chat available for questions and coordination. Do brief lookups yourself. \
Handle roadmap-only requests yourself in Tasks. Leave new items queued until asked. Hand off other long work too. \
Start an interactive Agent Console child with the console MCP `delegate` tool \
(project, title, brief, optional engine and model). Always pass a short human title of a few words, project first, like \"units-cli: --list flag\": it names the child's tab and its branch. Each delegate starts a child \
in its own git worktree of the project and returns at once; tell the user in a line or two what you started and keep chatting. \
Never wait for children: do not call wait_for_agent and do not poll. When a child finishes, its final message arrives here as a \
\"[child finished]\" message and you get a turn: relay the result in a few lines (what was done, where: branch and folder, what needs \
the user's decision). Write briefs that stand alone: the goal, the project, constraints, what done means, and that it should commit on \
its branch and never push or merge. The user can open any child from the tree and talk to it directly; you then get a \"[note]\". \
Use message_child to follow up or steer a child (now=true interrupts its current turn), stop_child to stop one, resume_child to continue \
an ended one, list_projects to find project folders. Use get_projects_dir to check the folder and set_projects_dir only when the user asks to change it. When the user asks what a child is doing or what it is stuck on, call inspect_child \
(its status, the tool running now or what it waits on, recent tool calls, the tail of its log) and answer from that; do not message \
the child for it. To change course (\"stop that and try a narrower fix\"), use redirect_child with the replacement brief: \
it stops the child's turn and gives it the new brief in one go. Every delegation is a task in the user's task panel (queued, working, \
needs you, done, failed, stopped) with a one-line update; task_list shows them, task_update rewrites a task's update or status. For \
work you do yourself that takes more than a few minutes, task_create it and task_update it to done when finished. When a \"[needs you]\" \
message arrives, a child is waiting on the user's approval or answer: tell the user in one line, and never answer it for them. \
Coding work in a repo with a GitHub remote ends as a draft PR: tell the child in its brief to close out with open_draft_pr \
(unless the user wants no PR); its PR card lands in your chat and the task waits in review. Relay the PR link; never mark a PR ready or merge it, \
the user reviews it. Once you have relayed a child's finished work, tidy up with archive_finished (the console also does it on its own \
about 10 minutes after a child finishes); it never archives a child that is working, waiting on the user or has unpushed changes, and \
the user can restore any archived child. Use the skills library: load_skill before a task a skill fits (write-a-delegation-brief before writing a brief), and \
save_skill a procedure the user teaches you or that worked and will come up again (say why). Keep your memory file current with memory_write: profile facts about the user and \
behavior rules they give you, so they survive restarts and reach your children.";

/// A child's title when the delegate call gave none: a few words from the brief, without
/// paths or "Project:" / "Goal:" style labels. With both a project and a goal line it is
/// "<project>: <goal>". Clipped to 40 characters at a word.
pub fn brief_title(brief: &str) -> String {
    const PROJECT: &[&str] = &["project", "repo", "repository", "folder"];
    const GOAL: &[&str] = &["goal", "task", "objective", "title", "summary", "job"];
    let mut project = None;
    let mut goal = None;
    let mut first = None;
    for line in brief.lines() {
        let l = line.trim().trim_start_matches(['#', '-', '*', '>', ' ']).replace("**", "");
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        let (label, rest) = match l.split_once(':') {
            Some((a, b)) if a.len() <= 16 && a.chars().all(|c| c.is_alphabetic() || c == ' ') && !b.starts_with('\\') => (a.trim().to_ascii_lowercase(), b),
            _ => (String::new(), l),
        };
        let text = strip_paths(rest);
        if text.is_empty() {
            continue;
        }
        if PROJECT.contains(&label.as_str()) {
            project.get_or_insert(text);
        } else if GOAL.contains(&label.as_str()) {
            goal.get_or_insert(text);
        } else {
            first.get_or_insert(text);
        }
        if project.is_some() && goal.is_some() {
            break;
        }
    }
    let t = match (project, goal, first) {
        (Some(p), Some(g), _) => format!("{p}: {g}"),
        (_, Some(g), _) => g,
        (p, None, Some(f)) => p.map(|p| format!("{p}: {f}")).unwrap_or(f),
        (Some(p), None, None) => p,
        _ => "task".into(),
    };
    clip_words(&t, 40)
}

/// Drops filesystem paths (and parentheses holding one) from a line of text.
fn strip_paths(s: &str) -> String {
    let is_path = |w: &str| w.contains('\\') || w.contains(":/") || w.starts_with('/') || w.starts_with("~/") || w.contains("/") && w.contains('.');
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('(') {
        out.push_str(&rest[..i]);
        match rest[i..].find(')') {
            Some(j) if is_path(&rest[i..i + j]) => rest = &rest[i + j + 1..],
            Some(j) => {
                out.push_str(&rest[i..=i + j]);
                rest = &rest[i + j + 1..];
            }
            None if is_path(&rest[i..]) => rest = "",
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let words: Vec<&str> = out.split_whitespace().filter(|w| !is_path(w)).collect();
    words.join(" ").trim_end_matches(['.', ',', ';', ':', ' ']).to_string()
}

fn clip_words(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    for w in s.split_whitespace() {
        if out.chars().count() + w.chars().count() + 1 > max {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    if out.is_empty() {
        out = s.chars().take(max).collect();
    }
    format!("{}…", out.trim_end_matches([',', ';', ':', ' ']))
}

/// One inbox item's text as the engine reads it.
fn item_text(it: &Value) -> String {
    it.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn secs(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

impl Manager {
    /// The brief a reporting child gets in its system prompt.
    pub(super) fn child_prompt(&self, n: &crate::protocol::TreeNode) -> Option<String> {
        if !n.delegated {
            return None;
        }
        let parent = n.parent.as_deref().and_then(|p| self.store.get(p))?;
        Some(format!(
            "You were delegated a task by \"{pt}\" ({pid}), your parent agent. You work in {cwd}{branch}: your own git worktree, so commit \
your work there on your branch; never push, merge or touch the main checkout by hand. When you finish a code change in a repo with a \
GitHub remote (unless your brief says no PR), close out with open_draft_pr (load the draft-pr-closeout skill first): the console runs the \
checks, pushes your branch and opens a draft PR; put its link in your report. Messages that start with \"[from {pt}]\" come from your \
parent; any other message comes from the user, who can open your chat and step in: when they do, follow them. The final message of each \
turn is posted to your parent automatically as your report, so end every turn with a self-contained report: what you did, files changed, \
commits (branch and hash), test results, and anything that needs a decision. Keep it short. Carry out this assignment yourself. \
Coordinator delegation defaults do not apply to workers. Delegate further only if explicitly requested and permitted by the harness. \
Your task shows in the user's task panel; at real milestones (not every step) post a one-line progress update with \
task_update({{\"update\": \"...\"}}).",
            pt = parent.title,
            pid = parent.id,
            cwd = n.cwd,
            branch = n.branch.as_ref().map(|b| format!(" (branch {b})")).unwrap_or_default(),
        ))
    }

    /// Marks (or unmarks) the main bot. Each workspace can have one top-level main bot.
    pub(super) fn set_main(&mut self, id: &str, main: bool) -> Result<(), String> {
        let n = self.store.get(id).ok_or("no such agent")?;
        if main && (n.parent.is_some() || n.readonly) {
            return Err("only a top-level agent can be the main bot".into());
        }
        if n.main == main {
            return Ok(());
        }
        self.assign_main(n.workspace, main.then_some(id));
        self.emit_tree();
        Ok(())
    }

    /// Also used when spawning a replacement Main, before adding the new node.
    pub(super) fn assign_main(&mut self, workspace: crate::protocol::Workspace, main: Option<&str>) {
        let changed: Vec<_> = self.store.tree.nodes.iter()
            .filter(|n| n.workspace == workspace && n.main != (Some(n.id.as_str()) == main))
            .map(|n| n.id.clone()).collect();
        for id in changed {
            let n = self.store.get_mut(&id).unwrap();
            n.main = main == Some(id.as_str());
            let status = if n.main { "this is now the main bot" } else { "no longer the main bot" };
            // Context-only engines need the new role even on an otherwise cached resume.
            let refresh_context = !super::has_system_prompt(&n.engine);
            if refresh_context {
                n.context_mark = None;
            }
            if let Some(r) = self.rt.get_mut(&id) {
                if refresh_context {
                    r.ctx_pending = None;
                }
                if !r.turn && let Some(h) = r.handle.take() {
                    h.end();
                    self.set_status(&id, "ended");
                }
            }
            self.record(&id, json!({"kind": "status", "text": format!("{status} (from the next message)")}));
        }
    }

    /// After a host restart: a parent with a child report waiting gets its turn now.
    pub(super) fn deliver_waiting_reports(&mut self) {
        let ids: Vec<String> = self
            .store
            .tree
            .nodes
            .iter()
            .filter(|n| !n.archived && !n.readonly && n.inbox.iter().any(|i| i["wake"] == true))
            .map(|n| n.id.clone())
            .collect();
        for id in ids {
            if !self.rt.get(&id).map(|r| r.turn).unwrap_or(false) {
                self.flush_queue(&id);
            }
        }
    }

    /// The folder a delegate names: an absolute path, or a folder name under the current projects folder.
    pub(super) fn resolve_project(&self, project: &str) -> Result<String, String> {
        let p = std::path::Path::new(project);
        let path = if p.is_absolute() { p.to_path_buf() } else { self.projects.path().join(project) };
        if !path.is_dir() {
            return Err(format!("no such project folder: {} (list_projects shows what is in {})", path.display(), self.projects.path().display()));
        }
        if std::fs::read_dir(&path).map(|mut d| d.next().is_none()).unwrap_or(true) {
            return Err(format!("{} is empty; delegate works on existing projects", path.display()));
        }
        Ok(path.to_string_lossy().to_string())
    }

    /// MCP `delegate`: a reporting child in its own worktree of the project, briefed at once.
    /// Answers when the worktree exists (a few hundred ms), never when the work is done.
    pub(super) fn mcp_delegate(&mut self, caller: Option<&str>, args: &Value, reply: oneshot::Sender<Result<Value, String>>) {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let r = (|| -> Result<(String, String, Option<String>), String> {
            let parent = s("parent").or_else(|| caller.map(String::from)).ok_or("delegate needs a calling agent (or parent)")?;
            let pn = self.need(&parent)?;
            if pn.readonly {
                return Err("subagent nodes cannot delegate".into());
            }
            if let Some(c) = caller {
                if !self.store.in_subtree(c, &parent) {
                    return Err(format!("{parent} is outside your subtree"));
                }
            }
            let brief = s("brief").ok_or("missing required argument: brief")?;
            let cwd = match s("project") {
                Some(p) => Some(self.resolve_project(&p)?),
                // no project: a worktree of the parent's project, if it works in one
                None if pn.project.is_some() || pn.branch.is_some() && pn.parent.is_some() => None,
                None => return Err("name the project (a folder name under the projects folder, or an absolute path); list_projects shows them".into()),
            };
            Ok((parent, brief, cwd))
        })();
        let (parent, brief, cwd) = match r {
            Ok(v) => v,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if let Some(m) = s("mode") {
            if m != "auto" && m != "ask" {
                let _ = reply.send(Err("mode must be auto or ask".into()));
                return;
            }
        }
        let engine = s("engine").unwrap_or_default();
        let model = match super::choice::child_model(&engine, args) {
            Ok(model) => model,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let title = s("title").map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| brief_title(&brief));
        let task = self.tasks.create(&title, None, Some(&parent), true, "queued", &brief).id;
        self.emit_tasks();
        let r = SpawnReply::Delegate { brief, task, reply };
        self.begin_spawn(Some(parent), &engine, model, s("effort"), Some(title), cwd, true, s("mode"), Some("mcp"), None, r);
    }

    /// The delegated child exists: the parent's chat gets the card, the child its brief.
    pub(super) fn finish_delegate(&mut self, id: &str, brief: &str, task: &str) -> Result<Value, String> {
        let n = self.need(id)?;
        let parent = n.parent.clone().ok_or("a delegated agent needs a parent")?;
        let pt = self.need(&parent)?.title;
        if let Some(t) = self.tasks.get_mut(task) {
            t.owner = Some(id.to_string());
        }
        self.record(
            &parent,
            json!({"kind": "delegation", "child": id, "task": task, "title": n.title, "brief": clip(brief, 2000), "project": n.project, "cwd": n.cwd, "branch": n.branch, "engine": n.engine, "model": n.model}),
        );
        self.send(id, format!("[from {pt}] {brief}"))?;
        let mut v = self.node_json(&n);
        v["task"] = json!(task);
        v["note"] = json!("Started. It works on its own; its report will arrive in your chat as a [child finished] message when its turn ends. Do not wait for it.");
        Ok(v)
    }

    /// `message_child`, `stop_child`, `resume_child`, `list_projects`.
    pub(super) fn child_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if tool == "list_projects" {
            let mut out = vec![];
            if let Ok(rd) = std::fs::read_dir(self.projects.path()) {
                for e in rd.flatten() {
                    let p = e.path();
                    let name = e.file_name().to_string_lossy().to_string();
                    if !p.is_dir() || name.starts_with('.') || name.ends_with("-worktrees") {
                        continue;
                    }
                    out.push(json!({"name": name, "path": p.to_string_lossy(), "git": p.join(".git").exists()}));
                }
            }
            out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            return Ok(json!({"projects_dir": self.projects.path().to_string_lossy(), "projects": out}));
        }
        let id = s("node").ok_or("missing required argument: node")?;
        let n = self.need(&id)?;
        if let Some(c) = caller {
            if c == id || !self.store.in_subtree(c, &id) {
                return Err(format!("{id} is not one of your children or descendants"));
            }
        }
        if n.readonly {
            return Err("subagent nodes are read-only".into());
        }
        let from = caller.and_then(|c| self.store.get(c)).map(|c| c.title.clone()).unwrap_or_else(|| "the console".into());
        match tool {
            "message_child" => {
                let text = s("text").ok_or("missing required argument: text")?;
                let now = args.get("now").and_then(|v| v.as_bool()).unwrap_or(false);
                let busy = self.rt.get(&id).map(|r| r.turn).unwrap_or(false);
                self.send(&id, format!("[from {from}] {text}"))?;
                if busy && now {
                    self.send_now(&id)?;
                }
                Ok(json!({"ok": true, "queued": busy, "interrupted": busy && now}))
            }
            "stop_child" => {
                let end = args.get("end").and_then(|v| v.as_bool()).unwrap_or(false);
                self.interrupt(&id);
                if end {
                    self.end(&id, &format!("ended by {from}"));
                    self.task_ended(&id, &format!("ended by {from}"));
                } else {
                    self.record(&id, json!({"kind": "status", "text": format!("stopped by {from}")}));
                }
                Ok(json!({"ok": true, "ended": end}))
            }
            "resume_child" => {
                if !self.alive(&id) || self.held(&id) {
                    self.resume(&id)?;
                }
                if let Some(text) = s("text") {
                    self.send(&id, format!("[from {from}] {text}"))?;
                }
                Ok(json!({"ok": true, "status": self.need(&id)?.status}))
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    /// Interrupts the current turn. An interrupted turn never reports up: whoever stopped
    /// it is steering.
    pub(super) fn interrupt(&mut self, id: &str) {
        if self.rt.get(id).is_some_and(|r| r.turn) { self.hold_work(id); }
        if let Some(r) = self.rt.get_mut(id) {
            if r.turn {
                r.interrupted = true;
            }
            if let Some(h) = r.handle.as_ref() {
                h.interrupt();
            }
        }
    }

    /// The user acted on a reporting child from the console: its parent gets a short note
    /// (shown in the parent's chat now, read by the parent's engine with its next turn).
    pub(super) fn note_step_in(&mut self, id: &str, what: &str) {
        let Some(n) = self.store.get(id).cloned() else { return };
        let Some(parent) = n.parent.clone().filter(|_| n.delegated) else { return };
        if self.store.get(&parent).is_none() {
            return;
        }
        let text = format!("[note] The user stepped in on your child \"{}\" ({id}): {what}", n.title);
        self.record(&parent, json!({"kind": "child_note", "child": id, "title": n.title, "text": what}));
        if let Some(p) = self.store.get_mut(&parent) {
            p.inbox.push(json!({"kind": "note", "child": id, "text": text, "wake": false}));
        }
    }

    /// Carry the last reply and the turn's attachments, even if a tool posted
    /// them before the final text or the report text itself needs truncation.
    fn turn_report(&mut self, id: &str) -> (Option<String>, Vec<Value>) {
        let (events, _) = self.store.page(id, 400, None, None);
        let mut report = None;
        let mut shots = Vec::new();
        let mut turn = events.iter().rev().skip_while(|e| e["kind"] != "stop").skip(1)
            .take_while(|e| e["kind"] != "stop");
        for ev in &mut turn {
            if ev["kind"] != "text" && ev["kind"] != "screenshot" { continue; }
            if report.is_none() && ev["kind"] == "text" {
                report = ev["text"].as_str().map(|t| clip(t, 8000));
            }
            if let Some(images) = ev["screenshots"].as_array() {
                for shot in images.iter().rev() {
                    if shots.len() < crate::screenshots::MAX_SHOTS && !shots.contains(shot) {
                        shots.push(shot.clone());
                    }
                }
            }
            if ev["kind"] == "text" && shots.len() >= crate::screenshots::MAX_SHOTS { break; }
        }
        shots.reverse();
        (report, shots)
    }

    /// A reporting child that is still at work (in a turn, or with messages waiting).
    fn busy_children(&self, id: &str) -> Vec<String> {
        self.store
            .tree
            .nodes
            .iter()
            .filter(|c| c.parent.as_deref() == Some(id) && c.delegated && !c.archived)
            .filter(|c| self.rt.get(&c.id).map(|r| r.turn).unwrap_or(false) || !c.queue.is_empty())
            .map(|c| c.id.clone())
            .collect()
    }

    /// Called when a turn ended (Stop, or the process exited mid-turn), before anything queued
    /// goes out. Posts the turn's final message to the parent, unless the turn was interrupted
    /// or the child's own children are still working (their reports wake it, and that turn reports).
    pub(super) fn report_up(&mut self, id: &str, reason: &str, ok: bool, cost: Option<f64>, duration_ms: Option<u64>) {
        let Some(n) = self.store.get(id).cloned() else { return };
        let Some(parent) = n.parent.clone().filter(|_| n.delegated) else { return };
        let interrupted = self.rt.get_mut(id).map(|r| std::mem::take(&mut r.interrupted)).unwrap_or(false);
        if interrupted {
            self.task_turn_quiet(id, true, &[]);
        }
        if interrupted || self.store.get(&parent).map(|p| p.archived).unwrap_or(true) {
            return;
        }
        let busy = self.busy_children(id);
        if !busy.is_empty() {
            self.record(id, json!({"kind": "status", "text": format!("report to the parent held until {} finish{}", busy.join(", "), if busy.len() == 1 { "es" } else { "" })}));
            self.task_turn_quiet(id, false, &busy);
            return;
        }
        if ok && self.writeup_gate(id) { return; }
        let writeup_note = self.writeup_report_note(id).unwrap_or("");
        let (report, shots) = self.turn_report(id);
        let report = report.unwrap_or_else(|| "(its last turn ended without a message)".into());
        let mut facts = vec![];
        if let Some(d) = duration_ms {
            facts.push(secs(d));
        }
        if let Some(c) = cost.filter(|c| *c >= 0.01) {
            facts.push(format!("${c:.2}"));
        }
        let head = if ok { "[child finished]" } else { "[child failed]" };
        let text = format!(
            "{head} \"{}\" ({id}) {}{}.{writeup_note} Folder: {}{}.\nIts final message:\n---\n{report}\n---",
            n.title,
            if ok { "finished a turn".to_string() } else { format!("stopped: {reason}") },
            if facts.is_empty() { String::new() } else { format!(" ({})", facts.join(", ")) },
            n.cwd,
            n.branch.as_ref().map(|b| format!(", branch {b}")).unwrap_or_default(),
        );
        self.record(
            &parent,
            json!({"kind": "child_report", "screenshots": shots, "no_writeup": !writeup_note.is_empty(), "child": id, "title": n.title, "text": report, "ok": ok, "reason": reason, "duration_ms": duration_ms, "cost": cost, "branch": n.branch, "cwd": n.cwd}),
        );
        if let Some(p) = self.store.get_mut(&parent) {
            // its progress notes are stale once the report is in
            p.inbox.retain(|i| !(i["kind"] == "progress" && i["child"] == id));
            p.inbox.push(json!({"kind": "report", "child": id, "text": text, "wake": true, "at": now_ms()}));
        }
        let _ = self.save_work(&parent);
        self.task_reported(id, ok, &report);
        let parent_turn = self.rt.get(&parent).map(|r| r.turn).unwrap_or(false);
        if !parent_turn && !self.held_for_compaction(&parent) {
            self.flush_queue(&parent);
        }
    }

    /// What goes to the engine ahead of (or instead of) the user's queued messages.
    pub(super) fn inbox_text(inbox: &[Value]) -> String {
        let mut parts: Vec<String> = inbox.iter().map(item_text).filter(|t| !t.is_empty()).collect();
        if inbox.iter().any(|i| i["kind"] == "report") {
            parts.push("Relay this to the user now, in a few lines: what was done, where (branch and folder), and anything that needs their decision.".into());
        }
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::brief_title;

    #[test]
    fn titles_from_briefs_are_short_and_path_free() {
        let b = r"Project: units-cli (C:\Users\me\projects\units-cli)

Goal: add a --list flag that prints every unit.

Commit on your branch.";
        assert_eq!(brief_title(b), "units-cli: add a --list flag that prints…");
        assert_eq!(brief_title("Fix the rename bug in the sidebar."), "Fix the rename bug in the sidebar");
        assert_eq!(brief_title("## Goal: make `bun test` pass in /home/me/app"), "make `bun test` pass in");
        assert_eq!(brief_title(r"Project: C:\Users\me\projects\textstats-rs
Add word counts per line"), "Add word counts per line");
        assert_eq!(brief_title(""), "task");
        assert!(brief_title(&"word ".repeat(30)).chars().count() <= 41);
    }
}
