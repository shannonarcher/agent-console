//! Mock-only host, two open clients, REST and authenticated MCP.
mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;

const API: &str = "/admin/projects-dir";

async fn change(srv: &Server, body: Value) -> u16 {
    post_status(&srv.base, API, &[("Origin", &srv.base), ("X-Console-Admin", "1")], &body.to_string()).await
}

async fn current(srv: &Server) -> Value {
    let info = get_json(&srv.base, API).await;
    assert_eq!(call(srv, None, "get_projects_dir", json!({})).await.unwrap(), info);
    info
}

async fn start(state: &Path) -> Server {
    start_server_with(state, "1", &[("HOST", "127.0.0.1"), ("HEALTH_CHECK_MINUTES", "0")]).await
}

// Wait until the web process has received the host shutdown acknowledgement
// before reusing this state. Dropping the test helper alone can race host exit.
async fn shutdown(mut srv: Server) {
    assert_eq!(post_status(&srv.base, "/admin/shutdown", &[("x-console-admin","1"), ("x-console-scope","all")], "").await, 200);
    let mut web = srv._child.take().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), web.wait()).await.unwrap().unwrap();
}

#[tokio::test]
async fn live_projects_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let default = state.join("projects");
    let first = tmp.path().join("First folder");
    let second = tmp.path().join("Second");
    let srv = start(&state).await;
    let mut a = Browser::connect(&srv.base).await;
    let mut b = Browser::connect(&srv.base).await;
    let initial = current(&srv).await;
    assert_eq!(initial, json!({"projects_dir":default,"default":default,"overridden":false}));
    for ui in [&mut a, &mut b] {
        assert_eq!(ui.wait("initial hello", |m| m["type"] == "hello").await["projects"], initial);
        // Finish the live-stream handshake before changing the folder by HTTP.
        ui.send(json!({"op":"attach","since":0})).await;
        ui.send(json!({"op":"update_get","request_id":"ready"})).await;
        ui.wait("attached", |m| m["type"] == "ok" && m["request_id"] == "ready").await;
    }
    let body = json!({"path": first});
    assert_eq!(post_status(&srv.base, API, &[], &body.to_string()).await, 403);
    assert_eq!(
        post_status(
            &srv.base,
            API,
            &[("Origin", "https://other.example"), ("X-Console-Admin", "1")],
            &body.to_string()
        )
        .await,
        403
    );
    assert_eq!(
        post_status(&srv.base, API, &[("Sec-Fetch-Site", "cross-site"), ("X-Console-Admin", "1")], &body.to_string())
            .await,
        403
    );
    assert!(!first.exists());
    assert_eq!(change(&srv, body).await, 200);
    let selected = current(&srv).await;
    assert_eq!(selected["projects_dir"], json!(first));
    assert_eq!(selected["overridden"], true);
    for ui in [&mut a, &mut b] {
        ui.wait("REST update", |m| m["type"] == "hello" && m["projects"] == selected).await;
    }

    let root = call(&srv, None, "spawn_agent", json!({"engine":"mock","title":"Example"})).await.unwrap();
    let parent = root["id"].as_str().unwrap();
    let repo = first.join("example");
    assert!(repo.join(".git").is_dir() && same_path(root["cwd"].as_str().unwrap(), &repo));
    let list = call(&srv, Some(parent), "list_projects", json!({})).await.unwrap();
    assert_eq!(list["projects_dir"], json!(first));
    assert_eq!(list["projects"][0]["name"], "example");
    let child = call(
        &srv,
        Some(parent),
        "delegate",
        json!({"engine":"mock","project":"example","brief":"fast echo hello","title":"First"}),
    )
    .await
    .unwrap();
    let worker = child["id"].as_str().unwrap();
    let old = first.join(format!("example-worktrees/{worker}-first"));
    assert!(old.join(".git").is_file() && same_path(child["cwd"].as_str().unwrap(), &old));
    assert!(
        call(&srv, Some(worker), "set_projects_dir", json!({"path":second})).await.unwrap_err().contains("top-level")
    );
    assert!(!second.exists());
    let changed = call(&srv, Some(parent), "set_projects_dir", json!({"path":second})).await.unwrap();
    assert_eq!(changed["projects_dir"], json!(second));
    assert_eq!(current(&srv).await, changed);
    for ui in [&mut a, &mut b] {
        ui.wait("MCP update", |m| m["type"] == "hello" && m["projects"] == changed).await;
    }
    let list = call(&srv, Some(parent), "list_projects", json!({})).await.unwrap();
    assert_eq!(list, json!({"projects_dir":second,"projects":[]}));
    let next = call(&srv, Some(parent), "spawn_agent", json!({"engine":"mock","title":"Next"})).await.unwrap();
    let new = second.join(format!("example-worktrees/{}-next", next["id"].as_str().unwrap()));
    eprintln!("Child worktree: {}", next["cwd"]);
    assert!(new.join(".git").is_file() && same_path(next["cwd"].as_str().unwrap(), &new));
    assert!(old.join(".git").is_file() && repo.join(".git").is_dir());
    let file = second.join("file");
    std::fs::write(&file, "keep").unwrap();
    for bad in
        [json!({"path":""}), json!({"path":"relative"}), json!({"path":file}), json!({"path":first,"reset":true})]
    {
        assert_eq!(change(&srv, bad.clone()).await, 400);
        assert!(call(&srv, Some(parent), "set_projects_dir", bad).await.is_err());
        assert_eq!(current(&srv).await, changed);
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    drop((a, b));
    shutdown(srv).await;
    let srv = start(&state).await;
    assert_eq!(current(&srv).await, changed);
    let resumed = call(&srv, None, "get_agent", json!({"node":worker})).await.unwrap();
    assert_eq!(resumed["cwd"], child["cwd"]);
    assert_eq!(change(&srv, json!({"reset":true})).await, 200);
    assert_eq!(current(&srv).await, initial);
    assert!(old.join(".git").is_file() && new.join(".git").is_file());
    shutdown(srv).await;
    let srv = start(&state).await;
    assert_eq!(current(&srv).await, initial);
    shutdown(srv).await;
}
