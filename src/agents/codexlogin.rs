//! Signing in to Codex from the console (Settings > Engines > Codex): `codex login` runs on
//! the machine the console runs on, in the user's session, so the browser opens on their desktop.
//! The sign-in URL (and, for the device-code fallback, the one-time code) is shown in the UI; they
//! are only ever sent to the browsers attached to this console, never logged. When it succeeds,
//! the Codex login health is re-checked and idle Codex agents restart on their next message
//! so they pick the login up.
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::{Job, Manager};
use crate::engines::{codex, read_lines, scrub_env};
use crate::protocol::now_ms;

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap());
static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https://[^\s\x22'<>]+").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*([A-Z0-9]{3,6}-[A-Z0-9]{3,8})\s*$").unwrap());

const LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// What a login output line adds to the state shown in the UI: (url, code).
pub fn parse_line(line: &str, device: bool) -> (Option<String>, Option<String>) {
    let l = ANSI.replace_all(line, "");
    let url = URL.find(&l).map(|m| m.as_str().trim_end_matches(['.', ',', ')']).to_string());
    let code = if device { CODE.captures(&l).map(|c| c[1].to_string()) } else { None };
    (url, code)
}

impl Manager {
    fn set_login(&mut self, v: Value) {
        self.codex_login = v.clone();
        self.emit(json!({"type": "codex_login", "login": v}));
    }

    pub(super) fn codex_login_start(&mut self, device: bool) -> Result<(), String> {
        if self.codex_login_cancel.is_some() {
            return Err("a Codex sign-in is already running; cancel it first".into());
        }
        let bin = codex::find_codex(self.registry.codex_bin.as_deref()).ok_or("the codex CLI was not found (set CODEX_BIN)")?;
        let (ctx, crx) = oneshot::channel();
        self.codex_login_cancel = Some(ctx);
        self.set_login(json!({"state": "starting", "device": device, "started": now_ms()}));
        let tx = self.job_tx.clone();
        tokio::spawn(run_login(bin, device, tx, crx));
        Ok(())
    }

    pub(super) fn codex_login_cancel(&mut self) {
        if let Some(c) = self.codex_login_cancel.take() {
            let _ = c.send(());
        }
    }

    fn codex_login_line(&mut self, line: String, device: bool) {
        let (url, code) = parse_line(&line, device);
        if url.is_none() && code.is_none() {
            return;
        }
        let mut v = self.codex_login.clone();
        if !v.is_object() {
            return;
        }
        if let Some(u) = url {
            // the first URL is the one to open (a device login prints the device page first)
            if v.get("url").is_none() {
                v["url"] = json!(u);
            }
        }
        if let Some(c) = code {
            v["code"] = json!(c);
        }
        v["state"] = json!("waiting");
        self.set_login(v);
    }

    fn codex_login_finished(&mut self, outcome: &str, message: Option<String>, device: bool) {
        self.codex_login_cancel = None;
        let mut v = json!({"state": outcome, "device": device, "finished": now_ms()});
        if let Some(m) = message {
            v["message"] = json!(m);
        }
        self.set_login(v);
        if outcome == "done" {
            self.codex_refresh();
            self.emit(json!({"type": "toast", "level": "info", "text": "signed in to Codex"}));
        }
    }

    /// After a sign-in or sign-out: check the Codex login again, and let idle Codex agents restart
    /// on their next message (a running app-server may hold the old login).
    pub(super) fn codex_check_health(&mut self) {
        if let Some(bin) = codex::find_codex(self.registry.codex_bin.as_deref()) {
            let dir = self.state_dir.join("health");
            let tx = self.health_tx.clone();
            self.health_pending += 1;
            tokio::spawn(async move {
                let _ = tx.send(crate::health::check("codex", Some(bin), dir).await);
            });
        }
    }

    pub(super) fn codex_refresh(&mut self) {
        self.invalidate_quota();
        self.codex_check_health();
        let ids: Vec<String> = self.store.tree.nodes.iter().filter(|n| n.engine == "codex" && !n.readonly).map(|n| n.id.clone()).collect();
        for id in ids {
            let busy = self.rt.get(&id).map(|r| r.turn).unwrap_or(false);
            if self.alive(&id) && !busy {
                if let Some(h) = self.rt.get_mut(&id).and_then(|r| r.handle.take()) {
                    h.end();
                }
                self.record(&id, json!({"kind": "status", "text": "Codex login changed; it restarts on the next message"}));
                self.set_status(&id, "ended");
            }
        }
    }

    pub(super) fn codex_logout(&mut self) -> Result<(), String> {
        let bin = codex::find_codex(self.registry.codex_bin.as_deref()).ok_or("the codex CLI was not found (set CODEX_BIN)")?;
        let tx = self.job_tx.clone();
        tokio::spawn(async move {
            let mut cmd = Command::new(&bin);
            cmd.arg("logout").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
            scrub_env(&mut cmd, "codex");
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
            let ok = matches!(tokio::time::timeout(Duration::from_secs(30), cmd.status()).await, Ok(Ok(s)) if s.success());
            let _ = tx.send(Box::new(move |m: &mut Manager| {
                m.set_login(json!({"state": "idle"}));
                m.codex_refresh();
                let (level, text) = if ok { ("info", "signed out of Codex") } else { ("error", "Codex sign-out failed") };
                m.emit(json!({"type": "toast", "level": level, "text": text}));
            }));
        });
        Ok(())
    }
}

async fn run_login(bin: String, device: bool, tx: mpsc::UnboundedSender<Job>, mut cancel: oneshot::Receiver<()>) {
    let finish = |tx: &mpsc::UnboundedSender<Job>, outcome: &'static str, msg: Option<String>| {
        let _ = tx.send(Box::new(move |m: &mut Manager| m.codex_login_finished(outcome, msg, device)));
    };
    let mut cmd = Command::new(&bin);
    cmd.arg("login");
    if device {
        cmd.arg("--device-auth");
    }
    scrub_env(&mut cmd, "codex");
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW; the browser is opened by codex itself
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return finish(&tx, "failed", Some(format!("could not start codex login: {e}"))),
    };
    let pid = child.id();
    let (ltx, mut lrx) = mpsc::unbounded_channel::<String>();
    for out in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)].into_iter().flatten() {
        let ltx = ltx.clone();
        tokio::spawn(async move {
            read_lines(out, |l| {
                let _ = ltx.send(l);
            })
            .await;
        });
    }
    drop(ltx);
    let mut last = String::new();
    let deadline = tokio::time::sleep(LOGIN_TIMEOUT);
    tokio::pin!(deadline);
    let status;
    loop {
        tokio::select! {
            line = lrx.recv() => match line {
                Some(l) => {
                    let clean = ANSI.replace_all(&l, "").trim().to_string();
                    if !clean.is_empty() && !URL.is_match(&clean) && !CODE.is_match(&clean) {
                        last = clean.chars().take(200).collect();
                    }
                    let _ = tx.send(Box::new(move |m: &mut Manager| m.codex_login_line(l, device)));
                }
                None => {
                    status = child.wait().await.ok();
                    break;
                }
            },
            _ = &mut cancel => {
                if let Some(p) = pid { crate::engines::kill_tree(p); }
                let _ = child.start_kill();
                return finish(&tx, "cancelled", None);
            }
            _ = &mut deadline => {
                if let Some(p) = pid { crate::engines::kill_tree(p); }
                let _ = child.start_kill();
                return finish(&tx, "failed", Some("the sign-in timed out after 15 minutes".into()));
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    if status.is_some_and(|s| s.success()) {
        finish(&tx, "done", None)
    } else {
        finish(&tx, "failed", Some(if last.is_empty() { "codex login did not finish".into() } else { last }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls_and_codes() {
        let (u, c) = parse_line("\x1b[94mhttps://auth.openai.com/oauth/authorize?x=1&y=2\x1b[0m", false);
        assert_eq!(u.as_deref(), Some("https://auth.openai.com/oauth/authorize?x=1&y=2"));
        assert!(c.is_none());
        let (u, c) = parse_line("   Y724-ZLQ9G", true);
        assert!(u.is_none());
        assert_eq!(c.as_deref(), Some("Y724-ZLQ9G"));
        let (_, c) = parse_line("   Y724-ZLQ9G", false);
        assert!(c.is_none());
        let (u, c) = parse_line("Starting local login server on http://localhost:1455.", false);
        assert!(u.is_none() && c.is_none());
    }
}
