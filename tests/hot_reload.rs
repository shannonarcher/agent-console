//! Hot reload: the web server is killed in the middle of a streaming turn and a
//! new one is started on the same port. The browser reconnects, tells the host
//! the last broadcast sequence it saw, and must receive the rest of the stream
//! with no gap: every token delta, in order, adding up to the final text.
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};

/// No console window for child processes on Windows (tests would flash one per server).
trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}
impl NoWindow for Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        self
    }
}
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

struct Web {
    child: Child,
    base: String,
}

async fn start_web(state_dir: &std::path::Path, port: u16) -> Web {
    let exe = env!("CARGO_BIN_EXE_agent-console");
    for attempt in 0..20 {
        let mut child = Command::new(exe)
            .env("PORT", port.to_string())
            .env("STATE_DIR", state_dir)
            .env("PROJECTS_DIR", std::path::Path::new(&state_dir).join("projects"))
            .env("ENGINES", "mock")
            .env("MOCK_STEP_MS", "20")
            .env("IDLE_MINUTES", "0")
            .env("HOST_IDLE_EXIT_SECS", "20")
            .env("WATCH_STATIC", "0")
            .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .no_window()
            .spawn()
            .expect("spawn web server");
        let stdout = child.stdout.take().unwrap();
        let mut lines = BufReader::new(stdout).lines();
        let got = tokio::time::timeout(Duration::from_secs(20), async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(i) = line.find("http://") {
                    let rest = &line[i..];
                    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    return Some(rest[..end].to_string());
                }
            }
            None
        })
        .await
        .ok()
        .flatten();
        match got {
            Some(base) => {
                tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
                return Web { child, base };
            }
            None => {
                // the port may still be held by the process we just killed; try again
                let _ = child.kill().await;
                tokio::time::sleep(Duration::from_millis(250)).await;
                assert!(attempt < 19, "web server did not start on port {port}");
            }
        }
    }
    unreachable!()
}

struct Browser {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Browser {
    async fn connect(base: &str) -> Browser {
        let url = base.replace("http://", "ws://") + "/ws";
        let (ws, _) = tokio_tungstenite::connect_async(url).await.expect("ws connect");
        Browser { ws }
    }
    async fn send(&mut self, v: Value) {
        self.ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }
    async fn next(&mut self) -> Option<Value> {
        loop {
            match tokio::time::timeout(Duration::from_secs(20), self.ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(t.as_str()).ok(),
                Ok(Some(Ok(_))) => continue,
                _ => return None,
            }
        }
    }
}

async fn free_port() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    l.local_addr().unwrap().port()
}

async fn http_get(url: &str) -> Value {
    let rest = url.trim_start_matches("http://");
    let (host, path) = rest.split_once('/').map(|(h, p)| (h.to_string(), format!("/{p}"))).unwrap();
    let mut s = TcpStream::connect(&host).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    serde_json::from_str(text.split("\r\n\r\n").nth(1).unwrap_or("{}").trim()).unwrap_or(Value::Null)
}

async fn shutdown_all(base: &str) {
    let host = base.trim_start_matches("http://").to_string();
    if let Ok(mut s) = TcpStream::connect(&host).await {
        let _ = s
            .write_all(format!("POST /admin/shutdown HTTP/1.1\r\nHost: {host}\r\nx-console-admin: 1\r\nx-console-scope: all\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes())
            .await;
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf).await;
    }
}

#[tokio::test]
async fn web_restart_mid_stream_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port().await;
    let mut web1 = start_web(dir.path(), port).await;
    let health1 = http_get(&format!("{}/healthz", web1.base)).await;
    assert_eq!(health1["host_connected"], true);
    let host_addr = health1["host"].as_str().unwrap().to_string();

    let mut b = Browser::connect(&web1.base).await;
    let hello = b.next().await.expect("hello");
    assert_eq!(hello["type"], "hello");
    // a slow turn: ~90 ms per token, long enough to restart the web server underneath it
    b.send(json!({"op": "spawn", "engine": "mock", "title": "HR", "prompt": "slow"})).await;

    let mut node = String::new();
    let mut last_seq = 0u64;
    let mut text_before = String::new();
    let mut deltas_before = 0;
    loop {
        let m = b.next().await.expect("stream before restart");
        if let Some(s) = m.get("s").and_then(|s| s.as_u64()) {
            assert_eq!(s, last_seq + 1, "sequence gap before restart");
            last_seq = s;
        }
        if m["type"] == "tree" && node.is_empty() {
            node = m["tree"][0]["id"].as_str().unwrap().to_string();
        }
        if m["type"] == "delta" && m["block"] == "text" {
            text_before.push_str(m["text"].as_str().unwrap());
            deltas_before += 1;
            if deltas_before >= 3 {
                break;
            }
        }
    }
    assert!(!node.is_empty());

    // Crash the web server (what a rebuild does) and bring a new one up on the same port.
    web1.child.kill().await.unwrap();
    drop(b);
    let web2 = start_web(dir.path(), port).await;
    assert_eq!(web2.base, web1.base);
    let health2 = http_get(&format!("{}/healthz", web2.base)).await;
    assert_eq!(health2["host_connected"], true);
    assert_eq!(health2["host"].as_str().unwrap(), host_addr, "the new web server attached to the same engine host");

    // The browser reconnects and asks for everything after the last sequence it saw.
    let mut b = Browser::connect(&web2.base).await;
    b.send(json!({"op": "attach", "since": last_seq})).await;
    let mut text_after = String::new();
    let mut deltas_after = 0;
    let mut final_text: Option<String> = None;
    let mut got_hello = false;
    loop {
        let m = b.next().await.expect("stream after restart");
        if m["type"] == "hello" {
            got_hello = true;
            let n = m["tree"].as_array().unwrap().iter().find(|n| n["id"] == node.as_str()).unwrap();
            assert_eq!(n["status"], "working", "the turn is still running on the host");
            continue;
        }
        assert_ne!(m["type"], "resync", "replay must cover the gap");
        if let Some(s) = m.get("s").and_then(|s| s.as_u64()) {
            assert_eq!(s, last_seq + 1, "sequence gap across the restart");
            last_seq = s;
        }
        if m["type"] == "delta" && m["block"] == "text" && m["node"] == node.as_str() {
            text_after.push_str(m["text"].as_str().unwrap());
            deltas_after += 1;
        }
        if m["type"] == "event" && m["node"] == node.as_str() && m["event"]["kind"] == "text" {
            final_text = Some(m["event"]["text"].as_str().unwrap().to_string());
        }
        if m["type"] == "event" && m["node"] == node.as_str() && m["event"]["kind"] == "stop" {
            break;
        }
    }
    assert!(got_hello);
    assert!(deltas_after > 0, "tokens kept streaming after the restart");
    let streamed = format!("{text_before}{text_after}");
    assert_eq!(final_text.as_deref(), Some(streamed.as_str()), "every token reached the browser exactly once");
    assert_eq!(health2["host_reconnects"], 0);

    shutdown_all(&web2.base).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(web2);
}

/// The same guarantee with a fast stream (a token every millisecond): a browser that
/// reconnects while frames are flying must see a contiguous sequence, because the web
/// server holds live frames back until the host confirms the replay point.
#[tokio::test]
async fn reconnect_during_fast_stream_is_contiguous() {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port().await;
    let web = {
        // same harness, faster mock
        let exe = env!("CARGO_BIN_EXE_agent-console");
        let mut child = Command::new(exe)
            .env("PORT", port.to_string())
            .env("STATE_DIR", dir.path())
            .env("PROJECTS_DIR", dir.path().join("projects"))
            .env("ENGINES", "mock")
            .env("MOCK_STEP_MS", "1")
            .env("IDLE_MINUTES", "0")
            .env("HOST_IDLE_EXIT_SECS", "20")
            .env("WATCH_STATIC", "0")
            .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .no_window()
            .spawn()
            .expect("spawn web server");
        let stdout = child.stdout.take().unwrap();
        let mut lines = BufReader::new(stdout).lines();
        let mut base = String::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(i) = line.find("http://") {
                let rest = &line[i..];
                base = rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())].to_string();
                break;
            }
        }
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Web { child, base }
    };

    let mut a = Browser::connect(&web.base).await;
    assert_eq!(a.next().await.unwrap()["type"], "hello");
    a.send(json!({"op": "spawn", "engine": "mock", "title": "fast", "prompt": "long"})).await;
    let mut node = String::new();
    let mut last_seq = 0u64;
    let mut text = String::new();
    let mut seen = 0;
    loop {
        let m = a.next().await.expect("stream A");
        if let Some(s) = m.get("s").and_then(|s| s.as_u64()) {
            assert_eq!(s, last_seq + 1);
            last_seq = s;
        }
        if m["type"] == "tree" && node.is_empty() {
            node = m["tree"][0]["id"].as_str().unwrap().to_string();
        }
        if m["type"] == "delta" && m["block"] == "text" {
            text.push_str(m["text"].as_str().unwrap());
            seen += 1;
            if seen >= 40 {
                break;
            }
        }
    }
    drop(a);

    let mut b = Browser::connect(&web.base).await;
    b.send(json!({"op": "attach", "since": last_seq})).await;
    let mut final_text = None;
    loop {
        let m = b.next().await.expect("stream B");
        if m["type"] == "hello" {
            continue;
        }
        assert_ne!(m["type"], "resync");
        if let Some(s) = m.get("s").and_then(|s| s.as_u64()) {
            assert_eq!(s, last_seq + 1, "gap or duplicate at the reconnect");
            last_seq = s;
        }
        if m["type"] == "delta" && m["block"] == "text" && m["node"] == node.as_str() {
            text.push_str(m["text"].as_str().unwrap());
        }
        if m["type"] == "event" && m["node"] == node.as_str() && m["event"]["kind"] == "text" {
            final_text = Some(m["event"]["text"].as_str().unwrap().to_string());
        }
        if m["type"] == "event" && m["node"] == node.as_str() && m["event"]["kind"] == "stop" {
            break;
        }
    }
    assert_eq!(final_text.as_deref(), Some(text.as_str()));
    shutdown_all(&web.base).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(web);
}
