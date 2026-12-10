//! Cleaning up finished children, end to end on the mock engine with a real git repo and a
//! bare "origin": the main bot's `archive_finished` (dry run and for real), the agent list's
//! preview and apply, "Done, archive" from a card, worktrees removed only when everything
//! is on the remote and re-added on restore, and the auto pass after the grace period.
//! Children that are working, have uncommitted changes or unpushed commits are kept.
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

fn ids(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect()
}

fn reason(v: &Value, id: &str) -> String {
    v["kept"].as_array().unwrap().iter().find(|x| x["id"] == id).map(|x| x["reason"].as_str().unwrap().to_string()).unwrap_or_default()
}

fn node<'a>(m: &'a Value, id: &str) -> Option<&'a Value> {
    (m["type"] == "tree").then(|| m["tree"].as_array()).flatten().and_then(|t| t.iter().find(|n| n["id"] == id))
}

#[tokio::test]
async fn finished_children_are_archived_and_nothing_is_lost() {
    let dir = tempfile::tempdir().unwrap();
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
    let srv = start_server_env(dir.path(), "1", &[("AUTO_ARCHIVE_TICK_SECS", "1")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert_eq!((hello["theme"]["auto_archive"].as_bool(), hello["theme"]["archive_after_min"].as_u64()), (Some(true), Some(10)), "on by default, 10 minutes");
    ui.send(json!({"op": "theme", "settings": {"auto_archive": false}})).await;
    ui.wait("auto off", |m| m["type"] == "hello" && m["theme"]["auto_archive"] == false).await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // four children: done and clean (a), done but dirty (b), done with a local commit (c),
    // waiting on the user's approval (d)
    let mut kids = vec![];
    for (title, brief) in [("Clean", "fast echo look around"), ("Dirty", "fast echo tidy"), ("Local commit", "fast echo commit"), ("Asking", "fast approve the tests")] {
        let mode = if title == "Asking" { "ask" } else { "auto" };
        let c = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": brief, "title": title, "mode": mode})).await.unwrap();
        kids.push((c["id"].as_str().unwrap().to_string(), c["cwd"].as_str().unwrap().to_string(), c["branch"].as_str().unwrap().to_string()));
    }
    let [(a, acwd, abranch), (b, bcwd, _), (c, ccwd, cbranch), (d, _, _)] = <[_; 4]>::try_from(kids).unwrap();
    for id in [&a, &b, &c] {
        ui.wait("report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == id.as_str()).await;
    }
    std::fs::write(Path::new(&bcwd).join("notes.txt"), "draft\n").unwrap();
    std::fs::write(Path::new(&ccwd).join("c.txt"), "work\n").unwrap();
    git(Path::new(&ccwd), &["add", "-A"]);
    git(Path::new(&ccwd), &["commit", "-q", "-m", "local work"]);

    // ---- the main bot's dry run: only the clean one would go ----
    let r = call(&srv, Some(&mid), "archive_finished", json!({"dry_run": true})).await.unwrap();
    assert_eq!(ids(&r, "would_archive"), [a.clone()], "{r}");
    assert_eq!(reason(&r, &b), "uncommitted changes (notes.txt)");
    assert_eq!(reason(&r, &c), "1 commit not pushed");
    assert_eq!(reason(&r, &d), "waiting on you", "{r}");
    assert_eq!(r["would_archive"][0]["worktree"], "removed", "its HEAD is on origin and it is clean");
    let err = call(&srv, Some(&a), "archive_finished", json!({"node": mid})).await.unwrap_err();
    assert!(err.contains("not one of your descendants"), "{err}");

    // ---- the agent list's preview and apply ----
    ui.send(json!({"op": "cleanup_preview"})).await;
    let p = ui.wait("preview", |m| m["type"] == "cleanup_preview").await;
    let items = p["items"].as_array().unwrap();
    let ok: Vec<&str> = items.iter().filter(|i| i["ok"] == true).map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ok, [a.as_str()]);
    assert_eq!(items.len(), 4, "every live child is listed, with why it stays");
    ui.send(json!({"op": "cleanup_apply", "ids": [a, b]})).await;
    let toast = ui.wait("applied", |m| m["type"] == "toast" && m["text"].as_str().unwrap_or("").starts_with("archived")).await;
    assert!(toast["text"].as_str().unwrap().contains("archived 1 finished agent; kept 1"), "{toast}");
    let tr = ui.wait("a parked", |m| node(m, &a).is_some_and(|n| n["archived"] == true && n["parked"].is_string())).await;
    assert_eq!(node(&tr, &a).unwrap()["status"], "ended", "its process stopped");
    assert!(!Path::new(&acwd).exists(), "its worktree is gone");
    assert!(git(&project, &["branch", "--list", &abranch]).contains(&abranch), "its branch stays");
    assert!(node(&tr, &b).is_some_and(|n| n["archived"] != true), "the dirty one stays");
    let st = call(&srv, Some(&mid), "read_transcript", json!({"node": a, "limit": 50})).await.unwrap();
    assert!(st["events"].as_array().unwrap().len() > 3, "its transcript stays");
    assert_eq!(ui.seen(|m| ev(m, &mid, "status") && m["event"]["text"].as_str().unwrap_or("").contains("archived finished child \"Clean\"")).len(), 1, "a note in Main");

    // ---- "Done, archive" on a card: refused only while the child is at work; a local
    // commit keeps its worktree, once pushed the worktree goes ----
    ui.send(json!({"op": "archive_done", "node": d})).await;
    let t = ui.wait("refused", |m| m["type"] == "toast" && m["level"] == "error").await;
    assert!(t["text"].as_str().unwrap().contains("waiting on you"), "{t}");
    ui.send(json!({"op": "archive_done", "node": c})).await;
    ui.wait("c archived", |m| node(m, &c).is_some_and(|n| n["archived"] == true && n["parked"].is_null())).await;
    ui.wait("c kept", |m| ev(m, &c, "status") && m["event"]["text"].as_str().unwrap_or("").contains("kept: 1 commit not pushed")).await;
    assert!(Path::new(&ccwd).join("c.txt").is_file(), "its worktree stays");
    ui.send(json!({"op": "restore", "node": c})).await;
    ui.wait("c back", |m| node(m, &c).is_some_and(|n| n["archived"] == false)).await;
    git(Path::new(&ccwd), &["push", "-q", "origin", &cbranch]);
    ui.send(json!({"op": "archive_done", "node": c})).await;
    ui.wait("c parked", |m| node(m, &c).is_some_and(|n| n["archived"] == true && n["parked"].is_string())).await;
    assert!(!Path::new(&ccwd).exists());

    // ---- restore: the worktree is back on its branch, with its work ----
    ui.send(json!({"op": "restore", "node": c})).await;
    let tr = ui.wait("restored", |m| node(m, &c).is_some_and(|n| n["archived"] == false && n["parked"].is_null())).await;
    assert!(node(&tr, &c).is_some());
    assert!(Path::new(&ccwd).join("c.txt").is_file(), "the worktree is back with the child's commit");
    assert_eq!(git(Path::new(&ccwd), &["rev-parse", "--abbrev-ref", "HEAD"]), cbranch);

    // ---- the auto pass: on, no grace; the dirty one goes once it is clean, the asking one stays ----
    std::fs::remove_file(Path::new(&bcwd).join("notes.txt")).unwrap();
    ui.send(json!({"op": "theme", "settings": {"auto_archive": true, "archive_after_min": 0}})).await;
    ui.wait("b auto-archived", |m| node(m, &b).is_some_and(|n| n["archived"] == true)).await;
    ui.wait("c auto-archived again", |m| node(m, &c).is_some_and(|n| n["archived"] == true)).await;
    ui.drain_for(std::time::Duration::from_secs(3)).await;
    let st = call(&srv, Some(&mid), "get_agent", json!({"node": d})).await.unwrap();
    assert_eq!(st["archived"], false, "a child waiting on the user is never archived");
    assert!(call(&srv, Some(&mid), "get_agent", json!({"node": mid})).await.unwrap()["archived"] == false, "Main is never archived");

    // ---- delete: an empty worktree goes with its branch; one with work stays ----
    let e = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "fast echo nothing", "title": "Empty"})).await.unwrap();
    let (e, ecwd, ebranch) = (e["id"].as_str().unwrap().to_string(), e["cwd"].as_str().unwrap().to_string(), e["branch"].as_str().unwrap().to_string());
    ui.wait("e report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == e.as_str()).await;
    ui.send(json!({"op": "delete", "node": e})).await;
    let t = ui.wait("e dropped", |m| m["type"] == "toast" && m["text"].as_str().unwrap_or("").starts_with("Deleted:")).await;
    assert!(t["text"].as_str().unwrap().contains("removed its empty worktree"), "{t}");
    assert!(!Path::new(&ecwd).exists());
    assert!(git(&project, &["branch", "--list", &ebranch]).is_empty(), "its branch is gone");
    ui.send(json!({"op": "restore", "node": c})).await;
    ui.wait("c live", |m| node(m, &c).is_some_and(|n| n["archived"] == false)).await;
    ui.send(json!({"op": "delete", "node": c})).await;
    let t = ui.wait("c kept", |m| m["type"] == "toast" && m["text"].as_str().unwrap_or("").starts_with("Deleted:")).await;
    assert!(t["text"].as_str().unwrap().contains("commits of its own"), "{t}");
    assert!(git(&project, &["branch", "--list", &cbranch]).contains(&cbranch));
}
