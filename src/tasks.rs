//! Tasks: one record per piece of work in the tree. Every `delegate` makes one (owned by the
//! new child, its status following the child: queued, working, needs you, done, failed,
//! stopped), and an agent can make tasks for work it does itself (`task_create`). Each has a
//! one-line update that its owner or an ancestor can rewrite. A task whose agent opened a
//! draft PR waits in "review" (with the PR on the task) until the PR is merged or closed.
//! Saved in `state/tasks.json`.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::protocol::now_ms;

/// Closed run tasks kept per routine (by title).
const KEEP_ROUTINE_TASKS: usize = 5;

pub const STATUSES: [&str; 7] = ["queued", "working", "needs_you", "review", "done", "failed", "stopped"];

/// Its agent is (or should be) at work on it.
pub fn is_open(status: &str) -> bool {
    matches!(status, "queued" | "working" | "needs_you")
}

/// Not closed: open, or waiting in review on a draft PR.
pub fn is_live(status: &str) -> bool {
    is_open(status) || status == "review"
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Task {
    /// Personal tasks have no agent to inherit membership from.
    #[serde(default)]
    pub workspace: crate::protocol::Workspace,
    pub id: String,
    pub title: String,
    /// The agent doing the work (None while a delegated child's folder is being made).
    #[serde(default)]
    pub owner: Option<String>,
    /// The agent that delegated or created it.
    #[serde(default)]
    pub creator: Option<String>,
    /// A delegation: its status follows the owner's turns. Otherwise it is set by hand.
    #[serde(default)]
    pub auto: bool,
    pub status: String,
    /// The one-line status update.
    #[serde(default)]
    pub update: String,
    /// The brief it was started with (the latest one after a redirect).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// What it is waiting on while it needs the user ("approval: Bash bun test").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
    pub created: u64,
    pub updated: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<u64>,
    /// The parent chat was told (woken) that it needs the user: only once per task.
    #[serde(default)]
    pub mentioned: bool,
    /// When the last progress note from an update went to the main chat (throttle).
    #[serde(default)]
    pub noted: u64,
    /// The draft PR its agent opened: {url, number, repo, branch, base, title, state}.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<serde_json::Value>,
    /// "user": a task on the user's own list (the panel's Mine view), shared by every agent
    /// and harness, not tied to a delegation or a tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Due date, YYYY-MM-DD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
}

/// A due date as YYYY-MM-DD ("" clears it).
pub fn check_due(d: &str) -> Result<Option<String>, String> {
    let d = d.trim();
    if d.is_empty() {
        return Ok(None);
    }
    let p: Vec<&str> = d.split('-').collect();
    let ok = p.len() == 3
        && p[0].len() == 4
        && p[1].len() == 2
        && p[2].len() == 2
        && p.iter().all(|x| x.chars().all(|c| c.is_ascii_digit()))
        && (1..=12).contains(&p[1].parse::<u32>().unwrap_or(0))
        && (1..=31).contains(&p[2].parse::<u32>().unwrap_or(0));
    if ok { Ok(Some(d.to_string())) } else { Err(format!("due must be a date as YYYY-MM-DD, not {d:?}")) }
}

impl Task {
    pub fn is_user(&self) -> bool {
        self.scope.as_deref() == Some("user")
    }
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    next: u64,
}

pub struct Tasks {
    path: PathBuf,
    pub list: Vec<Task>,
    next: u64,
}

/// One line, at most `max` characters.
pub fn one_line(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        format!("{}…", one.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        one
    }
}

impl Tasks {
    /// Loads `tasks.json`. Delegated work that was in flight when the console stopped is
    /// marked stopped: its agents come back ended and nothing will report for that turn.
    pub fn open(state_dir: &Path) -> Tasks {
        Self::open_for_start(state_dir, false)
    }

    pub(crate) fn open_for_start(state_dir: &Path, upgrading: bool) -> Tasks {
        let path = state_dir.join("tasks.json");
        let f: File = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let next = f.next.max(f.tasks.iter().filter_map(|t| t.id.strip_prefix('t')?.parse::<u64>().ok()).max().unwrap_or(0) + 1);
        let mut t = Tasks { path, list: f.tasks, next };
        let now = now_ms();
        let mut changed = false;
        for task in t.list.iter_mut().filter(|x| !upgrading && x.auto && is_open(&x.status)) {
            task.status = if task.owner.is_some() { "stopped" } else { "failed" }.into();
            task.update = "the console restarted while this was in flight; resume the agent to continue".into();
            task.needs = None;
            task.closed = Some(now);
            task.updated = now;
            changed = true;
        }
        if changed {
            t.save();
        }
        t
    }

    pub fn save(&self) {
        let f = File { tasks: self.list.clone(), next: self.next };
        if let Ok(text) = serde_json::to_string_pretty(&f) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn create(&mut self, title: &str, owner: Option<&str>, creator: Option<&str>, auto: bool, status: &str, brief: &str) -> Task {
        let now = now_ms();
        let t = Task {
            workspace: Default::default(),
            id: format!("t{}", self.next),
            title: one_line(title, 80),
            owner: owner.map(String::from),
            creator: creator.map(String::from),
            auto,
            status: status.into(),
            update: String::new(),
            brief: brief.into(),
            needs: None,
            created: now,
            updated: now,
            closed: (!is_live(status)).then_some(now),
            mentioned: false,
            noted: 0,
            pr: None,
            scope: None,
            due: None,
        };
        self.next += 1;
        self.list.push(t.clone());
        self.save();
        t
    }

    pub fn get(&self, id: &str) -> Option<&Task> {
        self.list.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.list.iter_mut().find(|t| t.id == id)
    }

    /// The delegated task an agent works on (the newest, if it was delegated twice).
    pub fn of_owner(&self, owner: &str) -> Option<&Task> {
        self.list.iter().rev().find(|t| t.auto && t.owner.as_deref() == Some(owner))
    }

    /// Moves a task to `status`. Returns the previous status when it changed.
    pub fn set_status(&mut self, id: &str, status: &str) -> Option<String> {
        let t = self.get_mut(id)?;
        if t.status == status {
            return None;
        }
        let old = std::mem::replace(&mut t.status, status.into());
        let now = now_ms();
        t.updated = now;
        t.closed = if is_live(status) { None } else { Some(t.closed.unwrap_or(now)) };
        if status != "needs_you" {
            t.needs = None;
        }
        Some(old)
    }

    /// Drops tasks closed more than a week ago (the panel only shows recent ones), and of
    /// each routine's run tasks keeps only the last few closed ones (B24: a routine every
    /// minute would otherwise keep a week of them).
    pub fn prune(&mut self, now: u64) -> bool {
        let n = self.list.len();
        self.list.retain(|t| t.closed.is_none_or(|c| now.saturating_sub(c) < 7 * 24 * 3600 * 1000));
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut drop: std::collections::HashSet<String> = std::collections::HashSet::new();
        // newest first: the list is in creation order, and the sort below is stable
        let mut closed: Vec<&Task> = self.list.iter().rev().filter(|t| t.closed.is_some() && t.auto && t.title.starts_with("Routine: ")).collect();
        closed.sort_by_key(|t| std::cmp::Reverse(t.closed));
        for t in closed {
            let k = seen.entry(t.title.clone()).or_default();
            *k += 1;
            if *k > KEEP_ROUTINE_TASKS {
                drop.insert(t.id.clone());
            }
        }
        self.list.retain(|t| !drop.contains(&t.id));
        n != self.list.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_update_persist_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Tasks::open(dir.path());
        let a = t.create("Fix   the\nscale word", Some("a2"), Some("a1"), true, "queued", "brief");
        assert_eq!(a.id, "t1");
        assert_eq!(a.title, "Fix the scale word");
        let b = t.create("Plan the week", Some("a1"), Some("a1"), false, "working", "");
        assert_eq!(t.set_status(&a.id, "working").as_deref(), Some("queued"));
        assert_eq!(t.set_status(&a.id, "working"), None);
        t.set_status(&a.id, "needs_you");
        t.get_mut(&a.id).unwrap().needs = Some("approval: Bash".into());
        t.set_status(&a.id, "working");
        assert!(t.get(&a.id).unwrap().needs.is_none(), "needs clears when it moves on");
        assert_eq!(t.of_owner("a2").unwrap().id, a.id);
        assert!(t.of_owner("a1").is_none(), "self tasks are not delegations");
        t.save();
        // a restart: in-flight delegations stop, self tasks stay as they were
        let t2 = Tasks::open(dir.path());
        let a2 = t2.get(&a.id).unwrap();
        assert_eq!(a2.status, "stopped");
        assert!(a2.closed.is_some() && a2.update.contains("restarted"));
        assert_eq!(t2.get(&b.id).unwrap().status, "working");
        let mut t2 = t2;
        assert_eq!(t2.create("next", None, None, false, "queued", "").id, "t3", "ids keep counting");
    }

    /// B24: only the last few closed run tasks of each routine are kept.
    #[test]
    fn routine_run_tasks_are_capped() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Tasks::open(dir.path());
        for i in 0..8 {
            let a = t.create("Routine: Log watch", Some(&format!("a{i}")), Some("a1"), true, "working", "");
            t.set_status(&a.id, "done");
        }
        let live = t.create("Routine: Log watch", Some("a9"), Some("a1"), true, "working", "").id;
        let other = t.create("Routine: Other", Some("a10"), Some("a1"), true, "working", "").id;
        t.set_status(&other, "done");
        assert!(t.prune(now_ms()));
        let closed = t.list.iter().filter(|x| x.title == "Routine: Log watch" && x.closed.is_some()).count();
        assert_eq!(closed, KEEP_ROUTINE_TASKS);
        assert!(t.get(&live).is_some() && t.get(&other).is_some());
        assert!(t.get("t1").is_none() && t.get("t8").is_some(), "the oldest go");
        assert!(!t.prune(now_ms()));
    }

    #[test]
    fn user_tasks_and_due_dates() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Tasks::open(dir.path());
        let a = t.create("Return the broken keyboard half", None, Some("a1"), false, "queued", "");
        let m = t.get_mut(&a.id).unwrap();
        m.scope = Some("user".into());
        m.due = check_due("2026-12-18").unwrap();
        t.save();
        let t2 = Tasks::open(dir.path());
        let a2 = t2.get(&a.id).unwrap();
        assert!(a2.is_user());
        assert_eq!(a2.due.as_deref(), Some("2026-12-18"));
        assert_eq!(a2.status, "queued", "user tasks are not delegations: a restart leaves them");
        assert!(check_due("12/18").is_err() && check_due("2026-13-01").is_err());
        assert_eq!(check_due("").unwrap(), None);
    }

    #[test]
    fn closing_and_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Tasks::open(dir.path());
        let a = t.create("x", Some("a2"), None, true, "working", "");
        t.set_status(&a.id, "done");
        let c = t.get(&a.id).unwrap().closed.unwrap();
        t.set_status(&a.id, "failed");
        assert_eq!(t.get(&a.id).unwrap().closed, Some(c), "closed time kept between closed states");
        t.set_status(&a.id, "working");
        assert!(t.get(&a.id).unwrap().closed.is_none(), "reopened");
        t.set_status(&a.id, "done");
        assert!(!t.prune(now_ms()));
        assert!(t.prune(now_ms() + 8 * 24 * 3600 * 1000));
        assert!(t.list.is_empty());
    }
}
