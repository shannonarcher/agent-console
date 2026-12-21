//! Typed memory facts shared across harnesses: state/memory/facts.jsonl plus a derived
//! SQLite FTS5 index (state/memory/facts.sqlite).
//!
//! A fact is one short statement with a type ("user_profile", "behavior", "person",
//! "workstream", "note") and a scope: "user" (every agent sees it) or "agent:<id>" (one
//! agent's own). The jsonl is the source of truth and is append-only: a "put" record adds or
//! replaces a fact by id, a "forget" record removes one. The live set is held in memory (a
//! person's facts are hundreds to a few thousand short lines); search goes to FTS5. The index
//! remembers how many bytes of the jsonl it covers and is rebuilt on open when that differs,
//! so a hand-edited or appended file (an import) is picked up at the next start.
//!
//! Importing later (e.g. a Grok Bot export): with the host stopped, append one line per fact
//! to facts.jsonl: {"op":"put","fact":{"id":"g1","kind":"behavior","scope":"user","text":"...",
//! "source":{"agent":"","engine":"grok-bot"},"created":<unix ms>}}. Ids only need to be unique;
//! the index rebuilds on the next start. No importer is built yet.
//!
//! The context block an agent gets (context_block) is cached per (scopes, project, lean)
//! and invalidated by a version counter, so building a session's prompt or checking for a
//! memory change on every message never scans the facts.
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::protocol::now_ms;

pub const KINDS: [&str; 5] = ["user_profile", "behavior", "person", "workstream", "note"];
/// Max characters of one fact.
pub const MAX_TEXT: usize = 1000;
/// The context block's budget in bytes.
pub const BLOCK_BYTES: usize = 2048;
/// Characters of one fact shown in the context block.
const BLOCK_FACT_CHARS: usize = 240;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Source {
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub engine: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Fact {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub text: String,
    #[serde(default)]
    pub source: Source,
    pub created: u64,
    #[serde(default)]
    pub updated: u64,
    /// The fact this one replaced (it was forgotten when this one was saved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Record {
    Put {
        fact: Fact,
    },
    Forget {
        id: String,
        #[serde(default)]
        ts: u64,
    },
}

pub fn valid_kind(k: &str) -> bool {
    KINDS.contains(&k)
}

/// "user", or "agent:<id>".
pub fn valid_scope(s: &str) -> bool {
    s == "user" || s.strip_prefix("agent:").is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

fn one_line(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        format!("{}...", one.chars().take(max.saturating_sub(3)).collect::<String>())
    } else {
        one
    }
}

/// The project a folder belongs to: the repo name of a worktree ("<repo>-worktrees/<x>"),
/// else the folder's own name. Lowercase; None for an empty path.
pub fn project_of(cwd: &str) -> Option<String> {
    let parts: Vec<&str> = cwd.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    for (i, p) in parts.iter().enumerate().rev() {
        if let Some(repo) = p.strip_suffix("-worktrees") {
            if i + 1 < parts.len() && !repo.is_empty() {
                return Some(repo.to_lowercase());
            }
        }
    }
    parts.last().map(|p| p.to_lowercase()).filter(|p| p.len() >= 3 && !p.ends_with(':'))
}

pub struct Facts {
    path: PathBuf,
    live: BTreeMap<String, Fact>,
    next: u64,
    conn: Option<Connection>,
    log_bytes: u64,
    version: u64,
    cache: Mutex<HashMap<String, (u64, String)>>,
}

impl Facts {
    /// Loads the facts and opens (or rebuilds) the index. Never fails: without SQLite,
    /// recall falls back to a substring match over the live set.
    pub fn open(state_dir: &Path) -> Facts {
        let dir = state_dir.join("memory");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("facts.jsonl");
        let mut live = BTreeMap::new();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<Record>(line) {
                Ok(Record::Put { fact }) => {
                    live.insert(fact.id.clone(), fact);
                }
                Ok(Record::Forget { id, .. }) => {
                    live.remove(&id);
                }
                Err(e) => tracing::warn!("facts.jsonl: skipping a bad line: {e}"),
            }
        }
        let next = live.keys().filter_map(|k| k.strip_prefix('f')?.parse::<u64>().ok()).max().unwrap_or(0) + 1;
        let log_bytes = text.len() as u64;
        let conn = match Connection::open(dir.join("facts.sqlite")) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::error!("cannot open the facts index: {e}");
                None
            }
        };
        let mut f = Facts { path, live, next, conn, log_bytes, version: 1, cache: Mutex::new(HashMap::new()) };
        f.ensure_index();
        f
    }

    fn ensure_index(&mut self) {
        let Some(c) = self.conn.as_ref() else { return };
        let ok = c
            .execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
                 CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v TEXT);
                 CREATE VIRTUAL TABLE IF NOT EXISTS facts_fts USING fts5(id UNINDEXED, kind UNINDEXED, scope UNINDEXED, text, tokenize='unicode61');",
            )
            .is_ok();
        if !ok {
            self.conn = None;
            return;
        }
        let covered: Option<u64> = c.query_row("SELECT v FROM meta WHERE k='log_bytes'", [], |r| r.get::<_, String>(0)).ok().and_then(|v| v.parse().ok());
        if covered != Some(self.log_bytes) {
            self.rebuild();
        }
    }

    /// Rebuilds the index from the live set.
    fn rebuild(&mut self) {
        let Some(c) = self.conn.as_mut() else { return };
        let res = (|| -> rusqlite::Result<()> {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM facts_fts", [])?;
            {
                let mut st = tx.prepare("INSERT INTO facts_fts(id, kind, scope, text) VALUES (?1, ?2, ?3, ?4)")?;
                for f in self.live.values() {
                    st.execute(params![f.id, f.kind, f.scope, f.text])?;
                }
            }
            tx.execute("INSERT OR REPLACE INTO meta(k, v) VALUES ('log_bytes', ?1)", params![self.log_bytes.to_string()])?;
            tx.commit()
        })();
        if let Err(e) = res {
            tracing::error!("facts index rebuild failed: {e}");
        }
    }

    fn append(&mut self, rec: &Record) -> Result<(), String> {
        let line = serde_json::to_string(rec).map_err(|e| e.to_string())? + "\n";
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).map_err(|e| format!("cannot save the fact: {e}"))?;
        f.write_all(line.as_bytes()).map_err(|e| format!("cannot save the fact: {e}"))?;
        self.log_bytes += line.len() as u64;
        self.version += 1;
        Ok(())
    }

    fn index_put(&self, f: &Fact) {
        let Some(c) = self.conn.as_ref() else { return };
        let _ = c.execute("DELETE FROM facts_fts WHERE id = ?1", params![f.id]);
        let _ = c.execute("INSERT INTO facts_fts(id, kind, scope, text) VALUES (?1, ?2, ?3, ?4)", params![f.id, f.kind, f.scope, f.text]);
        let _ = c.execute("INSERT OR REPLACE INTO meta(k, v) VALUES ('log_bytes', ?1)", params![self.log_bytes.to_string()]);
    }

    fn index_forget(&self, id: &str) {
        let Some(c) = self.conn.as_ref() else { return };
        let _ = c.execute("DELETE FROM facts_fts WHERE id = ?1", params![id]);
        let _ = c.execute("INSERT OR REPLACE INTO meta(k, v) VALUES ('log_bytes', ?1)", params![self.log_bytes.to_string()]);
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len(&self) -> usize {
        self.live.len()
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Fact> {
        self.live.get(id)
    }

    /// Saves a new fact (or, with "id", replaces that fact's text, kind and scope). An identical
    /// fact (same kind, scope and text) already saved is returned instead of a duplicate.
    /// "supersedes" forgets that fact in the same step.
    pub fn remember(&mut self, id: Option<&str>, kind: &str, scope: &str, text: &str, source: Source, supersedes: Option<&str>) -> Result<Fact, String> {
        if !valid_kind(kind) {
            return Err(format!("type must be one of {}", KINDS.join(", ")));
        }
        if !valid_scope(scope) {
            return Err("scope must be user or agent:<id>".into());
        }
        let text = text.trim();
        if text.is_empty() {
            return Err("text is empty".into());
        }
        if text.chars().count() > MAX_TEXT {
            return Err(format!("a fact is at most {MAX_TEXT} characters; save one short statement per fact"));
        }
        if id.is_none() {
            if let Some(f) = self.live.values().find(|f| f.kind == kind && f.scope == scope && f.text == text) {
                return Ok(f.clone());
            }
        }
        let now = now_ms();
        let fact = match id {
            Some(i) => {
                let old = self.live.get(i).ok_or_else(|| format!("no such fact: {i}"))?;
                Fact { kind: kind.into(), scope: scope.into(), text: text.into(), updated: now, ..old.clone() }
            }
            None => {
                let f = Fact {
                    id: format!("f{}", self.next),
                    kind: kind.into(),
                    scope: scope.into(),
                    text: text.into(),
                    source,
                    created: now,
                    updated: now,
                    supersedes: supersedes.map(String::from),
                };
                self.next += 1;
                f
            }
        };
        self.append(&Record::Put { fact: fact.clone() })?;
        self.live.insert(fact.id.clone(), fact.clone());
        self.index_put(&fact);
        if let Some(old) = supersedes.filter(|o| *o != fact.id) {
            if self.live.contains_key(old) {
                self.forget(old)?;
            }
        }
        Ok(fact)
    }

    pub fn forget(&mut self, id: &str) -> Result<Fact, String> {
        let f = self.live.get(id).cloned().ok_or_else(|| format!("no such fact: {id}"))?;
        self.append(&Record::Forget { id: id.into(), ts: now_ms() })?;
        self.live.remove(id);
        self.index_forget(id);
        Ok(f)
    }

    /// Facts in "scopes" (and of "kind"), newest first.
    pub fn list(&self, scopes: &[String], kind: Option<&str>, limit: usize) -> Vec<Fact> {
        let mut v: Vec<&Fact> = self.live.values().filter(|f| scopes.contains(&f.scope) && kind.is_none_or(|k| f.kind == k)).collect();
        v.sort_by_key(|f| std::cmp::Reverse((f.updated.max(f.created), f.id.len(), f.id.clone())));
        v.into_iter().take(limit).cloned().collect()
    }

    /// Full-text search (FTS5, best match first) within "scopes". An empty query lists.
    pub fn recall(&self, query: &str, scopes: &[String], kind: Option<&str>, limit: usize) -> Vec<Fact> {
        let Some(q) = crate::history::fts_query(query) else { return self.list(scopes, kind, limit) };
        if let Some(c) = self.conn.as_ref() {
            let res = (|| -> rusqlite::Result<Vec<String>> {
                let mut st = c.prepare_cached("SELECT id, scope, kind FROM facts_fts WHERE facts_fts MATCH ?1 ORDER BY bm25(facts_fts) LIMIT 500")?;
                let rows = st.query_map(params![q], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
                let mut out = vec![];
                for row in rows {
                    let (id, scope, k) = row?;
                    if scopes.contains(&scope) && kind.is_none_or(|x| x == k) {
                        out.push(id);
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
                Ok(out)
            })();
            if let Ok(ids) = res {
                return ids.iter().filter_map(|i| self.live.get(i).cloned()).collect();
            }
        }
        // no index: every word as a case-insensitive substring
        let words: Vec<String> = query.split_whitespace().map(|w| w.trim_matches('"').to_lowercase()).filter(|w| !w.is_empty()).collect();
        self.list(scopes, kind, usize::MAX)
            .into_iter()
            .filter(|f| {
                let t = f.text.to_lowercase();
                words.iter().all(|w| t.contains(w))
            })
            .take(limit)
            .collect()
    }

    /// The memory facts block for a session prompt, at most BLOCK_BYTES: behaviors and the
    /// user's profile first, then workstreams (the agent's own project first), people and
    /// notes. "lean" (coding children): behaviors only. Empty when there is nothing to show.
    pub fn context_block(&self, scopes: &[String], project: Option<&str>, lean: bool) -> String {
        let key = format!("{}|{}|{}", scopes.join(","), project.unwrap_or(""), lean);
        if let Ok(c) = self.cache.lock() {
            if let Some((v, s)) = c.get(&key) {
                if *v == self.version {
                    return s.clone();
                }
            }
        }
        let s = self.build_block(scopes, project, lean);
        if let Ok(mut c) = self.cache.lock() {
            if c.len() > 256 {
                c.clear();
            }
            c.insert(key, (self.version, s.clone()));
        }
        s
    }

    fn build_block(&self, scopes: &[String], project: Option<&str>, lean: bool) -> String {
        let all = self.list(scopes, None, usize::MAX);
        if all.is_empty() {
            return String::new();
        }
        let groups: &[(&str, &str)] = if lean {
            &[("behavior", "Behavior rules")]
        } else {
            &[("behavior", "Behavior rules"), ("user_profile", "About the user"), ("workstream", "Workstreams"), ("person", "People"), ("note", "Notes")]
        };
        let shown_total = all.iter().filter(|f| groups.iter().any(|(k, _)| *k == f.kind)).count();
        if shown_total == 0 {
            return String::new();
        }
        let mut out = format!(
            "Memory facts ({} saved, shared by every harness; memory_recall searches them, memory_remember saves one, memory_forget drops a stale one):",
            all.len()
        );
        let mut shown = 0usize;
        let budget = BLOCK_BYTES.saturating_sub(40);
        'groups: for (kind, label) in groups {
            let mut items: Vec<&Fact> = all.iter().filter(|f| f.kind == *kind).collect();
            if items.is_empty() {
                continue;
            }
            if *kind == "workstream" {
                if let Some(p) = project.filter(|p| !p.is_empty()) {
                    items.sort_by_key(|f| !f.text.to_lowercase().contains(p));
                }
            }
            let title = format!("\n{label}:");
            if out.len() + title.len() > budget {
                break;
            }
            out.push_str(&title);
            for f in items {
                let scope = if f.scope == "user" { "" } else { " (yours)" };
                let line = format!("\n- [{}]{scope} {}", f.id, one_line(&f.text, BLOCK_FACT_CHARS));
                if out.len() + line.len() > budget {
                    break 'groups;
                }
                out.push_str(&line);
                shown += 1;
            }
        }
        if shown < shown_total {
            out.push_str(&format!("\n(+{} more: memory_recall)", shown_total - shown));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> Vec<String> {
        vec!["user".into()]
    }

    #[test]
    fn remember_recall_forget_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = Facts::open(dir.path());
        let a = f.remember(None, "behavior", "user", "Use bun instead of npx", Source::default(), None).unwrap();
        assert_eq!(a.id, "f1");
        let same = f.remember(None, "behavior", "user", "Use bun instead of npx", Source::default(), None).unwrap();
        assert_eq!(same.id, "f1", "no duplicate");
        let b = f.remember(None, "workstream", "agent:a2", "Demo Game is a Rust Macroquad game", Source { agent: "a2".into(), engine: "codex".into() }, None).unwrap();
        assert!(f.remember(None, "nope", "user", "x", Source::default(), None).is_err());
        assert!(f.remember(None, "note", "team", "x", Source::default(), None).is_err());
        assert!(f.remember(None, "note", "user", &"x".repeat(MAX_TEXT + 1), Source::default(), None).is_err());
        assert!(f.remember(Some("f99"), "note", "user", "x", Source::default(), None).is_err());
        // scope filtering
        assert_eq!(f.recall("bun", &user(), None, 10).len(), 1);
        assert!(f.recall("macroquad", &user(), None, 10).is_empty(), "another agent's fact is not visible");
        let both = vec!["user".to_string(), "agent:a2".to_string()];
        assert_eq!(f.recall("macro", &both, None, 10)[0].id, b.id, "prefix match on the last word");
        assert_eq!(f.recall("", &both, Some("behavior"), 10).len(), 1);
        // edit in place
        let e = f.remember(Some(&b.id), "workstream", "agent:a2", "Demo Game is a Rust Macroquad survival game", Source::default(), None).unwrap();
        assert_eq!(e.id, b.id);
        assert_eq!(f.recall("survival", &both, None, 10).len(), 1);
        // supersede and forget
        let c = f.remember(None, "behavior", "user", "Use bun, never npx or npm", Source::default(), Some(&a.id)).unwrap();
        assert!(f.get(&a.id).is_none() && f.get(&c.id).is_some());
        assert!(f.recall("instead", &user(), None, 10).is_empty(), "a superseded fact leaves the index");
        f.forget(&b.id).unwrap();
        assert!(f.forget(&b.id).is_err());
        // restart: the jsonl replays, the index is current
        let f2 = Facts::open(dir.path());
        assert_eq!(f2.len(), 1);
        assert_eq!(f2.recall("npm", &user(), None, 5)[0].id, c.id);
        assert_eq!(f2.next, 4, "ids keep counting");
    }

    #[test]
    fn index_rebuilds_after_an_outside_append() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut f = Facts::open(dir.path());
            f.remember(None, "person", "user", "Morgan leads the design team", Source::default(), None).unwrap();
        }
        // an import appended while the host was stopped
        let line = r#"{"op":"put","fact":{"id":"g1","kind":"behavior","scope":"user","text":"Prefers essay voice in blog posts","source":{"agent":"","engine":"grok-bot"},"created":1}}"#;
        let p = dir.path().join("memory").join("facts.jsonl");
        let mut s = std::fs::read_to_string(&p).unwrap();
        s.push_str(line);
        s.push('\n');
        std::fs::write(&p, s).unwrap();
        let f = Facts::open(dir.path());
        assert_eq!(f.recall("essay", &user(), None, 5)[0].id, "g1");
        assert_eq!(f.recall("morgan", &user(), None, 5).len(), 1);
    }

    #[test]
    fn context_block_is_small_ordered_and_cached() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = Facts::open(dir.path());
        assert_eq!(f.context_block(&user(), None, false), "");
        f.remember(None, "workstream", "user", "Map Quiz is a geography trivia game", Source::default(), None).unwrap();
        f.remember(None, "workstream", "user", "sample-game builds Demo Game", Source::default(), None).unwrap();
        f.remember(None, "behavior", "user", "Never push to main", Source::default(), None).unwrap();
        f.remember(None, "user_profile", "user", "Lives in Example City", Source::default(), None).unwrap();
        let b = f.context_block(&user(), Some("sample-game"), false);
        let rules = b.find("Behavior rules").unwrap();
        let about = b.find("About the user").unwrap();
        let ws = b.find("Workstreams").unwrap();
        assert!(rules < about && about < ws, "{b}");
        assert!(b.find("sample-game builds").unwrap() < b.find("Map Quiz").unwrap(), "own project first");
        let lean = f.context_block(&user(), None, true);
        assert!(lean.contains("Never push") && !lean.contains("Example City"));
        // the budget holds with many facts
        for i in 0..200 {
            f.remember(None, "note", "user", &format!("note number {i} {}", "word ".repeat(30)), Source::default(), None).unwrap();
        }
        let big = f.context_block(&user(), None, false);
        assert!(big.len() <= BLOCK_BYTES, "{}", big.len());
        assert!(big.contains("more: memory_recall"));
        // cached until a change
        let v = f.version();
        assert_eq!(f.context_block(&user(), None, false), big);
        assert_eq!(f.version(), v);
        f.remember(None, "behavior", "user", "Performance is key", Source::default(), None).unwrap();
        assert_ne!(f.context_block(&user(), None, false), big);
    }

    #[test]
    fn project_names() {
        assert_eq!(project_of(r"C:\Users\tester\projects\sample-game").as_deref(), Some("sample-game"));
        assert_eq!(project_of(r"C:\Users\tester\projects\sample-game-worktrees\a12-fix").as_deref(), Some("sample-game"));
        assert_eq!(project_of("/home/x/agent-console").as_deref(), Some("agent-console"));
        assert_eq!(project_of(""), None);
    }
}
