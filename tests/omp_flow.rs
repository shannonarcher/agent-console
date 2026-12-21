//! The omp engine end to end against a real `omp` binary and a scripted fake
//! OpenAI-compatible model served by this test (no key, no network). Runs only when an omp
//! binary is found: OMP_TEST_BIN, else the usual places (omp.rs find_omp); otherwise it
//! says so and passes.
//!
//! Covers: a provider from Settings (models.yml), approval cards for omp's tools, the
//! console's MCP tools inside omp, omp's own `task` subagents being kept from writing
//! (headless subagents reject `prompt` calls), and resume by session id.
mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::{extract::Json, response::IntoResponse, routing::{get, post}, Router};
use common::*;
use serde_json::{json, Value};

fn chunk(delta: Value, finish: Option<&str>) -> String {
    format!("data: {}\n\n", json!({"id": "c1", "object": "chat.completion.chunk", "created": 0, "model": "fake-1", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}))
}

fn tool_call(id: &str, name: &str, args: Value) -> Vec<String> {
    vec![
        chunk(json!({"role": "assistant", "tool_calls": [{"index": 0, "id": id, "type": "function", "function": {"name": name, "arguments": args.to_string()}}]}), None),
        chunk(json!({}), Some("tool_calls")),
    ]
}

fn text_of(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        other => other.to_string(),
    }
}

/// The scripted model: a trigger word in the last user message picks a tool call; after a
/// tool result (or with no trigger) it answers "DONE <last tool result>".
async fn completions(Json(body): Json<Value>) -> impl IntoResponse {
    let msgs = body["messages"].as_array().cloned().unwrap_or_default();
    let last = msgs.last().cloned().unwrap_or(Value::Null);
    let after_tool = last["role"] == "tool";
    let user = msgs.iter().rev().find(|m| m["role"] == "user").map(|m| text_of(&m["content"])).unwrap_or_default();
    // the console's working-context preamble (after a resume) quotes earlier turns: only
    // the user's own last line triggers anything
    let line = user.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
    let quoted = user.contains("[Working context from Agent Console]");
    // OMP can resize and transcode the uploaded PNG to WebP.
    let has_image = last["content"].as_array().is_some_and(|parts| parts.iter().any(|part| {
        part["type"] == "image_url" && part["image_url"]["url"].as_str()
            .is_some_and(|url| url.starts_with("data:image/") && url.contains(";base64,"))
    }));
    let parts = if has_image {
        vec![chunk(json!({"role":"assistant","content":"GOT_NATIVE_IMAGE"}),None),chunk(json!({}),Some("stop"))]
    } else if !after_tool && !quoted && user.contains("SUBRUN") {
        let path = user.split("SUBRUN ").nth(1).and_then(|r| r.split_whitespace().next()).unwrap_or("sub.txt").trim_matches(['"', '\\']).to_string();
        tool_call("call_s", "bash", json!({"command": format!("echo from-sub > {path}")}))
    } else if !after_tool && line.contains("RUN_TASK") {
        let path = line.split("RUN_TASK ").nth(1).unwrap_or("sub.txt").trim().to_string();
        tool_call("call_t", "task", json!({"context": "test", "tasks": [{"name": "SubOne", "task": format!("SUBRUN {path}"), "solutionSpace": "one fix: given"}]}))
    } else if !after_tool && line.contains("RUN_BASH") {
        tool_call("call_b", "bash", json!({"command": "echo hello-from-omp > made-by-omp.txt && cat made-by-omp.txt"}))
    } else if !after_tool && line.contains("RUN_MCP") {
        tool_call("call_m", "mcp__console_list_agents", json!({}))
    } else {
        // after a tool, or a background job's result (omp's task subagents), echo it
        let echo = after_tool || text_of(&last["content"]).contains("task-result");
        let t = if echo { text_of(&last["content"]).chars().take(400).collect::<String>() } else { String::new() };
        vec![chunk(json!({"role": "assistant", "content": format!("DONE {t} {}", body["model"].as_str().unwrap_or_default())}), None), chunk(json!({}), Some("stop"))]
    };
    let mut body = parts.concat();
    body.push_str("data: [DONE]\n\n");
    ([("content-type", "text/event-stream")], body)
}

async fn fake_model() -> SocketAddr {
    let app = Router::new()
        .route("/v1/chat/completions", post(completions))
        .route("/v1/models", get(|| async { Json(json!({"object": "list", "data": [{"id": "fake-1", "object": "model"}]})) }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn omp_bin() -> Option<String> {
    std::env::var("OMP_TEST_BIN").ok().filter(|s| !s.is_empty()).or_else(|| agent_console::engines::omp::find_omp(None))
}

/// The node `id` from a tree or a single-node message.
fn node_of<'a>(m: &'a Value, id: &str) -> Option<&'a Value> {
    if m["node"]["id"] == id {
        return Some(&m["node"]);
    }
    (m["type"] == "tree").then(|| m["tree"].as_array().and_then(|a| a.iter().find(|n| n["id"] == id))).flatten()
}

fn approval(m: &Value, node: &str, status: &str) -> bool {
    ev(m, node, "approval") && m["event"]["status"] == status
}

#[tokio::test]
async fn omp_engine_end_to_end() {
    let Some(bin) = omp_bin() else {
        eprintln!("omp_flow: no omp binary (set OMP_TEST_BIN); skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let addr = fake_model().await;
    let omp_dir = dir.path().join("omp");
    std::fs::create_dir_all(&omp_dir).unwrap();
    std::fs::write(
        omp_dir.join("settings.json"),
        json!({
            "default_model": "fake/fake-1",
            "providers": [{"id": "fake", "label": "Fake", "kind": "openai", "base_url": format!("http://{addr}/v1"), "models": [{"id": "fake-1", "context_window": 128000, "max_tokens": 4096}]}]
        })
        .to_string(),
    )
    .unwrap();
    let project = dir.path().join("projects").join("p1");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("README.md"), "hi\n").unwrap();
    init_repo(&project);
    // omp's own home folders (logs, caches) go to a throwaway home
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let home_s = home.to_string_lossy().to_string();
    let srv = start_server_with(dir.path(), "1", &[("ENGINES", "omp,mock"), ("OMP_BIN", &bin), ("HOME", &home_s), ("USERPROFILE", &home_s), ("AI_GATEWAY_API_KEY", "")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    let eng = hello["engines"].as_array().unwrap().iter().find(|e| e["name"] == "omp").cloned().expect("omp in the engine list");
    assert_eq!(eng["available"], true, "{eng}");
    assert_eq!(eng["defaultModel"], "fake/fake-1");
    assert!(eng["models"].as_array().unwrap().iter().any(|m| m == "vercel/anthropic/claude-sonnet-5.5"), "{eng}");
    assert_eq!(eng["settings"]["providers"][0]["id"], "vercel");
    assert_eq!(eng["settings"]["providers"][0]["key_set"], false);

    ui.send(json!({"op": "spawn", "engine": "omp", "model": "fake/fake-1", "title": "Omp", "mode": "ask", "cwd": project.to_string_lossy()})).await;
    let t = ui.wait("node", |m| node_titled(m, "Omp").is_some()).await;
    let id = node_titled(&t, "Omp").unwrap()["id"].as_str().unwrap().to_string();

    // 1. a bash call asks (ask mode); allowing it runs it
    ui.send(json!({"op": "send", "node": id, "text": "RUN_BASH please"})).await;
    let card = ui.wait("bash card", |m| approval(m, &id, "pending")).await;
    assert_eq!(card["event"]["name"], "bash", "{card}");
    assert_eq!(card["event"]["toolKind"], "execute");
    assert_eq!(card["event"]["input"]["command"], "echo hello-from-omp > made-by-omp.txt && cat made-by-omp.txt");
    ui.send(json!({"op": "approve", "node": id, "id": card["event"]["id"], "decision": "allow"})).await;
    ui.wait("ran", |m| text_has(m, &id, "hello-from-omp")).await;
    ui.wait("turn end 1", |m| turn_end(m, &id)).await;
    assert_eq!(ui.seen(|m| ev(m, &id, "text")).len(), 1, "one answer, not repeated");
    let t = ui.seen(|m| node_of(m, &id).is_some_and(|n| n["session_id"].is_string())).pop().expect("a session id");
    let sid = node_of(&t, &id).unwrap()["session_id"].as_str().unwrap().to_string();

    // 2. the console's own tools work inside omp; a read-only one needs no card
    ui.send(json!({"op": "send", "node": id, "text": "RUN_MCP please"})).await;
    let a = ui.wait("mcp allowed", |m| ev(m, &id, "approval") && m["event"]["name"] == "mcp__console__list_agents").await;
    assert_eq!(a["event"]["status"], "allowed", "{a}");
    ui.wait("mcp result", |m| text_has(m, &id, "agent/a1-omp")).await;
    ui.wait("turn end 2", |m| turn_end(m, &id)).await;

    // 3. omp's own subagents stay on, but cannot write behind the console's back
    let sub_file = dir.path().join("sub-wrote.txt");
    ui.send(json!({"op": "send", "node": id, "text": format!("RUN_TASK {}", sub_file.display())})).await;
    let card = ui.wait("task card", |m| approval(m, &id, "pending")).await;
    assert_eq!(card["event"]["name"], "task");
    ui.send(json!({"op": "approve", "node": id, "id": card["event"]["id"], "decision": "allow"})).await;
    ui.wait("subagent refused", |m| text_has(m, &id, "requires approval")).await;
    assert!(!sub_file.exists(), "the subagent's bash call must not run");
    let tree = ui.seen(|m| m["type"] == "tree").pop().unwrap();
    assert_eq!(tree["tree"].as_array().unwrap().len(), 1, "omp's subagents are not console agents: {tree}");

    // 4. end and resume: the same omp session continues
    ui.drain_for(Duration::from_millis(1500)).await;
    ui.send(json!({"op": "end", "node": id})).await;
    ui.wait("ended", |m| ev(m, &id, "stop") && m["event"]["reason"] == "ended").await;
    ui.send(json!({"op": "send", "node": id, "text": "hello again"})).await;
    ui.wait("answer after resume", |m| text_has(m, &id, "DONE")).await;
    ui.wait("turn end 4", |m| turn_end(m, &id)).await;
    assert!(ui.seen(|m| ev(m, &id, "status") && m["event"]["text"].as_str().unwrap_or("").contains("could not resume")).is_empty(), "resumed, not restarted");
    let t = ui.seen(|m| node_of(m, &id).is_some()).pop().unwrap();
    assert_eq!(node_of(&t, &id).unwrap()["session_id"], sid.as_str());

    // 5. the agent's omp folder: provider, policy and the console's MCP server; no key in it
    let agent_dir = omp_dir.join("agents").join(&id).join("agent");
    let models = std::fs::read_to_string(agent_dir.join("models.yml")).unwrap();
    assert!(models.contains("ac-fake") && models.contains("ai-gateway.vercel.sh"), "{models}");
    assert!(std::fs::read_to_string(agent_dir.join("config.yml")).unwrap().contains("\"bash\":\"prompt\""));
    assert!(std::fs::read_to_string(agent_dir.join("mcp.json")).unwrap().contains(&id));
}

#[tokio::test]
async fn omp_without_a_key_says_how_to_add_one() {
    let Some(bin) = omp_bin() else {
        eprintln!("omp_flow: no omp binary (set OMP_TEST_BIN); skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let home_s = home.to_string_lossy().to_string();
    let srv = start_server_with(dir.path(), "1", &[("ENGINES", "omp,mock"), ("OMP_BIN", &bin), ("HOME", &home_s), ("USERPROFILE", &home_s), ("AI_GATEWAY_API_KEY", "")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    // the default model goes through the AI Gateway, which has no key here
    ui.send(json!({"op": "spawn", "engine": "omp", "title": "NoKey", "prompt": "hi"})).await;
    let t = ui.wait("node", |m| node_titled(m, "NoKey").is_some()).await;
    let id = node_titled(&t, "NoKey").unwrap()["id"].as_str().unwrap().to_string();
    let e = ui.wait("error", |m| ev(m, &id, "error")).await;
    let text = e["event"]["text"].as_str().unwrap();
    assert!(text.contains("Settings > Engines") && text.contains("AI_GATEWAY_API_KEY"), "{text}");
    // a key set in Settings is kept on the host and never sent back to the browser
    ui.send(json!({"op": "engine_settings", "engine": "omp", "settings": {"provider": "vercel", "key": "sk-test-not-real"}})).await;
    let h = ui.wait("hello with key", |m| m["type"] == "hello" && m["engines"].as_array().is_some_and(|a| a.iter().any(|e| e["name"] == "omp" && e["settings"]["providers"][0]["key_set"] == true))).await;
    assert!(!h.to_string().contains("sk-test-not-real"));
    assert!(std::fs::read_to_string(dir.path().join("omp").join("keys.json")).unwrap().contains("sk-test-not-real"));
    let _ = srv;
}

#[tokio::test]
async fn neon_through_both_mcp_launch_paths() {
    let Some(bin) = omp_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let addr = fake_model().await;
    let project = dir.path().join("projects/demo");
    let home = dir.path().join("home");
    let omp = dir.path().join("omp");
    for folder in [&project, &home, &omp] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(project.join("README.md"), "demo").unwrap();
    init_repo(&project);
    let home = home.to_string_lossy();
    std::fs::write(omp.join("settings.json"), json!({
        "providers": [{"id":"vercel", "kind":"openai", "base_url":format!("http://{addr}/v1"),
            "models":[{"id":"google/gemini-4-neon","vision":true,"context_window":1000000,"max_tokens":4096}]}]
    }).to_string()).unwrap();
    let srv = start_server_with(dir.path(), "1", &[("ENGINES","mock,omp"), ("OMP_BIN",&bin),
        ("HOME",&home), ("USERPROFILE",&home), ("AI_GATEWAY_API_KEY","")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op":"spawn","engine":"mock","title":"Parent","main":true})).await;
    let tree = ui.wait("parent", |m| node_titled(m,"Parent").is_some()).await;
    let parent = node_titled(&tree,"Parent").unwrap()["id"].as_str().unwrap();
    for (tool, prefix) in [("delegate","vercel-ai-gateway"), ("spawn_agent","vercel")] {
        let mut args = json!({"engine":"omp","model":format!("{prefix}/google/gemini-4-neon"),"title":tool});
        if tool == "delegate" {
            args["project"] = json!("demo");
            args["brief"] = json!("VERIFY_NEON");
        } else {
            args["cwd"] = json!(project);
            args["prompt"] = json!("VERIFY_NEON");
        }
        let node = call(&srv, Some(parent), tool, args).await.unwrap();
        assert_eq!(node["engine"], "omp");
        let id = node["id"].as_str().unwrap();
        ui.wait("Neon response", |m| text_has(m, id, "DONE  google/gemini-4-neon")).await;
        if tool == "spawn_agent" {
            use base64::{Engine, engine::general_purpose::STANDARD};
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
            let meta = json!({"node":id,"text":"inspect","files":[{"name":"test.png","size":png.len()}]});
            let host = srv.base.trim_start_matches("http://");
            let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
            let body = format!("{meta}\n");
            let size = body.len()+png.len();
            stream.write_all(format!("POST /chat-upload HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nX-Console-Upload: 1\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}").as_bytes()).await.unwrap();
            stream.write_all(&png).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 200"),"{response}");
            ui.wait("native image",|m| text_has(m,id,"GOT_NATIVE_IMAGE")).await;
        }
    }
}
