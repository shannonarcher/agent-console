//! Typed memory facts and the user's own task list, end to end on the mock engine: the
//! memory tools with their scopes (user facts from top-level agents, a child's own facts),
//! the facts block in a new session's context and live in the next message of an agent that
//! is already running, the Memory tab's Facts section, and user-scope tasks with due dates.
mod common;

use common::*;
use serde_json::{json, Value};

fn tasks_msg(m: &Value) -> Option<&Vec<Value>> {
    (m["type"] == "tasks").then(|| m["tasks"].as_array()).flatten()
}

#[tokio::test]
async fn facts_are_shared_scoped_and_reach_every_session() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Other"})).await;
    let t = ui.wait("other", |m| node_titled(m, "Other").is_some()).await;
    let oid = node_titled(&t, "Other").unwrap()["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Kid", "parent": mid})).await;
    let t = ui.wait("kid", |m| node_titled(m, "Kid").is_some()).await;
    let kid = node_titled(&t, "Kid").unwrap()["id"].as_str().unwrap().to_string();
    // Other is running before any fact exists
    ui.send(json!({"op": "send", "node": oid, "text": "fast echo warmup"})).await;
    let e = ui.wait("warmup", |m| text_has(m, &oid, "ECHO<<")).await;
    assert!(!e["event"]["text"].as_str().unwrap().contains("Memory facts"), "no facts, no block");
    ui.wait("warmup done", |m| turn_end(m, &oid)).await;

    // ---- remember: a top-level agent saves user facts; types are checked ----
    let r = call(&srv, Some(&mid), "memory_remember", json!({"text": "Use bun instead of npx", "type": "behavior"})).await.unwrap();
    let f1 = r["fact"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["fact"]["scope"], "user");
    assert_eq!(r["fact"]["source"]["engine"], "mock");
    let err = call(&srv, Some(&mid), "memory_remember", json!({"text": "x", "type": "secret"})).await.unwrap_err();
    assert!(err.contains("type must be one of"), "{err}");
    call(&srv, Some(&mid), "memory_remember", json!({"text": "Morgan leads the design team", "type": "person"})).await.unwrap();
    // a coding child keeps its own facts, and cannot write user ones
    let err = call(&srv, Some(&kid), "memory_remember", json!({"text": "Prefers tabs", "type": "behavior", "scope": "user"})).await.unwrap_err();
    assert!(err.contains("only top-level agents"), "{err}");
    let r = call(&srv, Some(&kid), "memory_remember", json!({"text": "The fix lives in src/facts.rs", "type": "workstream", "scope": "agent"})).await.unwrap();
    assert_eq!(r["fact"]["scope"], format!("agent:{kid}"));
    let kf = r["fact"]["id"].as_str().unwrap().to_string();

    // ---- recall: FTS over what each agent can see ----
    let r = call(&srv, Some(&kid), "memory_recall", json!({"query": "bun"})).await.unwrap();
    assert_eq!(r["facts"][0]["id"], f1.as_str(), "a child sees user facts");
    let r = call(&srv, Some(&kid), "memory_recall", json!({"query": "facts.rs"})).await.unwrap();
    assert_eq!(r["facts"].as_array().unwrap().len(), 1);
    let r = call(&srv, Some(&mid), "memory_recall", json!({"query": "facts.rs"})).await.unwrap();
    assert!(r["facts"].as_array().unwrap().is_empty(), "another agent's own facts stay its own");
    let err = call(&srv, Some(&mid), "memory_forget", json!({"id": kf})).await.unwrap_err();
    assert!(err.contains("no such fact"), "{err}");
    let r = call(&srv, Some(&oid), "memory_list", json!({"type": "person"})).await.unwrap();
    assert_eq!(r["facts"].as_array().unwrap().len(), 1);
    let err = call(&srv, Some(&kid), "memory_forget", json!({"id": f1})).await.unwrap_err();
    assert!(err.contains("only top-level agents"), "{err}");

    // ---- context: a running agent hears the new facts with its next message ----
    ui.send(json!({"op": "send", "node": oid, "text": "fast echo after"})).await;
    let e = ui.wait("other update", |m| text_has(m, &oid, "ECHO<<") && text_has(m, &oid, "after")).await;
    let t = e["event"]["text"].as_str().unwrap();
    assert!(t.contains("[memory updated]") && t.contains("Memory facts") && t.contains("Use bun instead of npx") && t.contains("Morgan"), "{t}");
    ui.wait("other done", |m| turn_end(m, &oid)).await;
    // the writer's own session is not told what it just wrote
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo mine"})).await;
    let e = ui.wait("main echo", |m| text_has(m, &mid, "ECHO<<") && text_has(m, &mid, "mine")).await;
    assert!(!e["event"]["text"].as_str().unwrap().contains("[memory updated]"), "{e}");
    ui.wait("main done", |m| turn_end(m, &mid)).await;
    // a new session starts with the block in its context; a coding child gets behaviors only
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Fresh", "prompt": "fast echo hi"})).await;
    let t = ui.wait("fresh", |m| node_titled(m, "Fresh").is_some()).await;
    let fid = node_titled(&t, "Fresh").unwrap()["id"].as_str().unwrap().to_string();
    let e = ui.wait("fresh echo", |m| text_has(m, &fid, "ECHO<<")).await;
    let t = e["event"]["text"].as_str().unwrap();
    assert!(t.contains("Memory facts") && t.contains(&format!("[{f1}] Use bun")) && t.contains("People:"), "{t}");
    ui.send(json!({"op": "send", "node": kid, "text": "fast echo kid"})).await;
    let e = ui.wait("kid echo", |m| text_has(m, &kid, "ECHO<<")).await;
    let t = e["event"]["text"].as_str().unwrap();
    assert!(t.contains("Use bun instead of npx") && !t.contains("Morgan"), "children get the behavior rules only: bun={} morgan={} tail={}", t.contains("Use bun"), t.contains("Morgan"), &t[t.len().saturating_sub(1500)..]);

    // ---- the Memory tab: list, save and forget as the user ----
    ui.send(json!({"op": "facts_list", "node": oid})).await;
    let l = ui.wait("facts", |m| m["type"] == "facts").await;
    assert_eq!(l["facts"].as_array().unwrap().len(), 2, "{l}");
    ui.send(json!({"op": "fact_save", "node": oid, "kind": "user_profile", "scope": "user", "text": "Lives in Example City"})).await;
    ui.wait("saved", |m| m["type"] == "facts" && m["facts"].as_array().unwrap().iter().any(|f| f["text"] == "Lives in Example City" && f["source"]["engine"] == "user")).await;
    ui.send(json!({"op": "fact_save", "node": oid, "kind": "note", "scope": "agent", "text": "Other's own note"})).await;
    let s = ui.wait("own note", |m| m["type"] == "facts" && m["facts"].as_array().unwrap().iter().any(|f| f["text"] == "Other's own note")).await;
    let own = s["facts"].as_array().unwrap().iter().find(|f| f["text"] == "Other's own note").unwrap().clone();
    assert_eq!(own["scope"], format!("agent:{oid}"));
    ui.send(json!({"op": "fact_forget", "node": oid, "id": own["id"]})).await;
    ui.wait("forgot", |m| m["type"] == "facts" && !m["facts"].as_array().unwrap().iter().any(|f| f["text"] == "Other's own note")).await;
    ui.wait("broadcast", |m| m["type"] == "facts_changed").await;
    // facts live in plain files under state/memory
    let log = std::fs::read_to_string(dir.path().join("memory").join("facts.jsonl")).unwrap();
    assert!(log.contains("Use bun instead of npx") && log.contains("\"op\":\"forget\""));
}

#[tokio::test]
async fn user_tasks_are_shared_with_due_dates() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Other"})).await;
    let t = ui.wait("other", |m| node_titled(m, "Other").is_some()).await;
    let oid = node_titled(&t, "Other").unwrap()["id"].as_str().unwrap().to_string();

    let r = call(&srv, Some(&mid), "task_create", json!({"title": "Return the broken keyboard half", "scope": "user", "due": "2026-12-18"})).await.unwrap();
    let tid = r["id"].as_str().unwrap().to_string();
    assert_eq!(r["scope"], "user");
    assert_eq!(r["due"], "2026-12-18");
    assert_eq!(r["status"], "queued");
    assert!(r["owner"].is_null());
    let err = call(&srv, Some(&mid), "task_create", json!({"title": "x", "scope": "user", "due": "Friday"})).await.unwrap_err();
    assert!(err.contains("YYYY-MM-DD"), "{err}");
    // another tree sees and updates the user's list; its own tree tasks stay apart
    let l = call(&srv, Some(&oid), "task_list", json!({"scope": "user"})).await.unwrap();
    assert!(l["tasks"].as_array().unwrap().iter().any(|t| t["id"] == tid.as_str()));
    let u = call(&srv, Some(&oid), "task_update", json!({"task": tid, "update": "label printed", "due": "2026-12-19"})).await.unwrap();
    assert_eq!(u["due"], "2026-12-19");
    let own = call(&srv, Some(&oid), "task_create", json!({"title": "Own work"})).await.unwrap();
    let l = call(&srv, Some(&mid), "task_list", json!({"scope": "tree"})).await.unwrap();
    assert!(!l["tasks"].as_array().unwrap().iter().any(|t| t["id"] == own["id"] || t["id"] == tid.as_str()), "{l}");
    // the user adds one from the Mine view and checks it off
    ui.send(json!({"op": "task_add", "title": "Book the hospital tour", "due": "2026-12-16"})).await;
    let m = ui.wait("added", |m| tasks_msg(m).is_some_and(|ts| ts.iter().any(|t| t["title"] == "Book the hospital tour"))).await;
    let added = tasks_msg(&m).unwrap().iter().find(|t| t["title"] == "Book the hospital tour").unwrap().clone();
    assert_eq!(added["scope"], "user");
    ui.send(json!({"op": "task_close", "id": added["id"]})).await;
    ui.wait("done", |m| tasks_msg(m).is_some_and(|ts| ts.iter().any(|t| t["id"] == added["id"] && t["status"] == "done"))).await;
}
