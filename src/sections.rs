//! Sidebar sections: user-named groups of top-level agents, and the manual order of the
//! agents outside any section. Saved in `tree.json` next to the nodes (`layout`), sent in
//! `hello` and as `{"type":"layout"}` frames, changed by the `section_*` / `agent_move`
//! ops and the matching MCP tools.
//!
//! Only top-level agents are placed; children always show under their parent. The main
//! bot defaults to Pinned unless explicitly placed in a section. Archived agents keep
//! their place (the sidebar hides them) and show there again when restored. Deleted
//! agents are dropped by `normalize`, which runs whenever the tree changes shape.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::protocol::TreeNode;

/// Longest section name kept (longer names are cut; the sidebar ellipsizes anyway).
pub const NAME_MAX: usize = 120;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Section {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    /// Top-level agent ids, in the user's order.
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Layout {
    /// In the user's order, between Pinned and Projects.
    #[serde(default)]
    pub sections: Vec<Section>,
    /// Top-level agents in no section, in the user's order (the sidebar groups them by
    /// project folder and keeps this order inside each group).
    #[serde(default)]
    pub order: Vec<String>,
    /// The next section id is `sec<next>`.
    #[serde(default = "one")]
    pub next: u64,
    /// Project folder paths in the user's order (the sidebar's Projects group). Folders not
    /// listed yet follow, in the order their first top-level agent appears in the tree.
    /// Folders that are not shown right now keep their place for when they come back.
    #[serde(default)]
    pub projects: Vec<String>,
}

fn one() -> u64 {
    1
}

impl Default for Layout {
    fn default() -> Self {
        Layout { sections: vec![], order: vec![], next: 1, projects: vec![] }
    }
}

/// The project folder an agent is grouped under in the sidebar.
pub fn folder_of(n: &TreeNode) -> &str {
    match n.project.as_deref() {
        Some(p) if !p.is_empty() => p,
        _ => n.cwd.as_str(),
    }
}

/// Where an agent goes in its new list.
#[derive(Clone, Debug, PartialEq)]
pub enum Pos {
    End,
    Index(usize),
    /// Before this agent, if it is in the list (else at the end).
    Before(String),
}

/// A top-level agent that may be placed in a section.
pub fn placeable(n: &TreeNode) -> bool {
    n.parent.is_none() && !n.readonly
}

/// Trims a section name; a blank one is refused.
pub fn clean_name(name: &str) -> Result<String, String> {
    let t = name.trim();
    if t.is_empty() {
        return Err("a section needs a name".into());
    }
    Ok(t.chars().take(NAME_MAX).collect())
}

impl Layout {
    /// Makes the layout match the tree: unknown, child and read-only ids leave it, an id in
    /// two places keeps the first, and unsectioned agents except Main join the end of
    /// `order` (in tree order, so new agents come last). True if anything changed.
    pub fn normalize(&mut self, nodes: &[TreeNode]) -> bool {
        let mut valid: HashSet<&str> = nodes.iter().filter(|n| placeable(n)).map(|n| n.id.as_str()).collect();
        let before = self.clone();
        let mut seen: HashSet<String> = HashSet::new();
        for s in &mut self.sections {
            s.agents.retain(|id| valid.contains(id.as_str()) && seen.insert(id.clone()));
        }
        // Explicit section membership wins. Otherwise Main belongs in Pinned only.
        for n in nodes.iter().filter(|n| n.main) {
            valid.remove(n.id.as_str());
        }
        self.order.retain(|id| valid.contains(id.as_str()) && seen.insert(id.clone()));
        for n in nodes {
            if valid.contains(n.id.as_str()) && !seen.contains(&n.id) {
                seen.insert(n.id.clone());
                self.order.push(n.id.clone());
            }
        }
        // project folders: the ones shown outside sections, in tree order; a folder not
        // listed yet (new, or from before projects had an order) joins the end
        let in_section: HashSet<&str> = self.sections.iter().flat_map(|s| s.agents.iter().map(String::as_str)).collect();
        let mut listed: HashSet<String> = HashSet::new();
        self.projects.retain(|p| !p.is_empty() && listed.insert(p.clone()));
        for n in nodes {
            if !valid.contains(n.id.as_str()) || n.archived || in_section.contains(n.id.as_str()) {
                continue;
            }
            let f = folder_of(n);
            if !f.is_empty() && listed.insert(f.to_string()) {
                self.projects.push(f.to_string());
            }
        }
        let max = self.sections.iter().filter_map(|s| s.id.strip_prefix("sec")?.parse::<u64>().ok()).max().unwrap_or(0);
        self.next = self.next.max(max + 1);
        *self != before
    }

    pub fn section(&self, id: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.id == id)
    }

    fn section_mut(&mut self, id: &str) -> Result<&mut Section, String> {
        self.sections.iter_mut().find(|s| s.id == id).ok_or_else(|| format!("no such section: {id}"))
    }

    /// A section by id, or by name (case-insensitive) when exactly one has it.
    pub fn resolve(&self, key: &str) -> Result<String, String> {
        let key = key.trim();
        if self.section(key).is_some() {
            return Ok(key.to_string());
        }
        let named: Vec<&Section> = self.sections.iter().filter(|s| s.name.eq_ignore_ascii_case(key)).collect();
        match named.len() {
            1 => Ok(named[0].id.clone()),
            0 => Err(format!("no such section: {key}")),
            _ => Err(format!("{} sections are named \"{key}\"; use the id ({})", named.len(), named.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// The section holding an agent (None: unsectioned or not placed).
    pub fn section_of(&self, agent: &str) -> Option<&str> {
        self.sections.iter().find(|s| s.agents.iter().any(|a| a == agent)).map(|s| s.id.as_str())
    }

    /// A new section at `index` (default: last). Returns its id.
    pub fn create(&mut self, name: &str, index: Option<usize>) -> Result<String, String> {
        let name = clean_name(name)?;
        let id = format!("sec{}", self.next);
        self.next += 1;
        let at = index.unwrap_or(self.sections.len()).min(self.sections.len());
        self.sections.insert(at, Section { id: id.clone(), name, collapsed: false, agents: vec![] });
        Ok(id)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), String> {
        let name = clean_name(name)?;
        self.section_mut(id)?.name = name;
        Ok(())
    }

    pub fn set_collapsed(&mut self, id: &str, collapsed: bool) -> Result<(), String> {
        self.section_mut(id)?.collapsed = collapsed;
        Ok(())
    }

    /// Removes a section; its agents go to the end of the unsectioned order, in their order.
    /// Agents are never archived or deleted by this.
    pub fn delete(&mut self, id: &str) -> Result<Vec<String>, String> {
        let i = self.sections.iter().position(|s| s.id == id).ok_or_else(|| format!("no such section: {id}"))?;
        let s = self.sections.remove(i);
        self.order.extend(s.agents.iter().cloned());
        Ok(s.agents)
    }

    /// Moves a section to `index` (clamped) among the sections.
    pub fn move_section(&mut self, id: &str, index: usize) -> Result<(), String> {
        let i = self.sections.iter().position(|s| s.id == id).ok_or_else(|| format!("no such section: {id}"))?;
        let s = self.sections.remove(i);
        let at = index.min(self.sections.len());
        self.sections.insert(at, s);
        Ok(())
    }

    /// Moves a project folder before `before` (another folder), or to the end (None).
    /// `shown` is the folder order the sidebar shows, so a folder that was never listed
    /// and hidden folders keep sensible places.
    pub fn move_project(&mut self, path: &str, before: Option<&str>, shown: &[String]) -> Result<(), String> {
        if path.is_empty() {
            return Err("no project folder".into());
        }
        for p in shown {
            if !p.is_empty() && !self.projects.contains(p) {
                self.projects.push(p.clone());
            }
        }
        if !self.projects.iter().any(|p| p == path) {
            self.projects.push(path.to_string());
        }
        if before == Some(path) {
            return Ok(());
        }
        let i = self.projects.iter().position(|p| p == path).unwrap();
        let p = self.projects.remove(i);
        let at = match before {
            Some(b) => self.projects.iter().position(|x| x == b).unwrap_or(self.projects.len()),
            None => self.projects.len(),
        };
        self.projects.insert(at, p);
        Ok(())
    }

    /// Puts the sections in this order; ids left out keep their relative order after them.
    pub fn reorder(&mut self, ids: &[String]) -> Result<(), String> {
        let mut seen = HashSet::new();
        for id in ids {
            if self.section(id).is_none() {
                return Err(format!("no such section: {id}"));
            }
            if !seen.insert(id.as_str()) {
                return Err(format!("{id} is listed twice"));
            }
        }
        let mut out: Vec<Section> = ids.iter().filter_map(|id| self.section(id).cloned()).collect();
        out.extend(self.sections.iter().filter(|s| !seen.contains(s.id.as_str())).cloned());
        self.sections = out;
        Ok(())
    }

    /// Moves a placeable agent into `section` (None: out of every section) at `pos`.
    /// The caller checks that the agent is placeable.
    pub fn place(&mut self, agent: &str, section: Option<&str>, pos: Pos) -> Result<(), String> {
        if let Some(sid) = section {
            self.section(sid).ok_or_else(|| format!("no such section: {sid}"))?;
        }
        for s in &mut self.sections {
            s.agents.retain(|a| a != agent);
        }
        self.order.retain(|a| a != agent);
        let list = match section {
            Some(sid) => &mut self.section_mut(sid)?.agents,
            None => &mut self.order,
        };
        let at = match pos {
            Pos::End => list.len(),
            Pos::Index(i) => i.min(list.len()),
            Pos::Before(b) => list.iter().position(|a| *a == b).unwrap_or(list.len()),
        };
        list.insert(at, agent.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str, parent: Option<&str>, main: bool) -> TreeNode {
        serde_json::from_value(json!({"id": id, "parent": parent, "title": id, "engine": "mock", "model": "m", "effort": "low", "perm_mode": "auto", "main": main})).unwrap()
    }

    fn tree() -> Vec<TreeNode> {
        vec![node("a1", None, true), node("a2", None, false), node("a3", Some("a2"), false), node("a4", None, false), node("a5", None, false)]
    }

    #[test]
    fn normalize_keeps_explicit_main_and_drops_children_and_unknown() {
        let mut l = Layout::default();
        assert!(l.normalize(&tree()));
        assert_eq!(l.order, vec!["a2", "a4", "a5"], "main bot and child left out");
        let s = l.create("Work", None).unwrap();
        l.place("a5", Some(&s), Pos::End).unwrap();
        // a stale layout: a deleted agent, a child and duplicate entries
        l.sections[0].agents.extend(["gone".to_string(), "a3".into(), "a1".into()]);
        l.order.extend(["a5".into(), "a1".into()]);
        assert!(l.normalize(&tree()));
        assert_eq!(l.sections[0].agents, vec!["a5", "a1"]);
        assert_eq!(l.order, vec!["a2", "a4"]);
        assert!(!l.normalize(&tree()), "stable");
    }

    #[test]
    fn place_reorders_and_moves_between_sections() {
        let mut l = Layout::default();
        l.normalize(&tree());
        let a = l.create("A", None).unwrap();
        let b = l.create("B", None).unwrap();
        l.place("a2", Some(&a), Pos::End).unwrap();
        l.place("a4", Some(&a), Pos::End).unwrap();
        l.place("a5", Some(&a), Pos::Before("a2".into())).unwrap();
        assert_eq!(l.section(&a).unwrap().agents, vec!["a5", "a2", "a4"]);
        l.place("a2", Some(&b), Pos::Index(0)).unwrap();
        assert_eq!(l.section(&a).unwrap().agents, vec!["a5", "a4"]);
        assert_eq!(l.section(&b).unwrap().agents, vec!["a2"]);
        assert_eq!(l.section_of("a2"), Some(b.as_str()));
        l.place("a4", None, Pos::Index(0)).unwrap();
        assert_eq!(l.order, vec!["a4"]);
        assert!(l.place("a4", Some("sec99"), Pos::End).is_err());
        assert_eq!(l.order, vec!["a4"], "a failed move changes nothing");
    }

    #[test]
    fn delete_returns_agents_to_unsectioned_and_names_are_checked() {
        let mut l = Layout::default();
        l.normalize(&tree());
        assert!(l.create("   ", None).is_err());
        let a = l.create("  Research  ", None).unwrap();
        assert_eq!(l.section(&a).unwrap().name, "Research");
        let dup = l.create("research", Some(0)).unwrap();
        assert_eq!(l.sections[0].id, dup, "duplicates allowed, inserted at the index");
        assert!(l.resolve("Research").unwrap_err().contains("2 sections"));
        assert_eq!(l.resolve(&a).unwrap(), a);
        l.place("a2", Some(&a), Pos::End).unwrap();
        l.place("a4", Some(&a), Pos::End).unwrap();
        assert_eq!(l.delete(&a).unwrap(), vec!["a2", "a4"]);
        assert_eq!(l.order, vec!["a5", "a2", "a4"]);
        assert_eq!(l.resolve("research").unwrap(), dup);
        let long = "x".repeat(500);
        l.rename(&dup, &long).unwrap();
        assert_eq!(l.sections[0].name.chars().count(), NAME_MAX);
    }

    #[test]
    fn sections_reorder() {
        let mut l = Layout::default();
        let a = l.create("A", None).unwrap();
        let b = l.create("B", None).unwrap();
        let c = l.create("C", None).unwrap();
        l.move_section(&c, 0).unwrap();
        let ids = |l: &Layout| l.sections.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&l), vec![c.clone(), a.clone(), b.clone()]);
        l.reorder(&[b.clone()]).unwrap();
        assert_eq!(ids(&l), vec![b.clone(), c.clone(), a.clone()]);
        assert!(l.reorder(&[b.clone(), b.clone()]).is_err());
        assert!(l.reorder(&["nope".into()]).is_err());
        // ids keep counting after a reload with sections already in it
        let mut l2: Layout = serde_json::from_value(json!({"sections": [{"id": "sec7", "name": "x"}]})).unwrap();
        l2.normalize(&[]);
        assert_eq!(l2.create("y", None).unwrap(), "sec8");
    }

    fn folder_node(id: &str, cwd: &str) -> TreeNode {
        let mut n = node(id, None, false);
        n.cwd = cwd.into();
        n
    }

    #[test]
    fn project_order_migrates_moves_and_appends_new_folders() {
        let mut l = Layout::default();
        let nodes = vec![folder_node("a2", "/p/beta"), folder_node("a4", "/p/alpha"), folder_node("a5", "/p/beta"), folder_node("a6", "/p/gamma")];
        // an old layout without projects: the current order (first agent in the tree) is the default
        assert!(l.normalize(&nodes));
        assert_eq!(l.projects, vec!["/p/beta", "/p/alpha", "/p/gamma"]);
        // move gamma before beta
        l.move_project("/p/gamma", Some("/p/beta"), &[]).unwrap();
        assert_eq!(l.projects, vec!["/p/gamma", "/p/beta", "/p/alpha"]);
        // down to the end
        l.move_project("/p/gamma", None, &[]).unwrap();
        assert_eq!(l.projects, vec!["/p/beta", "/p/alpha", "/p/gamma"]);
        // before itself: unchanged
        l.move_project("/p/alpha", Some("/p/alpha"), &[]).unwrap();
        assert_eq!(l.projects, vec!["/p/beta", "/p/alpha", "/p/gamma"]);
        // a new folder goes at the end
        let mut more = nodes.clone();
        more.push(folder_node("a7", "/p/delta"));
        l.normalize(&more);
        assert_eq!(l.projects, vec!["/p/beta", "/p/alpha", "/p/gamma", "/p/delta"]);
        // a folder that disappears keeps its place and comes back there
        let fewer: Vec<TreeNode> = more.iter().filter(|n| n.cwd != "/p/alpha").cloned().collect();
        l.normalize(&fewer);
        l.normalize(&more);
        assert_eq!(l.projects, vec!["/p/beta", "/p/alpha", "/p/gamma", "/p/delta"]);
        // survives a save and load
        let json = serde_json::to_string(&l).unwrap();
        let back: Layout = serde_json::from_str(&json).unwrap();
        assert_eq!(back.projects, l.projects);
        let old: Layout = serde_json::from_str(r#"{"sections":[],"order":[],"next":1}"#).unwrap();
        assert!(old.projects.is_empty());
    }
}
