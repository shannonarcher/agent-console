//! Standing docs end to end: an agent edits its doc through the console's MCP tool, the
//! browser sees each change over the websocket, an agent's action needs the user's
//! confirmation before its first run, runs stream their output, a long one can be stopped,
//! and commands that would kill protected ports or processes are refused.
mod common;

use serde_json::{json, Value};

use common::*;

fn doc_of(m: &Value, node: &str) -> bool {
    m["type"] == "doc" && m["node"] == node
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_doc_tool_ui_and_actions() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert!(hello["docs"].is_object(), "hello carries the docs");
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Builder"})).await;
    let t = ui.wait("tree with Builder", |m| node_titled(m, "Builder").is_some()).await;
    let id = node_titled(&t, "Builder").unwrap()["id"].as_str().unwrap().to_string();

    // the agent records its preview link and the command that starts its thing
    let r = call(&srv, Some(&id), "standing_doc", json!({"op": "upsert_link", "label": "Local preview", "url": "localhost:5173"})).await.unwrap();
    assert_eq!(r["doc"]["links"][0]["url"], "http://localhost:5173");
    let m = ui.wait("doc broadcast", |m| doc_of(m, &id)).await;
    assert_eq!(m["doc"]["links"][0]["label"], "Local preview");
    let r = call(&srv, Some(&id), "standing_doc", json!({"op": "upsert_action", "label": "Say hi", "command": "echo standing-ok"})).await.unwrap();
    assert_eq!(r["doc"]["actions"][0]["trusted"], false);
    assert!(r["note"].as_str().unwrap().contains("confirms"));
    call(&srv, Some(&id), "standing_doc", json!({"op": "set_notes", "notes": "Run **Say hi** to check."})).await.unwrap();
    let r = call(&srv, Some(&id), "standing_doc", json!({"op": "read"})).await.unwrap();
    assert_eq!(r["doc"]["notes"], "Run **Say hi** to check.");

    // never: killing a protected process or port
    for cmd in ["taskkill /F /PID 7008", "npx kill-port 4833", "Stop-Process -Name bun"] {
        let e = call(&srv, Some(&id), "standing_doc", json!({"op": "upsert_action", "label": "Bad", "command": cmd})).await.unwrap_err();
        assert!(e.contains("refused"), "{cmd}: {e}");
    }
    // another agent's doc is out of reach (outside its subtree)
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Other"})).await;
    let t = ui.wait("tree with Other", |m| node_titled(m, "Other").is_some()).await;
    let other = node_titled(&t, "Other").unwrap()["id"].as_str().unwrap().to_string();
    let e = call(&srv, Some(&other), "standing_doc", json!({"op": "read", "node": id})).await.unwrap_err();
    assert!(e.contains("outside your subtree"), "{e}");

    // the agent's action asks the user first
    ui.send(json!({"op": "doc_run", "node": id, "action": "x1"})).await;
    let c = ui.wait("confirmation", |m| m["type"] == "doc_confirm").await;
    assert_eq!(c["command"], "echo standing-ok");
    assert!(ui.seen(|m| m["type"] == "doc_run").is_empty(), "nothing ran before the confirmation");
    ui.send(json!({"op": "doc_run", "node": id, "action": "x1", "confirm": true})).await;
    let done = ui.wait("run finished", |m| m["type"] == "doc_run" && m["node"] == id && m["run"]["state"] == "exited").await;
    assert_eq!(done["run"]["code"], 0);
    let out: String = ui
        .seen(|m| m["type"] == "doc_run" && m["action"] == "x1")
        .iter()
        .map(|m| format!("{}{}", m["run"]["out"].as_str().unwrap_or(""), m["append"].as_str().unwrap_or("")))
        .collect();
    assert!(out.contains("standing-ok"), "{out}");
    // confirming marked it trusted (broadcast before the run started)
    let trusted = ui.seen(|m| doc_of(m, &id) && m["doc"]["actions"][0]["trusted"] == true);
    assert_eq!(trusted.len(), 1, "one doc broadcast for the confirmation");

    // confirmed: the next run starts at once; a changed command asks again
    ui.send(json!({"op": "doc_run", "node": id, "action": "x1"})).await;
    ui.wait("second run", |m| m["type"] == "doc_run" && m["run"]["state"] == "running").await;
    ui.wait("second run done", |m| m["type"] == "doc_run" && m["run"]["state"] == "exited").await;
    call(&srv, Some(&id), "standing_doc", json!({"op": "upsert_action", "id": "x1", "label": "Say hi", "command": "echo changed"})).await.unwrap();
    ui.send(json!({"op": "doc_run", "node": id, "action": "x1"})).await;
    let c = ui.wait("asks again", |m| m["type"] == "doc_confirm").await;
    assert_eq!(c["changed"], true);

    // a long-running action stops with its process tree
    let sleep = if cfg!(windows) { "Start-Sleep -Seconds 60" } else { "sleep 60" };
    ui.send(json!({"op": "doc_save", "node": id, "doc": {
        "notes": "Run **Say hi** to check.",
        "links": [{"id": "l1", "label": "Local preview", "url": "http://localhost:5173"}],
        "actions": [{"id": "x1", "label": "Say hi", "command": "echo changed", "cwd": ""}, {"label": "Wait", "command": sleep, "cwd": ""}]
    }})).await;
    let m = ui.wait("user save", |m| doc_of(m, &id) && m["doc"]["actions"].as_array().is_some_and(|a| a.len() == 2)).await;
    assert_eq!(m["doc"]["actions"][0]["trusted"], false, "the agent's changed command stays unconfirmed");
    assert_eq!(m["doc"]["actions"][1]["trusted"], true, "the user's own action is trusted");
    let wid = m["doc"]["actions"][1]["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "doc_run", "node": id, "action": wid})).await;
    ui.wait("wait running", |m| m["type"] == "doc_run" && m["action"] == wid.as_str() && m["run"]["state"] == "running").await;
    ui.send(json!({"op": "doc_stop", "node": id, "action": wid})).await;
    ui.wait("wait stopped", |m| m["type"] == "doc_run" && m["action"] == wid.as_str() && m["run"]["state"] == "stopped").await;

    // saved with the console's state; a new browser gets it in hello
    let saved = std::fs::read_to_string(dir.path().join("standing.json")).unwrap();
    assert!(saved.contains("Local preview"));
    let mut ui2 = Browser::connect(&srv.base).await;
    let h = ui2.wait("hello 2", |m| m["type"] == "hello").await;
    assert_eq!(h["docs"][&id]["links"][0]["url"], "http://localhost:5173");
    assert!(h["doc_runs"].as_array().unwrap().iter().any(|r| r["action"] == wid.as_str() && r["run"]["state"] == "stopped"));
}
