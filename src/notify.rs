//! Optional outbound notifications, off by default: when a routine reports or an agent
//! waits for the user (an approval or question card), an OS desktop notification and/or a
//! webhook POST with a short summary and a link to the console. Settings live in
//! `state/notify.json`; the webhook URL (often a secret, e.g. a Slack incoming webhook) is
//! never sent back to the browser, only a masked form of it.
//!
//! Both channels run as child processes off the actor (`curl` for the POST, so no TLS stack
//! is linked in; PowerShell, osascript or notify-send for the desktop), with the text passed
//! as arguments or environment variables, never spliced into a script.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NotifySettings {
    /// An OS desktop notification.
    #[serde(default)]
    pub desktop: bool,
    /// POST a JSON summary here (http or https).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<String>,
    /// Which events: routine reports, and agents waiting for the user.
    #[serde(default = "yes")]
    pub reports: bool,
    #[serde(default = "yes")]
    pub needs_you: bool,
}

fn yes() -> bool {
    true
}

impl Default for NotifySettings {
    fn default() -> Self {
        NotifySettings { desktop: false, webhook: None, reports: true, needs_you: true }
    }
}

impl NotifySettings {
    pub fn load(state_dir: &Path) -> NotifySettings {
        std::fs::read_to_string(path(state_dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, state_dir: &Path) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path(state_dir), s);
        }
    }

    pub fn active(&self) -> bool {
        self.desktop || self.webhook.is_some()
    }

    /// For the browser: everything but the webhook URL, which is shown masked.
    pub fn public_json(&self) -> Value {
        json!({"desktop": self.desktop, "webhook": self.webhook.as_deref().map(mask), "reports": self.reports, "needs_you": self.needs_you})
    }

    /// Applies a change from the Settings dialog. `webhook`: a URL, or "" to remove it.
    pub fn apply(&mut self, v: &Value) -> Result<(), String> {
        let b = |k: &str| v.get(k).and_then(Value::as_bool);
        if let Some(w) = v.get("webhook").and_then(Value::as_str) {
            let w = w.trim();
            if w.is_empty() {
                self.webhook = None;
            } else if (w.starts_with("https://") || w.starts_with("http://")) && !w.contains(char::is_whitespace) {
                self.webhook = Some(w.to_string());
            } else {
                return Err("the notification webhook must be an http:// or https:// URL".into());
            }
        }
        if let Some(x) = b("desktop") {
            self.desktop = x;
        }
        if let Some(x) = b("reports") {
            self.reports = x;
        }
        if let Some(x) = b("needs_you") {
            self.needs_you = x;
        }
        Ok(())
    }
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("notify.json")
}

/// "https://hooks.slack.com/•••" : the scheme and host only.
pub fn mask(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{scheme}://{host}/•••")
}

/// One notification.
#[derive(Clone, Debug)]
pub struct Note {
    /// "routine_report", "needs_you" or "test".
    pub kind: &'static str,
    pub title: String,
    pub text: String,
    /// The agent it is about, and a link that opens its chat.
    pub agent: Option<String>,
    pub link: String,
}

impl Note {
    /// The webhook body: \`text\` (Slack) and \`content\` (Discord) carry the whole message;
    /// the other fields are for anything that reads JSON.
    pub fn body(&self) -> Value {
        let line = format!("{}: {}\n{}", self.title, self.text, self.link);
        json!({"text": line, "content": line, "kind": self.kind, "title": self.title, "message": self.text, "agent": self.agent, "url": self.link, "ts": crate::protocol::now_ms()})
    }
}

/// Sends `note` on every channel that is on, in the background. Failures are logged.
pub fn send(settings: &NotifySettings, note: Note) {
    if settings.desktop {
        let n = note.clone();
        tokio::spawn(async move {
            if let Err(e) = desktop(&n.title, &n.text).await {
                tracing::warn!("desktop notification failed: {e}");
            }
        });
    }
    if let Some(url) = settings.webhook.clone() {
        tokio::spawn(async move {
            if let Err(e) = post(&url, &note.body()).await {
                tracing::warn!("notification webhook to {} failed: {e}", mask(&url));
            }
        });
    }
}

/// Text for a notification: one line, at most `n` characters.
pub fn short(s: &str, n: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n {
        format!("{}…", one.chars().take(n - 1).collect::<String>())
    } else {
        one
    }
}

/// The desktop notification command for this OS: program, arguments, environment.
pub fn desktop_command(title: &str, text: &str) -> Option<(String, Vec<String>, Vec<(String, String)>)> {
    let (title, text) = (short(title, 120), short(text, 240));
    if cfg!(windows) {
        // A Windows toast through PowerShell's WinRT bridge, shown under PowerShell's app id.
        // The text comes in through the environment, so nothing in it is ever parsed as code.
        let script = "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
$x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$t = $x.GetElementsByTagName('text'); \
$t.Item(0).AppendChild($x.CreateTextNode($env:AC_NOTE_TITLE)) > $null; \
$t.Item(1).AppendChild($x.CreateTextNode($env:AC_NOTE_TEXT)) > $null; \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))";
        Some((
            "powershell.exe".into(),
            ["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script].map(String::from).to_vec(),
            vec![("AC_NOTE_TITLE".into(), title), ("AC_NOTE_TEXT".into(), text)],
        ))
    } else if cfg!(target_os = "macos") {
        Some((
            "osascript".into(),
            ["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", &title, &text].map(String::from).to_vec(),
            vec![],
        ))
    } else if cfg!(unix) {
        Some(("notify-send".into(), vec!["--app-name=Agent Console".into(), title, text], vec![]))
    } else {
        None
    }
}

async fn desktop(title: &str, text: &str) -> Result<(), String> {
    let (prog, args, env) = desktop_command(title, text).ok_or("no desktop notifications on this OS")?;
    let mut cmd = Command::new(&prog);
    cmd.args(&args).envs(env).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    run(cmd, None).await.map_err(|e| format!("{prog}: {e}"))
}

/// POSTs `body` as JSON with curl (on PATH on Windows 10+, macOS and Linux).
pub async fn post(url: &str, body: &Value) -> Result<(), String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-sS", "--fail", "-m", "10", "-X", "POST", "-H", "Content-Type: application/json", "--data-binary", "@-", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    run(cmd, Some(body.to_string())).await.map_err(|e| format!("curl: {e}"))
}

async fn run(mut cmd: Command, input: Option<String>) -> Result<(), String> {
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(text.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output()).await.map_err(|_| "timed out".to_string())?.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{} {}", out.status, short(&err, 200)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_masking() {
        let t = tempfile::tempdir().unwrap();
        let mut s = NotifySettings::load(t.path());
        assert!(!s.active(), "off by default");
        assert!(s.apply(&json!({"webhook": "ftp://x"})).is_err());
        s.apply(&json!({"webhook": " https://hooks.slack.com/services/T0/B0/secret ", "desktop": true, "reports": false})).unwrap();
        s.save(t.path());
        let s = NotifySettings::load(t.path());
        assert_eq!(s.webhook.as_deref(), Some("https://hooks.slack.com/services/T0/B0/secret"));
        assert!(s.desktop && !s.reports && s.needs_you);
        let p = s.public_json();
        assert_eq!(p["webhook"], "https://hooks.slack.com/•••");
        assert!(!p.to_string().contains("secret"), "the URL never goes to the browser");
        assert_eq!(mask("http://user:pw@127.0.0.1:9000/x?y"), "http://127.0.0.1:9000/•••");
        let mut s = s;
        s.apply(&json!({"webhook": ""})).unwrap();
        assert_eq!(s.webhook, None);
    }

    #[test]
    fn notes() {
        let n = Note { kind: "needs_you", title: "\"Fixer\" needs you".into(), text: "approval to run Bash: git push".into(), agent: Some("a2".into()), link: "http://127.0.0.1:4810/?chat=a2".into() };
        let b = n.body();
        assert_eq!(b["text"], "\"Fixer\" needs you: approval to run Bash: git push\nhttp://127.0.0.1:4810/?chat=a2");
        assert_eq!(b["content"], b["text"]);
        assert_eq!((b["kind"].as_str(), b["agent"].as_str()), (Some("needs_you"), Some("a2")));
        assert_eq!(short("a\n  b   c", 10), "a b c");
        assert_eq!(short("abcdefghijkl", 5), "abcd…");
        // the text reaches the notifier as data: an argument or an environment variable
        let (_, args, env) = desktop_command("t'; rm -rf ~", "$(whoami)").unwrap();
        assert!(args.iter().all(|a| a == "$(whoami)" || !a.contains("whoami")), "only ever a whole argument: {args:?}");
        assert!(args.iter().all(|a| a == "t'; rm -rf ~" || !a.contains("rm -rf")), "{args:?}");
        assert!(env.iter().any(|(_, v)| v == "$(whoami)") || args.iter().any(|a| a == "$(whoami)"));
    }
}
