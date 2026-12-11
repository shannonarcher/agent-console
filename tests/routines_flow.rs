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
    // B27: the run is Main at work: its folder, model and profile
    let main = call(&srv, Some(&mid), "get_agent", json!({"node": mid})).await.unwrap();
    assert_eq!(st["cwd"], main["cwd"], "the run works in its owner's folder");
    assert_eq!(st["model"], main["model"]);
    assert!(text.contains("is shared by every routine of Main"), "{text}");
    assert!(dir.path().join("agents").join(&mid).join("shared").is_dir(), "the owner's shared notes folder");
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
    // B26: routine_save with the id inside the routine edits it in place, never a duplicate
    ui.send(json!({"op": "routine_save", "routine": {"id": qid, "name": "Git watch (renamed)"}})).await;
    let saved = ui.wait("saved in place", |m| routine(m, &qid).is_some_and(|r| r["name"] == "Git watch (renamed)")).await;
    assert_eq!(routines_msg(&saved).unwrap().len(), 4, "no duplicate routine");
    ui.send(json!({"op": "routine_save", "routine": {"id": "rt-nope", "name": "x"}})).await;
    ui.wait("unknown id is an error", |m| m["type"] == "toast" && m["text"].as_str().is_some_and(|t| t.contains("no such routine"))).await;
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

/// Watch and message triggers (a "minute" is 300 ms here): a command watch takes a baseline,
/// fires when the value changes with the old and new value in the run's prompt, and logs a
/// failed watch without firing; a message routine fires on a matching message in the
/// watched chat and never on its own report.
#[tokio::test]
async fn watches_and_messages_fire_routines() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server_env(dir.path(), "1", &[("ROUTINE_WATCH_MINUTE_MS", "300")]).await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // ---- watch: baseline first, then a change fires ----
    let watched = dir.path().join("value.txt");
    std::fs::write(&watched, "1\n").unwrap();
    let read = if cfg!(windows) { "type value.txt" } else { "cat value.txt" };
    let cwd = dir.path().to_string_lossy().to_string();
    let r = call(&srv, Some(&mid), "routine_create", json!({"name": "Value watch", "prompt": "fast echo the value moved",
        "trigger": {"kind": "watch", "source": "command", "command": read, "cwd": cwd, "every": 1}})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    assert!(r["routine"]["when"].as_str().unwrap().starts_with("every 1 min, when `"), "{r}");
    let base = ui.wait("baseline", |m| routine(m, &rid).is_some_and(|r| r["watch_value"] == "1")).await;
    assert_eq!(routine(&base, &rid).unwrap()["runs"], json!([]), "the first watch never fires");
    std::fs::write(&watched, "2\n").unwrap();
    let rep = ui.wait("watch report", |m| report_for(m, &mid, &rid)).await;
    let text = rep["event"]["text"].as_str().unwrap();
    assert_eq!(rep["event"]["how"], "watch");
    assert!(text.contains("Before: 1") && text.contains("Now: 2"), "{text}");
    ui.wait("watch run reported", |m| last_run_is(m, &rid, "reported")).await;
    call(&srv, Some(&mid), "routine_pause", json!({"id": rid})).await.unwrap();

    // ---- a failing watch is logged on the routine and fires nothing ----
    let f = call(&srv, Some(&mid), "routine_create", json!({"name": "Broken watch", "prompt": "fast echo x",
        "trigger": {"kind": "watch", "source": "command", "command": "exit 3", "every": 1}})).await.unwrap();
    let fid = f["routine"]["id"].as_str().unwrap().to_string();
    let m = ui.wait("watch error", |m| routine(m, &fid).is_some_and(|r| r["last_error"].as_str().is_some_and(|e| e.starts_with("exited with 3")))).await;
    assert_eq!(routine(&m, &fid).unwrap()["runs"], json!([]));
    call(&srv, Some(&mid), "routine_delete", json!({"id": fid})).await.unwrap();

    // ---- message: a matching message from the user in Main's chat ----
    let err = call(&srv, Some(&mid), "routine_create", json!({"prompt": "x", "trigger": {"kind": "message", "node": mid, "pattern": "(", "from": "user"}})).await.unwrap_err();
    assert!(err.contains("bad pattern"), "{err}");
    let m = call(&srv, Some(&mid), "routine_create", json!({"name": "Deploy watch", "prompt": "fast echo a deploy came up",
        "trigger": {"kind": "message", "node": mid, "pattern": "\\bdeploy", "from": "user"}})).await.unwrap();
    let did = m["routine"]["id"].as_str().unwrap().to_string();
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo nothing to see"})).await;
    ui.wait("main idle 1", |m| turn_end(m, &mid)).await;
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo please DEPLOY the site"})).await;
    let rep = ui.wait("message report", |m| report_for(m, &mid, &did)).await;
    assert_eq!(rep["event"]["how"], "message");
    assert!(rep["event"]["text"].as_str().unwrap().contains("please DEPLOY the site"), "{rep}");
    let done = ui.wait("message run reported", |m| last_run_is(m, &did, "reported")).await;
    assert_eq!(routine(&done, &did).unwrap()["runs"].as_array().unwrap().len(), 1, "only the matching message fired it");
    // Main reads the report with its next message; neither that nor the report fires it again
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo what came in?"})).await;
    ui.wait("main idle 2", |m| turn_end(m, &mid)).await;
    let l = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
    let d = l["routines"].as_array().unwrap().iter().find(|r| r["id"] == did.as_str()).unwrap().clone();
    assert_eq!(d["runs"].as_array().unwrap().len(), 1, "{d}");
}

/// B22: nobody watches a routine run. Its questions are answered "decide yourself" at once;
/// a run left waiting on an approval shows as needing you, later fires say why they were
/// skipped, and after the routine's card timeout the run fails and the routine runs again.
#[tokio::test]
async fn unattended_runs_never_hang() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();

    // a question: answered for the run, which carries on and reports
    let a = call(&srv, Some(&mid), "routine_create", json!({"name": "Asker", "prompt": "fast ask which color", "schedule": "0 0 1 1 *"})).await.unwrap();
    let aid = a["routine"]["id"].as_str().unwrap().to_string();
    call(&srv, Some(&mid), "routine_run", json!({"id": aid})).await.unwrap();
    let ans = ui.wait("question answered for the run", |m| m["type"] == "update" && m["event"]["kind"] == "question" && m["event"]["status"] == "answered").await;
    assert_eq!(ans["event"]["by"], "routine", "{ans}");
    assert!(ans["event"]["answers"].to_string().contains("No one is watching this routine run"), "{ans}");
    ui.wait("asker report", |m| report_for(m, &mid, &aid)).await;
    ui.wait("asker reported", |m| last_run_is(m, &aid, "reported")).await;

    // an approval card: the routine needs you, then the run is stopped after 3 s
    let d = call(&srv, Some(&mid), "routine_create", json!({"name": "Cleaner", "prompt": "fast danger cleanup", "schedule": "0 0 1 1 *", "card_timeout_minutes": 0.05})).await.unwrap();
    let did = d["routine"]["id"].as_str().unwrap().to_string();
    assert_eq!(d["routine"]["card_timeout_minutes"], 0.05);
    let first = call(&srv, Some(&mid), "routine_run", json!({"id": did})).await.unwrap()["run"]["id"].as_str().unwrap().to_string();
    let w = ui.wait("needs you", |m| routine(m, &did).is_some_and(|r| r["waiting"]["what"].is_string())).await;
    let waiting = &routine(&w, &did).unwrap()["waiting"];
    assert!(waiting["what"].as_str().unwrap().contains("rm -rf"), "{waiting}");
    assert!(waiting["stops_at"].as_u64().unwrap() > waiting["since"].as_u64().unwrap());
    let skipped = call(&srv, Some(&mid), "routine_run", json!({"id": did})).await.unwrap();
    assert_eq!(skipped["run"]["outcome"], "skipped");
    assert!(skipped["run"]["summary"].as_str().unwrap().contains("waiting on you since"), "{skipped}");
    let failed = ui
        .wait("stopped", |m| routine(m, &did).and_then(|r| r["runs"].as_array()).is_some_and(|runs| runs.iter().any(|x| x["id"] == first.as_str() && x["outcome"] == "failed")))
        .await;
    let r = routine(&failed, &did).unwrap();
    let run = r["runs"].as_array().unwrap().iter().find(|x| x["id"] == first.as_str()).unwrap();
    assert!(run["summary"].as_str().unwrap().contains("stopped: it waited 3 s"), "{run}");
    assert!(r["waiting"].is_null(), "{r}");
    // the next fire runs instead of being skipped
    let again = call(&srv, Some(&mid), "routine_run", json!({"id": did})).await.unwrap();
    assert_eq!(again["run"]["outcome"], "running", "{again}");
}

/// B25: hello carries only each routine's last runs and leaves ended run children out;
/// a browser asks for the whole history (routine_runs) or one child (node_get).
#[tokio::test]
async fn hello_leaves_old_runs_out() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    let r = call(&srv, Some(&mid), "routine_create", json!({"name": "Tick", "prompt": "fast echo tick", "schedule": "0 0 1 1 *"})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    for i in 1..=7u64 {
        call(&srv, Some(&mid), "routine_run", json!({"id": rid})).await.unwrap();
        ui.wait("run done", |m| routine(m, &rid).is_some_and(|r| r["run_count"] == i) && last_run_is(m, &rid, "reported")).await;
    }
    let mut fresh = Browser::connect(&srv.base).await;
    let hello = fresh.wait("hello 2", |m| m["type"] == "hello").await;
    let rt = hello["routines"].as_array().unwrap().iter().find(|r| r["id"] == rid.as_str()).unwrap();
    assert_eq!((rt["runs"].as_array().unwrap().len(), rt["run_count"].as_u64()), (5, Some(7)));
    let tree = hello["tree"].as_array().unwrap();
    assert!(tree.iter().all(|n| n["routine"].is_null()), "ended run children are left out: {tree:?}");
    fresh.send(json!({"op": "routine_runs", "id": rid})).await;
    let all = fresh.wait("all runs", |m| m["type"] == "routine_runs").await;
    let runs = all["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 7);
    let child = runs[6]["child"].as_str().unwrap().to_string();
    fresh.send(json!({"op": "node_get", "node": child})).await;
    let n = fresh.wait("the child", |m| m["type"] == "node" && m["node"]["id"] == child.as_str()).await;
    assert_eq!((n["node"]["archived"].as_bool(), n["node"]["status"].as_str()), (Some(true), Some("ended")));
}

/// B32: a message routine on "any" fires once for one exchange, though both the user's
/// message and the agent's reply to it match.
#[tokio::test]
async fn any_message_routine_fires_once_per_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    let r = call(&srv, Some(&mid), "routine_create", json!({"name": "Deploy watch", "prompt": "fast echo noted", "trigger": {"kind": "message", "node": mid, "pattern": "deploy", "from": "any"}})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    // the mock echoes the message, so the reply matches too
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo deploy the site"})).await;
    ui.wait("reply", |m| turn_end(m, &mid)).await;
    ui.wait("ran", |m| last_run_is(m, &rid, "reported")).await;
    ui.drain_for(Duration::from_millis(2000)).await;
    let list = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
    let rt = list["routines"].as_array().unwrap().iter().find(|x| x["id"] == rid.as_str()).unwrap().clone();
    assert_eq!(rt["run_count"], 1, "one exchange, one run: {rt}");
    // the next exchange fires it again
    ui.send(json!({"op": "send", "node": mid, "text": "fast echo deploy again"})).await;
    ui.wait("second run", |m| routine(m, &rid).is_some_and(|r| r["run_count"] == 2)).await;
}

/// B24 follow-up: the web server held its last 4096 broadcast frames whatever happened to
/// them, so its memory grew with every routine run. After 200 runs nothing is held for a
/// browser that keeps up, and the host's records stay at their caps.
#[tokio::test]
async fn two_hundred_runs_leave_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let srv = start_server(dir.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op": "spawn", "engine": "mock", "title": "Main", "main": true})).await;
    let t = ui.wait("main", |m| node_titled(m, "Main").is_some()).await;
    let mid = node_titled(&t, "Main").unwrap()["id"].as_str().unwrap().to_string();
    let r = call(&srv, Some(&mid), "routine_create", json!({"name": "Tick", "prompt": "fast echo tick", "schedule": "0 0 1 1 *"})).await.unwrap();
    let rid = r["routine"]["id"].as_str().unwrap().to_string();
    for i in 1..=200u64 {
        call(&srv, Some(&mid), "routine_run", json!({"id": rid})).await.unwrap();
        ui.wait("run done", |m| routine(m, &rid).is_some_and(|r| r["run_count"] == i) && last_run_is(m, &rid, "reported")).await;
        ui.forget();
    }
    ui.drain_for(Duration::from_millis(500)).await;
    let health = get_json(&srv.base, "/healthz").await;
    let held = health["fanout"]["queued_bytes"].as_u64().unwrap();
    assert!(held < 256 * 1024, "the web server holds {held} bytes for a browser that keeps up: {health}");
    assert_eq!(health["fanout"]["browsers"], 1);
    // the host's records stay bounded: 5 run children, the routine's history, 5 run tasks
    let all = call(&srv, None, "list_agents", json!({})).await.unwrap();
    let agents = all["agents"].as_array().unwrap().len();
    assert!(agents <= 1 + 5, "{agents} agents kept");
    let list = call(&srv, Some(&mid), "routine_list", json!({})).await.unwrap();
    assert_eq!(list["routines"][0]["run_count"], 200);
    let tasks = call(&srv, Some(&mid), "task_list", json!({"closed": true})).await.unwrap();
    assert!(tasks["tasks"].as_array().unwrap().len() <= 5, "{tasks}");
    let mut fresh = Browser::connect(&srv.base).await;
    let hello = fresh.wait("hello 2", |m| m["type"] == "hello").await;
    let size = hello.to_string().len();

    assert!(size < 64 * 1024, "hello is {size} bytes after 200 runs");
    assert!(hello["tree"][0]["inbox"].is_null(), "browsers never get the inbox");
    // Main's next turn hears the latest reports and how many more came in
    fresh.send(json!({"op": "send", "node": mid, "text": "fast echo anything new?"})).await;
    let e = fresh.wait("main hears", |m| text_has(m, &mid, "ECHO<<")).await;
    let heard = e["event"]["text"].as_str().unwrap();
    assert!(heard.contains("190 older routine reports"), "{}", heard.chars().take(400).collect::<String>());
    assert_eq!(heard.matches("[routine report] \"Tick\"").count(), 10);
}
