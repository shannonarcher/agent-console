//! The skills library: reusable how-tos shared by every agent. One folder per skill under
//! `state/skills/<slug>/`, holding `SKILL.md` (frontmatter `name`, `description`, optional
//! `when_to_use`, then the steps) and any helper files. Agents see a one-line catalog in
//! their system prompt and load a skill's body when they need it. Who changed a skill last,
//! and which agents loaded it recently, is kept in `state/skills/.log.json`.
//!
//! The folder is read on every call, so a SKILL.md edited by hand shows up at once.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::protocol::now_ms;

/// Seeded on first start (and never again, so a deleted seed stays deleted).
const SEEDS: [(&str, &str); 3] = [
    ("draft-pr-closeout", include_str!("skills-seed/draft-pr-closeout.md")),
    ("repo-status-check", include_str!("skills-seed/repo-status-check.md")),
    ("write-a-delegation-brief", include_str!("skills-seed/write-a-delegation-brief.md")),
];

const MAX_FILES: usize = 20;
const MAX_FILE_BYTES: usize = 200_000;
const USES_KEPT: usize = 12;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Use {
    pub agent: String,
    #[serde(default)]
    pub title: String,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Change {
    /// "created", "updated" or "deleted".
    pub action: String,
    /// Agent id, or None for the user (the console).
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub by_title: String,
    #[serde(default)]
    pub why: String,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct Log {
    #[serde(default)]
    uses: HashMap<String, Vec<Use>>,
    #[serde(default)]
    changes: HashMap<String, Change>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Skill {
    pub slug: String,
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub when_to_use: String,
    /// The steps: SKILL.md without its frontmatter.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// Helper files, relative to the skill's folder.
    pub files: Vec<String>,
    pub updated: u64,
    pub bytes: usize,
}

/// What a save or delete changed, for the card in the main chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub created: bool,
    pub added: usize,
    pub removed: usize,
    pub description_changed: bool,
    pub files: Vec<String>,
}

impl Diff {
    /// "new skill, 24 lines" / "+3 −1 lines, description changed, files: check.sh".
    pub fn summary(&self) -> String {
        let mut bits = vec![];
        if self.created {
            bits.push(format!("new skill, {} line{}", self.added, if self.added == 1 { "" } else { "s" }));
        } else if self.added + self.removed == 0 {
            bits.push("no line changes".into());
        } else {
            bits.push(format!("+{} −{} lines", self.added, self.removed));
        }
        if self.description_changed {
            bits.push("description changed".into());
        }
        if !self.files.is_empty() {
            bits.push(format!("files: {}", self.files.join(", ")));
        }
        bits.join(", ")
    }
}

/// A kebab-case slug from a name ("Repo status check" -> "repo-status-check").
pub fn slug_of(name: &str) -> Result<String, String> {
    let s = crate::workdir::slug(name);
    let s: String = s.chars().take(48).collect::<String>().trim_end_matches('-').to_string();
    if s.is_empty() {
        return Err("a skill name needs letters or digits".into());
    }
    Ok(s)
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.split('-').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

/// Splits SKILL.md into its frontmatter fields and body. A file without frontmatter is
/// all body.
pub fn parse(text: &str) -> (HashMap<String, String>, String) {
    let t = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut meta = HashMap::new();
    if let Some(rest) = t.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for line in rest[..end].lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
                    meta.insert(k.trim().to_lowercase().replace('-', "_"), v);
                }
            }
            let body = rest[end + 4..].trim_start_matches(|c| c != '\n').trim_start_matches('\n');
            return (meta, body.trim_end().to_string());
        }
    }
    (meta, t.trim_end().to_string())
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// SKILL.md from its parts.
pub fn render(name: &str, description: &str, when_to_use: &str, body: &str) -> String {
    let mut s = format!("---\nname: {}\ndescription: {}\n", one_line(name), one_line(description));
    if !when_to_use.trim().is_empty() {
        s.push_str(&format!("when_to_use: {}\n", one_line(when_to_use)));
    }
    s.push_str("---\n\n");
    s.push_str(body.trim());
    s.push('\n');
    s
}

/// Lines added and removed between two texts (a multiset count: moved lines are free).
pub fn line_diff(old: &str, new: &str) -> (usize, usize) {
    let mut count: HashMap<&str, i64> = HashMap::new();
    for l in old.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        *count.entry(l).or_default() += 1;
    }
    let mut added = 0;
    for l in new.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        let c = count.entry(l).or_default();
        if *c > 0 {
            *c -= 1;
        } else {
            added += 1;
        }
    }
    let removed = count.values().filter(|c| **c > 0).sum::<i64>() as usize;
    (added, removed)
}

fn safe_rel(p: &str) -> Result<PathBuf, String> {
    let p = p.replace('\\', "/");
    let rel = Path::new(&p);
    if p.is_empty() || rel.is_absolute() || p.contains(':') || rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return Err(format!("helper file paths are relative to the skill folder, without ..: {p}"));
    }
    if p.eq_ignore_ascii_case("SKILL.md") {
        return Err("SKILL.md is the skill itself; pass its steps as body".into());
    }
    Ok(rel.to_path_buf())
}

pub struct Skills {
    pub dir: PathBuf,
    log: Log,
}

impl Skills {
    pub fn open(state_dir: &Path) -> Skills {
        let dir = state_dir.join("skills");
        let _ = std::fs::create_dir_all(&dir);
        let log_text = std::fs::read_to_string(dir.join(".log.json")).ok();
        let mut s = Skills { log: log_text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(), dir };
        if !s.dir.join(".seeded").exists() {
            for (slug, text) in SEEDS {
                let p = s.dir.join(slug);
                if !p.exists() && std::fs::create_dir_all(&p).is_ok() {
                    let _ = std::fs::write(p.join("SKILL.md"), text.replace("\r\n", "\n"));
                    s.log.changes.insert(slug.into(), Change { action: "created".into(), by: None, by_title: "Agent Console".into(), why: "seeded on first start".into(), at: now_ms() });
                }
            }
            let _ = std::fs::write(s.dir.join(".seeded"), "the seed skills were written once; delete this file to seed again\n");
            s.save_log();
        }
        s
    }

    fn save_log(&self) {
        if let Ok(t) = serde_json::to_string_pretty(&self.log) {
            let tmp = self.dir.join(".log.json.tmp");
            if std::fs::write(&tmp, t).is_ok() {
                let _ = std::fs::rename(&tmp, self.dir.join(".log.json"));
            }
        }
    }

    pub fn path(&self, slug: &str) -> PathBuf {
        self.dir.join(slug)
    }

    /// Every skill (bodies left out), by slug.
    pub fn list(&self) -> Vec<Skill> {
        let mut out = vec![];
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let slug = e.file_name().to_string_lossy().to_string();
                if valid_slug(&slug) && e.path().join("SKILL.md").is_file() {
                    if let Some(mut s) = self.get(&slug) {
                        s.body.clear();
                        out.push(s);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        out
    }

    /// One skill, body included. Accepts the slug or the skill's name.
    pub fn get(&self, name: &str) -> Option<Skill> {
        let slug = if valid_slug(name) { name.to_string() } else { slug_of(name).ok()? };
        let dir = self.dir.join(&slug);
        let md = dir.join("SKILL.md");
        let text = std::fs::read_to_string(&md).ok()?;
        let (meta, body) = parse(&text);
        let mut files = vec![];
        walk(&dir, &dir, &mut files);
        files.retain(|f| f != "SKILL.md");
        files.sort();
        let updated = std::fs::metadata(&md).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
        Some(Skill {
            name: meta.get("name").cloned().filter(|n| !n.is_empty()).unwrap_or_else(|| slug.clone()),
            description: meta.get("description").cloned().unwrap_or_default(),
            when_to_use: meta.get("when_to_use").cloned().unwrap_or_default(),
            slug,
            body,
            files,
            updated,
            bytes: text.len(),
        })
    }

    /// The raw SKILL.md.
    pub fn text(&self, slug: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(slug).join("SKILL.md")).ok()
    }

    /// Creates or rewrites a skill. `files`: helper files to write (content None removes one).
    pub fn save(&mut self, slug: &str, text: &str, files: &[(String, Option<String>)], change: Change) -> Result<Diff, String> {
        if !valid_slug(slug) {
            return Err(format!("skill names are kebab-case (letters, digits, dashes): {slug}"));
        }
        let (meta, body) = parse(text);
        if meta.get("description").is_none_or(|d| d.trim().is_empty()) {
            return Err("a skill needs a description: one line saying what it does and when to use it".into());
        }
        if body.trim().is_empty() {
            return Err("a skill needs a body: the steps to follow".into());
        }
        if files.len() > MAX_FILES {
            return Err(format!("at most {MAX_FILES} helper files per save"));
        }
        let mut rels = vec![];
        for (p, c) in files {
            let rel = safe_rel(p)?;
            if c.as_ref().is_some_and(|c| c.len() > MAX_FILE_BYTES) {
                return Err(format!("{p} is over {} KB", MAX_FILE_BYTES / 1000));
            }
            rels.push((rel, c));
        }
        let dir = self.dir.join(slug);
        let old = self.text(slug);
        let (old_meta, old_body) = old.as_deref().map(parse).unwrap_or_default();
        std::fs::create_dir_all(&dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        let text = text.replace("\r\n", "\n");
        std::fs::write(dir.join("SKILL.md"), if text.ends_with('\n') { text.clone() } else { format!("{text}\n") }).map_err(|e| format!("could not save SKILL.md: {e}"))?;
        let mut touched = vec![];
        for (rel, c) in rels {
            let p = dir.join(&rel);
            match c {
                Some(c) => {
                    if let Some(parent) = p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    std::fs::write(&p, c).map_err(|e| format!("could not save {}: {e}", rel.display()))?;
                }
                None => {
                    let _ = std::fs::remove_file(&p);
                }
            }
            touched.push(rel.to_string_lossy().replace('\\', "/"));
        }
        let (added, removed) = line_diff(&old_body, &body);
        let diff = Diff {
            created: old.is_none(),
            added,
            removed,
            description_changed: old.is_some() && old_meta.get("description") != meta.get("description"),
            files: touched,
        };
        self.log.changes.insert(slug.into(), Change { action: if diff.created { "created" } else { "updated" }.into(), ..change });
        self.save_log();
        Ok(diff)
    }

    /// Deletes a skill's folder. Returns its SKILL.md line count.
    pub fn delete(&mut self, slug: &str, change: Change) -> Result<usize, String> {
        let s = self.get(slug).ok_or_else(|| format!("no such skill: {slug}"))?;
        std::fs::remove_dir_all(self.dir.join(&s.slug)).map_err(|e| format!("could not delete {}: {e}", s.slug))?;
        self.log.uses.remove(&s.slug);
        self.log.changes.insert(s.slug.clone(), Change { action: "deleted".into(), ..change });
        self.save_log();
        Ok(s.body.lines().count())
    }

    /// An agent loaded the skill.
    pub fn record_use(&mut self, slug: &str, agent: &str, title: &str) {
        let v = self.log.uses.entry(slug.into()).or_default();
        v.retain(|u| u.agent != agent);
        v.push(Use { agent: agent.into(), title: title.into(), at: now_ms() });
        if v.len() > USES_KEPT {
            v.remove(0);
        }
        self.save_log();
    }

    /// Recent loads, newest first.
    pub fn uses(&self, slug: &str) -> Vec<Use> {
        let mut v = self.log.uses.get(slug).cloned().unwrap_or_default();
        v.reverse();
        v
    }

    pub fn last_change(&self, slug: &str) -> Option<&Change> {
        self.log.changes.get(slug)
    }

    /// The compact catalog every agent gets: one line per skill.
    pub fn catalog(&self) -> String {
        let list = self.list();
        if list.is_empty() {
            return String::new();
        }
        let mut s = format!(
            "Skills library (shared by every agent, in {}): reusable how-tos. Before a task one of these fits, load_skill(name) and follow it. \
When you work out a procedure worth repeating, or improve one, save_skill it (say why). list_skills shows the current list.",
            self.dir.display()
        );
        for k in list {
            let mut line = one_line(&k.description);
            if !k.when_to_use.is_empty() {
                line.push_str(&format!(" Use when: {}", one_line(&k.when_to_use)));
            }
            if line.chars().count() > 200 {
                line = format!("{}…", line.chars().take(199).collect::<String>());
            }
            s.push_str(&format!("\n- {}: {line}", k.slug));
        }
        s
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(root, &p, out);
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
        if out.len() > 200 {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by(who: &str) -> Change {
        Change { by: Some(who.into()), by_title: who.into(), why: "test".into(), at: 1, ..Default::default() }
    }

    #[test]
    fn seeds_once_and_catalogs() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Skills::open(d.path());
        let names: Vec<String> = s.list().into_iter().map(|k| k.slug).collect();
        assert_eq!(names, ["draft-pr-closeout", "repo-status-check", "write-a-delegation-brief"]);
        for k in s.list() {
            assert!(!k.description.is_empty(), "{} has a description", k.slug);
            assert!(s.get(&k.slug).unwrap().body.len() > 200, "{} has real steps", k.slug);
        }
        let cat = s.catalog();
        assert!(cat.contains("\n- repo-status-check: "), "{cat}");
        assert!(!cat.contains("## "), "bodies stay out of the catalog");
        // a deleted seed does not come back
        s.delete("repo-status-check", by("a1")).unwrap();
        let s2 = Skills::open(d.path());
        assert!(s2.get("repo-status-check").is_none());
        assert_eq!(s2.last_change("repo-status-check").unwrap().action, "deleted");
    }

    #[test]
    fn save_parse_diff_files_and_uses() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Skills::open(d.path());
        let text = render("Release notes", "Write release notes from the git log.", "before tagging a release", "1. git log\n2. group by area\n3. write it");
        let diff = s.save("release-notes", &text, &[("tpl/notes.md".into(), Some("# Notes".into()))], by("a3")).unwrap();
        assert!(diff.created && diff.added == 3, "{diff:?}");
        assert_eq!(diff.summary(), "new skill, 3 lines, files: tpl/notes.md");
        let k = s.get("Release notes").expect("found by name too");
        assert_eq!((k.name.as_str(), k.when_to_use.as_str()), ("Release notes", "before tagging a release"));
        assert_eq!(k.files, ["tpl/notes.md"]);
        let text2 = render("Release notes", "Write release notes from the git log since the last tag.", "", "1. git log since the last tag\n2. group by area\n3. write it");
        let diff = s.save("release-notes", &text2, &[], by("a1")).unwrap();
        assert_eq!((diff.created, diff.added, diff.removed, diff.description_changed), (false, 1, 1, true));
        assert_eq!(s.last_change("release-notes").unwrap().action, "updated");
        // bad input
        assert!(s.save("Bad Slug", &text, &[], by("a1")).is_err());
        assert!(s.save("x", "no frontmatter", &[], by("a1")).unwrap_err().contains("description"));
        assert!(s.save("x", &text, &[("../evil".into(), Some("x".into()))], by("a1")).is_err());
        assert!(s.save("x", &text, &[("C:/evil".into(), Some("x".into()))], by("a1")).is_err());
        // uses: newest first, one entry per agent
        s.record_use("release-notes", "a2", "fixer");
        s.record_use("release-notes", "a3", "other");
        s.record_use("release-notes", "a2", "fixer");
        let u: Vec<String> = s.uses("release-notes").into_iter().map(|u| u.agent).collect();
        assert_eq!(u, ["a2", "a3"]);
        let s2 = Skills::open(d.path());
        assert_eq!(s2.uses("release-notes").len(), 2, "uses persist");
    }

    #[test]
    fn parse_tolerates_crlf_and_no_frontmatter() {
        let (m, b) = parse("---\r\nname: x\r\ndescription: \"does y\"\r\n---\r\n\r\nstep one\r\n");
        assert_eq!((m["name"].as_str(), m["description"].as_str(), b.as_str()), ("x", "does y", "step one"));
        let (m, b) = parse("just text");
        assert!(m.is_empty() && b == "just text");
        assert_eq!(line_diff("a\nb\nc", "a\nc\nd\ne"), (2, 1));
        assert_eq!(slug_of("  Repo Status: check! ").unwrap(), "repo-status-check");
    }
}
