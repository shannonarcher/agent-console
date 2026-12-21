//! Cleaning up finished children: when a child's job is done it can be archived (its
//! process stops; branch, transcript and memory stay; restorable). This file is the part
//! that does not need the manager: what counts as finished (`judge`), the git state of a
//! child's worktree, and removing / re-adding a worktree. agents/cleanup.rs drives it.
//!
//! Never archived: a child in a turn, one waiting on the user (approval or question), one
//! with messages queued, one whose children are still at work, one whose task is not done
//! (done = report delivered, or a draft PR opened and pushed), and one with uncommitted
//! changes or commits that exist nowhere else (not on a remote, not on another branch).
//! In a repo with no remote the branch itself is the safe copy: a committed child is
//! finished, and one with uncommitted files is archived with its worktree kept.
//! A worktree is removed only when it is clean and its HEAD is on a remote (or the repo
//! has no remote, so the branch keeps the commits).
use std::path::Path;
use std::process::{Command, Stdio};

/// A worktree's git state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GitState {
    /// The worktree's top folder.
    pub root: String,
    pub branch: String,
    /// Changed or untracked files (up to 5 named).
    pub dirty: Vec<String>,
    /// Commits on HEAD that are on no remote and no other local branch.
    pub unpushed: u64,
    /// HEAD is on a remote.
    pub on_remote: bool,
    /// The repo has a remote at all.
    pub has_remote: bool,
}

impl GitState {
    /// Safe to remove the worktree: nothing in it exists only there.
    pub fn removable(&self) -> bool {
        self.dirty.is_empty() && (!self.has_remote || (self.on_remote && self.unpushed == 0))
    }

    /// Why the worktree stays (empty when it is removable).
    pub fn kept_because(&self) -> String {
        if !self.dirty.is_empty() {
            format!("uncommitted changes ({})", self.dirty.join(", "))
        } else if self.has_remote && self.unpushed > 0 {
            format!("{} commit{} not pushed", self.unpushed, if self.unpushed == 1 { "" } else { "s" })
        } else if self.has_remote && !self.on_remote {
            "its branch is not on the remote".into()
        } else {
            String::new()
        }
    }
}

/// What the manager knows about a child, for `judge`.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub in_turn: bool,
    /// Approvals or questions waiting on the user.
    pub waiting: usize,
    pub queued: usize,
    /// Descendants still at work (in a turn, waiting, or with messages queued).
    pub busy_children: Vec<String>,
    /// Its delegated task's status, if it has one.
    pub task: Option<String>,
    /// The task holds a pushed draft PR.
    pub pr: bool,
    pub git: Option<GitState>,
}

/// Ok when the child has finished its job and nothing would be lost; else why not.
pub fn judge(f: &Facts) -> Result<(), String> {
    // waiting on the user first: a turn that waits on an approval is still a turn
    if f.waiting > 0 {
        return Err("waiting on you".into());
    }
    if f.in_turn {
        return Err("working".into());
    }
    if f.queued > 0 {
        return Err("has messages waiting".into());
    }
    if !f.busy_children.is_empty() {
        return Err(format!("{} still working", f.busy_children.join(", ")));
    }
    match f.task.as_deref() {
        None => return Err("no task of its own to finish".into()),
        Some("done") => {}
        Some("review") if f.pr => {}
        Some(s) => return Err(format!("task is {}", s.replace('_', " "))),
    }
    // without a remote the branch stays in the repo and a dirty worktree is kept
    if let Some(g) = f.git.as_ref().filter(|g| g.has_remote) {
        if !g.dirty.is_empty() || g.unpushed > 0 {
            return Err(g.kept_because());
        }
    }
    Ok(())
}

/// One git call may take this long before it is killed (a hung credential helper, a
/// network filesystem): the cleanup preview never waits on it for good.
const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    use std::io::Read;
    let mut c = Command::new("git");
    c.args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let mut child = c.spawn().map_err(|e| format!("git: {e}"))?;
    let read = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = r.read_to_end(&mut s);
            s
        })
    };
    let out = read(Box::new(child.stdout.take().unwrap()));
    let err = read(Box::new(child.stderr.take().unwrap()));
    let deadline = std::time::Instant::now() + GIT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {}: timed out after {} s", args.join(" "), GIT_TIMEOUT.as_secs()));
            }
            Err(e) => return Err(format!("git: {e}")),
        }
    };
    let out = out.join().unwrap_or_default();
    if status.success() {
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&err.join().unwrap_or_default()).trim()))
    }
}

/// The git states of many folders at once, a few at a time in parallel (each folder once).
pub fn git_states(folders: &[String]) -> Vec<(String, Option<GitState>)> {
    let mut unique: Vec<String> = folders.to_vec();
    unique.sort();
    unique.dedup();
    let threads = unique.len().clamp(1, 8);
    let chunks: Vec<Vec<String>> = (0..threads).map(|i| unique.iter().skip(i).step_by(threads).cloned().collect()).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = chunks.into_iter().map(|c| s.spawn(move || c.into_iter().map(|f| { let g = git_state(&f); (f, g) }).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// The git state of the worktree at `cwd`; None when it is not in a git repository.
pub fn git_state(cwd: &str) -> Option<GitState> {
    let dir = Path::new(cwd);
    if !dir.is_dir() {
        return None;
    }
    // the top folder and the branch in one call (a repo with no commit yet has no HEAD)
    let (root, branch) = match git(dir, &["rev-parse", "--show-toplevel", "--abbrev-ref", "HEAD"]) {
        Ok(top) => {
            let mut lines = top.lines();
            (lines.next()?.trim().to_string(), lines.next().unwrap_or("").trim().to_string())
        }
        Err(_) => (git(dir, &["rev-parse", "--show-toplevel"]).ok()?, String::new()),
    };
    let r = Path::new(&root);
    let dirty: Vec<String> = git(r, &["status", "--porcelain"]).unwrap_or_default().lines().map(|l| l.get(3..).unwrap_or(l).trim().to_string()).filter(|l| !l.is_empty()).collect();
    let named = dirty.iter().take(5).cloned().collect::<Vec<_>>();
    let mut dirty_named = named;
    if dirty.len() > 5 {
        dirty_named.push(format!("+{} more", dirty.len() - 5));
    }
    let count = |args: &[&str]| git(r, args).ok().and_then(|n| n.parse::<u64>().ok()).unwrap_or(u64::MAX);
    let has_remote = !git(r, &["remote"]).unwrap_or_default().is_empty();
    // with no remote nothing is on one (no need to ask)
    let on_remote = has_remote && count(&["rev-list", "--count", "HEAD", "--not", "--remotes"]) == 0;
    // commits only this branch has: not on a remote, not on any other local branch
    let exclude = format!("--exclude={branch}");
    let unpushed = if on_remote { 0 } else { count(&["rev-list", "--count", "HEAD", "--not", "--remotes", &exclude, "--branches"]) };
    Some(GitState { root, branch, dirty: dirty_named, unpushed, on_remote, has_remote })
}

/// Removes a worktree whose work is all on a remote (never forced). The branch stays.
///
/// On Windows the agent's processes can hold files for a moment after it is stopped, so a
/// failed removal is retried. When git has already let go of the worktree but could not
/// delete everything, what is left is only ignored files (git refuses to remove a worktree
/// with changes or untracked files), so the folder is deleted.
pub fn remove_worktree(root: &str) -> Result<(), String> {
    let r = Path::new(root);
    let common = git(r, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let main = Path::new(&common).parent().ok_or("no main checkout")?.to_path_buf();
    let registered = |main: &Path| {
        let key = crate::workdir::key(root);
        git(main, &["worktree", "list", "--porcelain"]).map(|l| l.lines().any(|x| x.strip_prefix("worktree ").is_some_and(|p| crate::workdir::key(p) == key))).unwrap_or(true)
    };
    let mut last = String::new();
    for i in 0..20 {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if registered(&main) {
            match git(&main, &["worktree", "remove", root]) {
                Ok(_) => return Ok(()),
                Err(e) => last = e,
            }
        }
        if !registered(&main) {
            match std::fs::remove_dir_all(r) {
                Ok(()) => return Ok(()),
                Err(_) if !r.exists() => return Ok(()),
                Err(e) => last = format!("could not delete the rest of {root}: {e}"),
            }
        }
    }
    Err(last)
}

/// For a deleted agent: removes its worktree and branch when it holds nothing of its own
/// (no changes, no commits beyond the other local branches). Otherwise both stay, and the
/// answer says why. None when `cwd` is not an agent worktree.
pub fn drop_if_empty(cwd: &str, branch: &str) -> Option<String> {
    let g = git_state(cwd)?;
    let r = Path::new(&g.root);
    let common = git(r, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok()?;
    let own = git(r, &["rev-parse", "--path-format=absolute", "--git-dir"]).ok()?;
    // the repo's own checkout, or a worktree on some other branch: never touched
    if crate::workdir::key(&common) == crate::workdir::key(&own) || g.branch != branch {
        return None;
    }
    let main = Path::new(&common).parent()?.to_path_buf();
    if !g.dirty.is_empty() {
        return Some(format!("kept worktree {} and branch {branch}: uncommitted changes ({})", g.root, g.dirty.join(", ")));
    }
    let exclude = format!("--exclude={branch}");
    let commits = git(r, &["rev-list", "--count", "HEAD", "--not", &exclude, "--branches"]).ok().and_then(|n| n.parse::<u64>().ok()).unwrap_or(u64::MAX);
    if commits > 0 {
        return Some(format!("kept worktree {} and branch {branch}: it has commits of its own", g.root));
    }
    if let Err(e) = remove_worktree(&g.root) {
        return Some(format!("could not remove worktree {}: {e}", g.root));
    }
    match git(&main, &["branch", "-D", branch]) {
        Ok(_) => Some(format!("removed its empty worktree {} and branch {branch}", g.root)),
        Err(e) => Some(format!("removed worktree {}; branch {branch} stays: {e}", g.root)),
    }
}

/// Puts a removed worktree back, on its branch, from the repository at `repo` (any folder
/// of it: the project the worktree was made from).
pub fn restore_worktree(repo: &str, root: &str, branch: &str) -> Result<(), String> {
    if Path::new(root).is_dir() {
        return Ok(());
    }
    git(Path::new(repo), &["worktree", "prune"])?;
    git(Path::new(repo), &["worktree", "add", "-q", root, branch])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done() -> Facts {
        Facts { task: Some("done".into()), ..Default::default() }
    }

    #[test]
    fn what_counts_as_finished() {
        assert!(judge(&done()).is_ok());
        assert!(judge(&Facts { task: Some("review".into()), pr: true, ..Default::default() }).is_ok(), "a pushed draft PR");
        assert_eq!(judge(&Facts { task: Some("review".into()), ..Default::default() }).unwrap_err(), "task is review");
        assert_eq!(judge(&Facts { in_turn: true, ..done() }).unwrap_err(), "working");
        assert_eq!(judge(&Facts { waiting: 1, in_turn: true, ..done() }).unwrap_err(), "waiting on you");
        assert_eq!(judge(&Facts { queued: 2, ..done() }).unwrap_err(), "has messages waiting");
        assert_eq!(judge(&Facts { busy_children: vec!["a7".into()], ..done() }).unwrap_err(), "a7 still working");
        assert_eq!(judge(&Facts { task: Some("needs_you".into()), ..Default::default() }).unwrap_err(), "task is needs you");
        assert_eq!(judge(&Facts { task: None, ..Default::default() }).unwrap_err(), "no task of its own to finish");
        let g = GitState { dirty: vec!["a.txt".into()], has_remote: true, ..Default::default() };
        assert_eq!(judge(&Facts { git: Some(g), ..done() }).unwrap_err(), "uncommitted changes (a.txt)");
        let g = GitState { unpushed: 2, has_remote: true, ..Default::default() };
        assert_eq!(judge(&Facts { git: Some(g), ..done() }).unwrap_err(), "2 commits not pushed");
        // no remote: the branch keeps the commits; uncommitted files keep the worktree
        let g = GitState { unpushed: 2, ..Default::default() };
        assert!(judge(&Facts { git: Some(g.clone()), ..done() }).is_ok() && g.removable());
        let g = GitState { dirty: vec!["Cargo.lock".into()], unpushed: 1, ..Default::default() };
        assert!(judge(&Facts { git: Some(g.clone()), ..done() }).is_ok() && !g.removable());
        assert_eq!(g.kept_because(), "uncommitted changes (Cargo.lock)");
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        git(dir, args).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Many folders are checked at once, each once; one outside git is None.
    #[test]
    fn git_states_of_many_folders() {
        let t = tempfile::tempdir().unwrap();
        let mut folders = vec![];
        for i in 0..5 {
            let d = t.path().join(format!("r{i}"));
            std::fs::create_dir_all(&d).unwrap();
            sh(&d, &["init", "-q", "-b", &format!("b{i}")]);
            folders.push(d.to_string_lossy().to_string());
        }
        let plain = t.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        folders.push(plain.to_string_lossy().to_string());
        folders.push(folders[0].clone());
        let states = git_states(&folders);
        assert_eq!(states.len(), 6, "each folder once");
        for i in 0..5 {
            let (_, g) = states.iter().find(|(f, _)| *f == folders[i]).unwrap();
            let g = g.as_ref().unwrap();
            assert!(!g.has_remote && !g.on_remote && g.dirty.is_empty(), "{g:?}");
        }
        assert!(states.iter().find(|(f, _)| *f == folders[5]).unwrap().1.is_none(), "not in a repository");
    }

    #[test]
    fn git_states_and_worktrees() {
        let t = tempfile::tempdir().unwrap();
        let origin = t.path().join("o.git");
        let main = t.path().join("proj");
        std::fs::create_dir_all(&main).unwrap();
        sh(t.path(), &["init", "-q", "--bare", &origin.to_string_lossy()]);
        sh(&main, &["init", "-q", "-b", "feat/x"]);
        sh(&main, &["config", "user.email", "t@example.com"]);
        sh(&main, &["config", "user.name", "T"]);
        std::fs::write(main.join("a.txt"), "1\n").unwrap();
        sh(&main, &["add", "-A"]);
        sh(&main, &["commit", "-q", "-m", "init"]);
        sh(&main, &["remote", "add", "origin", &origin.to_string_lossy()]);
        sh(&main, &["push", "-q", "-u", "origin", "feat/x"]);
        let wt = t.path().join("wt");
        let wts = wt.to_string_lossy().to_string();
        sh(&main, &["worktree", "add", "-q", "-b", "agent/a2-x", &wts]);
        // a read-only child: nothing of its own, HEAD on origin
        let g = git_state(&wts).unwrap();
        assert!(g.dirty.is_empty() && g.unpushed == 0 && g.on_remote && g.removable(), "{g:?}");
        assert_eq!(g.branch, "agent/a2-x");
        // uncommitted work
        std::fs::write(wt.join("b.txt"), "x\n").unwrap();
        assert_eq!(git_state(&wts).unwrap().dirty, ["b.txt"]);
        // committed, not pushed
        sh(&wt, &["add", "-A"]);
        sh(&wt, &["commit", "-q", "-m", "b"]);
        let g = git_state(&wts).unwrap();
        assert!(g.dirty.is_empty() && g.unpushed == 1 && !g.removable(), "{g:?}");
        // pushed: removable; removed; the branch stays; restored
        sh(&wt, &["push", "-q", "origin", "agent/a2-x"]);
        let g = git_state(&wts).unwrap();
        assert!(g.removable(), "{g:?}");
        // an ignored folder (node_modules, a cache) with a file still held open for a moment,
        // as right after the agent's process was stopped: retried, then all gone
        std::fs::write(main.join(".git/info/exclude"), "cache/\n").unwrap();
        std::fs::create_dir_all(wt.join("cache")).unwrap();
        std::fs::write(wt.join("cache/held.bin"), "x").unwrap();
        assert!(git_state(&wts).unwrap().removable(), "ignored files are not changes");
        let held = std::fs::File::open(wt.join("cache/held.bin")).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            drop(held);
        });
        remove_worktree(&g.root).unwrap();
        release.join().unwrap();
        assert!(!wt.exists());
        assert!(sh(&main, &["branch", "--list", "agent/a2-x"]).contains("agent/a2-x"));
        restore_worktree(&main.to_string_lossy(), &g.root, "agent/a2-x").unwrap();
        assert!(wt.join("b.txt").is_file());
        // a local repo without a remote: a read-only child has nothing unpushed of its own
        let local = t.path().join("local");
        std::fs::create_dir_all(&local).unwrap();
        sh(&local, &["init", "-q", "-b", "main"]);
        sh(&local, &["config", "user.email", "t@example.com"]);
        sh(&local, &["config", "user.name", "T"]);
        std::fs::write(local.join("a.txt"), "1\n").unwrap();
        sh(&local, &["add", "-A"]);
        sh(&local, &["commit", "-q", "-m", "init"]);
        let lw = t.path().join("lw").to_string_lossy().to_string();
        sh(&local, &["worktree", "add", "-q", "-b", "agent/a3-y", &lw]);
        let g = git_state(&lw).unwrap();
        assert_eq!((g.unpushed, g.on_remote, g.has_remote, g.removable()), (0, false, false, true), "no remote: the branch is the safe copy");
        std::fs::write(Path::new(&lw).join("c.txt"), "x
").unwrap();
        sh(Path::new(&lw), &["add", "-A"]);
        sh(Path::new(&lw), &["commit", "-q", "-m", "c"]);
        assert!(git_state(&lw).unwrap().removable(), "committed on its branch");
        std::fs::write(Path::new(&lw).join("Cargo.lock"), "x
").unwrap();
        let g = git_state(&lw).unwrap();
        assert!(!g.removable() && judge(&Facts { task: Some("done".into()), git: Some(g), ..Default::default() }).is_ok());
        assert!(git_state(&t.path().join("nowhere").to_string_lossy()).is_none());
        // deleting an agent: an empty worktree goes with its branch, one with work stays
        assert!(drop_if_empty(&local.to_string_lossy(), "main").is_none(), "the repo's own checkout");
        let ew = t.path().join("ew").to_string_lossy().to_string();
        sh(&local, &["worktree", "add", "-q", "-b", "agent/a4-z", &ew]);
        assert!(drop_if_empty(&ew, "agent/a4-z").unwrap().starts_with("removed its empty worktree"));
        assert!(!Path::new(&ew).exists() && !sh(&local, &["branch", "--list", "agent/a4-z"]).contains("a4-z"));
        assert!(drop_if_empty(&lw, "agent/a3-y").unwrap().contains("uncommitted changes (Cargo.lock)"));
        std::fs::remove_file(Path::new(&lw).join("Cargo.lock")).unwrap();
        assert!(drop_if_empty(&lw, "agent/a3-y").unwrap().contains("commits of its own"));
        assert!(Path::new(&lw).exists());
    }
}
