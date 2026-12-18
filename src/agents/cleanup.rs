//! Cleaning up finished children (the rules and the git side are in src/cleanup.rs):
//! - an auto pass archives children that have been finished for a grace period (setting
//!   `auto_archive`, default on; `archive_after_min`, default 10);
//! - "Clean up finished" in the agent list previews what would go, then archives the ones
//!   picked (`cleanup_preview`, `cleanup_apply`);
//! - "Done, archive" on a report or PR card (`archive_done`);
//! - the main bot's `archive_finished` tool.
//!
//! Archiving stops the agent's process and keeps its branch, transcript and memory; its
//! worktree is removed only when nothing in it would be lost (and re-added on restore).
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::Manager;
use crate::bus::Client;
use crate::cleanup::{judge, remove_worktree, restore_worktree, Facts, GitState};
use crate::protocol::{now_ms, ClientOp};

#[derive(Serialize, Clone, Debug)]
pub(super) struct Verdict {
    pub id: String,
    pub title: String,
    pub parent: Option<String>,
    pub ok: bool,
    /// Why it is not finished (empty when ok).
    pub reason: String,
    pub task: Option<String>,
    pub task_status: Option<String>,
    pub pr: Option<String>,
    pub branch: Option<String>,
    /// For an ok one with a worktree: "removed" (all on a remote) or "kept".
    pub worktree: Option<String>,
    #[serde(skip)]
    pub git: Option<GitState>,
}

type Then = Box<dyn FnOnce(&mut Manager, Vec<Verdict>) + Send>;

impl Manager {
    /// Children that could be cleaned up: live (not archived), not the main bot, not a
    /// subagent mirror; optionally only below `under`.
    fn cleanup_scope(&self, under: Option<&str>) -> Vec<String> {
        let below = under.map(|u| self.store.descendants(u));
        self.store
            .tree
            .nodes
            .iter()
            .filter(|n| n.parent.is_some() && !n.archived && !n.readonly && !n.main)
            .filter(|n| below.as_ref().is_none_or(|b| b.contains(&n.id)))
            .map(|n| n.id.clone())
            .collect()
    }

    fn busy(&self, id: &str) -> bool {
        let r = self.rt.get(id);
        r.is_some_and(|r| r.turn || !r.approvals.is_empty()) || self.store.get(id).is_some_and(|n| !n.queue.is_empty())
    }

    fn actor_facts(&self, id: &str) -> Facts {
        let r = self.rt.get(id);
        let task = self.tasks.of_owner(id);
        Facts {
            in_turn: r.is_some_and(|r| r.turn) || self.closing.contains(id),
            waiting: r.map(|r| r.approvals.len()).unwrap_or(0),
            queued: self.store.get(id).map(|n| n.queue.len()).unwrap_or(0),
            busy_children: self.store.descendants(id).into_iter().filter(|d| !self.store.get(d).is_some_and(|n| n.archived) && self.busy(d)).collect(),
            task: task.map(|t| t.status.clone()),
            pr: task.and_then(|t| t.pr.as_ref()).is_some_and(|p| p["url"].is_string()),
            git: None,
        }
    }

    /// Judges `ids`: the actor's facts now, their (and their live descendants') git state
    /// off the actor; then `then` runs on the actor with the verdicts.
    fn cleanup_check(&mut self, ids: Vec<String>, then: Then) {
        let mut folders: Vec<(String, String)> = vec![];
        for id in &ids {
            let mut all = vec![id.clone()];
            all.extend(self.store.descendants(id).into_iter().filter(|d| !self.store.get(d).is_some_and(|n| n.archived)));
            for m in all {
                if let Some(n) = self.store.get(&m).filter(|n| n.branch.is_some() && n.project.is_some()) {
                    folders.push((m, n.cwd.clone()));
                }
            }
        }
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            // every folder at once (B15 note: one after another took ~8 s for a dozen children)
            let cwds: Vec<String> = folders.iter().map(|(_, c)| c.clone()).collect();
            let by_cwd = crate::cleanup::git_states(&cwds);
            let states: Vec<(String, Option<GitState>)> = folders.into_iter().map(|(id, cwd)| {
                let g = by_cwd.iter().find(|(c, _)| *c == cwd).and_then(|(_, g)| g.clone());
                (id, g)
            }).collect();
            let _ = tx.send(Box::new(move |m: &mut Manager| {
                let v = m.verdicts(&ids, &states);
                then(m, v);
            }));
        });
    }

    fn verdicts(&self, ids: &[String], states: &[(String, Option<GitState>)]) -> Vec<Verdict> {
        let git = |id: &str| states.iter().find(|(i, _)| i == id).and_then(|(_, g)| g.clone());
        ids.iter()
            .filter_map(|id| {
                let n = self.store.get(id)?;
                let mut f = self.actor_facts(id);
                f.git = git(id);
                let mut r = if n.archived { Err("already archived".to_string()) } else { judge(&f) };
                // nothing below it may be lost either
                if r.is_ok() {
                    for d in self.store.descendants(id) {
                        if let Some(g) = git(&d) {
                            if let Err(e) = judge(&Facts { task: Some("done".into()), git: Some(g), ..Default::default() }) {
                                r = Err(format!("its child {d}: {e}"));
                                break;
                            }
                        }
                    }
                }
                let task = self.tasks.of_owner(id);
                Some(Verdict {
                    id: id.clone(),
                    title: n.title.clone(),
                    parent: n.parent.clone(),
                    ok: r.is_ok(),
                    worktree: f.git.as_ref().filter(|_| r.is_ok()).map(|g| if g.removable() { "removed" } else { "kept" }.to_string()),
                    reason: r.err().unwrap_or_default(),
                    task: task.map(|t| t.id.clone()),
                    task_status: task.map(|t| t.status.clone()),
                    pr: task.and_then(|t| t.pr.as_ref()).and_then(|p| p["url"].as_str().map(String::from)),
                    branch: n.branch.clone(),
                    git: f.git,
                })
            })
            .collect()
    }

    /// Archives a finished child (its subtree too), then removes its worktree off the actor
    /// when everything in it is on a remote.
    fn archive_finished(&mut self, v: &Verdict, how: &str) {
        let Some(n) = self.store.get(&v.id).cloned() else { return };
        if n.archived {
            return;
        }
        self.record(&v.id, json!({"kind": "status", "text": format!("archived ({how}): its job is done; restore it from Archived to continue")}));
        if let Some(p) = n.parent.as_deref().filter(|p| self.store.get(p).is_some()) {
            let p = p.to_string();
            self.record(&p, json!({"kind": "status", "text": format!("archived finished child \"{}\" ({}) ({how})", n.title, v.id)}));
        }
        self.archive(&v.id, true);
        if let Some(g) = v.git.as_ref().filter(|g| !g.removable()) {
            self.record(&v.id, json!({"kind": "status", "text": format!("worktree {} kept: {}", g.root, g.kept_because())}));
        }
        let Some(g) = v.git.clone().filter(|g| g.removable()) else { return };
        let id = v.id.clone();
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            let r = remove_worktree(&g.root);
            let _ = tx.send(Box::new(move |m: &mut Manager| {
                let text = match r {
                    Ok(()) => {
                        if let Some(n) = m.store.get_mut(&id) {
                            n.parked = Some(g.root.clone());
                        }
                        m.emit_tree();
                        let where_ = if g.has_remote { "and on the remote" } else { "in the repo" };
                        format!("worktree {} removed; branch {} is kept ({where_})", g.root, g.branch)
                    }
                    Err(e) => format!("worktree kept: {e}"),
                };
                m.record(&id, json!({"kind": "status", "text": text}));
            }));
        });
    }

    /// Restoring an archived agent whose worktree was removed: put it back on its branch.
    pub(super) fn unpark(&mut self, id: &str) {
        let Some(n) = self.store.get(id).cloned() else { return };
        // its worktree was removed (or is missing for another reason): put it back
        let missing = n.parked.is_none() && n.project.is_some() && !n.cwd.is_empty() && !std::path::Path::new(&n.cwd).exists();
        let root = n.parked.clone().or_else(|| missing.then(|| n.cwd.clone()));
        let (Some(root), Some(branch)) = (root, n.branch.clone()) else { return };
        let repo = n.project.clone().unwrap_or_default();
        match restore_worktree(&repo, &root, &branch) {
            Ok(()) => {
                if let Some(m) = self.store.get_mut(id) {
                    m.parked = None;
                }
                self.record(id, json!({"kind": "status", "text": format!("restored: worktree {root} is back on {branch}")}));
            }
            Err(e) => {
                self.record(id, json!({"kind": "error", "text": format!("restored, but its worktree could not be re-added: {e}")}));
            }
        }
    }

    /// The auto pass: children finished for longer than the grace period.
    pub(super) fn tick_cleanup(&mut self) {
        if !self.theme.auto_archive || self.cleanup_busy || self.cleanup_tick.elapsed().as_secs() < self.cleanup_every {
            return;
        }
        self.cleanup_tick = std::time::Instant::now();
        let grace = self.theme.archive_after_min * 60_000;
        let now = now_ms();
        let ids: Vec<String> = self
            .cleanup_scope(None)
            .into_iter()
            .filter(|id| {
                // finished for the whole grace period, counted from the task's last move or
                // the agent's last change (a restored agent gets a fresh grace period)
                let since = self.tasks.of_owner(id).map(|t| t.updated).unwrap_or(now).max(self.store.get(id).map(|n| n.updated).unwrap_or(now));
                judge(&self.actor_facts(id)).is_ok() && now.saturating_sub(since) >= grace
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        self.cleanup_busy = true;
        self.cleanup_check(
            ids,
            Box::new(|m: &mut Manager, vs: Vec<Verdict>| {
                m.cleanup_busy = false;
                if !m.theme.auto_archive {
                    return;
                }
                for v in vs.iter().filter(|v| v.ok) {
                    m.archive_finished(v, "auto, finished");
                }
            }),
        );
    }

    pub(super) fn cleanup_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::CleanupPreview => {
                let ids = self.cleanup_scope(None);
                let c = client.clone();
                self.cleanup_check(ids, Box::new(move |_m: &mut Manager, vs: Vec<Verdict>| c.send(&json!({"type": "cleanup_preview", "items": vs}))));
            }
            ClientOp::CleanupApply { ids } => {
                let c = client.clone();
                self.cleanup_check(
                    ids,
                    Box::new(move |m: &mut Manager, vs: Vec<Verdict>| {
                        let done: Vec<&Verdict> = vs.iter().filter(|v| v.ok).collect();
                        for v in &done {
                            m.archive_finished(v, "cleaned up");
                        }
                        let skipped: Vec<String> = vs.iter().filter(|v| !v.ok).map(|v| format!("{}: {}", v.title, v.reason)).collect();
                        let mut text = format!("archived {} finished agent{}", done.len(), if done.len() == 1 { "" } else { "s" });
                        if !skipped.is_empty() {
                            text.push_str(&format!("; kept {} (changed since the preview: {})", skipped.len(), skipped.join("; ")));
                        }
                        c.send(&json!({"type": "toast", "level": "info", "text": text}));
                    }),
                );
            }
            ClientOp::ArchiveDone { node } => {
                self.need(&node)?;
                let c = client.clone();
                self.cleanup_check(
                    vec![node],
                    // an explicit request: archived whatever its git state (that only
                    // decides whether the worktree stays), unless it is still at work
                    Box::new(move |m: &mut Manager, vs: Vec<Verdict>| match vs.first() {
                        Some(v) if v.ok || judge(&m.actor_facts(&v.id)).is_ok() => m.archive_finished(v, "marked done"),
                        Some(v) => c.send(&json!({"type": "toast", "level": "error", "text": format!("Kept \"{}\": {}. Use Archive in its menu to archive it anyway.", v.title, v.reason)})),
                        None => {}
                    }),
                );
            }
            _ => {}
        }
        Ok(())
    }

    /// MCP `archive_finished`: the caller's finished descendants (or one of them), or with
    /// dry_run only what would happen. Answered when the git checks are done.
    pub(super) fn mcp_archive_finished(&mut self, caller: Option<&str>, args: &Value, reply: oneshot::Sender<Result<Value, String>>) {
        let node = args.get("node").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let dry = args.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
        let ids = match (&node, caller) {
            (Some(n), Some(c)) if n == c || !self.store.in_subtree(c, n) => {
                let _ = reply.send(Err(format!("{n} is not one of your descendants")));
                return;
            }
            (Some(n), _) if self.store.get(n).is_none() => {
                let _ = reply.send(Err(format!("no such agent: {n}")));
                return;
            }
            (Some(n), _) => vec![n.clone()],
            (None, c) => self.cleanup_scope(c),
        };
        self.cleanup_check(
            ids,
            Box::new(move |m: &mut Manager, vs: Vec<Verdict>| {
                let line = |v: &Verdict| json!({"id": v.id, "title": v.title, "reason": v.reason, "task": v.task, "pr": v.pr, "branch": v.branch, "worktree": v.worktree});
                let ok: Vec<Value> = vs.iter().filter(|v| v.ok).map(line).collect();
                let kept: Vec<Value> = vs.iter().filter(|v| !v.ok).map(line).collect();
                if !dry {
                    for v in vs.iter().filter(|v| v.ok) {
                        m.archive_finished(v, "tidied up by its parent");
                    }
                }
                let mut out = json!({"kept": kept, "note": "Archived agents keep their branch, transcript and memory and can be restored from Archived in the agent list."});
                out[if dry { "would_archive" } else { "archived" }] = json!(ok);
                let _ = reply.send(Ok(out));
            }),
        );
    }
}
