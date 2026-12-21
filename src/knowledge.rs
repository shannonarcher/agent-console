//! Project knowledge and shared libraries: a learning system any project can switch on, for
//! any kind of work. Plain markdown under `state/knowledge/`, so a person can read and edit it
//! and every harness gets it the same way:
//!
//! - **Project knowledge** (`projects/<project>/knowledge.md`): what is true and decided for
//!   one project: its principles, rules, lessons. Sections are free-form markdown headings.
//! - **Libraries** (`libraries/<library>/`): knowledge shared between projects. The user
//!   creates as many as they like and attaches each to any number of projects. A library has
//!   `rules.md` (short, always given to the projects it is attached to) and any number of docs
//!   (agents see an index and read one when the work calls for it).
//!
//! Every agent of a project that has the learning system on is given the project's knowledge
//! and its libraries when it starts and again whenever they change (agents/profile.rs
//! `memory_block`), so it survives compaction, resume and a swap of harness. Agents write
//! learnings back through one path, `learn` (and a write-up when they finish a task); those and
//! the dreaming pass only file proposals (`proposals.jsonl`). The user approves or rejects each
//! with one click and only then is a file edited. A new project can start from a parent (its
//! knowledge is copied and its libraries attached).
//!
//! The block is cached per project and invalidated by a version counter (and a slow stat of
//! the files, so hand edits are picked up): building a prompt on every message never touches
//! the disk.
use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::protocol::now_ms;

/// Bytes of one project's knowledge shown in a prompt (the rest: `knowledge_read`).
pub const PROJECT_BYTES: usize = 6000;
/// Bytes of one library's rules, and of all libraries' rules together.
pub const LIB_RULES_BYTES: usize = 1500;
pub const LIBS_RULES_TOTAL: usize = 3500;
pub const INDEX_BYTES: usize = 1400;
/// Pending proposals kept (a runaway agent cannot flood the review list).
pub const MAX_PENDING: usize = 60;
pub const MAX_TEXT: usize = 1200;
pub const MAX_DOC: usize = 60_000;
/// The section a learning goes under when it names none.
pub const DEFAULT_SECTION: &str = "Lessons";
const STAT_EVERY: Duration = Duration::from_secs(3);

/// A new project's (and a new library's) skeleton: neutral, free to rename.
const SKELETON: &str = "\n## Rules\n\n## Lessons\n\n## Decisions\n";

/// A name a project, library or doc is stored under: lowercase letters, digits, dashes, dots,
/// underscores.
pub fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 64 && !k.starts_with('.') && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

/// A key from what a person types ("My Project 2" -> "my-project-2").
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    s.trim_matches(['-', '.']).to_string()
}

fn one_line(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        format!("{}…", one.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        one
    }
}

/// `s` cut to at most `max` bytes on a line boundary, with a note when something was left out.
fn clip_lines(s: &str, max: usize, more: &str) -> String {
    let s = s.trim();
    if s.len() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    for l in s.lines() {
        if out.len() + l.len() + 1 > max {
            break;
        }
        out.push_str(l);
        out.push('\n');
    }
    out.push_str(more);
    out
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Meta {
    /// The project this one was started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default)]
    pub created: u64,
    /// The learning system is on: agents of the project are given its knowledge, write learnings
    /// back and (below) write up when they finish.
    #[serde(default = "yes")]
    pub learning: bool,
    /// A child that finishes a task is asked once to write up what it learned before it reports.
    #[serde(default = "yes")]
    pub writeup: bool,
    /// Libraries attached to the project.
    #[serde(default)]
    pub libraries: Vec<String>,
    /// The dreaming routine of this project, if one was set up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<String>,
    /// Material up to this time has been given to a dream.
    #[serde(default)]
    pub dreamed_until: u64,
}

impl Default for Meta {
    fn default() -> Meta {
        Meta { parent: None, created: 0, learning: true, writeup: true, libraries: vec![], routine: None, dreamed_until: 0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct LibMeta {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Source {
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub engine: String,
    /// How it was filed: "dream", "writeup", or empty for a `learn` call.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub via: String,
}

/// A change somebody wants made to a project's knowledge or a library. Nothing is applied
/// until the user approves it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Proposal {
    pub id: String,
    pub ts: u64,
    /// pending, approved or rejected.
    pub status: String,
    /// The project it came from (and is shown under).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The library it is for; none: the project's own knowledge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    /// "rule" (a bullet in a knowledge file or a library's rules) or "doc" (a library doc).
    pub kind: String,
    /// rule: add, remove, replace. doc: write (the whole text), append (a section at the end).
    pub action: String,
    /// rule: the section the bullet goes under (free-form). doc: the heading of an appended section.
    #[serde(default)]
    pub section: String,
    /// The bullet (or the doc's text).
    pub text: String,
    /// remove / replace: the bullet it concerns.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old: String,
    /// doc: the library doc's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    /// Why: what the user said or what happened.
    #[serde(default)]
    pub why: String,
    /// Quotes, file paths, commits that back it.
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided: Option<u64>,
}

/// What a proposer fills in.
#[derive(Default, Clone, Debug)]
pub struct Draft {
    pub project: Option<String>,
    pub library: Option<String>,
    pub kind: String,
    pub action: String,
    pub section: String,
    pub text: String,
    pub old: String,
    pub doc: String,
    pub why: String,
    pub evidence: Vec<String>,
    pub source: Source,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DocInfo {
    pub library: String,
    pub name: String,
    pub title: String,
    pub summary: String,
    pub bytes: usize,
}

// ---- text: sections of bullets, edited line by line so prose a person wrote stays ----

fn bullet(l: &str) -> Option<&str> {
    let t = l.trim_start();
    t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).map(str::trim)
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn heading(l: &str) -> Option<&str> {
    l.trim_start().strip_prefix("## ").map(str::trim)
}

/// The bullets of a text.
pub fn bullets(text: &str) -> Vec<String> {
    text.lines().filter_map(bullet).map(String::from).collect()
}

/// Applies a rule change to a text: add a bullet under `section` (made if missing), remove the
/// bullet that reads `old`, or replace it with `text`.
pub fn edit_bullets(src: &str, action: &str, section: &str, old: &str, text: &str) -> Result<String, String> {
    let mut lines: Vec<String> = src.lines().map(String::from).collect();
    let find = |lines: &[String]| lines.iter().position(|l| bullet(l).is_some_and(|b| norm(b) == norm(old)));
    match action {
        "add" => {
            if lines.iter().any(|l| bullet(l).is_some_and(|b| norm(b) == norm(text))) {
                return Ok(src.to_string()); // already there
            }
            let section = if section.trim().is_empty() { DEFAULT_SECTION } else { section.trim() };
            let new = format!("- {}", text.trim());
            match lines.iter().position(|l| heading(l).is_some_and(|h| h.eq_ignore_ascii_case(section))) {
                Some(h) => {
                    // after the section's last bullet (or right under its heading)
                    let end = lines[h + 1..].iter().position(|l| heading(l).is_some()).map(|i| h + 1 + i).unwrap_or(lines.len());
                    let at = (h + 1..end).rev().find(|&i| bullet(&lines[i]).is_some()).map(|i| i + 1).unwrap_or(h + 1);
                    lines.insert(at, new);
                }
                None => {
                    while lines.last().is_some_and(|l| l.trim().is_empty()) {
                        lines.pop();
                    }
                    if !lines.is_empty() {
                        lines.push(String::new());
                    }
                    lines.push(format!("## {section}"));
                    lines.push(String::new());
                    lines.push(new);
                }
            }
        }
        "remove" => {
            let i = find(&lines).ok_or_else(|| format!("that entry is not there (any more): {}", one_line(old, 80)))?;
            lines.remove(i);
        }
        "replace" => {
            let i = find(&lines).ok_or_else(|| format!("the entry to replace is not there (any more): {}", one_line(old, 80)))?;
            let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
            lines[i] = format!("{indent}- {}", text.trim());
        }
        a => return Err(format!("action must be add, remove or replace, not {a:?}")),
    }
    Ok(lines.join("\n") + "\n")
}

/// What of a text goes into a prompt: its sections (headings, bullets and any prose under them)
/// without the title and the intro before the first section, and without blank runs.
fn body_of(text: &str) -> String {
    let has_sections = text.lines().any(|l| heading(l).is_some());
    let mut out: Vec<&str> = vec![];
    let mut inside = !has_sections;
    for (i, l) in text.lines().enumerate() {
        if heading(l).is_some() {
            inside = true;
        }
        if !inside || (i == 0 && l.starts_with("# ")) {
            continue;
        }
        if l.trim().is_empty() && out.last().is_none_or(|p| p.trim().is_empty()) {
            continue;
        }
        out.push(l.trim_end());
    }
    out.join("\n").trim().to_string()
}

/// A doc's title (its first `# ` line, else its name) and summary (the first sentence of the
/// first prose line).
fn doc_info(library: &str, name: &str, text: &str) -> DocInfo {
    let title = text.lines().find_map(|l| l.strip_prefix("# ")).map(|t| t.trim().to_string()).unwrap_or_else(|| name.to_string());
    let summary = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#') && bullet(l).is_none())
        .map(|l| one_line(l.split(". ").next().unwrap_or(l).trim_end_matches('.'), 110))
        .unwrap_or_default();
    DocInfo { library: library.to_string(), name: name.to_string(), title, summary, bytes: text.len() }
}

pub struct Knowledge {
    root: PathBuf,
    version: u64,
    stamp: u64,
    checked: Instant,
    proposals: Vec<Proposal>,
    next: u64,
    cache: Mutex<HashMap<String, (u64, String)>>,
}

impl Knowledge {
    pub fn open(state_dir: &Path) -> Knowledge {
        let root = state_dir.join("knowledge");
        let _ = std::fs::create_dir_all(root.join("projects"));
        let _ = std::fs::create_dir_all(root.join("libraries"));
        let mut latest: HashMap<String, Proposal> = HashMap::new();
        let mut order: Vec<String> = vec![];
        if let Ok(t) = std::fs::read_to_string(root.join("proposals.jsonl")) {
            for l in t.lines().filter(|l| !l.trim().is_empty()) {
                match serde_json::from_str::<Proposal>(l) {
                    Ok(p) => {
                        if !latest.contains_key(&p.id) {
                            order.push(p.id.clone());
                        }
                        latest.insert(p.id.clone(), p);
                    }
                    Err(e) => tracing::warn!("proposals.jsonl: skipping a bad line: {e}"),
                }
            }
        }
        let proposals: Vec<Proposal> = order.iter().filter_map(|i| latest.remove(i)).collect();
        let next = proposals.iter().filter_map(|p| p.id.strip_prefix('p')?.parse::<u64>().ok()).max().unwrap_or(0) + 1;
        let mut k = Knowledge { root, version: 1, stamp: 0, checked: Instant::now(), proposals, next, cache: Mutex::new(HashMap::new()) };
        k.stamp = k.compute_stamp();
        k
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    fn project_dir(&self, p: &str) -> PathBuf {
        self.root.join("projects").join(p)
    }

    fn lib_dir(&self, l: &str) -> PathBuf {
        self.root.join("libraries").join(l)
    }

    /// A cheap fingerprint of every file that feeds a prompt (names, sizes, mtimes).
    fn compute_stamp(&self) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |s: &str, md: &std::fs::Metadata| {
            let m = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
            for b in s.bytes().chain(md.len().to_le_bytes()).chain(m.to_le_bytes()) {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        };
        for kind in ["projects", "libraries"] {
            let Ok(rd) = std::fs::read_dir(self.root.join(kind)) else { continue };
            let mut dirs: Vec<_> = rd.flatten().filter(|e| e.path().is_dir()).collect();
            dirs.sort_by_key(|e| e.file_name());
            for d in dirs {
                let Ok(rd) = std::fs::read_dir(d.path()) else { continue };
                let mut files: Vec<_> = rd.flatten().filter(|e| e.path().is_file()).collect();
                files.sort_by_key(|e| e.file_name());
                for f in files {
                    if let Ok(md) = f.metadata() {
                        mix(&format!("{kind}/{}/{}", d.file_name().to_string_lossy(), f.file_name().to_string_lossy()), &md);
                    }
                }
            }
        }
        h
    }

    /// Looks at the files (at most every few seconds): an edit made by hand changes what the
    /// next prompt says. True when something changed.
    pub fn refresh(&mut self) -> bool {
        if self.checked.elapsed() < STAT_EVERY {
            return false;
        }
        self.checked = Instant::now();
        let s = self.compute_stamp();
        if s != self.stamp {
            self.stamp = s;
            self.version += 1;
            return true;
        }
        false
    }

    /// Our own write: the stamp moves with it, and the version is bumped once.
    fn changed(&mut self) {
        self.version += 1;
        self.stamp = self.compute_stamp();
    }

    // ---- projects ----

    pub fn projects(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.root.join("projects")).into_iter().flatten().flatten().filter(|e| e.path().join("knowledge.md").is_file()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }

    pub fn has_project(&self, p: &str) -> bool {
        valid_key(p) && self.project_dir(p).join("knowledge.md").is_file()
    }

    pub fn knowledge(&self, p: &str) -> Option<String> {
        if !valid_key(p) {
            return None;
        }
        std::fs::read_to_string(self.project_dir(p).join("knowledge.md")).ok()
    }

    pub fn meta(&self, p: &str) -> Meta {
        if !valid_key(p) {
            return Meta::default();
        }
        std::fs::read_to_string(self.project_dir(p).join("meta.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn set_meta(&mut self, p: &str, f: impl FnOnce(&mut Meta)) -> Result<(), String> {
        if !self.has_project(p) {
            return Err(format!("{p} has no knowledge yet: turn its learning system on first"));
        }
        let mut m = self.meta(p);
        f(&mut m);
        m.libraries.retain(|l| valid_key(l));
        m.libraries.sort();
        m.libraries.dedup();
        let text = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
        atomic_write(&self.project_dir(p).join("meta.json"), &text)?;
        self.changed();
        Ok(())
    }

    /// Merge two knowledge namespaces. Keep the source files in an undo folder
    /// outside the active index. Persist the layout last, reverting on error.
    pub fn merge_projects(&mut self, source: &str, keep: &str, persist: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        if !valid_key(source) || !valid_key(keep) || source == keep {
            return Err("Choose two distinct projects".into());
        }
        let from = self.project_dir(source);
        let to = self.project_dir(keep);
        if !from.try_exists().map_err(|e| e.to_string())? { return persist(); }
        let load = |dir: &Path| -> Result<(String, Meta),String> {
            let body = std::fs::read_to_string(dir.join("knowledge.md")).map_err(|e| e.to_string())?;
            let meta = match std::fs::read(dir.join("meta.json")) {
                Ok(raw) => serde_json::from_slice(&raw).map_err(|e| e.to_string())?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Meta::default(),
                Err(e) => return Err(e.to_string()),
            };
            Ok((body, meta))
        };
        let (incoming, mut old) = load(&from)?;
        let existed = to.try_exists().map_err(|e| e.to_string())?;
        old.routine = None;
        let (mut text, mut meta) = if existed { load(&to)? } else { (String::new(), old.clone()) };
        if text.is_empty() {
            text = incoming;
        } else if text != incoming && !incoming.trim().is_empty() {
            text.push_str(&format!("\n\n## Imported from {source}\n\n{incoming}"));
        }
        if text.len() > 64_000 { return Err("Combined knowledge exceeds 64 KB. Shorten it before merging.".into()); }
        meta.libraries.extend(old.libraries);
        meta.libraries.sort();
        meta.libraries.dedup();
        if meta.parent.as_deref() == Some(source) { meta.parent = old.parent; }
        if meta.parent.as_deref() == Some(keep) { meta.parent = None; }
        let meta_json = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
        let mut moved = Vec::new();
        let mut log = String::new();
        for (i, p) in self.proposals.iter().enumerate() {
            if p.project.as_deref() == Some(source) {
                let mut updated = p.clone();
                updated.project = Some(keep.into());
                log.push_str(&serde_json::to_string(&updated).map_err(|e| e.to_string())?);
                log.push('\n');
                moved.push((i,updated));
            }
        }
        let backup = tempfile::Builder::new().prefix("merge-").tempdir_in(&self.root).map_err(|e|e.to_string())?;
        let files = [to.join("knowledge.md"), to.join("meta.json"), self.root.join("proposals.jsonl")];
        let mut saved = Vec::new();
        for path in &files {
            let copy = backup.path().join(path.file_name().unwrap());
            if path.try_exists().map_err(|e|e.to_string())? {
                std::fs::copy(path,&copy).map_err(|e|e.to_string())?;
            }
            saved.push(copy);
        }
        let archived = backup.path().join("source");
        std::fs::rename(&from,&archived).map_err(|e|e.to_string())?;
        let backup = backup.keep();
        let commit = || -> Result<(), String> {
            std::fs::create_dir_all(&to).map_err(|e|e.to_string())?;
            atomic_write(&files[0],&text)?;
            atomic_write(&files[1],&meta_json)?;
            if !log.is_empty() {
                std::fs::OpenOptions::new().create(true).append(true).open(&files[2])
                    .and_then(|mut f| f.write_all(log.as_bytes())).map_err(|e|e.to_string())?;
            }
            persist()
        };
        if let Err(err) = commit() {
            let mut ok = std::fs::rename(archived,from).is_ok();
            for (path,copy) in files.iter().zip(saved) {
                if copy.exists() { ok &= std::fs::copy(copy,path).is_ok(); }
                else if path.exists() { ok &= std::fs::remove_file(path).is_ok(); }
            }
            if !existed { let _ = std::fs::remove_dir(to); }
            if !ok { return Err(format!("{err}. Check backup at {}",backup.display())); }
            return Err(err);
        }
        for (i,p) in moved { self.proposals[i] = p; }
        self.changed();
        Ok(())
    }

    pub fn save_knowledge(&mut self, p: &str, text: &str) -> Result<(), String> {
        if !self.has_project(p) {
            return Err(format!("{p} has no knowledge yet: turn its learning system on first"));
        }
        if text.len() > 64_000 {
            return Err("a project's knowledge is at most 64 KB; keep it to what every session must know".into());
        }
        atomic_write(&self.project_dir(p).join("knowledge.md"), text)?;
        self.changed();
        Ok(())
    }

    /// Turns the learning system on for a project: creates its knowledge (empty, or copied from
    /// a parent project, whose libraries are attached too) and attaches `libraries`. A project
    /// that already has knowledge keeps it and only has the switch turned on.
    pub fn enable_project(&mut self, name: &str, from: Option<&str>, libraries: &[String]) -> Result<String, String> {
        let key = slug(name);
        if !valid_key(&key) {
            return Err(format!("{name:?} is not a usable project name (letters, digits, dashes)"));
        }
        for l in libraries {
            if !self.has_library(l) {
                return Err(format!("no library named {l}"));
            }
        }
        if self.has_project(&key) {
            if from.is_some() {
                return Err(format!("{key} already has knowledge: a new project is made from a parent, an existing one keeps its own"));
            }
            self.set_meta(&key, |m| {
                m.learning = true;
                m.libraries.extend(libraries.iter().cloned());
            })?;
            return Ok(key);
        }
        let mut attached: Vec<String> = libraries.to_vec();
        let (text, parent) = match from.map(slug) {
            Some(parent) => {
                let t = self.knowledge(&parent).ok_or_else(|| format!("no knowledge for {parent} to start from"))?;
                attached.extend(self.meta(&parent).libraries);
                let body = body_of(&t);
                (format!("# Knowledge: {key}\n\nStarted from {parent} on {}: what is below was copied from it and is now this project's own. Change what this project does differently; keep the rest.\n\n{body}\n", ymd(now_ms())), Some(parent))
            }
            None => (format!("# Knowledge: {key}\n\nWhat is true and decided for this project. Every agent that works in it is given this; agents propose additions and you approve them.\n{SKELETON}"), None),
        };
        let dir = self.project_dir(&key);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create the knowledge: {e}"))?;
        atomic_write(&dir.join("knowledge.md"), &text)?;
        attached.sort();
        attached.dedup();
        let m = Meta { parent, created: now_ms(), libraries: attached, ..Meta::default() };
        atomic_write(&dir.join("meta.json"), &serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?)?;
        self.changed();
        Ok(key)
    }

    // ---- libraries ----

    pub fn libraries(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.root.join("libraries")).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| valid_key(n)).collect();
        v.sort();
        v
    }

    pub fn has_library(&self, l: &str) -> bool {
        valid_key(l) && self.lib_dir(l).is_dir()
    }

    pub fn lib_meta(&self, l: &str) -> LibMeta {
        std::fs::read_to_string(self.lib_dir(l).join("library.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn create_library(&mut self, name: &str, description: &str) -> Result<String, String> {
        let key = slug(name);
        if !valid_key(&key) {
            return Err(format!("{name:?} is not a usable library name (letters, digits, dashes)"));
        }
        if self.has_library(&key) {
            return Err(format!("a library named {key} exists already"));
        }
        let dir = self.lib_dir(&key);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create the library: {e}"))?;
        let m = LibMeta { description: one_line(description, 200), created: now_ms() };
        atomic_write(&dir.join("library.json"), &serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?)?;
        atomic_write(&dir.join("rules.md"), &format!("# {key}: rules\n\nShort rules every project this library is attached to follows.\n{SKELETON}"))?;
        self.changed();
        Ok(key)
    }

    /// The docs of a library besides its rules.
    pub fn docs(&self, library: &str) -> Vec<DocInfo> {
        if !valid_key(library) {
            return vec![];
        }
        let mut v: Vec<DocInfo> = std::fs::read_dir(self.lib_dir(library))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().strip_suffix(".md")?.to_string();
                (valid_key(&name) && name != "rules").then_some(name)
            })
            .map(|n| {
                let t = self.doc(library, &n).unwrap_or_default();
                doc_info(library, &n, &t)
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn doc(&self, library: &str, name: &str) -> Option<String> {
        if !valid_key(library) || !valid_key(name) {
            return None;
        }
        std::fs::read_to_string(self.lib_dir(library).join(format!("{name}.md"))).ok()
    }

    /// Writes a library doc (`rules` is one); the text it replaces is kept under `.history`.
    pub fn save_doc(&mut self, library: &str, name: &str, text: &str) -> Result<(), String> {
        if !self.has_library(library) {
            return Err(format!("no library named {library}"));
        }
        if !valid_key(name) {
            return Err(format!("{name:?} is not a usable doc name (lowercase letters, digits, dashes)"));
        }
        if text.len() > MAX_DOC {
            return Err(format!("a doc is at most {} KB", MAX_DOC / 1000));
        }
        let path = self.lib_dir(library).join(format!("{name}.md"));
        if let Ok(old) = std::fs::read_to_string(&path) {
            if old == text {
                return Ok(());
            }
            let h = self.lib_dir(library).join(".history");
            let _ = std::fs::create_dir_all(&h);
            let _ = std::fs::write(h.join(format!("{name}-{}.md", now_ms())), old);
        }
        atomic_write(&path, text)?;
        self.changed();
        Ok(())
    }

    // ---- the block every agent of a project is given ----

    /// The knowledge block for an agent working in `project`: its knowledge, the rules of the
    /// libraries attached to it and an index of their docs. Empty for a project without the
    /// learning system.
    pub fn block(&self, project: &str) -> String {
        // cache first (also for a folder with nothing: nothing here touches the disk per message)
        if let Ok(c) = self.cache.lock() {
            if let Some((v, s)) = c.get(project) {
                if *v == self.version {
                    return s.clone();
                }
            }
        }
        let s = if self.has_project(project) && self.meta(project).learning { self.build_block(project) } else { String::new() };
        if let Ok(mut c) = self.cache.lock() {
            if c.len() > 64 {
                c.clear();
            }
            c.insert(project.to_string(), (self.version, s.clone()));
        }
        s
    }

    /// Whether a finishing child of this project is asked for a write-up.
    pub fn wants_writeup(&self, project: &str) -> bool {
        !self.block(project).is_empty() && self.meta(project).writeup
    }

    fn build_block(&self, project: &str) -> String {
        let text = self.knowledge(project).unwrap_or_default();
        let m = self.meta(project);
        let sequel = m.parent.map(|p| format!(" It was started from \"{p}\": its knowledge began as a copy of that project's.")).unwrap_or_default();
        let mut out = format!(
            "Knowledge of project \"{project}\": this project has a learning system, shared by every agent that works in it on any harness. Follow what is recorded here on every turn. It is read-only for you. When you learn something durable (a rule or preference the user states, a decision and why, what worked or failed), call `learn` right away; before you finish a task call `learning_writeup` (your learnings, or none with a reason). The user approves each entry, so file it and carry on.{sequel}\n{}",
            clip_lines(&body_of(&text), PROJECT_BYTES, "(more in knowledge_read)")
        );
        let mut left = LIBS_RULES_TOTAL;
        let mut index = String::new();
        let mut index_full = false;
        for lib in m.libraries.iter().filter(|l| self.has_library(l)) {
            if let Some(rules) = self.doc(lib, "rules") {
                let b = body_of(&rules);
                if !b.is_empty() && left > 80 {
                    let cap = LIB_RULES_BYTES.min(left);
                    let shown = clip_lines(&b, cap, &format!("(more in library_doc {lib} rules)"));
                    left = left.saturating_sub(shown.len());
                    out.push_str(&format!("\n\nLibrary \"{lib}\" (attached to this project; shared with the other projects that attach it): rules\n{shown}"));
                }
            }
            for d in self.docs(lib) {
                let line = format!("- {lib}/{}: {}\n", d.name, if d.summary.is_empty() { d.title.clone() } else { d.summary.clone() });
                if index.len() + line.len() > INDEX_BYTES {
                    index_full = true;
                    break;
                }
                index.push_str(&line);
            }
        }
        if !index.is_empty() {
            if index_full {
                index.push_str("- (more: library_doc with a library name lists them)\n");
            }
            out.push_str(&format!("\n\nLibrary docs: read one with library_doc(library, name) before you work in its area; propose corrections with library_doc_propose.\n{}", index.trim_end()));
        }
        out
    }

    // ---- proposals ----

    fn append_proposal(&self, p: &Proposal) -> Result<(), String> {
        let line = serde_json::to_string(p).map_err(|e| e.to_string())? + "\n";
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.root.join("proposals.jsonl")).map_err(|e| format!("cannot save the proposal: {e}"))?;
        f.write_all(line.as_bytes()).map_err(|e| format!("cannot save the proposal: {e}"))
    }

    pub fn proposal(&self, id: &str) -> Option<&Proposal> {
        self.proposals.iter().find(|p| p.id == id)
    }

    /// Pending ones first (oldest first), then the latest decided ones. With a project: that
    /// project's, plus those for a library attached to it.
    pub fn proposals(&self, project: Option<&str>, recent: usize) -> Vec<Proposal> {
        let libs: Vec<String> = project.map(|p| self.meta(p).libraries).unwrap_or_default();
        let keep = |p: &&Proposal| project.is_none_or(|x| p.project.as_deref() == Some(x) || p.library.as_ref().is_some_and(|l| libs.contains(l)));
        let mut v: Vec<Proposal> = self.proposals.iter().filter(keep).filter(|p| p.status == "pending").cloned().collect();
        let mut done: Vec<Proposal> = self.proposals.iter().filter(keep).filter(|p| p.status != "pending").cloned().collect();
        done.sort_by_key(|p| std::cmp::Reverse(p.decided.unwrap_or(p.ts)));
        v.extend(done.into_iter().take(recent));
        v
    }

    pub fn pending(&self, project: Option<&str>) -> usize {
        let libs: Vec<String> = project.map(|p| self.meta(p).libraries).unwrap_or_default();
        self.proposals.iter().filter(|p| p.status == "pending" && project.is_none_or(|x| p.project.as_deref() == Some(x) || p.library.as_ref().is_some_and(|l| libs.contains(l)))).count()
    }

    /// Files a proposal. The same change still pending is returned instead of a second copy.
    pub fn propose(&mut self, d: Draft) -> Result<Proposal, String> {
        let text = d.text.trim().to_string();
        let old = d.old.trim().to_string();
        match (&d.library, &d.project) {
            (Some(l), _) if !self.has_library(l) => return Err(format!("no library named {l} (library_doc with no library lists them)")),
            (None, Some(p)) if !self.has_project(p) => return Err(format!("{p} has no knowledge yet: turn its learning system on first")),
            (None, None) => return Err("a proposal needs a project or a library".into()),
            _ => {}
        }
        match (d.kind.as_str(), d.action.as_str()) {
            ("rule", "add") if !text.is_empty() => {}
            ("rule", "remove") if !old.is_empty() => {}
            ("rule", "replace") if !old.is_empty() && !text.is_empty() => {}
            ("rule", "add" | "remove" | "replace") => return Err("a learning needs text (add), old_text (remove) or both (replace)".into()),
            ("doc", "write" | "append") => {
                if !valid_key(&d.doc) {
                    return Err("a doc proposal needs a doc name (lowercase letters, digits, dashes)".into());
                }
                if d.library.is_none() {
                    return Err("docs live in a library: name one".into());
                }
                if text.is_empty() {
                    return Err("a doc proposal needs text".into());
                }
            }
            (k, a) => return Err(format!("unknown proposal: kind {k:?}, action {a:?} (rule: add/remove/replace; doc: write/append)")),
        }
        if d.kind == "rule" && text.chars().count() > MAX_TEXT {
            return Err(format!("a learning is one short statement, at most {MAX_TEXT} characters"));
        }
        if text.len() > MAX_DOC {
            return Err("that doc text is too long".into());
        }
        if let Some(p) = self.proposals.iter().find(|p| {
            p.status == "pending" && p.project == d.project && p.library == d.library && p.kind == d.kind && p.action == d.action && p.doc == d.doc && norm(&p.text) == norm(&text) && norm(&p.old) == norm(&old)
        }) {
            return Ok(p.clone());
        }
        // an entry that is already there is not worth the user's click
        if d.kind == "rule" && d.action == "add" {
            let present = match (&d.library, &d.project) {
                (Some(l), _) => self.doc(l, "rules"),
                (None, Some(p)) => self.knowledge(p),
                _ => None,
            };
            if present.is_some_and(|t| bullets(&t).iter().any(|b| norm(b) == norm(&text))) {
                return Err("that is already recorded".into());
            }
        }
        if self.pending(None) >= MAX_PENDING {
            return Err(format!("{MAX_PENDING} proposals are waiting for the user: wait for them to be reviewed"));
        }
        let p = Proposal {
            id: format!("p{}", self.next),
            ts: now_ms(),
            status: "pending".into(),
            project: d.project,
            library: d.library,
            kind: d.kind,
            action: d.action,
            section: d.section.trim().to_string(),
            text,
            old,
            doc: d.doc,
            why: one_line(&d.why, 600),
            evidence: d.evidence.into_iter().map(|e| one_line(&e, 300)).filter(|e| !e.is_empty()).take(8).collect(),
            source: d.source,
            decided: None,
        };
        self.next += 1;
        self.append_proposal(&p)?;
        self.proposals.push(p.clone());
        Ok(p)
    }

    /// The user's decision. Approving applies the change (`edited` replaces the text first;
    /// `target` moves a rule: a library's name, or "project" for the project's own knowledge).
    pub fn decide(&mut self, id: &str, approve: bool, edited: Option<&str>, target: Option<&str>) -> Result<Proposal, String> {
        let i = self.proposals.iter().position(|p| p.id == id).ok_or_else(|| format!("no such proposal: {id}"))?;
        if self.proposals[i].status != "pending" {
            return Err(format!("{id} is already {}", self.proposals[i].status));
        }
        let mut p = self.proposals[i].clone();
        if approve {
            if let Some(t) = edited.map(str::trim).filter(|t| !t.is_empty()) {
                p.text = t.to_string();
            }
            if let (Some(t), "rule") = (target, p.kind.as_str()) {
                if t == "project" {
                    if p.project.is_none() {
                        return Err("this proposal has no project to move it to".into());
                    }
                    p.library = None;
                } else if self.has_library(t) {
                    p.library = Some(t.to_string());
                } else {
                    return Err(format!("no library named {t}"));
                }
            }
            self.apply(&p)?;
        }
        p.status = if approve { "approved" } else { "rejected" }.into();
        p.decided = Some(now_ms());
        self.append_proposal(&p)?;
        self.proposals[i] = p.clone();
        Ok(p)
    }

    fn apply(&mut self, p: &Proposal) -> Result<(), String> {
        match p.kind.as_str() {
            "rule" => match (&p.library, &p.project) {
                (Some(l), _) => {
                    let cur = self.doc(l, "rules").unwrap_or_else(|| format!("# {l}: rules\n"));
                    let new = edit_bullets(&cur, &p.action, &p.section, &p.old, &p.text)?;
                    self.save_doc(l, "rules", &new)
                }
                (None, Some(pr)) => {
                    let cur = self.knowledge(pr).ok_or_else(|| format!("{pr} has no knowledge"))?;
                    let new = edit_bullets(&cur, &p.action, &p.section, &p.old, &p.text)?;
                    self.save_knowledge(pr, &new)
                }
                _ => Err("this proposal has no target".into()),
            },
            _ => {
                let lib = p.library.as_deref().ok_or("a doc proposal needs a library")?;
                let cur = self.doc(lib, &p.doc);
                let new = match p.action.as_str() {
                    "append" => {
                        let mut t = cur.unwrap_or_else(|| format!("# {}\n", p.doc));
                        if !t.ends_with('\n') {
                            t.push('\n');
                        }
                        if !p.section.is_empty() {
                            t.push_str(&format!("\n## {}\n\n", p.section));
                        } else {
                            t.push('\n');
                        }
                        t.push_str(p.text.trim());
                        t.push('\n');
                        t
                    }
                    _ => format!("{}\n", p.text.trim_end()),
                };
                self.save_doc(lib, &p.doc, &new)
            }
        }
    }

    // ---- dreaming ----

    pub fn dreamed_until(&self, p: &str) -> u64 {
        self.meta(p).dreamed_until
    }

    /// A quick listing for the UI and tools.
    pub fn summary(&self) -> Value {
        let projects: Vec<Value> = self
            .projects()
            .iter()
            .map(|p| {
                let m = self.meta(p);
                json!({"name": p, "parent": m.parent, "learning": m.learning, "libraries": m.libraries, "dreaming": m.routine.is_some(), "dreamed_until": m.dreamed_until, "pending": self.pending(Some(p))})
            })
            .collect();
        let libraries: Vec<Value> = self
            .libraries()
            .iter()
            .map(|l| {
                let attached: Vec<String> = self.projects().into_iter().filter(|p| self.meta(p).libraries.contains(l)).collect();
                json!({"name": l, "description": self.lib_meta(l).description, "docs": self.docs(l), "attached": attached})
            })
            .collect();
        json!({"projects": projects, "libraries": libraries, "pending": self.pending(None)})
    }
}

fn atomic_write(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("cannot save {}: {e}", path.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot save {}: {e}", path.display()))
}

/// YYYY-MM-DD (UTC) of a unix-ms time.
pub fn ymd(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learn(project: &str, text: &str) -> Draft {
        Draft { project: Some(project.into()), kind: "rule".into(), action: "add".into(), text: text.into(), why: "the user said so".into(), ..Draft::default() }
    }

    fn lib_learn(library: &str, text: &str) -> Draft {
        Draft { library: Some(library.into()), kind: "rule".into(), action: "add".into(), text: text.into(), ..Draft::default() }
    }

    #[test]
    fn names_and_dates() {
        assert_eq!(slug("My Project 2: Next"), "my-project-2-next");
        assert!(valid_key("my-project") && !valid_key("My Project") && !valid_key("../x") && !valid_key(".hidden"));
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(1_797_292_800_000), "2026-12-15");
    }

    #[test]
    fn edits_keep_what_a_person_wrote() {
        let src = "# K\n\nIntro prose stays.\n\n## Topic A\n\n- one\n- two\n\n## Topic B\n\n- keep me\n";
        let a = edit_bullets(src, "add", "Topic A", "", "three").unwrap();
        assert_eq!(a, "# K\n\nIntro prose stays.\n\n## Topic A\n\n- one\n- two\n- three\n\n## Topic B\n\n- keep me\n");
        assert_eq!(edit_bullets(&a, "add", "Topic A", "", "THREE").unwrap(), a, "an entry already there is not added twice");
        let r = edit_bullets(&a, "replace", "", "two", "two, but better").unwrap();
        assert!(r.contains("- two, but better") && !r.contains("- two\n"));
        let d = edit_bullets(&r, "remove", "", "one", "").unwrap();
        assert!(!d.contains("- one") && d.contains("Intro prose stays."));
        assert!(edit_bullets(&d, "remove", "", "gone already", "").is_err());
        let n = edit_bullets(&d, "add", "", "", "no section named").unwrap();
        assert!(n.ends_with("## Lessons\n\n- no section named\n"), "{n}");
        assert!(edit_bullets(&d, "bogus", "", "", "").is_err());
    }

    #[test]
    fn nothing_is_seeded_and_a_project_needs_its_switch_turned_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        assert!(k.projects().is_empty() && k.libraries().is_empty(), "no domain content ships with the console");
        assert_eq!(k.block("alpha"), "");
        let key = k.enable_project("Alpha", None, &[]).unwrap();
        assert_eq!(key, "alpha");
        let b = k.block("alpha");
        assert!(b.contains("learning system") && b.contains("`learn`") && b.contains("`learning_writeup`") && b.contains("## Rules"), "{b}");
        assert!(k.block("other").is_empty());
        // switched off: nothing is injected, the knowledge stays
        k.set_meta("alpha", |m| m.learning = false).unwrap();
        assert_eq!(k.block("alpha"), "");
        assert!(k.knowledge("alpha").is_some());
        k.enable_project("alpha", None, &[]).unwrap();
        assert!(!k.block("alpha").is_empty());
        assert!(k.enable_project("alpha", Some("x"), &[]).is_err(), "an existing project is not remade from a parent");
        assert!(k.enable_project("beta", None, &["nope".into()]).is_err());
    }

    #[test]
    fn libraries_are_user_made_and_attach_to_many_projects() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        let lib = k.create_library("Work Notes", "how we do things at work").unwrap();
        assert_eq!(lib, "work-notes");
        assert!(k.create_library("work notes", "").is_err());
        k.save_doc("work-notes", "deploys", "# Deploys\n\nHow a release goes out. Details follow.\n\n- freeze on Fridays\n").unwrap();
        k.save_doc("work-notes", "rules", "# Work rules\n\n## Rules\n\n- Review before merge\n").unwrap();
        k.enable_project("api", None, &["work-notes".into()]).unwrap();
        k.enable_project("web", None, &["work-notes".into()]).unwrap();
        k.enable_project("solo", None, &[]).unwrap();
        for p in ["api", "web"] {
            let b = k.block(p);
            assert!(b.contains("Library \"work-notes\"") && b.contains("Review before merge") && b.contains("- work-notes/deploys: How a release goes out"), "{b}");
        }
        assert!(!k.block("solo").contains("Review before merge"), "only attached libraries");
        // attach later, detach, and the block follows
        k.set_meta("solo", |m| m.libraries.push("work-notes".into())).unwrap();
        assert!(k.block("solo").contains("Review before merge"));
        k.set_meta("solo", |m| m.libraries.clear()).unwrap();
        assert!(!k.block("solo").contains("Review before merge"));
        let s = k.summary();
        assert_eq!(s["libraries"][0]["attached"], json!(["api", "web"]));
    }

    #[test]
    fn the_block_is_cached_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        k.create_library("lib", "").unwrap();
        k.enable_project("big", None, &["lib".into()]).unwrap();
        let v = k.version();
        let a = k.block("big");
        assert_eq!(k.block("big"), a);
        assert_eq!(k.version(), v);
        let mut text = k.knowledge("big").unwrap();
        let mut rules = k.doc("lib", "rules").unwrap();
        for i in 0..400 {
            text.push_str(&format!("- entry number {i} with some words to take up room\n"));
            rules.push_str(&format!("- library rule {i} with some words to take up room\n"));
        }
        k.save_knowledge("big", &text).unwrap();
        k.save_doc("lib", "rules", &rules).unwrap();
        for i in 0..60 {
            k.save_doc("lib", &format!("doc-{i}"), &format!("# Doc {i}\n\nSummary of doc number {i} that goes on a while.\n")).unwrap();
        }
        let b = k.block("big");
        assert_ne!(a, b);
        assert!(b.contains("(more in knowledge_read)") && b.contains("(more in library_doc lib rules)") && b.contains("(more: library_doc"));
        assert!(b.len() < PROJECT_BYTES + LIBS_RULES_TOTAL + INDEX_BYTES + 2500, "{}", b.len());
    }

    #[test]
    fn hand_edits_are_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        k.enable_project("g", None, &[]).unwrap();
        let before = k.block("g");
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.path().join("knowledge/projects/g/knowledge.md"), "# K\n\n## Rules\n\n- be kind\n").unwrap();
        assert!(!k.refresh() || k.block("g") != before, "the stat is rate limited");
        k.checked = Instant::now() - Duration::from_secs(10);
        k.refresh();
        assert!(k.block("g").contains("be kind"));
    }

    #[test]
    fn merge_keeps_canon_pending_edits_and_shared_libraries_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        for lib in ["shared", "manual"] {
            k.create_library(lib, "").unwrap();
        }
        k.enable_project("alpha", None, &["shared".into(), "manual".into()]).unwrap();
        k.enable_project("beta", None, &["shared".into()]).unwrap();
        k.save_knowledge("alpha", "Original notes").unwrap();
        k.save_knowledge("beta", "Existing notes").unwrap();
        k.propose(learn("alpha", "Pending edit")).unwrap();
        assert!(k.merge_projects("alpha", "beta", || Err("write failed".into())).is_err());
        let mut k = Knowledge::open(dir.path());
        assert_eq!(k.knowledge("alpha").unwrap().trim(), "Original notes");
        assert_eq!(k.knowledge("beta").unwrap().trim(), "Existing notes");
        assert_eq!(k.pending(Some("alpha")), 1);
        k.merge_projects("alpha", "beta", || Ok(())).unwrap();
        let k = Knowledge::open(dir.path());
        assert!(!k.has_project("alpha"));
        let text = k.knowledge("beta").unwrap();
        assert!(text.contains("Original notes") && text.contains("Existing notes"));
        assert_eq!(k.pending(Some("alpha")), 0);
        assert_eq!(k.pending(Some("beta")), 1);
        assert_eq!(k.meta("beta").libraries, ["manual", "shared"]);
    }

    #[test]
    fn proposals_apply_only_when_approved() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        k.enable_project("g", None, &[]).unwrap();
        k.create_library("shared", "").unwrap();
        assert!(k.propose(learn("nope", "x")).is_err());
        assert!(k.propose(learn("g", "")).is_err());
        assert!(k.propose(Draft { kind: "rule".into(), action: "add".into(), text: "x".into(), ..Draft::default() }).is_err(), "a proposal needs a target");
        let p = k.propose(learn("g", "Run the linter before committing")).unwrap();
        assert_eq!(p.id, "p1");
        assert_eq!(k.propose(learn("g", "run the  linter before committing")).unwrap().id, "p1", "the same one pending is not filed twice");
        assert!(!k.knowledge("g").unwrap().contains("linter"), "nothing applied yet");
        assert_eq!(k.pending(Some("g")), 1);
        let v = k.version();
        let done = k.decide("p1", true, None, None).unwrap();
        assert_eq!(done.status, "approved");
        assert!(k.knowledge("g").unwrap().contains("- Run the linter before committing") && k.version() > v);
        assert!(k.block("g").contains("Run the linter before committing"));
        assert!(k.decide("p1", true, None, None).is_err(), "decided once");
        assert!(k.propose(learn("g", "Run the linter before committing")).is_err(), "already recorded");
        // reject changes nothing; an edited approval and a move to a library
        let p2 = k.propose(learn("g", "Ship on Fridays")).unwrap();
        k.decide(&p2.id, false, None, None).unwrap();
        assert!(!k.knowledge("g").unwrap().contains("Fridays"));
        let p3 = k.propose(learn("g", "Keep functions small")).unwrap();
        let moved = k.decide(&p3.id, true, Some("Keep functions short"), Some("shared")).unwrap();
        assert_eq!(moved.library.as_deref(), Some("shared"));
        assert!(k.doc("shared", "rules").unwrap().contains("Keep functions short") && !k.knowledge("g").unwrap().contains("short"));
        // a library the project attaches reaches it
        k.set_meta("g", |m| m.libraries.push("shared".into())).unwrap();
        assert!(k.block("g").contains("Keep functions short"));
        assert!(k.proposals(Some("g"), 10).iter().any(|x| x.id == p3.id), "a proposal for an attached library is listed under the project");
        let p4 = k.propose(learn("g", "Name branches after tickets")).unwrap();
        assert!(k.decide(&p4.id, true, None, Some("nolib")).is_err());
        // a restart keeps the decisions and the counter
        let mut k2 = Knowledge::open(dir.path());
        assert_eq!(k2.proposal("p1").unwrap().status, "approved");
        assert_eq!(k2.proposal(&p2.id).unwrap().status, "rejected");
        assert_eq!(k2.propose(lib_learn("shared", "another")).unwrap().id, "p5");
        // removing an entry that is gone fails the approval, leaving it pending
        let r = k2.propose(Draft { old: "not there".into(), action: "remove".into(), ..learn("g", "") }).unwrap();
        assert!(k2.decide(&r.id, true, None, None).is_err());
        assert_eq!(k2.proposal(&r.id).unwrap().status, "pending");
    }

    #[test]
    fn library_docs_keep_history_and_need_a_library() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        k.create_library("lib", "").unwrap();
        k.save_doc("lib", "ops", "# Ops\n\nHow we operate.\n").unwrap();
        let bad = Draft { project: Some("g".into()), kind: "doc".into(), action: "write".into(), doc: "ops".into(), text: "x".into(), ..Draft::default() };
        assert!(k.propose(bad).is_err(), "a doc lives in a library");
        let d = Draft { library: Some("lib".into()), kind: "doc".into(), action: "append".into(), doc: "ops".into(), section: "On call".into(), text: "Page the owner first.\nSee runbook.md (commit abc123).".into(), why: "incident review".into(), ..Draft::default() };
        let p = k.propose(d).unwrap();
        k.decide(&p.id, true, None, None).unwrap();
        let t = k.doc("lib", "ops").unwrap();
        assert!(t.contains("## On call") && t.contains("runbook.md"), "{t}");
        assert_eq!(std::fs::read_dir(dir.path().join("knowledge/libraries/lib/.history")).unwrap().count(), 1, "the text it replaced is kept");
        assert!(k.docs("lib").iter().all(|d| !d.name.starts_with('.') && d.name != "rules"));
    }

    #[test]
    fn a_new_project_from_a_parent_inherits_its_knowledge_and_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        k.create_library("one", "").unwrap();
        k.create_library("two", "").unwrap();
        k.enable_project("v1", None, &["one".into()]).unwrap();
        let p = k.propose(learn("v1", "Settings live in one file")).unwrap();
        k.decide(&p.id, true, None, None).unwrap();
        assert!(k.enable_project("v2", Some("nope"), &[]).is_err());
        let s = k.enable_project("V2", Some("V1"), &["two".into()]).unwrap();
        assert_eq!(s, "v2");
        let c = k.knowledge(&s).unwrap();
        assert!(c.starts_with("# Knowledge: v2") && c.contains("Started from v1") && c.contains("Settings live in one file"), "{c}");
        let m = k.meta(&s);
        assert_eq!(m.parent.as_deref(), Some("v1"));
        assert_eq!(m.libraries, vec!["one".to_string(), "two".to_string()], "the parent's libraries plus the extra one");
        assert!(k.block(&s).contains("started from \"v1\""));
        // the new project diverges without touching its parent
        let q = k.propose(Draft { old: "Settings live in one file".into(), action: "remove".into(), ..learn(&s, "") }).unwrap();
        k.decide(&q.id, true, None, None).unwrap();
        assert!(!k.knowledge(&s).unwrap().contains("one file") && k.knowledge("v1").unwrap().contains("one file"));
    }

    #[test]
    fn the_pending_list_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        k.create_library("lib", "").unwrap();
        for i in 0..MAX_PENDING {
            k.propose(lib_learn("lib", &format!("rule {i}"))).unwrap();
        }
        let e = k.propose(lib_learn("lib", "one too many")).unwrap_err();
        assert!(e.contains("waiting for the user"), "{e}");
    }

    #[test]
    fn writeups_are_wanted_only_where_the_system_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = Knowledge::open(dir.path());
        assert!(!k.wants_writeup("g"));
        k.enable_project("g", None, &[]).unwrap();
        assert!(k.wants_writeup("g"));
        k.set_meta("g", |m| m.writeup = false).unwrap();
        assert!(!k.wants_writeup("g"));
        k.set_meta("g", |m| m.writeup = true).unwrap();
        k.set_meta("g", |m| m.learning = false).unwrap();
        assert!(!k.wants_writeup("g"));
    }
}
