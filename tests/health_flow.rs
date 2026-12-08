//! Engine health with a stand-in `claude` CLI: the console reads its login state and its
//! connectors on start, shows them (names and states only, never a URL or token), notes
//! each problem once in the main chat, and checks again on request.
mod common;

use common::*;
use serde_json::{json, Value};

/// A fake `claude` that is signed out and has one connector needing a sign-in.
fn fake_claude(dir: &std::path::Path) -> String {
    if cfg!(windows) {
        let p = dir.join("claude.cmd");
        let script = "@echo off\r\nif \"%1\"==\"auth\" goto auth\r\nif \"%1\"==\"mcp\" goto mcp\r\nexit /b 1\r\n:auth\r\necho {\"loggedIn\": false, \"authMethod\": \"none\"}\r\nexit /b 0\r\n:mcp\r\necho Checking MCP server health...\r\necho.\r\necho linear: https://mcp.example/sse?token=SECRET123 (SSE) - ! Needs authentication\r\necho files: npx files - Connected\r\nexit /b 0\r\n";
        std::fs::write(&p, script).unwrap();
        p.to_string_lossy().to_string()
    } else {
        let p = dir.join("claude");
        let script = "#!/bin/sh\ncase \"$1\" in\n  auth) echo '{\"loggedIn\": false, \"authMethod\": \"none\"}' ;;\n  mcp) printf 'Checking MCP server health...\n\nlinear: https://mcp.example/sse?token=SECRET123 (SSE) - ! Needs authentication\nfiles: npx files - Connected\n' ;;\n  *) exit 1 ;;\nesac\n";
        std::fs::write(&p, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p.to_string_lossy().to_string()
    }
}

fn claude_health(m: &Value) -> Option<&Value> {
    (m["type"] == "health").then(|| m["engines"].as_array()).flatten().and_then(|l| l.iter().find(|e| e["engine"] == "claude"))
}

#[tokio::test]
async fn engine_login_and_connectors() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_claude(dir.path());
    let srv = start_server_with(dir.path(), "1", &[("ENGINES", "claude,mock"), ("CLAUDE_BIN", &bin)]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    // the main bot (mock) exists before the first check, 3 s after start
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let main = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    let h = ui.wait("health", |m| claude_health(m).is_some()).await;
    let c = claude_health(&h).unwrap();
    assert_eq!(c["logged_in"], false);
    assert_eq!(c["connectors"], json!([{"name": "linear", "state": "needs_auth", "status": "Needs authentication"}, {"name": "files", "state": "ok", "status": "Connected"}]));
    assert!(!h.to_string().contains("SECRET123") && !h.to_string().contains("mcp.example"), "names and states only");

    // each problem is noted once in the main chat (just before the health frame)
    let notes = |ui: &Browser| ui.seen(|m| ev(m, &main, "status") && m["event"]["text"].as_str().unwrap().starts_with("Needs you:")).iter().map(|m| m["event"]["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(
        notes(&ui),
        ["Needs you: Claude Code is not signed in: run `claude auth login`", "Needs you: the Claude Code connector \"linear\" needs a sign-in (`/mcp` in a Claude Code session)"]
    );

    // check again: the same problems are not repeated
    ui.send(json!({"op": "health_check", "request_id": "again"})).await;
    ui.wait("ok", |m| m["type"] == "ok" && m["request_id"] == "again").await;
    ui.wait("health 2", |m| claude_health(m).is_some()).await;
    ui.drain_for(std::time::Duration::from_millis(500)).await;
    assert_eq!(notes(&ui).len(), 2);
    // a new page gets the latest results in hello
    let mut ui2 = Browser::connect(&srv.base).await;
    let hello = ui2.wait("hello 2", |m| m["type"] == "hello").await;
    assert!(hello["health"].as_array().unwrap().iter().any(|e| e["engine"] == "claude"));
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}
