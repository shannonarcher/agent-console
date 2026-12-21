//! Every agent has a profile (persona, instructions, rules, avatar), a notes file
//! (`state/agents/<id>/memory.md`) and a notes folder its routine runs share
//! (`state/agents/<id>/shared`). Routines that send work to agents are in runs.rs.
use std::path::PathBuf;

use serde_json::{json, Value};

use super::Manager;
use crate::bus::Client;
use crate::protocol::{ClientOp, Profile, TreeNode, AVATAR_SHAPES};

impl Manager {
    pub(super) fn memory_path(&self, id: &str) -> PathBuf {
        self.state_dir.join("agents").join(id).join("memory.md")
    }

    /// An agent's notes file, created with a short header the first time it is opened.
    pub(super) fn ensure_memory(&self, n: &TreeNode) {
        let p = self.memory_path(&n.id);
        if p.exists() {
            return;
        }
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, format!("# Memory of {}\n\n{MEMORY_TEMPLATE}", n.title));
    }

    /// The memory an agent is given, in its system prompt and again whenever it changes: its
    /// own notes, and for an agent below a top-level one, that root's notes (shared down the
    /// tree: the user's profile facts and behavior rules reach every child). With a hash.
    pub(super) fn memory_block(&self, n: &TreeNode) -> (String, u64) {
        let own = self.read_memory(n).0;
        let mut s = format!("Your memory ({}):\n{}", self.memory_path(&n.id).display(), clip_memory(&own));
        let mut root = n.clone();
        while let Some(p) = root.parent.as_deref().and_then(|p| self.store.get(p)) {
            root = p.clone();
        }
        if root.id != n.id {
            let shared = std::fs::read_to_string(self.memory_path(&root.id)).unwrap_or_default();
            if !shared.trim().is_empty() {
                s.push_str(&format!(
                    "\n\nShared memory of \"{}\" ({}), the top of your tree: follow its behavior rules too. Read-only for you; ask up the tree to change it.\n{}",
                    root.title,
                    root.id,
                    clip_memory(&shared)
                ));
            }
        }
        let facts = self.context_blocks(n);
        if !facts.is_empty() {
            s.push_str("\n\n");
            s.push_str(&facts);
        }
        // the knowledge of the project this agent works in, and its libraries (cached: no disk)
        let learned = self.knowledge_block(n);
        if !learned.is_empty() {
            s.push_str("\n\n");
            s.push_str(&learned);
        }
        let h = text_hash(&s);
        (s, h)
    }

    /// After a memory file changed: every open rail showing it updates; the agent itself was
    /// the writer, so its session already knows (others hear it with their next message).
    pub(super) fn memory_changed(&mut self, id: &str, text: &str, by_self: bool) {
        let path = self.memory_path(id).display().to_string();
        self.emit(json!({"type": "memory", "node": id, "text": text, "path": path}));
        if by_self {
            if let Some(n) = self.store.get(id).cloned() {
                let h = self.memory_block(&n).1;
                if let Some(r) = self.rt.get_mut(id) {
                    r.memory_seen = Some(h);
                }
            }
        }
    }

    pub(super) fn read_memory(&self, n: &TreeNode) -> (String, PathBuf) {
        self.ensure_memory(n);
        let p = self.memory_path(&n.id);
        (std::fs::read_to_string(&p).unwrap_or_default(), p)
    }

    pub(super) fn write_memory(&self, n: &TreeNode, text: &str) -> Result<PathBuf, String> {
        let p = self.memory_path(&n.id);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, text).map_err(|e| format!("cannot save memory: {e}"))?;
        Ok(p)
    }

    /// A file edit aimed at exactly this agent's own memory.md (auto-approved).
    /// The notes folder shared by an agent and every run of its routines.
    pub(super) fn shared_dir(&self, owner: &str) -> PathBuf {
        self.state_dir.join("agents").join(owner).join("shared")
    }

    /// Whose shared folder an agent works with: a routine run's owner's, else its own.
    pub(super) fn shared_owner(&self, id: &str) -> String {
        self.store
            .get(id)
            .and_then(|n| n.routine.as_deref())
            .and_then(|run| self.routines.get(run.split('#').next().unwrap_or("")))
            .map(|r| r.owner.clone())
            .unwrap_or_else(|| id.to_string())
    }

    /// A file write the console answers without a card: the agent's own notes file
    /// ("memory"), or files in the shared notes folder of its routines ("shared"; the
    /// hard-deny rules still apply there).
    pub(super) fn free_write(&self, id: &str, kind: &str, input: &Value) -> Option<&'static str> {
        if kind != "edit" {
            return None;
        }
        let Some(p) = ["file_path", "path", "notebook_path"].iter().find_map(|k| input.get(*k).and_then(|v| v.as_str())) else {
            return None;
        };
        if crate::workdir::key(p) == crate::workdir::key(&self.memory_path(id).to_string_lossy()) {
            return Some("memory");
        }
        let shared = self.shared_dir(&self.shared_owner(id));
        let paths = crate::approvals::request_text(input).paths;
        let req = crate::approvals::ToolRequest { name: "", kind, input };
        (!paths.is_empty() && paths.iter().all(|p| crate::workdir::inside(&shared, p)) && crate::approvals::hard_deny_reason(&req).is_none()).then_some("shared")
    }

    /// Include the current role in both session instructions and live profile replacements.
    pub(super) fn profile_prompt(&self, n: &TreeNode) -> String {
        let mut s = format!("You are \"{}\", an agent in Agent Console.", n.title);
        if let Some(role) = super::delegate::coordinator(n) {
            s = format!("{}\n\n{s}", role.prompt());
        } else if n.parent.is_none() {
            s.push_str(" Your current role is a regular agent. Any earlier coordinator delegation defaults no longer apply.");
        }
        if let Some(b) = &n.profile {
            if !b.persona.trim().is_empty() {
                s.push_str(&format!("\nPersona: {}", b.persona.trim()));
            }
            if !b.instructions.trim().is_empty() {
                s.push_str(&format!("\nInstructions: {}", b.instructions.trim()));
            }
            let rules: Vec<&str> = b.rules.iter().map(|r| r.trim()).filter(|r| !r.is_empty()).collect();
            if !rules.is_empty() {
                s.push_str("\nRules:");
                for r in rules {
                    s.push_str(&format!("\n- {r}"));
                }
            }
        }
        s.push_str(&format!(
            "\nMemory: your own notes file is {} (memory_read / memory_write, or edit it directly). It is given to you below and again whenever it changes. Keep it short and current: profile facts about the user, behavior rules they give you, and durable decisions.",
            self.memory_path(&n.id).display()
        ));
        s
    }

    fn need_node(&self, id: &str) -> Result<TreeNode, String> {
        self.store.get(id).cloned().ok_or_else(|| "no such agent".to_string())
    }

    pub(super) fn valid_profile(b: &Profile) -> Result<(), String> {
        if b.avatar.is_unset() {
            return Ok(()); // the agent's default avatar
        }
        if !AVATAR_SHAPES.contains(&b.avatar.shape.as_str()) {
            return Err(format!("avatar shape must be one of {}", AVATAR_SHAPES.join(", ")));
        }
        let c = b.avatar.color.trim_start_matches('#');
        if !(b.avatar.color.starts_with('#') && c.len() == 6 && c.chars().all(|x| x.is_ascii_hexdigit())) {
            return Err("avatar color must be #rrggbb".into());
        }
        Ok(())
    }

    /// The profile and memory ops.
    pub(super) fn profile_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::ProfileSave { node, profile } => {
                let n = self.need_node(&node)?;
                if n.readonly {
                    return Err("subagent nodes are read-only".into());
                }
                // Clearing a profile resets it to the default: no agent is left without an avatar.
                let p = profile.unwrap_or_else(|| Profile::default_for(&node));
                Self::valid_profile(&p)?;
                if let Some(m) = self.store.get_mut(&node) {
                    m.profile = Some(p);
                    m.ensure_profile();
                }
                self.record(&node, json!({"kind": "status", "text": "profile saved; the agent gets it with its next message"}));
                self.touch(&node);
            }
            ClientOp::MemoryGet { node } => {
                let n = self.need_node(&node)?;
                let (text, p) = self.read_memory(&n);
                client.send(&json!({"type": "memory", "node": node, "text": text, "path": p.display().to_string()}));
            }
            ClientOp::MemorySave { node, text } => {
                let n = self.need_node(&node)?;
                self.write_memory(&n, &text)?;
                self.memory_changed(&node, &text, false);
                client.send(&json!({"type": "toast", "level": "info", "text": "memory saved; the agent sees it with its next message"}));
            }
            _ => {}
        }
        Ok(())
    }
}

/// FNV-1a: tells whether a session has seen this memory or profile text.
pub fn text_hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// The sections a new memory file starts with.
pub const MEMORY_TEMPLATE: &str = "## Profile facts\n\nFacts about the user worth keeping (name, projects, preferences).\n\n## Behavior rules\n\nHow the user wants this agent to work.\n";

fn clip_memory(s: &str) -> String {
    const MAX: usize = 6000;
    if s.len() <= MAX {
        return s.trim_end().to_string();
    }
    let cut = s.char_indices().map(|(i, _)| i).take_while(|&i| i <= MAX).last().unwrap_or(0);
    format!("{}\n… (truncated; memory_read has the rest)", &s[..cut])
}
