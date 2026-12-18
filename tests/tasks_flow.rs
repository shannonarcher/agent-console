//! Tasks, progress notes, needs-you and the two steering tools (inspect_child,
//! redirect_child), end to end on the mock engine: every delegation is a task whose status
//! follows its child, the main chat gets short progress notes, a child waiting on the user
//! puts its task on "needs you" and wakes the main bot once, and a parent can look at and
//! redirect a child mid-task.
mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};

fn tasks_msg(m: &Value) -> Option<&Vec<Value>> {
    (m["type"] == "tasks").then(|| m["tasks"].as_array()).flatten()
}
/// A `tasks` broadcast in which task `tid` has `status`.
fn task_is(m: &Value, tid: &str, status: &str) -> bool {
    tasks_msg(m).is_some_and(|ts| ts.iter().any(|t| t["id"] == tid && t["status"] == status))
}
fn progress(m: &Value, node: &str, state: &str) -> bool {
    ev(m, node, "progress") && m["event"]["state"] == state
}

#[tokio::test]
async fn project_roadmap_edits_stay_queued_across_turns_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "5").await;
    let mut ui = Browser::connect(&srv.base).await;
    let main = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Main"})).await.unwrap();
    let caller = main["id"].as_str();
    let project = call(&srv, caller, "spawn_agent", json!({"engine": "mock", "title": "Demo"})).await.unwrap();
    let owner = project["id"].as_str().unwrap();
    let item = call(&srv, caller, "task_create", json!({
        "title": "Demo offline mode", "owner": owner, "scope": "self", "status": "queued"
    })).await.unwrap();
    let id = item["id"].as_str().unwrap();
    assert_eq!(item["owner"], owner);
    assert_eq!(item["auto"], false);
    ui.wait("queued in Tasks", |m| task_is(m, id, "queued")).await;
    let mine = call(&srv, caller, "task_list", json!({"scope": "user"})).await.unwrap();
    assert_eq!(mine["tasks"], json!([]));

    // A repeat request edits the existing row, with or without an explicit queued status.
    let list = call(&srv, caller, "task_list", json!({"scope": "tree"})).await.unwrap();
    assert_eq!(list["tasks"], json!([item]));
    let edit = call(&srv, caller, "task_update", json!({"task": id, "update": "Cache maps"})).await.unwrap();
    assert_eq!(edit["status"], "queued");
    let revised = call(&srv, caller, "task_update", json!({"task": id, "status": "queued", "update": "Cache maps and routes"})).await.unwrap();
    ui.wait("edited in Tasks", |m| task_is(m, id, "queued") && m["tasks"][0]["update"] == "Cache maps and routes").await;

    ui.send(json!({"op": "send", "node": owner, "text": "fast unrelated question"})).await;
    ui.wait("project turn ends", |m| turn_end(m, owner)).await;
    assert!(ui.seen(|m| task_is(m, id, "working")).is_empty());
    let list = call(&srv, Some(owner), "task_list", json!({"scope": "tree"})).await.unwrap();
    assert_eq!(list["tasks"], json!([revised]));
    let saved = agent_console::tasks::Tasks::open(dir.path());
    assert_eq!(saved.list.len(), 1);
    assert_eq!(saved.list[0].status, "queued");
    assert_eq!(saved.list[0].update, "Cache maps and routes");
}

#[tokio::test]
async fn tasks_follow_children_with_progress_notes_and_needs_you() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("demo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("README.md"), "# demo\n").unwrap();
    init_repo(&project);
    let srv = start_server(dir.path(), "5").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert_eq!(hello["tasks"], json!([]), "hello carries the tasks");
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // ---- a delegation is a task: queued while its worktree is made, then working ----
    let c = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "slow long work on the README", "title": "Long job"})).await.unwrap();
    let cid = c["id"].as_str().unwrap().to_string();
    let tid = c["task"].as_str().unwrap().to_string();
    let q = ui.wait("queued", |m| task_is(m, &tid, "queued")).await;
    let task = tasks_msg(&q).unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap().clone();
    assert_eq!(task["title"], "Long job");
    assert_eq!(task["creator"], mid.as_str());
    assert_eq!(task["brief"], "slow long work on the README");
    let card = ui.wait("card", |m| ev(m, &mid, "delegation")).await;
    assert_eq!(card["event"]["task"], tid.as_str());
    let w = ui.wait("working", |m| task_is(m, &tid, "working")).await;
    assert_eq!(tasks_msg(&w).unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap()["owner"], cid.as_str());
    // a direct child already has its card in the main chat: no "started" note for it
    assert!(ui.seen(|m| progress(m, &mid, "started")).is_empty());

    // ---- inspect_child: what it is doing right now, without messaging it ----
    ui.wait("a tool call", |m| ev(m, &cid, "tool_call")).await;
    let i = call(&srv, Some(&mid), "inspect_child", json!({"node": cid})).await.unwrap();
    assert_eq!(i["status"], "working");
    assert!(i["summary"].as_str().unwrap().starts_with("working for"), "{i}");
    assert_eq!(i["task"]["id"], tid.as_str());
    assert!(!i["recent_tools"].as_array().unwrap().is_empty(), "{i}");
    assert!(i["log"].as_array().unwrap().iter().any(|e| e["kind"] == "user"), "{i}");
    let err = call(&srv, Some(&cid), "inspect_child", json!({"node": mid})).await.unwrap_err();
    assert!(err.contains("not one of your children"), "{err}");

    // ---- the child's own progress update: the panel line changes, the main chat gets one note ----
    let r = call(&srv, Some(&cid), "task_update", json!({"update": "read the README, writing the fix"})).await.unwrap();
    assert_eq!(r["update"], "read the README, writing the fix");
    let note = ui.wait("update note", |m| progress(m, &mid, "update")).await;
    assert_eq!(note["event"]["task"], tid.as_str());
    assert!(note["event"]["text"].as_str().unwrap().contains("writing the fix"));
    call(&srv, Some(&cid), "task_update", json!({"update": "almost there"})).await.unwrap();
    ui.wait("second update in the panel", |m| tasks_msg(m).is_some_and(|ts| ts.iter().any(|t| t["update"] == "almost there"))).await;
    ui.drain_for(Duration::from_millis(200)).await;
    assert_eq!(ui.seen(|m| progress(m, &mid, "update")).len(), 1, "updates are throttled in the chat");

    // ---- redirect: the turn stops without a report, old and new brief recorded, new brief runs ----
    let r = call(&srv, Some(&mid), "redirect_child", json!({"node": cid, "brief": "fast echo narrower fix: only the title line"})).await.unwrap();
    assert_eq!(r["interrupted"], true);
    assert_eq!(r["old_brief"], "slow long work on the README");
    let red = ui.wait("redirect event", |m| ev(m, &cid, "redirect")).await;
    assert_eq!(red["event"]["old"], "slow long work on the README");
    assert_eq!(red["event"]["new"], "fast echo narrower fix: only the title line");
    assert_eq!(red["event"]["by"], "Main");
    let u = ui.wait("new brief", |m| ev(m, &cid, "user")).await;
    assert!(u["event"]["text"].as_str().unwrap().starts_with("[from Main] Redirect:"), "{u}");
    let rep = ui.wait("report", |m| ev(m, &mid, "child_report") && m["event"]["child"] == cid.as_str()).await;
    assert!(rep["event"]["text"].as_str().unwrap().contains("narrower fix"), "only the redirected turn reports: {rep}");
    let d = ui.wait("done", |m| task_is(m, &tid, "done")).await;
    let t = tasks_msg(&d).unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap().clone();
    assert_eq!(t["brief"], "fast echo narrower fix: only the title line");
    assert!(ui.seen(|m| task_is(m, &tid, "stopped")).is_empty(), "a redirect keeps the task working");
    assert!(t["closed"].is_u64());
    assert_eq!(ui.seen(|m| ev(m, &mid, "child_report") && m["event"]["child"] == cid.as_str()).len(), 1);
    ui.wait("relay", |m| turn_end(m, &mid)).await;

    // ---- a grandchild's task: started and done notes reach the main chat ----
    let g = call(&srv, Some(&cid), "delegate", json!({"brief": "fast grandchild part", "title": "Grand part"})).await.unwrap();
    let gtid = g["task"].as_str().unwrap().to_string();
    let s = ui.wait("grand started", |m| progress(m, &mid, "started")).await;
    assert_eq!(s["event"]["task"], gtid.as_str());
    assert_eq!(s["event"]["title"], "Grand part");
    ui.wait("grand done", |m| progress(m, &mid, "done") && m["event"]["task"] == gtid.as_str()).await;
    ui.wait("child's report up", |m| ev(m, &mid, "child_report") && m["event"]["child"] == cid.as_str()).await;
    ui.wait("relay 2", |m| turn_end(m, &mid)).await;

    // ---- needs you: an approval puts the task on needs_you and wakes the main bot once ----
    let a = call(&srv, Some(&mid), "delegate", json!({"project": "demo", "brief": "fast approve the tests", "mode": "ask", "title": "Run tests"})).await.unwrap();
    let aid = a["id"].as_str().unwrap().to_string();
    let atid = a["task"].as_str().unwrap().to_string();
    let card = ui.wait("approval", |m| ev(m, &aid, "approval") && m["event"]["status"] == "pending").await;
    let note = ui.wait("needs-you note", |m| progress(m, &mid, "needs_you")).await;
    assert_eq!(note["event"]["child"], aid.as_str());
    let n = ui.wait("needs you", |m| task_is(m, &atid, "needs_you")).await;
    let t = tasks_msg(&n).unwrap().iter().find(|t| t["id"] == atid.as_str()).unwrap().clone();
    assert!(t["needs"].as_str().unwrap().contains("bun test"), "{t}");
    // (the mock answers with the head of what it was sent)
    let wake = ui.wait("main mentions it", |m| text_has(m, &mid, "for **\"[needs you]")).await;
    assert!(wake["event"]["text"].as_str().unwrap().contains("Run tests"), "{wake}");
    ui.wait("mention done", |m| turn_end(m, &mid)).await;
    // the user approves: working again, then done
    ui.send(json!({"op": "approve", "node": aid, "id": card["event"]["id"], "decision": "allow"})).await;
    ui.wait("unblocked", |m| task_is(m, &atid, "working")).await;
    ui.wait("approved done", |m| task_is(m, &atid, "done")).await;
    ui.wait("relay 3", |m| turn_end(m, &mid)).await;
    // a second approval in the same task: a note and the panel, but the main bot stays quiet
    ui.send(json!({"op": "send", "node": aid, "text": "fast approve once more"})).await;
    let card = ui.wait("approval 2", |m| ev(m, &aid, "approval") && m["event"]["status"] == "pending").await;
    ui.wait("note 2", |m| progress(m, &mid, "needs_you")).await;
    ui.wait("needs you 2", |m| task_is(m, &atid, "needs_you")).await;
    ui.drain_for(Duration::from_millis(300)).await;
    assert_eq!(ui.seen(|m| text_has(m, &mid, "for **\"[needs you]")).len(), 1, "mentioned once");
    // denied: the turn goes on, finishes and reports
    ui.send(json!({"op": "approve", "node": aid, "id": card["event"]["id"], "decision": "deny"})).await;
    ui.wait("done again", |m| task_is(m, &atid, "done")).await;
    ui.wait("relay 4", |m| turn_end(m, &mid)).await;

    // ---- the main bot's own task ----
    let own = call(&srv, Some(&mid), "task_create", json!({"title": "Plan the week", "update": "collecting deadlines"})).await.unwrap();
    let otid = own["id"].as_str().unwrap().to_string();
    assert_eq!(own["status"], "working");
    assert_eq!(own["owner"], mid.as_str());
    assert_eq!(own["auto"], false);
    ui.wait("own started", |m| progress(m, &mid, "started") && m["event"]["task"] == otid.as_str()).await;
    call(&srv, Some(&mid), "task_update", json!({"task": otid, "status": "done", "update": "sent the plan"})).await.unwrap();
    ui.wait("own done", |m| progress(m, &mid, "done") && m["event"]["task"] == otid.as_str()).await;
    let err = call(&srv, Some(&mid), "task_update", json!({"task": otid, "status": "sideways"})).await.unwrap_err();
    assert!(err.contains("status must be one of"), "{err}");

    // ---- task_list is scoped to your subtree ----
    let all = call(&srv, Some(&mid), "task_list", json!({})).await.unwrap();
    let ids: Vec<&str> = all["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    for t in [&tid, &gtid, &atid, &otid] {
        assert!(ids.contains(&t.as_str()), "{t} in {ids:?}");
    }
    let mine = call(&srv, Some(&cid), "task_list", json!({})).await.unwrap();
    let ids: Vec<&str> = mine["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&tid.as_str()) && ids.contains(&gtid.as_str()) && !ids.contains(&atid.as_str()), "{ids:?}");
    let err = call(&srv, Some(&cid), "task_update", json!({"task": atid, "update": "x"})).await.unwrap_err();
    assert!(err.contains("not yours"), "{err}");

    // ---- stopping: a stopped turn stops its task; ending; closing one by hand ----
    call(&srv, Some(&mid), "message_child", json!({"node": cid, "text": "slow long more work"})).await.unwrap();
    ui.wait("working again", |m| task_is(m, &tid, "working")).await;
    ui.wait("child streams", |m| m["type"] == "delta" && m["node"] == cid.as_str()).await;
    call(&srv, Some(&mid), "stop_child", json!({"node": cid})).await.unwrap();
    ui.wait("stopped", |m| task_is(m, &tid, "stopped")).await;
    let open = call(&srv, Some(&mid), "task_create", json!({"title": "Someday", "status": "queued"})).await.unwrap();
    let qtid = open["id"].as_str().unwrap().to_string();
    assert_eq!(open["status"], "queued");
    ui.send(json!({"op": "task_close", "id": qtid})).await;
    ui.wait("closed by hand", |m| task_is(m, &qtid, "stopped")).await;

    // ---- saved in the state folder ----
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("tasks.json")).unwrap()).unwrap();
    assert_eq!(saved["tasks"].as_array().unwrap().len(), 5, "{saved}");
}
