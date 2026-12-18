//! Per-agent ask rules on the mock engine: a matching request gets a card in auto mode,
//! children and routine runs follow their ancestors' rules, removing a rule lets a waiting
//! card through, and (ROUTINE_CARD_TIMEOUT_MINUTES) a routine run stuck on a card is stopped
//! and marked failed instead of blocking its next fire.
mod common;

use common::*;
use serde_json::{json, Value};

fn approval(m: &Value, node: &str, status: &str) -> bool {
    ev(m, node, "approval") && m["event"]["status"] == status
}

#[tokio::test]
async fn ask_rules_ask_in_auto_mode() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server_with(dir.path(), "1", &[("ROUTINE_CARD_TIMEOUT_MINUTES", "0.05")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Boss", "mode": "auto"})).await;
    let t = ui.wait("boss", |m| node_titled(m, "Boss").is_some()).await;
    let boss = node_titled(&t, "Boss").unwrap()["id"].as_str().unwrap().to_string();

    // no rule: auto mode runs it
    ui.send(json!({"op": "send", "node": boss, "text": "fast approve"})).await;
    let a = ui.wait("auto", |m| ev(m, &boss, "approval")).await;
    assert_eq!((a["event"]["status"].as_str(), a["event"]["by"].as_str()), (Some("allowed"), Some("auto")));
    ui.wait("turn end", |m| turn_end(m, &boss)).await;

    // a bad rule is refused; a good one is saved on the node
    ui.send(json!({"op": "ask_rules", "node": boss, "rules": ["bun test (", "x"], "request_id": "bad"})).await;
    let e = ui.wait("bad rule", |m| m["type"] == "error" && m["request_id"] == "bad").await;
    assert!(e["text"].as_str().unwrap().contains("not a valid regular expression"), "{e}");
    ui.send(json!({"op": "ask_rules", "node": boss, "rules": [r"^bun\s+test", " ", "mcp__*__create_*"]})).await;
    let t = ui.wait("saved", |m| node_titled(m, "Boss").is_some_and(|n| n["ask_rules"].as_array().is_some_and(|r| r.len() == 2))).await;
    assert_eq!(node_titled(&t, "Boss").unwrap()["ask_rules"], json!([r"^bun\s+test", "mcp__*__create_*"]));

    // now it asks, in auto mode, and the card names the rule
    ui.send(json!({"op": "send", "node": boss, "text": "fast approve"})).await;
    let c = ui.wait("card", |m| approval(m, &boss, "pending")).await;
    assert_eq!(c["event"]["reason"], "matches an ask rule");
    assert_eq!(c["event"]["rule"], r"^bun\s+test");
    // the user answers it as usual
    let id = c["event"]["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "approve", "node": boss, "id": id, "decision": "allow"})).await;
    ui.wait("allowed by the user", |m| m["type"] == "update" && m["node"] == boss.as_str() && m["event"]["status"] == "allowed").await;
    ui.wait("turn end 2", |m| turn_end(m, &boss)).await;

    // a child follows its parent's rules
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Kid", "parent": boss, "prompt": "fast approve"})).await;
    let t = ui.wait("kid", |m| node_titled(m, "Kid").is_some()).await;
    let kid = node_titled(&t, "Kid").unwrap()["id"].as_str().unwrap().to_string();
    let c = ui.wait("kid card", |m| approval(m, &kid, "pending")).await;
    assert_eq!(c["event"]["rule"], r"^bun\s+test");
    // removing the rule lets the waiting card through (auto mode)
    ui.send(json!({"op": "ask_rules", "node": boss, "rules": []})).await;
    ui.wait("released", |m| m["type"] == "update" && m["node"] == kid.as_str() && m["event"]["status"] == "allowed" && m["event"]["by"] == "auto").await;
    ui.wait("kid turn end", |m| turn_end(m, &kid)).await;

    // a routine run stuck on a card is stopped after the timeout and its run marked failed
    ui.send(json!({"op": "ask_rules", "node": boss, "rules": [r"^bun\s+test"]})).await;
    let r = call(&srv, Some(&boss), "routine_create", json!({"name": "Tests", "prompt": "fast approve", "in_minutes": 0.01})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    let done = ui
        .wait("run failed", |m| {
            m["type"] == "routines"
                && m["routines"].as_array().unwrap().iter().any(|r| r["id"] == rid.as_str() && r["runs"].as_array().unwrap().last().is_some_and(|x| x["outcome"] == "failed"))
        })
        .await;
    let run = done["routines"].as_array().unwrap().iter().find(|r| r["id"] == rid.as_str()).unwrap()["runs"].as_array().unwrap().last().unwrap().clone();
    assert!(run["summary"].as_str().unwrap().contains("waited 3 s") && run["summary"].as_str().unwrap().contains("for an answer nobody gave"), "{run}");
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}
