//! Configuration from environment variables (same names as the Bun server).
use std::env;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub state_dir: PathBuf,
    pub static_dir: PathBuf,
    pub idle_minutes: u64,
    pub history_page: usize,
    pub default_cwd: String,
    /// Where brand-new projects get their own folder (PROJECTS_DIR; default: the parent of AGENT_CWD).
    pub projects_dir: PathBuf,
    pub claude_bin: Option<String>,
    pub agy_bin: Option<String>,
    pub grok_bin: Option<String>,
    /// The omp CLI (OMP_BIN; default: %LOCALAPPDATA%\omp\omp.exe, ~/.bun/bin, PATH).
    pub omp_bin: Option<String>,
    /// The Codex CLI (CODEX_BIN; default: ~/.bun/bin, PATH).
    pub codex_bin: Option<String>,
    pub engines: Vec<String>,
    pub mock_step_ms: u64,
    /// Length of a routine watch "minute" (tests shorten it).
    pub watch_minute_ms: u64,
    pub mcp_max_agents: usize,
    pub mcp_max_depth: usize,
    /// Compact an agent's working context after a turn that ends at or above this share of its window (CONTEXT_COMPACT_PCT, default 75).
    pub compact_pct: u64,
    /// At or above this share, messages sent while a compaction runs wait for it (CONTEXT_HARD_PCT, default 90).
    pub hard_pct: u64,
    /// Model for compaction summaries (COMPACT_MODEL; default: haiku for Claude, the agent's own model otherwise).
    pub compact_model: Option<String>,
    /// How long a summary call may take before the mechanical summary is used (COMPACT_TIMEOUT_SECS, default 120).
    pub compact_timeout_secs: u64,
    /// Web server: address of a running engine host (default: state/host.addr, else spawn one).
    pub host_addr: Option<String>,
    /// Engine host: port of its loopback link (0 picks a free one; the web server reads state/host.addr).
    pub host_port: u16,
    pub host_bin: Option<String>,
    /// Engine host: exit after this many seconds without any web server attached (0 = never).
    pub host_idle_exit_secs: u64,
    /// Web server: push reload hints to browsers when files in static/ change.
    pub watch_static: bool,
    /// A routine run whose approval card waits this long is stopped and marked failed
    /// (ROUTINE_CARD_TIMEOUT_MINUTES, default 10; 0 waits for the user). A routine can set
    /// its own (`card_timeout_minutes`).
    pub routine_card_timeout_mins: f64,
    /// Check engine logins and connectors on start and this often (HEALTH_CHECK_MINUTES,
    /// default 60; 0 turns the checks off).
    pub health_check_mins: u64,
    /// The GitHub CLI used for draft-PR close-outs (GH_BIN, default `gh`).
    pub gh_bin: String,
    /// How often tasks in review are checked against their PR on GitHub (PR_POLL_SECS, default 300).
    pub pr_poll_secs: u64,
    /// Self-update: the GitHub repo releases come from (UPDATE_REPO), another base URL or a
    /// local release folder instead (UPDATE_BASE_URL, for tests), how long a restarted
    /// console has to pass its health check (UPDATE_HEALTH_SECS, default 90), and how long a
    /// downloaded update waits for agents to finish their turns (UPDATE_MAX_WAIT_MINS, default 180).
    pub update_repo: String,
    pub update_base: Option<String>,
    pub update_health_secs: u64,
    pub update_max_wait_mins: u64,
    /// How often the auto-archive pass looks for finished children (AUTO_ARCHIVE_TICK_SECS, default 60).
    pub auto_archive_tick_secs: u64,
}

impl Config {
    pub fn from_env() -> Config {
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let state_dir = env::var("STATE_DIR").map(PathBuf::from).unwrap_or_else(|_| cwd.join("state"));
        let static_dir = env::var("STATIC_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_static_dir(&cwd));
        let engines: Vec<String> = env::var("ENGINES")
            .unwrap_or_else(|_| "claude,codex,grok,omp,mock".into())
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Config {
            host: env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(4810),
            state_dir: absolutize(&cwd, state_dir),
            static_dir: absolutize(&cwd, static_dir),
            idle_minutes: env::var("IDLE_MINUTES").ok().and_then(|p| p.parse().ok()).unwrap_or(15),
            history_page: env::var("HISTORY_PAGE").ok().and_then(|p| p.parse().ok()).unwrap_or(400),
            default_cwd: env::var("AGENT_CWD").unwrap_or_else(|_| cwd.to_string_lossy().to_string()),
            projects_dir: projects_default(&cwd, env::var("PROJECTS_DIR").ok(), env::var("AGENT_CWD").ok()),
            claude_bin: env::var("CLAUDE_BIN").ok().filter(|s| !s.is_empty()),
            agy_bin: env::var("AGY_BIN").ok().filter(|s| !s.trim().is_empty()),
            grok_bin: env::var("GROK_BIN").ok().filter(|s| !s.is_empty()),
            omp_bin: env::var("OMP_BIN").ok().filter(|s| !s.is_empty()),
            codex_bin: env::var("CODEX_BIN").ok().filter(|s| !s.is_empty()),
            engines,
            watch_minute_ms: env::var("ROUTINE_WATCH_MINUTE_MS").ok().and_then(|p| p.parse().ok()).unwrap_or(60_000),
            mock_step_ms: env::var("MOCK_STEP_MS").ok().and_then(|p| p.parse().ok()).unwrap_or(25),
            mcp_max_agents: env::var("MCP_MAX_AGENTS").ok().and_then(|p| p.parse().ok()).unwrap_or(usize::MAX),
            mcp_max_depth: env::var("MCP_MAX_DEPTH").ok().and_then(|p| p.parse().ok()).unwrap_or(usize::MAX),
            compact_pct: env::var("CONTEXT_COMPACT_PCT").ok().and_then(|p| p.parse().ok()).filter(|p: &u64| (1..=100).contains(p)).unwrap_or(75),
            hard_pct: env::var("CONTEXT_HARD_PCT").ok().and_then(|p| p.parse().ok()).filter(|p: &u64| (1..=100).contains(p)).unwrap_or(90),
            compact_model: env::var("COMPACT_MODEL").ok().filter(|s| !s.is_empty()),
            compact_timeout_secs: env::var("COMPACT_TIMEOUT_SECS").ok().and_then(|p| p.parse().ok()).filter(|p: &u64| *p > 0).unwrap_or(120),
            host_addr: env::var("HOST_ADDR").ok().filter(|s| !s.is_empty()),
            host_port: env::var("HOST_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(4811),
            host_bin: env::var("HOST_BIN").ok().filter(|s| !s.is_empty()),
            host_idle_exit_secs: env::var("HOST_IDLE_EXIT_SECS").ok().and_then(|p| p.parse().ok()).unwrap_or(0),
            watch_static: env::var("WATCH_STATIC").map(|v| v != "0" && v != "false").unwrap_or(true),
            health_check_mins: env::var("HEALTH_CHECK_MINUTES").ok().and_then(|p| p.parse().ok()).unwrap_or(60),
            routine_card_timeout_mins: env::var("ROUTINE_CARD_TIMEOUT_MINUTES").ok().and_then(|p| p.parse().ok()).filter(|m: &f64| *m >= 0.0).unwrap_or(10.0),
            auto_archive_tick_secs: env::var("AUTO_ARCHIVE_TICK_SECS").ok().and_then(|p| p.parse().ok()).filter(|p: &u64| *p > 0).unwrap_or(60),
            update_repo: env::var("UPDATE_REPO").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| crate::updater::DEFAULT_REPO.into()),
            update_base: env::var("UPDATE_BASE_URL").ok().filter(|s| !s.is_empty()),
            update_health_secs: env::var("UPDATE_HEALTH_SECS").ok().and_then(|p| p.parse().ok()).filter(|p: &u64| *p > 0).unwrap_or(90),
            update_max_wait_mins: env::var("UPDATE_MAX_WAIT_MINS").ok().and_then(|p| p.parse().ok()).unwrap_or(180),
            pr_poll_secs: env::var("PR_POLL_SECS").ok().and_then(|p| p.parse().ok()).filter(|p: &u64| *p > 0).unwrap_or(300),
            gh_bin: env::var("GH_BIN").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "gh".into()),
        }
    }
}

fn projects_default(cwd: &PathBuf, configured: Option<String>, agent_cwd: Option<String>) -> PathBuf {
    if let Some(folder) = configured.filter(|s| !s.trim().is_empty()) {
        return absolutize(cwd, folder.into());
    }
    let base = agent_cwd.map(|s| absolutize(cwd, s.into())).unwrap_or_else(|| cwd.clone());
    base.parent().map(PathBuf::from).unwrap_or(base)
}

#[test]
fn projects_fallback() {
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(projects_default(&cwd, Some("configured".into()), None), cwd.join("configured"));
    assert_eq!(projects_default(&cwd, None, Some("projects/demo".into())), cwd.join("projects"));
    assert_eq!(projects_default(&cwd, None, None), cwd.parent().unwrap_or(&cwd));
}

fn absolutize(cwd: &PathBuf, p: PathBuf) -> PathBuf {
    if p.is_absolute() {
        p
    } else {
        cwd.join(p)
    }
}

/// `static/` next to the executable's source tree: the repo root when run with
/// `cargo run`, or next to the binary when deployed.
fn default_static_dir(cwd: &PathBuf) -> PathBuf {
    let in_cwd = cwd.join("static");
    if in_cwd.is_dir() {
        return in_cwd;
    }
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors().skip(1) {
            let c = anc.join("static");
            if c.join("index.html").is_file() {
                return c;
            }
        }
    }
    in_cwd
}
