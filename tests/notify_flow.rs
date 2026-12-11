//! Outbound notifications on the mock engine: a webhook POST (to a local listener here) for a
//! routine report and for an agent waiting on an approval, a test notification, and the
//! webhook URL never echoed back to the browser.
mod common;

use common::*;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// A tiny HTTP server that answers 200 and hands each request body (JSON) to the test.
async fn listener() -> (String, mpsc::UnboundedReceiver<Value>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook/secret-token", l.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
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

async fn next(rx: &mut mpsc::UnboundedReceiver<Value>, kind: &str) -> Value {
    loop {
        let v = tokio::time::timeout(std::time::Duration::from_secs(20), rx.recv()).await.expect("no notification").unwrap();
        if v["kind"] == kind {
            return v;
        }
    }
}

#[tokio::test]
async fn webhook_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert_eq!(hello["notify"]["desktop"], false, "off by default");
    assert!(hello["notify"]["webhook"].is_null());

    let (url, mut rx) = listener().await;
    ui.send(json!({"op": "notify_save", "settings": {"webhook": "not a url"}, "request_id": "bad"})).await;
    ui.wait("refused", |m| m["type"] == "error" && m["request_id"] == "bad").await;
    ui.send(json!({"op": "notify_save", "settings": {"webhook": url}})).await;
    let h = ui.wait("saved", |m| m["type"] == "hello" && m["notify"]["webhook"].is_string()).await;
    assert!(!h.to_string().contains("secret-token"), "the URL is masked for the browser");

    ui.send(json!({"op": "notify_test"})).await;
    let t = next(&mut rx, "test").await;
    assert_eq!(t["text"], t["content"]);

    // an agent waiting on an approval
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Careful", "mode": "ask", "prompt": "fast approve"})).await;
    let tr = ui.wait("agent", |m| node_titled(m, "Careful").is_some()).await;
    let id = node_titled(&tr, "Careful").unwrap()["id"].as_str().unwrap().to_string();
    let n = next(&mut rx, "needs_you").await;
    assert_eq!(n["title"], "\"Careful\" needs you");
    assert!(n["message"].as_str().unwrap().contains("bun test"), "{n}");
    assert!(n["url"].as_str().unwrap().ends_with(&format!("/?chat={id}")), "{n}");

    // a routine report
    let r = call(&srv, Some(&id), "routine_create", json!({"name": "Nightly check", "prompt": "fast all green", "in_minutes": 0.01})).await.unwrap();
    assert!(r["routine"]["id"].is_string());
    let rep = next(&mut rx, "routine_report").await;
    assert_eq!(rep["title"], "Routine \"Nightly check\"");
    assert!(rep["text"].as_str().unwrap().starts_with("Routine \"Nightly check\": "), "{rep}");

    // switched off: nothing more is sent
    ui.send(json!({"op": "notify_save", "settings": {"webhook": ""}})).await;
    ui.wait("removed", |m| m["type"] == "hello" && m["notify"]["webhook"].is_null()).await;
    ui.send(json!({"op": "notify_test", "request_id": "off"})).await;
    ui.wait("nothing on", |m| m["type"] == "error" && m["request_id"] == "off").await;
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}

/// B34: a failed daily update check shows in the console's update status, never as a card
/// in an agent's chat.
#[tokio::test]
async fn a_failed_update_check_stays_out_of_chats() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("agents").join("a1").join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        dir.path().join("tree.json"),
        json!({"nodes": [{"id": "a1", "parent": null, "title": "Main", "engine": "mock", "model": "mock-1", "effort": "high", "perm_mode": "auto", "cwd": home, "main": true}], "nextAgent": 2, "nextSub": 1}).to_string(),
    )
    .unwrap();
    // nothing listens on port 9: the check that is due at startup fails
    let srv = start_server_env(dir.path(), "1", &[("UPDATE_BASE_URL", "http://127.0.0.1:9/none")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    let st = ui.wait("check failed", |m| m["type"] == "update_status" && m["status"] == "error").await;
    assert!(st["message"].as_str().unwrap().contains("check failed"), "{st}");
    ui.drain_for(std::time::Duration::from_millis(1000)).await;
    assert!(ui.seen(|m| ev(m, "a1", "update")).is_empty(), "no update card in Main's chat");
    let main = call(&srv, None, "read_transcript", json!({"node": "a1"})).await.unwrap();
    assert!(!main.to_string().contains("update check failed"), "{main}");
}
