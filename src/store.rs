//! Persistence: `tree.json` for the tree, `<node>.jsonl` per transcript (append-only,
//! with patch lines folded in on load), `theme.json` for settings. The whole
//! transcript tail lives in memory so `open` never touches the disk.
//!
//! Transcripts are never deleted: removing an agent moves its jsonl (and its
//! compactions) to `archived/` next to a `<id>.json` copy of its node, so an ancestor
//! can still search and read what it did.
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::protocol::{now_ms, ThemeSettings, TreeFile, TreeNode};

struct Transcript {
    events: Vec<Value>,
    next_seq: u64,
    /// Last read or written: a transcript left alone is dropped from memory (B24).
    touched: std::time::Instant,
}

pub struct Store {
    dir: PathBuf,
    pub tree: TreeFile,
    transcripts: HashMap<String, Transcript>,
    dirty: bool,
    /// Removed agents: id -> parent, from `archived/<id>.json` (their history stays readable).
    gone: HashMap<String, Option<String>>,
    /// Transcripts already checked for cards and tools left open by a previous host: a
    /// transcript dropped from memory and read again is not checked twice.
    checked: std::collections::HashSet<String>,
}

pub fn seq_of(e: &Value) -> u64 {
    e.get("seq").and_then(|s| s.as_u64()).unwrap_or(0)
}

/// Reads a transcript file, folding patch lines into the events they change.
pub fn read_events(path: &Path) -> Vec<Value> {
    let mut events: Vec<Value> = vec![];
    let mut index: HashMap<u64, usize> = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else { return events };
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(target) = v.get("patch").and_then(|p| p.as_u64()) {
            if let Some(&i) = index.get(&target) {
                if let (Some(dst), Some(src)) = (events[i].as_object_mut(), v.as_object()) {
                    for (k, val) in src {
                        if k != "patch" && k != "ts" {
                            dst.insert(k.clone(), val.clone());
                        }
                    }
                }
            }
        } else if let Some(seq) = v.get("seq").and_then(|s| s.as_u64()) {
            index.insert(seq, events.len());
            events.push(v);
        }
    }
    events
}

impl Store {
    pub fn open(dir: &Path) -> Store {
        let _ = fs::create_dir_all(dir);
        let raw = fs::read_to_string(dir.join("tree.json")).ok();
        let mut tree = match &raw {
            Some(s) => serde_json::from_str::<TreeFile>(s).unwrap_or_else(|e| {
                tracing::error!("tree.json unreadable, starting empty: {e}");
                TreeFile::default()
            }),
            None => TreeFile::default(),
        };
        // Runtime status is not proof of an interrupted turn. Only an explicit
        // checkpoint can authorize recovery once the web endpoint is available.
        // Agents from before profiles get their default avatar, and the old `bot` key is
        // written back as `profile` (both on the first flush).
        let mut dirty = raw.is_some_and(|s| s.contains("\"bot\":"));
        for n in &mut tree.nodes {
            n.status = if n.status == "idle" && !n.archived && !n.readonly { "idle" } else { "ended" }.into();
            dirty |= n.ensure_profile();
        }
        // a section may name an agent deleted while the console was down
        let nodes = std::mem::take(&mut tree.nodes);
        dirty |= tree.layout.normalize(&nodes);
        tree.nodes = nodes;
        let mut gone = HashMap::new();
        if let Ok(rd) = fs::read_dir(dir.join("archived")) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                if let Some(n) = fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str::<TreeNode>(&s).ok()) {
                    gone.insert(n.id, n.parent);
                }
            }
        }
        Store { dir: dir.to_path_buf(), tree, transcripts: HashMap::new(), dirty, gone, checked: Default::default() }
    }

    // ---- tree ----
    pub fn get(&self, id: &str) -> Option<&TreeNode> {
        self.tree.nodes.iter().find(|n| n.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut TreeNode> {
        self.dirty = true;
        self.tree.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Brings the sidebar layout in line with the tree (sections.rs). True if it changed.
    pub fn normalize_layout(&mut self) -> bool {
        let changed = self.tree.layout.normalize(&self.tree.nodes);
        self.dirty |= changed;
        changed
    }

    /// Marks the tree (and its layout) as needing a save.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn new_id(&mut self, sub: bool) -> String {
        self.dirty = true;
        if sub {
            let id = format!("s{}", self.tree.next_sub);
            self.tree.next_sub += 1;
            id
        } else {
            let id = format!("a{}", self.tree.next_agent);
            self.tree.next_agent += 1;
            id
        }
    }

    pub fn add(&mut self, mut node: TreeNode) {
        node.ensure_profile();
        self.tree.nodes.push(node);
        self.dirty = true;
    }

    /// Removes the node from the tree. Its transcript and compactions move to `archived/`
    /// (with a copy of the node) instead of being deleted.
    pub fn remove(&mut self, id: &str) {
        let arch = self.dir.join("archived");
        let _ = fs::create_dir_all(&arch);
        if let Some(n) = self.get(id) {
            if let Ok(s) = serde_json::to_string_pretty(n) {
                let _ = fs::write(arch.join(format!("{id}.json")), s);
            }
            self.gone.insert(id.to_string(), n.parent.clone());
        }
        self.tree.recovery.remove(id);
        self.tree.nodes.retain(|n| n.id != id);
        self.transcripts.remove(id);
        for name in [format!("{id}.jsonl"), format!("{id}.compactions.jsonl")] {
            let live = self.dir.join(&name);
            if live.exists() {
                if let Err(e) = fs::rename(&live, arch.join(&name)) {
                    tracing::error!("could not archive {}: {e}", live.display());
                }
            }
        }
        self.dirty = true;
    }

    pub fn descendants(&self, id: &str) -> Vec<String> {
        let mut out = vec![];
        let mut stack = vec![id.to_string()];
        while let Some(pid) = stack.pop() {
            for n in &self.tree.nodes {
                if n.parent.as_deref() == Some(pid.as_str()) {
                    out.push(n.id.clone());
                    stack.push(n.id.clone());
                }
            }
        }
        out
    }

    /// The parent of a node, live or removed.
    pub fn parent_of(&self, id: &str) -> Option<String> {
        match self.get(id) {
            Some(n) => n.parent.clone(),
            None => self.gone.get(id).cloned().flatten(),
        }
    }

    /// A live or removed agent with this id.
    pub fn known(&self, id: &str) -> bool {
        self.get(id).is_some() || self.gone.contains_key(id)
    }

    /// A removed agent (its history is under `archived/`).
    pub fn is_gone(&self, id: &str) -> bool {
        self.get(id).is_none() && self.gone.contains_key(id)
    }

    /// `id` is `root` or one of its descendants, removed ones included.
    pub fn in_subtree(&self, root: &str, id: &str) -> bool {
        let mut cur = Some(id.to_string());
        let mut hops = 0;
        while let Some(c) = cur {
            if c == root {
                return true;
            }
            hops += 1;
            if hops > 10_000 {
                return false;
            }
            cur = self.parent_of(&c);
        }
        false
    }

    /// `root` and every descendant, removed ones included.
    pub fn subtree(&self, root: &str) -> Vec<String> {
        let mut all: Vec<(&str, Option<&str>)> = self.tree.nodes.iter().map(|n| (n.id.as_str(), n.parent.as_deref())).collect();
        all.extend(self.gone.iter().map(|(k, v)| (k.as_str(), v.as_deref())));
        let mut out = vec![root.to_string()];
        let mut i = 0;
        while i < out.len() {
            let p = out[i].clone();
            for (id, parent) in &all {
                if *parent == Some(p.as_str()) && !out.iter().any(|x| x == id) {
                    out.push(id.to_string());
                }
            }
            i += 1;
        }
        out
    }

    /// A project merge must see write errors before retiring the source project.
    pub fn save_layout(&mut self, layout: crate::sections::Layout) -> Result<(),String> {
        let previous = std::mem::replace(&mut self.tree.layout, layout);
        let result = self.write_tree();
        if result.is_err() { self.tree.layout = previous; }
        result
    }

    /// Atomic write: tmp file then rename.
    pub fn flush_tree(&mut self) {
        if !self.dirty {
            return;
        }
        if let Err(e) = self.write_tree() { tracing::error!("could not save tree.json: {e}"); }
    }

    pub(crate) fn write_tree(&mut self) -> Result<(),String> {
        let tmp = self.dir.join("tree.json.tmp");
        let bytes = serde_json::to_vec_pretty(&self.tree).map_err(|e|e.to_string())?;
        let replace = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, self.dir.join("tree.json"))?;
            #[cfg(unix)]
            fs::File::open(&self.dir)?.sync_all()?;
            Ok(())
        };
        replace().map_err(|e| e.to_string())?;
        self.dirty = false;
        Ok(())
    }

    // ---- transcripts ----
    /// The jsonl of a node: `<id>.jsonl`, or `archived/<id>.jsonl` once it was removed.
    pub fn transcript_path(&self, id: &str) -> PathBuf {
        if self.is_gone(id) {
            return self.dir.join("archived").join(format!("{id}.jsonl"));
        }
        self.dir.join(format!("{id}.jsonl"))
    }

    /// `<id>.compactions.jsonl` (or its archived copy).
    pub fn compactions_path(&self, id: &str) -> PathBuf {
        if self.is_gone(id) {
            return self.dir.join("archived").join(format!("{id}.compactions.jsonl"));
        }
        self.dir.join(format!("{id}.compactions.jsonl"))
    }

    fn load(&mut self, id: &str) -> &mut Transcript {
        if !self.transcripts.contains_key(id) {
            let events = read_events(&self.transcript_path(id));
            let next_seq = events.last().map(seq_of).unwrap_or(0) + 1;
            self.transcripts.insert(id.to_string(), Transcript { events, next_seq, touched: std::time::Instant::now() });
            if !self.is_gone(id) && self.checked.insert(id.to_string()) {
                self.close_interrupted(id);
            }
        }
        let t = self.transcripts.get_mut(id).unwrap();
        t.touched = std::time::Instant::now();
        t
    }

    /// Drops from memory the transcripts nobody read or wrote for `idle`, except `keep`'s
    /// (agents with a live process). They are on disk and read again when needed (B24).
    pub fn evict(&mut self, idle: std::time::Duration, keep: impl Fn(&str) -> bool) -> usize {
        let n = self.transcripts.len();
        self.transcripts.retain(|id, t| keep(id) || t.touched.elapsed() < idle);
        n - self.transcripts.len()
    }

    /// Transcripts held in memory (tests and metrics).
    pub fn loaded(&self) -> usize {
        self.transcripts.len()
    }

    /// The first load of a transcript in this host process: nothing in it can be live, since
    /// every engine process died with the previous host. Cards still waiting and tools still
    /// "running" are closed as interrupted, and a turn that never reached its stop gets one
    /// "console restarted" line (the thread offers Resume on it).
    fn close_interrupted(&mut self, id: &str) {
        let t = &self.transcripts[id];
        let stale: Vec<u64> = t
            .events
            .iter()
            .filter(|e| match (e["kind"].as_str(), e["status"].as_str()) {
                (Some("approval" | "question"), Some("pending")) => true,
                (Some("tool_call" | "subagent"), Some("running")) => true,
                _ => false,
            })
            .map(seq_of)
            .collect();
        let last_of = |k: &str| t.events.iter().rev().find(|e| e["kind"] == k).map(seq_of);
        let open_turn = matches!((last_of("user"), last_of("stop")), (Some(u), s) if s.is_none_or(|s| s < u));
        let restarted = t.events.last().is_some_and(|e| e["kind"] == "restarted");
        for seq in &stale {
            let mut changes = Map::new();
            changes.insert("status".into(), json!("interrupted"));
            changes.insert("reason".into(), json!("interrupted by a console restart"));
            self.patch(id, *seq, changes);
        }
        if (open_turn || !stale.is_empty()) && !restarted && !self.tree.recovery.contains_key(id) && !self.tree.upgrade.as_ref().is_some_and(|u| u.active.contains_key(id)) {
            let ev = self.append_prepare(id, json!({"kind": "restarted", "text": "The console restarted during this turn"}));
            self.append_commit(id, &ev);
        }
    }

    /// Every event of a transcript, oldest first (read once, then from memory).
    pub fn all(&mut self, id: &str) -> &[Value] {
        &self.load(id).events
    }

    fn append_line(&self, id: &str, line: &str) {
        let path = self.transcript_path(id);
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                let _ = f.write_all(line.as_bytes());
                let _ = f.write_all(b"\n");
            }
            Err(e) => tracing::error!("could not append to {}: {e}", path.display()),
        }
    }

    /// Assigns seq/ts, stores the event in memory and returns it. The caller
    /// broadcasts it and then calls `append_commit` to write the line, so the
    /// browser never waits for the disk.
    pub fn append_prepare(&mut self, id: &str, mut ev: Value) -> Value {
        // a pasted key is never kept verbatim (B33)
        crate::redact::mask_value(&mut ev);
        let t = self.load(id);
        let seq = t.next_seq;
        t.next_seq += 1;
        if let Some(o) = ev.as_object_mut() {
            o.insert("seq".into(), json!(seq));
            o.insert("ts".into(), json!(now_ms()));
        }
        t.events.push(ev.clone());
        ev
    }

    /// Undo a prepared row before it has been emitted or appended to disk.
    pub(crate) fn discard_prepared(&mut self, id: &str) {
        let t = self.load(id);
        t.events.pop();
        t.next_seq -= 1;
    }

    pub fn append_commit(&self, id: &str, ev: &Value) {
        self.append_line(id, &ev.to_string());
    }

    /// Updates an existing event in memory and writes a patch line.
    pub fn patch(&mut self, id: &str, seq: u64, mut changes: Map<String, Value>) -> Option<Value> {
        changes.values_mut().for_each(crate::redact::mask_value);
        let t = self.load(id);
        let ev = t.events.iter_mut().find(|e| seq_of(e) == seq)?;
        if let Some(o) = ev.as_object_mut() {
            for (k, v) in &changes {
                o.insert(k.clone(), v.clone());
            }
        }
        let out = ev.clone();
        let mut line = Map::new();
        line.insert("patch".into(), json!(seq));
        line.insert("ts".into(), json!(now_ms()));
        for (k, v) in changes {
            line.insert(k, v);
        }
        self.append_line(id, &Value::Object(line).to_string());
        Some(out)
    }

    /// Last `limit` events before `before` (exclusive), or everything after `after`.
    pub fn page(&mut self, id: &str, limit: usize, before: Option<u64>, after: Option<u64>) -> (Vec<Value>, bool) {
        self.page_from(id, limit, before, after, None)
    }

    /// Like `page`; with `from`, the page reaches back at least to that seq (at most 20000
    /// events), so a history-search hit far back loads contiguously with what is shown.
    pub fn page_from(&mut self, id: &str, limit: usize, before: Option<u64>, after: Option<u64>, from: Option<u64>) -> (Vec<Value>, bool) {
        let t = self.load(id);
        if let Some(after) = after {
            let start = t.events.partition_point(|e| seq_of(e) <= after);
            return (t.events[start..].to_vec(), false);
        }
        let end = match before {
            Some(b) => t.events.partition_point(|e| seq_of(e) < b),
            None => t.events.len(),
        };
        let mut start = end.saturating_sub(limit);
        if let Some(f) = from {
            start = start.min(t.events.partition_point(|e| seq_of(e) < f)).max(end.saturating_sub(20_000));
        }
        (t.events[start..end].to_vec(), start > 0)
    }

    /// Events with `from <= seq <= to`, oldest first.
    pub fn range(&mut self, id: &str, from: u64, to: u64) -> Vec<Value> {
        let t = self.load(id);
        let a = t.events.partition_point(|e| seq_of(e) < from);
        let b = t.events.partition_point(|e| seq_of(e) <= to);
        t.events[a..b.max(a)].to_vec()
    }

    // ---- theme ----
    pub fn load_theme(&self) -> ThemeSettings {
        let mut theme: ThemeSettings = fs::read_to_string(self.dir.join("theme.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Older versions serialized these two factory pairs even on appearance-only saves.
        // Retain the pair so switching back to fixed restores it.
        if theme.fixed_default.is_none() {
            theme.fixed_default = Some(theme.default_engine != "claude" || !matches!(theme.default_model.as_str(), "opus" | "sonnet" | ""));
        }
        // Best available seed on upgrade. Subsequent launches use the creation-time
        // snapshot even if an agent has since been edited, archived or removed.
        if theme.last_agent.is_none() {
            theme.last_agent = self.tree.nodes.iter()
                .filter(|n| n.origin.is_none() && !n.readonly && !n.delegated && n.routine.is_none())
                .max_by_key(|n| n.created)
                .map(|n| crate::protocol::AgentChoice { engine: n.engine.clone(), model: n.model.clone() });
        }
        theme
    }

    pub fn save_theme(&self, t: &ThemeSettings) {
        if let Ok(s) = serde_json::to_string_pretty(t) {
            let _ = fs::write(self.dir.join("theme.json"), s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_implicit_defaults_but_keep_deliberate_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path());
        for (engine, model, fixed) in [("claude", "opus", false), ("claude", "sonnet", false), ("claude", "haiku", true), ("codex", "gpt-5.5", true)] {
            let old = json!({"default_engine": engine, "default_model": model});
            fs::write(dir.path().join("theme.json"), old.to_string()).unwrap();
            let mut theme = store.load_theme();
            assert_eq!(theme.fixed_default, Some(fixed));
            assert_eq!(theme.default_model, model);
            theme.fixed_default = Some(!fixed);
            store.save_theme(&theme);
            assert_eq!(store.load_theme().fixed_default, Some(!fixed));
        }
    }

    #[test]
    fn migrates_bots_and_gives_every_agent_an_avatar() {
        let dir = tempfile::tempdir().unwrap();
        let node = |id: &str, extra: &str| {
            format!(r#"{{"id":"{id}","parent":null,"title":"T","engine":"mock","model":"m","effort":"low","perm_mode":"auto"{extra}}}"#)
        };
        let tree = format!(
            r#"{{"nodes":[{},{}],"nextAgent":3,"nextSub":1}}"#,
            node("a1", r##","bot":{"persona":"Old bot","rules":["x"],"avatar":{"shape":"visor","color":"#22aa66"}}"##),
            node("a2", "")
        );
        fs::write(dir.path().join("tree.json"), tree).unwrap();
        let mut s = Store::open(dir.path());
        let a1 = s.get("a1").unwrap().profile.clone().unwrap();
        assert_eq!(a1.persona, "Old bot");
        assert_eq!(a1.avatar.shape, "visor");
        let a2 = s.get("a2").unwrap().profile.clone().unwrap();
        assert_eq!(a2.avatar.shape, crate::protocol::Avatar::for_id("a2").shape, "default avatar from the id");
        assert_eq!(a2.persona, "");
        s.flush_tree();
        let written = fs::read_to_string(dir.path().join("tree.json")).unwrap();
        assert!(written.contains("\"profile\"") && !written.contains("\"bot\""), "{written}");
        // stable across loads
        let s2 = Store::open(dir.path());
        assert_eq!(s2.get("a2").unwrap().profile.as_ref().unwrap().avatar.color, a2.avatar.color);
    }

    /// B28: idle agents come back idle after a restart; the rest come back ended.
    #[test]
    fn a_restart_keeps_idle_agents_idle() {
        let dir = tempfile::tempdir().unwrap();
        let node = |id: &str, extra: &str| format!(r#"{{"id":"{id}","parent":null,"title":"T","engine":"mock","model":"m","effort":"low","perm_mode":"auto"{extra}}}"#);
        let tree = format!(
            r#"{{"nodes":[{},{},{},{},{}],"nextAgent":6,"nextSub":1}}"#,
            node("a1", r#","status":"idle""#),
            node("a2", r#","status":"ended""#),
            node("a3", r#","status":"working""#),
            node("a4", r#","status":"idle","archived":true"#),
            node("a5", "")
        );
        fs::write(dir.path().join("tree.json"), tree).unwrap();
        let s = Store::open(dir.path());
        let st = |id: &str| s.get(id).unwrap().status.clone();
        assert_eq!([st("a1"), st("a2"), st("a3"), st("a4"), st("a5")], ["idle", "ended", "ended", "ended", "ended"].map(String::from));
    }

    #[test]
    fn a_restart_closes_cards_and_tools_left_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path());
        s.add(serde_json::from_value::<TreeNode>(json!({"id": "a1", "parent": null, "title": "a1", "engine": "mock", "model": "m", "effort": "low", "perm_mode": "ask"})).unwrap());
        for ev in [
            json!({"kind": "user", "text": "edit it"}),
            json!({"kind": "tool_call", "id": "t1", "name": "Edit", "status": "running"}),
            json!({"kind": "approval", "id": "r1", "name": "Edit", "status": "pending"}),
            json!({"kind": "tool_call", "id": "t0", "name": "Read", "status": "done"}),
        ] {
            let ev = s.append_prepare("a1", ev);
            s.append_commit("a1", &ev);
        }
        s.flush_tree();
        // the host restarts: everything still open was cut off
        let mut s2 = Store::open(dir.path());
        let evs = s2.all("a1").to_vec();
        assert_eq!(evs[1]["status"], "interrupted");
        assert_eq!(evs[2]["status"], "interrupted");
        assert_eq!(evs[3]["status"], "done");
        assert_eq!(evs.last().unwrap()["kind"], "restarted");
        // once only, and on disk
        let mut s3 = Store::open(dir.path());
        let evs = s3.all("a1").to_vec();
        assert_eq!(evs.iter().filter(|e| e["kind"] == "restarted").count(), 1);
        assert_eq!(evs[2]["status"], "interrupted");
        // a finished turn gets no line
        let ev = s3.append_prepare("a1", json!({"kind": "stop", "reason": "done"}));
        s3.append_commit("a1", &ev);
        let mut s4 = Store::open(dir.path());
        assert_eq!(s4.all("a1").last().unwrap()["kind"], "stop");
    }

    /// B24: idle transcripts leave memory and come back from disk unchanged, seqs going on.
    #[test]
    fn idle_transcripts_leave_memory() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path());
        for (id, text) in [("a1", "one"), ("a2", "two")] {
            let ev = s.append_prepare(id, json!({"kind": "user", "text": text}));
            s.append_commit(id, &ev);
        }
        assert_eq!(s.loaded(), 2);
        assert_eq!(s.evict(std::time::Duration::from_secs(600), |_| false), 0, "recently touched");
        assert_eq!(s.evict(std::time::Duration::ZERO, |id| id == "a2"), 1, "a live agent's stays");
        assert_eq!(s.loaded(), 1);
        assert_eq!(s.all("a1")[0]["text"], "one");
        let ev = s.append_prepare("a1", json!({"kind": "user", "text": "three"}));
        assert_eq!(seq_of(&ev), 2);
        assert!(!s.all("a1").iter().any(|e| e["kind"] == "restarted"), "not checked twice");
    }

    #[test]
    fn removed_agents_keep_their_history_and_lineage() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path());
        let mk = |id: &str, parent: Option<&str>| {
            serde_json::from_value::<TreeNode>(json!({"id": id, "parent": parent, "title": id, "engine": "mock", "model": "m", "effort": "low", "perm_mode": "auto"})).unwrap()
        };
        s.add(mk("a1", None));
        s.add(mk("a2", Some("a1")));
        s.add(mk("a3", Some("a2")));
        let ev = s.append_prepare("a3", json!({"kind": "user", "text": "hello"}));
        s.append_commit("a3", &ev);
        s.remove("a3");
        s.remove("a2");
        assert!(dir.path().join("archived").join("a3.jsonl").exists());
        assert!(!dir.path().join("a3.jsonl").exists());
        assert!(s.in_subtree("a1", "a3"), "lineage survives removal");
        assert!(!s.in_subtree("a3", "a1"));
        assert_eq!(s.subtree("a1"), vec!["a1", "a2", "a3"]);
        assert_eq!(s.all("a3")[0]["text"], "hello", "readable from archived/");
        // and after a restart
        s.flush_tree();
        let mut s2 = Store::open(dir.path());
        assert!(s2.in_subtree("a1", "a3"));
        assert_eq!(s2.all("a3")[0]["text"], "hello");
    }
}
