//! Sidebar projects. Keep the section wire names and IDs so existing clients, saved
//! placements and agent tools continue to work. Project identity is independent
//! of the working directory. Only roots are stored, so children follow atomically.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::protocol::{TreeNode, Workspace};

/// Longest section name kept (longer names are cut; the sidebar ellipsizes anyway).
pub const NAME_MAX: usize = 120;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Section {
    #[serde(default)]
    pub workspace: Workspace,
    pub id: String,
    pub name: String,
    /// Stable knowledge namespace, unchanged by renaming the project.
    #[serde(default)]
    pub key: String,
    /// Default placement for future agents explicitly started in these folders.
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub collapsed: bool,
    /// Top-level agent ids, in the user's order.
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Layout {
    /// Sidebar projects in the user's order.
    #[serde(default)]
    pub sections: Vec<Section>,
    /// Top-level agents in No project, in the user's order.
    #[serde(default)]
    pub order: Vec<String>,
    /// The next section id is `sec<next>`.
    #[serde(default = "one")]
    pub next: u64,
    /// Input from pre-unification tree.json only.
    #[serde(default, skip_serializing)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub unified: bool,
}

fn one() -> u64 {
    1
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            sections: vec![],
            order: vec![],
            next: 1,
            projects: vec![],
            unified: false,
        }
    }
}

fn unique_key(name: &str, id: &str, keys: &mut HashSet<String>) -> String {
    let mut base = crate::knowledge::slug(name);
    base.truncate(52);
    if base.is_empty() {
        base = format!("project-{id}");
    }
    if keys.insert(base.clone()) {
        return base;
    }
    let mut i = 2;
    while !keys.insert(format!("{base}-{i}")) {
        i += 1;
    }
    format!("{base}-{i}")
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
    /// Import explicit placements first, then the old folder order. Once imported,
    /// "No project" is an explicit choice even when the agent has a checkout.
    pub fn normalize(&mut self, nodes: &[TreeNode]) -> bool {
        let before = self.clone();
        let roots: HashMap<_, _> = nodes
            .iter()
            .filter(|n| placeable(n))
            .map(|n| (n.id.as_str(), n))
            .collect();
        let mut seen = HashSet::new();
        let mut keys = HashSet::new();
        let mut paths = HashMap::new();
        let mut names = HashMap::new();
        let max = self
            .sections
            .iter()
            .filter_map(|s| s.id.strip_prefix("sec")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        self.next = self.next.max(max + 1);
        for (i, s) in self.sections.iter_mut().enumerate() {
            s.agents.retain(|id| {
                roots
                    .get(id.as_str())
                    .is_some_and(|n| n.workspace == s.workspace)
                    && seen.insert(id.clone())
            });
            if !crate::knowledge::valid_key(&s.key) || !keys.insert(s.key.clone()) {
                s.key = unique_key(&s.name, &s.id, &mut keys);
            }
            if self.unified {
                continue;
            }
            for path in &s.folders {
                paths.insert(path.clone(), i);
            }
            names.entry(s.name.to_lowercase()).or_insert(i);
        }
        self.order
            .retain(|id| roots.contains_key(id.as_str()) && seen.insert(id.clone()));
        let old = std::mem::take(&mut self.projects);
        let legacy: HashSet<_> = old.iter().map(String::as_str).collect();
        let mut pending = HashMap::<String, Vec<String>>::new();
        let mut folders = vec![];
        let mut loose = vec![];
        let existing = std::mem::take(&mut self.order);
        let new = nodes
            .iter()
            .filter(|n| placeable(n) && !seen.contains(&n.id))
            .map(|n| &n.id);
        for id in existing.iter().chain(new) {
            let n = roots[id.as_str()];
            let folder =
                n.project.as_deref().filter(|p| !p.is_empty()).or_else(|| {
                    (!n.main && legacy.contains(n.cwd.as_str())).then_some(n.cwd.as_str())
                });
            if !self.unified
                && let Some(path) = folder
            {
                let group = pending.entry(path.to_string()).or_insert_with(|| {
                    folders.push(path.to_string());
                    Vec::new()
                });
                group.push(id.clone());
            } else {
                loose.push(id.clone());
            }
        }
        self.order = loose;
        // Retain folder defaults from explicit legacy placements as well. Do not
        // infer a default when two projects share a folder, or capture a loose group.
        if !self.unified {
            let mut defaults = HashMap::new();
            for (i, s) in self.sections.iter().enumerate() {
                for id in &s.agents {
                    let n = roots[id.as_str()];
                    let Some(path) = n.project.as_deref().filter(|p| !p.is_empty()).or_else(|| {
                        (!n.main && legacy.contains(n.cwd.as_str())).then_some(n.cwd.as_str())
                    }) else {
                        continue;
                    };
                    if !pending.contains_key(path) && !paths.contains_key(path) {
                        let dest = defaults.entry(path).or_insert(Some(i));
                        if *dest != Some(i) {
                            *dest = None;
                        }
                    }
                }
            }
            for path in old
                .iter()
                .map(String::as_str)
                .chain(nodes.iter().filter_map(|n| n.project.as_deref()))
            {
                if let Some(Some(i)) = defaults.remove(path) {
                    self.sections[i].folders.push(path.into());
                    paths.insert(path.to_owned(), i);
                }
            }
        }
        for path in old.iter().chain(&folders) {
            let Some(agents) = pending.remove(path) else {
                continue;
            };
            let name = path
                .rsplit(['/', '\\'])
                .find(|x| !x.is_empty())
                .unwrap_or(path);
            let i = self.ensure_folder(
                path,
                name,
                &mut keys,
                &mut paths,
                &names,
                Workspace::Development,
            );
            self.sections[i].agents.extend(agents);
        }
        self.unified = true;
        *self != before
    }

    fn ensure_folder(
        &mut self,
        path: &str,
        name: &str,
        keys: &mut HashSet<String>,
        paths: &mut HashMap<String, usize>,
        names: &HashMap<String, usize>,
        workspace: Workspace,
    ) -> usize {
        if let Some(i) = paths.get(path) {
            return *i;
        }
        let i = if let Some(&i) = names
            .get(&name.to_lowercase())
            .filter(|&&i| self.sections[i].folders.is_empty())
        {
            i
        } else {
            let id = format!("sec{}", self.next);
            self.next += 1;
            let key = unique_key(name, &id, keys);
            self.sections.push(Section {
                workspace,
                id,
                name: name.into(),
                key,
                folders: vec![],
                collapsed: false,
                agents: vec![],
            });
            self.sections.len() - 1
        };
        self.sections[i].folders.push(path.into());
        paths.insert(path.into(), i);
        i
    }

    pub fn place_folder(&mut self, path: &str, agent: &str, workspace: Workspace) {
        let mut keys = self.sections.iter().map(|s| s.key.clone()).collect();
        let mut paths = self
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| s.workspace == workspace)
            .flat_map(|(i, s)| s.folders.iter().map(move |p| (p.clone(), i)))
            .collect();
        let names = self
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| s.workspace == workspace)
            .map(|(i, s)| (s.name.to_lowercase(), i))
            .collect();
        let name = path
            .rsplit(['/', '\\'])
            .find(|x| !x.is_empty())
            .unwrap_or(path);
        let i = self.ensure_folder(path, name, &mut keys, &mut paths, &names, workspace);
        self.sections[i].agents.push(agent.into());
    }

    pub fn merge(&mut self, source: &str, keep: &str) -> Result<(), String> {
        if source == keep {
            return Err("Choose two different projects".into());
        }
        if self.section(source).map(|s| s.workspace) != self.section(keep).map(|s| s.workspace) {
            return Err("Move the projects to the same workspace before merging".into());
        }
        self.section_mut(keep)?;
        let index = self
            .sections
            .iter()
            .position(|s| s.id == source)
            .ok_or("Source project no longer exists")?;
        let old = self.sections.remove(index);
        let dest = self.section_mut(keep)?;
        dest.agents.extend(old.agents);
        dest.folders.extend(old.folders);
        dest.collapsed = false;
        Ok(())
    }

    pub fn section(&self, id: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.id == id)
    }

    fn section_mut(&mut self, id: &str) -> Result<&mut Section, String> {
        self.sections
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("no such section: {id}"))
    }

    /// A section by id, or by name (case-insensitive) when exactly one has it.
    #[cfg(test)]
    pub fn resolve(&self, key: &str) -> Result<String, String> {
        self.resolve_in(key, Workspace::Development)
    }

    pub fn resolve_in(&self, key: &str, workspace: Workspace) -> Result<String, String> {
        let key = key.trim();
        if self.section(key).is_some_and(|s| s.workspace == workspace) {
            return Ok(key.to_string());
        }
        let named: Vec<&Section> = self
            .sections
            .iter()
            .filter(|s| s.workspace == workspace && s.name.eq_ignore_ascii_case(key))
            .collect();
        match named.len() {
            1 => Ok(named[0].id.clone()),
            0 => Err(format!("no such section: {key}")),
            _ => Err(format!(
                "{} sections are named \"{key}\"; use the id ({})",
                named.len(),
                named
                    .iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// The section holding an agent (None: unsectioned or not placed).
    pub fn section_of(&self, agent: &str) -> Option<&str> {
        self.sections
            .iter()
            .find(|s| s.agents.iter().any(|a| a == agent))
            .map(|s| s.id.as_str())
    }

    /// A new section at `index` (default: last). Returns its id.
    #[cfg(test)]
    pub fn create(&mut self, name: &str, index: Option<usize>) -> Result<String, String> {
        self.create_in(name, index, Workspace::Development)
    }

    pub fn create_in(
        &mut self,
        name: &str,
        index: Option<usize>,
        workspace: Workspace,
    ) -> Result<String, String> {
        let name = clean_name(name)?;
        let id = format!("sec{}", self.next);
        self.next += 1;
        let at = index
            .and_then(|i| {
                self.sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.workspace == workspace)
                    .nth(i)
                    .map(|(j, _)| j)
            })
            .unwrap_or(self.sections.len());
        let key = unique_key(
            &name,
            &id,
            &mut self.sections.iter().map(|s| s.key.clone()).collect(),
        );
        self.sections.insert(
            at,
            Section {
                workspace,
                id: id.clone(),
                key,
                folders: vec![],
                name,
                collapsed: false,
                agents: vec![],
            },
        );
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
        let i = self
            .sections
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| format!("no such section: {id}"))?;
        let s = self.sections.remove(i);
        self.order.extend(s.agents.iter().cloned());
        Ok(s.agents)
    }

    /// Moves a section to `index` (clamped) among the sections.
    pub fn move_section(&mut self, id: &str, index: usize) -> Result<(), String> {
        let i = self
            .sections
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| format!("no such section: {id}"))?;
        let s = self.sections.remove(i);
        let at = index.min(self.sections.len());
        self.sections.insert(at, s);
        Ok(())
    }

    // Compatibility for old clients addressing projects by checkout path.
    pub fn move_project(&mut self, path: &str, before: Option<&str>) -> Result<(), String> {
        let find = |p: &str| {
            self.sections
                .iter()
                .position(|s| s.folders.iter().any(|f| f == p))
                .ok_or("Unknown project folder")
        };
        let i = find(path)?;
        let j = before.map(find).transpose()?.unwrap_or(self.sections.len());
        self.move_section(&self.sections[i].id.clone(), if i < j { j - 1 } else { j })
    }

    /// Puts the sections in this order; ids left out keep their relative order after them.
    pub fn reorder(&mut self, ids: &[String]) -> Result<(), String> {
        let index: HashMap<_, _> = self
            .sections
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        let mut seen = HashSet::new();
        let mut order = Vec::with_capacity(index.len());
        for id in ids {
            let i = *index
                .get(id.as_str())
                .ok_or_else(|| format!("no such section: {id}"))?;
            if !seen.insert(i) {
                return Err(format!("{id} is listed twice"));
            }
            order.push(i);
        }
        order.extend((0..self.sections.len()).filter(|i| !seen.contains(i)));
        let mut projects: Vec<_> = self.sections.drain(..).map(Some).collect();
        self.sections = order
            .into_iter()
            .map(|i| projects[i].take().unwrap())
            .collect();
        Ok(())
    }

    /// Moves a placeable agent into `section` (None: out of every section) at `pos`.
    /// The caller checks that the agent is placeable.
    pub fn place(&mut self, agent: &str, section: Option<&str>, pos: Pos) -> Result<(), String> {
        if let Some(sid) = section {
            self.section(sid)
                .ok_or_else(|| format!("no such section: {sid}"))?;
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
        vec![
            node("a1", None, true),
            node("a2", None, false),
            node("a3", Some("a2"), false),
            node("a4", None, false),
            node("a5", None, false),
        ]
    }

    #[test]
    fn normalize_keeps_explicit_main_and_drops_children_and_unknown() {
        let mut l = Layout::default();
        assert!(l.normalize(&tree()));
        assert_eq!(
            l.order,
            vec!["a1", "a2", "a4", "a5"],
            "all roots including Main"
        );
        let s = l.create("Work", None).unwrap();
        l.place("a5", Some(&s), Pos::End).unwrap();
        // a stale layout: a deleted agent, a child and duplicate entries
        l.sections[0]
            .agents
            .extend(["gone".to_string(), "a3".into(), "a1".into()]);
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
        assert_eq!(l.order, vec!["a4", "a1"]);
        assert!(l.place("a4", Some("sec99"), Pos::End).is_err());
        assert_eq!(l.order, vec!["a4", "a1"], "a failed move changes nothing");
    }

    #[test]
    fn delete_returns_agents_to_unsectioned_and_names_are_checked() {
        let mut l = Layout::default();
        l.normalize(&tree());
        assert!(l.create("   ", None).is_err());
        let a = l.create("  Research  ", None).unwrap();
        assert_eq!(l.section(&a).unwrap().name, "Research");
        let dup = l.create("research", Some(0)).unwrap();
        assert_eq!(
            l.sections[0].id, dup,
            "duplicates allowed, inserted at the index"
        );
        assert!(l.resolve("Research").unwrap_err().contains("2 sections"));
        assert_eq!(l.resolve(&a).unwrap(), a);
        l.place("a2", Some(&a), Pos::End).unwrap();
        l.place("a4", Some(&a), Pos::End).unwrap();
        assert_eq!(l.delete(&a).unwrap(), vec!["a2", "a4"]);
        assert_eq!(l.order, vec!["a1", "a5", "a2", "a4"]);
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
        let mut l2: Layout =
            serde_json::from_value(json!({"sections": [{"id": "sec7", "name": "x"}]})).unwrap();
        l2.normalize(&[]);
        assert_eq!(l2.create("y", None).unwrap(), "sec8");
    }

    #[test]
    fn same_folder_can_have_distinct_projects_in_each_workspace() {
        use Workspace::{Development, LifeAdmin};
        let mut layout = Layout::default();
        let dev = node("a1", None, false);
        assert_eq!(dev.workspace, Development);
        let mut home = node("a2", None, false);
        home.workspace = LifeAdmin;
        layout.normalize(&[]);
        layout.place_folder("/demo/Shared", "a1", Development);
        layout.place_folder("/demo/Shared", "a2", LifeAdmin);
        let first = layout.resolve_in("Shared", Development).unwrap();
        let second = layout.resolve_in("Shared", LifeAdmin).unwrap();
        assert_ne!(first, second);
        assert_ne!(layout.section(&first).unwrap().key, layout.section(&second).unwrap().key);
        assert!(layout.merge(&first, &second).is_err());
        assert!(layout.resolve_in(&first, LifeAdmin).is_err());
        layout.normalize(&[dev, home]);
        assert_eq!(layout.section_of("a1"), Some(first.as_str()));
        assert_eq!(layout.section_of("a2"), Some(second.as_str()));
    }

    #[test]
    fn migrate_once_and_keep_unassigned() {
        let mut l: Layout = serde_json::from_value(json!({"projects":["/p/b","/p/a"],"sections":[{"id":"sec4","name":"Tools","agents":["a1","a3"]}],"order":["a4","a2","a5"]})).unwrap();
        let mut nodes = tree();
        for (i, p) in [(0, "/p/a"), (1, "/p/a"), (3, "/p/b"), (4, "/p/a")] {
            nodes[i].project = Some(p.into());
        }
        l.normalize(&nodes);
        assert_eq!(
            l.sections
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["Tools", "b", "a"]
        );
        assert_eq!(l.sections[0].agents, ["a1"]);
        assert_eq!(l.sections[2].agents, ["a2", "a5"]);
        l.place("a2", None, Pos::End).unwrap();
        l.move_project("/p/a", Some("/p/b")).unwrap();
        l.merge("sec5", "sec6").unwrap();
        assert_eq!(l.sections[1].agents, ["a5", "a4"]);
        assert_eq!(l.sections[1].folders, ["/p/a", "/p/b"]);
        let mut again: Layout = serde_json::from_value(json!(l)).unwrap();
        assert!(!again.normalize(&nodes));
        assert_eq!(again.order, ["a2"]);
        assert!(again.merge("sec6", "sec6").is_err());
        assert_eq!(again, l);
    }
    #[test]
    fn many_projects_keep_membership_when_reordered_and_merged() {
        let nodes: Vec<_> = (0..10_000)
            .map(|i| {
                let mut n = node(&format!("a{i}"), None, false);
                n.project = Some(format!("/projects/p{}", i % 100));
                n.archived = i % 7 == 0;
                n
            })
            .collect();
        let mut l = Layout::default();
        let start = std::time::Instant::now();
        l.normalize(&nodes);
        assert_eq!(l.sections.len(), 100);
        let ids: Vec<_> = l.sections.iter().rev().map(|s| s.id.clone()).collect();
        l.reorder(&ids).unwrap();
        l.merge("sec1", "sec100").unwrap();
        assert!(!l.normalize(&nodes));
        eprintln!(
            "10k roots, import/reorder/merge/normalize in {:?}",
            start.elapsed()
        );
        assert_eq!(l.sections[0].agents.len(), 200);
        assert_eq!(l.section_of("a0"), Some("sec100"));
        assert_eq!(l.section_of("a99"), Some("sec100"));
        assert_eq!(
            l.sections.iter().map(|s| s.agents.len()).sum::<usize>(),
            10000
        );
    }

    #[test]
    fn preserves_legacy_placements_on_import_and_restart() {
        let Ok(path) = std::env::var("PROJECT_MIGRATION_FIXTURE") else {
            return;
        };
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let nodes: Vec<TreeNode> = serde_json::from_value(v["nodes"].clone()).unwrap();
        let mut layout: Layout = serde_json::from_value(v["layout"].clone()).unwrap();
        let old = layout.clone();
        layout.normalize(&nodes);
        for s in &old.sections {
            let current = layout.section(&s.id).unwrap();
            assert!(current.agents.starts_with(&s.agents));
            eprintln!(
                "Imported {} with {} original roots",
                current.name,
                s.agents.len()
            );
        }
        assert_eq!(
            layout
                .sections
                .iter()
                .map(|s| s.agents.len())
                .sum::<usize>()
                + layout.order.len(),
            nodes.iter().filter(|n| placeable(n)).count()
        );
        let mut saved: Layout = serde_json::from_value(json!(layout)).unwrap();
        assert!(!saved.normalize(&nodes));
        assert_eq!(layout, saved);
    }
}
