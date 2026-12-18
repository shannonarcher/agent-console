//! The main bot and delegation, end to end on the mock engine: the main bot delegates
//! (MCP `delegate`, with the bot's node as the caller), children work in their own git
//! worktrees, their reports come back up into the parent's chat and wake it, grandchildren
//! report through their parent, the user steps in on a child, the parent steers children
//! with message/stop/resume, and memory is injected and kept live.
mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};

#[tokio::test]
async fn main_bot_delegates_and_reports_climb_the_tree() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("demo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("README.md"), "# demo\n").unwrap();
    init_repo(&project);
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;

    // ---- the main bot: a home folder of its own, marked in the tree ----
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let main = node_titled(&t, "Main").unwrap().clone();
    let mid = main["id"].as_str().unwrap().to_string();
    assert_eq!(main["main"], true);
    assert!(same_path(main["cwd"].as_str().unwrap(), &dir.path().join("agents").join(&mid).join("home")), "{main}");
    // a child cannot be the main bot; a second top-level one takes the role over
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Kid", "parent": mid, "main": true})).await;
    ui.wait("refused", |m| m["type"] == "toast" && m["text"].as_str().unwrap().contains("top-level")).await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Other", "main": true})).await;
    let t = ui.wait("other", |m| node_titled(m, "Other").is_some()).await;
    let oid = node_titled(&t, "Other").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(node_titled(&t, "Other").unwrap()["main"], true);
    assert!(node_titled(&t, "Main").unwrap().get("main").is_none_or(|v| v == false), "only one main bot");
    ui.send(json!({"op": "set_main", "node": mid, "main": true})).await;
    let t = ui.wait("main again", |m| m["type"] == "tree" && node_titled(m, "Main").is_some_and(|n| n["main"] == true)).await;
    assert!(node_titled(&t, "Other").unwrap().get("main").is_none_or(|v| v == false));

    // the role and the memory are in what the main bot's engine is given
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo hello"})).await;
    let e = ui.wait("main echo", |m| text_has(m, &mid, "ECHO<<")).await;
    let sent = e["event"]["text"].as_str().unwrap();
    assert!(sent.contains("You are the user's main bot"), "{sent}");
    assert!(sent.contains("## Behavior rules"), "memory template in the prompt: {sent}");
    ui.wait("main idle", |m| turn_end(m, &mid)).await;

    // ---- delegate: a child in its own worktree, briefed, returns at once ----
    let err = call(&srv, Some(&mid), "delegate", json!({"brief": "x", "project": "nope"})).await.unwrap_err();
    assert!(err.contains("no such project folder"), "{err}");
    let err = call(&srv, Some(&mid), "delegate", json!({"brief": "x"})).await.unwrap_err();
    assert!(err.contains("name the project"), "the main bot has no project of its own: {err}");
    ui.send(json!({"op":"theme","settings":{"default_engine":"mock","default_model":"mock-fast"}})).await;
    ui.wait("fixed model", |m| m["type"] == "hello" && m["theme"]["fixed_default"] == true).await;
    let c1 = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "Fix the echo bug in the README fast", "title": "Fix README"})).await.unwrap();
    let cid = c1["id"].as_str().unwrap().to_string();
    assert_eq!(c1["parent"], mid.as_str());
    assert_eq!(c1["delegated"], true);
    assert_eq!(c1["model"], "mock-fast");
    assert!(c1["branch"].as_str().unwrap().starts_with("agent/"), "{c1}");
    assert!(!same_path(c1["cwd"].as_str().unwrap(), &project), "a worktree, never the main checkout");
    assert!(std::path::Path::new(c1["cwd"].as_str().unwrap()).join("README.md").exists());
    // the parent's chat has the delegation card, the child its brief from the parent
    let card = ui.wait("card", |m| ev(m, &mid, "delegation")).await;
    assert_eq!(card["event"]["child"], cid.as_str());
    let brief = ui.wait("brief", |m| ev(m, &cid, "user")).await;
    assert_eq!(brief["event"]["text"], "[from Main] Fix the echo bug in the README fast");
    // the child's engine was told it reports to its parent
    let e = ui.wait("child echo", |m| text_has(m, &cid, "ECHO<<")).await;
    assert!(e["event"]["text"].as_str().unwrap().contains("You were delegated a task by \"Main\""));

    // ---- the report comes up and wakes the parent, which relays it ----
    let rep = ui.wait("report", |m| ev(m, &mid, "child_report")).await;
    assert_eq!(rep["event"]["child"], cid.as_str());
    assert_eq!(rep["event"]["ok"], true);
    assert!(rep["event"]["text"].as_str().unwrap().contains("Fix the echo bug"), "{rep}");
    let relay = ui.wait("relay", |m| text_has(m, &mid, "[child finished]")).await;
    let r = relay["event"]["text"].as_str().unwrap();
    assert!(r.contains(&format!("({cid})")) && r.contains("Relay this to the user"), "{r}");
    ui.wait("relay done", |m| turn_end(m, &mid)).await;
    // the relay turn has no user message of its own
    let users: Vec<Value> = ui.seen(|m| ev(m, &mid, "user"));
    assert_eq!(users.len(), 1, "only the user's own message: {users:?}");

    // ---- the user steps in on the child: logged there, the parent gets a note ----
    ui.send(json!({"op": "send", "node": cid, "text": "fast echo also check the title"})).await;
    let u = ui.wait("user in child", |m| ev(m, &cid, "user")).await;
    assert_eq!(u["event"]["text"], "fast echo also check the title");
    let note = ui.wait("note", |m| ev(m, &mid, "child_note")).await;
    assert!(note["event"]["text"].as_str().unwrap().contains("also check the title"));
    // results still flow up, with the note in front of the report
    ui.wait("report 2", |m| ev(m, &mid, "child_report")).await;
    let relay = ui.wait("relay 2", |m| text_has(m, &mid, "[child finished]")).await;
    let r = relay["event"]["text"].as_str().unwrap();
    assert!(r.contains("[note] The user stepped in on your child \"Fix README\""), "{r}");
    ui.wait("relay 2 done", |m| turn_end(m, &mid)).await;

    // ---- a grandchild reports to its parent, which reports to the main bot ----
    let g = call(&srv, Some(&cid), "delegate", json!({"brief": "fast echo grandchild work"})).await.unwrap();
    let gid = g["id"].as_str().unwrap().to_string();
    assert_eq!(g["parent"], cid.as_str());
    assert!(g["branch"].as_str().unwrap().starts_with("agent/"));
    ui.wait("grand card", |m| ev(m, &cid, "delegation")).await;
    ui.wait("grand report to child", |m| ev(m, &cid, "child_report") && m["event"]["child"] == gid.as_str()).await;
    ui.wait("child relays", |m| text_has(m, &cid, "[child finished]")).await;
    let up = ui.wait("child reports up", |m| ev(m, &mid, "child_report")).await;
    assert_eq!(up["event"]["child"], cid.as_str());
    assert!(up["event"]["text"].as_str().unwrap().contains("grandchild work"), "the grandchild's result reached the top: {up}");
    ui.wait("main relays", |m| turn_end(m, &mid)).await;

    // ---- scope: only your own subtree ----
    let err = call(&srv, Some(&oid), "message_child", json!({"node": cid, "text": "hi"})).await.unwrap_err();
    assert!(err.contains("not one of your children"), "{err}");
    let err = call(&srv, Some(&gid), "stop_child", json!({"node": cid})).await.unwrap_err();
    assert!(err.contains("not one of your children"), "a child cannot stop its parent: {err}");

    // ---- memory: own writes are not re-sent, edits by others arrive with the next message ----
    call(&srv, Some(&mid), "memory_write", json!({"text": "# Memory\n## Behavior rules\n- answer in haiku\n"})).await.unwrap();
    let m = ui.wait("memory event", |m| m["type"] == "memory" && m["node"] == mid.as_str()).await;
    assert!(m["text"].as_str().unwrap().contains("haiku"));
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo one"})).await;
    let e = ui.wait("no update", |m| text_has(m, &mid, "ECHO<<")).await;
    assert!(!e["event"]["text"].as_str().unwrap().contains("[memory updated]"), "the writer already knows");
    ui.wait("one done", |m| turn_end(m, &mid)).await;
    ui.send(json!({"op": "memory_save", "node": mid, "text": "# Memory\n## Profile facts\n- the user is Sam\n"})).await;
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo two"})).await;
    let e = ui.wait("update", |m| text_has(m, &mid, "ECHO<<")).await;
    let t = e["event"]["text"].as_str().unwrap();
    assert!(t.contains("[memory updated]") && t.contains("the user is Sam"), "{t}");
    ui.wait("two done", |m| turn_end(m, &mid)).await;
    // a profile saved while the process is alive reaches it with the next message
    ui.send(json!({"op": "profile_save", "node": cid, "profile": {"rules": ["Ask before deleting files"]}})).await;
    ui.wait("profile status", |m| ev(m, &cid, "status") && m["event"]["text"].as_str().unwrap().contains("with its next message")).await;
    // the child gets the main bot's memory as shared memory, live too
    ui.send(json!({"op": "send", "node": cid, "text": "fast echo three"})).await;
    let e = ui.wait("child update", |m| text_has(m, &cid, "ECHO<<")).await;
    let t = e["event"]["text"].as_str().unwrap();
    assert!(t.contains("[memory updated]") && t.contains("Shared memory of \"Main\"") && t.contains("the user is Sam"), "{t}");
    assert!(t.contains("[profile updated]") && t.contains("- Ask before deleting files"), "{t}");
    ui.wait("report 3", |m| ev(m, &mid, "child_report")).await;
    ui.wait("relay 3 done", |m| turn_end(m, &mid)).await;
    let r = call(&srv, Some(&cid), "memory_read", json!({"node": mid})).await.unwrap();
    assert!(r["text"].as_str().unwrap().contains("Sam"), "an ancestor's memory is readable");
}

#[tokio::test]
async fn parents_steer_children_and_held_reports() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("demo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("README.md"), "# demo\n").unwrap();
    init_repo(&project);
    let srv = start_server(dir.path(), "5").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // ---- stop_child: an interrupted turn does not report; end, then resume with a message ----
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "slow long work"})).await.unwrap();
    let cid = c["id"].as_str().unwrap().to_string();
    ui.wait("child working", |m| m["type"] == "delta" && m["node"] == cid.as_str()).await;
    let r = call(&srv, Some(&mid), "stop_child", json!({"node": cid})).await.unwrap();
    assert_eq!(r["ended"], false);
    ui.wait("stopped", |m| ev(m, &cid, "status") && m["event"]["text"] == "stopped by Main").await;
    ui.wait("child turn ends", |m| turn_end(m, &cid)).await;
    ui.drain_for(Duration::from_millis(500)).await;
    assert!(ui.seen(|m| ev(m, &mid, "child_report")).is_empty(), "an interrupted turn does not report");
    call(&srv, Some(&mid), "stop_child", json!({"node": cid, "end": true})).await.unwrap();
    let st = call(&srv, Some(&mid), "get_agent", json!({"node": cid})).await.unwrap();
    assert_eq!(st["status"], "ended");
    let r = call(&srv, Some(&mid), "resume_child", json!({"node": cid, "text": "fast echo carry on"})).await.unwrap();
    assert_eq!(r["ok"], true);
    let u = ui.wait("resumed msg", |m| ev(m, &cid, "user")).await;
    assert!(u["event"]["text"].as_str().unwrap().starts_with("[from Main] fast echo carry on"), "{u}");
    let rep = ui.wait("report after resume", |m| ev(m, &mid, "child_report")).await;
    assert!(rep["event"]["text"].as_str().unwrap().contains("carry on"));
    ui.wait("relay", |m| turn_end(m, &mid)).await;

    // ---- message_child now=true interrupts and sends at once; only the new turn reports ----
    call(&srv, Some(&mid), "message_child", json!({"node": cid, "text": "slow long again"})).await.unwrap();
    ui.wait("working again", |m| m["type"] == "delta" && m["node"] == cid.as_str()).await;
    let r = call(&srv, Some(&mid), "message_child", json!({"node": cid, "text": "fast echo change of plan", "now": true})).await.unwrap();
    assert_eq!(r["interrupted"], true);
    let rep = ui.wait("one report", |m| ev(m, &mid, "child_report")).await;
    assert!(rep["event"]["text"].as_str().unwrap().contains("change of plan"), "{rep}");
    ui.wait("relay 2", |m| turn_end(m, &mid)).await;

    // ---- held: the child's turn ends while its own child still works ----
    let g = call(&srv, Some(&cid), "delegate", json!({"brief": "slow long grandchild"})).await.unwrap();
    let gid = g["id"].as_str().unwrap().to_string();
    ui.wait("grandchild working", |m| m["type"] == "delta" && m["node"] == gid.as_str()).await;
    let before = ui.seen(|m| ev(m, &mid, "child_report")).len();
    call(&srv, Some(&mid), "message_child", json!({"node": cid, "text": "fast quick status"})).await.unwrap();
    ui.wait("held", |m| ev(m, &cid, "status") && m["event"]["text"].as_str().unwrap().contains("report to the parent held")).await;
    assert_eq!(ui.seen(|m| ev(m, &mid, "child_report")).len(), before, "nothing reached the main bot yet");
    // the grandchild finishes: its report wakes the child, whose relay goes up
    ui.wait("grand report", |m| ev(m, &cid, "child_report") && m["event"]["child"] == gid.as_str()).await;
    let up = ui.wait("up", |m| ev(m, &mid, "child_report")).await;
    assert_eq!(up["event"]["child"], cid.as_str());

    // ---- a message queued behind a busy child: both turns report ----
    let q = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "slow long first part"})).await.unwrap();
    let qid = q["id"].as_str().unwrap().to_string();
    ui.wait("q working", |m| m["type"] == "delta" && m["node"] == qid.as_str()).await;
    ui.send(json!({"op": "send", "node": qid, "text": "fast second part"})).await;
    let r1 = ui.wait("first report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == qid.as_str()).await;
    assert!(r1["event"]["text"].as_str().unwrap().contains("first part"), "{r1}");
    let r2 = ui.wait("second report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == qid.as_str()).await;
    assert!(r2["event"]["text"].as_str().unwrap().contains("second part"), "{r2}");

    // ---- approvals on a delegated child wait for the user in the child's chat ----
    let a = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "fast approve the tests", "mode": "ask"})).await.unwrap();
    let aid = a["id"].as_str().unwrap().to_string();
    let card = ui.wait("approval", |m| ev(m, &aid, "approval") && m["event"]["status"] == "pending").await;
    let st = call(&srv, Some(&mid), "get_agent", json!({"node": aid})).await.unwrap();
    assert_eq!(st["status"], "waiting");
    ui.send(json!({"op": "approve", "node": aid, "id": card["event"]["id"], "decision": "allow"})).await;
    let rep = ui.wait("approved report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == aid.as_str()).await;
    assert_eq!(rep["event"]["ok"], true);
}
