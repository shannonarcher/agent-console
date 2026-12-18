//! Memory facts for agents (facts.rs): the memory_remember / memory_recall / memory_forget /
//! memory_list tools, the Facts section of the Memory tab, and context_blocks, the facts block
//! every engine gets in its session prompt (and again with its next message when it changes).
//!
//! Visibility: an agent sees the user's facts and its own ("agent:<id>"). User facts are
//! written by top-level agents, routine runs (their owner's work) and the user; a coding child
//! keeps its own facts and asks up the tree for user ones.
use serde_json::{json, Value};

use super::Manager;
use crate::bus::Client;
use crate::facts::{project_of, Fact, Source, KINDS};
use crate::protocol::{ClientOp, TreeNode};

impl Manager {
    /// The scopes an agent sees: the user's and its own. The console itself (no caller) sees all.
    fn fact_scopes(&self, caller: Option<&str>) -> Vec<String> {
        match caller {
            Some(c) => vec!["user".into(), format!("agent:{c}")],
            None => {
                let mut v: Vec<String> = vec!["user".into()];
                v.extend(self.store.tree.nodes.iter().map(|n| format!("agent:{}", n.id)));
                v
            }
        }
    }

    fn fact_visible(&self, caller: Option<&str>, f: &Fact) -> bool {
        caller.is_none_or(|c| f.scope == "user" || f.scope == format!("agent:{c}"))
    }

    /// May save or drop user facts: a top-level agent, a routine run, or the console itself.
    fn may_write_user(&self, caller: Option<&str>) -> bool {
        caller.is_none_or(|c| self.store.get(c).is_some_and(|n| n.parent.is_none() || n.routine.is_some()))
    }

    /// The facts block for an agent's session prompt (about 2 KB at most, cached in facts.rs, so
    /// this is cheap on every message): coding children get the behavior rules only.
    pub(super) fn context_blocks(&self, n: &TreeNode) -> String {
        let lean = n.parent.is_some() && n.routine.is_none();
        let scopes = vec!["user".to_string(), format!("agent:{}", n.id)];
        let project = project_of(&n.cwd);
        self.facts.context_block(&scopes, project.as_deref(), lean)
    }

    /// The hash of the memory a writer's session holds, if it is current: taken before a
    /// change, so facts_changed only skips the update for a session that saw everything else.
    fn seen_current(&self, writer: Option<&str>) -> Option<u64> {
        let w = writer?;
        let h = self.store.get(w).map(|n| self.memory_block(n).1)?;
        (self.rt.get(w)?.memory_seen == Some(h)).then_some(h)
    }

    /// After a change: open Memory tabs refetch. The writer's own session knows what it just
    /// wrote, so if it was current before (seen_current), its memory hash moves on; every other
    /// session hears the new block with its next message.
    fn facts_changed(&mut self, writer: Option<&str>, was_current: Option<u64>) {
        self.emit(json!({"type": "facts_changed", "version": self.facts.version()}));
        if let (Some(w), Some(_)) = (writer, was_current) {
            if let Some(n) = self.store.get(w).cloned() {
                let h = self.memory_block(&n).1;
                if let Some(r) = self.rt.get_mut(w) {
                    r.memory_seen = Some(h);
                }
            }
        }
    }

    fn resolve_scope(&self, caller: Option<&str>, scope: Option<&str>, kind: &str, node: Option<&str>) -> Result<String, String> {
        let own = caller.or(node);
        Ok(match scope {
            Some("user") => "user".into(),
            Some("agent" | "self" | "mine") => format!("agent:{}", own.ok_or("scope agent needs an agent (node)")?),
            Some(s) if s.starts_with("agent:") && caller.is_none() => s.to_string(),
            Some(s) => return Err(format!("scope must be user or agent, not {s:?}")),
            None if kind == "note" && own.is_some() => format!("agent:{}", own.unwrap_or_default()),
            None => "user".into(),
        })
    }

    pub(super) fn fact_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let kind = s("type").or_else(|| s("kind"));
        if let Some(k) = kind.as_deref() {
            if !crate::facts::valid_kind(k) {
                return Err(format!("type must be one of {}", KINDS.join(", ")));
            }
        }
        match tool {
            "memory_remember" => {
                let text = s("text").ok_or("missing required argument: text")?;
                let id = s("id");
                let old = match id.as_deref() {
                    Some(i) => Some(self.facts.get(i).cloned().filter(|f| self.fact_visible(caller, f)).ok_or_else(|| format!("no such fact: {i}"))?),
                    None => None,
                };
                let kind = kind.or_else(|| old.as_ref().map(|f| f.kind.clone())).ok_or_else(|| format!("missing required argument: type (one of {})", KINDS.join(", ")))?;
                let scope = match (s("scope"), &old) {
                    (None, Some(f)) => f.scope.clone(),
                    (sc, _) => self.resolve_scope(caller, sc.as_deref(), &kind, None)?,
                };
                let touches_user = scope == "user" || old.as_ref().is_some_and(|f| f.scope == "user");
                if touches_user && !self.may_write_user(caller) {
                    return Err("only top-level agents and routine runs save user facts; save it with scope agent, or ask your top-level agent to remember it".into());
                }
                let supersedes = s("supersedes");
                if let Some(sid) = supersedes.as_deref() {
                    let f = self.facts.get(sid).cloned().filter(|f| self.fact_visible(caller, f)).ok_or_else(|| format!("no such fact: {sid}"))?;
                    if f.scope == "user" && !self.may_write_user(caller) {
                        return Err("only top-level agents and routine runs replace user facts".into());
                    }
                }
                let engine = caller.and_then(|c| self.store.get(c)).map(|n| n.engine.clone()).unwrap_or_else(|| "console".into());
                let src = Source { agent: caller.unwrap_or_default().to_string(), engine };
                let was = self.seen_current(caller);
                let f = self.facts.remember(id.as_deref(), &kind, &scope, &text, src, supersedes.as_deref())?;
                self.facts_changed(caller, was);
                Ok(json!({"ok": true, "fact": f}))
            }
            "memory_forget" => {
                let id = s("id").ok_or("missing required argument: id")?;
                let f = self.facts.get(&id).cloned().filter(|f| self.fact_visible(caller, f)).ok_or_else(|| format!("no such fact: {id}"))?;
                if f.scope == "user" && !self.may_write_user(caller) {
                    return Err("only top-level agents and routine runs drop user facts; ask your top-level agent".into());
                }
                let was = self.seen_current(caller);
                self.facts.forget(&id)?;
                self.facts_changed(caller, was);
                Ok(json!({"ok": true, "forgot": f}))
            }
            "memory_recall" | "memory_list" => {
                let (def, max) = if tool == "memory_recall" { (10, 50) } else { (50, 200) };
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(def).clamp(1, max) as usize;
                let mut scopes = self.fact_scopes(caller);
                match s("scope").as_deref() {
                    None | Some("all") => {}
                    Some("user") => scopes.retain(|x| x == "user"),
                    Some("agent" | "self" | "mine") => scopes.retain(|x| x != "user"),
                    Some(o) => return Err(format!("scope must be user, agent or all, not {o:?}")),
                }
                let facts = if tool == "memory_recall" {
                    self.facts.recall(&s("query").unwrap_or_default(), &scopes, kind.as_deref(), limit)
                } else {
                    self.facts.list(&scopes, kind.as_deref(), limit)
                };
                Ok(json!({"facts": facts, "total": self.facts.len()}))
            }
            _ => Err(format!("unknown tool {tool}")),
        }
    }

    /// The Memory tab's Facts section.
    pub(super) fn fact_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::FactsList { node, query } => self.send_facts(client, node.as_deref(), query.as_deref()),
            ClientOp::FactSave { node, id, kind, scope, text } => {
                if !crate::facts::valid_kind(&kind) {
                    return Err(format!("type must be one of {}", KINDS.join(", ")));
                }
                let sc = self.resolve_scope(None, Some(scope.as_str()), &kind, node.as_deref())?;
                self.facts.remember(id.as_deref(), &kind, &sc, &text, Source { agent: String::new(), engine: "user".into() }, None)?;
                self.facts_changed(None, None);
                self.send_facts(client, node.as_deref(), None);
            }
            ClientOp::FactForget { node, id } => {
                self.facts.forget(&id)?;
                self.facts_changed(None, None);
                self.send_facts(client, node.as_deref(), None);
            }
            _ => {}
        }
        Ok(())
    }

    fn send_facts(&self, client: &Client, node: Option<&str>, query: Option<&str>) {
        let scopes: Vec<String> = match node {
            Some(n) => vec!["user".into(), format!("agent:{n}")],
            None => vec!["user".into()],
        };
        let facts = self.facts.recall(query.unwrap_or(""), &scopes, None, 500);
        client.send(&json!({"type": "facts", "node": node, "query": query.unwrap_or(""), "facts": facts, "total": self.facts.len(), "kinds": KINDS}));
    }
}
