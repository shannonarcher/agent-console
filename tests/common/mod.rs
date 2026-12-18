//! Shared harness for the delegation and task tests: a mock-engine console, MCP calls
//! with a caller node, and a websocket client that keeps every message.
#![allow(dead_code)]
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}
impl NoWindow for Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        self
    }
}

pub struct Server {
    /// None: a console this test did not start itself (see update_flow.rs).
    pub _child: Option<Child>,
    pub base: String,
    pub token: String,
}

/// A test that fails half way never reaches its own shutdown: the console it started is
/// stopped here, engine host and agents too, so nothing outlives the test (a leftover host
/// kept a failed test's process from ever exiting). At most a couple of seconds.
impl Drop for Server {
    fn drop(&mut self) {
        if self._child.is_none() {
            return;
        }
        use std::io::{Read as _, Write as _};
        let host = self.base.trim_start_matches("http://").to_string();
        let Ok(addr) = host.parse::<std::net::SocketAddr>() else { return };
        let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else { return };
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
        let req = format!("POST /admin/shutdown HTTP/1.1\r\nHost: {host}\r\nx-console-admin: 1\r\nx-console-scope: all\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        if s.write_all(req.as_bytes()).is_ok() {
            let mut sink = Vec::new();
            let _ = s.read_to_end(&mut sink);
        }
    }
}

pub async fn start_server(state_dir: &std::path::Path, step_ms: &str) -> Server {
    start_server_with(state_dir, step_ms, &[]).await
}

/// `start_server_with` under its other name.
pub async fn start_server_env(state_dir: &std::path::Path, step_ms: &str, env: &[(&str, &str)]) -> Server {
    start_server_with(state_dir, step_ms, env).await
}

/// A console with extra environment variables (e.g. a feature's setting).
pub async fn start_server_with(state_dir: &std::path::Path, step_ms: &str, env: &[(&str, &str)]) -> Server {
    let exe = env!("CARGO_BIN_EXE_agent-console");
    let mut cmd = Command::new(exe);
    // the daily update check is due on a fresh state: never against GitHub from a test
    cmd.env("UPDATE_BASE_URL", state_dir.join("no-releases"));
    cmd.env("PORT", "0")
        .env("HOST_PORT", "0")
        .env("STATE_DIR", state_dir)
        .env("PROJECTS_DIR", state_dir.join("projects"))
        .env("AGENT_CWD", state_dir.join("projects"))
        .env("HOST_IDLE_EXIT_SECS", "20")
        .env("ENGINES", "mock")
        .env("MOCK_STEP_MS", step_ms)
        .env("IDLE_MINUTES", "0")
        .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"));
    // the test's own settings win over the defaults above
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .no_window()
        .spawn()
        .expect("spawn server");
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let base = tokio::time::timeout(Duration::from_secs(15), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(i) = line.find("http://") {
                let rest = &line[i..];
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                return rest[..end].to_string();
            }
        }
        panic!("server did not print its address");
    })
    .await
    .expect("server start timeout");
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    let token = std::fs::read_to_string(state_dir.join("mcp-token")).expect("token file").trim().to_string();
    Server { _child: Some(child), base, token }
}

pub async fn call(srv: &Server, node: Option<&str>, tool: &str, args: Value) -> Result<Value, String> {
    let host = srv.base.trim_start_matches("http://");
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}}).to_string();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nAuthorization: Bearer {}\r\n",
        body.len(),
        srv.token
    );
    if let Some(n) = node {
        req.push_str(&format!("X-Console-Node: {n}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    // never hangs a test: a call gets 30 s
    let buf = tokio::time::timeout(Duration::from_secs(30), async {
        let mut s = TcpStream::connect(host).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        buf
    })
    .await
    .unwrap_or_else(|_| panic!("MCP call {tool} timed out after 30 s"));
    let text = String::from_utf8_lossy(&buf).to_string();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    let r: Value = serde_json::from_str(&body).unwrap_or_else(|e| panic!("bad json {e}: {body}"));
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no text in {r}")).to_string();
    if r["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

pub struct Browser {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    buf: Vec<Value>,
    pos: usize,
}

impl Browser {
    pub async fn connect(base: &str) -> Browser {
        let (ws, _) = tokio_tungstenite::connect_async(base.replace("http://", "ws://") + "/ws").await.expect("ws connect");
        Browser { ws, buf: vec![], pos: 0 }
    }
    /// Drops the messages already looked at (a long test keeps its memory flat).
    #[allow(dead_code)]
    pub fn forget(&mut self) {
        self.buf.drain(..self.pos);
        self.pos = 0;
    }
    pub async fn send(&mut self, v: Value) {
        self.ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }
    /// The next message (after the last one matched) that satisfies `pred`.
    pub async fn wait(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            while self.pos < self.buf.len() {
                let m = &self.buf[self.pos];
                self.pos += 1;
                if pred(m) {
                    return m.clone();
                }
            }
            match tokio::time::timeout_at(deadline, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => self.buf.push(serde_json::from_str(t.as_str()).unwrap()),
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(e))) => panic!("ws error waiting for {what}: {e}"),
                Ok(None) => panic!("ws closed waiting for {what}"),
                Err(_) => {
                    let tail: Vec<String> = self.buf.iter().rev().take(25).map(|m| m.to_string().chars().take(300).collect()).collect();
                    panic!("timeout waiting for {what}; latest first:
{}", tail.join("
"))
                }
            }
        }
    }
    /// Reads for `d`; every message is kept so later waits still see it.
    pub async fn drain_for(&mut self, d: Duration) {
        let deadline = tokio::time::Instant::now() + d;
        while let Ok(Some(Ok(m))) = tokio::time::timeout_at(deadline, self.ws.next()).await {
            if let Message::Text(t) = m {
                self.buf.push(serde_json::from_str(t.as_str()).unwrap());
            }
        }
    }
    /// Every message seen so far (matched or not) that satisfies `pred`.
    pub fn seen(&self, pred: impl Fn(&Value) -> bool) -> Vec<Value> {
        self.buf.iter().filter(|m| pred(m)).cloned().collect()
    }
}

pub fn ev(m: &Value, node: &str, kind: &str) -> bool {
    m["type"] == "event" && m["node"] == node && m["event"]["kind"] == kind
}
pub fn text_has(m: &Value, node: &str, needle: &str) -> bool {
    ev(m, node, "text") && m["event"]["text"].as_str().unwrap_or("").contains(needle)
}
pub fn turn_end(m: &Value, node: &str) -> bool {
    m["type"] == "turn" && m["node"] == node && m["state"] == "end"
}
pub fn node_titled<'a>(m: &'a Value, title: &str) -> Option<&'a Value> {
    (m["type"] == "tree").then(|| m["tree"].as_array().unwrap().iter().find(|n| n["title"] == title)).flatten()
}
pub fn same_path(a: &str, b: &std::path::Path) -> bool {
    std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok()
}


/// POSTs `body` to `base` + `path` and returns the HTTP status.
pub async fn post_status(base: &str, path: &str, headers: &[(&str, &str)], body: &str) -> u16 {
    let host = base.trim_start_matches("http://").to_string();
    let mut s = TcpStream::connect(&host).await.expect("connect");
    let mut req = format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf).split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
}

/// GET `path` as JSON.
pub async fn get_json(base: &str, path: &str) -> Value {
    let host = base.trim_start_matches("http://").to_string();
    let mut s = TcpStream::connect(&host).await.expect("connect");
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut buf)).await;
    let text = String::from_utf8_lossy(&buf).to_string();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    serde_json::from_str(body).unwrap_or_else(|_| panic!("not JSON from {path}: {text}"))
}

/// Makes `dir` a git repository with everything in it committed: a project the console
/// gives worktrees of (it never git-inits a folder of the user's files itself, B31).
pub fn init_repo(dir: &std::path::Path) {
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "init"]] {
        let ok = std::process::Command::new("git").args(args).current_dir(dir).status().map(|s| s.success()).unwrap_or(false);
        assert!(ok, "git {args:?} in {}", dir.display());
    }
}
