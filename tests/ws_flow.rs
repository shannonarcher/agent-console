//! Integration test: starts the release/debug binary on the mock engine and drives
//! the main flow over the websocket: spawn, stream, approval card, subagent, stop,
//! history, and persistence across a restart.
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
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

struct Server {
    child: Child,
    base: String,
}

async fn start_server(state_dir: &std::path::Path) -> Server {
    let exe = env!("CARGO_BIN_EXE_agent-console");
    let mut child = Command::new(exe)
        .env("PORT", "0")
        .env("STATE_DIR", state_dir)
        .env("PROJECTS_DIR", std::path::Path::new(&state_dir).join("projects"))
        .env("ENGINES", "mock")
        .env("MOCK_STEP_MS", "1")
        .env("IDLE_MINUTES", "0")
        .env("HOST_IDLE_EXIT_SECS", "20")
        .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"))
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
    // keep draining stdout so the child never blocks
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    Server { child, base }
}

struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    buf: Vec<Value>,
    pos: usize,
}

impl Client {
    async fn connect(base: &str) -> Client {
        let url = base.replace("http://", "ws://") + "/ws";
        let (ws, _) = tokio_tungstenite::connect_async(url).await.expect("ws connect");
        Client { ws, buf: vec![], pos: 0 }
    }

    async fn send(&mut self, v: Value) {
        self.ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }

    /// Next message (after the previous match) satisfying `pred`.
    async fn wait(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        self.wait_long(what, Duration::from_secs(15), pred).await
    }

    async fn wait_long(&mut self, what: &str, within: Duration, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            while self.pos < self.buf.len() {
                let m = &self.buf[self.pos];
                self.pos += 1;
                if pred(m) {
                    return m.clone();
                }
            }
            let next = tokio::time::timeout_at(deadline, self.ws.next()).await;
            match next {
                Ok(Some(Ok(Message::Text(t)))) => self.buf.push(serde_json::from_str(t.as_str()).unwrap()),
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(e))) => panic!("ws error waiting for {what}: {e}"),
                Ok(None) => panic!("ws closed waiting for {what}"),
                Err(_) => panic!("timeout waiting for {what}; last: {:?}", self.buf.last()),
            }
        }
    }
}

fn is(m: &Value, ty: &str) -> bool {
    m["type"] == ty
}
fn ev(m: &Value, node: &str, kind: &str) -> bool {
    is(m, "event") && m["node"] == node && m["event"]["kind"] == kind
}

#[tokio::test]
async fn main_flow_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = start_server(dir.path()).await;

    let health: Value = reqwest_get(&format!("{}/healthz", server.base)).await;
    assert_eq!(health["ok"], true);
    assert_eq!(health["impl"], "rust");

    let mut c = Client::connect(&server.base).await;
    let hello = c.wait("hello", |m| is(m, "hello")).await;
    assert_eq!(hello["engines"][0]["name"], "mock");

    c.send(json!({"op": "spawn", "engine": "mock", "title": "T1", "mode": "ask", "prompt": "approve and spawn a child with tools"})).await;
    let tree = c.wait("tree", |m| is(m, "tree") && !m["tree"].as_array().unwrap().is_empty()).await;
    assert_eq!(tree["tree"][0]["id"], "a1");
    // no effort named: the "new agents" setting, high by default
    assert_eq!(tree["tree"][0]["effort"], "high");

    c.wait("thinking delta", |m| is(m, "delta") && m["node"] == "a1" && m["block"] == "thinking").await;
    c.wait("thinking event", |m| ev(m, "a1", "thinking")).await;
    let tool = c.wait("grep tool", |m| ev(m, "a1", "tool_call") && m["event"]["name"] == "Grep").await;
    assert_eq!(tool["event"]["toolKind"], "search");
    let seq = tool["event"]["seq"].as_u64().unwrap();
    c.wait("grep done", |m| is(m, "update") && m["node"] == "a1" && m["event"]["seq"] == seq && m["event"]["status"] == "done").await;

    // approval card in ask mode: `bun test` is not on the allow list
    let card = c.wait("approval", |m| ev(m, "a1", "approval")).await;
    assert_eq!(card["event"]["status"], "pending");
    assert_eq!(card["event"]["toolKind"], "execute");
    assert!(card["event"]["reason"].is_null());
    // the announced Bash call is hidden behind the card while it is open (shown once)
    let hidden = c.wait("tool behind card", |m| is(m, "update") && m["node"] == "a1" && m["event"]["name"] == "Bash" && m["event"]["card"] == true).await;
    assert_eq!(hidden["event"]["status"], "running");
    let bash_seq = hidden["event"]["seq"].as_u64().unwrap();
    c.wait("waiting", |m| is(m, "node") && m["node"]["id"] == "a1" && m["node"]["status"] == "waiting").await;
    let card_seq = card["event"]["seq"].as_u64().unwrap();
    c.send(json!({"op": "approve", "node": "a1", "id": card["event"]["id"], "decision": "always"})).await;
    let decided = c.wait("decided", |m| is(m, "update") && m["node"] == "a1" && m["event"]["seq"] == card_seq).await;
    assert_eq!(decided["event"]["status"], "allowed");
    assert_eq!(decided["event"]["by"], "always");
    c.wait("tool shown again", |m| is(m, "update") && m["event"]["seq"] == bash_seq && m["event"]["card"] == false).await;
    c.wait("bash tool", |m| is(m, "update") && m["event"]["seq"] == bash_seq && m["event"]["status"] == "done").await;

    // subagent: read-only child with its own transcript
    let sub_tree = c.wait("subagent tree", |m| is(m, "tree") && m["tree"].as_array().unwrap().iter().any(|n| n["readonly"] == true)).await;
    let sub = sub_tree["tree"].as_array().unwrap().iter().find(|n| n["readonly"] == true).unwrap().clone();
    assert_eq!(sub["id"], "s1");
    assert_eq!(sub["parent"], "a1");
    assert_eq!(sub["title"], "Explore the repo");
    c.wait("subagent text", |m| ev(m, "s1", "text")).await;
    c.wait("subagent ended", |m| is(m, "node") && m["node"]["id"] == "s1" && m["node"]["status"] == "ended").await;

    let text = c.wait("answer", |m| ev(m, "a1", "text") && m["event"]["text"].as_str().unwrap().contains("Here is what I found")).await;
    assert!(text["event"]["text"].as_str().unwrap().contains("mock"));
    let stop = c.wait("stop", |m| ev(m, "a1", "stop")).await;
    assert_eq!(stop["event"]["reason"], "end_turn");
    c.wait("turn end", |m| is(m, "turn") && m["node"] == "a1" && m["state"] == "end").await;
    let idle = c.wait("idle", |m| is(m, "node") && m["node"]["id"] == "a1" && m["node"]["status"] == "idle" && m["node"]["usage"]["context"].as_u64().unwrap_or(0) > 1000).await;
    assert!(idle["node"]["session_id"].as_str().unwrap().starts_with("mock-"));

    // history: ordered, with the approval decision folded in
    c.send(json!({"op": "open", "node": "a1"})).await;
    let hist = c.wait("history", |m| is(m, "history") && m["node"] == "a1").await;
    let events = hist["events"].as_array().unwrap();
    assert_eq!(events[0]["kind"], "user");
    assert_eq!(events.last().unwrap()["kind"], "stop");
    let approval = events.iter().find(|e| e["kind"] == "approval").unwrap();
    assert_eq!(approval["status"], "allowed");

    // incremental open: only newer events
    let last = events.last().unwrap()["seq"].as_u64().unwrap();
    c.send(json!({"op": "open", "node": "a1", "after": last})).await;
    let inc = c.wait("incremental history", |m| is(m, "history") && m["node"] == "a1" && m["after"] == last).await;
    assert_eq!(inc["events"].as_array().unwrap().len(), 0);

    // hard-deny: a card with the reason even in auto mode
    c.send(json!({"op": "spawn", "engine": "mock", "title": "T2", "mode": "auto", "prompt": "danger"})).await;
    let danger = c.wait("danger card", |m| is(m, "event") && m["event"]["kind"] == "approval" && m["node"] != "a1").await;
    assert_eq!(danger["event"]["reason"], "recursive delete");
    // never "don't ask again": that would allow every execute tool as a side effect
    c.send(json!({"op": "approve", "node": danger["node"], "id": danger["event"]["id"], "decision": "always"})).await;
    let t = c.wait("always refused", |m| is(m, "toast") && m["level"] == "error").await;
    assert!(t["text"].as_str().unwrap().contains("always asks"), "{t}");
    c.send(json!({"op": "approve", "node": danger["node"], "id": danger["event"]["id"], "decision": "deny"})).await;
    let node2 = danger["node"].as_str().unwrap().to_string();
    // the agent is told the user said no (not "Agent Console")
    let res = c.wait("denied result", |m| is(m, "update") && m["node"] == node2.as_str() && m["event"]["kind"] == "tool_call" && m["event"]["status"] == "failed").await;
    assert!(res["event"]["output"].as_str().unwrap().starts_with("The user denied this Bash request"), "{res}");
    c.wait("denied text", |m| ev(m, &node2, "text") && m["event"]["text"].as_str().unwrap().contains("will not run")).await;
    c.wait("t2 stop", |m| ev(m, &node2, "stop")).await;

    // restart: tree and transcripts come back, idle agents idle, allow_always kept
    drop(c);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let base = server.base.clone();
    tokio::spawn(async move {
        let client = reqwest_like_post(&format!("{base}/admin/shutdown")).await;
        let _ = client;
        let _ = tx.send(());
    });
    let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
    let exited = tokio::time::timeout(Duration::from_secs(5), server.child.wait()).await;
    assert!(exited.is_ok(), "the web server stops after a scope-all shutdown");
    assert!(!dir.path().join("host.addr").exists(), "the engine host removed its address file");

    let server2 = start_server(dir.path()).await;
    let mut c = Client::connect(&server2.base).await;
    let hello = c.wait("hello 2", |m| is(m, "hello")).await;
    let a1 = hello["tree"].as_array().unwrap().iter().find(|n| n["id"] == "a1").unwrap().clone();
    assert_eq!(a1["status"], "idle", "an idle agent stays idle across a restart (B28)");
    assert_eq!(a1["allow_always"], json!(["execute"]));
    c.send(json!({"op": "open", "node": "a1"})).await;
    let hist = c.wait("history 2", |m| is(m, "history") && m["node"] == "a1").await;
    assert!(hist["events"].as_array().unwrap().len() > 5);
    // sending to it resumes the saved session id
    c.send(json!({"op": "send", "node": "a1", "text": "after restart"})).await;
    c.wait("resumed stop", |m| ev(m, "a1", "stop") && m["event"]["reason"] == "end_turn").await;
    let n = c.wait("idle 2", |m| is(m, "node") && m["node"]["id"] == "a1" && m["node"]["status"] == "idle").await;
    assert_eq!(n["node"]["session_id"], a1["session_id"]);
    // end the engine host too, so nothing lingers after the test
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server2.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server2);
}

#[tokio::test]
async fn new_agent_defaults_setting() {
    let dir = tempfile::tempdir().unwrap();
    // a settings file from before the "new agents" fields existed loads unchanged
    std::fs::write(dir.path().join("theme.json"), r#"{"theme":"nord","accent":null,"stripe":false}"#).unwrap();
    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    let hello = c.wait("hello", |m| is(m, "hello")).await;
    assert_eq!(hello["theme"]["theme"], "nord");
    assert_eq!(hello["theme"]["stripe"], false);
    assert_eq!(hello["theme"]["default_engine"], "claude");
    assert_eq!(hello["theme"]["default_model"], "sonnet");
    assert_eq!(hello["theme"]["fixed_default"], false);
    assert_eq!(hello["theme"]["default_effort"], "high");

    // another engine than the default: that engine's own default model, the default effort
    c.send(json!({"op": "spawn", "engine": "mock", "title": "D1"})).await;
    let t = c.wait("D1", |m| is(m, "tree") && m["tree"].as_array().unwrap().iter().any(|n| n["title"] == "D1")).await;
    let d1 = t["tree"].as_array().unwrap().iter().find(|n| n["title"] == "D1").unwrap().clone();
    assert_eq!(d1["model"], "mock-1");
    assert_eq!(d1["effort"], "high");

    // change the setting; it applies to the next spawn, and explicit values still win
    c.send(json!({"op": "theme", "settings": {"default_engine": "mock", "default_model": "mock-fast", "default_effort": "low"}})).await;
    let h = c.wait("hello after setting", |m| is(m, "hello") && m["theme"]["default_model"] == "mock-fast").await;
    assert_eq!(h["theme"]["default_engine"], "mock");
    assert_eq!(h["theme"]["default_effort"], "low");
    c.send(json!({"op": "spawn", "engine": "mock", "title": "D2"})).await;
    let t = c.wait("D2", |m| is(m, "tree") && m["tree"].as_array().unwrap().iter().any(|n| n["title"] == "D2")).await;
    let d2 = t["tree"].as_array().unwrap().iter().find(|n| n["title"] == "D2").unwrap().clone();
    assert_eq!(d2["model"], "mock-fast");
    assert_eq!(d2["effort"], "low");
    c.send(json!({"op": "spawn", "engine": "mock", "title": "D3", "model": "mock-1", "effort": "medium"})).await;
    let t = c.wait("D3", |m| is(m, "tree") && m["tree"].as_array().unwrap().iter().any(|n| n["title"] == "D3")).await;
    let d3 = t["tree"].as_array().unwrap().iter().find(|n| n["title"] == "D3").unwrap().clone();
    assert_eq!(d3["model"], "mock-1");
    assert_eq!(d3["effort"], "medium");
    // invalid values are refused with a toast and change nothing
    c.send(json!({"op": "theme", "settings": {"default_effort": "extreme"}})).await;
    c.wait("bad effort toast", |m| is(m, "toast") && m["level"] == "error").await;

    // the setting survives a restart of the whole console
    drop(c);
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    let mut server = server;
    let _ = tokio::time::timeout(Duration::from_secs(5), server.child.wait()).await;
    let server2 = start_server(dir.path()).await;
    let mut c = Client::connect(&server2.base).await;
    let hello = c.wait("hello 2", |m| is(m, "hello")).await;
    assert_eq!(hello["theme"]["default_engine"], "mock");
    assert_eq!(hello["theme"]["default_model"], "mock-fast");
    assert_eq!(hello["theme"]["fixed_default"], true);
    assert_eq!(hello["theme"]["last_agent"]["model"], "mock-1");
    c.send(json!({"op": "theme", "settings": {"fixed_default": false}})).await;
    c.wait("automatic", |m| is(m, "hello") && m["theme"]["fixed_default"] == false).await;
    c.send(json!({"op":"spawn", "engine":"mock", "model":"mock-fast", "cwd":dir.path().join("missing")})).await;
    c.wait("bad folder", |m| is(m, "toast") && m["level"] == "error").await;
    c.send(json!({"op": "spawn", "title": "Automatic"})).await;
    let t = c.wait("automatic spawn", |m| is(m, "tree") && m["tree"].as_array().unwrap().iter().any(|n| n["title"] == "Automatic")).await;
    assert_eq!(t["last_agent"], json!({"engine":"mock","model":"mock-1"}));
    assert_eq!(hello["theme"]["default_effort"], "low");
    assert_eq!(hello["theme"]["theme"], "nord");
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server2.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server2);
}

// Minimal HTTP helpers over the raw socket (keeps dev-dependencies small).
async fn reqwest_get(url: &str) -> Value {
    let (host, path) = split_url(url);
    let mut s = TcpStream::connect(&host).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("{}");
    serde_json::from_str(body.trim()).unwrap_or(Value::Null)
}

// A client that closes its socket right after writing (what dropping the stream does)
// has its request discarded by the server, so read the reply before returning.
async fn reqwest_like_post(url: &str) -> bool {
    let (host, path) = split_url(url);
    let Ok(mut s) = TcpStream::connect(&host).await else { return false };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if s.write_all(format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nx-console-admin: 1\r\nx-console-scope: all\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 200")
}

fn split_url(url: &str) -> (String, String) {
    let rest = url.trim_start_matches("http://");
    match rest.find('/') {
        Some(i) => (rest[..i].to_string(), rest[i..].to_string()),
        None => (rest.to_string(), "/".to_string()),
    }
}

fn node_titled(m: &Value, title: &str) -> Option<Value> {
    if !is(m, "tree") {
        return None;
    }
    m["tree"].as_array().unwrap().iter().find(|n| n["title"] == title).cloned()
}
fn same_path(a: &Value, b: &std::path::Path) -> bool {
    std::path::Path::new(a.as_str().unwrap()).canonicalize().ok() == b.canonicalize().ok()
}

#[tokio::test]
async fn every_agent_gets_its_own_folder() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    c.wait("hello", |m| is(m, "hello")).await;

    // no project: a fresh git folder under PROJECTS_DIR
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Tic Tac Toe"})).await;
    let t = c.wait("ttt", |m| node_titled(m, "Tic Tac Toe").is_some()).await;
    let ttt = node_titled(&t, "Tic Tac Toe").unwrap();
    assert!(same_path(&ttt["cwd"], &projects.join("tic-tac-toe")), "{}", ttt["cwd"]);
    assert!(projects.join("tic-tac-toe/.git").exists());
    assert_eq!(ttt["own_folder"], true);
    assert!(ttt["project"].is_null());
    assert!(ttt["branch"].is_string());

    // a child: its own worktree of the parent's folder, on its own branch
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Board", "parent": ttt["id"]})).await;
    let t = c.wait("board", |m| node_titled(m, "Board").is_some()).await;
    let board = node_titled(&t, "Board").unwrap();
    let bid = board["id"].as_str().unwrap();
    assert!(same_path(&board["cwd"], &projects.join(format!("tic-tac-toe-worktrees/{bid}-board"))), "{}", board["cwd"]);
    assert_eq!(board["branch"], format!("agent/{bid}-board"));
    assert!(same_path(&board["project"], &projects.join("tic-tac-toe")));

    // two top-level agents on the same project: two worktrees
    let project = ttt["cwd"].as_str().unwrap();
    c.send(json!({"op": "spawn", "engine": "mock", "title": "One", "cwd": project})).await;
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Two", "cwd": project})).await;
    let t = c.wait("one and two", |m| node_titled(m, "One").is_some() && node_titled(m, "Two").is_some()).await;
    let (one, two) = (node_titled(&t, "One").unwrap(), node_titled(&t, "Two").unwrap());
    assert_ne!(one["cwd"], two["cwd"]);
    assert_ne!(one["cwd"], ttt["cwd"]);

    // an empty folder named explicitly becomes that agent's own new project; a second
    // agent named at it (no longer empty) gets a worktree like any existing project
    let empty = dir.path().join("empty-project");
    std::fs::create_dir_all(&empty).unwrap();
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Owner", "cwd": empty.to_string_lossy()})).await;
    let t = c.wait("owner", |m| node_titled(m, "Owner").is_some()).await;
    let owner = node_titled(&t, "Owner").unwrap();
    assert!(same_path(&owner["cwd"], &empty));
    assert!(empty.join(".gitignore").exists() && empty.join(".git").exists());
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Second", "cwd": empty.to_string_lossy()})).await;
    let t = c.wait("second", |m| node_titled(m, "Second").is_some()).await;
    assert_ne!(node_titled(&t, "Second").unwrap()["cwd"], owner["cwd"]);

    // one owner per folder: moving an agent into a live agent's folder is refused
    let one_id = one["id"].as_str().unwrap();
    c.send(json!({"op": "cwd", "node": one_id, "cwd": project})).await;
    let e = c.wait("in use", |m| is(m, "toast") && m["level"] == "error").await;
    assert!(e["text"].as_str().unwrap().contains("is in use by Tic Tac Toe"), "{e}");
    // once its owner has ended, the folder is free; the old owner then cannot resume there
    c.send(json!({"op": "end", "node": ttt["id"]})).await;
    c.wait("ended", |m| is(m, "node") && m["node"]["id"] == ttt["id"] && m["node"]["status"] == "ended").await;
    c.send(json!({"op": "cwd", "node": one_id, "cwd": project})).await;
    c.send(json!({"op": "send", "node": one_id, "text": "working here now"})).await;
    c.wait("one turn", |m| ev(m, one_id, "stop")).await;
    c.send(json!({"op": "send", "node": ttt["id"], "text": "hello again"})).await;
    let e = c.wait("owner refused", |m| is(m, "toast") && m["level"] == "error" && m["text"].as_str().unwrap().contains("One")).await;
    assert!(e["text"].as_str().unwrap().contains("end or archive that agent first"), "{e}");

    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server);
}

#[tokio::test]
async fn agents_from_before_worktrees_keep_working() {
    let dir = tempfile::tempdir().unwrap();
    // an existing project, and a tree from before worktrees: two agents sharing it
    let shared = dir.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("notes.md"), "old work").unwrap();
    // a git project (a plain folder is simply shared, B31)
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git").args(args).current_dir(&shared).status().unwrap().success());
    }
    let node = |id: &str, title: &str| {
        json!({"id": id, "parent": null, "title": title, "engine": "mock", "model": "mock-1", "effort": "low",
               "perm_mode": "auto", "status": "ended", "cwd": shared.to_string_lossy(), "created": 1, "updated": 1})
    };
    let tree = json!({"nodes": [node("a1", "Legacy one"), node("a2", "Legacy two")], "nextAgent": 3, "nextSub": 1});
    std::fs::write(dir.path().join("tree.json"), tree.to_string()).unwrap();

    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    let hello = c.wait("hello", |m| is(m, "hello")).await;
    assert_eq!(hello["tree"].as_array().unwrap().len(), 2);
    assert_eq!(hello["tree"][0]["own_folder"], false);

    // the first one resumes in its old folder
    c.send(json!({"op": "send", "node": "a1", "text": "still here"})).await;
    c.wait("a1 turn", |m| ev(m, "a1", "stop")).await;
    // the second one would share it with a live agent: it moves into its own worktree
    c.send(json!({"op": "send", "node": "a2", "text": "me too"})).await;
    let moved = c.wait("moved", |m| ev(m, "a2", "status") && m["event"]["text"].as_str().unwrap().contains("moved to its own worktree")).await;
    assert!(moved["event"]["text"].as_str().unwrap().contains("Legacy one"));
    c.wait("a2 turn", |m| ev(m, "a2", "stop")).await;
    let hello2 = {
        let mut c2 = Client::connect(&server.base).await;
        c2.wait("hello 2", |m| is(m, "hello")).await
    };
    let a2 = hello2["tree"].as_array().unwrap().iter().find(|n| n["id"] == "a2").unwrap().clone();
    assert!(same_path(&a2["cwd"], &dir.path().join("projects/shared-worktrees/a2-legacy-two")), "{}", a2["cwd"]);
    assert_eq!(a2["branch"], "agent/a2-legacy-two");
    assert_eq!(a2["own_folder"], true);
    assert!(dir.path().join("projects/shared-worktrees/a2-legacy-two/notes.md").exists(), "the worktree has the project's files");
    let a1 = hello2["tree"].as_array().unwrap().iter().find(|n| n["id"] == "a1").unwrap().clone();
    assert!(same_path(&a1["cwd"], &shared));

    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server);
}

#[tokio::test]
async fn question_cards() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    c.wait("hello", |m| is(m, "hello")).await;
    // auto mode: questions are never answered by the console itself
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Asker", "mode": "auto", "prompt": "ask me something"})).await;
    let q = c.wait("question", |m| is(m, "event") && m["event"]["kind"] == "question").await;
    let node = q["node"].as_str().unwrap().to_string();
    assert_eq!(q["event"]["status"], "pending");
    let qs = &q["event"]["questions"][0];
    assert_eq!(qs["header"], "Color");
    assert_eq!(qs["options"][1]["label"], "Blue");
    let question = qs["question"].as_str().unwrap().to_string();
    c.wait("waiting", |m| is(m, "node") && m["node"]["id"] == node.as_str() && m["node"]["status"] == "waiting").await;
    let qid = q["event"]["id"].clone();
    let seq = q["event"]["seq"].as_u64().unwrap();

    // bad answers are refused and leave the card pending
    c.send(json!({"op": "answer", "node": node, "id": qid, "answers": {question.clone(): ""}})).await;
    c.wait("empty refused", |m| is(m, "toast") && m["level"] == "error" && m["text"].as_str().unwrap().contains("no answer")).await;
    c.send(json!({"op": "approve", "node": node, "id": qid, "decision": "allow"})).await; // ignored for questions
    c.send(json!({"op": "answer", "node": node, "id": qid, "answers": {question.clone(): "Blue"}})).await;
    let up = c.wait("answered", |m| is(m, "update") && m["event"]["seq"] == seq).await;
    assert_eq!(up["event"]["status"], "answered");
    assert_eq!(up["event"]["answers"][question.as_str()], "Blue");
    c.wait("picked", |m| ev(m, &node, "text") && m["event"]["text"].as_str().unwrap().contains("You picked Blue")).await;
    c.wait("stop", |m| ev(m, &node, "stop")).await;
    c.send(json!({"op": "answer", "node": node, "id": qid, "answers": {question.clone(): "Red"}})).await;
    c.wait("already answered", |m| is(m, "toast") && m["text"].as_str().unwrap().contains("no such pending question")).await;

    // interrupting while a question is open cancels the card
    c.send(json!({"op": "send", "node": node, "text": "ask again"})).await;
    let q2 = c.wait("question 2", |m| is(m, "event") && m["event"]["kind"] == "question" && m["event"]["seq"].as_u64().unwrap() > seq).await;
    let seq2 = q2["event"]["seq"].as_u64().unwrap();
    c.send(json!({"op": "interrupt", "node": node})).await;
    let up = c.wait("cancelled", |m| is(m, "update") && m["event"]["seq"] == seq2).await;
    assert_eq!(up["event"]["status"], "cancelled");
    c.wait("interrupted", |m| ev(m, &node, "stop") && m["event"]["reason"] == "stopped").await;

    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server);
}

/// POST a body with headers; returns the HTTP status.
async fn post_status(url: &str, headers: &[(&str, &str)], body: &str) -> u16 {
    let (host, path) = split_url(url);
    let mut s = TcpStream::connect(&host).await.expect("connect");
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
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

#[tokio::test]
async fn profiles_memory_and_routines() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    let hello = c.wait("hello", |m| is(m, "hello")).await;
    assert_eq!(hello["routines"], json!([]));

    // a profile and avatar at spawn (sent under its old name `bot`: still accepted), sent
    // ahead of the first message for engines without a system prompt flag
    let profile = json!({"persona": "Cheerful and brief", "instructions": "Keep the build green", "rules": ["Never push"], "avatar": {"shape": "antenna", "color": "#ff8800"}});
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Helper", "bot": profile, "prompt": "fast echo hello"})).await;
    let t = c.wait("agent", |m| node_titled(m, "Helper").is_some()).await;
    let helper = node_titled(&t, "Helper").unwrap();
    let id = helper["id"].as_str().unwrap().to_string();
    assert_eq!(helper["profile"]["avatar"]["shape"], "antenna");
    assert!(helper.get("bot").is_none(), "emitted as profile");
    let user = c.wait("user", |m| ev(m, &id, "user")).await;
    assert_eq!(user["event"]["text"], "fast echo hello", "the profile is not part of the transcript");
    let first = c.wait("answer", |m| ev(m, &id, "text")).await;
    let sent = first["event"]["text"].as_str().unwrap();
    assert!(sent.contains("[Working context from Agent Console]") && sent.contains("Persona: Cheerful and brief") && sent.contains("- Never push"), "{sent}");
    c.wait("stop", |m| ev(m, &id, "stop")).await;
    c.send(json!({"op": "send", "node": id, "text": "fast again"})).await;
    let first_seq = first["event"]["seq"].as_u64().unwrap();
    let second = c.wait("answer 2", |m| ev(m, &id, "text") && m["event"]["seq"].as_u64().unwrap() > first_seq).await;
    assert!(second["event"]["text"].as_str().unwrap().contains("\"fast again\""), "profile only once per session");
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Bad", "profile": {"avatar": {"shape": "blob", "color": "#ff8800"}}})).await;
    c.wait("bad avatar", |m| is(m, "toast") && m["text"].as_str().unwrap().contains("avatar shape")).await;
    // an agent spawned without a profile still gets a default avatar, the same on every load
    // a profile without an avatar also gets the default one
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Persona only", "profile": {"persona": "Calm"}})).await;
    let t = c.wait("persona only", |m| node_titled(m, "Persona only").is_some()).await;
    let po = node_titled(&t, "Persona only").unwrap();
    assert!(po["profile"]["avatar"]["shape"].as_str().is_some_and(|s| !s.is_empty()), "{po}");
    assert_eq!(po["profile"]["persona"], "Calm");
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Plain"})).await;
    let t = c.wait("plain", |m| node_titled(m, "Plain").is_some()).await;
    let plain = node_titled(&t, "Plain").unwrap();
    let plain_id = plain["id"].as_str().unwrap().to_string();
    let plain_avatar = plain["profile"]["avatar"].clone();
    assert!(plain_avatar["shape"].is_string() && plain_avatar["color"].as_str().unwrap().starts_with('#'), "{plain}");
    assert_eq!(plain["profile"]["persona"], "");
    // the old op name still saves a profile
    c.send(json!({"op": "bot_save", "node": plain_id, "bot": {"persona": "Terse", "avatar": {"shape": "visor", "color": "#22aa66"}}})).await;
    c.wait("profile saved", |m| is(m, "node") && m["node"]["id"] == plain_id.as_str() && m["node"]["profile"]["persona"] == "Terse").await;
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Kid", "parent": id})).await;
    let t = c.wait("kid", |m| node_titled(m, "Kid").is_some()).await;
    let kid = node_titled(&t, "Kid").unwrap()["id"].as_str().unwrap().to_string();
    // memory for children too (created when the agent starts: it is in the system prompt)
    assert!(dir.path().join("agents").join(&kid).join("memory.md").exists());
    c.send(json!({"op": "memory_get", "node": kid})).await;
    c.wait("kid memory", |m| is(m, "memory") && m["node"] == kid.as_str() && m["text"].as_str().unwrap().starts_with("# Memory of Kid")).await;

    // memory
    c.send(json!({"op": "memory_get", "node": id})).await;
    let m = c.wait("memory", |m| is(m, "memory")).await;
    assert!(m["text"].as_str().unwrap().starts_with("# Memory of Helper"));
    c.send(json!({"op": "memory_save", "node": id, "text": "# Memory\n- likes tests\n"})).await;
    c.wait("saved", |m| is(m, "toast") && m["text"].as_str().unwrap().starts_with("memory saved")).await;
    assert_eq!(std::fs::read_to_string(dir.path().join("agents").join(&id).join("memory.md")).unwrap(), "# Memory\n- likes tests\n");

    // routines (direct mode: the prompt goes into the agent's own conversation, as the old
    // schedules did): validation, run now, and a real minute fire
    let rlist = |m: &Value| if is(m, "routines") { m["routines"].as_array().cloned() } else { None };
    c.send(json!({"op": "routine_save", "routine": {"owner": id, "schedule": "61 * * * *", "prompt": "x"}})).await;
    c.wait("bad cron", |m| is(m, "toast") && m["level"] == "error" && m["text"].as_str().unwrap().contains("outside")).await;
    c.send(json!({"op": "routine_save", "routine": {"owner": id, "schedule": "* * * * *", "prompt": "fast tick", "mode": "direct"}})).await;
    let a = c.wait("routine", |m| rlist(m).is_some_and(|l| !l.is_empty())).await;
    let rt = a["routines"][0].clone();
    let sid = rt["id"].as_str().unwrap().to_string();
    assert_eq!(rt["when"], "every minute (America/Chicago)");
    assert!(rt["next_run"].as_u64().unwrap() > 0);
    c.send(json!({"op": "routine_run", "id": sid})).await;
    c.wait("run now", |m| ev(m, &id, "user") && m["event"]["text"] == "[routine \"fast tick\"] fast tick").await;
    let fired = c.wait_long("scheduled fire", Duration::from_secs(70), |m| rlist(m).is_some_and(|l| l[0]["run_count"] == 2)).await;
    let runs = fired["routines"][0]["runs"].as_array().unwrap().clone();
    assert_eq!((runs[0]["how"].as_str(), runs[1]["how"].as_str()), (Some("manual"), Some("schedule")));
    assert!(fired["routines"][0]["last_run"].as_u64().unwrap() >= rt["next_run"].as_u64().unwrap());
    c.send(json!({"op": "routine_delete", "id": sid})).await;
    c.wait("routine gone", |m| rlist(m).is_some_and(|l| l.is_empty())).await;

    // a webhook routine: the secret is shown once; signed (or secret-carrying) deliveries fire it
    c.send(json!({"op": "routine_save", "routine": {"owner": id, "name": "GitHub", "webhook": true, "prompt": "Review this event.", "mode": "direct"}})).await;
    let s = c.wait("secret", |m| is(m, "routine_secret")).await;
    let (hid, secret) = (s["id"].as_str().unwrap().to_string(), s["secret"].as_str().unwrap().to_string());
    assert!(s["url"].as_str().unwrap().ends_with(&format!("/hooks/{hid}")));
    let a = c.wait("hook listed", |m| rlist(m).is_some_and(|l| !l.is_empty())).await;
    assert!(!a.to_string().contains(&secret), "the secret is never broadcast");
    let body = r#"{"action":"opened","number":7}"#;
    let sig = agent_console::automation::sign(secret.as_bytes(), body.as_bytes());
    let url = format!("{}/hooks/{hid}", server.base);
    assert_eq!(post_status(&url, &[("X-Hub-Signature-256", "sha256=00")], body).await, 401);
    assert_eq!(post_status(&url, &[], body).await, 401);
    assert_eq!(post_status(&format!("{}/hooks/rt-nope", server.base), &[("X-Hub-Signature-256", &sig)], body).await, 404);
    assert_eq!(post_status(&url, &[("X-Hub-Signature-256", &sig)], body).await, 202);
    let u = c.wait("webhook prompt", |m| ev(m, &id, "user") && m["event"]["text"].as_str().unwrap().contains("Webhook delivery")).await;
    let text = u["event"]["text"].as_str().unwrap();
    assert!(text.starts_with("[routine \"GitHub\"] Review this event.") && text.contains("\"number\": 7"), "{text}");
    c.send(json!({"op": "routine_toggle", "id": hid, "enabled": false})).await;
    c.wait("paused", |m| rlist(m).is_some_and(|l| l[0]["enabled"] == false)).await;
    assert_eq!(post_status(&url, &[("X-Routine-Secret", &secret)], body).await, 403);

    // restart: profile and routines come back
    c.send(json!({"op": "routine_save", "routine": {"owner": id, "schedule": "0 9 * * 1-5", "prompt": "standup"}})).await;
    c.wait("saved", |m| rlist(m).is_some_and(|l| l.len() == 2)).await;
    drop(c);
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    let mut server = server;
    let _ = tokio::time::timeout(Duration::from_secs(5), server.child.wait()).await;
    let server2 = start_server(dir.path()).await;
    let mut c = Client::connect(&server2.base).await;
    let hello = c.wait("hello 2", |m| is(m, "hello")).await;
    let rs = hello["routines"].as_array().unwrap();
    assert!(rs.iter().any(|r| r["trigger"]["cron"] == "0 9 * * 1-5" && r["when"] == "every weekday at 9:00 AM (America/Chicago)"), "{rs:?}");
    assert!(rs.iter().any(|r| r["id"] == hid.as_str()));
    let h = hello["tree"].as_array().unwrap().iter().find(|n| n["id"] == id.as_str()).unwrap().clone();
    assert_eq!(h["profile"]["persona"], "Cheerful and brief");
    let p = hello["tree"].as_array().unwrap().iter().find(|n| n["id"] == plain_id.as_str()).unwrap().clone();
    assert_eq!(p["profile"]["avatar"]["shape"], "visor");
    // deleting the agent removes its routines and the secret
    c.send(json!({"op": "delete", "node": id})).await;
    c.wait("forgotten", |m| is(m, "routines") && m["routines"] == json!([])).await;
    assert!(!dir.path().join("webhook-secrets").join(&hid).exists());
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server2.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server2);
}

/// Durable history: compaction at the threshold (visible, jsonl untouched, summary file),
/// the working context of the next engine session, full-text search, jumping back in the
/// transcript, a restart, a session the engine no longer knows, and removed children.
#[tokio::test]
async fn history_compaction_and_search() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    c.wait("hello", |m| is(m, "hello")).await;
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Keeper", "prompt": "fast first request about quokkas in src/zoo.rs"})).await;
    let t = c.wait("agent", |m| node_titled(m, "Keeper").is_some()).await;
    let id = node_titled(&t, "Keeper").unwrap()["id"].as_str().unwrap().to_string();
    c.wait("turn 0", |m| ev(m, &id, "stop")).await;
    for i in 1..=18 {
        c.send(json!({"op": "send", "node": id, "text": format!("fast turn {i}")})).await;
        c.wait("turn", |m| ev(m, &id, "stop")).await;
    }
    let jsonl = dir.path().join(format!("{id}.jsonl"));
    let before = std::fs::read_to_string(&jsonl).unwrap();
    // a turn that ends at 80% of the window: a compaction starts at the turn boundary, and
    // below the hard cap the queued message goes out at once, to the current session
    let echo_text = |m: &Value| ev(m, &id, "text") && m["event"]["text"].as_str().unwrap().starts_with("ECHO<<");
    c.send(json!({"op": "send", "node": id, "text": "fast fill the context"})).await;
    c.send(json!({"op": "send", "node": id, "text": "fast echo soft"})).await;
    let from = c.pos;
    let soft = c.wait("soft send", |m| ev(m, &id, "user") && m["event"]["text"] == "fast echo soft").await;
    let echo = c.wait("echo soft", echo_text).await;
    assert_eq!(echo["event"]["text"], "ECHO<<fast echo soft>>", "no working context: the session already has it");
    c.pos = from;
    let comp = c.wait("compaction", |m| ev(m, &id, "compaction")).await;
    let e = &comp["event"];
    assert!(e["seq"].as_u64() > soft["event"]["seq"].as_u64(), "the message did not wait for the compaction");
    let summary = e["text"].as_str().unwrap();
    assert!(summary.starts_with("Summary of earlier turns (compaction #1, 4 user turns"), "{summary}");
    assert!(summary.contains("written by mock-1") && summary.contains("Written by the mock summary model."), "the model wrote it: {summary}");
    assert!(summary.contains("## Goal\nfast first request about quokkas"), "{summary}");
    assert!(summary.contains("src/zoo.rs"), "{summary}");
    assert_eq!(e["n"], 1);
    assert_eq!(e["by"], "mock-1");
    assert_eq!(e["turns"], 4, "20 turns, 16 kept verbatim");
    assert!(e["usage_before"].as_u64().unwrap() >= 160_000);
    assert!(e["usage_after"].as_u64().unwrap() < 40_000);
    let tail_from = e["tail_from_seq"].as_u64().unwrap();
    c.pos = from;
    c.wait("echo soft stop", |m| ev(m, &id, "stop") && m["event"]["seq"].as_u64() > soft["event"]["seq"].as_u64()).await;

    // a turn that ends at 92%: over the hard cap, the queued message waits for the
    // compaction and goes into the new engine session that starts from the working context
    c.send(json!({"op": "send", "node": id, "text": "fast brim the context"})).await;
    c.send(json!({"op": "send", "node": id, "text": "fast echo after"})).await;
    let comp2 = c.wait("compaction 2", |m| ev(m, &id, "compaction") && m["event"]["n"] == 2).await;
    let after_user = c.wait("held send", |m| ev(m, &id, "user") && m["event"]["text"] == "fast echo after").await;
    assert!(after_user["event"]["seq"].as_u64() > comp2["event"]["seq"].as_u64(), "the message waited for the compaction");
    let echo = c.wait("echo", echo_text).await;
    let sent = echo["event"]["text"].as_str().unwrap();
    assert!(sent.contains("[Working context from Agent Console]"), "{sent}");
    assert!(sent.contains("Summary of earlier turns (compaction #2"), "{sent}");
    assert!(sent.contains("User: fast turn 18") && sent.contains("User: fast brim the context") && sent.contains("User: fast echo soft"), "verbatim tail: {sent}");
    assert!(!sent.contains("User: fast turn 3\n"), "summarized turns are not in the tail");
    assert!(sent.trim_end_matches(">>").ends_with("fast echo after"), "{sent}");
    // the jsonl was only appended to, and the summaries were written to their own file
    let after = std::fs::read_to_string(&jsonl).unwrap();
    assert!(after.starts_with(&before), "history is append-only");
    let comps = std::fs::read_to_string(dir.path().join(format!("{id}.compactions.jsonl"))).unwrap();
    let line: Value = serde_json::from_str(comps.lines().next().unwrap()).unwrap();
    assert_eq!(comps.lines().count(), 2);
    assert_eq!(line["tail_from_seq"].as_u64().unwrap(), tail_from);
    assert_eq!(line["by"], "mock-1");
    for k in ["ts", "up_to_seq", "summary", "usage_before", "usage_after"] {
        assert!(!line[k].is_null(), "{k} in {line}");
    }
    c.wait("echo stop", |m| ev(m, &id, "stop")).await;
    // resuming a session that already holds this working context does not send it again
    c.send(json!({"op": "end", "node": id})).await;
    c.send(json!({"op": "send", "node": id, "text": "fast echo resumed"})).await;
    let echo = c.wait("echo resumed", |m| echo_text(m) && m["event"]["text"].as_str().unwrap().contains("resumed")).await;
    assert_eq!(echo["event"]["text"], "ECHO<<fast echo resumed>>");
    c.wait("resumed stop", |m| ev(m, &id, "stop")).await;
    // the cost is the agent's running total: a new engine session (after the compactions and
    // this resume) counts from zero, and that adds to what was spent before
    c.send(json!({"op": "send", "node": id, "text": "fast echo cost"})).await;
    let cost_of = |m: &Value| match m["type"].as_str() {
        Some("node") if m["node"]["id"] == id.as_str() => m["node"]["usage"]["cost"].as_f64(),
        Some("tree") => node_titled(m, "Keeper").and_then(|n| n["usage"]["cost"].as_f64()),
        _ => None,
    };
    c.wait("running total", |m| cost_of(m).is_some_and(|x| x > 0.004)).await;
    c.wait("cost stop", |m| ev(m, &id, "stop")).await;

    // full-text search, and a page that reaches back to the hit
    c.send(json!({"op": "history_search", "node": id, "query": "quokkas"})).await;
    let hits = c.wait("hits", |m| is(m, "history_hits")).await;
    let hit = hits["hits"].as_array().unwrap().iter().find(|h| h["kind"] == "user").expect("the first request").clone();
    assert!(hit["snippet"].as_str().unwrap().contains("«quokkas»"));
    let hit_seq = hit["seq"].as_u64().unwrap();
    c.send(json!({"op": "open", "node": id, "before": tail_from, "from": hit_seq})).await;
    let page = c.wait("page", |m| is(m, "history") && m["before"] == tail_from).await;
    assert_eq!(page["events"][0]["seq"].as_u64().unwrap(), hit_seq);
    // an explicit compaction from the rail
    c.send(json!({"op": "compact", "node": id})).await;
    let comp3 = c.wait("compaction 3", |m| ev(m, &id, "compaction") && m["event"]["n"] == 3).await;
    assert_eq!(comp3["event"]["why"], "requested");

    // a summary model that fails: the mechanical summary is used
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Summaryfail keeper", "prompt": "fast the walrus plan"})).await;
    let t = c.wait("summaryfail", |m| node_titled(m, "Summaryfail keeper").is_some()).await;
    let sf = node_titled(&t, "Summaryfail keeper").unwrap()["id"].as_str().unwrap().to_string();
    c.wait("summaryfail turn", |m| ev(m, &sf, "stop")).await;
    // one turn, still in the verbatim tail: nothing to summarize, and no model is asked
    c.send(json!({"op": "compact", "node": sf})).await;
    let t = c.wait("nothing yet", |m| is(m, "toast") && m["level"] == "error").await;
    assert!(t["text"].as_str().unwrap().starts_with("nothing to compact yet"), "{t}");
    for i in 0..16 {
        c.send(json!({"op": "send", "node": sf, "text": format!("fast turn {i}")})).await;
        c.wait("more turns", |m| ev(m, &sf, "stop")).await;
    }
    c.send(json!({"op": "compact", "node": sf})).await;
    let from = c.pos;
    let comp = c.wait("mechanical compaction", |m| ev(m, &sf, "compaction")).await;
    assert_eq!(comp["event"]["by"], "mechanical");
    assert!(comp["event"]["text"].as_str().unwrap().starts_with("Summary of earlier turns (compaction #1, "));
    c.pos = from;
    c.wait("fallback note", |m| ev(m, &sf, "status") && m["event"]["text"].as_str().unwrap().contains("used the mechanical summary")).await;

    // a child whose history outlives it
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Worker", "parent": id, "prompt": "fast the okapi report"})).await;
    let t = c.wait("worker", |m| node_titled(m, "Worker").is_some()).await;
    let kid = node_titled(&t, "Worker").unwrap()["id"].as_str().unwrap().to_string();
    c.wait("worker done", |m| ev(m, &kid, "stop")).await;
    c.send(json!({"op": "delete", "node": kid})).await;
    c.wait("removed", |m| is(m, "removed") && m["node"] == kid.as_str()).await;
    assert!(!dir.path().join(format!("{kid}.jsonl")).exists());
    assert!(dir.path().join("archived").join(format!("{kid}.jsonl")).exists(), "moved, not deleted");
    assert!(dir.path().join("archived").join(format!("{kid}.json")).exists());

    // restart: one session the engine still knows but that was never given the working
    // context (from before the console tracked it), and one the engine no longer knows
    drop(c);
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    let mut server = server;
    let _ = tokio::time::timeout(Duration::from_secs(5), server.child.wait()).await;
    let tree_path = dir.path().join("tree.json");
    let mut tree: Value = serde_json::from_str(&std::fs::read_to_string(&tree_path).unwrap()).unwrap();
    for n in tree["nodes"].as_array_mut().unwrap() {
        if n["id"] == id.as_str() {
            n["session_id"] = json!("mock-keep-1");
            n.as_object_mut().unwrap().remove("context_mark");
        }
        if n["id"] == sf.as_str() {
            n["session_id"] = json!("mock-expired-1");
        }
    }
    std::fs::write(&tree_path, tree.to_string()).unwrap();
    std::fs::remove_file(dir.path().join("history.sqlite")).ok(); // the index is rebuilt from the jsonl
    let server2 = start_server(dir.path()).await;
    let mut c = Client::connect(&server2.base).await;
    c.wait("hello 2", |m| is(m, "hello")).await;
    // the restarted host still pages the full jsonl
    c.send(json!({"op": "open", "node": id, "before": 2, "from": 1})).await;
    let first = c.wait("first page", |m| is(m, "history") && m["before"] == 2).await;
    assert_eq!(first["events"][0]["text"], "fast first request about quokkas in src/zoo.rs");
    c.send(json!({"op": "history_search", "node": id, "query": "quokkas zoo"})).await;
    let hits = c.wait("hits after rebuild", |m| is(m, "history_hits")).await;
    assert!(!hits["hits"].as_array().unwrap().is_empty());
    // resumed without the working context: it is injected, once
    c.send(json!({"op": "send", "node": id, "text": "fast echo once more"})).await;
    let echo = c.wait("echo 2", |m| ev(m, &id, "text") && m["event"]["text"].as_str().unwrap().starts_with("ECHO<<")).await;
    let sent = echo["event"]["text"].as_str().unwrap();
    assert!(sent.contains("may already hold some of the turns below"), "resume wording: {sent}");
    assert!(sent.contains("Summary of earlier turns (compaction #3"), "the latest summary: {sent}");
    assert!(sent.contains("User: fast echo after"), "and the recent turns: {sent}");
    c.wait("echo 2 stop", |m| ev(m, &id, "stop")).await;
    c.send(json!({"op": "end", "node": id})).await;
    c.send(json!({"op": "send", "node": id, "text": "fast echo again"})).await;
    let echo = c.wait("echo 3", |m| ev(m, &id, "text") && m["event"]["text"].as_str().unwrap().starts_with("ECHO<<fast echo again")).await;
    assert_eq!(echo["event"]["text"], "ECHO<<fast echo again>>", "not injected twice");
    // a session the engine no longer knows: a new one from the working context
    c.send(json!({"op": "send", "node": sf, "text": "fast echo lost"})).await;
    c.wait("could not resume", |m| ev(m, &sf, "status") && m["event"]["text"].as_str().unwrap().contains("could not resume")).await;
    let echo = c.wait("echo 4", |m| ev(m, &sf, "text") && m["event"]["text"].as_str().unwrap().starts_with("ECHO<<")).await;
    let sent = echo["event"]["text"].as_str().unwrap();
    assert!(sent.contains("not in this session") && sent.contains("Summary of earlier turns (compaction #1"), "{sent}");
    assert!(sent.trim_end_matches(">>").ends_with("fast echo lost"), "{sent}");
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server2.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server2);
}

#[tokio::test]
async fn scripted_ops_reply_with_ids() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_server(dir.path()).await;
    let mut c = Client::connect(&server.base).await;
    c.wait("hello", |m| is(m, "hello")).await;

    // spawn answers with the new agent's id, echoing the script's request id
    c.send(json!({"op": "spawn", "engine": "mock", "title": "Scripted", "request_id": "s1"})).await;
    let made = c.wait("created agent", |m| is(m, "created") && m["request_id"] == "s1").await;
    assert_eq!(made["kind"], "agent");
    let id = made["id"].as_str().unwrap().to_string();
    let t = c.wait("tree", |m| node_titled(m, "Scripted").is_some()).await;
    assert_eq!(node_titled(&t, "Scripted").unwrap()["id"], id.as_str());

    // routine_save: created with the new id, then saved on an update; numbers work as ids too
    c.send(json!({"op": "routine_save", "request_id": 7, "routine": {"owner": id, "name": "Nightly", "schedule": "0 3 * * *", "prompt": "x"}})).await;
    let r = c.wait("created routine", |m| is(m, "created") && m["request_id"] == 7).await;
    assert_eq!(r["kind"], "routine");
    let rid = r["id"].as_str().unwrap().to_string();
    c.send(json!({"op": "routine_save", "id": rid, "request_id": "u", "routine": {"prompt": "y"}})).await;
    let s = c.wait("saved routine", |m| is(m, "saved") && m["request_id"] == "u").await;
    assert_eq!(s["id"], rid.as_str());

    // other ops are acknowledged, and failures name the request
    c.send(json!({"op": "rename", "node": id, "title": "Renamed", "request_id": "r1"})).await;
    c.wait("ok", |m| is(m, "ok") && m["request_id"] == "r1").await;
    c.send(json!({"op": "rename", "node": "nope", "title": "x", "request_id": "r2"})).await;
    let e = c.wait("error", |m| is(m, "error") && m["request_id"] == "r2").await;
    assert!(e["text"].as_str().is_some_and(|t| !t.is_empty()), "{e}");
    c.send(json!({"op": "no_such_op", "request_id": "r3"})).await;
    c.wait("bad op", |m| is(m, "error") && m["request_id"] == "r3").await;
    c.send(json!({"op": "spawn", "engine": "nope", "request_id": "r4"})).await;
    c.wait("bad spawn", |m| is(m, "error") && m["request_id"] == "r4").await;

    // stop the web server and its engine host, like the other tests, so nothing outlives the test
    let _ = reqwest_like_post(&format!("{}/admin/shutdown", server.base)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(server);
}
