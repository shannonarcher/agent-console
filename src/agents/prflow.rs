//! Draft-PR close-out in the tree (the git and gh work is closeout.rs). A coding child calls
//! `open_draft_pr` when its change is done; the close-out runs on a blocking thread and the
//! tool answers when it is finished, so the child's report can carry the PR link. The
//! parent's chat (and the main chat, for a deeper child) gets a PR card; the child's task
//! holds the PR and waits in "review" until the PR is merged or closed on GitHub (checked
//! every few minutes with `gh pr view`).
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::Manager;
use crate::closeout::{self, GhCli, Outcome, Request};
use crate::protocol::now_ms;


fn lines(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        Value::String(s) => s.lines().map(|l| l.trim().trim_start_matches("- ").trim().to_string()).filter(|l| !l.is_empty()).collect(),
        _ => vec![],
    }
}

impl Manager {
    /// MCP `open_draft_pr`: answered when the close-out is done (checks can take minutes).
    pub(super) fn mcp_open_draft_pr(&mut self, caller: Option<&str>, args: &Value, reply: oneshot::Sender<Result<Value, String>>) {
        match self.begin_closeout(caller, args) {
            Ok((id, req)) => {
                let gh = self.gh_bin.clone();
                let tx = self.job_tx.clone();
                tokio::task::spawn_blocking(move || {
                    // a crash in the close-out still ends it (B29), never leaves it "closing out"
                    let o = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| closeout::run(&req, &GhCli(gh))))
                        .unwrap_or_else(|_| Outcome { state: "error".into(), message: "the close-out crashed; nothing was pushed".into(), ..Default::default() });
                    let _ = tx.send(Box::new(move |m: &mut Manager| {
                        let r = m.finish_closeout(&id, o);
                        let _ = reply.send(r);
                    }));
                });
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    fn begin_closeout(&mut self, caller: Option<&str>, args: &Value) -> Result<(String, Request), String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let id = s("node").or_else(|| caller.map(String::from)).ok_or("missing required argument: node")?;
        if let Some(c) = caller {
            if !self.store.in_subtree(c, &id) {
                return Err(format!("{id} is not you or one of your descendants"));
            }
        }
        let n = self.need(&id)?;
        let branch = n.branch.clone().filter(|_| n.project.is_some()).ok_or("open_draft_pr is for agents working in their own git worktree (delegated coding children); this agent has none")?;
        if !self.closing.insert(id.clone()) {
            return Err("a close-out for this agent is already running".into());
        }
        let checks = args.get("checks").map(lines).filter(|c| !c.is_empty());
        let req = Request {
            cwd: n.cwd.clone(),
            dir: s("dir"),
            branch,
            project: n.project.clone(),
            base: s("base"),
            title: s("title").unwrap_or_default(),
            summary: s("summary").unwrap_or_default(),
            changes: args.get("changes").map(lines).unwrap_or_default(),
            follow_ups: args.get("follow_ups").map(lines).unwrap_or_default(),
            checks,
            allow_failing: args.get("allow_failing").and_then(|v| v.as_bool()).unwrap_or(false),
            agent: id.clone(),
            agent_title: n.title.clone(),
        };
        self.record(&id, json!({"kind": "status", "text": "closing out: commit, checks, push of the branch, draft PR"}));
        if let Some(t) = self.tasks.of_owner(&id).cloned() {
            if let Some(m) = self.tasks.get_mut(&t.id) {
                m.update = "closing out: checks, push, draft PR".into();
            }
            self.emit_tasks();
        }
        Ok((id, req))
    }

    fn finish_closeout(&mut self, id: &str, o: Outcome) -> Result<Value, String> {
        self.closing.remove(id);
        let Some(n) = self.store.get(id).cloned() else { return Err("the agent was removed during the close-out".into()) };
        let task = self.tasks.of_owner(id).cloned();
        let checks_line = if o.checks.is_empty() {
            "no checks configured".to_string()
        } else {
            o.checks.iter().map(|c| format!("{} {}", if c.ok { "passed" } else { "FAILED" }, c.cmd)).collect::<Vec<_>>().join(", ")
        };
        let headline = match o.state.as_str() {
            "draft" => format!("draft PR #{} {}: {}", o.number.unwrap_or(0), if o.updated { "updated" } else { "opened" }, o.url.clone().unwrap_or_default()),
            "push_failed" => "not pushed: the branch is kept locally".into(),
            "gh_failed" => "branch pushed, but no PR".into(),
            "checks_failed" => "checks failed; nothing pushed".into(),
            _ => format!("close-out refused: {}", o.message),
        };
        self.record(id, json!({"kind": "status", "text": format!("close-out: {headline}")}));
        // A card for the parent (and the main chat, when that is further up) once something
        // reached GitHub or could not: a failing check or a bad title goes back to the child.
        if matches!(o.state.as_str(), "draft" | "push_failed" | "gh_failed") {
            let mut card = json!({
                "kind": "pr", "child": id, "child_title": n.title, "task": task.as_ref().map(|t| t.id.clone()),
                "state": o.state, "message": o.message, "title": o.title, "summary": o.summary,
                "repo": o.repo, "branch": o.branch, "base": o.base, "commit": o.commit, "commits": o.commits,
                "files": o.files, "additions": o.additions, "deletions": o.deletions,
                "file_list": o.file_list.iter().take(12).collect::<Vec<_>>(), "checks": o.checks,
                "url": o.url, "number": o.number, "updated": o.updated, "cwd": n.cwd,
            });
            let mut chats = vec![];
            if let Some(p) = n.parent.clone() {
                chats.push(p);
            }
            if let Some(root) = self.root_of(id).filter(|r| r != id && !chats.contains(r)) {
                chats.push(root);
            }
            for c in &chats {
                self.record(c, card.clone());
                let text = format!("[pr] \"{}\" ({id}): {headline}. Checks: {checks_line}. {}", n.title, o.message);
                if let Some(p) = self.store.get_mut(c) {
                    p.inbox.push(json!({"kind": "note", "child": id, "text": text.trim(), "wake": false}));
                }
            }
            card["chats"] = json!(chats);
        }
        if let Some(t) = &task {
            match o.state.as_str() {
                "draft" => {
                    if let Some(m) = self.tasks.get_mut(&t.id) {
                        m.pr = Some(json!({"url": o.url, "number": o.number, "repo": o.repo, "branch": o.branch, "base": o.base, "title": o.title, "state": "draft", "checked": now_ms()}));
                    }
                    self.move_task(&t.id, "review", &format!("draft PR #{} open for review", o.number.unwrap_or(0)));
                }
                "push_failed" | "gh_failed" => {
                    if let Some(m) = self.tasks.get_mut(&t.id) {
                        m.update = crate::tasks::one_line(&format!("no PR: {}", o.message), 200);
                    }
                    self.emit_tasks();
                }
                // refused or checks failed: the task is back at work with the reason, not
                // left saying "closing out" (B29)
                _ => {
                    if let Some(m) = self.tasks.get_mut(&t.id) {
                        let why = if o.message.is_empty() { headline.clone() } else { format!("{headline}: {}", o.message) };
                        m.update = crate::tasks::one_line(&format!("no PR yet: {why}"), 200);
                    }
                    self.emit_tasks();
                }
            }
        }
        let note = match o.state.as_str() {
            "draft" => "Done. Put the PR link in your final report. Do not mark it ready or merge it.",
            "checks_failed" => "Nothing was pushed. Fix the failures (see checks[].tail) and call open_draft_pr again.",
            "push_failed" | "gh_failed" => "Say this plainly in your report; the branch is kept. Do not work around it with tokens or other remotes.",
            _ => "Nothing was pushed. Fix the problem in `message` and call again.",
        };
        let mut v = serde_json::to_value(&o).unwrap_or_default();
        v["note"] = json!(note);
        Ok(v)
    }

    /// Review tasks whose PR is due a look: `gh pr view` off the actor, then merged -> done,
    /// closed -> stopped, marked ready -> noted on the task.
    pub(super) fn tick_prs(&mut self) {
        let now = now_ms();
        if now.saturating_sub(self.pr_check) < self.pr_poll_ms {
            return;
        }
        self.pr_check = now;
        let due: Vec<(String, String)> = self
            .tasks
            .list
            .iter()
            .filter(|t| t.status == "review")
            .filter_map(|t| Some((t.id.clone(), t.pr.as_ref()?.get("url")?.as_str()?.to_string())))
            .collect();
        if due.is_empty() {
            return;
        }
        let gh = self.gh_bin.clone();
        let dir = self.state_dir.clone();
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            use crate::closeout::Gh;
            let cli = GhCli(gh);
            let mut out = vec![];
            for (tid, url) in due {
                if let Ok(s) = cli.run(&dir, &["pr", "view", &url, "--json", "state,isDraft"]) {
                    if let Ok(v) = serde_json::from_str::<Value>(&s) {
                        out.push((tid, v));
                    }
                }
            }
            let _ = tx.send(Box::new(move |m: &mut Manager| m.prs_checked(out)));
        });
    }

    fn prs_checked(&mut self, results: Vec<(String, Value)>) {
        for (tid, v) in results {
            let Some(t) = self.tasks.get(&tid).cloned().filter(|t| t.status == "review") else { continue };
            let state = v["state"].as_str().unwrap_or("").to_ascii_lowercase();
            let num = t.pr.as_ref().and_then(|p| p["number"].as_u64()).unwrap_or(0);
            let label = match state.as_str() {
                "merged" => "merged",
                "closed" => "closed",
                _ if v["isDraft"] == false => "ready",
                _ => "draft",
            };
            if let Some(m) = self.tasks.get_mut(&tid) {
                if let Some(p) = m.pr.as_mut() {
                    p["state"] = json!(label);
                    p["checked"] = json!(now_ms());
                }
            }
            match label {
                "merged" => self.move_task(&tid, "done", &format!("PR #{num} merged")),
                "closed" => self.move_task(&tid, "stopped", &format!("PR #{num} closed without merging")),
                "ready" => {
                    if let Some(m) = self.tasks.get_mut(&tid) {
                        m.update = format!("PR #{num} marked ready for review");
                    }
                    self.emit_tasks();
                }
                _ => self.tasks.save(),
            }
        }
    }
}
