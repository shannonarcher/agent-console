//! Starting a new agent. Preparing its folder runs git (init, worktree add: a few hundred
//! milliseconds on Windows), so that part runs on a blocking thread while the actor keeps
//! streaming every other agent; the result comes back as a `SpawnDone` and the actor
//! creates the node, starts the engine and answers whoever asked.
use std::sync::atomic::Ordering;

use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::Manager;
use crate::bus::Client;
use crate::engines::Registry;
use crate::protocol::{now_ms, TreeNode, Usage};
use crate::workdir::{self, Workdir};

/// Who to answer once the agent exists.
pub(crate) enum SpawnReply {
    /// The browser: a toast, then the first prompt. `main`: it becomes the main bot.
    /// `request_id`: a script's tag, echoed in the `created` (or `error`) reply.
    /// `section`: the sidebar section a new top-level agent goes into.
    Ui { workspace: crate::protocol::Workspace, client: Client, prompt: Option<String>, main: bool, request_id: Option<Value>, section: Option<String> },
    /// An MCP `spawn_agent` call: the first prompt, then the node as the tool result.
    Mcp { prompt: Option<String>, reply: oneshot::Sender<Result<Value, String>> },
    /// An MCP `delegate` call: a reporting child gets the brief; the parent's chat gets a
    /// delegation card; the tool answers at once (the parent does not wait for the work).
    Delegate { brief: String, task: String, reply: oneshot::Sender<Result<Value, String>> },
    /// A routine run: the child gets the routine's prompt; `direct`: it works in the
    /// routine's own scratch folder (not a worktree).
    Routine { run: String, text: String, direct: bool },
}

pub(crate) struct SpawnReq {
    pub id: String,
    pub parent: Option<TreeNode>,
    pub engine: String,
    pub model: String,
    pub effort: Option<String>,
    pub title: Option<String>,
    pub mode: Option<String>,
    pub origin: Option<String>,
    pub profile: Option<crate::protocol::Profile>,
    pub reply: SpawnReply,
    /// A chosen folder held for this spawn until it finishes (see `folder_owner`).
    pub reserved: Option<String>,
    /// A plain folder outside git: the agent works in it directly (B31).
    pub plain: bool,
    explicit: bool,
}

pub(crate) struct SpawnDone {
    pub req: SpawnReq,
    pub wd: Result<Workdir, String>,
}

/// How the new agent's folder is made.
enum Plan {
    Fresh { projects_dir: std::path::PathBuf, title: String, id: String },
    /// `init`: `git init` the folder if it is new or empty.
    Direct { path: String, init: bool },
    Worktree { projects_dir: std::path::PathBuf, source: String, id: String, title: String },
}

impl Plan {
    fn run(self) -> Result<Workdir, String> {
        match self {
            Plan::Fresh { projects_dir, title, id } => workdir::fresh_project(&projects_dir, &title, &id),
            Plan::Direct { path, init } => workdir::direct(&path, init),
            Plan::Worktree { projects_dir, source, id, title } => workdir::worktree(&projects_dir, &source, &id, &title),
        }
    }
}

// None defers to the theme when the folder is ready. Antigravity instead
// requires an empty stored value because the exact model ID includes effort.
fn spawn_effort(engine: &str, requested: Option<String>) -> Result<Option<String>, String> {
    let effort = requested.filter(|e| !e.trim().is_empty());
    if engine != "antigravity" {
        return Ok(effort);
    }
    if effort.is_some() {
        return Err("Antigravity effort is part of the model ID. Omit effort.".into());
    }
    Ok(Some(String::new()))
}

impl Manager {
    /// Validate a spawn, decide its folder and prepare it off the actor. The agent appears
    /// when `finish_spawn` runs; an error found here is sent to the requester at once.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_spawn(
        &mut self,
        parent: Option<String>,
        engine: &str,
        model: Option<String>,
        effort: Option<String>,
        title: Option<String>,
        cwd: Option<String>,
        git_init: bool,
        mode: Option<String>,
        origin: Option<&str>,
        profile: Option<crate::protocol::Profile>,
        reply: SpawnReply,
    ) {
        if let Err(e) = self.try_begin_spawn(parent, engine, model, effort, title, cwd, git_init, mode, origin, profile, reply) {
            self.spawn_failed(e.1, e.0);
        }
    }

    /// The spawn could not happen: a delegation's task fails, and whoever asked hears why.
    fn spawn_failed(&mut self, reply: SpawnReply, e: String) {
        if let SpawnReply::Delegate { task, .. } = &reply {
            self.move_task(task, "failed", &e);
        }
        if let SpawnReply::Routine { run, .. } = &reply {
            self.routine_failed(run, &e);
        }
        answer_err(reply, e);
    }

    #[allow(clippy::too_many_arguments)]
    fn try_begin_spawn(
        &mut self,
        parent: Option<String>,
        engine: &str,
        model: Option<String>,
        effort: Option<String>,
        title: Option<String>,
        cwd: Option<String>,
        git_init: bool,
        mode: Option<String>,
        origin: Option<&str>,
        profile: Option<crate::protocol::Profile>,
        reply: SpawnReply,
    ) -> Result<(), (String, SpawnReply)> {
        let parent = parent.and_then(|p| self.store.get(&p).cloned());
        let (engine, model) = if matches!(reply, SpawnReply::Routine { .. }) && engine != "antigravity" {
            // Routine runs already supply the owner's engine and the routine's model.
            if !self.registry.has(engine) {
                return Err((format!("unknown engine {engine}"), reply));
            }
            (engine.to_string(), model.unwrap_or_else(|| Registry::default_model(engine).into()))
        } else {
            let inherit = !matches!(reply, SpawnReply::Delegate { .. });
            let parent_choice = parent.as_ref().map(|p| (p.engine.as_str(), p.model.as_str()));
            match super::choice::resolve(&self.registry.infos(), &self.theme, parent_choice, inherit, engine, model.as_deref()) {
                Ok(pair) => (pair.engine, pair.model),
                Err(e) => return Err((e, reply)),
            }
        };
        let effort = match spawn_effort(&engine, effort) {
            Ok(effort) => effort,
            Err(e) => return Err((e, reply)),
        };
        let id = self.store.new_id(false);
        let t = title.clone().unwrap_or_default();
        let named = cwd.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        let explicit = named.is_some();
        let mut reserved = None;
        let mut plain = false;
        let main_home = matches!(reply, SpawnReply::Ui { main: true, .. }) && parent.is_none() && !explicit;
        let scratch = matches!(reply, SpawnReply::Routine { direct: true, .. });
        let plan = match named.or_else(|| parent.as_ref().map(|p| p.cwd.clone())) {
            // a routine run: the routine's own scratch folder, reused run after run
            Some(path) if scratch => Plan::Direct { path, init: true },
            // the main bot with no project: a home folder of its own under the state dir
            // (it delegates project work to children, which get worktrees of the projects)
            None if main_home => {
                let home = self.state_dir.join("agents").join(&id).join("home");
                if let Err(e) = std::fs::create_dir_all(&home) {
                    return Err((format!("cannot create {}: {e}", home.display()), reply));
                }
                Plan::Direct { path: home.to_string_lossy().to_string(), init: true }
            }
            // no project and no parent: a brand-new project folder
            None => Plan::Fresh { projects_dir: self.projects.path().to_owned(), title: t, id: id.clone() },
            Some(source) => {
                let path = self.projects.path().join(&source).to_string_lossy().to_string();
                let p = std::path::Path::new(&path);
                // A worktree of a git project. A folder named explicitly that is empty is used
                // directly and becomes this agent's new project; a missing one is an error; a
                // folder of files outside git is used as it is (B30, B31).
                let empty = !p.exists() || std::fs::read_dir(p).map(|mut d| d.next().is_none()).unwrap_or(false);
                if workdir::is_workspace(&path) {
                    // a folder of projects (not a repo itself): used as it is, like the main bot's home
                    Plan::Direct { path, init: false }
                } else if explicit && !p.exists() {
                    // never made on the fly (B30): a typo would become a new project
                    return Err((format!("no such folder: {path} (create it first, or leave the folder empty for a new project)"), reply));
                } else if p.is_dir() && !empty && !workdir::in_repo(&path) {
                    // a folder of the user's files outside git: the agent (or child) works in
                    // it directly, never git init-ed and with no worktree; agents share it (B31)
                    plain = true;
                    Plan::Direct { path, init: false }
                } else if explicit && empty {
                    if let Some(o) = self.folder_owner(&path, &id) {
                        let e = format!("{path} is in use by {} ({}); pick another folder", o.title, o.id);
                        return Err((e, reply));
                    }
                    let k = workdir::key(&path);
                    if !self.reserved.insert(k.clone()) {
                        return Err((format!("{path} is being set up for another new agent"), reply));
                    }
                    reserved = Some(k);
                    // git-initialised unless the caller asked for a plain folder
                    Plan::Direct { path, init: git_init }
                } else {
                    Plan::Worktree { projects_dir: self.projects.path().to_owned(), source: path, id: id.clone(), title: t }
                }
            }
        };
        let req = SpawnReq {
            id,
            parent,
            engine,
            model,
            effort,
            title,
            mode,
            origin: origin.map(String::from),
            profile,
            reply,
            reserved,
            plain,
            explicit,
        };
        self.spawning += 1;
        let tx = self.spawn_tx.clone();
        tokio::task::spawn_blocking(move || {
            let wd = plan.run();
            let _ = tx.send(SpawnDone { req, wd });
        });
        Ok(())
    }

    /// The folder is ready (or failed): create the node, start it, answer the requester.
    pub(crate) fn finish_spawn(&mut self, done: SpawnDone) {
        self.spawning -= 1;
        let SpawnDone { req, wd } = done;
        if let Some(k) = &req.reserved {
            self.reserved.remove(k);
        }
        let wd = match wd {
            Ok(wd) => wd,
            Err(e) => return self.spawn_failed(req.reply, format!("could not prepare a folder for the new agent: {e}")),
        };
        let engine = req.engine.as_str();
        let parent = req.parent.as_ref();
        let t = now_ms();
        // Folder preparation runs off the actor. A parent may have moved meanwhile.
        let workspace = if let Some(parent) = parent {
            self.store.get(&parent.id).unwrap_or(parent).workspace
        } else if let SpawnReply::Ui { workspace, .. } = &req.reply {
            *workspace
        } else {
            Default::default()
        };
        let n = TreeNode {
            workspace,
            id: req.id.clone(),
            parent: parent.map(|p| p.id.clone()),
            title: req.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("{} agent", Registry::label(engine))),
            engine: engine.into(),
            model: req.model,
            effort: req.effort.unwrap_or_else(|| self.theme.default_effort.clone()),
            perm_mode: req.mode.or_else(|| parent.map(|p| p.perm_mode.clone())).unwrap_or_else(|| "auto".into()),
            allow_always: parent.map(|p| p.allow_always.clone()).unwrap_or_default(),
            ask_rules: vec![],
            session_id: None,
            status: "idle".into(),
            archived: false,
            readonly: false,
            cwd: wd.cwd,
            created: t,
            updated: t,
            usage: Usage::default(),
            queue: vec![],
            queue_revision: crate::automation::random_hex(12),
            queue_solo: 0,
            queued_images: vec![],
            origin: req.origin,
            project: wd.project,
            branch: wd.branch,
            own_folder: true,
            profile: req.profile,
            context_mark: None,
            main: matches!(req.reply, SpawnReply::Ui { main: true, .. }) && parent.is_none(),
            delegated: matches!(req.reply, SpawnReply::Delegate { .. }),
            codex_perms: None,
            inbox: vec![],
            routine: match &req.reply {
                SpawnReply::Routine { run, .. } => Some(run.clone()),
                _ => None,
            },
            parked: None,
        };
        let id = n.id.clone();
        if n.main {
            self.assign_main(workspace, Some(&id));
        }
        self.store.add(n.clone());
        // Only successful user creations teach automatic mode. Keep the fixed pair
        // intact even when this launch was a one-off override.
        if matches!(req.reply, SpawnReply::Ui { .. }) {
            self.theme.last_agent = Some(crate::protocol::AgentChoice { engine: n.engine.clone(), model: n.model.clone() });
            self.store.save_theme(&self.theme);
        }
        self.agent_count.store(self.store.tree.nodes.len(), Ordering::Relaxed);
        let mut placed = false;
        if let SpawnReply::Ui { section: Some(s), .. } = &req.reply {
            if crate::sections::placeable(&n) {
                // Reveal a successful + creation, even from a folded header. If the
                // section disappeared while starting, fall back to normal placement.
                let layout = &mut self.store.tree.layout;
                placed = layout.section(s).is_some_and(|p| p.workspace == workspace)
                    && layout.place(&id, Some(s), crate::sections::Pos::End).is_ok();
                if placed {
                    let _ = layout.set_collapsed(s, false);
                }
            }
        }
        if !placed && req.explicit && crate::sections::placeable(&n) && n.routine.is_none() {
            let path = n.project.as_deref().unwrap_or(&n.cwd);
            self.store.tree.layout.place_folder(path, &id, workspace);
            placed = true;
        }
        self.emit_tree();
        if placed {
            self.store.mark_dirty();
            self.emit_layout();
        }
        if req.plain {
            let text = format!("Working directly in {}: it is not a git repository, so there is no worktree or branch (nothing was git-initialised), and other agents may work in it too.", n.cwd);
            self.record(&id, json!({"kind": "status", "text": text}));
        }
        self.start(&id, false);
        match req.reply {
            SpawnReply::Ui { client, prompt, request_id, .. } => {
                client.send(&json!({"type": "toast", "level": "info", "text": format!("started {}", n.title)}));
                client.send(&json!({"type": "created", "kind": "agent", "id": id, "request_id": request_id}));
                if let Some(p) = prompt.filter(|p| !p.trim().is_empty()) {
                    if let Err(e) = self.send(&id, p.trim().to_string()) {
                        client.send(&json!({"type": "toast", "level": "error", "text": e}));
                    }
                }
            }
            SpawnReply::Mcp { prompt, reply } => {
                let r = match prompt.map(|p| self.send(&id, p)) {
                    Some(Err(e)) => Err(e),
                    _ => self.need(&id).map(|n| self.node_json(&n)),
                };
                let _ = reply.send(r);
            }
            SpawnReply::Delegate { brief, task, reply } => {
                let _ = reply.send(self.finish_delegate(&id, &brief, &task));
            }
            SpawnReply::Routine { run, text, .. } => self.finish_routine_spawn(&id, &run, &text),
        }
    }
}

fn answer_err(reply: SpawnReply, e: String) {
    match reply {
        SpawnReply::Ui { client, request_id, .. } => {
            client.send(&json!({"type": "toast", "level": "error", "text": e}));
            if let Some(rid) = request_id {
                client.send(&json!({"type": "error", "request_id": rid, "text": e}));
            }
        }
        SpawnReply::Mcp { reply, .. } | SpawnReply::Delegate { reply, .. } => {
            let _ = reply.send(Err(e));
        }
        SpawnReply::Routine { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::spawn_effort;

    #[test]
    fn antigravity_children_and_routines_never_inherit_default_effort() {
        let stored = |engine, request| spawn_effort(engine, request).unwrap().unwrap_or_else(|| "high".into());
        assert_eq!(stored("antigravity", None), "");
        assert_eq!(stored("antigravity", Some(String::new())), "");
        assert!(spawn_effort("antigravity", Some("medium".into())).is_err());
        assert_eq!(stored("codex", None), "high");
        assert_eq!(stored("codex", Some(String::new())), "high");
        assert_eq!(stored("codex", Some("low".into())), "low");
    }
}
