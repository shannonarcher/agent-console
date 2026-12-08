//! Routines end to end on the mock engine: the main bot creates them with MCP tools, a run
//! happens in a short-lived child whose final message lands in Main's chat as a routine
//! report (tracked by a task), quiet runs end silently, direct runs go into Main's own
//! conversation, webhook routines need their secret, overlapping runs are skipped, and a
//! fire missed while the console was down is caught up once (or skipped and logged).
mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};

fn routines_msg(m: &Value) -> Option<&Vec<Value>> {
    (m["type"] == "routines").then(|| m["routines"].as_array()).flatten()
}
fn routine<'a>(m: &'a Value, id: &str) -> Option<&'a Value> {
    routines_msg(m).and_then(|l| l.iter().find(|r| r["id"] == id))
}
/// A routines broadcast in which `id`'s newest run has `outcome`.
fn last_run_is(m: &Value, id: &str, outcome: &str) -> bool {
    routine(m, id).and_then(|r| r["runs"].as_array()).and_then(|r| r.last()).is_some_and(|r| r["outcome"] == outcome)
}
fn report_for(m: &Value, node: &str, rid: &str) -> bool {
    ev(m, node, "routine_report") && m["event"]["routine"] == rid
}

#[tokio::test]
async fn routines_report_into_the_owners_chat() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("hello", |m| m["type"] == "hello").await;
    assert_eq!(hello["routines"], json!([]));
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // ---- validation ----
    let err = call(&srv, Some(&mid), "routine_create", json!({"prompt": "x", "schedule": "61 * * * *"})).await.unwrap_err();
    assert!(err.contains("outside"), "{err}");
    let err = call(&srv, Some(&mid), "routine_create", json!({"prompt": "x"})).await.unwrap_err();
    assert!(err.contains("needs a trigger"), "{err}");
    let err = call(&srv, Some(&mid), "routine_create", json!({"prompt": "x", "schedule": "* * * * *", "timezone": "Mars/Base"})).await.unwrap_err();
    assert!(err.contains("unknown timezone"), "{err}");

    // ---- a one-off a few seconds out: a child does the work, the report lands in Main ----
    let r = call(&srv, Some(&mid), "routine_create", json!({"name": "Branch summary", "prompt": "fast echo summarize the agent branches", "in_minutes": 0.05})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    assert!(r["routine"]["when"].as_str().unwrap().starts_with("once, "), "{r}");
    assert_eq!(r["routine"]["owner"], mid.as_str());
    assert_eq!(r["routine"]["mode"], "child");
    let rep = ui.wait("report", |m| report_for(m, &mid, &rid)).await;
    let e = &rep["event"];
    assert_eq!((e["name"].as_str(), e["how"].as_str(), e["ok"].as_bool()), (Some("Branch summary"), Some("once"), Some(true)));
    let child = e["child"].as_str().unwrap().to_string();
    let text = e["text"].as_str().unwrap();
    assert!(text.contains("summarize the agent branches"), "{text}");
    assert!(text.contains("You are one run of the routine \"Branch summary\""), "the child was told it is a routine run: {text}");
    assert!(text.contains("Shared memory of \"Main\""), "it has the owner's memory");
    // the run: reported, its task done, the one-off finished, the child ended and tucked away
    let done = ui.wait("run reported", |m| last_run_is(m, &rid, "reported")).await;
    let rt = routine(&done, &rid).unwrap();
    assert_eq!(rt["enabled"], false, "a one-off is over");
    let run = rt["runs"].as_array().unwrap().last().unwrap();
    assert_eq!(run["child"], child.as_str());
    let tid = run["task"].as_str().unwrap().to_string();
    let st = call(&srv, Some(&mid), "get_agent", json!({"node": child})).await.unwrap();
    assert_eq!((st["status"].as_str(), st["archived"].as_bool()), (Some("ended"), Some(true)));
    let tasks = call(&srv, Some(&mid), "task_list", json!({"closed": true})).await.unwrap();
    let task = tasks["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap().clone();
    assert_eq!((task["title"].as_str(), task["status"].as_str()), (Some("Routine: Branch summary"), Some("done")));
    // Main reads the report with its next message
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo what came in?"})).await;
    let e = ui.wait("main sees it", |m| text_has(m, &mid, "ECHO<<")).await;
    assert!(e["event"]["text"].as_str().unwrap().contains("[routine report] \"Branch summary\""), "{e}");
    ui.wait("main idle", |m| turn_end(m, &mid)).await;

    // ---- quiet: nothing to say, nothing in the chat ----
    let q = call(&srv, Some(&mid), "routine_create", json!({"name": "Git watch", "prompt": "fast silent check git status", "schedule": "*/10 * * * *", "quiet": true})).await.unwrap();
    let qid = q["routine"]["id"].as_str().unwrap().to_string();
    assert_eq!(q["routine"]["when"], "every 10 minutes (America/Chicago)");
    let run = call(&srv, Some(&mid), "routine_run", json!({"id": qid})).await.unwrap();
    assert_eq!(run["run"]["how"], "manual");
    let quiet = ui.wait("quiet run", |m| last_run_is(m, &qid, "quiet")).await;
    assert_eq!(routine(&quiet, &qid).unwrap()["enabled"], true, "a manual run keeps the schedule");
    ui.drain_for(Duration::from_millis(300)).await;
    assert!(ui.seen(|m| report_for(m, &mid, &qid)).is_empty(), "a quiet run posts nothing");

    // ---- direct: the prompt goes into Main's own conversation ----
    let d = call(&srv, Some(&mid), "routine_create", json!({"name": "Standup", "prompt": "fast direct standup note", "schedule": "0 8 * * 1-5", "mode": "direct"})).await.unwrap();
    let did = d["routine"]["id"].as_str().unwrap().to_string();
    assert_eq!(d["routine"]["when"], "every weekday at 8:00 AM (America/Chicago)");
    call(&srv, Some(&mid), "routine_run", json!({"id": did})).await.unwrap();
    ui.wait("direct turn", |m| ev(m, &mid, "user") && m["event"]["text"] == "[routine \"Standup\"] fast direct standup note").await;
    ui.wait("direct sent", |m| last_run_is(m, &did, "sent")).await;
    ui.wait("direct done", |m| turn_end(m, &mid)).await;

    // ---- webhook: the secret is needed; the body goes into the run ----
    let h = call(&srv, Some(&mid), "routine_create", json!({"name": "CI", "prompt": "fast echo a build finished", "webhook": true})).await.unwrap();
    let hid = h["routine"]["id"].as_str().unwrap().to_string();
    let secret = h["secret"].as_str().unwrap().to_string();
    assert_eq!(secret.len(), 64);
    assert!(h["url"].as_str().unwrap().ends_with(&format!("/hooks/{hid}")) && h["curl"].as_str().unwrap().contains("X-Routine-Secret"));
    let listed = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
    assert!(!listed.to_string().contains(&secret), "secrets are never listed");
    let path = format!("/hooks/{hid}");
    let body = r#"{"status":"red","job":"e2e"}"#;
    assert_eq!(post_status(&srv.base, &path, &[], body).await, 401);
    assert_eq!(post_status(&srv.base, &path, &[("X-Routine-Secret", "nope")], body).await, 401);
    assert_eq!(post_status(&srv.base, "/hooks/rt-nope", &[("X-Routine-Secret", &secret)], body).await, 404);
    assert_eq!(post_status(&srv.base, &path, &[("X-Routine-Secret", &secret)], body).await, 202);
    let rep = ui.wait("webhook report", |m| report_for(m, &mid, &hid)).await;
    assert_eq!(rep["event"]["how"], "webhook");
    assert!(rep["event"]["text"].as_str().unwrap().contains("\"status\": \"red\""), "{rep}");
    ui.wait("webhook run done", |m| last_run_is(m, &hid, "reported")).await;
    let sig = agent_console::automation::sign(secret.as_bytes(), body.as_bytes());
    assert_eq!(post_status(&srv.base, &path, &[("X-Hub-Signature-256", &sig)], body).await, 202, "a signed delivery works too");
    ui.wait("signed run done", |m| routine(m, &hid).is_some_and(|r| r["run_count"] == 2) && last_run_is(m, &hid, "reported")).await;
    call(&srv, Some(&mid), "routine_pause", json!({"id": hid})).await.unwrap();
    assert_eq!(post_status(&srv.base, &path, &[("X-Routine-Secret", &secret)], body).await, 403);

    // ---- managing: update, pause, resume, list, overlap, delete ----
    let u = call(&srv, Some(&mid), "routine_update", json!({"id": qid, "name": "Git watch (hourly)", "schedule": "0 * * * *", "flexible_minutes": 5})).await.unwrap();
    assert_eq!(u["routine"]["name"], "Git watch (hourly)");
    assert_eq!(u["routine"]["when"], "every hour at :00 (America/Chicago, within 5 min)");
    let p = call(&srv, Some(&mid), "routine_pause", json!({"id": qid})).await.unwrap();
    assert!(p["enabled"] == false && p["next_run"].is_null(), "{p}");
    let p = call(&srv, Some(&mid), "routine_resume", json!({"id": qid})).await.unwrap();
    assert!(p["enabled"] == true && p["next_run"].is_u64(), "{p}");
    let list = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
    assert_eq!(list["routines"].as_array().unwrap().len(), 4);
    assert!(list["routines"].as_array().unwrap().iter().all(|r| r["when"].is_string()));
    // a run while the previous one still works is skipped
    let slow = call(&srv, Some(&mid), "routine_create", json!({"name": "Slow", "prompt": "slow long work", "schedule": "0 0 1 1 *"})).await.unwrap();
    let sid = slow["routine"]["id"].as_str().unwrap().to_string();
    call(&srv, Some(&mid), "routine_run", json!({"id": sid})).await.unwrap();
    let second = call(&srv, Some(&mid), "routine_run", json!({"id": sid})).await.unwrap();
    assert_eq!(second["run"]["outcome"], "skipped");
    assert!(second["run"]["summary"].as_str().unwrap().contains("still working"));
    for id in [&rid, &qid, &did, &hid, &sid] {
        call(&srv, Some(&mid), "routine_delete", json!({"id": id})).await.unwrap();
    }
    assert!(call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap()["routines"].as_array().unwrap().is_empty());
    assert!(!dir.path().join("webhook-secrets").join(&hid).exists());
}

#[tokio::test]
async fn missed_fires_are_caught_up_once_or_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("agents").join("a1").join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        dir.path().join("tree.json"),
        json!({"nodes": [{"id": "a1", "parent": null, "title": "Main", "engine": "mock", "model": "mock-1", "effort": "high", "perm_mode": "auto", "cwd": home, "main": true}], "nextAgent": 2, "nextSub": 1}).to_string(),
    )
    .unwrap();
    // the console was down: every fire below was due ten minutes ago
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let ago = now - 10 * 60_000;
    let rt = |id: &str, prompt: &str, flexible: u32, enabled: bool| {
        json!({"id": id, "name": id, "owner": "a1", "prompt": prompt, "trigger": {"kind": "cron", "cron": "0 8 * * *", "tz": "", "flexible": flexible}, "enabled": enabled, "next_run": ago, "mode": "child"})
    };
    std::fs::write(
        dir.path().join("routines.json"),
        json!({"routines": [rt("rt-flex", "fast echo caught up", 30, true), rt("rt-exact", "fast echo exact", 0, true), rt("rt-off", "fast echo paused", 30, false)]}).to_string(),
    )
    .unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;

    // inside its 30-minute flexible window: one catch-up run, reported in Main
    let rep = ui.wait("catch-up report", |m| report_for(m, "a1", "rt-flex")).await;
    assert_eq!(rep["event"]["how"], "catch-up");
    let r = call(&srv, None, "routine_list", json!({})).await.unwrap();
    let by = |id: &str| r["routines"].as_array().unwrap().iter().find(|x| x["id"] == id).unwrap().clone();
    // no window: skipped, with a note in its history; it waits for its next fire
    let exact = by("rt-exact");
    let runs = exact["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["outcome"], "skipped");
    assert!(runs[0]["summary"].as_str().unwrap().contains("while the console was down"), "{exact}");
    assert!(exact["next_run"].as_u64().unwrap() > now);
    // paused: left alone
    assert!(by("rt-off")["runs"].as_array().unwrap().is_empty());
    // at most once
    ui.wait("catch-up done", |m| last_run_is(m, "rt-flex", "reported")).await;
    ui.drain_for(Duration::from_millis(1500)).await;
    assert_eq!(ui.seen(|m| report_for(m, "a1", "rt-flex")).len(), 1);
    let flex = call(&srv, None, "routine_list", json!({})).await.unwrap()["routines"].as_array().unwrap().iter().find(|x| x["id"] == "rt-flex").unwrap().clone();
    assert_eq!(flex["runs"].as_array().unwrap().len(), 1);
    assert!(flex["next_run"].as_u64().unwrap() > now);
}

#[tokio::test]
async fn routines_share_a_notes_folder() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    // in ask mode, so only a rule can let the run's write through without a card
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Owner", "mode": "ask"})).await;
    let t = ui.wait("owner", |m| node_titled(m, "Owner").is_some()).await;
    let oid = node_titled(&t, "Owner").unwrap()["id"].as_str().unwrap().to_string();
    let shared = dir.path().join("agents").join(&oid).join("shared");
    let log = shared.join("log.md");

    let r = call(&srv, Some(&oid), "routine_create", json!({"name": "Writer", "prompt": format!("fast echo writefile:{}", log.display()), "in_minutes": 0.02})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    let rep = ui.wait("report", |m| report_for(m, &oid, &rid)).await;
    let text = rep["event"]["text"].as_str().unwrap();
    assert!(text.contains("shared is shared by every routine of Owner"), "the run is told about the folder: {text}");
    let child = rep["event"]["child"].as_str().unwrap().to_string();
    let allowed = ui.seen(|m| ev(m, &child, "approval") && m["event"]["by"] == "shared");
    assert_eq!(allowed.len(), 1, "the write was allowed by the shared-folder rule, with no card");
    assert!(log.exists(), "the run wrote into the shared folder");

    // a second routine of the same owner gets the same folder; a write elsewhere still asks
    let elsewhere = dir.path().join("elsewhere.md");
    let r = call(&srv, Some(&oid), "routine_create", json!({"name": "Stray", "prompt": format!("fast writefile:{}", elsewhere.display()), "in_minutes": 0.02})).await.unwrap();
    assert!(r["routine"]["id"].is_string());
    let card = ui.wait("card", |m| m["type"] == "event" && m["event"]["kind"] == "approval" && m["event"]["status"] == "pending").await;
    assert!(card["event"]["input"]["file_path"].as_str().unwrap().ends_with("elsewhere.md"), "{card}");
    assert!(!elsewhere.exists());
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}

#[tokio::test]
async fn poll_routines_run_once_per_new_event() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Watcher"})).await;
    let t = ui.wait("owner", |m| node_titled(m, "Watcher").is_some()).await;
    let oid = node_titled(&t, "Watcher").unwrap()["id"].as_str().unwrap().to_string();

    // the "source": a file of JSON lines the poll command prints
    let feed = dir.path().join("feed.jsonl");
    std::fs::write(&feed, "{\"id\": \"pr-1\", \"title\": \"old one\"}\n").unwrap();
    let command = if cfg!(windows) { format!("type \"{}\"", feed.display()) } else { format!("cat '{}'", feed.display()) };

    // agents cannot set up a command trigger over MCP
    let err = call(&srv, Some(&oid), "routine_create", json!({"prompt": "x", "poll": {"command": command, "every_seconds": 1}})).await.unwrap_err();
    assert!(err.contains("only the user"), "{err}");

    ui.send(json!({"op": "routine_save", "request_id": "p", "routine": {"owner": oid, "name": "Merged PRs", "prompt": "fast echo review this pull request", "poll": {"command": command, "every_seconds": 1}}})).await;
    let rid = ui.wait("created", |m| m["type"] == "created" && m["request_id"] == "p").await["id"].as_str().unwrap().to_string();
    // the first poll notes pr-1 without a run
    let first = ui.wait("first poll", |m| routine(m, &rid).is_some_and(|r| r["poll"]["polled"] == true)).await;
    let r = routine(&first, &rid).unwrap();
    assert_eq!((r["poll"]["seen"].as_u64(), r["runs"].as_array().unwrap().len()), (Some(1), 0), "{r}");
    assert!(r["when"].as_str().unwrap().starts_with("on each new event, checked every 1 seconds"), "{r}");

    // two new events: two runs, one after the other, each with its event
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&feed).unwrap();
    writeln!(f, "{{\"id\": \"pr-2\", \"title\": \"Fix the rename bug\"}}\n{{\"id\": \"pr-3\", \"title\": \"Add dark mode\"}}").unwrap();
    drop(f);
    let a = ui.wait("report 1", |m| report_for(m, &oid, &rid)).await;
    let b = ui.wait("report 2", |m| report_for(m, &oid, &rid)).await;
    let (ta, tb) = (a["event"]["text"].as_str().unwrap(), b["event"]["text"].as_str().unwrap());
    assert!(ta.contains("New event:") && ta.contains("Fix the rename bug") && !ta.contains("Add dark mode"), "{ta}");
    assert!(tb.contains("Add dark mode") && !tb.contains("old one"), "{tb}");
    assert_eq!(a["event"]["how"], "event");
    // nothing new: no more runs
    ui.drain_for(std::time::Duration::from_secs(3)).await;
    assert_eq!(ui.seen(|m| report_for(m, &oid, &rid)).len(), 2);

    // a failing command shows its error on the routine
    std::fs::remove_file(&feed).unwrap();
    let e = ui.wait("poll error", |m| routine(m, &rid).is_some_and(|r| r["poll"]["error"].is_string())).await;
    assert!(routine(&e, &rid).unwrap()["poll"]["error"].as_str().unwrap().contains("the poll command failed"));
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}

#[tokio::test]
async fn a_run_leaves_a_cursor_for_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Alerts"})).await;
    let t = ui.wait("owner", |m| node_titled(m, "Alerts").is_some()).await;
    let oid = node_titled(&t, "Alerts").unwrap()["id"].as_str().unwrap().to_string();
    // the mock echoes its message, so this run "ends" with a cursor line
    let r = call(&srv, Some(&oid), "routine_create", json!({"name": "Channel", "prompt": "fast echo read new messages in #alerts\n[cursor] 1733600000.0042\nend", "in_minutes": 0.01})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    let first = ui.wait("report 1", |m| report_for(m, &oid, &rid)).await;
    let text = first["event"]["text"].as_str().unwrap();
    assert!(text.contains("There is no cursor yet") && !text.lines().any(|l| l.trim().starts_with("[cursor]")), "the cursor line is not in the report: {text}");
    let saved = ui.wait("cursor saved", |m| routine(m, &rid).is_some_and(|r| r["cursor"] == "1733600000.0042")).await;
    assert!(routine(&saved, &rid).is_some());
    // the next run is told where to resume
    call(&srv, Some(&oid), "routine_run", json!({"id": rid})).await.unwrap();
    let second = ui.wait("report 2", |m| report_for(m, &oid, &rid)).await;
    assert!(second["event"]["text"].as_str().unwrap().contains("The previous run's cursor: `1733600000.0042`. Start after it."));
    // the user (or a bot) can clear it
    call(&srv, Some(&oid), "routine_update", json!({"id": rid, "cursor": null})).await.unwrap();
    ui.wait("cleared", |m| routine(m, &rid).is_some_and(|r| r.get("cursor").is_none_or(|c| c.is_null()))).await;
    post_status(&srv.base, "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")], "").await;
}
