//! The learning system in the tree (knowledge.rs is the store): the tools every agent uses to
//! read a project's knowledge and its libraries and to write learnings back (`learn`, and the
//! `learning_writeup` a finishing child is asked for), the user's one-click decisions, turning
//! the system on for a project (new, or made from a parent), libraries, and dreaming: a routine
//! that runs when a project has new user messages, reads them through `dream_material` and
//! proposes durable learnings. Agents only ever propose; files change when the user approves.
use serde_json::{json, Value};

use super::Manager;
use crate::bus::Client;
use crate::knowledge::{self, Draft, Source};
use crate::protocol::{now_ms, ClientOp};
use crate::routines::{Spec, Trigger};

/// Most characters of one user message in the dreaming material.
const MSG_CHARS: usize = 700;
/// Characters of the assistant message a user message reacted to.
const CONTEXT_CHARS: usize = 220;
/// Total characters of user messages in one dream (the rest goes to the next one).
const MATERIAL_CHARS: usize = 16_000;
/// Sessions looked at per dream, newest activity first.
const MATERIAL_SESSIONS: usize = 14;
const DREAM_PREFIX: &str = "Dreaming: ";

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

/// A message the console or another agent wrote, not the user.
fn machine_text(t: &str) -> bool {
    let t = t.trim_start();
    ["[from ", "[child ", "[note]", "[routine", "[console", "[learning", "[memory updated]", "[profile updated]", "[needs you]", "[progress]", "[system"].iter().any(|p| t.starts_with(p))
}

struct Entry {
    at: u64,
    session: String,
    node: String,
    text: String,
    after: String,
}

/// Where an agent stands with its end-of-task write-up.
#[derive(Default, Clone, Copy)]
pub(super) struct Writeup {
    /// It filed a learning or a write-up since it last reported.
    done: bool,
    /// It was asked once to write up.
    asked: bool,
}

impl Manager {
    /// Use the displayed root, even if a child is in another worktree.
    fn project_key(&self, n: &crate::protocol::TreeNode) -> Option<String> {
        let mut id = n.id.as_str();
        let mut parent = n.parent.as_deref();
        for _ in 0..self.store.tree.nodes.len() {
            let Some(p) = parent else { break };
            id = p;
            parent = self.store.get(p)?.parent.as_deref();
        }
        let layout = &self.store.tree.layout;
        layout.section(layout.section_of(id)?).map(|s| s.key.clone())
    }

    /// The knowledge block of an agent's memory (empty outside projects with the system on).
    pub(super) fn knowledge_block(&self, n: &crate::protocol::TreeNode) -> String {
        match self.project_key(n) {
            Some(p) => self.knowledge.block(&p),
            None => String::new(),
        }
    }

    /// Once a few seconds: files edited by hand are picked up, and open screens refresh.
    pub(super) fn tick_knowledge(&mut self) {
        if self.knowledge.refresh() {
            self.knowledge_changed();
        }
    }

    pub(super) fn knowledge_changed(&mut self) {
        self.emit(json!({"type": "knowledge_changed", "version": self.knowledge.version(), "pending": self.knowledge.pending(None)}));
    }

    fn project_arg(&self, caller: Option<&str>, args: &Value) -> Result<String, String> {
        if let Some(p) = args.get("project").and_then(|v| v.as_str()).map(knowledge::slug).filter(|p| !p.is_empty()) {
            return Ok(p);
        }
        caller
            .and_then(|c| self.store.get(c))
            .and_then(|n| self.project_key(n))
            .ok_or_else(|| "name the sidebar project using its key from list_sections".to_string())
    }

    fn may_set_up(&self, caller: Option<&str>) -> bool {
        caller.is_none_or(|c| self.store.get(c).is_some_and(|n| n.parent.is_none() || n.routine.is_some()))
    }

    fn source_of(&self, caller: Option<&str>, via: &str) -> Source {
        let n = caller.and_then(|c| self.store.get(c));
        let dreamer = n.is_some_and(|n| n.title.starts_with(DREAM_PREFIX));
        Source { agent: caller.unwrap_or_default().to_string(), engine: n.map(|n| n.engine.clone()).unwrap_or_else(|| "console".into()), via: if dreamer { "dream".into() } else { via.to_string() } }
    }

    /// The one path a learning takes into the review queue (`learn`, `learning_writeup`, and the
    /// dreaming pass all end here). `target`: the project's own knowledge (default) or a library.
    fn file_learning(&mut self, caller: Option<&str>, args: &Value, via: &str, default_project: Option<&str>) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let evidence: Vec<String> = match args.get("evidence") {
            Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).map(String::from).collect(),
            Some(Value::String(t)) => t.lines().map(|l| l.trim().trim_start_matches("- ").to_string()).filter(|l| !l.is_empty()).collect(),
            _ => vec![],
        };
        let project = s("project").map(|p| knowledge::slug(&p)).or_else(|| default_project.map(String::from));
        let (project, library) = match s("target").as_deref() {
            None | Some("project") => (project, None),
            Some(lib) => (project.filter(|p| self.knowledge.has_project(p)), Some(knowledge::slug(lib))),
        };
        let d = Draft {
            project,
            library,
            kind: "rule".into(),
            action: s("action").unwrap_or_else(|| "add".into()),
            section: s("section").unwrap_or_default(),
            text: s("text").unwrap_or_default(),
            old: s("old_text").unwrap_or_default(),
            why: s("why").unwrap_or_default(),
            evidence,
            source: self.source_of(caller, via),
            ..Draft::default()
        };
        let p = self.knowledge.propose(d)?;
        self.note_writeup(caller);
        self.knowledge_changed();
        Ok(json!({"ok": true, "proposal": p, "note": "Filed for the user to approve; nothing changes before. Carry on."}))
    }

    /// The caller has contributed to the learning system: its end-of-task write-up counts as done.
    fn note_writeup(&mut self, caller: Option<&str>) {
        if let Some(c) = caller {
            self.writeups.entry(c.to_string()).or_default().done = true;
        }
    }

    /// `knowledge_read`, `learn`, `learning_writeup`, `library_doc`, `library_doc_propose`,
    /// `library_create`, `learning_set`, `dream_material`, `dreaming_set`.
    pub(super) fn knowledge_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let own_project = || caller.and_then(|c| self.store.get(c)).and_then(|n| self.project_key(n));
        match tool {
            "knowledge_read" => {
                let p = self.project_arg(caller, args)?;
                let text = self.knowledge.knowledge(&p).ok_or_else(|| format!("{p} has no knowledge; learning_set turns its learning system on"))?;
                let m = self.knowledge.meta(&p);
                let rules: serde_json::Map<String, Value> = m.libraries.iter().filter_map(|l| self.knowledge.doc(l, "rules").map(|t| (l.clone(), json!(t)))).collect();
                let docs: Vec<_> = m.libraries.iter().flat_map(|l| self.knowledge.docs(l)).collect();
                Ok(json!({"project": p, "knowledge": text, "learning": m.learning, "started_from": m.parent, "libraries": m.libraries, "library_rules": rules, "library_docs": docs, "pending_proposals": self.knowledge.pending(Some(&p))}))
            }
            "learn" => self.file_learning(caller, args, "", own_project().as_deref()),
            "learning_writeup" => {
                let items = args.get("learnings").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let none = args.get("none").and_then(|v| v.as_bool()).unwrap_or(false);
                if items.is_empty() && !none {
                    return Err("pass learnings (a list of {text, target?, section?, why?}), or none=true with a reason if nothing durable came out of this task".into());
                }
                let project = own_project();
                let mut filed = vec![];
                let mut skipped = vec![];
                for it in &items {
                    match self.file_learning(caller, it, "writeup", project.as_deref()) {
                        Ok(v) => filed.push(v["proposal"]["id"].clone()),
                        Err(e) => skipped.push(json!({"text": it["text"], "why": e})),
                    }
                }
                self.note_writeup(caller);
                if none {
                    self.record_writeup_none(caller, args);
                }
                Ok(json!({"ok": true, "filed": filed, "skipped": skipped, "note": "Thank you. Finish with your report."}))
            }
            "library_doc" => match (s("library").map(|l| knowledge::slug(&l)), s("name")) {
                (None, _) => {
                    let libs: Vec<Value> = self.knowledge.libraries().iter().map(|l| json!({"library": l, "description": self.knowledge.lib_meta(l).description, "docs": self.knowledge.docs(l)})).collect();
                    Ok(json!({"libraries": libs}))
                }
                (Some(l), None) => {
                    if !self.knowledge.has_library(&l) {
                        return Err(format!("no library named {l}"));
                    }
                    Ok(json!({"library": l, "description": self.knowledge.lib_meta(&l).description, "rules": self.knowledge.doc(&l, "rules"), "docs": self.knowledge.docs(&l)}))
                }
                (Some(l), Some(n)) => {
                    let name = knowledge::slug(&n);
                    let text = self.knowledge.doc(&l, &name).ok_or_else(|| format!("no doc {name} in {l} (library_doc with the library name lists them)"))?;
                    Ok(json!({"library": l, "name": name, "text": text}))
                }
            },
            "library_doc_propose" => {
                let mut evidence: Vec<String> = vec![];
                for k in ["evidence", "links"] {
                    match args.get(k) {
                        Some(Value::Array(a)) => evidence.extend(a.iter().filter_map(|x| x.as_str()).map(String::from)),
                        Some(Value::String(t)) => evidence.extend(t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty())),
                        _ => {}
                    }
                }
                let d = Draft {
                    project: own_project().filter(|p| self.knowledge.has_project(p)),
                    library: s("library").map(|l| knowledge::slug(&l)),
                    kind: "doc".into(),
                    action: s("action").unwrap_or_else(|| "append".into()),
                    section: s("section").unwrap_or_default(),
                    text: s("text").unwrap_or_default(),
                    doc: knowledge::slug(&s("name").ok_or("missing required argument: name")?),
                    why: s("why").unwrap_or_default(),
                    evidence,
                    source: self.source_of(caller, ""),
                    ..Draft::default()
                };
                let p = self.knowledge.propose(d)?;
                self.note_writeup(caller);
                self.knowledge_changed();
                Ok(json!({"ok": true, "proposal": p, "note": "Filed for the user to approve; nothing changes before. Carry on."}))
            }
            "library_create" => {
                if !self.may_set_up(caller) {
                    return Err("only top-level agents create libraries; ask yours".into());
                }
                let key = self.knowledge.create_library(&s("name").ok_or("missing required argument: name")?, &s("description").unwrap_or_default())?;
                self.knowledge_changed();
                Ok(json!({"ok": true, "library": key, "note": "Attach it to a project with learning_set(project, libraries)."}))
            }
            "learning_set" => {
                if !self.may_set_up(caller) {
                    return Err("only top-level agents set up a project's learning system; ask yours".into());
                }
                let p = self.project_arg(caller, args)?;
                let libs = args.get("libraries").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(knowledge::slug).collect::<Vec<_>>());
                let key = self.apply_learning_set(&p, args.get("enabled").and_then(|v| v.as_bool()), s("from").as_deref(), libs, args.get("writeup").and_then(|v| v.as_bool()), args.get("dreaming").and_then(|v| v.as_bool()), caller)?;
                Ok(json!({"ok": true, "project": key, "meta": self.knowledge.meta(&key), "note": "Agents in this sidebar project and their children receive the knowledge and libraries on their next turn."}))
            }
            "dream_material" => {
                let p = self.project_arg(caller, args)?;
                if !self.knowledge.has_project(&p) {
                    return Err(format!("{p} has no knowledge"));
                }
                let since = match args.get("since_hours").and_then(|v| v.as_f64()) {
                    Some(h) => now_ms().saturating_sub((h.max(0.0) * 3_600_000.0) as u64),
                    None => self.knowledge.dreamed_until(&p),
                };
                let (entries, until, more) = self.gather_material(&p, since);
                if args.get("since_hours").is_none() {
                    let _ = self.knowledge.set_meta(&p, |m| m.dreamed_until = until);
                }
                let m = self.knowledge.meta(&p);
                let rules: serde_json::Map<String, Value> = m.libraries.iter().filter_map(|l| self.knowledge.doc(l, "rules").map(|t| (l.clone(), json!(t)))).collect();
                Ok(json!({
                    "project": p,
                    "messages": entries.iter().map(|e| json!({"at": e.at, "session": e.session, "node": e.node, "user_said": e.text, "reacting_to": e.after})).collect::<Vec<_>>(),
                    "more_waiting": more,
                    "knowledge": self.knowledge.knowledge(&p),
                    "libraries": m.libraries,
                    "library_rules": rules,
                    "library_docs": m.libraries.iter().flat_map(|l| self.knowledge.docs(l)).collect::<Vec<_>>(),
                    "already_proposed": self.knowledge.proposals(Some(&p), 0).iter().map(|x| json!({"id": x.id, "library": x.library, "kind": x.kind, "action": x.action, "text": x.text, "doc": x.doc})).collect::<Vec<_>>(),
                    "project_folder": self.project_folder(&p),
                    "note": if entries.is_empty() { "No new user messages since the last dream: reply exactly [quiet]." } else { "File one proposal per durable lesson with learn / library_doc_propose; nothing changes until the user approves." },
                }))
            }
            "dreaming_set" => {
                let p = self.project_arg(caller, args)?;
                let on = args.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                let r = self.set_dreaming(&p, on, caller)?;
                Ok(json!({"ok": true, "project": p, "dreaming": on, "routine": r}))
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    /// A write-up with nothing to record still leaves a line in the agent's own log.
    fn record_writeup_none(&mut self, caller: Option<&str>, args: &Value) {
        if let Some(c) = caller {
            let why = args.get("reason").and_then(|v| v.as_str()).unwrap_or("nothing durable").to_string();
            self.record(c, json!({"kind": "status", "text": format!("learning write-up: nothing to record ({})", clip(&why, 160))}));
        }
    }

    /// Turns a project's learning system on or off, creating its knowledge (empty, or from a
    /// parent), attaching libraries, and setting the write-up and dreaming switches.
    #[allow(clippy::too_many_arguments)]
    fn apply_learning_set(&mut self, project: &str, enabled: Option<bool>, from: Option<&str>, libraries: Option<Vec<String>>, writeup: Option<bool>, dreaming: Option<bool>, caller: Option<&str>) -> Result<String, String> {
        let on = enabled.unwrap_or(true);
        let key = if on {
            let attach: Vec<String> = libraries.clone().unwrap_or_default();
            let key = self.knowledge.enable_project(project, from, &attach)?;
            if let Some(l) = libraries {
                // the list is the whole truth: what is not in it is detached
                self.knowledge.set_meta(&key, |m| m.libraries = l)?;
            }
            key
        } else {
            let key = knowledge::slug(project);
            self.knowledge.set_meta(&key, |m| m.learning = false)?;
            key
        };
        if let Some(w) = writeup {
            self.knowledge.set_meta(&key, |m| m.writeup = w)?;
        }
        if let Some(d) = dreaming {
            self.set_dreaming(&key, d, caller)?;
        }
        self.knowledge_changed();
        Ok(key)
    }

    /// Only suggest a checkout when the project has one unambiguous folder.
    fn project_folder(&self, key: &str) -> Option<String> {
        let project = self.store.tree.layout.sections.iter().find(|s| s.key == key)?;
        let [folder] = project.folders.as_slice() else { return None };
        std::path::Path::new(folder).is_dir().then(|| folder.clone())
    }

    /// The user's messages in the project's sessions since `since`, oldest first, up to the
    /// character budget. Returns them, the time the next dream starts from, and whether more wait.
    fn gather_material(&mut self, project: &str, since: u64) -> (Vec<Entry>, u64, bool) {
        // Index once per pass. Engine-created read-only sessions contain
        // machine-generated subtask prompts, not user feedback.
        let Some(group) = self.store.tree.layout.sections.iter().find(|s| s.key == project) else {
            return (vec![], since, false);
        };
        let mut children = std::collections::HashMap::<&str, Vec<&str>>::new();
        for n in &self.store.tree.nodes {
            if let Some(parent) = n.parent.as_deref() {
                children.entry(parent).or_default().push(&n.id);
            }
        }
        let mut members = std::collections::HashSet::new();
        let mut todo: Vec<_> = group.agents.iter().map(String::as_str).collect();
        while let Some(id) = todo.pop() {
            if members.insert(id) && let Some(kids) = children.remove(id) {
                todo.extend(kids);
            }
        }
        let mut nodes: Vec<_> = self.store.tree.nodes.iter()
            .filter(|n| !n.readonly && n.routine.is_none() && n.updated > since && members.contains(n.id.as_str()))
            .map(|n| (n.updated, n.id.clone(), n.title.clone()))
            .collect();
        nodes.sort_by_key(|n| std::cmp::Reverse(n.0));
        nodes.truncate(MATERIAL_SESSIONS);
        let mut all: Vec<Entry> = vec![];
        for (_, id, title) in nodes {
            let (events, _) = self.store.page(&id, 400, None, None);
            let mut last_assistant = String::new();
            for ev in &events {
                let at = ev["ts"].as_u64().unwrap_or(0);
                match ev["kind"].as_str() {
                    Some("text") => last_assistant = ev["text"].as_str().unwrap_or("").to_string(),
                    Some("user") if at > since => {
                        let t = ev["text"].as_str().unwrap_or("").trim();
                        if t.len() >= 4 && !machine_text(t) {
                            all.push(Entry { at, session: title.clone(), node: id.clone(), text: clip(t, MSG_CHARS), after: clip(&last_assistant, CONTEXT_CHARS) });
                        }
                    }
                    _ => {}
                }
            }
        }
        all.sort_by_key(|e| e.at);
        let mut used = 0;
        let mut cut = all.len();
        for (i, e) in all.iter().enumerate() {
            used += e.text.chars().count() + e.after.chars().count();
            if used > MATERIAL_CHARS && i > 0 {
                cut = i;
                break;
            }
        }
        let more = cut < all.len();
        all.truncate(cut);
        let until = if more { all.last().map(|e| e.at).unwrap_or(since) } else { now_ms() };
        (all, until, more)
    }

    /// Sets up (or pauses) the project's dreaming routine.
    fn set_dreaming(&mut self, project: &str, on: bool, caller: Option<&str>) -> Result<Value, String> {
        if !self.knowledge.has_project(project) {
            return Err(format!("{project} has no knowledge: turn its learning system on first"));
        }
        let meta = self.knowledge.meta(project);
        if let Some(rid) = meta.routine.clone().filter(|r| self.routines.get(r).is_some()) {
            let (r, _) = self.routines.update(&rid, Spec { enabled: Some(on), ..Spec::default() })?;
            self.emit_routines();
            return Ok(self.routine_json(&r));
        }
        if !on {
            return Ok(json!(null));
        }
        let owner = caller
            .map(String::from)
            .filter(|c| self.store.get(c).is_some_and(|n| n.parent.is_none()))
            .or_else(|| self.store.tree.nodes.iter().find(|n| n.main && !n.archived).map(|n| n.id.clone()))
            .or_else(|| self.store.tree.nodes.iter().find(|n| n.parent.is_none() && !n.archived && n.routine.is_none()).map(|n| n.id.clone()))
            .ok_or("dreaming runs as one of your top-level agents: start one first")?;
        let engine = self.store.get(&owner).map(|n| n.engine.clone()).unwrap_or_default();
        let folder = self.project_folder(project);
        let spec = Spec {
            name: Some(format!("{DREAM_PREFIX}{project}")),
            prompt: Some(dream_prompt(project, folder.as_deref())),
            trigger: Some(Trigger::Cron { cron: "5 * * * *".into(), tz: String::new(), flexible: 10 }),
            enabled: Some(true),
            quiet: Some(true),
            // the cheap model for a background pass (Claude only: other engines keep the owner's)
            model: Some((engine == "claude").then(|| "sonnet".to_string())),
            ..Spec::default()
        };
        let (r, _) = self.routines.create(&owner, caller, spec)?;
        let rid = r.id.clone();
        self.knowledge.set_meta(project, |m| m.routine = Some(rid))?;
        self.emit_routines();
        self.knowledge_changed();
        Ok(self.routine_json(&r))
    }

    /// Before a dreaming run starts: only when the project's sessions have new user messages.
    /// Returns why not, when it should be skipped.
    pub(super) fn dream_skip_reason(&mut self, routine_name: &str, how: &str) -> Option<String> {
        let project = routine_name.strip_prefix(DREAM_PREFIX)?;
        if how == "manual" {
            return None;
        }
        if !self.knowledge.has_project(project) {
            return Some(format!("{project} has no knowledge any more"));
        }
        let since = self.knowledge.dreamed_until(project);
        let (entries, _, _) = self.gather_material(project, since);
        entries.is_empty().then(|| "no new user messages in this project since the last dream".to_string())
    }

    // ---- the end-of-task write-up ----

    /// A delegated child's turn ended in a project with the learning system on: it is asked
    /// once to write up what it learned before its report goes up. True: the report waits.
    pub(super) fn writeup_gate(&mut self, id: &str) -> bool {
        let Some(n) = self.store.get(id) else { return false };
        if !n.delegated || n.routine.is_some() {
            return false;
        }
        let Some(p) = self.project_key(n) else { return false };
        if !self.knowledge.wants_writeup(&p) {
            return false;
        }
        let st = self.writeups.entry(id.to_string()).or_default();
        if st.done || st.asked {
            return false;
        }
        st.asked = true;
        self.record(id, json!({"kind": "status", "text": "asked to write up what it learned before reporting"}));
        let text = "[learning] Before you report: this project has a learning system. Record what this task taught you with learning_writeup: a list of learnings (each: text; optional target = a library name, section, why, evidence), or none=true with a reason if nothing durable came out of it. Use `learn` for a single one. Then finish with your report.".to_string();
        if self.send(id, text).is_err() {
            self.writeups.remove(id);
            return false;
        }
        true
    }

    /// The report is going up: the write-up state resets. Some(note) when it was asked for and
    /// did not come.
    pub(super) fn writeup_report_note(&mut self, id: &str) -> Option<&'static str> {
        let st = self.writeups.remove(id)?;
        (st.asked && !st.done).then_some(" It recorded no learning write-up.")
    }

    // ---- the user's screen ----

    fn knowledge_json(&self, project: Option<&str>) -> Value {
        let mut v = self.knowledge.summary();
        v["type"] = json!("knowledge");
        v["version"] = json!(self.knowledge.version());
        v["project"] = json!(project);
        v["proposals"] = json!(self.knowledge.proposals(project, 15));
        if let Some(p) = project {
            v["knowledge"] = json!(self.knowledge.knowledge(p));
            let m = self.knowledge.meta(p);
            v["parent"] = json!(m.parent);
            v["learning"] = json!(m.learning && self.knowledge.has_project(p));
            v["writeup"] = json!(m.writeup);
            v["attached"] = json!(m.libraries);
            v["dreaming"] = json!(m.routine.as_deref().and_then(|r| self.routines.get(r)).map(|r| r.enabled).unwrap_or(false));
            v["routine"] = json!(m.routine);
            v["dreamed_until"] = json!(m.dreamed_until);
        }
        v
    }

    /// The Knowledge screen's ops.
    pub(super) fn knowledge_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::KnowledgeGet { project, library, doc, node } => {
                // the screen asks for the project of the agent it is open on
                let folder = node.as_deref().and_then(|n| self.store.get(n)).and_then(|n| self.project_key(n));
                let project = project.or(folder.clone());
                let mut v = self.knowledge_json(project.as_deref());
                v["folder"] = json!(folder);
                if let (Some(l), Some(d)) = (library, doc) {
                    v["doc"] = json!({"library": l, "name": d, "text": self.knowledge.doc(&l, &d)});
                }
                client.send(&v);
                return Ok(());
            }
            ClientOp::ProposalDecide { id, approve, text, target } => {
                self.knowledge.decide(&id, approve, text.as_deref(), target.as_deref())?;
            }
            ClientOp::KnowledgeSave { project, text } => self.knowledge.save_knowledge(&project, &text)?,
            ClientOp::LibraryDocSave { library, name, text } => self.knowledge.save_doc(&library, &name, &text)?,
            ClientOp::LibraryCreate { name, description } => {
                self.knowledge.create_library(&name, description.as_deref().unwrap_or(""))?;
            }
            ClientOp::LearningSet { project, enabled, from, libraries, writeup, dreaming } => {
                self.apply_learning_set(&project, enabled, from.as_deref(), libraries, writeup, dreaming, None)?;
            }
            ClientOp::DreamingSet { project, enabled } => {
                self.set_dreaming(&project, enabled, None)?;
            }
            ClientOp::DreamNow { project } => {
                let rid = self.knowledge.meta(&project).routine.ok_or("dreaming is not set up for this project")?;
                self.fire_routine(&rid, "manual", None)?;
            }
            _ => {}
        }
        // open Knowledge screens fetch again
        self.knowledge_changed();
        Ok(())
    }
}

/// The routine prompt of a project's dreaming pass.
pub fn dream_prompt(project: &str, folder: Option<&str>) -> String {
    format!(
        "You are the dreaming pass for the project \"{project}\". Your job: turn what the user said and decided in this project's sessions since the last pass into durable knowledge, so that future agents already know it and the user never has to repeat themselves. Nothing you file changes anything until the user approves it with one click.\n\n\
1. Call dream_material(project=\"{project}\"). It returns the user's new messages (each with what it was reacting to), the project's knowledge, the attached libraries' rules and docs, and the proposals already waiting. If there are no new messages, reply exactly [quiet].\n\
2. For each durable lesson, file ONE proposal with `learn` (text; why = what the user said or what happened; evidence = a short quote, file path or commit):\n\
   - for this project only (its facts, names, decisions, preferences): leave target unset;\n\
   - for something that would hold in other projects too, when one of the attached libraries fits (its rules and docs tell you what it covers): target = that library's name;\n\
   - to add to or correct a library doc when the user or the code settled something about it, use library_doc_propose (read the doc first with library_doc). When code changed, name where: file paths and commit hashes (read-only git: git -C <folder> log --since=\"2 days ago\" --stat).\n\
   Use section for the topic (free-form); reuse a section that already exists when one fits.\n\
3. Skip one-off tasks, bugs, status reports, anything already recorded or already waiting, and anything only true today. Prefer action replace or remove (old_text = the existing entry, exactly) when a new decision contradicts one. When the user rejected something and said why, record the reason. File at most 8 proposals.\n\
4. Finish with one line: \"N proposals filed\". If you filed none, reply exactly [quiet].\n\n\
{folder} Never edit files, commit or run anything that changes a repository; you only read and propose.",
        folder = folder.map(|f| format!("The project's main checkout is {f} (read-only for you).")).unwrap_or_else(|| "The project's folder is under the projects folder (list_projects).".into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_messages_are_not_the_user() {
        assert!(machine_text("[from Main] Fix the bug"));
        assert!(machine_text("  [child finished] \"x\" finished"));
        assert!(machine_text("[learning] Before you report"));
        assert!(!machine_text("the build should be quieter"));
        assert!(!machine_text("[sic] he said"));
    }

    #[test]
    fn the_dream_prompt_names_the_tools_and_forbids_edits() {
        let p = dream_prompt("my-project", Some("C:\\x\\my-project"));
        for t in ["dream_material", "learn", "library_doc_propose", "[quiet]", "Never edit files"] {
            assert!(p.contains(t), "{t}");
        }
        assert!(p.contains("my-project") && p.contains("C:\\x\\my-project"));
    }
}
