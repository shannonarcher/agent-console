//! Spawning into folders: a missing folder makes no agent (B30), and a plain folder that is
//! not a git repository is used as it is, never git init-ed (B31).
mod common;

use std::time::Duration;

use common::*;
use serde_json::json;

#[tokio::test]
async fn missing_and_plain_folders() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;

    // B30: a folder that does not exist: an error, no agent, and the folder is not made
    let missing = dir.path().join("projects").join("does-not-exist");
    ui.send(json!({"op": "spawn", "parent": null, "engine": "mock", "title": "ghost", "cwd": missing, "mode": "auto", "prompt": "fast"})).await;
    let t = ui.wait("error", |m| m["type"] == "toast" && m["level"] == "error").await;
    assert!(t["text"].as_str().unwrap().contains("no such folder"), "{t}");
    ui.drain_for(Duration::from_millis(500)).await;
    let all = call(&srv, None, "list_agents", json!({})).await.unwrap();
    assert!(!all.to_string().contains("ghost"), "no agent for a missing folder: {all}");
    assert!(!missing.exists(), "the folder was not made");

    // B31: a plain folder of the user's files: used as it is, never git init-ed
    let plain = dir.path().join("projects").join("scratch-notes");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("todo.md"), "- buy milk
").unwrap();
    ui.send(json!({"op": "spawn", "parent": null, "engine": "mock", "title": "notes", "cwd": plain, "mode": "auto", "prompt": "fast"})).await;
    let n = ui.wait("notes", |m| node_titled(m, "notes").is_some()).await;
    let node = node_titled(&n, "notes").unwrap().clone();
    let cwd = node["cwd"].as_str().unwrap().to_lowercase();
    assert!(cwd.ends_with("scratch-notes"), "works in the folder itself, not a worktree: {node}");
    ui.drain_for(Duration::from_millis(1500)).await;
    assert!(!plain.join(".git").exists(), "the folder was git init-ed");
    assert!(plain.join("todo.md").exists());
    assert!(node["branch"].is_null(), "{node}");
    let nid = node["id"].as_str().unwrap().to_string();
    let note = ui.wait("said so", |m| ev(m, &nid, "status") && m["event"]["text"].as_str().is_some_and(|t| t.contains("not a git repository"))).await;
    assert!(note["event"]["text"].as_str().unwrap().contains("no worktree or branch"), "{note}");
    // a second agent in the same plain folder works there too (no worktree to give it)
    ui.send(json!({"op": "spawn", "parent": null, "engine": "mock", "title": "notes two", "cwd": plain, "mode": "auto", "prompt": "fast echo hi"})).await;
    let n2 = ui.wait("notes two", |m| node_titled(m, "notes two").is_some()).await;
    let id2 = node_titled(&n2, "notes two").unwrap()["id"].as_str().unwrap().to_string();
    ui.wait("it ran", |m| turn_end(m, &id2)).await;
    // a child delegated into a plain-folder project works in it directly too
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "scratch-notes", "brief": "fast echo tidy the notes", "title": "Tidy"})).await.unwrap();
    assert!(c["cwd"].as_str().unwrap().to_lowercase().ends_with("scratch-notes") && c["branch"].is_null(), "{c}");
    let cid = c["id"].as_str().unwrap().to_string();
    ui.wait("child report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == cid.as_str()).await;
    assert!(!plain.join(".git").exists() && !plain.join(".gitignore").exists(), "never git init-ed");
}

/// B33: a key pasted into a chat is masked in the stored transcript, in what browsers get
/// and in history search.
#[tokio::test]
async fn pasted_keys_are_masked() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    let key = format!("sk-ant-api03-{}", "Zq7".repeat(15));
    ui.send(json!({"op": "send", "node": mid, "text": format!("fast echo here is the key {key} keep it")})).await;
    let shown = ui.wait("user message", |m| ev(m, &mid, "user")).await;
    assert!(!shown.to_string().contains(&key) && shown.to_string().contains("[redacted]"), "{shown}");
    ui.wait("reply", |m| turn_end(m, &mid)).await;
    let file = std::fs::read_to_string(dir.path().join(format!("{mid}.jsonl"))).unwrap();
    assert!(!file.contains(&key), "the transcript keeps no key");
    assert!(file.contains("sk-ant-api…[redacted]"));
    let hits = call(&srv, Some(&mid), "history_search", json!({"query": "Zq7Zq7Zq7Zq7"})).await.unwrap();
    assert!(!hits.to_string().contains(&key), "{hits}");
    // the browser's search for the key itself: no hit shows it, nor the echoed query
    ui.send(json!({"op": "history_search", "node": mid, "query": key})).await;
    let r = ui.wait("hits", |m| m["type"] == "history_hits").await;
    assert!(!r.to_string().contains(&key), "{r}");
    let hits = call(&srv, Some(&mid), "history_search", json!({"query": "key keep"})).await.unwrap();
    assert!(!hits["hits"].as_array().unwrap().is_empty() && !hits.to_string().contains(&key), "{hits}");
}
