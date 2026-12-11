//! The skills library in the tree (the store is skills.rs): the MCP tools `list_skills`,
//! `load_skill`, `save_skill` and `delete_skill`, the Skills view's ops, and the card the
//! main chat gets whenever a skill is created, changed or deleted (who, why, what changed).
use serde_json::{json, Value};

use super::Manager;
use crate::bus::Client;
use crate::protocol::{now_ms, ClientOp};
use crate::skills::{render, slug_of, Change, Diff};

impl Manager {
    pub(super) fn skills_json(&self) -> Value {
        let list: Vec<Value> = self
            .skills
            .list()
            .into_iter()
            .map(|k| {
                let mut v = json!(k);
                v["uses"] = json!(self.skills.uses(&k.slug));
                v["change"] = json!(self.skills.last_change(&k.slug));
                v
            })
            .collect();
        json!(list)
    }

    pub(super) fn emit_skills(&mut self) {
        let v = json!({"type": "skills", "skills": self.skills_json()});
        self.emit(v);
    }

    /// The catalog block for an agent's system prompt (empty without skills).
    pub(super) fn skill_catalog(&self) -> String {
        self.skills.catalog()
    }

    fn change_by(&self, caller: Option<&str>, why: &str) -> Change {
        let by_title = caller.and_then(|c| self.store.get(c)).map(|n| n.title.clone()).unwrap_or_else(|| "you".into());
        Change { action: String::new(), by: caller.map(String::from), by_title, why: why.trim().to_string(), at: now_ms() }
    }

    /// The card in the main chat (or, without a main bot, the top of the caller's tree). A
    /// child's change also reaches the main bot's engine as a note with its next turn.
    fn skill_card(&mut self, caller: Option<&str>, slug: &str, name: &str, description: &str, action: &str, why: &str, diff: &str) {
        let main = self.store.tree.nodes.iter().find(|n| n.main && !n.archived).map(|n| n.id.clone());
        let Some(chat) = main.or_else(|| caller.and_then(|c| self.root_of(c))) else { return };
        let by_title = caller.and_then(|c| self.store.get(c)).map(|n| n.title.clone());
        self.record(
            &chat,
            json!({"kind": "skill_change", "slug": slug, "name": name, "description": description, "action": action, "by": caller, "by_title": by_title, "why": why, "diff": diff}),
        );
        if let Some(c) = caller.filter(|c| *c != chat) {
            let text = format!("[skill] \"{}\" ({c}) {action} the skill {slug}: {}. Why: {}", by_title.unwrap_or_default(), diff, if why.is_empty() { "not given" } else { why });
            if let Some(m) = self.store.get_mut(&chat) {
                m.inbox.push(json!({"kind": "note", "child": c, "text": text, "wake": false}));
            }
        }
    }

    fn after_save(&mut self, caller: Option<&str>, slug: &str, why: &str, diff: &Diff) {
        let k = self.skills.get(slug);
        let (name, desc) = k.map(|k| (k.name, k.description)).unwrap_or_default();
        self.skill_card(caller, slug, &name, &desc, if diff.created { "created" } else { "updated" }, why, &diff.summary());
        self.emit_skills();
    }

    /// `list_skills`, `load_skill`, `save_skill`, `delete_skill`.
    pub(super) fn skill_call(&mut self, caller: Option<&str>, tool: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        match tool {
            "list_skills" => {
                let q = s("query").map(|q| q.to_lowercase());
                let list: Vec<Value> = self
                    .skills
                    .list()
                    .into_iter()
                    .filter(|k| q.as_ref().is_none_or(|q| format!("{} {} {} {}", k.slug, k.name, k.description, k.when_to_use).to_lowercase().contains(q)))
                    .map(|k| json!({"name": k.slug, "title": k.name, "description": k.description, "when_to_use": k.when_to_use, "files": k.files.len(), "updated": k.updated}))
                    .collect();
                Ok(json!({"dir": self.skills.dir.display().to_string(), "skills": list}))
            }
            "load_skill" => {
                let name = s("name").ok_or("missing required argument: name")?;
                let k = self.skills.get(&name).ok_or_else(|| format!("no such skill: {name} (list_skills shows them)"))?;
                let dir = self.skills.path(&k.slug);
                if let Some(c) = caller {
                    let title = self.store.get(c).map(|n| n.title.clone()).unwrap_or_default();
                    self.skills.record_use(&k.slug, c, &title);
                    self.emit_skills();
                }
                let files: Vec<Value> = k.files.iter().map(|f| json!({"path": f, "abs": dir.join(f).display().to_string()})).collect();
                Ok(json!({"name": k.slug, "title": k.name, "description": k.description, "when_to_use": k.when_to_use, "body": k.body, "dir": dir.display().to_string(), "files": files}))
            }
            "save_skill" => {
                let name = s("name").ok_or("missing required argument: name")?;
                let slug = slug_of(&name)?;
                let old = self.skills.get(&slug);
                let description = s("description").or_else(|| old.as_ref().map(|k| k.description.clone())).ok_or("missing required argument: description (one line: what it does and when to use it)")?;
                let body = s("body").or_else(|| old.as_ref().map(|k| k.body.clone())).ok_or("missing required argument: body (the steps)")?;
                let when = s("when_to_use").or_else(|| old.as_ref().map(|k| k.when_to_use.clone())).unwrap_or_default();
                let title = s("title").or_else(|| old.as_ref().map(|k| k.name.clone())).unwrap_or_else(|| slug.clone());
                let mut files = vec![];
                if let Some(obj) = args.get("files").and_then(|f| f.as_object()) {
                    for (p, c) in obj {
                        files.push((p.clone(), c.as_str().map(String::from)));
                    }
                }
                let why = s("why").unwrap_or_default();
                let diff = self.skills.save(&slug, &render(&title, &description, &when, &body), &files, self.change_by(caller, &why))?;
                self.after_save(caller, &slug, &why, &diff);
                Ok(json!({"ok": true, "name": slug, "created": diff.created, "diff": diff.summary(), "path": self.skills.path(&slug).join("SKILL.md").display().to_string()}))
            }
            "delete_skill" => {
                let name = s("name").ok_or("missing required argument: name")?;
                let k = self.skills.get(&name).ok_or_else(|| format!("no such skill: {name}"))?;
                let why = s("why").unwrap_or_default();
                let n = self.skills.delete(&k.slug, self.change_by(caller, &why))?;
                self.skill_card(caller, &k.slug, &k.name, &k.description, "deleted", &why, &format!("{n} lines removed"));
                self.emit_skills();
                Ok(json!({"ok": true, "name": k.slug}))
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    /// The Skills view: read one, save the whole SKILL.md, delete.
    pub(super) fn skill_op(&mut self, client: &Client, op: ClientOp) -> Result<(), String> {
        match op {
            ClientOp::SkillGet { slug } => {
                let k = self.skills.get(&slug).ok_or_else(|| format!("no such skill: {slug}"))?;
                let text = self.skills.text(&k.slug).unwrap_or_default();
                client.send(&json!({"type": "skill", "slug": k.slug, "text": text, "files": k.files, "dir": self.skills.path(&k.slug).display().to_string()}));
            }
            ClientOp::SkillSave { slug, text, why } => {
                let (meta, _) = crate::skills::parse(&text);
                let slug = match slug.filter(|s| !s.trim().is_empty()) {
                    Some(s) => s,
                    None => slug_of(meta.get("name").map(String::as_str).unwrap_or(""))?,
                };
                let why = why.unwrap_or_default();
                let diff = self.skills.save(&slug, &text, &[], self.change_by(None, &why))?;
                self.after_save(None, &slug, &why, &diff);
                client.send(&json!({"type": "skill_saved", "slug": slug}));
                client.send(&json!({"type": "toast", "level": "info", "text": format!("skill {slug} saved; agents see it in their catalog from their next start")}));
            }
            ClientOp::SkillDelete { slug } => {
                let k = self.skills.get(&slug).ok_or_else(|| format!("no such skill: {slug}"))?;
                let n = self.skills.delete(&k.slug, self.change_by(None, ""))?;
                self.skill_card(None, &k.slug, &k.name, &k.description, "deleted", "", &format!("{n} lines removed"));
                self.emit_skills();
            }
            _ => {}
        }
        Ok(())
    }
}
