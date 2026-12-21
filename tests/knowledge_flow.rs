//! The learning system end to end on the mock engine: a project switches it on once, every
//! agent and child of the project is given its knowledge and its attached libraries (at start,
//! and live when they change), agents write learnings back through `learn` and the end-of-task
//! write-up, nothing changes without the user's click, a new project can start from a parent,
//! and dreaming reads the user's messages and files proposals (and skips when nothing is new).
mod common;

use common::*;
use serde_json::{json, Value};

fn project(dir: &std::path::Path, name: &str) {
    let p = dir.join("projects").join(name);
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("README.md"), "# x\n").unwrap();
    init_repo(&p);
}

async fn main_bot(srv: &Server, ui: &mut Browser) -> String {
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let _ = srv;
    node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn knowledge_reaches_every_session_and_changes_only_by_approval() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["alpha", "alpha2", "plain"] {
        project(dir.path(), name);
    }
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let mid = main_bot(&srv, &mut ui).await;

    // ---- no learning system: a project that did not switch it on is left alone ----
    let plain = call(&srv, Some(&mid), "delegate", json!({"project": "plain", "brief": "fast echo hello", "title": "plain: hello"})).await.unwrap();
    let pid = plain["id"].as_str().unwrap().to_string();
    let e = ui.wait("plain echo", |m| text_has(m, &pid, "ECHO<<")).await;
    assert!(!e["event"]["text"].as_str().unwrap().contains("Knowledge of project"), "{e}");
    assert!(call(&srv, Some(&mid), "knowledge_read", json!({"project": "plain"})).await.unwrap_err().contains("no knowledge"));
    ui.wait("plain done", |m| turn_end(m, &pid)).await;

    // ---- the user makes a library and switches the learning system on once ----
    let err = call(&srv, Some(&pid), "learning_set", json!({"project": "alpha"})).await.unwrap_err();
    assert!(err.contains("only top-level"), "a child does not set up projects: {err}");
    let r = call(&srv, Some(&mid), "library_create", json!({"name": "Work Notes", "description": "how we work"})).await.unwrap();
    assert_eq!(r["library"], "work-notes");
    ui.send(json!({"op": "library_doc_save", "library": "work-notes", "name": "rules", "text": "# Work rules\n\n## Rules\n\n- Review before merge\n"})).await;
    ui.send(json!({"op": "library_doc_save", "library": "work-notes", "name": "deploys", "text": "# Deploys\n\nHow a release goes out.\n\n- freeze on Fridays\n"})).await;
    ui.wait("saved", |m| m["type"] == "knowledge_changed").await;
    call(&srv,Some(&mid),"section_create",json!({"name":"alpha","agents":[mid]})).await.unwrap();
    let r = call(&srv, Some(&mid), "learning_set", json!({"project": "alpha", "libraries": ["work-notes"], "writeup": false})).await.unwrap();
    assert_eq!(r["project"], "alpha");
    assert_eq!(r["meta"]["libraries"], json!(["work-notes"]));

    // ---- every agent of the project is given it, children included ----
    let c1 = call(&srv, Some(&mid), "delegate", json!({"project": "alpha", "brief": "fast echo build the thing", "title": "alpha: build"})).await.unwrap();
    let cid = c1["id"].as_str().unwrap().to_string();
    let e = ui.wait("child echo", |m| text_has(m, &cid, "ECHO<<") && text_has(m, &cid, "build the thing")).await;
    let sent = e["event"]["text"].as_str().unwrap();
    assert!(sent.contains("Knowledge of project \"alpha\"") && sent.contains("learning system") && sent.contains("`learn`"), "{sent}");
    assert!(sent.contains("Library \"work-notes\"") && sent.contains("Review before merge") && sent.contains("- work-notes/deploys: How a release goes out"), "{sent}");
    ui.wait("child done", |m| turn_end(m, &cid)).await;

    // ---- an agent writes a learning back; nothing changes until the user approves ----
    let r = call(&srv, Some(&cid), "learn", json!({"text": "Run the linter before committing", "section": "Rules", "why": "the user asked for it", "evidence": ["\"always lint first\""]})).await.unwrap();
    let p1 = r["proposal"]["id"].as_str().unwrap().to_string();
    assert_eq!((r["proposal"]["status"].as_str(), r["proposal"]["project"].as_str()), (Some("pending"), Some("alpha")), "the child's own project");
    let again = call(&srv, Some(&cid), "learn", json!({"text": "run the  linter before committing"})).await.unwrap();
    assert_eq!(again["proposal"]["id"], p1.as_str(), "the same one pending is not filed twice");
    assert!(!call(&srv, Some(&cid), "knowledge_read", json!({})).await.unwrap()["knowledge"].as_str().unwrap().contains("linter"));
    ui.send(json!({"op": "knowledge_get", "node": cid})).await;
    let k = ui.wait("knowledge", |m| m["type"] == "knowledge" && m["project"] == "alpha").await;
    assert!(k["proposals"].as_array().unwrap().iter().any(|p| p["id"] == p1.as_str() && p["status"] == "pending"));
    assert_eq!(k["learning"], true);
    assert_eq!(k["attached"], json!(["work-notes"]));
    assert_eq!(k["libraries"][0]["name"], "work-notes");
    ui.send(json!({"op": "proposal_decide", "id": p1, "approve": true})).await;
    ui.wait("changed", |m| m["type"] == "knowledge_changed").await;
    assert!(call(&srv, Some(&cid), "knowledge_read", json!({})).await.unwrap()["knowledge"].as_str().unwrap().contains("- Run the linter before committing"));
    // the session that is already running hears it with its next message
    ui.send(json!({"op": "send", "node": cid, "text": "fast echo next step"})).await;
    let e = ui.wait("live", |m| text_has(m, &cid, "ECHO<<") && text_has(m, &cid, "next step")).await;
    let t = e["event"]["text"].as_str().unwrap();
    assert!(t.contains("[memory updated]") && t.contains("Run the linter before committing"), "{t}");
    ui.wait("done", |m| turn_end(m, &cid)).await;
    // a rejected one changes nothing, and is decided once
    let r = call(&srv, Some(&cid), "learn", json!({"text": "Ship on Fridays"})).await.unwrap();
    let rid = r["proposal"]["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "proposal_decide", "id": rid, "approve": false})).await;
    ui.wait("rejected", |m| m["type"] == "knowledge_changed").await;
    assert!(!call(&srv, Some(&cid), "knowledge_read", json!({})).await.unwrap()["knowledge"].as_str().unwrap().contains("Fridays"));
    ui.send(json!({"op": "proposal_decide", "id": rid, "approve": true})).await;
    ui.wait("error", |m| m["type"] == "toast").await;

    // ---- a learning for a library, and a library doc update ----
    let r = call(&srv, Some(&cid), "learn", json!({"text": "Squash before merging", "target": "work-notes"})).await.unwrap();
    assert_eq!(r["proposal"]["library"], "work-notes");
    ui.send(json!({"op": "proposal_decide", "id": r["proposal"]["id"], "approve": true})).await;
    ui.wait("lib learning", |m| m["type"] == "knowledge_changed").await;
    let d = call(&srv, Some(&cid), "library_doc", json!({"library": "work-notes"})).await.unwrap();
    assert!(d["rules"].as_str().unwrap().contains("Squash before merging"));
    let r = call(
        &srv,
        Some(&cid),
        "library_doc_propose",
        json!({"library": "work-notes", "name": "deploys", "action": "append", "section": "Rollbacks", "text": "Roll back first, debug after.", "why": "incident", "links": ["ops/rollback.sh", "commit 1a2b3c4"]}),
    )
    .await
    .unwrap();
    ui.send(json!({"op": "proposal_decide", "id": r["proposal"]["id"], "approve": true})).await;
    ui.wait("doc approved", |m| m["type"] == "knowledge_changed").await;
    let doc = call(&srv, Some(&cid), "library_doc", json!({"library": "work-notes", "name": "deploys"})).await.unwrap();
    assert!(doc["text"].as_str().unwrap().contains("## Rollbacks") && doc["text"].as_str().unwrap().contains("Roll back first"));
    assert!(std::fs::read_dir(dir.path().join("knowledge/libraries/work-notes/.history")).unwrap().count() >= 1, "the old text is kept");

    // ---- a new project from a parent: its knowledge and its libraries ----
    let r = call(&srv, Some(&mid), "learning_set", json!({"project": "alpha2", "from": "alpha"})).await.unwrap();
    assert_eq!(r["meta"]["parent"], "alpha");
    assert_eq!(r["meta"]["libraries"], json!(["work-notes"]));
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Next", "cwd": dir.path().join("projects").join("alpha2").to_string_lossy(), "prompt": "fast echo start"})).await;
    let t = ui.wait("next", |m| node_titled(m, "Next").is_some()).await;
    let nid = node_titled(&t, "Next").unwrap()["id"].as_str().unwrap().to_string();
    let e = ui.wait("next echo", |m| text_has(m, &nid, "ECHO<<")).await;
    let sent = e["event"]["text"].as_str().unwrap();
    assert!(sent.contains("Knowledge of project \"alpha2\"") && sent.contains("started from \"alpha\"") && sent.contains("Run the linter before committing") && sent.contains("Squash before merging"), "{sent}");
    // switched off: nothing is given, the knowledge stays
    call(&srv, Some(&mid), "learning_set", json!({"project": "alpha2", "enabled": false})).await.unwrap();
    assert!(call(&srv, Some(&mid), "knowledge_read", json!({"project": "alpha2"})).await.unwrap()["learning"] == false);
}

#[tokio::test]
async fn children_write_up_what_they_learned_before_they_report() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), "beta");
    let srv = start_server(dir.path(), "8").await;
    let mut ui = Browser::connect(&srv.base).await;
    let mid = main_bot(&srv, &mut ui).await;
    call(&srv,Some(&mid),"section_create",json!({"name":"beta","agents":[mid]})).await.unwrap();
    call(&srv, Some(&mid), "learning_set", json!({"project": "beta"})).await.unwrap();

    // a child that never writes up is asked once, then reports with a note
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "beta", "brief": "fast echo first job", "title": "beta: first"})).await.unwrap();
    let c1 = c["id"].as_str().unwrap().to_string();
    let ask = ui.wait("asked", |m| ev(m, &c1, "user") && m["event"]["text"].as_str().is_some_and(|t| t.starts_with("[learning] Before you report"))).await;
    assert!(ask["event"]["text"].as_str().unwrap().contains("learning_writeup"));
    let rep = ui.wait("report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == c1.as_str()).await;
    assert_eq!(rep["event"]["no_writeup"], true, "the report says it did not write up: {rep}");

    // one that writes up (here: while it works) is not asked, and reports clean
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "beta", "brief": "echo second job", "title": "beta: second"})).await.unwrap();
    let c2 = c["id"].as_str().unwrap().to_string();
    let err = call(&srv, Some(&c2), "learning_writeup", json!({})).await.unwrap_err();
    assert!(err.contains("none=true"), "{err}");
    let r = call(&srv, Some(&c2), "learning_writeup", json!({"learnings": [{"text": "The cache is cleared on deploy", "section": "Facts", "why": "found while debugging"}, {"text": ""}]})).await.unwrap();
    assert_eq!(r["filed"].as_array().unwrap().len(), 1);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 1, "one that cannot be filed does not fail the write-up");
    let rep = ui.wait("report 2", |m| ev(m, &mid, "child_report") && m["event"]["child"] == c2.as_str()).await;
    assert_eq!(rep["event"]["no_writeup"], false, "{rep}");
    assert!(ui.seen(|m| ev(m, &c2, "user") && m["event"]["text"].as_str().is_some_and(|t| t.starts_with("[learning]"))).is_empty(), "no reminder when it wrote up");
    let k = call(&srv, Some(&mid), "knowledge_read", json!({"project": "beta"})).await.unwrap();
    assert_eq!(k["pending_proposals"], 1);

    // "nothing to record" is an answer too; and the write-up can be switched off per project
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "beta", "brief": "echo third job", "title": "beta: third"})).await.unwrap();
    let c3 = c["id"].as_str().unwrap().to_string();
    call(&srv, Some(&c3), "learning_writeup", json!({"none": true, "reason": "a rename only"})).await.unwrap();
    let rep = ui.wait("report 3", |m| ev(m, &mid, "child_report") && m["event"]["child"] == c3.as_str()).await;
    assert_eq!(rep["event"]["no_writeup"], false, "nothing to record is an answer: {rep}");
    call(&srv, Some(&mid), "learning_set", json!({"project": "beta", "writeup": false})).await.unwrap();
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "beta", "brief": "fast echo fourth job", "title": "beta: fourth"})).await.unwrap();
    let c4 = c["id"].as_str().unwrap().to_string();
    ui.wait("report 4", |m| ev(m, &mid, "child_report") && m["event"]["child"] == c4.as_str()).await;
    assert!(ui.seen(|m| ev(m, &c4, "user") && m["event"]["text"].as_str().is_some_and(|t| t.starts_with("[learning]"))).is_empty());
}

#[tokio::test]
async fn dreaming_reads_what_the_user_said_and_skips_quiet_hours() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), "demo");
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let mid = main_bot(&srv, &mut ui).await;
    call(&srv,Some(&mid),"section_create",json!({"name":"demo","agents":[mid]})).await.unwrap();
    call(&srv, Some(&mid), "learning_set", json!({"project": "demo", "writeup": false})).await.unwrap();
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "fast echo start", "title": "demo: start"})).await.unwrap();
    let cid = c["id"].as_str().unwrap().to_string();
    ui.wait("first turn", |m| turn_end(m, &cid)).await;

    // the user talks to the child; the console's own messages are not the user
    ui.send(json!({"op": "send", "node": cid, "text": "fast echo the reports should be one page, never two"})).await;
    ui.wait("second turn", |m| text_has(m, &cid, "ECHO<<") && text_has(m, &cid, "one page")).await;
    ui.wait("second done", |m| turn_end(m, &cid)).await;
    let m = call(&srv, Some(&mid), "dream_material", json!({"project": "demo"})).await.unwrap();
    let said: Vec<String> = m["messages"].as_array().unwrap().iter().map(|x| x["user_said"].as_str().unwrap().to_string()).collect();
    assert!(said.iter().any(|s| s.contains("one page")), "{said:?}");
    assert!(said.iter().all(|s| !s.starts_with("[from") && !s.starts_with("[learning")), "the parent's brief is not the user: {said:?}");
    assert!(m["messages"][0]["session"].as_str().unwrap().contains("demo"));
    assert!(m["knowledge"].as_str().unwrap().contains("# Knowledge: demo"));
    // the cursor moved: the same messages are not given twice
    let m2 = call(&srv, Some(&mid), "dream_material", json!({"project": "demo"})).await.unwrap();
    assert!(m2["messages"].as_array().unwrap().is_empty() && m2["note"].as_str().unwrap().contains("[quiet]"), "{m2}");
    // since_hours reads further back without moving the cursor
    let m3 = call(&srv, Some(&mid), "dream_material", json!({"project": "demo", "since_hours": 1})).await.unwrap();
    assert!(!m3["messages"].as_array().unwrap().is_empty());

    // ---- the routine: created once, quiet, owned by the caller; a scheduled run skips when nothing is new ----
    let r = call(&srv, Some(&mid), "dreaming_set", json!({"project": "demo"})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["routine"]["name"], "Dreaming: demo");
    assert_eq!(r["routine"]["quiet"], true);
    let again = call(&srv, Some(&mid), "dreaming_set", json!({"project": "demo", "enabled": true})).await.unwrap();
    assert_eq!(again["routine"]["id"], rid.as_str(), "one routine per project");
    let list = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
    assert_eq!(list["routines"].as_array().unwrap().iter().filter(|r| r["name"] == "Dreaming: demo").count(), 1);
    // a one-off at once (a scheduled kind of run, not a manual one) with nothing new since the last dream
    call(&srv, Some(&mid), "routine_update", json!({"id": rid, "in_minutes": 0.02})).await.unwrap();
    let mut skipped = None;
    for _ in 0..60 {
        let list = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
        let r = list["routines"].as_array().unwrap().iter().find(|r| r["id"] == rid.as_str()).cloned().unwrap();
        if let Some(run) = r["runs"].as_array().and_then(|a| a.first()).filter(|x| x["outcome"] != "running") {
            skipped = Some(run.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let run: Value = skipped.expect("the one-off dreaming run fired");
    assert_eq!(run["outcome"], "skipped", "{run}");
    assert!(run["summary"].as_str().unwrap().contains("no new user messages"), "{run}");
}
