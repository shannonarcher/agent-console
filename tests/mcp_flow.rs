//! Integration test for the MCP endpoint: starts the binary on the mock engine and
//! drives it like a bot would (JSON-RPC over HTTP), while a websocket client plays
//! the browser and checks that everything the bot does shows up in the tree.
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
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
    _child: Child,
    base: String,
    token: String,
}

async fn start_server(state_dir: &std::path::Path) -> Server {
    let exe = env!("CARGO_BIN_EXE_agent-console");
    let mut child = Command::new(exe)
        .env("PORT", "0")
        .env("STATE_DIR", state_dir)
        .env("PROJECTS_DIR", std::path::Path::new(&state_dir).join("projects"))
        .env("HOST_IDLE_EXIT_SECS", "20")
        .env("ENGINES", "mock")
        .env("MOCK_STEP_MS", "1")
        .env("IDLE_MINUTES", "0")
        .env("MCP_MAX_AGENTS", "4")
        .env("MCP_MAX_DEPTH", "2")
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
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    let token = std::fs::read_to_string(state_dir.join("mcp-token")).expect("token file").trim().to_string();
    Server { _child: child, base, token }
}

/// One raw HTTP/1.1 POST to /mcp. Returns (status, body).
async fn post(srv: &Server, headers: &[(&str, String)], body: &str) -> (u16, String) {
    let host = srv.base.trim_start_matches("http://");
    let mut s = TcpStream::connect(host).await.unwrap();
    let mut req = format!("POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

async fn rpc(srv: &Server, node: Option<&str>, method: &str, params: Value) -> Value {
    let mut h = vec![("Authorization", format!("Bearer {}", srv.token))];
    if let Some(n) = node {
        h.push(("X-Console-Node", n.to_string()));
    }
    let (status, body) = post(srv, &h, &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string()).await;
    assert_eq!(status, 200, "{method}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("bad json {e}: {body}"))
}

/// Calls a tool. Ok(value) on success; Err(message) when the tool reported isError.
async fn call(srv: &Server, node: Option<&str>, tool: &str, args: Value) -> Result<Value, String> {
    let r = rpc(srv, node, "tools/call", json!({"name": tool, "arguments": args})).await;
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no text in {r}")).to_string();
    if r["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

struct Browser {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    buf: Vec<Value>,
    pos: usize,
}

impl Browser {
    async fn connect(base: &str) -> Browser {
        let (ws, _) = tokio_tungstenite::connect_async(base.replace("http://", "ws://") + "/ws").await.expect("ws connect");
        Browser { ws, buf: vec![], pos: 0 }
    }
    async fn send(&mut self, v: Value) {
        self.ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }
    async fn wait(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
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
                Err(_) => panic!("timeout waiting for {what}; last: {:?}", self.buf.last()),
            }
        }
    }
}

fn tree_has(m: &Value, title: &str) -> bool {
    m["type"] == "tree" && m["tree"].as_array().unwrap().iter().any(|n| n["title"] == title)
}

#[tokio::test]
async fn bot_drives_the_console() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path()).await;
    assert_eq!(srv.token.len(), 64);

    // ---- access control ----
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}).to_string();
    let (status, _) = post(&srv, &[], &init).await;
    assert_eq!(status, 401, "no token");
    let (status, _) = post(&srv, &[("Authorization", "Bearer nope".into())], &init).await;
    assert_eq!(status, 401, "wrong token");
    let (status, _) = post(&srv, &[("Authorization", format!("Bearer {}", srv.token)), ("Origin", "http://evil.example".into())], &init).await;
    assert_eq!(status, 403, "browser origin");
    let (status, body) = post(&srv, &[("Authorization", format!("Bearer {}", srv.token))], &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string()).await;
    assert_eq!((status, body.as_str()), (202, ""), "notifications get no reply");

    // ---- handshake ----
    let r = rpc(&srv, None, "initialize", json!({"protocolVersion": "2025-06-18"})).await;
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(r["result"]["serverInfo"]["name"], "agent-console");
    let r = rpc(&srv, None, "tools/list", json!({})).await;
    let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for tool in ["spawn_agent", "delegate"] {
        let schema = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == tool).unwrap();
        assert_eq!(schema["inputSchema"]["properties"]["engine"]["enum"], json!(["mock"]));
    }
    for want in ["spawn_agent", "send_message", "wait_for_agent", "get_agent", "approve", "list_agents"] {
        assert!(names.contains(&want), "missing tool {want}");
    }
    let unavailable = call(&srv, None, "spawn_agent", json!({"engine":"omp", "model":"vercel/google/gemini-4-neon"})).await.unwrap_err();
    assert!(unavailable.contains("ENGINES"), "{unavailable}");
    assert!(rpc(&srv, None, "nope", json!({})).await["error"]["code"] == -32601);

    // ---- a browser is connected; an agent started in the UI ----
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "From the UI"})).await;
    let tree = ui.wait("ui agent", |m| tree_has(m, "From the UI")).await;
    let ui_id = tree["tree"][0]["id"].as_str().unwrap().to_string();

    // ---- bot spawns an agent in ask mode: it shows up in the tree, tagged ----
    let spawned = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Bot child", "mode": "ask", "prompt": "run tools and approve"})).await.unwrap();
    let a = spawned["id"].as_str().unwrap().to_string();
    assert_eq!(spawned["origin"], "mcp");
    assert_eq!(spawned["mode"], "ask");
    let tree = ui.wait("bot agent in tree", |m| tree_has(m, "Bot child")).await;
    let node = tree["tree"].as_array().unwrap().iter().find(|n| n["id"] == a.as_str()).unwrap().clone();
    assert_eq!(node["origin"], "mcp");

    // it runs until the approval card; the bot sees and answers it
    let st = call(&srv, None, "wait_for_agent", json!({"node": a, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "waiting");
    assert_eq!(st["timed_out"], false);
    assert_eq!(st["approvals"].as_array().unwrap().len(), 1);
    let pending = call(&srv, None, "list_pending_approvals", json!({})).await.unwrap();
    let req = pending["approvals"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(pending["approvals"][0]["kind"], "execute");
    // the same card is on the browser's side
    ui.wait("card", |m| m["type"] == "event" && m["node"] == a.as_str() && m["event"]["kind"] == "approval").await;

    // an agent cannot answer its own approvals
    let err = call(&srv, Some(&a), "approve", json!({"node": a, "id": req, "decision": "allow"})).await.unwrap_err();
    assert!(err.contains("own approval"), "{err}");
    call(&srv, None, "approve", json!({"node": a, "id": req, "decision": "allow"})).await.unwrap();
    let st = call(&srv, None, "wait_for_agent", json!({"node": a, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "idle");
    assert!(st["last_reply"].as_str().unwrap().contains("Here is what I found"), "{st}");
    assert!(call(&srv, None, "approve", json!({"node": a, "id": req, "decision": "allow"})).await.is_err(), "already decided");

    // transcript for the bot
    let t = call(&srv, None, "read_transcript", json!({"node": a, "limit": 50})).await.unwrap();
    let kinds: Vec<&str> = t["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"user"));
    assert_eq!(kinds.last(), Some(&"stop"));
    assert!(kinds.contains(&"approval"));

    // ---- the bot moves the agent to another working directory ----
    let sub = dir.path().join("elsewhere");
    std::fs::create_dir(&sub).unwrap();
    let err = call(&srv, None, "set_cwd", json!({"node": a, "cwd": "does-not-exist-here"})).await.unwrap_err();
    assert!(err.contains("not a directory"), "{err}");
    let moved = call(&srv, None, "set_cwd", json!({"node": a, "cwd": sub.to_string_lossy()})).await.unwrap();
    assert_eq!(std::path::Path::new(moved["cwd"].as_str().unwrap()), sub.as_path());
    let st = call(&srv, None, "get_agent", json!({"node": a})).await.unwrap();
    assert_eq!(std::path::Path::new(st["cwd"].as_str().unwrap()), sub.as_path());
    assert_eq!(st["status"], "ended", "idle process is ended so the next message restarts in the new directory");

    // ---- steering: follow-up message, rename, list ----
    call(&srv, None, "send_message", json!({"node": a, "text": "one more thing"})).await.unwrap();
    let st = call(&srv, None, "wait_for_agent", json!({"node": a, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "idle");
    assert_eq!(st["usage"]["turns"], 2);
    call(&srv, None, "rename_agent", json!({"node": a, "title": "Renamed by bot"})).await.unwrap();
    ui.wait("rename visible", |m| tree_has(m, "Renamed by bot") || (m["type"] == "node" && m["node"]["title"] == "Renamed by bot")).await;

    // ---- children: the caller header makes the spawner the parent ----
    let child = call(&srv, Some(&a), "spawn_agent", json!({"engine": "mock", "title": "Grandchild"})).await.unwrap();
    assert_eq!(child["parent"], a.as_str());
    let c = child["id"].as_str().unwrap().to_string();
    // depth limit (MCP_MAX_DEPTH=2): a child of a child of a child is refused
    let deep = call(&srv, Some(&c), "spawn_agent", json!({"engine": "mock", "title": "Level two"})).await.unwrap();
    let d = deep["id"].as_str().unwrap().to_string();
    let err = call(&srv, Some(&d), "spawn_agent", json!({"engine": "mock", "title": "Way too deep"})).await.unwrap_err();
    assert!(err.contains("depth limit"), "{err}");

    // ---- hard-deny requests can be denied by a bot, never allowed ----
    let _ = call(&srv, None, "delete_agent", json!({"node": d})).await.unwrap(); // frees a slot too
    let danger = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Danger", "mode": "auto", "prompt": "danger"})).await.unwrap();
    let dg = danger["id"].as_str().unwrap().to_string();
    let st = call(&srv, None, "wait_for_agent", json!({"node": dg, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "waiting");
    assert_eq!(st["approvals"][0]["hard_deny"], true);
    let req = st["approvals"][0]["id"].as_str().unwrap().to_string();
    let err = call(&srv, None, "approve", json!({"node": dg, "id": req, "decision": "allow"})).await.unwrap_err();
    assert!(err.contains("hard-deny"), "{err}");
    call(&srv, None, "approve", json!({"node": dg, "id": req, "decision": "deny"})).await.unwrap();
    let st = call(&srv, None, "wait_for_agent", json!({"node": dg, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "idle");
    let t = call(&srv, None, "read_transcript", json!({"node": dg})).await.unwrap();
    assert!(t["events"].as_array().unwrap().iter().any(|e| e["text"].as_str().map(|s| s.contains("will not run")).unwrap_or(false)), "{t}");
    // the announced call ends failed (denied), never done
    assert!(!t["events"].as_array().unwrap().iter().any(|e| e["name"] == "Bash" && e["kind"] == "tool_call" && e["status"] != "failed"), "the denied command must not run");

    // ---- spawn cap (MCP_MAX_AGENTS=4): a, c, dg are open; one more fits, the next does not ----
    call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Fourth"})).await.unwrap();
    let err = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Fifth"})).await.unwrap_err();
    assert!(err.contains("limit reached"), "{err}");

    // ---- agents the UI created are not deletable by a bot; archive and end are fine ----
    let err = call(&srv, None, "delete_agent", json!({"node": ui_id})).await.unwrap_err();
    assert!(err.contains("spawned through MCP"), "{err}");
    call(&srv, None, "archive_agent", json!({"node": dg})).await.unwrap();
    let all = call(&srv, None, "list_agents", json!({})).await.unwrap();
    assert!(all["agents"].as_array().unwrap().iter().all(|n| n["id"] != dg.as_str()), "archived agents are hidden by default");
    let all = call(&srv, None, "list_agents", json!({"include_archived": true})).await.unwrap();
    assert!(all["agents"].as_array().unwrap().iter().any(|n| n["id"] == dg.as_str() && n["archived"] == true));

    // ---- errors are tool errors, not transport errors ----
    assert!(call(&srv, None, "get_agent", json!({"node": "zzz"})).await.unwrap_err().contains("no such agent"));
    assert!(call(&srv, None, "send_message", json!({"node": a})).await.is_err());
    let r = rpc(&srv, None, "tools/call", json!({"name": "no_such_tool", "arguments": {}})).await;
    assert_eq!(r["error"]["code"], -32602);
}


#[tokio::test]
async fn bot_answers_questions() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path()).await;
    let r = rpc(&srv, None, "tools/list", json!({})).await;
    assert!(r["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "answer_question"));

    let a = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Asker", "prompt": "ask please"})).await.unwrap();
    let a = a["id"].as_str().unwrap().to_string();
    let st = call(&srv, None, "wait_for_agent", json!({"node": a, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "waiting");
    let pending = call(&srv, None, "list_pending_approvals", json!({"node": a})).await.unwrap();
    let q = pending["approvals"][0].clone();
    assert_eq!(q["question"], true);
    assert_eq!(q["kind"], "question");
    let text = q["input"]["questions"][0]["question"].as_str().unwrap().to_string();
    let qid = q["id"].as_str().unwrap().to_string();

    // a question is not an approval, and an agent cannot answer its own
    let err = call(&srv, None, "approve", json!({"node": a, "id": qid, "decision": "allow"})).await.unwrap_err();
    assert!(err.contains("answer_question"), "{err}");
    let err = call(&srv, Some(&a), "answer_question", json!({"node": a, "id": qid, "answers": {text.clone(): "Red"}})).await.unwrap_err();
    assert!(err.contains("own questions"), "{err}");

    call(&srv, None, "answer_question", json!({"node": a, "id": qid, "answers": {text.clone(): "Red"}})).await.unwrap();
    let st = call(&srv, None, "wait_for_agent", json!({"node": a, "timeout_seconds": 20})).await.unwrap();
    assert_eq!(st["status"], "idle");
    let tr = call(&srv, None, "read_transcript", json!({"node": a, "limit": 50})).await.unwrap();
    let all = tr.to_string();
    assert!(all.contains("You picked Red"), "{all}");
    assert!(call(&srv, None, "answer_question", json!({"node": a, "id": qid, "answers": {text: "Blue"}})).await.is_err(), "already answered");
}

#[tokio::test]
async fn history_tools_and_subtree_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path()).await;
    let r = rpc(&srv, None, "tools/list", json!({})).await;
    for t in ["history_search", "history_read", "memory_read", "memory_write", "compact"] {
        assert!(r["result"]["tools"].as_array().unwrap().iter().any(|x| x["name"] == t), "{t} listed");
    }
    let p = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Parent", "prompt": "fast parent talks about narwhals"})).await.unwrap()["id"].as_str().unwrap().to_string();
    let s = call(&srv, None, "spawn_agent", json!({"engine": "mock", "title": "Stranger", "prompt": "fast stranger mentions okapis"})).await.unwrap()["id"].as_str().unwrap().to_string();
    let c = call(&srv, Some(&p), "spawn_agent", json!({"engine": "mock", "title": "Child", "prompt": "fast child reports okapis"})).await.unwrap()["id"].as_str().unwrap().to_string();
    for n in [&p, &s, &c] {
        call(&srv, None, "wait_for_agent", json!({"node": n, "timeout_seconds": 20})).await.unwrap();
    }

    // search: self by default, the subtree on request, never outside it
    let own = call(&srv, Some(&p), "history_search", json!({"query": "okapis"})).await.unwrap();
    assert!(own["hits"].as_array().unwrap().is_empty(), "{own}");
    let sub = call(&srv, Some(&p), "history_search", json!({"query": "okapis", "scope": "subtree"})).await.unwrap();
    let hits = sub["hits"].as_array().unwrap();
    assert!(!hits.is_empty() && hits.iter().all(|h| h["node"] == c.as_str()), "only the child, not the stranger: {sub}");
    let seq = hits[0]["seq"].as_u64().unwrap();
    assert!(call(&srv, Some(&c), "history_search", json!({"query": "narwhals", "node": p})).await.unwrap_err().contains("outside your subtree"));
    assert!(call(&srv, Some(&s), "history_read", json!({"node": c, "seq": seq})).await.unwrap_err().contains("outside your subtree"));
    // read around a hit, and ranges
    let around = call(&srv, Some(&p), "history_read", json!({"node": c, "seq": seq, "around": 2})).await.unwrap();
    assert!(around["events"].as_array().unwrap().iter().any(|e| e["seq"].as_u64() == Some(seq) && e["text"].as_str().unwrap_or("").contains("okapis")), "{around}");
    let range = call(&srv, Some(&p), "history_read", json!({"from_seq": 1, "to_seq": 500})).await.unwrap();
    assert_eq!(range["to_seq"], 80, "capped at 80 events");
    assert!(call(&srv, Some(&p), "history_read", json!({})).await.is_err());

    // memory
    let m = call(&srv, Some(&p), "memory_read", json!({})).await.unwrap();
    assert!(m["text"].as_str().unwrap().starts_with("# Memory of Parent"));
    call(&srv, Some(&p), "memory_write", json!({"text": "- narwhals are real\n"})).await.unwrap();
    assert_eq!(call(&srv, Some(&p), "memory_read", json!({})).await.unwrap()["text"], "- narwhals are real\n");
    assert!(call(&srv, Some(&s), "memory_write", json!({"node": p, "text": "x"})).await.is_err());

    // routines: an agent manages its own and its descendants', never its parent's
    assert!(call(&srv, Some(&c), "routine_create", json!({"owner": p, "schedule": "0 9 * * *", "prompt": "x"})).await.unwrap_err().contains("outside your subtree"));
    let r = call(&srv, Some(&p), "routine_create", json!({"owner": c, "schedule": "0 9 * * *", "prompt": "x"})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    assert!(call(&srv, Some(&s), "routine_pause", json!({"id": rid})).await.unwrap_err().contains("outside your subtree"));
    call(&srv, Some(&p), "routine_delete", json!({"id": rid})).await.unwrap();

    // compact: self now (idle); a descendant only when it is over the threshold itself.
    // With every turn still in the verbatim tail there is nothing to summarize yet.
    let err = call(&srv, Some(&p), "compact", json!({})).await.unwrap_err();
    assert!(err.starts_with("nothing to compact yet: all 1 recent turn is"), "{err}");
    for i in 0..16 {
        call(&srv, None, "send_message", json!({"node": p, "text": format!("fast turn {i}")})).await.unwrap();
        call(&srv, None, "wait_for_agent", json!({"node": p, "timeout_seconds": 20})).await.unwrap();
    }
    let started = call(&srv, Some(&p), "compact", json!({})).await.unwrap();
    assert_eq!(started["compacting"], true, "{started}");
    assert_eq!(started["summary_model"], "mock-1");
    // the summary is written in the background, then the compaction is recorded
    let mut tr = Value::Null;
    for _ in 0..100 {
        tr = call(&srv, None, "read_transcript", json!({"node": p, "limit": 5})).await.unwrap();
        if tr["events"].as_array().unwrap().iter().any(|e| e["kind"] == "compaction") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(tr["events"].as_array().unwrap().iter().any(|e| e["kind"] == "compaction"), "{tr}");
    assert!(call(&srv, Some(&p), "compact", json!({"node": c})).await.unwrap_err().contains("only agents at or above"));
    assert!(call(&srv, Some(&s), "compact", json!({"node": p})).await.is_err());
    let found = call(&srv, Some(&p), "history_search", json!({"query": "\"summary of earlier turns\""})).await.unwrap();
    assert!(found["hits"].as_array().unwrap().iter().any(|h| h["kind"] == "compaction"), "summaries are searchable: {found}");

    // a removed child stays searchable and readable by its parent
    call(&srv, None, "delete_agent", json!({"node": c})).await.unwrap();
    let sub = call(&srv, Some(&p), "history_search", json!({"query": "okapis", "scope": "subtree"})).await.unwrap();
    let hits = sub["hits"].as_array().unwrap();
    assert!(!hits.is_empty() && hits.iter().all(|h| h["node"] == c.as_str() && h["archived"] == true), "{sub}");
    let gone = call(&srv, Some(&p), "history_read", json!({"node": c, "seq": seq})).await.unwrap();
    assert!(gone.to_string().contains("okapis"));
    assert!(call(&srv, Some(&s), "history_read", json!({"node": c, "seq": seq})).await.is_err());
}
