//! Engine health: whether each engine CLI is signed in (and as whom), when that login
//! expires if the CLI says, and which of its MCP connectors are connected or need a sign-in.
//! Read from the CLI's own status commands (`claude auth status --json`, `claude mcp list`)
//! on start and every hour (HEALTH_CHECK_MINUTES), in a scratch folder, with the same
//! environment the engine's sessions get. Only names and states are kept: never a
//! connector's command, URL or headers, and never a token.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::process::Command;

/// Warn this long before a login the CLI reports an expiry for runs out.
pub const EXPIRY_WARN_MS: u64 = 3 * 24 * 3600 * 1000;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Connector {
    pub name: String,
    /// ok, needs_auth, failed, pending, disabled or unknown
    pub state: String,
    /// The CLI's own words ("Needs authentication").
    pub status: String,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct EngineHealth {
    pub engine: String,
    pub checked: u64,
    /// None: the CLI does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logged_in: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// When the login expires (ms), if the CLI reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    /// None: not checked (the CLI cannot list them here).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connectors: Option<Vec<Connector>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl EngineHealth {
    /// What needs the user, in plain words (empty when all is well).
    pub fn problems(&self, now: u64) -> Vec<String> {
        let label = crate::engines::Registry::label(&self.engine);
        let mut out = vec![];
        if self.logged_in == Some(false) {
            if self.engine == "omp" {
                out.push(format!("{label} has no provider key: add it in Settings > Engines, or set {}", self.method.as_deref().unwrap_or("the provider's key variable")));
            } else {
                let how = match self.engine.as_str() {
                    "claude" => "run `claude auth login`",
                    "codex" => "run `codex login` and choose Sign in with ChatGPT",
                    _ => "run `grok login`",
                };
                out.push(format!("{label} is not signed in: {how}"));
            }
        }
        if let Some(e) = self.expires {
            if e <= now {
                out.push(format!("the {label} login has expired: sign in again"));
            } else if e - now <= EXPIRY_WARN_MS {
                out.push(format!("the {label} login expires in {}: sign in again before then", until(e - now)));
            }
        }
        for c in self.connectors.iter().flatten() {
            match c.state.as_str() {
                "needs_auth" => out.push(format!("the {label} connector \"{}\" needs a sign-in (`/mcp` in a {label} session)", c.name)),
                "failed" => out.push(format!("the {label} connector \"{}\" cannot connect ({})", c.name, c.status)),
                _ => {}
            }
        }
        out
    }
}

fn until(ms: u64) -> String {
    let h = ms / 3_600_000;
    if h >= 48 {
        format!("{} days", h / 24)
    } else if h >= 1 {
        format!("{h} h")
    } else {
        format!("{} min", (ms / 60_000).max(1))
    }
}

/// `claude auth status --json`: signed in, the account and plan, and an expiry if one is
/// reported (any field named like "expires", in ms, seconds or RFC 3339).
pub fn parse_claude_auth(h: &mut EngineHealth, json: &str) -> Result<(), String> {
    let v: Value = serde_json::from_str(json.trim()).map_err(|e| format!("unexpected `claude auth status` output: {e}"))?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    h.logged_in = v.get("loggedIn").or_else(|| v.get("logged_in")).and_then(Value::as_bool);
    h.account = s("email").or_else(|| s("account"));
    if let (Some(a), Some(org)) = (h.account.as_mut(), s("orgName")) {
        a.push_str(&format!(" ({org})"));
    }
    h.plan = s("subscriptionType");
    h.method = s("authMethod").or_else(|| s("apiProvider"));
    h.expires = find_expiry(&v);
    Ok(())
}

fn find_expiry(v: &Value) -> Option<u64> {
    match v {
        Value::Object(o) => o.iter().find_map(|(k, x)| {
            if k.to_ascii_lowercase().contains("expir") {
                as_time(x)
            } else {
                find_expiry(x)
            }
        }),
        _ => None,
    }
}

fn as_time(x: &Value) -> Option<u64> {
    match x {
        Value::Number(n) => n.as_u64().map(|t| if t < 100_000_000_000 { t * 1000 } else { t }),
        Value::String(s) => chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp_millis().max(0) as u64),
        _ => None,
    }
}

/// `claude mcp list`: "name: <command or url> - ✔ Connected". Only the name and the
/// status are kept.
pub fn parse_mcp_list(text: &str) -> Vec<Connector> {
    let mut out = vec![];
    for line in text.lines().map(str::trim) {
        let Some((name, rest)) = line.split_once(": ") else { continue };
        let Some((_, status)) = rest.rsplit_once(" - ") else { continue };
        let name = name.trim();
        if name.is_empty() || name.contains(char::is_whitespace) && name.len() > 60 {
            continue;
        }
        let status = status.trim().trim_start_matches(|c: char| !c.is_alphanumeric()).trim().to_string();
        let l = status.to_ascii_lowercase();
        let state = if l.contains("needs auth") || l.contains("authenticat") || l.contains("sign in") || l.contains("login") {
            "needs_auth"
        } else if l.starts_with("connected") {
            "ok"
        } else if l.contains("fail") || l.contains("error") {
            "failed"
        } else if l.contains("pending") {
            "pending"
        } else if l.contains("disabled") {
            "disabled"
        } else {
            "unknown"
        };
        out.push(Connector { name: name.to_string(), state: state.into(), status });
    }
    out
}

/// Checks one engine. `bin`: its CLI, if found. Runs in `dir` (an empty scratch folder, so
/// only the user's own connectors are listed, not a project's).
pub async fn check(engine: &str, bin: Option<String>, dir: PathBuf) -> EngineHealth {
    let mut h = EngineHealth { engine: engine.into(), checked: crate::protocol::now_ms(), ..Default::default() };
    let Some(bin) = bin else {
        h.error = Some("CLI not found".into());
        return h;
    };
    let _ = std::fs::create_dir_all(&dir);
    match engine {
        "claude" => {
            match run(&bin, &["auth", "status", "--json"], &dir, engine, Duration::from_secs(30)).await {
                Ok(out) => {
                    if let Err(e) = parse_claude_auth(&mut h, &out) {
                        h.error = Some(e);
                    }
                }
                Err(e) => h.error = Some(format!("`claude auth status` failed: {e}")),
            }
            match run(&bin, &["mcp", "list"], &dir, engine, Duration::from_secs(120)).await {
                Ok(out) => h.connectors = Some(parse_mcp_list(&out)),
                Err(e) => h.note = Some(format!("connectors not checked: `claude mcp list` failed: {e}")),
            }
        }
        "omp" => {
            // the key of the default model's provider (Settings, else the console's environment)
            let state_dir = dir.parent().map(Path::to_path_buf).unwrap_or_else(|| dir.clone());
            omp_key_health(&mut h, &crate::engines::omp_config::OmpConfig::load(&state_dir), |n| std::env::var(n).ok());
            match run(&bin, &["--version"], &dir, engine, Duration::from_secs(30)).await {
                Ok(out) => {
                    let v = out.trim().to_string();
                    h.note = Some(match h.note.take() {
                        Some(n) => format!("{v}; {n}"),
                        None => v,
                    });
                }
                Err(e) => h.error = Some(format!("`omp --version` failed: {e}")),
            }
        }
        "codex" => {
            let (ok, text) = run_all(&bin, &["login", "status"], &dir, engine, Duration::from_secs(30)).await;
            parse_codex_login(&mut h, ok, &text);
            if h.logged_in == Some(true) {
                if let Some((email, plan)) = crate::engines::codex::account_info(&bin, &dir).await {
                    h.account = email;
                    h.plan = plan;
                }
            }
        }
        _ => {
            h.note = Some("the grok CLI does not report its login state or connector health; sessions show errors if a sign-in is needed".into());
        }
    }
    h
}

/// `codex login status`: "Logged in using ChatGPT" or "Not logged in" (on stdout or stderr).
/// Only the sign-in method is kept, never the rest of the line (it can show a masked key).
pub fn parse_codex_login(h: &mut EngineHealth, ok: bool, text: &str) {
    let t = text.trim();
    let l = t.to_ascii_lowercase();
    if l.contains("not logged in") {
        h.logged_in = Some(false);
    } else if l.contains("logged in") {
        h.logged_in = Some(true);
        h.method = Some(if l.contains("chatgpt") { "ChatGPT".into() } else if l.contains("api key") { "API key".into() } else { "signed in".into() });
    } else if !ok {
        h.error = Some(format!("`codex login status` failed: {}", t.lines().next().unwrap_or("").chars().take(200).collect::<String>()));
    }
}

/// Like `run`, but keeps the exit status and both streams (codex prints its status on stderr).
async fn run_all(bin: &str, args: &[&str], dir: &Path, engine: &str, timeout: Duration) -> (bool, String) {
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    crate::engines::scrub_env(&mut cmd, engine);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(out)) => (out.status.success(), format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))),
        Ok(Err(e)) => (false, e.to_string()),
        Err(_) => (false, format!("timed out after {}s", timeout.as_secs())),
    }
}

/// omp has no login of its own here: "signed in" means the default model's provider has a key.
fn omp_key_health(h: &mut EngineHealth, cfg: &crate::engines::omp_config::OmpConfig, env: impl Fn(&str) -> Option<String>) {
    let model = cfg.default_model();
    match cfg.resolve(&model).provider {
        Some(p) if p.needs_key() => {
            let label = if p.label.is_empty() { p.id.clone() } else { p.label.clone() };
            match cfg.key(&p, env) {
                Some((_, src)) => {
                    h.logged_in = Some(true);
                    h.account = Some(label);
                    h.method = Some(if src == "settings" { "key from Settings".into() } else { format!("key from {}", p.key_env.clone().unwrap_or_default()) });
                }
                None => {
                    h.logged_in = Some(false);
                    h.method = p.key_env.clone();
                    h.note = Some(format!("{label} needs a key for {model}"));
                }
            }
        }
        Some(p) if p.kind == crate::engines::omp_config::ProviderKind::Openai => {
            h.logged_in = Some(true);
            h.account = Some(if p.label.is_empty() { p.id.clone() } else { p.label.clone() });
            h.method = Some("no key needed".into());
        }
        _ => h.note = Some(format!("{model} uses omp's own provider setup")),
    }
}

async fn run(bin: &str, args: &[&str], dir: &Path, engine: &str, timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    cmd.env_remove("CLAUDECODE").env_remove("CLAUDE_CODE_ENTRYPOINT");
    // the same credentials the sessions use (ENGINE_ENV_UNSET)
    crate::engines::scrub_env(&mut cmd, engine);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(timeout, cmd.output()).await.map_err(|_| format!("timed out after {}s", timeout.as_secs()))?.map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{} {}", out.status, err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omp_key() {
        let cfg = crate::engines::omp_config::OmpConfig::default();
        let mut h = EngineHealth { engine: "omp".into(), ..Default::default() };
        omp_key_health(&mut h, &cfg, |_| None);
        assert_eq!(h.logged_in, Some(false));
        let p = h.problems(1000);
        assert!(p.len() == 1 && p[0].contains("Settings > Engines") && p[0].contains("AI_GATEWAY_API_KEY"), "{p:?}");
        let mut h = EngineHealth { engine: "omp".into(), ..Default::default() };
        omp_key_health(&mut h, &cfg, |n| (n == "AI_GATEWAY_API_KEY").then(|| "k".into()));
        assert_eq!((h.logged_in, h.method.as_deref()), (Some(true), Some("key from AI_GATEWAY_API_KEY")));
        assert!(h.problems(1000).is_empty());
    }

    #[test]
    fn claude_auth() {
        let mut h = EngineHealth { engine: "claude".into(), ..Default::default() };
        parse_claude_auth(&mut h, r#"{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "me@example.com", "orgName": "Me", "subscriptionType": "max", "configDirectory": "C:/x"}"#).unwrap();
        assert_eq!((h.logged_in, h.account.as_deref(), h.plan.as_deref(), h.method.as_deref()), (Some(true), Some("me@example.com (Me)"), Some("max"), Some("claude.ai")));
        assert_eq!(h.expires, None);
        assert!(h.problems(1000).is_empty());
        // an expiry, wherever it is reported and in whichever unit
        parse_claude_auth(&mut h, r#"{"loggedIn": true, "oauth": {"expiresAt": 1800000000}}"#).unwrap();
        assert_eq!(h.expires, Some(1_800_000_000_000));
        parse_claude_auth(&mut h, r#"{"loggedIn": true, "tokenExpiry": "2026-12-09T00:00:00Z"}"#).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-07T00:00:00Z").unwrap().timestamp_millis() as u64;
        assert_eq!(h.problems(now), vec!["the Claude Code login expires in 2 days: sign in again before then"]);
        parse_claude_auth(&mut h, r#"{"loggedIn": false}"#).unwrap();
        assert_eq!(h.problems(now), vec!["Claude Code is not signed in: run `claude auth login`"]);
        assert!(parse_claude_auth(&mut h, "Logged in as x").is_err());
    }

    #[test]
    fn mcp_list() {
        let out = "Checking MCP server health…\n\nlinear: https://mcp.linear.app/sse?token=SECRET (SSE) - ! Needs authentication\nfiles: npx -y @x/files --key=abc - ✔ Connected\nbroken: node srv.js - ✗ Failed to connect\nproj: npx y - ⏸ Pending approval\n";
        let c = parse_mcp_list(out);
        let got: Vec<(&str, &str)> = c.iter().map(|c| (c.name.as_str(), c.state.as_str())).collect();
        assert_eq!(got, [("linear", "needs_auth"), ("files", "ok"), ("broken", "failed"), ("proj", "pending")]);
        assert_eq!(c[0].status, "Needs authentication");
        let all = serde_json::to_string(&c).unwrap();
        assert!(!all.contains("SECRET") && !all.contains("abc") && !all.contains("npx"), "only names and states: {all}");
        let h = EngineHealth { engine: "claude".into(), logged_in: Some(true), connectors: Some(c), ..Default::default() };
        let p = h.problems(0);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].contains("\"linear\" needs a sign-in") && p[1].contains("\"broken\" cannot connect"));
    }
}
