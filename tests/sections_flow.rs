//! Sidebar sections end to end on the mock engine: the browser ops (create, rename,
//! collapse, move, reorder, delete) reach every open tab as `layout` frames; the MCP tools
//! let the main bot move itself and refuse children; a new top-level
//! agent lands unsectioned (or in the section it was started in) and a child never enters
//! the layout; archived agents keep their place; a deleted agent leaves it; and all of it
//! survives a restart.
mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};

fn layout(m: &Value) -> Option<&Value> {
    (m["type"] == "layout").then(|| &m["layout"])
}
fn sec<'a>(l: &'a Value, name: &str) -> Option<&'a Value> {
    l["sections"].as_array().unwrap().iter().find(|s| s["name"] == name)
}
fn agents(s: &Value) -> Vec<String> {
    s["agents"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
}
fn order(l: &Value) -> Vec<String> {
    agents(&json!({"agents": l["order"]}))
}

async fn spawn(ui: &mut Browser, title: &str, extra: Value) -> String {
    let mut op = json!({"op": "spawn", "engine": "mock", "title": title});
    for (k, v) in extra.as_object().unwrap() {
        op[k] = v.clone();
    }
    ui.send(op).await;
    let t = ui.wait(title, |m| node_titled(m, title).is_some()).await;
    node_titled(&t, title).unwrap()["id"].as_str().unwrap().to_string()
}

async fn shutdown(base: &str) {
    let _ = post_status(base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}

#[tokio::test]
async fn sections_are_shared_persisted_and_bot_editable() {
    let dir = tempfile::tempdir().unwrap();
    let mut srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert_eq!(hello["layout"]["sections"], json!([]));
    let mut other = Browser::connect(&srv.base).await;
    other.wait("hello 2", |m| m["type"] == "hello").await;

    let main = spawn(&mut ui, "Main", json!({"main": true})).await;
    let a = spawn(&mut ui, "Alpha", json!({})).await;
    let b = spawn(&mut ui, "Beta", json!({})).await;
    let c = spawn(&mut ui, "Gamma", json!({})).await;
    let kid = spawn(&mut ui, "Alpha child", json!({"parent": a})).await;
    let l = ui.seen(|m| layout(m).is_some()).pop().unwrap();
    assert_eq!(order(&l["layout"]), vec![main.clone(), a.clone(), b.clone(), c.clone()], "all unassigned roots, no child");

    // ---- browser ops; the second tab sees each one ----
    ui.send(json!({"op": "section_create", "name": "  Research  ", "node": b})).await;
    let l = other.wait("created", |m| layout(m).and_then(|l| sec(l, "Research")).is_some()).await;
    let research = sec(&l["layout"], "Research").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(agents(sec(&l["layout"], "Research").unwrap()), vec![b.clone()]);
    ui.send(json!({"op": "section_create", "name": "   "})).await;
    ui.wait("blank refused", |m| m["type"] == "toast" && m["text"].as_str().unwrap().contains("needs a name")).await;
    ui.send(json!({"op": "section_create", "name": "Ops"})).await;
    let l = other.wait("ops", |m| layout(m).and_then(|l| sec(l, "Ops")).is_some()).await;
    let ops = sec(&l["layout"], "Ops").unwrap()["id"].as_str().unwrap().to_string();

    ui.send(json!({"op": "agent_move", "node": c, "section": research, "before": b})).await;
    other.wait("reordered in", |m| layout(m).and_then(|l| sec(l, "Research")).is_some_and(|s| agents(s) == vec![c.clone(), b.clone()])).await;
    ui.send(json!({"op": "agent_move", "node": b, "section": ops})).await;
    other.wait("between", |m| layout(m).and_then(|l| sec(l, "Ops")).is_some_and(|s| agents(s) == vec![b.clone()])).await;
    ui.send(json!({"op": "section_rename", "id": ops, "name": "Operations"})).await;
    ui.send(json!({"op": "section_collapse", "id": ops, "collapsed": true})).await;
    ui.send(json!({"op": "section_move", "id": ops, "index": 0})).await;
    let l = other.wait("moved", |m| layout(m).is_some_and(|l| l["sections"][0]["id"] == ops.as_str())).await;
    assert_eq!((l["layout"]["sections"][0]["name"].as_str(), l["layout"]["sections"][0]["collapsed"].as_bool()), (Some("Operations"), Some(true)));

    // children stay put, but Main can move like any other top-level agent
    ui.send(json!({"op": "agent_move", "node": kid, "section": research})).await;
    ui.wait("child refused", |m| m["type"] == "toast" && m["text"].as_str().unwrap().contains("children stay under their parent")).await;
    ui.send(json!({"op": "agent_move", "node": main, "section": research})).await;
    ui.wait("main moved", |m| layout(m).and_then(|l| sec(l, "Research")).is_some_and(|s| agents(s) == [c.clone(), main.clone()])).await;

    // ---- the main bot organizes over MCP ----
    let listed = call(&srv, Some(&main), "list_sections", json!({})).await.unwrap();
    assert_eq!(listed["sections"][0]["agents"][0]["title"], "Beta");
    assert_eq!(listed["unsectioned"][0]["id"], a.as_str());
    let made = call(&srv, Some(&main), "section_create", json!({"name": "Later", "agents": [a]})).await.unwrap();
    let later = made["section"].as_str().unwrap().to_string();
    let err = call(&srv, Some(&main), "move_to_section", json!({"node": kid, "section": "Later"})).await.unwrap_err();
    assert!(err.contains("children stay under their parent"), "{err}");
    call(&srv, Some(&main), "move_to_section", json!({"node": main, "section": ops})).await.unwrap();
    call(&srv, Some(&main), "move_to_section", json!({"node": c, "section": "later", "position": 0})).await.unwrap();
    call(&srv, Some(&main), "section_rename", json!({"section": later, "name": "Someday"})).await.unwrap();
    call(&srv, Some(&main), "reorder_sections", json!({"order": ["Someday", research]})).await.unwrap();
    let l = other.wait("bot changes", |m| layout(m).is_some_and(|l| l["sections"][0]["name"] == "Someday" && l["sections"][1]["id"] == research.as_str())).await;
    assert_eq!(agents(&l["layout"]["sections"][0]), vec![c.clone(), a.clone()]);
    call(&srv, Some(&main), "move_to_section", json!({"node": c, "section": "none"})).await.unwrap();

    // a new agent started inside a section; its child follows the parent, not the layout
    let d = spawn(&mut ui, "Delta", json!({"section": research})).await;
    let l = ui.wait("spawned in", |m| layout(m).and_then(|l| sec(l, "Research")).is_some_and(|s| agents(s).contains(&d))).await;
    assert!(!order(&l["layout"]).contains(&d));
    spawn(&mut ui, "Delta child", json!({"parent": d})).await;

    // archived agents keep their place; deleting one drops it; deleting a section never
    // touches agents
    ui.send(json!({"op": "archive", "node": a})).await;
    ui.send(json!({"op": "delete", "node": d})).await;
    ui.wait("d removed", |m| layout(m).and_then(|l| sec(l, "Research")).is_some_and(|s| !agents(s).contains(&d))).await;
    let r = call(&srv, Some(&main), "section_delete", json!({"section": "Someday"})).await.unwrap();
    assert_eq!(r["moved_to_unsectioned"], json!([a]));
    let l = ui.wait("deleted", |m| layout(m).is_some_and(|l| sec(l, "Someday").is_none())).await;
    assert_eq!(order(&l["layout"]), vec![c.clone(), a.clone()], "archived a kept its place, now unsectioned");
    let before = l["layout"].clone();
    ui.drain_for(Duration::from_millis(200)).await; // the tree is saved on the next tick
    drop(ui);
    drop(other);

    // ---- restart: the layout comes back, minus an agent deleted from tree.json meanwhile ----
    shutdown(&srv.base).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), srv._child.as_mut().unwrap().wait()).await;
    let path = dir.path().join("tree.json");
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(file["layout"], before, "saved with the tree");
    file["nodes"].as_array_mut().unwrap().retain(|n| n["id"] != c.as_str());
    std::fs::write(&path, file.to_string()).unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello after restart", |m| m["type"] == "hello").await;
    let l = &hello["layout"];
    assert_eq!(l["sections"].as_array().unwrap().len(), 2);
    assert_eq!(sec(l, "Operations").unwrap()["collapsed"], true, "collapse persisted");
    assert_eq!(agents(sec(l, "Operations").unwrap()), vec![b, main.clone()]);
    assert!(agents(sec(l, "Research").unwrap()).is_empty());
    assert!(hello["tree"].as_array().unwrap().iter().any(|n| n["id"] == main && n["main"] == true));
    assert_eq!(order(l), vec![a.clone()], "the agent missing from the tree left the layout");
}

#[tokio::test]
async fn section_survives_main_spawn_and_promotion() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.send(json!({"op": "section_create", "name": "Work"})).await;
    let l = ui.wait("created", |m| layout(m).and_then(|l| sec(l, "Work")).is_some()).await;
    let section = &l["layout"]["sections"][0]["id"];
    ui.send(json!({"op": "section_collapse", "id": section, "collapsed": true})).await;
    let first = spawn(&mut ui, "First", json!({"section": section, "main": true})).await;
    let l = ui.wait("revealed", |m| layout(m).is_some_and(|l| l["sections"][0]["agents"] == json!([first]))).await;
    assert_eq!(l["layout"]["sections"][0]["collapsed"], false);
    let next = spawn(&mut ui, "Next", json!({"section": section})).await;
    ui.send(json!({"op": "set_main", "node": next, "main": true})).await;
    ui.wait("promoted", |m| node_titled(m, "Next").is_some_and(|n| n["main"] == true)).await;
    let listed = call(&srv, Some(&next), "list_sections", json!({})).await.unwrap();
    let members = listed["sections"][0]["agents"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["id"], first);
    assert_eq!(members[1]["id"], next);
    assert_eq!(listed["unsectioned"], json!([]));

    // Removing Main places it under No project.
    call(&srv, Some(&next), "move_to_section", json!({"node": next, "section": "none"})).await.unwrap();
    let listed = call(&srv, Some(&next), "list_sections", json!({})).await.unwrap();
    assert_eq!(listed["sections"][0]["agents"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sections"][0]["agents"][0]["id"], first);
    assert_eq!(listed["unsectioned"][0]["id"],next);
}

#[tokio::test]
async fn workspace_membership_and_tasks_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    let dev = spawn(&mut ui, "Developer", json!({"main":true})).await;
    let life = spawn(
        &mut ui,
        "Home",
        json!({"main":true,"workspace":"life_admin"}),
    )
    .await;
    ui.send(json!({"op":"end_idle","workspace":"development"}))
        .await;
    ui.wait("first sweep", |m| {
        m["type"] == "toast" && m["text"] == "ended 1 idle agent"
    })
    .await;
    ui.send(json!({"op":"end_idle","workspace":"life_admin"}))
        .await;
    ui.wait("second sweep", |m| {
        m["type"] == "toast" && m["text"] == "ended 1 idle agent"
    })
    .await;
    let root = spawn(&mut ui, "Calendar", json!({"workspace":"life_admin"})).await;
    let kid = spawn(
        &mut ui,
        "Reminders",
        json!({"parent":root,"workspace":"development"}),
    )
    .await;
    for (agent, target) in [(&dev, "Build"), (&life, "Appointment")] {
        call(
            &srv,
            Some(agent),
            "task_create",
            json!({"title":target,"scope":"user"}),
        )
        .await
        .unwrap();
    }
    let project = |agent: &str| json!({"name":"Planning","agents":[agent]});
    let a = call(&srv, Some(&dev), "section_create", project(&dev))
        .await
        .unwrap();
    let b = call(&srv, Some(&life), "section_create", project(&root))
        .await
        .unwrap();
    assert_ne!(a["section"], b["section"]);
    let tasks = call(&srv, Some(&kid), "task_list", json!({"scope":"user"}))
        .await
        .unwrap();
    assert_eq!(tasks["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(tasks["tasks"][0]["title"], "Appointment");
    assert!(
        call(
            &srv,
            Some(&dev),
            "task_update",
            json!({"task":tasks["tasks"][0]["id"],"status":"done"})
        )
        .await
        .is_err()
    );
    assert!(
        call(
            &srv,
            Some(&dev),
            "move_to_section",
            json!({"node":root,"section":a["section"]})
        )
        .await
        .is_err()
    );
    for (rid, op) in [
        (
            "kid",
            json!({"op":"workspace_move","node":kid,"workspace":"development"}),
        ),
        (
            "conflict",
            json!({"op":"workspace_move","node":life,"workspace":"development"}),
        ),
        (
            "merge",
            json!({"op":"project_merge","source":a["section"],"keep":b["section"]}),
        ),
        (
            "cross",
            json!({"op":"agent_move","node":dev,"section":b["section"]}),
        ),
    ] {
        let mut op = op;
        op["request_id"] = json!(rid);
        ui.send(op).await;
        ui.wait("invalid move refused", |m| {
            m["type"] == "error" && m["request_id"] == rid
        })
        .await;
    }
    ui.send(json!({"op":"workspace_move","section":b["section"],"workspace":"development","request_id":"moved"})).await;
    ui.wait("moved", |m| m["type"] == "ok" && m["request_id"] == "moved")
        .await;
    let moved = call(&srv, Some(&kid), "task_list", json!({"scope":"user"}))
        .await
        .unwrap();
    assert_eq!(moved["tasks"][0]["title"], "Build");
    drop(ui);
    shutdown(&srv.base).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), srv._child.as_mut().unwrap().wait()).await;
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("reconnected", |m| m["type"] == "hello").await;
    let saved = |title: &str| {
        hello["tree"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["title"] == title)
    };
    assert_eq!(saved("Developer").unwrap()["main"], true);
    assert_eq!(saved("Home").unwrap()["main"], true);
    assert_eq!(saved("Home").unwrap()["workspace"], "life_admin");
    assert_eq!(saved("Reminders").unwrap()["workspace"], "development");
    assert_eq!(saved("Reminders").unwrap()["parent"], root);
    let list = call(&srv, Some(&life), "task_list", json!({"scope":"user"}))
        .await
        .unwrap();
    assert_eq!(list["tasks"][0]["title"], "Appointment");
    assert_eq!(
        call(&srv, Some(&life), "list_sections", json!({}))
            .await
            .unwrap()["sections"],
        json!([])
    );
}
