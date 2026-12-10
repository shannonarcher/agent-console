//! Skills and draft-PR close-out end to end on the mock engine: the seeded skills library,
//! its catalog in an agent's prompt, a child saving a skill (a card in Main's chat), loads
//! recorded as uses, the Skills view's ops; then a delegated child's work closed out as a
//! draft PR (a stand-in `gh`, a local bare "origin"): pushed branch, PR card in Main's chat,
//! the task in review until the PR is merged.
mod common;

use std::path::Path;
use std::process::Command;

use common::*;
use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn skills_msg(m: &Value) -> Option<&Vec<Value>> {
    (m["type"] == "skills").then(|| m["skills"].as_array()).flatten()
}

fn task_msg<'a>(m: &'a Value, tid: &str) -> Option<&'a Value> {
    (m["type"] == "tasks").then(|| m["tasks"].as_array()).flatten().and_then(|l| l.iter().find(|t| t["id"] == tid))
}

/// A stand-in for the GitHub CLI: signed in, no open PR, `pr create` prints a URL and
/// `pr view` says the PR is an open draft, or merged once a file named `merged` exists.
fn fake_gh(dir: &Path) -> String {
    if cfg!(windows) {
        let p = dir.join("fake-gh.cmd");
        std::fs::write(
            &p,
            "@echo off\r\nif \"%1\"==\"pr\" if \"%2\"==\"list\" (echo [] & exit /b 0)\r\nif \"%1\"==\"pr\" if \"%2\"==\"create\" (echo https://github.com/o/demo/pull/5 & exit /b 0)\r\nif \"%1\"==\"pr\" if \"%2\"==\"view\" if exist \"%~dp0merged\" (echo {\"state\":\"MERGED\",\"isDraft\":true} & exit /b 0)\r\nif \"%1\"==\"pr\" if \"%2\"==\"view\" (echo {\"state\":\"OPEN\",\"isDraft\":true} & exit /b 0)\r\nexit /b 0\r\n",
        )
        .unwrap();
        p.to_string_lossy().to_string()
    } else {
        let p = dir.join("fake-gh");
        std::fs::write(
            &p,
            "#!/bin/sh\ncase \"$1 $2\" in\n\"pr list\") echo '[]';;\n\"pr create\") echo https://github.com/o/demo/pull/5;;\n\"pr view\") if [ -e \"$(dirname \"$0\")/merged\" ]; then echo '{\"state\":\"MERGED\",\"isDraft\":true}'; else echo '{\"state\":\"OPEN\",\"isDraft\":true}'; fi;;\nesac\nexit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p.to_string_lossy().to_string()
    }
}

#[tokio::test]
async fn skills_library_and_draft_pr_closeout() {
    let dir = tempfile::tempdir().unwrap();
    // a project on branch feat/demo with a GitHub-like bare origin
    let project = dir.path().join("projects").join("demo");
    std::fs::create_dir_all(&project).unwrap();
    let origin = dir.path().join("origin.git");
    git(dir.path(), &["init", "-q", "--bare", &origin.to_string_lossy()]);
    git(&project, &["init", "-q", "-b", "feat/demo"]);
    git(&project, &["config", "user.email", "t@example.com"]);
    git(&project, &["config", "user.name", "T"]);
    std::fs::write(project.join("README.md"), "# demo\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "init"]);
    git(&project, &["remote", "add", "origin", &origin.to_string_lossy()]);
    git(&project, &["push", "-q", "-u", "origin", "feat/demo"]);
    let gh = fake_gh(dir.path());
    let srv = start_server_env(dir.path(), "1", &[("GH_BIN", &gh), ("PR_POLL_SECS", "2")]).await;
    let mut ui = Browser::connect(&srv.base).await;

    // ---- the seeded library ----
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    let seeded: Vec<&str> = hello["skills"].as_array().unwrap().iter().map(|k| k["slug"].as_str().unwrap()).collect();
    assert_eq!(seeded, ["draft-pr-closeout", "repo-status-check", "write-a-delegation-brief"]);
    assert!(dir.path().join("skills/repo-status-check/SKILL.md").is_file());
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // the catalog (one line per skill, no bodies) is in what an agent's engine is given
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo hello"})).await;
    let e = ui.wait("main echo", |m| text_has(m, &mid, "ECHO<<")).await;
    let sent = e["event"]["text"].as_str().unwrap();
    assert!(sent.contains("Skills library") && sent.contains("- repo-status-check: Read-only health check"), "{sent}");
    assert!(!sent.contains("## Steps"), "bodies stay out of the prompt");
    ui.wait("main idle", |m| turn_end(m, &mid)).await;

    // ---- a child saves a skill: Main gets a card ----
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "fast echo tweak the readme", "title": "Readme tweak"})).await.unwrap();
    let cid = c["id"].as_str().unwrap().to_string();
    let tid = c["task"].as_str().unwrap().to_string();
    let cwd = c["cwd"].as_str().unwrap().to_string();
    ui.wait("child report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == cid.as_str()).await;
    let err = call(&srv, Some(&cid), "save_skill", json!({"name": "release notes", "why": "x", "body": "steps"})).await.unwrap_err();
    assert!(err.contains("description"), "{err}");
    let r = call(
        &srv,
        Some(&cid),
        "save_skill",
        json!({"name": "Release notes", "description": "Write release notes from the git log.", "when_to_use": "before a release", "body": "1. git log since the last tag\n2. group by area\n3. write it", "why": "did this twice today", "files": {"template.md": "# Release"}}),
    )
    .await
    .unwrap();
    assert_eq!((r["name"].as_str(), r["created"].as_bool()), (Some("release-notes"), Some(true)));
    let card = ui.wait("skill card", |m| ev(m, &mid, "skill_change")).await;
    let e = &card["event"];
    assert_eq!((e["slug"].as_str(), e["action"].as_str(), e["by"].as_str(), e["why"].as_str()), (Some("release-notes"), Some("created"), Some(cid.as_str()), Some("did this twice today")));
    assert_eq!(e["diff"], "new skill, 3 lines, files: template.md");
    ui.wait("skills broadcast", |m| skills_msg(m).is_some_and(|l| l.iter().any(|k| k["slug"] == "release-notes"))).await;

    // ---- loading it: body, helper files, recorded as a use ----
    let k = call(&srv, Some(&mid), "load_skill", json!({"name": "release-notes"})).await.unwrap();
    assert!(k["body"].as_str().unwrap().contains("group by area"));
    assert_eq!(k["files"][0]["path"], "template.md");
    let used = ui.wait("use recorded", |m| skills_msg(m).and_then(|l| l.iter().find(|k| k["slug"] == "release-notes")).is_some_and(|k| k["uses"][0]["agent"] == mid.as_str())).await;
    assert!(skills_msg(&used).is_some());
    let l = call(&srv, Some(&cid), "list_skills", json!({"query": "release"})).await.unwrap();
    assert_eq!(l["skills"].as_array().unwrap().len(), 1);
    assert!(call(&srv, Some(&cid), "load_skill", json!({"name": "nope"})).await.unwrap_err().contains("no such skill"));

    // ---- the Skills view: read, edit in place, delete ----
    ui.send(json!({"op": "skill_get", "slug": "release-notes"})).await;
    let got = ui.wait("skill text", |m| m["type"] == "skill").await;
    let text = got["text"].as_str().unwrap().replace("3. write it", "3. write it\n4. link the PRs");
    ui.send(json!({"op": "skill_save", "slug": "release-notes", "text": text, "why": "PR links help"})).await;
    let card = ui.wait("edit card", |m| ev(m, &mid, "skill_change") && m["event"]["action"] == "updated").await;
    assert_eq!((card["event"]["diff"].as_str(), card["event"]["by"].is_null()), (Some("+1 −0 lines"), true));
    ui.send(json!({"op": "skill_delete", "slug": "release-notes"})).await;
    ui.wait("delete card", |m| ev(m, &mid, "skill_change") && m["event"]["action"] == "deleted").await;
    assert!(!dir.path().join("skills/release-notes").exists());

    // ---- draft-PR close-out ----
    let err = call(&srv, Some(&mid), "open_draft_pr", json!({"title": "Tidy the readme heading", "summary": "x"})).await.unwrap_err();
    assert!(err.contains("own git worktree"), "Main has no worktree: {err}");
    std::fs::write(Path::new(&cwd).join("README.md"), "# Demo\n\nA tiny demo project.\n").unwrap();
    // a bad title and failing checks come back to the child; nothing is pushed
    let o = call(&srv, Some(&cid), "open_draft_pr", json!({"title": "5", "summary": "x"})).await.unwrap();
    assert!(o["state"] == "error" && o["message"].as_str().unwrap().contains("too short"), "{o}");
    let fail = if cfg!(windows) { "exit /b 3" } else { "exit 3" };
    let o = call(&srv, Some(&cid), "open_draft_pr", json!({"title": "Tidy the readme heading", "summary": "x", "checks": [fail]})).await.unwrap();
    assert_eq!(o["state"], "checks_failed", "{o}");
    // B29: the task says why, not "closing out"
    let tasks = call(&srv, Some(&mid), "task_list", json!({})).await.unwrap();
    let t = tasks["tasks"].as_array().unwrap().iter().find(|t| t["owner"] == cid.as_str()).unwrap().clone();
    let upd = t["update"].as_str().unwrap();
    assert!(!upd.contains("closing out") && upd.contains("checks failed"), "{t}");
    assert!(git(&project, &["ls-remote", "--heads", "origin"]).lines().count() == 1, "nothing pushed");
    // the real thing
    let ok = if cfg!(windows) { "exit /b 0" } else { "true" };
    let o = call(
        &srv,
        Some(&cid),
        "open_draft_pr",
        json!({"title": "Tidy the readme heading", "summary": "The readme had a lowercase title and no description.", "changes": ["README.md: title case, one-line description"], "checks": [ok]}),
    )
    .await
    .unwrap();
    assert_eq!(o["state"], "draft", "{o}");
    assert_eq!((o["url"].as_str(), o["number"].as_u64(), o["base"].as_str()), (Some("https://github.com/o/demo/pull/5"), Some(5), Some("feat/demo")));
    assert_eq!((o["files"].as_u64(), o["additions"].as_u64(), o["deletions"].as_u64()), (Some(1), Some(3), Some(1)));
    let branch = o["branch"].as_str().unwrap().to_string();
    assert!(branch.starts_with("agent/"));
    let heads = git(&project, &["ls-remote", "--heads", "origin"]);
    assert!(heads.contains(&format!("refs/heads/{branch}")), "the agent branch is pushed: {heads}");
    assert_eq!(git(&project, &["rev-parse", "origin/feat/demo"]), git(&project, &["rev-parse", "feat/demo"]), "the base is untouched");
    // the card in Main's chat, the task in review with the PR on it
    let card = ui.wait("pr card", |m| ev(m, &mid, "pr")).await;
    let e = &card["event"];
    assert_eq!((e["state"].as_str(), e["child"].as_str(), e["task"].as_str()), (Some("draft"), Some(cid.as_str()), Some(tid.as_str())));
    assert_eq!(e["checks"][0]["ok"], true);
    assert_eq!(e["title"], "Tidy the readme heading");
    let t = ui.wait("review", |m| task_msg(m, &tid).is_some_and(|t| t["status"] == "review")).await;
    assert_eq!(task_msg(&t, &tid).unwrap()["pr"]["url"], "https://github.com/o/demo/pull/5");
    // a later turn of the child does not close the task: it goes back to review
    ui.send(json!({"op": "send", "node": cid, "text": "fast echo what did you change?"})).await;
    ui.wait("child answered", |m| turn_end(m, &cid)).await;
    let t = ui.wait("back in review", |m| task_msg(m, &tid).is_some_and(|t| t["status"] == "review")).await;
    assert!(task_msg(&t, &tid).unwrap()["closed"].is_null());
    // GitHub says merged: the task is done
    std::fs::write(dir.path().join("merged"), "").unwrap();
    let t = ui.wait("merged", |m| task_msg(m, &tid).is_some_and(|t| t["status"] == "done")).await;
    let task = task_msg(&t, &tid).unwrap();
    assert_eq!((task["update"].as_str(), task["pr"]["state"].as_str()), (Some("PR #5 merged"), Some("merged")));
}
