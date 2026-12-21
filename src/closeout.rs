//! Draft-PR close-out for a coding child: commit its work, run the package's checks, push
//! its own `agent/*` branch and open (or update) a DRAFT pull request with `gh`.
//!
//! Agents cannot `git push` themselves (approvals.rs hard-denies it); this is the one
//! controlled path, so its guards live here: only `agent/*` branches are pushed, always to
//! the same-named remote branch, never to the base; the PR is opened as a draft and never
//! marked ready or merged. When the push or `gh` fails, the outcome says so plainly and the
//! branch is left as it is (no tokens, no retries with other credentials).
//!
//! Blocking (git, checks): runs on a blocking thread.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

const CHECK_TIMEOUT: Duration = Duration::from_secs(6 * 60);
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

pub struct Request {
    /// The agent's working folder (its worktree, or a subfolder of it).
    pub cwd: String,
    /// Where to run the checks (relative to cwd, or absolute inside the worktree).
    pub dir: Option<String>,
    pub branch: String,
    /// The folder the worktree was made from: its checked-out branch is the default base.
    pub project: Option<String>,
    pub base: Option<String>,
    pub title: String,
    pub summary: String,
    pub changes: Vec<String>,
    pub follow_ups: Vec<String>,
    /// Commands to run instead of the detected ones.
    pub checks: Option<Vec<String>>,
    pub allow_failing: bool,
    pub agent: String,
    pub agent_title: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CheckResult {
    pub cmd: String,
    pub ok: bool,
    pub secs: u64,
    /// The end of its output, for a failure.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tail: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FileStat {
    pub path: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// "draft" (the draft PR is open), "checks_failed", "push_failed", "gh_failed" or "error".
    pub state: String,
    /// What went wrong, in a plain sentence (empty for a draft).
    pub message: String,
    pub title: String,
    pub summary: String,
    /// owner/name on GitHub, else the repo folder's name.
    pub repo: String,
    pub branch: String,
    pub base: String,
    pub commit: String,
    pub commits: u64,
    pub files: usize,
    pub additions: u64,
    pub deletions: u64,
    pub file_list: Vec<FileStat>,
    pub checks: Vec<CheckResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// An open PR for the branch existed and was updated.
    pub updated: bool,
    /// The work was committed by the close-out (it had uncommitted changes).
    pub committed: bool,
    /// The branch is on the remote.
    pub pushed: bool,
}

/// The `gh` CLI (a trait, so tests can stand in for GitHub).
pub trait Gh {
    fn run(&self, dir: &Path, args: &[&str]) -> Result<String, String>;
}

pub struct GhCli(pub String);

impl Gh for GhCli {
    fn run(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        let mut c = Command::new(&self.0);
        c.args(args).current_dir(dir).env("GH_PROMPT_DISABLED", "1").env("NO_COLOR", "1");
        match run_cmd(c, GIT_TIMEOUT) {
            Ok((true, out)) => Ok(out),
            Ok((false, out)) => Err(tail(&out, 6, 600)),
            Err(e) if e.contains("not found") || e.contains("cannot find") || e.contains("os error 2") => Err("gh (the GitHub CLI) is not installed".into()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(windows)]
fn no_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000);
}
#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

/// Runs a command to completion (or the timeout, which kills it), stdout and stderr together.
fn run_cmd(mut c: Command, timeout: Duration) -> Result<(bool, String), String> {
    no_window(&mut c);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("could not start {:?}: {e}", c.get_program()))?;
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = so.read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = se.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                kill_tree(&mut child);
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let mut out = String::from_utf8_lossy(&t1.join().unwrap_or_default()).to_string();
    let err = String::from_utf8_lossy(&t2.join().unwrap_or_default()).to_string();
    if !err.trim().is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&err);
    }
    match status {
        Some(s) => Ok((s.success(), out)),
        None => Ok((false, format!("{out}\n(timed out after {}s)", timeout.as_secs()))),
    }
}

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let mut k = Command::new("taskkill");
        k.args(["/T", "/F", "/PID", &child.id().to_string()]).stdout(Stdio::null()).stderr(Stdio::null());
        no_window(&mut k);
        let _ = k.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    c.args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").env("GCM_INTERACTIVE", "never");
    match run_cmd(c, GIT_TIMEOUT)? {
        (true, out) => Ok(out.trim().to_string()),
        (false, out) => Err(format!("git {}: {}", args.first().unwrap_or(&""), tail(&out, 6, 600))),
    }
}

fn shell(cmd: &str, dir: &Path, timeout: Duration) -> Result<(bool, String), String> {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(cmd);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    c.current_dir(dir).env("CI", "1").env("NO_COLOR", "1").env("FORCE_COLOR", "0");
    run_cmd(c, timeout)
}

/// The last `lines` lines of `s`, at most `max` characters.
pub fn tail(s: &str, lines: usize, max: usize) -> String {
    let all: Vec<&str> = s.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let t = all[all.len().saturating_sub(lines)..].join("\n");
    if t.chars().count() > max {
        let skip = t.chars().count() - max;
        format!("…{}", t.chars().skip(skip).collect::<String>())
    } else {
        t
    }
}

/// A title a human can read: words, not a bare number, ticket id or branch name.
pub fn title_problem(title: &str, branch: &str) -> Option<String> {
    let t = title.trim();
    let words: Vec<&str> = t.split_whitespace().filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2).collect();
    if t.is_empty() {
        return Some("the PR needs a title".into());
    }
    if t == branch || t.starts_with("agent/") {
        return Some("use a readable title, not the branch name".into());
    }
    if words.len() < 3 || t.chars().count() < 12 {
        return Some(format!("\"{t}\" is too short: write what the change does in a few words, e.g. \"Show the country next to each capital\""));
    }
    if t.chars().count() > 120 {
        return Some("keep the title under 120 characters; details go in the summary".into());
    }
    None
}

/// owner/name from a GitHub remote URL.
pub fn repo_of(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let rest = u.split_once("github.com").map(|(_, r)| r.trim_start_matches([':', '/']))?;
    let mut it = rest.split('/');
    let (o, n) = (it.next()?, it.next()?);
    (!o.is_empty() && !n.is_empty()).then(|| format!("{o}/{n}"))
}

/// The checks to run for the package at `dir`: the nearest package.json's `check` script,
/// else its lint/typecheck/test scripts (with bun), else `cargo test` for a Cargo.toml.
/// Also the folder to run them in, and whether `bun install` is needed first.
pub fn detect_checks(dir: &Path, root: &Path) -> (Vec<String>, PathBuf, bool) {
    let mut d = Some(dir);
    while let Some(cur) = d {
        let pj = cur.join("package.json");
        if pj.is_file() {
            let v: Value = std::fs::read_to_string(&pj).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
            let has = |k: &str| v["scripts"].get(k).and_then(|s| s.as_str()).is_some();
            let cmds: Vec<String> = if has("check") {
                vec!["bun run check".into()]
            } else {
                ["lint", "typecheck", "test"].iter().filter(|k| has(k)).map(|k| format!("bun run {k}")).collect()
            };
            let install = !cmds.is_empty() && !cur.join("node_modules").is_dir();
            return (cmds, cur.to_path_buf(), install);
        }
        if cur.join("Cargo.toml").is_file() {
            return (vec!["cargo test".into()], cur.to_path_buf(), false);
        }
        if cur == root {
            break;
        }
        d = cur.parent();
    }
    (vec![], dir.to_path_buf(), false)
}

/// `git diff --numstat` lines.
pub fn parse_numstat(s: &str) -> Vec<FileStat> {
    s.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let a = it.next()?;
            let r = it.next()?;
            let p = it.next()?;
            Some(FileStat { path: p.to_string(), added: a.parse().unwrap_or(0), removed: r.parse().unwrap_or(0) })
        })
        .collect()
}

/// The PR body: summary, what changed, test results, follow-ups.
pub fn body(req: &Request, o: &Outcome, note: &str) -> String {
    let mut b = format!("## Summary\n\n{}\n\n## What changed\n\n", req.summary.trim());
    if req.changes.is_empty() {
        b.push_str("- See the files below.\n");
    }
    for c in &req.changes {
        b.push_str(&format!("- {}\n", c.trim().trim_start_matches("- ")));
    }
    b.push_str(&format!("\n{} file{} changed, +{} −{}:\n\n", o.files, if o.files == 1 { "" } else { "s" }, o.additions, o.deletions));
    for f in o.file_list.iter().take(40) {
        b.push_str(&format!("- `{}` (+{} −{})\n", f.path, f.added, f.removed));
    }
    if o.file_list.len() > 40 {
        b.push_str(&format!("- … and {} more\n", o.file_list.len() - 40));
    }
    b.push_str("\n## Test results\n\n");
    if o.checks.is_empty() {
        b.push_str("No checks are configured for this package.\n");
    }
    for c in &o.checks {
        b.push_str(&format!("- {} `{}` ({}s)\n", if c.ok { "✅" } else { "❌" }, c.cmd, c.secs));
        if !c.ok && !c.tail.is_empty() {
            b.push_str(&format!("\n  ```\n{}\n  ```\n", c.tail.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")));
        }
    }
    b.push_str("\n## Follow-ups\n\n");
    if req.follow_ups.is_empty() {
        b.push_str("- None.\n");
    }
    for f in &req.follow_ups {
        b.push_str(&format!("- {}\n", f.trim().trim_start_matches("- ")));
    }
    if !note.is_empty() {
        b.push_str(&format!("\n> {note}\n"));
    }
    b.push_str(&format!(
        "\n---\nOpened as a draft by Agent Console for agent \"{}\" ({}), branch `{}` into `{}`. It stays a draft until a person marks it ready.\n",
        req.agent_title, req.agent, o.branch, o.base
    ));
    b
}

/// Branches the close-out never pushes, whatever an agent asks.
fn protected(branch: &str) -> bool {
    !branch.starts_with("agent/") || matches!(branch, "agent/" | "main" | "master")
}

pub fn run(req: &Request, gh: &dyn Gh) -> Outcome {
    let mut o = Outcome { title: req.title.trim().to_string(), summary: req.summary.trim().to_string(), branch: req.branch.clone(), ..Default::default() };
    match run_inner(req, gh, &mut o) {
        Ok(()) => o.state = "draft".into(),
        Err((state, msg)) => {
            o.state = state.into();
            o.message = msg;
        }
    }
    o
}

type Fail = (&'static str, String);

fn run_inner(req: &Request, gh: &dyn Gh, o: &mut Outcome) -> Result<(), Fail> {
    let err = |m: String| ("error", m);
    if let Some(p) = title_problem(&req.title, &req.branch) {
        return Err(err(p));
    }
    if req.summary.trim().is_empty() {
        return Err(err("the PR needs a summary: two or three sentences on the problem and the fix".into()));
    }
    let cwd = PathBuf::from(&req.cwd);
    let root = PathBuf::from(git(&cwd, &["rev-parse", "--show-toplevel"]).map_err(|e| err(format!("{} is not in a git repository ({e})", req.cwd)))?);
    // the project's name (not the worktree folder's) until the remote names the repo
    o.repo = req.project.as_deref().map(Path::new).unwrap_or(&root).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let on = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]).map_err(err)?;
    if on != req.branch {
        return Err(err(format!("the worktree is on {on}, not on the agent's branch {}", req.branch)));
    }
    if protected(&req.branch) {
        return Err(err(format!("close-out only pushes the agent's own agent/* branch, never {}", req.branch)));
    }
    let base = req
        .base
        .clone()
        .filter(|b| !b.trim().is_empty())
        .or_else(|| req.project.as_deref().and_then(|p| git(Path::new(p), &["rev-parse", "--abbrev-ref", "HEAD"]).ok()).filter(|b| b != "HEAD"))
        .or_else(|| git(&root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).ok().map(|b| b.trim_start_matches("origin/").to_string()))
        .ok_or_else(|| err("could not tell which branch this work started from; pass base".into()))?;
    if base == req.branch {
        return Err(err("the base branch is the agent's own branch; pass base".into()));
    }
    o.base = base.clone();
    let base_ref = if git(&root, &["rev-parse", "--verify", "-q", &format!("refs/heads/{base}")]).is_ok() { base.clone() } else { format!("origin/{base}") };

    // 1. commit the agent's work
    git(&root, &["add", "-A"]).map_err(err)?;
    let staged = git(&root, &["diff", "--cached", "--name-only"]).map_err(err)?;
    if !staged.trim().is_empty() {
        git(&root, &["commit", "-q", "-m", req.title.trim()]).map_err(|e| err(format!("could not commit: {e}")))?;
        o.committed = true;
    }
    o.commits = git(&root, &["rev-list", "--count", &format!("{base_ref}..HEAD")]).ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    if o.commits == 0 {
        return Err(err(format!("{} has no commits beyond {base}: nothing to open a PR for", req.branch)));
    }
    o.commit = git(&root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    o.file_list = parse_numstat(&git(&root, &["diff", "--numstat", &format!("{base_ref}...HEAD")]).unwrap_or_default());
    o.files = o.file_list.len();
    o.additions = o.file_list.iter().map(|f| f.added).sum();
    o.deletions = o.file_list.iter().map(|f| f.removed).sum();

    // 2. checks
    let dir = match req.dir.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(d) if Path::new(d).is_absolute() => PathBuf::from(d),
        Some(d) => cwd.join(d),
        None => cwd.clone(),
    };
    let key = |p: &Path| crate::workdir::key(&p.to_string_lossy());
    if !dir.is_dir() || !key(&dir).starts_with(&key(&root)) {
        return Err(err(format!("{} is not a folder inside the worktree", dir.display())));
    }
    let (cmds, run_in, install) = match &req.checks {
        Some(c) => (c.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(), dir.clone(), false),
        None => detect_checks(&dir, &root),
    };
    let mut steps: Vec<String> = vec![];
    if install {
        steps.push("bun install".into());
    }
    steps.extend(cmds);
    for cmd in steps {
        let t = Instant::now();
        let (ok, out) = shell(&cmd, &run_in, CHECK_TIMEOUT).unwrap_or_else(|e| (false, e));
        o.checks.push(CheckResult { cmd: cmd.clone(), ok, secs: t.elapsed().as_secs(), tail: if ok { String::new() } else { tail(&out, 20, 2000) } });
        if !ok && cmd == "bun install" {
            break;
        }
    }
    let failed: Vec<&str> = o.checks.iter().filter(|c| !c.ok).map(|c| c.cmd.as_str()).collect();
    if !failed.is_empty() && !req.allow_failing {
        return Err(("checks_failed", format!("{} failed, so nothing was pushed. Fix it and call open_draft_pr again (allow_failing opens the draft anyway).", failed.join(", "))));
    }

    // 3. push the agent's branch, to the same name, nothing else
    let remote = git(&root, &["remote", "get-url", "origin"]).map_err(|_| ("push_failed", format!("the repo has no remote named origin, so {} was not pushed; it is kept locally", req.branch)))?;
    if let Some(r) = repo_of(&remote) {
        o.repo = r;
    }
    let spec = format!("refs/heads/{0}:refs/heads/{0}", req.branch);
    git(&root, &["push", "--porcelain", "-u", "origin", &spec]).map_err(|e| ("push_failed", format!("git push of {} failed, so no PR was opened; the branch is kept as it is. {e}", req.branch)))?;
    o.pushed = true;

    // 4. the draft PR
    let gh_err = |e: String| ("gh_failed", format!("{} is pushed, but the draft PR could not be opened: {e}", req.branch));
    if let Err(e) = gh.run(&root, &["auth", "status"]) {
        let why = if e.contains("not installed") { e } else { "gh is not signed in to GitHub (run `gh auth login`)".into() };
        return Err(gh_err(why));
    }
    let mut note = String::new();
    let mut pr_base = base.clone();
    if git(&root, &["ls-remote", "--exit-code", "--heads", "origin", &base]).is_err() {
        let def = git(&root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).ok().map(|b| b.trim_start_matches("origin/").to_string()).unwrap_or_else(|| "main".into());
        note = format!("This work started from `{base}`, which is not on GitHub, so the PR is against `{def}`.");
        pr_base = def;
    }
    o.base = pr_base.clone();
    let text = body(req, o, &note);
    let file = std::env::temp_dir().join(format!("ac-pr-{}-{}.md", req.agent, std::process::id()));
    std::fs::write(&file, &text).map_err(|e| err(format!("could not write the PR body: {e}")))?;
    let file_s = file.to_string_lossy().to_string();
    let existing = gh
        .run(&root, &["pr", "list", "--head", &req.branch, "--state", "open", "--json", "number,url", "--limit", "1"])
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get(0).cloned());
    let r = if let Some(pr) = existing {
        let n = pr["number"].as_u64().unwrap_or(0);
        gh.run(&root, &["pr", "edit", &n.to_string(), "--title", req.title.trim(), "--body-file", &file_s]).map(|_| {
            o.updated = true;
            o.number = Some(n);
            o.url = pr["url"].as_str().map(String::from);
        })
    } else {
        gh.run(&root, &["pr", "create", "--draft", "--base", &pr_base, "--head", &req.branch, "--title", req.title.trim(), "--body-file", &file_s]).map(|out| {
            let url = out.lines().map(str::trim).rfind(|l| l.starts_with("https://")).map(String::from);
            o.number = url.as_deref().and_then(|u| u.rsplit('/').next()).and_then(|n| n.parse().ok());
            o.url = url;
        })
    };
    let _ = std::fs::remove_file(&file);
    r.map_err(gh_err)?;
    if o.url.is_none() {
        return Err(gh_err("gh did not print the PR's URL".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeGh {
        calls: RefCell<Vec<String>>,
        signed_in: bool,
        open_pr: bool,
    }
    impl Gh for FakeGh {
        fn run(&self, _dir: &Path, args: &[&str]) -> Result<String, String> {
            self.calls.borrow_mut().push(args.join(" "));
            match args {
                ["auth", "status"] if !self.signed_in => Err("You are not logged into any GitHub hosts.".into()),
                ["pr", "list", ..] if self.open_pr => Ok(r#"[{"number":7,"url":"https://github.com/o/r/pull/7"}]"#.into()),
                ["pr", "list", ..] => Ok("[]".into()),
                ["pr", "create", ..] => Ok("Creating draft pull request\nhttps://github.com/o/r/pull/8\n".into()),
                _ => Ok(String::new()),
            }
        }
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        git(dir, args).unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    /// A repo with a bare "origin", base branch `feat/x` pushed, and an agent worktree.
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let origin = t.path().join("origin.git");
        let main = t.path().join("proj");
        std::fs::create_dir_all(&main).unwrap();
        sh(t.path(), &["init", "-q", "--bare", &origin.to_string_lossy()]);
        sh(&main, &["init", "-q", "-b", "feat/x"]);
        sh(&main, &["config", "user.email", "t@example.com"]);
        sh(&main, &["config", "user.name", "T"]);
        std::fs::write(main.join("a.txt"), "one\n").unwrap();
        sh(&main, &["add", "-A"]);
        sh(&main, &["commit", "-q", "-m", "init"]);
        sh(&main, &["remote", "add", "origin", &origin.to_string_lossy()]);
        sh(&main, &["push", "-q", "-u", "origin", "feat/x"]);
        let wt = t.path().join("wt");
        sh(&main, &["worktree", "add", "-q", "-b", "agent/a2-tweak", &wt.to_string_lossy()]);
        (t, main, wt)
    }

    fn req(wt: &Path, main: &Path) -> Request {
        Request {
            cwd: wt.to_string_lossy().to_string(),
            dir: None,
            branch: "agent/a2-tweak".into(),
            project: Some(main.to_string_lossy().to_string()),
            base: None,
            title: "Say two instead of one in the sample file".into(),
            summary: "The sample said one.".into(),
            changes: vec!["a.txt: one -> two".into()],
            follow_ups: vec![],
            checks: Some(vec![if cfg!(windows) { "exit /b 0".into() } else { "true".into() }]),
            allow_failing: false,
            agent: "a2".into(),
            agent_title: "tweak".into(),
        }
    }

    #[test]
    fn commits_pushes_and_opens_a_draft() {
        let (_t, main, wt) = setup();
        std::fs::write(wt.join("a.txt"), "two\nthree\n").unwrap();
        let gh = FakeGh { calls: RefCell::new(vec![]), signed_in: true, open_pr: false };
        let o = run(&req(&wt, &main), &gh);
        assert_eq!(o.state, "draft", "{}", o.message);
        assert!(o.committed && o.pushed);
        assert_eq!((o.files, o.additions, o.deletions, o.commits), (1, 2, 1, 1));
        assert_eq!((o.base.as_str(), o.url.as_deref(), o.number), ("feat/x", Some("https://github.com/o/r/pull/8"), Some(8)));
        assert_eq!(o.checks.len(), 1);
        assert!(o.checks[0].ok);
        let calls = gh.calls.borrow();
        let create = calls.iter().find(|c| c.starts_with("pr create")).expect("pr create");
        assert!(create.contains("--draft") && create.contains("--base feat/x") && create.contains("--head agent/a2-tweak"), "{create}");
        assert!(!calls.iter().any(|c| c.contains("ready") || c.contains("merge")), "never ready or merged");
        // the branch is on origin, the base untouched
        let remote = sh(&main, &["ls-remote", "--heads", "origin"]);
        assert!(remote.contains("refs/heads/agent/a2-tweak") && remote.contains("refs/heads/feat/x"));
        assert_eq!(sh(&main, &["rev-list", "--count", "origin/feat/x"]), "1", "base not moved");
        // again, with an open PR: it is updated, not duplicated
        std::fs::write(wt.join("b.txt"), "new\n").unwrap();
        let gh2 = FakeGh { calls: RefCell::new(vec![]), signed_in: true, open_pr: true };
        let o2 = run(&req(&wt, &main), &gh2);
        assert_eq!(o2.state, "draft", "{}", o2.message);
        assert!(o2.updated && o2.number == Some(7) && o2.files == 2);
        assert!(gh2.calls.borrow().iter().any(|c| c.starts_with("pr edit 7")));
    }

    #[test]
    fn failures_say_so_and_keep_the_branch() {
        let (_t, main, wt) = setup();
        std::fs::write(wt.join("a.txt"), "two\n").unwrap();
        // failing checks: committed locally, not pushed
        let mut r = req(&wt, &main);
        r.checks = Some(vec![if cfg!(windows) { "echo broken test & exit /b 1".into() } else { "echo broken test; exit 1".into() }]);
        let gh = FakeGh { calls: RefCell::new(vec![]), signed_in: true, open_pr: false };
        let o = run(&r, &gh);
        assert_eq!(o.state, "checks_failed");
        assert!(o.checks[0].tail.contains("broken test"));
        assert!(!o.pushed && gh.calls.borrow().is_empty());
        // gh not signed in: pushed, no PR, plain message
        let gh = FakeGh { calls: RefCell::new(vec![]), signed_in: false, open_pr: false };
        let o = run(&req(&wt, &main), &gh);
        assert_eq!(o.state, "gh_failed");
        assert!(o.pushed && o.message.contains("not signed in"), "{}", o.message);
        // no remote: push_failed, branch kept
        sh(&main, &["remote", "remove", "origin"]);
        let o = run(&req(&wt, &main), &gh);
        assert_eq!(o.state, "push_failed");
        assert!(o.message.contains("no remote") && o.message.contains("kept"));
        assert_eq!(sh(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), "agent/a2-tweak");
    }

    #[test]
    fn guards() {
        let (_t, main, wt) = setup();
        let gh = FakeGh { calls: RefCell::new(vec![]), signed_in: true, open_pr: false };
        let mut r = req(&wt, &main);
        r.title = "42".into();
        assert!(run(&r, &gh).message.contains("too short"));
        r.title = "agent/a2-tweak".into();
        assert!(run(&r, &gh).message.contains("branch name"));
        // nothing to push
        let o = run(&req(&wt, &main), &gh);
        assert!(o.state == "error" && o.message.contains("no commits"), "{}", o.message);
        // never the base or a non-agent branch
        let mut r = req(&main, &main);
        r.branch = "feat/x".into();
        let o = run(&r, &gh);
        assert!(o.message.contains("only pushes"), "{}", o.message);
        assert!(gh.calls.borrow().is_empty());
        assert!(title_problem("Show the country next to each capital", "agent/x").is_none());
        assert_eq!(repo_of("https://github.com/octocat/demo.git").as_deref(), Some("octocat/demo"));
        assert_eq!(repo_of("git@github.com:o/r.git").as_deref(), Some("o/r"));
        assert_eq!(parse_numstat("3\t1\tsrc/a.ts\n-\t-\timg.png\n").iter().map(|f| f.added).sum::<u64>(), 3);
    }

    #[test]
    fn detects_package_checks() {
        let t = tempfile::tempdir().unwrap();
        let pkg = t.path().join("self/pin");
        std::fs::create_dir_all(pkg.join("src")).unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"scripts":{"lint":"x","test":"y","dev":"z"}}"#).unwrap();
        let (c, d, install) = detect_checks(&pkg.join("src"), t.path());
        assert_eq!(c, ["bun run lint", "bun run test"]);
        assert_eq!(d, pkg);
        assert!(install, "no node_modules yet");
        std::fs::write(pkg.join("package.json"), r#"{"scripts":{"check":"a","test":"y"}}"#).unwrap();
        std::fs::create_dir_all(pkg.join("node_modules")).unwrap();
        assert_eq!(detect_checks(&pkg, t.path()), (vec!["bun run check".to_string()], pkg.clone(), false));
        assert!(detect_checks(t.path(), t.path()).0.is_empty());
    }
}
