//! Engine health with a stand-in `claude` CLI: the console reads its login state and its
//! connectors on start, shows them (names and states only, never a URL or token), sends at
//! most one notification for new problems (never a line in a chat, B35, not even after a
//! restart), and checks again on request.
mod common;

use common::*;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// A tiny HTTP server that answers 200 and hands each JSON body to the test.
async fn listener() -> (String, mpsc::UnboundedReceiver<Value>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", l.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = vec![];
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                        if body.len() >= len {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                            if let Ok(v) = serde_json::from_str::<Value>(&body[..len]) {
                                let _ = tx.send(v);
                            }
                            break;
                        }
                    }
                }
            });
        }
    });
    (url, rx)
}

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
    let srv = start_server_env(dir.path(), "1", &[("ENGINES", "claude,mock"), ("CLAUDE_BIN", &bin)]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    let (url, mut hooks) = listener().await;
    ui.send(json!({"op": "notify_save", "settings": {"webhook": url}})).await;
    // the main bot (mock) exists before the first check, 3 s after start
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let main = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    let h = ui.wait("health", |m| claude_health(m).is_some()).await;
    let c = claude_health(&h).unwrap();
    assert_eq!(c["logged_in"], false);
    assert_eq!(c["connectors"], json!([{"name": "linear", "state": "needs_auth", "status": "Needs authentication"}, {"name": "files", "state": "ok", "status": "Connected"}]));
    assert!(!h.to_string().contains("SECRET123") && !h.to_string().contains("mcp.example"), "names and states only");

    // B35: one notification for both problems, nothing in any chat
    let n = tokio::time::timeout(std::time::Duration::from_secs(10), hooks.recv()).await.expect("a notification").unwrap();
    assert_eq!(n["kind"], "needs_you", "{n}");
    let text = n["text"].as_str().unwrap();
    assert!(text.contains("not signed in") && text.contains("\"linear\" needs a sign-in"), "{n}");
    let chat_notes = |ui: &Browser| ui.seen(|m| ev(m, &main, "status") && m["event"]["text"].as_str().unwrap_or("").starts_with("Needs you:")).len();
    assert_eq!(chat_notes(&ui), 0, "nothing in Main's chat");

    // check again: the same problems are not notified again
    ui.send(json!({"op": "health_check"})).await;
    ui.wait("health 2", |m| claude_health(m).is_some()).await;
    ui.drain_for(std::time::Duration::from_millis(500)).await;
    assert!(hooks.try_recv().is_err(), "no second notification");
    // a new page gets the latest results in hello
    let mut ui2 = Browser::connect(&srv.base).await;
    let hello = ui2.wait("hello 2", |m| m["type"] == "hello").await;
    assert!(hello["health"].as_array().unwrap().iter().any(|e| e["engine"] == "claude"));
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
    drop(srv);

    // a restart: the same problems, nothing new: no notification, no chat line
    let srv = start_server_env(dir.path(), "1", &[("ENGINES", "claude,mock"), ("CLAUDE_BIN", &bin)]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello 3", |m| m["type"] == "hello").await;
    ui.wait("health 3", |m| claude_health(m).is_some()).await;
    ui.drain_for(std::time::Duration::from_millis(1000)).await;
    assert!(hooks.try_recv().is_err(), "a restart does not notify the same problems again");
    let main_log = call(&srv, None, "read_transcript", json!({"node": main})).await.unwrap();
    assert!(!main_log.to_string().contains("Needs you:"), "{main_log}");
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}
