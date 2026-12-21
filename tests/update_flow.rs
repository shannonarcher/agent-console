//! Self-update end to end with real processes: a console installed in its own folder, a
//! local release folder standing in for GitHub (UPDATE_BASE_URL), the nightly channel. An
//! update swaps the binaries, restarts the console and keeps every agent, chat, routine and
//! skill; a broken build fails its health check and is rolled back. Each outcome is a card
//! in the main chat.
mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};
use tokio::process::Command;

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn health(base: &str) -> Option<Value> {
    let host = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(host).await.ok()?;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    s.write_all(format!("GET /healthz HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.ok()?;
    let mut out = String::new();
    tokio::time::timeout(Duration::from_secs(3), s.read_to_string(&mut out)).await.ok()?.ok()?;
    let body = out.split_once("\r\n\r\n")?.1;
    serde_json::from_str(&body[body.find('{')?..=body.rfind('}')?]).ok()
}

/// Waits until the console answers as `commit` (and is attached to its engine host).
async fn wait_for_commit(base: &str, commit: &str, secs: u64) -> Value {
    let t = Instant::now();
    loop {
        if let Some(h) = health(base).await {
            if h["version"]["commit"] == commit && h["host_connected"] == true {
                return h;
            }
        }
        assert!(t.elapsed() < Duration::from_secs(secs), "the console did not come back as {commit}");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// A release in `<rel>/nightly`: an archive of `pkg` and its manifest.
fn release(rel: &Path, pkg: &Path, commit: &str, date: u64, changes: &[&str]) {
    let dir = rel.join("nightly");
    std::fs::create_dir_all(&dir).unwrap();
    let b = json!({"version": "0.1.0", "commit": commit, "channel": "nightly", "date": date});
    std::fs::write(pkg.join("version.json"), b.to_string()).unwrap();
    let name = format!("agent-console-{}.tar.gz", agent_console::updater::target());
    let st = std::process::Command::new("tar").arg("-czf").arg(dir.join(&name)).arg("-C").arg(pkg).arg(".").status().unwrap();
    assert!(st.success());
    let sum = agent_console::updater::sha256_file(&dir.join(&name)).unwrap();
    let mut m = b.clone();
    m["changes"] = json!(changes);
    m["assets"] = json!({ agent_console::updater::target(): {"name": name, "sha256": sum} });
    std::fs::write(dir.join("manifest.json"), m.to_string()).unwrap();
}

fn copy_bins(to: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(to).unwrap();
    let server = PathBuf::from(env!("CARGO_BIN_EXE_agent-console"));
    let host = PathBuf::from(env!("CARGO_BIN_EXE_agent-console-host"));
    let (s, h) = (to.join(format!("agent-console{EXE}")), to.join(format!("agent-console-host{EXE}")));
    std::fs::copy(&server, &s).unwrap();
    std::fs::copy(&host, &h).unwrap();
    (s, h)
}

async fn update_to(ui: &mut Browser, commit: &str) {
    ui.send(json!({"op": "update_check"})).await;
    // Active-count broadcasts can still carry the previous check's result.
    ui.wait("new check", |m| m["type"] == "update_status" && m["status"] == "checking").await;
    let st = ui.wait("available", |m| m["type"] == "update_status" && matches!(m["status"].as_str(), Some("available" | "error" | "up_to_date"))).await;
    assert_eq!(st["status"], "available", "{st}");
    assert_eq!(st["available"]["build"]["commit"], commit);
    assert_eq!(st["available"]["how"], "artifact");
    ui.send(json!({"op": "update_install"})).await;
    ui.wait("applying", |m| m["type"] == "update_status" && m["status"] == "applying").await;
}

/// Stops the console at `port` when the test ends, pass or fail: the update restarts it
/// detached, so it is not this test's child.
struct StopOnDrop(u16);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = agent_console::updater::local_http(self.0, "POST", "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")]);
    }
}

/// Main's history once it has an update card with `state`.
async fn card_in(base: &str, node: &str, state: &str) -> (Vec<Value>, Value) {
    let t = Instant::now();
    loop {
        let ev = history(base, node).await;
        if let Some(c) = ev.iter().rev().find(|e| e["kind"] == "update").filter(|c| c["state"] == state).cloned() {
            return (ev, c);
        }
        assert!(t.elapsed() < Duration::from_secs(15), "no {state} update card in {node}");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn history(base: &str, node: &str) -> Vec<Value> {
    let mut ui = Browser::connect(base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "open", "node": node})).await;
    let h = ui.wait("history", |m| m["type"] == "history" && m["node"] == node).await;
    h["events"].as_array().unwrap().clone()
}

#[tokio::test]
async fn updates_keep_state_and_roll_back_a_broken_build() {
    let t = tempfile::tempdir().unwrap();
    let install = t.path().join("install");
    let state = t.path().join("state");
    let rel = t.path().join("releases");
    let (server, _) = copy_bins(&install);
    std::fs::create_dir_all(t.path().join("projects")).unwrap();
    let port = free_port();
    assert_ne!(port, 4833);
    let base = format!("http://127.0.0.1:{port}");
    let _stop = StopOnDrop(port);
    let mut child = Command::new(&server)
        .env("PORT", port.to_string())
        .env("HOST_PORT", "0")
        .env("STATE_DIR", &state)
        .env("PROJECTS_DIR", t.path().join("projects"))
        .env("AGENT_CWD", t.path().join("projects"))
        .env("HOST_IDLE_EXIT_SECS", "30")
        .env("ENGINES", "mock")
        .env("MOCK_STEP_MS", "12")
        .env("IDLE_MINUTES", "0")
        .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"))
        .env("UPDATE_BASE_URL", &rel)
        .env("UPDATE_HEALTH_SECS", "20")
        .current_dir(t.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window()
        .spawn()
        .unwrap();
    let first = wait_for_commit(&base, agent_console::updater::compiled().commit.as_str(), 20).await;
    assert_eq!(first["version"]["channel"], agent_console::updater::compiled().channel);
    let srv = Server { _child: None, base: base.clone(), token: std::fs::read_to_string(state.join("mcp-token")).unwrap().trim().to_string() };

    // ---- state worth keeping: an agent with a chat, a routine, a skill ----
    let mut ui = Browser::connect(&base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let tr = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&tr, "Main").unwrap()["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "send", "node": mid, "text": "fast remember the blue door"})).await;
    ui.wait("turn", |m| turn_end(m, &mid)).await;
    let r = call(&srv, Some(&mid), "routine_create", json!({"name": "Morning check", "prompt": "check things", "schedule": "0 8 * * *", "enabled": false})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    call(&srv, Some(&mid), "save_skill", json!({"name": "door-check", "description": "Check the door.", "body": "1. Look at the door.", "why": "test"})).await.unwrap();

    // ---- settings: nightly; nothing newer yet ----
    ui.send(json!({"op": "update_get"})).await;
    let st = ui.wait("status", |m| m["type"] == "update_status").await;
    assert_eq!((st["settings"]["channel"].as_str(), st["settings"]["auto"].as_bool(), st["settings"]["time"].as_str()), (Some("stable"), Some(true), Some("04:00")));
    ui.send(json!({"op": "update_settings", "channel": "nightly", "time": "25:00"})).await;
    ui.wait("bad time", |m| m["type"] == "toast" && m["text"].as_str().unwrap_or("").contains("HH:MM")).await;
    ui.send(json!({"op": "update_settings", "channel": "nightly", "auto": false})).await;
    ui.wait("saved", |m| m["type"] == "update_status" && m["settings"]["channel"] == "nightly" && m["settings"]["auto"] == false).await;
    // an older nightly than this build: up to date
    let pkg = t.path().join("pkg");
    copy_bins(&pkg);
    // A source archive without git metadata has a build date of zero.
    release(&rel, &pkg, "0ld0000", 0, &["old"]);
    ui.send(json!({"op": "update_check"})).await;
    ui.wait("up to date", |m| m["type"] == "update_status" && m["status"] == "up_to_date").await;

    // ---- a newer nightly: installed, restarted, everything still there ----
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    release(&rel, &pkg, "feed123", now + 3600, &["Skills library", "Draft PRs", "Update channels"]);
    // Two independent active turns. Keep queued work behind its own turn.
    ui.send(json!({"op":"spawn","engine":"mock","title":"Second"})).await;
    let tr = ui.wait("second", |m| node_titled(m,"Second").is_some()).await;
    let second = node_titled(&tr,"Second").unwrap()["id"].as_str().unwrap().to_string();
    for id in [&mid, &second] {
        ui.send(json!({"op":"send","node":id,"text":"slow long unfinished request"})).await;
        ui.wait("active", |m| ev(m,id,"user")).await;
        for text in ["fast queued alpha", "fast queued beta"] {
            ui.send(json!({"op":"send","node":id,"text":text})).await;
        }
    }
    ui.send(json!({"op":"update_check"})).await;
    let found = ui.wait("available", |m| m["type"]=="update_status" && m["status"]=="available").await;
    assert_eq!(found["active"],2);
    ui.send(json!({"op":"update_install"})).await;
    ui.wait("waiting", |m| m["type"]=="update_status" && m["status"]=="waiting").await;
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(health(&base).await.unwrap()["version"],first["version"]);
    ui.send(json!({"op":"update_cancel"})).await;
    ui.wait("cancelled", |m| m["type"]=="update_status" && m["status"]=="available").await;
    ui.send(json!({"op":"update_install","now":true})).await;
    ui.wait("applying", |m| m["type"]=="update_status" && m["status"]=="applying").await;
    drop(ui);
    let h = wait_for_commit(&base, "feed123", 90).await;
    assert_eq!(h["version"]["channel"], "nightly");
    let _ = child.wait().await; // the first server exited for the update
    let mut ui = Browser::connect(&base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert!(hello["tree"].as_array().unwrap().iter().any(|n| n["id"] == mid.as_str() && n["main"] == true), "the agent survived");
    assert!(hello["routines"].as_array().unwrap().iter().any(|r| r["id"] == rid.as_str()), "the routine survived");
    assert!(hello["skills"].as_array().unwrap().iter().any(|k| k["slug"] == "door-check"), "the skill survived");
    let (ev, card) = card_in(&base, &mid, "updated").await;
    let saved: Value = serde_json::from_slice(&std::fs::read(state.join("updates/state-backup/tree.json")).unwrap()).unwrap();
    assert_eq!(saved["upgrade"]["active"].as_object().unwrap().len(),2);
    assert!(state.join("updates/state-backup").join(format!("{mid}.jsonl")).exists());
    assert!(!state.join("updates/state-backup/updates").exists());
    for id in [&mid, &second] {
        let n = saved["nodes"].as_array().unwrap().iter().find(|n| n["id"]==*id).unwrap();
        assert_eq!(n["queue"],json!(["fast queued alpha","fast queued beta"]));
        let start = Instant::now();
        loop {
            let rows = history(&base,id).await;
            let resumed = rows.iter().position(|e| e["text"]=="Resumed after console upgrade").unwrap();
            if rows[resumed..].iter().filter(|e| e["kind"]=="stop").count() == 2 {
                let users: Vec<_> = rows.iter().filter(|e| e["kind"]=="user").map(|e| e["text"].as_str().unwrap()).collect();
                assert_eq!(users.iter().filter(|s|s.contains("unfinished request")).count(),1);
                assert_eq!(users.last().unwrap(),&"fast queued alpha\n\nfast queued beta");
                assert_eq!(users.iter().filter(|s|s.contains("queued alpha")).count(),1);
                assert_eq!(rows[resumed..].iter().filter(|e| e["kind"]=="text").count(),2);
                assert!(!rows.iter().any(|e|e["kind"]=="restarted"));
                break;
            }
            assert!(start.elapsed()<Duration::from_secs(20),"resume stalled");
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    assert!(ev.iter().any(|e| e["kind"] == "user" && e["text"].as_str().unwrap_or("").contains("blue door")), "the chat survived");
    assert_eq!(card["count"].as_u64(), Some(3));
    assert!(card["to"].as_str().unwrap().contains("feed123"), "{card}");
    assert!(state.join("updates/backup").join(format!("agent-console{EXE}")).is_file(), "the old build is kept as a backup");
    // still on nightly, auto off: the settings survived too
    ui.send(json!({"op": "update_get"})).await;
    let st = ui.wait("status", |m| m["type"] == "update_status").await;
    assert_eq!((st["settings"]["channel"].as_str(), st["settings"]["auto"].as_bool()), (Some("nightly"), Some(false)));
    assert_eq!(st["current"]["commit"], "feed123");

    // ---- a broken nightly: fails its health check, rolled back ----
    std::fs::write(pkg.join(format!("agent-console{EXE}")), "not a program").unwrap();
    release(&rel, &pkg, "badc0de", now + 7200, &["Broken"]);
    update_to(&mut ui, "badc0de").await;
    drop(ui);
    // down, then back as feed123
    let t0 = Instant::now();
    while health(&base).await.is_some() && t0.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    wait_for_commit(&base, "feed123", 120).await;
    let (ev, card) = card_in(&base, &mid, "rolled_back").await;
    let last: Value = serde_json::from_str(&std::fs::read_to_string(state.join("updates/last.json")).unwrap()).unwrap();
    assert_eq!(last["state"], "rolled_back", "{last}");
    assert_eq!(ev.iter().filter(|e| e["text"] == "Resumed after console upgrade").count(), 1, "old checkpoint replayed");
    assert_eq!(ev.iter().filter(|e| e["kind"] == "user" && e["text"].as_str().unwrap().contains("queued beta")).count(), 1);
    assert!(card["message"].as_str().unwrap().contains("health check"), "{card}");
    assert!(ev.iter().any(|e| e["kind"] == "user" && e["text"].as_str().unwrap_or("").contains("blue door")));

}
