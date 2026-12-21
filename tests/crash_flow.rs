//! Own both processes by handle. No pid lookup, shared ports or external providers.
mod common;
use common::*;
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::{Child, Command};

const RESUME: &str = "Resumed after unexpected console shutdown";

struct Console {
    host: Child,
    web: Child,
    ui: Browser,
    addr: String,
    base: String,
}

async fn web(state: &Path, addr: &str) -> (Child, Browser, String) {
    let mut srv = start_server_with(state, "10", &[("HOST_ADDR", addr), ("HOST", "127.0.0.1")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert_eq!(hello["engines"][0]["name"], "mock");
    println!("state={} host={addr} web={}", state.display(), srv.base);
    (srv._child.take().unwrap(), ui, srv.base.clone())
}

impl Console {
    async fn start(state: &Path) -> Self {
        let projects = state.join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        let host = Command::new(env!("CARGO_BIN_EXE_agent-console-host"))
            .env("STATE_DIR", state).env("PROJECTS_DIR", &projects).env("AGENT_CWD", &projects)
            .env("HOST_PORT", "0").env("PORT", "0").env("ENGINES", "mock")
            .env("MOCK_STEP_MS", "20").env("IDLE_MINUTES", "0")
            .env("UPDATE_BASE_URL", state.join("no-releases"))
            .stdout(Stdio::null()).kill_on_drop(true).no_window().spawn().unwrap();
        let pid = host.id().unwrap().to_string();
        let addr = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(s) = std::fs::read_to_string(state.join("host.addr"))
                    && s.lines().nth(1) == Some(pid.as_str()) {
                    break s.lines().next().unwrap().to_owned();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let (web, ui, base) = web(state, &addr).await;
        Self { host, web, ui, addr, base }
    }

    async fn kill(mut self) {
        println!("hard kill web={} host={}", self.web.id().unwrap(), self.host.id().unwrap());
        self.web.kill().await.unwrap();
        self.host.kill().await.unwrap();
    }

    async fn spawn(&mut self, title: &str) -> String {
        self.ui.send(json!({"op":"spawn","engine":"mock","mode":"ask","title":title})).await;
        let m = self.ui.wait("spawn", |m| node_titled(m,title).is_some()).await;
        node_titled(&m,title).unwrap()["id"].as_str().unwrap().to_owned()
    }

    async fn op(&mut self, mut op: Value) {
        op["request_id"] = json!("ack");
        self.ui.send(op).await;
        let reply = self.ui.wait("ack", |m| m["request_id"] == "ack").await;
        assert_eq!(reply["type"], "ok", "{reply}");
    }

    async fn queue(&mut self, id: &str) {
        for text in ["slow long original", "fast alpha", "discard", "fast beta"] {
            self.op(json!({"op":"send","node":id,"text":text})).await;
        }
        self.op(json!({"op":"unqueue","node":id,"index":1})).await;
    }

    async fn history(&mut self, id: &str) -> Vec<Value> {
        self.ui.send(json!({"op":"open","node":id})).await;
        self.ui.wait("history", |m| m["type"]=="history" && m["node"]==id).await["events"].as_array().unwrap().clone()
    }
}

fn tree(state: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(state.join("tree.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn web_reconnect_then_hard_kill_resumes_before_fifo_once() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("active").await;
    c.queue(&id).await;
    assert_eq!(tree(state)["nodes"][0]["queue"],json!(["fast alpha","fast beta"]));
    c.web.kill().await.unwrap();
    (c.web,c.ui,c.base) = web(state,&c.addr).await;
    assert!(!c.history(&id).await.iter().any(|e| e["text"]==RESUME));
    assert_eq!(tree(state)["recovery"][&id]["active"]["attempts"],0);
    c.kill().await;

    let mut c = Console::start(state).await;
    c.ui.wait("queued user", |m| ev(m,&id,"user") && m["event"]["text"]=="fast alpha\n\nfast beta").await;
    c.ui.wait("queued end", |m| turn_end(m,&id)).await;
    let rows = c.history(&id).await;
    let order: Vec<_> = rows.iter().filter_map(|e| match e["kind"].as_str()? {
        "user" => e["text"].as_str(), "stop" => Some("stop"),
        "status" if e["text"]==RESUME => Some("resume"), _ => None
    }).collect();
    println!("dispatch history {order:?}");
    assert_eq!(order, ["slow long original","resume","stop","fast alpha\n\nfast beta","stop"]);
    assert_eq!(rows.iter().filter(|e| e["kind"]=="text").count(),2);
    assert!(!rows.iter().any(|e| e["kind"]=="restarted"));
    c.kill().await;
    let mut c = Console::start(state).await;
    assert_eq!(c.history(&id).await,rows);
    c.kill().await;
}

#[tokio::test]
async fn repeated_kills_hold_the_queue_across_restarts() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("loop").await;
    c.queue(&id).await;
    c.kill().await;
    for attempt in 1..=2 {
        let mut c = Console::start(state).await;
        assert_eq!(tree(state)["recovery"][&id]["active"]["attempts"],attempt);
        assert_eq!(c.history(&id).await.iter().filter(|e| e["text"]==RESUME).count(),attempt);
        c.kill().await;
    }
    for _ in 0..2 {
        let mut c = Console::start(state).await;
        let rows = c.history(&id).await;
        assert_eq!(rows.iter().filter(|e| e["text"]==RESUME).count(),2);
        assert!(rows.last().unwrap()["text"].as_str().unwrap().contains("Two automatic attempts"));
        assert_eq!(tree(state)["nodes"][0]["queue"],json!(["fast alpha","fast beta"]));
        c.kill().await;
    }
}

#[tokio::test]
async fn explicit_stops_idle_archive_and_permission_holds() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let idle = c.spawn("idle").await;
    let mut ids = vec![idle];
    for op in ["interrupt","end","archive"] {
        let id = c.spawn(op).await;
        c.queue(&id).await;
        c.op(json!({"op":op,"node":id})).await;
        ids.push(id);
    }
    for (kind,text) in [("approval","fast approve"), ("question","fast ask")] {
        let id = c.spawn(kind).await;
        c.ui.send(json!({"op":"send","node":id,"text":text})).await;
        c.ui.wait(kind, |m| ev(m,&id,kind)).await;
        c.op(json!({"op":"send","node":id,"text":"fast behind hold"})).await;
        ids.push(id);
    }
    c.kill().await;
    for _ in 0..2 {
        let mut c = Console::start(state).await;
        for (i,id) in ids.iter().enumerate() {
            let rows = c.history(id).await;
            assert!(!rows.iter().any(|e| e["text"]==RESUME || e["kind"]=="text"));
            assert_eq!(rows.iter().filter(|e| e["kind"]=="user").count(),usize::from(i!=0));
            if i>=4 {
                assert!(rows.iter().any(|e| e["status"]=="interrupted" && (e["kind"]=="approval" || e["kind"]=="question")));
                assert!(rows.iter().any(|e| e["kind"]=="error" && e["text"].as_str().unwrap().contains("needs review")));
            }
        }
        c.kill().await;
    }
}

#[tokio::test]
async fn full_shutdown_and_legacy_tree_do_not_authorize_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("ended").await;
    c.queue(&id).await;
    let mut legacy = tree(state);
    legacy.as_object_mut().unwrap().remove("recovery");
    legacy["nodes"][0]["status"] = json!("working");
    assert_eq!(post_status(&c.base, "/admin/shutdown", &[("x-console-admin","1"),("x-console-scope","all")],"").await,200);
    tokio::time::timeout(Duration::from_secs(10), async {
        c.web.wait().await.unwrap();
        c.host.wait().await.unwrap();
    }).await.unwrap();
    let mut c = Console::start(state).await;
    assert_eq!(tree(state)["recovery"][&id], "held");
    assert!(!c.history(&id).await.iter().any(|e| e["text"]==RESUME));
    c.kill().await;
    std::fs::write(state.join("tree.json"),legacy.to_string()).unwrap();
    let mut c = Console::start(state).await;
    let rows = c.history(&id).await;
    assert!(rows.iter().any(|e| e["kind"]=="restarted"));
    assert!(!rows.iter().any(|e| e["text"]==RESUME));
    assert_eq!(tree(state)["nodes"][0]["queue"],json!(["fast alpha","fast beta"]));
    c.kill().await;
}

#[tokio::test]
async fn a_gap_between_tree_commit_and_log_append_restores_one_user_row() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("gap").await;
    c.queue(&id).await;
    c.kill().await;
    let path = state.join(format!("{id}.jsonl"));
    let old = std::fs::read_to_string(&path).unwrap();
    let mut prefix = String::new();
    for line in old.lines() {
        if serde_json::from_str::<Value>(line).unwrap()["kind"]=="user" { break; }
        prefix.push_str(line);
        prefix.push('\n');
    }
    std::fs::write(path,prefix).unwrap();
    let mut c = Console::start(state).await;
    let rows = c.history(&id).await;
    assert_eq!(rows.iter().filter(|e| e["text"]=="slow long original").count(),1);
    assert_eq!(rows.iter().filter(|e| e["text"]==RESUME).count(),1);
    c.kill().await;
}

async fn select_middle(action: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn(action).await;
    let original = "slow long original";
    let b = "echo B";
    for text in [original, "fast echo A", b, "fast C"] {
        c.op(json!({"op":"send","node":id,"text":text})).await;
    }
    let revision = tree(state)["nodes"][0]["queue_revision"].clone();
    let mut other = Browser::connect(&c.base).await;
    let hello = other.wait("reload", |m| m["type"]=="hello").await;
    assert_eq!(hello["tree"][0]["queue_revision"],revision);
    c.op(json!({"op":"queue_action","node":id,"action":action,"revision":revision,"index":1})).await;
    other.send(json!({"op":"queue_action","node":id,"action":"remove","revision":revision,"index":1,"request_id":"stale"})).await;
    assert_eq!(other.wait("stale",|m|m["request_id"]=="stale").await["type"],"error");
    if action == "next" {
        let snap = tree(state);
        assert_eq!(snap["nodes"][0]["queue"],json!([b,"fast echo A","fast C"]));
        assert_eq!(snap["nodes"][0]["queue_solo"],1);
        assert_eq!(snap["recovery"][&id]["active"]["user"]["text"],original);
        assert!(!c.history(&id).await.iter().any(|e|e["kind"]=="stop"));
        c.kill().await;
        c = Console::start(state).await;
    }
    c.ui.wait("B alone",|m|ev(m,&id,"user") && m["event"]["text"]==b).await;
    let snap = tree(state);
    assert_eq!(snap["nodes"][0]["queue"],json!(["fast echo A","fast C"]));
    assert_eq!(snap["nodes"][0]["queue_solo"],0);
    assert_eq!(snap["recovery"][&id]["active"]["user"]["text"],b);
    c.ui.wait("mock received B alone",|m|ev(m,&id,"text") && m["event"]["text"]=="ECHO<<echo B>>").await;
    c.ui.wait("mock received remaining batch",|m|ev(m,&id,"text") && m["event"]["text"]=="ECHO<<fast echo A\n\nfast C>>").await;
    let history = c.history(&id).await;
    let users: Vec<_> = history.iter().filter(|e|e["kind"]=="user").map(|e|e["text"].as_str().unwrap()).collect();
    assert_eq!(users,[original,b,"fast echo A\n\nfast C"]);
    assert_eq!(history.iter().any(|e|e["reason"]=="stopped"),action=="now");
    assert_eq!(history.iter().any(|e|e["text"]==RESUME),action=="next");
    c.kill().await;
}

#[tokio::test]
async fn promote_one_across_crash() { select_middle("next").await; }

#[tokio::test]
async fn interrupt_for_one_only() { select_middle("now").await; }

#[tokio::test]
async fn queue_rejects_unsafe_invalid_and_stale_duplicate_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("approval").await;
    c.ui.send(json!({"op":"send","node":id,"text":"fast approve"})).await;
    c.ui.wait("approval", |m| ev(m,&id,"approval")).await;
    for _ in 0..2 {
        c.op(json!({"op":"send","node":id,"text":"same"})).await;
    }
    let rev = tree(state)["nodes"][0]["queue_revision"].clone();
    for (action,index) in [("now",1),("next",2),("bad",0),("remove",-1)] {
        c.ui.send(json!({"op":"queue_action","node":id,"action":action,"revision":rev,"index":index,"request_id":"bad"})).await;
        assert_eq!(c.ui.wait("reject",|m|m["request_id"]=="bad").await["type"],"error");
        assert_eq!(tree(state)["nodes"][0]["queue_revision"],rev);
    }
    c.op(json!({"op":"queue_action","node":id,"action":"next","revision":rev,"index":1})).await;
    c.ui.send(json!({"op":"queue_action","node":id,"action":"remove","revision":rev,"index":0,"request_id":"old"})).await;
    assert_eq!(c.ui.wait("reject duplicate",|m|m["request_id"]=="old").await["type"],"error");
    let snap = tree(state);
    assert_eq!(snap["nodes"][0]["queue"],json!(["same","same"]));
    assert_eq!(snap["recovery"][&id]["active"]["blocked"],true);
    c.kill().await;
}

#[tokio::test]
async fn legacy_promotions_preserve_attachments_and_recover_interrupted_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("legacy").await;
    c.queue(&id).await;
    c.kill().await;
    let mut snap = tree(state);
    let n = &mut snap["nodes"][0];
    for key in ["queue_revision", "queue_solo"] {
        n.as_object_mut().unwrap().remove(key);
    }
    n["queue"] = json!(["fast A\n- a.png","echo B\n- b.png","fast C"]);
    n["queued_images"] = json!(["a.png","b.png"].map(|relative| json!({
        "path": state.join(relative), "relative": relative, "hash":"fixture", "mime":"image/png"
    })));
    snap["recovery"][&id] = json!("held");
    let path = state.join("tree.json");
    std::fs::write(&path,snap.to_string()).unwrap();
    let mut c = Console::start(state).await;
    c.ui.send(json!({"op":"node_get","node":id})).await;
    let node = c.ui.wait("legacy queue",|m|m["type"]=="node" && m["node"]["id"]==id).await;
    c.op(json!({"op":"queue_action","action":"next","node":id,"revision":node["node"]["queue_revision"],"index":1})).await;
    c.kill().await;
    let mut snap = tree(state);
    assert_eq!(snap["recovery"][&id],"held");
    // Simulate the durable state after an interrupt but before its Stop event.
    snap["recovery"][&id] = json!({"queued":{"attempts":0}});
    std::fs::write(&path,snap.to_string()).unwrap();
    let c = Console::start(state).await;
    let snap = tree(state);
    let active = &snap["recovery"][&id]["active"];
    assert_eq!(active["user"]["text"],"echo B\n- b.png");
    assert_eq!(active["turn"]["images"][0]["relative"],"b.png");
    assert_eq!(snap["nodes"][0]["queued_images"][0]["relative"],"a.png");
    assert_eq!(snap["nodes"][0]["queued_images"].as_array().unwrap().len(),1);
    assert_eq!(snap["nodes"][0]["queue"],json!(["fast A\n- a.png","fast C"]));
    c.kill().await;
}

#[tokio::test]
async fn failed_queue_write_does_not_interrupt_or_reorder() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let mut c = Console::start(state).await;
    let id = c.spawn("failed save").await;
    c.queue(&id).await;
    let before = tree(state)["nodes"][0].clone();
    std::fs::create_dir(state.join("tree.json.tmp")).unwrap();
    c.ui.send(json!({"op":"queue_action","action":"now","node":id,"revision":before["queue_revision"],"index":1,"request_id":"fail"})).await;
    assert_eq!(c.ui.wait("write error", |m|m["request_id"]=="fail").await["type"],"error");
    c.ui.send(json!({"op":"node_get","node":id})).await;
    let node = c.ui.wait("unchanged",|m|m["type"]=="node" && m["node"]["id"]==id).await;
    assert_eq!(node["node"]["queue_revision"],before["queue_revision"]);
    assert_eq!(node["node"]["queue"],before["queue"]);
    assert_eq!(tree(state)["recovery"][&id]["active"]["user"]["text"],"slow long original");
    c.kill().await;
}
