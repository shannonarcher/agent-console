//! The history index: SQLite FTS5 over every transcript, in `state/history.sqlite`.
//!
//! The jsonl files stay the source of truth; this is a derived index. One writer thread
//! owns the connection and works through a FIFO of jobs, so an event put before a
//! search is always visible to it ("append, then immediately search, sees the event"),
//! and the actor never waits for SQLite: it hands the event over after writing the
//! jsonl and goes on streaming.
//!
//! On startup every transcript (live and `archived/`) whose fingerprint (size, mtime and a
//! hash of its last 4 KB) differs from what was indexed is queued for a rebuild from its
//! jsonl, so a file rewritten to the same size is caught too. Rebuilds run when the
//! thread is idle; a search first rebuilds the agents it covers, so it never waits for
//! the whole corpus. Fingerprints of files that took new events are refreshed whenever
//! the queue runs dry (not per event): a host that dies before that rebuilds the file.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rusqlite::{params, params_from_iter, Connection};
use serde_json::{json, Value};

use crate::store::read_events;

/// Max bytes of text indexed per event.
const MAX_TEXT: usize = 8 * 1024;

pub type Reply = Box<dyn FnOnce(Result<Value, String>) + Send>;

pub struct SearchReq {
    pub nodes: Vec<String>,
    pub query: String,
    pub limit: usize,
    /// Exclusive bounds; values above 10^11 are timestamps (ms), smaller ones seqs.
    pub after: Option<u64>,
    pub before: Option<u64>,
}

enum Job {
    Put { node: String, ev: Value },
    Archive { node: String },
    Search { req: SearchReq, reply: Reply },
    /// Tests: answered once every job before it is done.
    Barrier(mpsc::Sender<()>),
}

#[derive(Clone)]
pub struct History {
    tx: mpsc::Sender<Job>,
}

impl History {
    /// Opens (or creates) the index and starts its thread. Never fails: if SQLite cannot
    /// be opened at all, searches answer with that error and puts are dropped.
    pub fn open(state_dir: &Path) -> History {
        let (tx, rx) = mpsc::channel();
        let dir = state_dir.to_path_buf();
        std::thread::Builder::new()
            .name("history-index".into())
            .spawn(move || run(dir, rx))
            .expect("history thread");
        History { tx }
    }

    pub fn put(&self, node: &str, ev: &Value) {
        let _ = self.tx.send(Job::Put { node: node.to_string(), ev: ev.clone() });
    }

    /// The agent was removed; its jsonl now lives under `archived/`.
    pub fn archive(&self, node: &str) {
        let _ = self.tx.send(Job::Archive { node: node.to_string() });
    }

    pub fn search(&self, req: SearchReq, reply: Reply) {
        if let Err(mpsc::SendError(Job::Search { reply, .. })) = self.tx.send(Job::Search { req, reply }) {
            reply(Err("the history index is not running".into()));
        }
    }

    /// Blocks until every job sent before it is processed.
    pub fn barrier(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Job::Barrier(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}

/// The text worth searching in one transcript event, or None (status lines, stops, ...).
pub fn index_text(ev: &Value) -> Option<String> {
    let kind = ev.get("kind").and_then(|k| k.as_str())?;
    let s = |k: &str| ev.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let text = match kind {
        "user" | "text" | "thinking" | "error" | "compaction" => s("text"),
        "tool_call" => {
            let input = ev.get("input").map(|v| v.to_string()).unwrap_or_default();
            format!("{} {}\n{}\n{}", s("name"), s("title"), input, s("output"))
        }
        "approval" => format!("{} {}", s("name"), s("title")),
        "question" => {
            let mut t = ev.get("questions").map(|q| q.to_string()).unwrap_or_default();
            if let Some(a) = ev.get("answers") {
                t.push('\n');
                t.push_str(&a.to_string());
            }
            t
        }
        "subagent" => s("title"),
        "child_report" => format!("{}
{}", s("title"), s("text")),
        "routine_report" => format!("{}
{}", s("name"), s("text")),
        _ => return None,
    };
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(clip(text, MAX_TEXT))
}

fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let cut = s.char_indices().map(|(i, _)| i).take_while(|&i| i <= max).last().unwrap_or(0);
    s[..cut].to_string()
}

/// Turns what a person types into an FTS5 query: quoted phrases stay phrases, other words
/// become quoted terms (all must match), and the last word matches as a prefix.
pub fn fts_query(q: &str) -> Option<String> {
    let mut parts: Vec<String> = vec![];
    for (i, chunk) in q.split('"').enumerate() {
        if i % 2 == 1 {
            let words: Vec<&str> = chunk.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
            if !words.is_empty() {
                parts.push(format!("\"{}\"", words.join(" ")));
            }
        } else {
            for w in chunk.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()) {
                parts.push(format!("\"{w}\""));
            }
        }
    }
    let last_is_word = !q.trim_end().ends_with('"');
    if last_is_word {
        if let Some(l) = parts.last_mut() {
            l.push('*');
        }
    }
    if parts.is_empty() { None } else { Some(parts.join(" ")) }
}

struct Index {
    conn: Connection,
    dir: PathBuf,
    /// node -> (jsonl path, archived): transcripts to rebuild before they are searched.
    stale: BTreeMap<String, (PathBuf, bool)>,
    /// Live transcripts that took events since their fingerprint was last stored.
    dirty: BTreeSet<String>,
}

/// What the index remembers about a jsonl file to tell whether it changed while the
/// index was not looking: size, mtime (ns) and an FNV-1a hash of the last 4 KB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fingerprint {
    pub bytes: i64,
    pub mtime: i64,
    pub tail: i64,
}

const TAIL_BYTES: u64 = 4096;

pub fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let mut f = std::fs::File::open(path).ok()?;
    let meta = f.metadata().ok()?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i64).unwrap_or(0);
    let len = meta.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES))).ok()?;
    let mut buf = Vec::with_capacity(TAIL_BYTES as usize);
    f.take(TAIL_BYTES).read_to_end(&mut buf).ok()?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in buf {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    Some(Fingerprint { bytes: len as i64, mtime, tail: h as i64 })
}

fn schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS events(
             id INTEGER PRIMARY KEY,
             node TEXT NOT NULL,
             seq INTEGER NOT NULL,
             ts INTEGER NOT NULL,
             kind TEXT NOT NULL,
             text TEXT NOT NULL,
             archived INTEGER NOT NULL DEFAULT 0,
             UNIQUE(node, seq));
         CREATE INDEX IF NOT EXISTS events_ts ON events(ts);
         CREATE VIRTUAL TABLE IF NOT EXISTS events_fts USING fts5(
             text, content='events', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
         CREATE TRIGGER IF NOT EXISTS events_ai AFTER INSERT ON events BEGIN
             INSERT INTO events_fts(rowid, text) VALUES (new.id, new.text);
         END;
         CREATE TRIGGER IF NOT EXISTS events_ad AFTER DELETE ON events BEGIN
             INSERT INTO events_fts(events_fts, rowid, text) VALUES ('delete', old.id, old.text);
         END;
         CREATE TRIGGER IF NOT EXISTS events_au AFTER UPDATE OF text ON events BEGIN
             INSERT INTO events_fts(events_fts, rowid, text) VALUES ('delete', old.id, old.text);
             INSERT INTO events_fts(rowid, text) VALUES (new.id, new.text);
         END;
         CREATE TABLE IF NOT EXISTS files(node TEXT PRIMARY KEY, bytes INTEGER NOT NULL, archived INTEGER NOT NULL DEFAULT 0,
             mtime INTEGER NOT NULL DEFAULT 0, tail INTEGER NOT NULL DEFAULT 0);",
    )?;
    // An index from before fingerprints: its rows read as changed and are rebuilt once.
    let has_mtime = conn.prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'mtime'")?.exists([])?;
    if !has_mtime {
        conn.execute_batch(
            "ALTER TABLE files ADD COLUMN mtime INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE files ADD COLUMN tail INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    // Version 1 indexes child and routine reports: forget the fingerprints so every
    // transcript is read again once.
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v < 1 {
        conn.execute_batch("DELETE FROM files; PRAGMA user_version = 1;")?;
    }
    Ok(())
}

fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    let ok: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if ok != "ok" {
        return Err(rusqlite::Error::InvalidQuery);
    }
    schema(&conn)?;
    Ok(conn)
}

fn run(dir: PathBuf, rx: mpsc::Receiver<Job>) {
    let path = dir.join("history.sqlite");
    let conn = match open_db(&path) {
        Ok(c) => c,
        Err(e) => {
            // Corrupt or from an incompatible version: it is only an index, rebuild it.
            tracing::warn!("history index unusable ({e}); rebuilding {}", path.display());
            for ext in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
            }
            match open_db(&path) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("history index disabled: {e}");
                    for job in rx {
                        match job {
                            Job::Search { reply, .. } => reply(Err(format!("history index unavailable: {e}"))),
                            Job::Barrier(tx) => {
                                let _ = tx.send(());
                            }
                            _ => {}
                        }
                    }
                    return;
                }
            }
        }
    };
    let mut ix = Index { conn, dir, stale: BTreeMap::new(), dirty: BTreeSet::new() };
    ix.find_stale();
    loop {
        let job = match rx.try_recv() {
            Ok(j) => j,
            Err(mpsc::TryRecvError::Disconnected) => return ix.store_fingerprints(),
            Err(mpsc::TryRecvError::Empty) => {
                ix.store_fingerprints();
                if let Some(node) = ix.stale.keys().next().cloned() {
                    ix.rebuild(&node);
                    continue;
                }
                match rx.recv() {
                    Ok(j) => j,
                    Err(_) => return,
                }
            }
        };
        match job {
            Job::Put { node, ev } => ix.put(&node, &ev),
            Job::Archive { node } => ix.archive(&node),
            Job::Search { req, reply } => {
                for n in &req.nodes {
                    if ix.stale.contains_key(n) {
                        ix.rebuild(n);
                    }
                }
                reply(ix.search(&req).map_err(|e| format!("search failed: {e}")));
            }
            Job::Barrier(tx) => {
                ix.store_fingerprints();
                let _ = tx.send(());
            }
        }
    }
}

impl Index {
    /// Queues every transcript whose fingerprint is not what the index last stored.
    fn find_stale(&mut self) {
        let mut seen: BTreeMap<String, Fingerprint> = BTreeMap::new();
        if let Ok(mut st) = self.conn.prepare("SELECT node, bytes, mtime, tail FROM files") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, Fingerprint { bytes: r.get(1)?, mtime: r.get(2)?, tail: r.get(3)? }))) {
                seen.extend(rows.flatten());
            }
        }
        for (sub, archived) in [(self.dir.clone(), false), (self.dir.join("archived"), true)] {
            let Ok(rd) = std::fs::read_dir(&sub) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
                let Some(node) = name.strip_suffix(".jsonl") else { continue };
                if node.contains('.') {
                    continue; // <id>.compactions.jsonl: the summaries are indexed from the transcript
                }
                if seen.get(node).copied() != fingerprint(&p) {
                    self.stale.insert(node.to_string(), (p.clone(), archived));
                }
            }
        }
        if !self.stale.is_empty() {
            tracing::info!("history index: {} transcript(s) to (re)index", self.stale.len());
        }
    }

    fn save_fingerprint(conn: &Connection, node: &str, fp: Fingerprint, archived: bool) -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT INTO files(node, bytes, archived, mtime, tail) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(node) DO UPDATE SET bytes = ?2, archived = ?3, mtime = ?4, tail = ?5",
            params![node, fp.bytes, archived as i64, fp.mtime, fp.tail],
        )
    }

    /// Stores the fingerprints of the live transcripts that took events since the last time.
    fn store_fingerprints(&mut self) {
        if self.dirty.is_empty() {
            return;
        }
        let nodes = std::mem::take(&mut self.dirty);
        let dir = self.dir.clone();
        let r = (|| -> rusqlite::Result<()> {
            let tx = self.conn.transaction()?;
            for node in &nodes {
                if let Some(fp) = fingerprint(&dir.join(format!("{node}.jsonl"))) {
                    Self::save_fingerprint(&tx, node, fp, false)?;
                }
            }
            tx.commit()
        })();
        if let Err(e) = r {
            tracing::error!("history index: could not store fingerprints: {e}");
        }
    }

    /// Re-reads one transcript from its jsonl and replaces its rows.
    fn rebuild(&mut self, node: &str) {
        let Some((path, archived)) = self.stale.remove(node) else { return };
        self.dirty.remove(node);
        // taken before reading, so an append during the read shows up as a change next time
        let fp = fingerprint(&path).unwrap_or_default();
        let events = read_events(&path);
        let r = (|| -> rusqlite::Result<()> {
            let tx = self.conn.transaction()?;
            tx.execute("DELETE FROM events WHERE node = ?1", params![node])?;
            {
                let mut ins = tx.prepare("INSERT OR REPLACE INTO events(node, seq, ts, kind, text, archived) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
                for ev in &events {
                    if let Some(text) = index_text(ev) {
                        ins.execute(params![node, seq(ev), ts(ev), kind(ev), text, archived as i64])?;
                    }
                }
            }
            Self::save_fingerprint(&tx, node, fp, archived)?;
            tx.commit()
        })();
        if let Err(e) = r {
            tracing::error!("history index: could not rebuild {node}: {e}");
        }
    }

    fn put(&mut self, node: &str, ev: &Value) {
        if self.stale.contains_key(node) {
            return; // the rebuild reads it from the jsonl, which already has it
        }
        let r = match index_text(ev) {
            Some(text) => self.conn.execute(
                "INSERT INTO events(node, seq, ts, kind, text) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(node, seq) DO UPDATE SET text = excluded.text, kind = excluded.kind",
                params![node, seq(ev), ts(ev), kind(ev), text],
            ),
            None => self.conn.execute("DELETE FROM events WHERE node = ?1 AND seq = ?2", params![node, seq(ev)]),
        };
        match r {
            Ok(_) => {
                self.dirty.insert(node.to_string());
            }
            Err(e) => tracing::error!("history index: could not index {node}: {e}"),
        }
    }

    fn archive(&mut self, node: &str) {
        let path = self.dir.join("archived").join(format!("{node}.jsonl"));
        self.dirty.remove(node);
        if let Some(s) = self.stale.get_mut(node) {
            *s = (path, true);
            return;
        }
        let _ = self.conn.execute("UPDATE events SET archived = 1 WHERE node = ?1", params![node]);
        let _ = Self::save_fingerprint(&self.conn, node, fingerprint(&path).unwrap_or_default(), true);
    }

    fn search(&self, req: &SearchReq) -> rusqlite::Result<Value> {
        let Some(q) = fts_query(&req.query) else { return Ok(json!({"hits": []})) };
        if req.nodes.is_empty() {
            return Ok(json!({"hits": []}));
        }
        let marks = vec!["?"; req.nodes.len()].join(",");
        let mut sql = format!(
            "SELECT e.node, e.seq, e.ts, e.kind, e.archived, snippet(events_fts, 0, '«', '»', '…', 14)
             FROM events_fts JOIN events e ON e.id = events_fts.rowid
             WHERE events_fts MATCH ? AND e.node IN ({marks})"
        );
        let mut args: Vec<rusqlite::types::Value> = vec![q.into()];
        args.extend(req.nodes.iter().map(|n| rusqlite::types::Value::from(n.clone())));
        const TS: u64 = 100_000_000_000;
        if let Some(a) = req.after {
            sql.push_str(if a >= TS { " AND e.ts > ?" } else { " AND e.seq > ?" });
            args.push((a as i64).into());
        }
        if let Some(b) = req.before {
            sql.push_str(if b >= TS { " AND e.ts < ?" } else { " AND e.seq < ?" });
            args.push((b as i64).into());
        }
        sql.push_str(" ORDER BY rank, e.ts DESC LIMIT ?");
        args.push((req.limit.clamp(1, 50) as i64).into());
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok(json!({
                "node": r.get::<_, String>(0)?,
                "seq": r.get::<_, i64>(1)?,
                "ts": r.get::<_, i64>(2)?,
                "kind": r.get::<_, String>(3)?,
                "archived": r.get::<_, i64>(4)? != 0,
                "snippet": r.get::<_, String>(5)?,
            }))
        })?;
        let hits: Vec<Value> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(json!({"hits": hits}))
    }
}

fn seq(ev: &Value) -> i64 {
    ev.get("seq").and_then(|v| v.as_i64()).unwrap_or(0)
}
fn ts(ev: &Value) -> i64 {
    ev.get("ts").and_then(|v| v.as_i64()).unwrap_or(0)
}
fn kind(ev: &Value) -> &str {
    ev.get("kind").and_then(|v| v.as_str()).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc::channel;

    fn search(h: &History, nodes: &[&str], q: &str) -> Vec<Value> {
        let (tx, rx) = channel();
        h.search(
            SearchReq { nodes: nodes.iter().map(|s| s.to_string()).collect(), query: q.into(), limit: 20, after: None, before: None },
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        rx.recv().unwrap().unwrap()["hits"].as_array().unwrap().clone()
    }

    fn line(f: &mut std::fs::File, v: Value) {
        writeln!(f, "{v}").unwrap();
    }

    #[test]
    fn query_syntax() {
        assert_eq!(fts_query("rename bug").unwrap(), "\"rename\" \"bug\"*");
        assert_eq!(fts_query("\"exact phrase\" x").unwrap(), "\"exact phrase\" \"x\"*");
        assert_eq!(fts_query("src/store.rs").unwrap(), "\"src\" \"store\" \"rs\"*");
        assert!(fts_query("  -- ").is_none());
    }

    #[test]
    fn append_then_search_sees_it() {
        let dir = tempfile::tempdir().unwrap();
        let h = History::open(dir.path());
        let ev = json!({"seq": 1, "ts": 5, "kind": "user", "text": "please fix the frobnicator in src/frob.rs"});
        std::fs::write(dir.path().join("a1.jsonl"), format!("{ev}\n")).unwrap();
        h.put("a1", &ev);
        let hits = search(&h, &["a1"], "frobnicator");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["seq"], 1);
        assert!(hits[0]["snippet"].as_str().unwrap().contains("«frobnicator»"));
        // prefix and other agents
        assert_eq!(search(&h, &["a1"], "frobni").len(), 1);
        assert!(search(&h, &["a2"], "frobnicator").is_empty());
        // status noise is not indexed
        h.put("a1", &json!({"seq": 2, "ts": 6, "kind": "status", "text": "frobnicator resumed"}));
        assert!(index_text(&json!({"kind": "child_report", "title": "units-cli", "text": "added --list"})).unwrap().contains("--list"));
        assert!(index_text(&json!({"kind": "routine_report", "name": "md count", "text": "2 .md files"})).unwrap().contains("md count"));
        assert_eq!(search(&h, &["a1"], "frobnicator").len(), 1);
        // a patched tool call is re-indexed with its output
        h.put("a1", &json!({"seq": 3, "ts": 7, "kind": "tool_call", "name": "Bash", "title": "run", "input": {"command": "ls"}, "status": "running"}));
        h.put("a1", &json!({"seq": 3, "ts": 7, "kind": "tool_call", "name": "Bash", "title": "run", "input": {"command": "ls"}, "output": "zanzibar.txt", "status": "done"}));
        assert_eq!(search(&h, &["a1"], "zanzibar")[0]["seq"], 3);
    }

    #[test]
    fn rebuilds_from_jsonl_when_missing_or_behind() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut f = std::fs::File::create(dir.path().join("a1.jsonl")).unwrap();
            for i in 1..=50u64 {
                line(&mut f, json!({"seq": i, "ts": i, "kind": "text", "text": format!("answer number {i} about quokkas")}));
            }
            line(&mut f, json!({"seq": 51, "ts": 51, "kind": "tool_call", "name": "Read", "status": "running"}));
            line(&mut f, json!({"patch": 51, "ts": 52, "status": "done", "output": "wombat inside"}));
            std::fs::create_dir_all(dir.path().join("archived")).unwrap();
            let mut g = std::fs::File::create(dir.path().join("archived").join("a9.jsonl")).unwrap();
            line(&mut g, json!({"seq": 1, "ts": 1, "kind": "text", "text": "the archived child found quokkas too"}));
        }
        // no index yet: built from the files
        let h = History::open(dir.path());
        assert_eq!(search(&h, &["a1"], "quokkas").len(), 20);
        assert_eq!(search(&h, &["a1"], "wombat").len(), 1, "patch lines are folded in");
        let arch = search(&h, &["a1", "a9"], "archived child");
        assert_eq!(arch.len(), 1);
        assert_eq!(arch[0]["archived"], true);
        h.barrier();
        drop(h);
        // the jsonl grew while the index was not running: it is behind and gets rebuilt
        {
            let mut f = std::fs::OpenOptions::new().append(true).open(dir.path().join("a1.jsonl")).unwrap();
            line(&mut f, json!({"seq": 53, "ts": 53, "kind": "user", "text": "late platypus"}));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        let h = History::open(dir.path());
        assert_eq!(search(&h, &["a1"], "platypus").len(), 1);
        // events indexed live, then rewritten to the same size while the index was not
        // running: the fingerprint (not the size) shows the change
        h.put("a1", &json!({"seq": 54, "ts": 54, "kind": "text", "text": "live dingo"}));
        {
            let mut f = std::fs::OpenOptions::new().append(true).open(dir.path().join("a1.jsonl")).unwrap();
            line(&mut f, json!({"seq": 54, "ts": 54, "kind": "text", "text": "live dingo"}));
        }
        assert_eq!(search(&h, &["a1"], "dingo").len(), 1);
        h.barrier();
        drop(h);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let p = dir.path().join("a1.jsonl");
        {
            // the live puts left the file's current fingerprint behind: no rebuild on the next start
            let conn = Connection::open(dir.path().join("history.sqlite")).unwrap();
            let stored = conn.query_row("SELECT bytes, mtime, tail FROM files WHERE node = 'a1'", [], |r| Ok(Fingerprint { bytes: r.get(0)?, mtime: r.get(1)?, tail: r.get(2)? })).unwrap();
            assert_eq!(Some(stored), fingerprint(&p));
        }
        let h = History::open(dir.path());
        assert_eq!(search(&h, &["a1"], "dingo").len(), 1);
        h.barrier();
        drop(h);
        let before = std::fs::read_to_string(&p).unwrap();
        let after = before.replace("late platypus", "late wolverin");
        assert_eq!(before.len(), after.len());
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::fs::write(&p, after).unwrap();
        let h = History::open(dir.path());
        assert_eq!(search(&h, &["a1"], "wolverin").len(), 1);
        assert!(search(&h, &["a1"], "platypus").is_empty());
        // a corrupt index file is thrown away and rebuilt
        h.barrier();
        drop(h);
        std::thread::sleep(std::time::Duration::from_millis(100));
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(dir.path().join(format!("history.sqlite{ext}")));
        }
        std::fs::write(dir.path().join("history.sqlite"), b"not a database at all, just garbage bytes").unwrap();
        let h = History::open(dir.path());
        assert_eq!(search(&h, &["a1"], "wolverin").len(), 1);
    }

    #[test]
    fn index_from_before_fingerprints_is_rebuilt_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a1.jsonl");
        {
            let mut f = std::fs::File::create(&p).unwrap();
            line(&mut f, json!({"seq": 1, "ts": 1, "kind": "user", "text": "an emu walked in"}));
        }
        // the old schema, with the right size but no rows: a size check would call it current
        {
            let conn = Connection::open(dir.path().join("history.sqlite")).unwrap();
            conn.execute_batch("CREATE TABLE files(node TEXT PRIMARY KEY, bytes INTEGER NOT NULL, archived INTEGER NOT NULL DEFAULT 0);").unwrap();
            conn.execute("INSERT INTO files(node, bytes) VALUES ('a1', ?1)", params![std::fs::metadata(&p).unwrap().len() as i64]).unwrap();
        }
        let h = History::open(dir.path());
        assert_eq!(search(&h, &["a1"], "emu").len(), 1);
    }

    #[test]
    fn after_and_before_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let h = History::open(dir.path());
        for i in 1..=10u64 {
            h.put("a1", &json!({"seq": i, "ts": 1_700_000_000_000u64 + i, "kind": "text", "text": "kiwi"}));
        }
        let (tx, rx) = channel();
        h.search(
            SearchReq { nodes: vec!["a1".into()], query: "kiwi".into(), limit: 50, after: Some(3), before: Some(8) },
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        let mut seqs: Vec<i64> = rx.recv().unwrap().unwrap()["hits"].as_array().unwrap().iter().map(|h| h["seq"].as_i64().unwrap()).collect();
        seqs.sort();
        assert_eq!(seqs, vec![4, 5, 6, 7]);
        let (tx, rx) = channel();
        h.search(
            SearchReq { nodes: vec!["a1".into()], query: "kiwi".into(), limit: 50, after: Some(1_700_000_000_008), before: None },
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        assert_eq!(rx.recv().unwrap().unwrap()["hits"].as_array().unwrap().len(), 2);
    }
}
