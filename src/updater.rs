//! Update channels and self-update.
//!
//! Releases are built by `.github/workflows/release.yml` in the public repo: a rolling
//! `nightly` prerelease on every push to the `nightly` branch, and a normal release for each
//! `v*` tag (stable). Each release carries `manifest.json` (the build: version, commit,
//! channel, commit date; the changes since the previous release; one archive per platform
//! with its sha256) and the archives (`agent-console-<target>.tar.gz`: both binaries,
//! `static/` and `version.json`).
//!
//! Updating, from the engine host (agents/updates.rs decides when):
//! 1. `check`: the channel's manifest; newer means a different commit with a later commit date.
//! 2. `stage`: download this platform's archive, verify its sha256, unpack it under
//!    `state/updates/staged/`. No archive for this platform: `source_build` builds the
//!    channel's branch (or latest tag) in a clone of its own under `state/updates/src`.
//! 3. `start_apply`: a copy of the running server binary is started detached with
//!    `--apply-update <plan>`. It stops the console (POST /admin/shutdown), moves the old
//!    files to `state/updates/backup/`, installs the new ones, starts the server again and
//!    health-checks it (it must report the new commit and reach its engine host). On failure
//!    it puts the old files back and starts them. The outcome goes to `state/updates/last.json`,
//!    which the next host reads to post a card in the main chat.
//!
//! The state folder is never touched by an update (only its `updates/` subfolder).
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DEFAULT_REPO: &str = "shannonarcher/agent-console";
pub const CHANNELS: [&str; 2] = ["stable", "nightly"];

#[cfg(windows)]
const EXE: &str = ".exe";
#[cfg(not(windows))]
const EXE: &str = "";

pub fn server_exe() -> String {
    format!("agent-console{EXE}")
}
pub fn host_exe() -> String {
    format!("agent-console-host{EXE}")
}

/// What a build is.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Build {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub commit: String,
    /// stable, nightly or dev (a local build)
    #[serde(default)]
    pub channel: String,
    /// The commit's date, unix seconds.
    #[serde(default)]
    pub date: u64,
}

impl Build {
    /// "nightly 2026-12-08 (abc1234)", "v0.2.0 (abc1234)".
    pub fn label(&self) -> String {
        let day = chrono::DateTime::from_timestamp(self.date as i64, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
        match self.channel.as_str() {
            "stable" => format!("v{} ({})", self.version.trim_start_matches('v'), self.commit),
            c => format!("{} {} ({})", if c.is_empty() { "dev" } else { c }, day, self.commit),
        }
    }
}

/// The build compiled into this binary (build.rs).
pub fn compiled() -> Build {
    Build { version: env!("CARGO_PKG_VERSION").into(), commit: env!("AC_COMMIT").into(), channel: env!("AC_CHANNEL").into(), date: env!("AC_DATE").parse().unwrap_or(0) }
}

/// The running build: `version.json` next to the executable (written by a release or an
/// update) wins over what was compiled in.
pub fn current() -> Build {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    exe_dir.and_then(|d| std::fs::read_to_string(d.join("version.json")).ok()).and_then(|t| serde_json::from_str::<Build>(&t).ok()).filter(|b| !b.commit.is_empty()).unwrap_or_else(compiled)
}

/// This platform's archive name in a release.
pub fn target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        _ => "linux-x86_64",
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Asset {
    pub name: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Manifest {
    #[serde(flatten)]
    pub build: Build,
    /// Commit subjects since the previous release of this channel, newest first.
    #[serde(default)]
    pub changes: Vec<String>,
    #[serde(default)]
    pub assets: HashMap<String, Asset>,
}

/// Newer: another commit, committed later. (A dev build newer than the channel stays put.)
pub fn is_newer(cur: &Build, cand: &Build) -> bool {
    !cand.commit.is_empty() && !cur.commit.starts_with(&cand.commit) && !cand.commit.starts_with(&cur.commit) && cand.date > cur.date
}

/// Where releases come from: GitHub, or (UPDATE_BASE_URL) another URL or a local folder
/// laid out as `<base>/<channel>/<file>`.
#[derive(Clone, Debug)]
pub enum Source {
    Github(String),
    Url(String),
    Dir(PathBuf),
}

impl Source {
    pub fn new(repo: &str, base: Option<&str>) -> Source {
        match base.map(str::trim).filter(|b| !b.is_empty()) {
            Some(b) if b.starts_with("http://") || b.starts_with("https://") => Source::Url(b.trim_end_matches('/').to_string()),
            Some(b) => Source::Dir(PathBuf::from(b)),
            None => Source::Github(repo.to_string()),
        }
    }

    pub fn url(&self, channel: &str, file: &str) -> String {
        match self {
            Source::Github(r) if channel == "stable" => format!("https://github.com/{r}/releases/latest/download/{file}"),
            Source::Github(r) => format!("https://github.com/{r}/releases/download/{channel}/{file}"),
            Source::Url(b) => format!("{b}/{channel}/{file}"),
            Source::Dir(d) => d.join(channel).join(file).display().to_string(),
        }
    }

    /// The git URL to build from when no archive fits (GitHub only).
    pub fn git_url(&self) -> Option<String> {
        match self {
            Source::Github(r) => Some(format!("https://github.com/{r}.git")),
            _ => None,
        }
    }

    /// A release file; None when the release or file does not exist.
    pub fn fetch(&self, channel: &str, file: &str, to: &Path) -> Result<Option<()>, String> {
        if let Source::Dir(_) = self {
            let p = PathBuf::from(self.url(channel, file));
            if !p.is_file() {
                return Ok(None);
            }
            std::fs::copy(&p, to).map_err(|e| format!("could not copy {}: {e}", p.display()))?;
            return Ok(Some(()));
        }
        let url = self.url(channel, file);
        let mut c = Command::new("curl");
        c.args(["-sSL", "--max-time", "900", "--retry", "2", "-o"]).arg(to).args(["-w", "%{http_code}", &url]);
        let (ok, out) = run(c, Duration::from_secs(960))?;
        let code = out.lines().last().unwrap_or("").trim().to_string();
        match code.as_str() {
            "200" => Ok(Some(())),
            "404" => Ok(None),
            _ if !ok => Err(format!("download of {url} failed: {}", out.trim())),
            c => Err(format!("download of {url} answered HTTP {c}")),
        }
    }
}

/// A release's manifest for `channel` (None: no release yet).
pub fn check(src: &Source, channel: &str, work: &Path) -> Result<Option<Manifest>, String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let p = work.join(format!("manifest-{channel}.json"));
    let _ = std::fs::remove_file(&p);
    if src.fetch(channel, "manifest.json", &p)?.is_none() {
        return Ok(None);
    }
    let t = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let m: Manifest = serde_json::from_str(&t).map_err(|e| format!("the {channel} manifest is not valid: {e}"))?;
    Ok(Some(m))
}

pub fn sha256_file(p: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Downloads and unpacks this platform's archive (checksum verified). Err when the release
/// has no archive for this platform: the caller builds from source instead.
pub fn stage(src: &Source, m: &Manifest, updates: &Path) -> Result<PathBuf, String> {
    if m.build.commit.is_empty() || !m.build.commit.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("invalid release commit".into());
    }
    let asset = m.assets.get(target()).ok_or_else(|| format!("no archive for {}", target()))?;
    if asset.name.contains(['/', '\\']) || asset.name.contains("..") {
        return Err("the manifest names an archive outside the release".into());
    }
    let dl = updates.join("download");
    std::fs::create_dir_all(&dl).map_err(|e| e.to_string())?;
    let file = dl.join(&asset.name);
    let channel = if m.build.channel.is_empty() { "nightly" } else { m.build.channel.as_str() };
    if src.fetch(channel, &asset.name, &file)?.is_none() {
        return Err(format!("{} is listed in the manifest but missing from the release", asset.name));
    }
    let sum = sha256_file(&file)?;
    if !sum.eq_ignore_ascii_case(asset.sha256.trim()) {
        let _ = std::fs::remove_file(&file);
        return Err(format!("checksum mismatch for {} (expected {}, got {sum}); nothing was installed", asset.name, asset.sha256));
    }
    let dir = updates.join("staged").join(&m.build.commit);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut c = Command::new("tar");
    c.arg("-xf").arg(&file).arg("-C").arg(&dir);
    let (ok, out) = run(c, Duration::from_secs(300))?;
    if !ok {
        return Err(format!("could not unpack {}: {}", asset.name, out.trim()));
    }
    finish_staged(&dir, &m.build)?;
    Ok(dir)
}

/// A staged folder has both binaries and a version.json naming the build.
fn finish_staged(dir: &Path, b: &Build) -> Result<(), String> {
    for f in [server_exe(), host_exe()] {
        if !dir.join(&f).is_file() {
            return Err(format!("the new build has no {f}"));
        }
    }
    std::fs::write(dir.join("version.json"), serde_json::to_string_pretty(b).unwrap_or_default()).map_err(|e| e.to_string())
}

/// The ref a channel builds from in a source checkout: the latest v* tag (stable), else the
/// branch (nightly; stable falls back to main).
fn source_ref(clone: &Path, channel: &str) -> String {
    if channel == "stable" {
        if let Ok(t) = git(clone, &["tag", "-l", "v*", "--sort=-v:refname"]) {
            if let Some(first) = t.lines().next().filter(|l| !l.trim().is_empty()) {
                return first.trim().to_string();
            }
        }
        return "origin/main".into();
    }
    format!("origin/{channel}")
}

/// The channel's newest source in our own clone (cloned or fetched under `updates/src`).
pub fn source_check(git_url: &str, channel: &str, updates: &Path, cur: &Build) -> Result<Option<(Build, Vec<String>)>, String> {
    let clone = updates.join("src");
    if !clone.join(".git").exists() {
        std::fs::create_dir_all(updates).map_err(|e| e.to_string())?;
        let mut c = Command::new("git");
        c.args(["clone", "--quiet", git_url]).arg(&clone).env("GIT_TERMINAL_PROMPT", "0");
        let (ok, out) = run(c, Duration::from_secs(600))?;
        if !ok {
            return Err(format!("git clone {git_url} failed: {}", out.trim()));
        }
    } else {
        git(&clone, &["fetch", "--quiet", "--tags", "--prune", "--force", "origin"])?;
    }
    let r = source_ref(&clone, channel);
    let commit = git(&clone, &["rev-parse", "--short=7", &r]).map_err(|_| format!("the {channel} channel has no {r} to build"))?;
    let date: u64 = git(&clone, &["log", "-1", "--format=%ct", &r])?.parse().unwrap_or(0);
    let version = git(&clone, &["show", &format!("{r}:Cargo.toml")]).ok().and_then(|t| t.lines().find_map(|l| l.strip_prefix("version = ").map(|v| v.trim_matches('"').to_string()))).unwrap_or_default();
    let b = Build { version, commit, channel: channel.into(), date };
    if !is_newer(cur, &b) {
        return Ok(None);
    }
    let range = if git(&clone, &["cat-file", "-e", &format!("{}^{{commit}}", cur.commit)]).is_ok() { format!("{}..{r}", cur.commit) } else { r.clone() };
    let changes = git(&clone, &["log", "--format=%s", "-n", "30", &range]).unwrap_or_default().lines().map(String::from).collect();
    Ok(Some((b, changes)))
}

/// Builds `b` from our clone: bun install + bun run build (the frontend), cargo build --release.
pub fn source_build(updates: &Path, b: &Build) -> Result<PathBuf, String> {
    let clone = updates.join("src");
    git(&clone, &["checkout", "--quiet", "--force", "--detach", &b.commit])?;
    for (prog, args, secs) in [("bun", vec!["install", "--frozen-lockfile"], 600), ("bun", vec!["run", "build"], 600), ("cargo", vec!["build", "--release"], 3600)] {
        let mut c = Command::new(prog);
        c.args(&args).current_dir(&clone).env("AC_CHANNEL", &b.channel).env("AC_COMMIT", &b.commit).env("AC_DATE", b.date.to_string());
        let (ok, out) = run(c, Duration::from_secs(secs)).map_err(|e| format!("{prog} {}: {e}", args.join(" ")))?;
        if !ok {
            return Err(format!("{prog} {} failed: {}", args.join(" "), crate::closeout::tail(&out, 8, 800)));
        }
    }
    let dir = updates.join("staged").join(&b.commit);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for f in [server_exe(), host_exe()] {
        std::fs::copy(clone.join("target/release").join(&f), dir.join(&f)).map_err(|e| format!("could not stage {f}: {e}"))?;
    }
    copy_dir(&clone.join("static"), &dir.join("static"))?;
    finish_staged(&dir, b)?;
    Ok(dir)
}

// ---------------------------------------------------------------------------------------
// Applying: a detached copy of the server binary, run as `agent-console --apply-update <plan>`.

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Plan {
    pub install_dir: PathBuf,
    pub state_dir: PathBuf,
    pub host_pid: u32,
    /// None restarts the current installation in place.
    pub staged_dir: Option<PathBuf>,
    pub backup_dir: PathBuf,
    /// The frontend folder to replace, when it lives in the install folder.
    pub static_dir: Option<PathBuf>,
    pub port: u16,
    pub cwd: PathBuf,
    pub log: PathBuf,
    pub result: PathBuf,
    pub from: Build,
    pub to: Build,
    pub changes: Vec<String>,
    pub health_secs: u64,
    /// "artifact", "source" or "restart"
    pub how: String,
}

/// What `last.json` says after an attempt.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Outcome {
    /// updated, restarted, rolled_back or failed (rolled back but the old build did not come up either)
    pub state: String,
    pub from: Build,
    pub to: Build,
    pub changes: Vec<String>,
    pub message: String,
    pub at: u64,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub reported: bool,
}

/// Starts the applier and returns; the applier then stops this console.
pub fn start_apply(plan: &Plan, updates: &Path) -> Result<(), String> {
    std::fs::create_dir_all(updates).map_err(|e| e.to_string())?;
    let plan_path = updates.join("plan.json");
    let _ = std::fs::remove_file(updates.join("ready.json"));
    std::fs::write(&plan_path, serde_json::to_string_pretty(plan).unwrap_or_default()).map_err(|e| e.to_string())?;
    // the applier is the running server binary (known to work), copied out of the install
    // folder so the folder can be swapped under it
    let applier = updates.join(format!("applier{EXE}"));
    let _ = std::fs::remove_file(&applier);
    std::fs::copy(plan.install_dir.join(server_exe()), &applier).map_err(|e| format!("could not prepare the updater: {e}"))?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(updates.join("apply.log")).map_err(|e| e.to_string())?;
    let mut c = Command::new(&applier);
    c.arg("--apply-update").arg(&plan_path).current_dir(&plan.cwd).stdin(Stdio::null()).stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log);
    detach(&mut c);
    c.spawn().map_err(|e| format!("could not start the updater: {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn detach(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    c.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}
#[cfg(not(windows))]
fn detach(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    c.process_group(0);
}

fn log(msg: &str) {
    println!("[{}] {msg}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    let _ = std::io::stdout().flush();
}

/// `agent-console --apply-update <plan.json>`.
pub fn apply_main(plan_path: &str) -> i32 {
    let plan: Plan = match std::fs::read_to_string(plan_path).ok().and_then(|t| serde_json::from_str(&t).ok()) {
        Some(p) => p,
        None => {
            log(&format!("no readable plan at {plan_path}"));
            return 2;
        }
    };
    log(&format!("{}: {} -> {}", plan.how, plan.from.label(), plan.to.label()));
    let o = apply(&plan);
    log(&format!("{}: {}", o.state, o.message));
    let _ = std::fs::write(&plan.result, serde_json::to_string_pretty(&o).unwrap_or_default());
    if matches!(o.state.as_str(), "updated" | "restarted") {
        0
    } else {
        1
    }
}

fn outcome(plan: &Plan, state: &str, message: String) -> Outcome {
    Outcome { state: state.into(), from: plan.from.clone(), to: plan.to.clone(), changes: plan.changes.clone(), message, at: crate::protocol::now_ms(), how: plan.how.clone(), reported: false }
}

/// The swap with its rollback.
pub fn apply(plan: &Plan) -> Outcome {
    // Only this host's own loopback server can be stopped for this plan.
    let owner = std::fs::read_to_string(plan.state_dir.join("host.addr")).unwrap_or_default();
    let addr = owner.lines().next().unwrap_or_default();
    if owner.lines().nth(1).and_then(|v| v.parse::<u32>().ok()) != Some(plan.host_pid)
        || !health(plan.port).is_some_and(|h| h["host"] == addr && h["host_connected"] == true) {
        return outcome(plan, "failed", "The web server and host do not match the installation".into());
    }
    stop_console(plan.port);
    if plan.state_dir.join("host.addr").exists() || health(plan.port).is_some() {
        return outcome(plan, "failed", "Both services must stop before restarting".into());
    }
    let snapshot = if plan.staged_dir.is_some() { "state-backup" } else { "restart-state-backup" };
    if let Err(e) = backup_state(&plan.state_dir, snapshot) {
        start_server(plan);
        let up = healthy(plan, &plan.from.commit);
        return outcome(plan, if up && plan.staged_dir.is_some() { "rolled_back" } else { "failed" }, format!("State backup failed: {e}"));
    }
    // An in-place restart must never move files or restore a previous upgrade.
    let Some(staged) = &plan.staged_dir else {
        if start_server(plan) && healthy(plan, &plan.from.commit) {
            return outcome(plan, "restarted", format!("{} restarted", plan.from.label()));
        }
        return outcome(plan, "failed", "Restart health check failed. Check web.log and start the console manually if needed.".into());
    };
    if let Err(e) = backup(plan, staged) {
        // backup() restores only files moved during this attempt.
        start_server(plan);
        let up = healthy(plan, &plan.from.commit);
        return outcome(plan, if up { "rolled_back" } else { "failed" }, format!("could not move the old files aside: {e}"));
    }
    if let Err(e) = install(plan, staged) {
        restore(plan);
        start_server(plan);
        let up = healthy(plan, &plan.from.commit);
        return outcome(plan, if up { "rolled_back" } else { "failed" }, format!("could not install the new build: {e}"));
    }
    log("new build installed; starting it");
    let started = start_server(plan);
    if started && healthy(plan, &plan.to.commit) {
        return outcome(plan, "updated", format!("{} is running", plan.to.label()));
    }
    log("the new build did not pass its health check; rolling back");
    stop_console(plan.port);
    restore(plan);
    start_server(plan);
    if healthy(plan, &plan.from.commit) {
        outcome(plan, "rolled_back", format!("{} did not pass its health check within {}s, so {} was put back", plan.to.label(), plan.health_secs, plan.from.label()))
    } else {
        outcome(plan, "failed", format!("{} did not start, and neither did {} after the rollback; start the console by hand", plan.to.label(), plan.from.label()))
    }
}

/// The install folder's files an update replaces.
fn files() -> Vec<String> {
    vec![server_exe(), host_exe(), "version.json".into()]
}

/// Retries a rename while the file is still locked by a process that is exiting.
fn rename_retry(from: &Path, to: &Path) -> Result<(), String> {
    let t = Instant::now();
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if t.elapsed() > Duration::from_secs(60) => return Err(format!("{}: {e}", from.display())),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

fn backup(plan: &Plan, staged: &Path) -> Result<(), String> {
    if plan.backup_dir.exists() {
        std::fs::remove_dir_all(&plan.backup_dir).map_err(|e|e.to_string())?;
    }
    std::fs::create_dir_all(&plan.backup_dir).map_err(|e| e.to_string())?;
    if !plan.install_dir.join("version.json").exists() {
        std::fs::write(plan.backup_dir.join("no-version"), "").map_err(|e| e.to_string())?;
    }
    let result = move_installation(plan, staged);
    if result.is_err() { restore(plan); }
    result
}

fn move_installation(plan: &Plan, staged: &Path) -> Result<(), String> {
    for f in files() {
        let p = plan.install_dir.join(&f);
        if p.exists() {
            rename_retry(&p, &plan.backup_dir.join(&f))?;
        }
    }
    if let Some(s) = &plan.static_dir {
        if s.exists() && staged.join("static").is_dir() {
            rename_retry(s, &plan.backup_dir.join("static"))?;
        }
    }
    Ok(())
}

fn install(plan: &Plan, staged: &Path) -> Result<(), String> {
    for f in files() {
        let from = staged.join(&f);
        if from.is_file() {
            std::fs::copy(&from, plan.install_dir.join(&f)).map_err(|e| format!("{f}: {e}"))?;
        }
    }
    if let Some(s) = &plan.static_dir {
        let from = staged.join("static");
        if from.is_dir() {
            copy_dir(&from, s)?;
        }
    }
    Ok(())
}

/// Puts the backed-up files back (whatever was installed in their place goes).
fn restore(plan: &Plan) {
    if plan.backup_dir.join("no-version").exists() {
        let _ = std::fs::remove_file(plan.install_dir.join("version.json"));
    }
    for f in files() {
        let b = plan.backup_dir.join(&f);
        if b.exists() {
            let p = plan.install_dir.join(&f);
            if p.exists() {
                let t = Instant::now();
                while std::fs::remove_file(&p).is_err() && t.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            let _ = rename_retry(&b, &p);
        }
    }
    if let Some(s) = &plan.static_dir {
        let b = plan.backup_dir.join("static");
        if b.is_dir() {
            let _ = std::fs::remove_dir_all(s);
            let _ = rename_retry(&b, s);
        }
    }
}

fn start_server(plan: &Plan) -> bool {
    let exe = plan.install_dir.join(server_exe());
    let Ok(log_f) = std::fs::OpenOptions::new().create(true).append(true).open(&plan.log) else { return false };
    let Ok(err_f) = log_f.try_clone() else { return false };
    let mut c = Command::new(&exe);
    // a random engine-host port: never the default one another console may own
    c.current_dir(&plan.cwd).env("PORT", plan.port.to_string()).env("HOST_PORT", "0").stdin(Stdio::null()).stdout(log_f).stderr(err_f);
    detach(&mut c);
    match c.spawn() {
        Ok(ch) => {
            log(&format!("started {} (pid {})", exe.display(), ch.id()));
            true
        }
        Err(e) => {
            log(&format!("could not start {}: {e}", exe.display()));
            false
        }
    }
}

/// One HTTP/1.1 request to the console on loopback.
pub fn local_http(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> Result<(u16, String), String> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let code = out.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("no HTTP answer")?;
    let body = out.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Ok((code, body))
}

/// Asks the console (web server and engine host) to stop, and waits until it is gone.
fn stop_console(port: u16) {
    let _ = local_http(port, "POST", "/admin/shutdown", &[("x-console-admin", "1"), ("x-console-scope", "all")]);
    let t = Instant::now();
    while local_http(port, "GET", "/healthz", &[]).is_ok() && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
    }
    // the engine host lets go of its files a moment after the web server
    std::thread::sleep(Duration::from_millis(1500));
}

/// Both the replacement web process and its attached host must identify the staged build.
fn healthy(plan: &Plan, commit: &str) -> bool {
    let t = Instant::now();
    let ready = plan.state_dir.join("updates/ready.json");
    while t.elapsed() < Duration::from_secs(plan.health_secs) {
        if let Some(b) = health(plan.port)
            && b["ok"] == true && b["host_connected"] == true && b["version"]["commit"] == commit
            && let Ok(bytes) = std::fs::read(&ready)
            && let Ok(host) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let Ok(owner) = std::fs::read_to_string(plan.state_dir.join("host.addr"))
            && owner.lines().next() == b["host"].as_str()
            && owner.lines().nth(1).and_then(|s|s.parse::<u64>().ok()) == host["pid"].as_u64()
            && host["commit"] == commit {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn health(port: u16) -> Option<serde_json::Value> {
    let (200, body) = local_http(port, "GET", "/healthz", &[]).ok()? else { return None };
    serde_json::from_str(&body[body.find('{')?..=body.rfind('}')?]).ok()
}

/// Cold snapshot of durable console state. Never recurse into the update
/// directory, follow links into projects, or publish a partial backup.
fn backup_state(state: &Path, name: &str) -> std::io::Result<()> {
    fn snapshot(src: &Path, dst: &Path, root: bool) -> std::io::Result<()> {
        std::fs::create_dir(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let name = entry.file_name();
            if root && matches!(name.to_str(), Some("updates" | "host.addr" | "web.log" | "host.log")) { continue; }
            let ty = entry.file_type()?;
            let to = dst.join(name);
            if ty.is_dir() {
                snapshot(&entry.path(), &to, false)?;
            } else if ty.is_file() {
                std::fs::copy(entry.path(), to)?;
            }
        }
        Ok(())
    }
    let dir = state.join("updates");
    let temp = tempfile::tempdir_in(&dir)?;
    let staged = temp.path().join("state");
    snapshot(state, &staged, true)?;
    let backup = dir.join(name);
    if backup.exists() { std::fs::rename(&backup, temp.path().join("previous"))?; }
    std::fs::rename(staged, backup)
}

// ---------------------------------------------------------------------------------------

fn run(mut c: Command, timeout: Duration) -> Result<(bool, String), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().map_err(|e| format!("could not start {:?}: {e}", c.get_program()))?;
    let mut so = ch.stdout.take().unwrap();
    let mut se = ch.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = so.read_to_string(&mut s);
        s
    });
    let t2 = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = se.read_to_string(&mut s);
        s
    });
    let t = Instant::now();
    let status = loop {
        if let Some(s) = ch.try_wait().map_err(|e| e.to_string())? {
            break Some(s);
        }
        if t.elapsed() > timeout {
            let _ = ch.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut out = t2.join().unwrap_or_default();
    out.push_str(&t1.join().unwrap_or_default());
    Ok((status.is_some_and(|s| s.success()), out))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    c.args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0");
    match run(c, Duration::from_secs(600))? {
        (true, out) => Ok(out.trim().to_string()),
        (false, out) => Err(format!("git {}: {}", args.join(" "), out.trim())),
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?.flatten() {
        let p = e.path();
        let dest = to.join(e.file_name());
        if p.is_dir() {
            copy_dir(&p, &dest)?;
        } else {
            std::fs::copy(&p, &dest).map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Settings and the daily schedule.

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    #[serde(default = "default_channel")]
    pub channel: String,
    #[serde(default = "yes")]
    pub auto: bool,
    /// Local time of the daily check, "HH:MM".
    #[serde(default = "default_time")]
    pub time: String,
}

fn default_channel() -> String {
    "stable".into()
}
fn yes() -> bool {
    true
}
fn default_time() -> String {
    "04:00".into()
}

impl Default for Settings {
    fn default() -> Self {
        Settings { channel: default_channel(), auto: true, time: default_time() }
    }
}

/// "HH:MM" -> minutes after midnight.
pub fn parse_time(t: &str) -> Option<u32> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// The daily check is due: past today's time, and not yet run today. `day` is today's date
/// ("2026-12-08"), `minute` the local minute of the day.
pub fn due(s: &Settings, last_day: &str, day: &str, minute: u32) -> bool {
    s.auto && last_day != day && parse_time(&s.time).is_some_and(|t| minute >= t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(commit: &str, date: u64) -> Build {
        Build { version: "0.1.0".into(), commit: commit.into(), channel: "nightly".into(), date }
    }

    #[test]
    fn newer_and_labels() {
        assert!(is_newer(&b("aaaaaaa", 100), &b("bbbbbbb", 200)));
        assert!(!is_newer(&b("aaaaaaa", 300), &b("bbbbbbb", 200)), "an older channel build never replaces a newer one");
        assert!(!is_newer(&b("aaaaaaa", 100), &b("aaaaaaa", 200)), "same commit");
        assert!(!is_newer(&b("aaaaaaa1234", 100), &b("aaaaaaa", 200)), "short and long sha");
        let n = Build { version: "0.1.0".into(), commit: "abc1234".into(), channel: "nightly".into(), date: 1_796_700_000 };
        assert!(n.label().starts_with("nightly 2026-") && n.label().ends_with("(abc1234)"), "{}", n.label());
        assert_eq!(Build { channel: "stable".into(), ..n.clone() }.label(), "v0.1.0 (abc1234)");
        assert!(!compiled().commit.is_empty(), "build.rs stamps the commit");
    }

    #[test]
    fn schedule() {
        let s = Settings::default();
        assert_eq!((s.channel.as_str(), s.auto, s.time.as_str()), ("stable", true, "04:00"));
        assert!(!due(&s, "", "2026-12-08", 3 * 60 + 59));
        assert!(due(&s, "2026-12-07", "2026-12-08", 4 * 60));
        assert!(!due(&s, "2026-12-08", "2026-12-08", 23 * 60), "once a day");
        assert!(!due(&Settings { auto: false, ..s.clone() }, "", "2026-12-08", 23 * 60));
        assert_eq!(parse_time("4:30"), Some(270));
        assert_eq!(parse_time("24:00"), None);
    }

    #[test]
    fn sources_and_staging() {
        assert_eq!(Source::new(DEFAULT_REPO, None).url("stable", "manifest.json"), "https://github.com/shannonarcher/agent-console/releases/latest/download/manifest.json");
        assert_eq!(Source::new(DEFAULT_REPO, None).url("nightly", "x.tar.gz"), "https://github.com/shannonarcher/agent-console/releases/download/nightly/x.tar.gz");
        assert_eq!(Source::new(DEFAULT_REPO, Some("https://example.com/r/")).url("nightly", "m.json"), "https://example.com/r/nightly/m.json");
        // a local release folder: manifest, archive with a good and a bad checksum
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("rel/nightly");
        let pkg = t.path().join("pkg");
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::create_dir_all(pkg.join("static")).unwrap();
        std::fs::write(pkg.join(server_exe()), "server").unwrap();
        std::fs::write(pkg.join(host_exe()), "host").unwrap();
        std::fs::write(pkg.join("static/index.html"), "<html>").unwrap();
        let name = format!("agent-console-{}.tar.gz", target());
        let st = Command::new("tar").arg("-czf").arg(rel.join(&name)).arg("-C").arg(&pkg).arg(".").status().unwrap();
        assert!(st.success());
        let sum = sha256_file(&rel.join(&name)).unwrap();
        let mut m = Manifest { build: b("feed123", 999), changes: vec!["Faster".into()], assets: HashMap::new() };
        m.assets.insert(target().into(), Asset { name: name.clone(), sha256: sum, size: 0 });
        std::fs::write(rel.join("manifest.json"), serde_json::to_string(&m).unwrap()).unwrap();
        let src = Source::new(DEFAULT_REPO, Some(&t.path().join("rel").display().to_string()));
        let updates = t.path().join("updates");
        assert!(check(&src, "stable", &updates).unwrap().is_none(), "no stable release yet");
        let got = check(&src, "nightly", &updates).unwrap().unwrap();
        assert_eq!(got, m);
        let dir = stage(&src, &got, &updates).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(server_exe())).unwrap(), "server");
        assert!(dir.join("static/index.html").is_file());
        let v: Build = serde_json::from_str(&std::fs::read_to_string(dir.join("version.json")).unwrap()).unwrap();
        assert_eq!(v.commit, "feed123");
        // tampered: refused, nothing staged
        let mut bad = got.clone();
        bad.assets.get_mut(target()).unwrap().sha256 = "00".repeat(32);
        assert!(stage(&src, &bad, &updates).unwrap_err().contains("checksum mismatch"));
        // no archive for this platform: the caller falls back to source
        let mut none = got;
        none.assets.clear();
        assert!(stage(&src, &none, &updates).unwrap_err().contains("no archive"));
    }
}
