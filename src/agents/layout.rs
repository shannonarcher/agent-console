//! Sidebar sections on the actor: the `section_*` / `agent_move` ops from the browser and
//! the MCP tools that let the main bot organize agents. The layout itself (and its rules)
//! is in sections.rs; every change is saved with the tree and broadcast as a `layout` frame,
//! so every open tab shows it at once.
use serde_json::{json, Value};

use super::Manager;
use crate::protocol::{ClientOp, Workspace};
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

    // One ownership change for the entire tree, including archived children.
    // Never change a working directory, parent link or active agent process.
    fn move_workspace(
        &mut self,
        workspace: Workspace,
        node: Option<String>,
        section: Option<String>,
    ) -> Result<(), String> {
        let mut layout = self.store.tree.layout.clone();
        let roots = match (node, section) {
            (Some(id), None) => {
                self.check_placeable(&id)?;
                if self.store.get(&id).unwrap().workspace == workspace {
                    return Ok(());
                }
                layout.place(&id, None, Pos::End)?;
                vec![id]
            }
            (None, Some(id)) => {
                let project = layout
                    .sections
                    .iter_mut()
                    .find(|s| s.id == id)
                    .ok_or("Unknown project")?;
                if project.workspace == workspace {
                    return Ok(());
                }
                project.workspace = workspace;
                project.agents.clone()
            }
            _ => return Err("Choose one project or one top-level agent".into()),
        };
        let mut children = std::collections::HashMap::<&str, Vec<String>>::new();
        for n in &self.store.tree.nodes {
            if let Some(parent) = &n.parent {
                children.entry(parent).or_default().push(n.id.clone());
            }
        }
        let mut todo = roots;
        let mut moved = std::collections::HashSet::new();
        while let Some(id) = todo.pop() {
            if let Some(kids) = children.remove(id.as_str()) {
                todo.extend(kids);
            }
            moved.insert(id);
        }
        if self
            .store
            .tree
            .nodes
            .iter()
            .filter(|n| n.main && (moved.contains(&n.id) || n.workspace == workspace))
            .count()
            > 1
        {
            return Err("Both workspaces have a main bot. Unset one before moving.".into());
        }
        let mut previous = Vec::new();
        for (i, n) in self.store.tree.nodes.iter_mut().enumerate() {
            if moved.contains(&n.id) {
                previous.push((i, n.workspace));
                n.workspace = workspace;
            }
        }
        if let Err(e) = self.store.save_layout(layout) {
            for (i, ws) in previous {
                self.store.tree.nodes[i].workspace = ws;
            }
            return Err(e);
        }
        self.emit_tree();
        self.emit_layout();
        Ok(())
    }

    pub(super) fn layout_op(&mut self, op: ClientOp) -> Result<(), String> {
        let l = &mut self.store.tree.layout;
        match op {
            ClientOp::WorkspaceMove { workspace, node, section } => return self.move_workspace(workspace, node, section),
            ClientOp::SectionCreate { workspace, name, node, index } => {
                if let Some(n) = &node {
                    self.check_placeable(n)?;
                    if self.store.get(n).unwrap().workspace != workspace { return Err("Agent belongs to another workspace".into()); }
                }
                let l = &mut self.store.tree.layout;
                let id = l.create_in(&name, index, workspace)?;
                if let Some(n) = node {
                    l.place(&n, Some(&id), Pos::End)?;
                }
            }
            ClientOp::SectionRename { id, name } => l.rename(&id, &name)?,
            ClientOp::SectionCollapse { id, collapsed } => l.set_collapsed(&id, collapsed)?,
            ClientOp::SectionDelete { id } => {
                l.delete(&id)?;
            }
            ClientOp::SectionMove { id, index } => {
                let ws = l.section(&id).ok_or("Unknown project")?.workspace;
                let positions: Vec<_> = l.sections.iter().enumerate().filter(|(_,s)| s.workspace == ws).map(|(i,_)|i).collect();
                l.move_section(&id, positions[index.min(positions.len()-1)])?;
            }
            ClientOp::ProjectMerge { source, keep } => {
                let mut next = l.clone();
                let from = next.section(&source).ok_or("Unknown source project")?.key.clone();
                let to = next.section(&keep).ok_or("Unknown destination project")?.key.clone();
                next.merge(&source,&keep)?;
                let routine = self.knowledge.meta(&from).routine;
                self.knowledge.merge_projects(&from, &to, || self.store.save_layout(next))?;
                if let Some(rid) = routine {
                    let _ = self.routines.update(&rid, crate::routines::Spec { enabled:Some(false), ..Default::default() });
                    self.emit_routines();
                }
                self.knowledge_changed();
                self.emit_layout();
                return Ok(());
            }
            ClientOp::ProjectMove { path, before } => {
                l.move_project(&path, before.as_deref())?;
            }
            ClientOp::AgentMove { node, section, before, index } => {
                self.check_placeable(&node)?;
                let pos = match (before, index) {
                    (Some(b), _) => Pos::Before(b),
                    (None, Some(i)) => Pos::Index(i),
                    _ => Pos::End,
                };
                let section = section.filter(|s| !s.is_empty());
                if let Some(s) = &section && self.store.tree.layout.section(s).is_some_and(|p| p.workspace != self.store.get(&node).unwrap().workspace) {
                    return Err("Project belongs to another workspace".into());
                }
                self.store.tree.layout.place(&node, section.as_deref(), pos)?;
            }
            _ => return Ok(()),
        }
        self.layout_changed();
        Ok(())
    }

    fn layout_json(&self, workspace: Workspace) -> Value {
        let nodes: std::collections::HashMap<_, _> = self.store.tree.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let title = |id: &str| nodes.get(id).map(|n| json!({"id": id, "title": n.title, "archived": n.archived})).unwrap_or(json!({"id": id}));
        let l = &self.store.tree.layout;
        json!({
            "sections": l.sections.iter().filter(|s| s.workspace == workspace).map(|s| json!({
                "id": s.id, "name": s.name, "key":s.key, "collapsed": s.collapsed,
                "agents": s.agents.iter().map(|a| title(a)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "unsectioned": l.order.iter().filter(|a| nodes.get(a.as_str()).is_some_and(|n| n.workspace == workspace)).map(|a| title(a)).collect::<Vec<_>>(),
        })
    }

    /// The MCP section tools (see mcp.rs for their descriptions).
    pub(super) fn layout_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let workspace = caller.and_then(|id| self.store.get(id)).map(|n| n.workspace).unwrap_or_default();
        let section = || -> Result<String, String> {
            let key = s("section").ok_or("missing required argument: section")?;
            self.store.tree.layout.resolve_in(&key, workspace)
        };
        match tool {
            "list_sections" => return Ok(self.layout_json(workspace)),
            "section_create" => {
                let name = s("name").ok_or("missing required argument: name")?;
                let agents: Vec<String> = args.get("agents").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                for a in &agents {
                    self.check_placeable(a)?;
                    if self.store.get(a).unwrap().workspace != workspace { return Err("Agent belongs to another workspace".into()); }
                }
                let index = args.get("position").and_then(|v| v.as_u64()).map(|i| i as usize);
                let l = &mut self.store.tree.layout;
                let id = l.create_in(&name, index, workspace)?;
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
                if self.store.get(&node).unwrap().workspace != workspace { return Err("Agent belongs to another workspace".into()); }
                let target = match s("section") {
                    None => None,
                    Some(k) if k.eq_ignore_ascii_case("none") => None,
                    Some(k) => Some(self.store.tree.layout.resolve_in(&k, workspace)?),
                };
                let pos = args.get("position").and_then(|v| v.as_u64()).map(|i| Pos::Index(i as usize)).unwrap_or(Pos::End);
                self.store.tree.layout.place(&node, target.as_deref(), pos)?;
            }
            "reorder_sections" => {
                let ids: Vec<String> = args.get("order").and_then(|v| v.as_array()).ok_or("missing required argument: order")?.iter().filter_map(|x| x.as_str()).map(|k| self.store.tree.layout.resolve_in(k, workspace)).collect::<Result<_, _>>()?;
                self.store.tree.layout.reorder(&ids)?;
            }
            _ => return Err(format!("unknown tool: {tool}")),
        }
        self.layout_changed();
        Ok(json!({"ok": true}))
    }
}
