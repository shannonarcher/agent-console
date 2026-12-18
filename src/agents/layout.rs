//! Sidebar sections on the actor: the `section_*` / `agent_move` ops from the browser and
//! the MCP tools that let the main bot organize agents. The layout itself (and its rules)
//! is in sections.rs; every change is saved with the tree and broadcast as a `layout` frame,
//! so every open tab shows it at once.
use serde_json::{json, Value};

use super::Manager;
use crate::protocol::ClientOp;
use crate::sections::{placeable, Pos};

impl Manager {
    pub(super) fn emit_layout(&mut self) {
        let v = json!({"type": "layout", "layout": self.store.tree.layout});
        self.emit(v);
    }

    /// Saves and broadcasts the layout after a change.
    fn layout_changed(&mut self) {
        self.store.normalize_layout();
        self.store.mark_dirty();
        self.emit_layout();
    }

    /// An agent that can be put in a section, or why not.
    fn check_placeable(&self, id: &str) -> Result<(), String> {
        let n = self.store.get(id).ok_or_else(|| format!("no such agent: {id}"))?;
        if let Some(p) = &n.parent {
            return Err(format!("{id} is a child of {p}; children stay under their parent, so only top-level agents go in sections"));
        }
        if !placeable(n) {
            return Err(format!("{id} cannot be placed"));
        }
        Ok(())
    }

    pub(super) fn layout_op(&mut self, op: ClientOp) -> Result<(), String> {
        let l = &mut self.store.tree.layout;
        match op {
            ClientOp::SectionCreate { name, node, index } => {
                if let Some(n) = &node {
                    self.check_placeable(n)?;
                }
                let l = &mut self.store.tree.layout;
                let id = l.create(&name, index)?;
                if let Some(n) = node {
                    l.place(&n, Some(&id), Pos::End)?;
                }
            }
            ClientOp::SectionRename { id, name } => l.rename(&id, &name)?,
            ClientOp::SectionCollapse { id, collapsed } => l.set_collapsed(&id, collapsed)?,
            ClientOp::SectionDelete { id } => {
                l.delete(&id)?;
            }
            ClientOp::SectionMove { id, index } => l.move_section(&id, index)?,
            ClientOp::ProjectMove { path, before } => {
                let shown: Vec<String> = self.store.tree.nodes.iter().map(|n| crate::sections::folder_of(n).to_string()).collect();
                self.store.tree.layout.move_project(&path, before.as_deref(), &shown)?;
            }
            ClientOp::AgentMove { node, section, before, index } => {
                self.check_placeable(&node)?;
                let pos = match (before, index) {
                    (Some(b), _) => Pos::Before(b),
                    (None, Some(i)) => Pos::Index(i),
                    _ => Pos::End,
                };
                let section = section.filter(|s| !s.is_empty());
                self.store.tree.layout.place(&node, section.as_deref(), pos)?;
            }
            _ => return Ok(()),
        }
        self.layout_changed();
        Ok(())
    }

    fn layout_json(&self) -> Value {
        let title = |id: &str| self.store.get(id).map(|n| json!({"id": id, "title": n.title, "archived": n.archived})).unwrap_or(json!({"id": id}));
        let l = &self.store.tree.layout;
        json!({
            "sections": l.sections.iter().map(|s| json!({
                "id": s.id, "name": s.name, "collapsed": s.collapsed,
                "agents": s.agents.iter().map(|a| title(a)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "unsectioned": l.order.iter().map(|a| title(a)).collect::<Vec<_>>(),
        })
    }

    /// The MCP section tools (see mcp.rs for their descriptions).
    pub(super) fn layout_call(&mut self, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let section = || -> Result<String, String> {
            let key = s("section").ok_or("missing required argument: section")?;
            self.store.tree.layout.resolve(&key)
        };
        match tool {
            "list_sections" => return Ok(self.layout_json()),
            "section_create" => {
                let name = s("name").ok_or("missing required argument: name")?;
                let agents: Vec<String> = args.get("agents").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                for a in &agents {
                    self.check_placeable(a)?;
                }
                let index = args.get("position").and_then(|v| v.as_u64()).map(|i| i as usize);
                let l = &mut self.store.tree.layout;
                let id = l.create(&name, index)?;
                for a in &agents {
                    l.place(a, Some(&id), Pos::End)?;
                }
                self.layout_changed();
                return Ok(json!({"ok": true, "section": id}));
            }
            "section_rename" => {
                let id = section()?;
                let name = s("name").ok_or("missing required argument: name")?;
                self.store.tree.layout.rename(&id, &name)?;
            }
            "section_delete" => {
                let id = section()?;
                let moved = self.store.tree.layout.delete(&id)?;
                self.layout_changed();
                return Ok(json!({"ok": true, "moved_to_unsectioned": moved}));
            }
            "move_to_section" => {
                let node = s("node").ok_or("missing required argument: node")?;
                self.check_placeable(&node)?;
                let target = match s("section") {
                    None => None,
                    Some(k) if k.eq_ignore_ascii_case("none") => None,
                    Some(k) => Some(self.store.tree.layout.resolve(&k)?),
                };
                let pos = args.get("position").and_then(|v| v.as_u64()).map(|i| Pos::Index(i as usize)).unwrap_or(Pos::End);
                self.store.tree.layout.place(&node, target.as_deref(), pos)?;
            }
            "reorder_sections" => {
                let ids: Vec<String> = args.get("order").and_then(|v| v.as_array()).ok_or("missing required argument: order")?.iter().filter_map(|x| x.as_str()).map(|k| self.store.tree.layout.resolve(k)).collect::<Result<_, _>>()?;
                self.store.tree.layout.reorder(&ids)?;
            }
            _ => return Err(format!("unknown tool: {tool}")),
        }
        self.layout_changed();
        Ok(json!({"ok": true}))
    }
}
