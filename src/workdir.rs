//! Working folders for agents: every agent gets a folder no other live agent uses.
//!
//! - Pointed at an existing project (or a child of another agent): a git worktree of that
//!   project on its own branch `agent/<id>-<slug>`, in a sibling `<repo>-worktrees/` folder.
//!   A project that is not a git repository yet is `git init`ed first.
//! - No project (a brand-new top-level agent): a fresh folder `<projects dir>/<slug>`,
//!   `git init`ed.
//! - An explicitly chosen folder used directly (empty, missing, or not owned by anyone),
//!   `git init`ed unless the spawn asked for a plain folder.
//!
//! Plain `git` through std::process; nothing here deletes or rewrites existing work.
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where an agent works, as recorded on its tree node.
#[derive(Debug, Clone, PartialEq)]
pub struct Workdir {
    pub cwd: String,
    /// The folder the worktree was made from (None when the agent owns a folder directly).
    pub project: Option<String>,
    pub branch: Option<String>,
}

pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("git not available: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Folder identity for ownership checks: canonical path, case-folded on Windows.
pub fn key(p: &str) -> String {
    let path = Path::new(p);
    let c = canon(path);
    let mut s = c.to_string_lossy().replace('\\', "/");
    if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// Canonical path without the Windows `\\?\` prefix (git cannot use those).
fn canon(p: &Path) -> PathBuf {
    let c = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy();
    s.strip_prefix(r"\\?\").map(PathBuf::from).unwrap_or(c)
}

fn display(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").map(String::from).unwrap_or(s)
}

pub fn branch_of(dir: &str) -> Option<String> {
    git(Path::new(dir), &["rev-parse", "--abbrev-ref", "HEAD"]).ok().filter(|b| !b.is_empty() && b != "HEAD")
}

/// `git init` (if needed) and make sure HEAD has a commit, so worktrees can branch from it.
/// A folder initialised here gets its existing files in that first commit, so a worktree
/// of it starts with them.
fn ensure_repo(dir: &Path) -> Result<PathBuf, String> {
    let mut fresh = false;
    if git(dir, &["rev-parse", "--show-toplevel"]).is_err() {
        git(dir, &["init", "-q"])?;
        fresh = true;
    }
    let root = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    if git(&root, &["rev-parse", "--verify", "-q", "HEAD"]).is_err() {
        // An unborn repository: an empty first commit. Uses the user's identity when set.
        let has_identity = git(&root, &["config", "user.email"]).map(|e| !e.is_empty()).unwrap_or(false);
        let mut args = vec![];
        if !has_identity {
            args.extend(["-c", "user.name=Agent Console", "-c", "user.email=agent-console@localhost"]);
        }
        if fresh {
            keep_out_of_git(&root)?;
            git(&root, &["add", "-A"])?;
        }
        args.extend(["commit", "-q", "--allow-empty", "-m", "Initial commit (Agent Console)"]);
        git(&root, &args)?;
    }
    Ok(root)
}

/// What a folder initialised by the console never commits: dependencies, build output,
/// secrets and keys, large binaries.
const IGNORE: &[&str] = &[
    "node_modules/", "target/", "dist/", "build/", "out/", ".next/", ".venv/", "venv/", "__pycache__/",
    ".env", ".env.*", "*.key", "*.pem", "*.p12", "*.pfx", "id_rsa*", "id_ed25519*", "secrets/", "*.secret", "*secret*.json",
    "credentials*", "*.kdbx", "*.exe", "*.dll", "*.so", "*.dylib", "*.zip", "*.7z", "*.tar", "*.tar.gz", "*.iso", "*.dmg",
    "*.msi", "*.bin", "*.log",
];
/// Files above this size are left out of the first commit too.
const LARGE: u64 = 50 * 1024 * 1024;

/// Before the first `git add` in a folder the console just initialised: write a
/// .gitignore when the folder has none, and put the same patterns (plus every file over
/// 50 MB) in .git/info/exclude, so an existing .gitignore is never edited and still
/// nothing secret or built gets committed.
fn keep_out_of_git(root: &Path) -> Result<(), String> {
    let gitignore = root.join(".gitignore");
    if !gitignore.exists() {
        let text = format!("# Written by Agent Console when it initialised this repository.\n{}\n", IGNORE.join("\n"));
        std::fs::write(&gitignore, text).map_err(|e| format!("cannot write {}: {e}", gitignore.display()))?;
    }
    let mut exclude = String::from("\n# Agent Console: never in the first commit\n");
    exclude.push_str(&IGNORE.join("\n"));
    exclude.push('\n');
    let skip_dirs = ["node_modules", "target", "dist", "build", "out", ".next", ".venv", "venv", "__pycache__", ".git"];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !skip_dirs.contains(&e.file_name().to_string_lossy().as_ref()) {
                    stack.push(p);
                }
            } else if ft.is_file() && e.metadata().map(|m| m.len() > LARGE).unwrap_or(false) {
                if let Ok(rel) = p.strip_prefix(root) {
                    exclude.push('/');
                    exclude.push_str(&rel.to_string_lossy().replace('\\', "/"));
                    exclude.push('\n');
                }
            }
        }
    }
    let info = root.join(".git").join("info");
    std::fs::create_dir_all(&info).map_err(|e| e.to_string())?;
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(info.join("exclude"))
        .and_then(|mut f| f.write_all(exclude.as_bytes()))
        .map_err(|e| format!("cannot write .git/info/exclude: {e}"))
}

/// Whether the absolute path `p` (which may not exist yet) is inside `dir`. Compared by
/// canonical folder identity (see `key`); a path with `..` in it is never inside.
pub fn inside(dir: &Path, p: &str) -> bool {
    let path = Path::new(p);
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    // the nearest folder that exists, canonicalised, plus the rest of the path as written
    let mut base = path;
    let mut rest = vec![];
    while !base.exists() {
        let (Some(parent), Some(name)) = (base.parent(), base.file_name()) else { return false };
        rest.push(name.to_string_lossy().to_string());
        base = parent;
    }
    let mut k = key(&base.to_string_lossy());
    for name in rest.iter().rev() {
        k.push('/');
        k.push_str(&if cfg!(windows) { name.to_lowercase() } else { name.clone() });
    }
    let d = key(&dir.to_string_lossy());
    k.len() > d.len() && k.starts_with(&d) && k.as_bytes()[d.len()] == b'/'
}

fn is_empty_dir(p: &Path) -> bool {
    std::fs::read_dir(p).map(|mut d| d.next().is_none()).unwrap_or(false)
}

/// A first free path `base`, `base-2`, `base-3`, ...
fn unique(base: &Path) -> PathBuf {
    if !base.exists() {
        return base.to_path_buf();
    }
    let name = base.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    (2..).map(|i| base.with_file_name(format!("{name}-{i}"))).find(|p| !p.exists()).unwrap()
}

/// A brand-new project folder under `projects_dir`, git-initialised.
pub fn fresh_project(projects_dir: &Path, title: &str, id: &str) -> Result<Workdir, String> {
    let name = Some(slug(title)).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("agent-{id}"));
    std::fs::create_dir_all(projects_dir).map_err(|e| format!("cannot create {}: {e}", projects_dir.display()))?;
    let dir = unique(&projects_dir.join(name));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    ensure_repo(&dir)?;
    let cwd = display(&canon(&dir));
    Ok(Workdir { branch: branch_of(&cwd), cwd, project: None })
}

/// Use a chosen folder as the agent's own. A missing or empty folder becomes a new git
/// project when `init` is set, and stays a plain folder otherwise.
pub fn direct(path: &str, init: bool) -> Result<Workdir, String> {
    let dir = PathBuf::from(path);
    if !dir.exists() || is_empty_dir(&dir) {
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        if init {
            ensure_repo(&dir)?;
        }
    } else if !dir.is_dir() {
        return Err(format!("not a directory: {path}"));
    }
    let cwd = display(&canon(&dir));
    Ok(Workdir { branch: branch_of(&cwd), cwd, project: None })
}

/// A new git worktree of the project at `source` (git-initialised first if needed), on
/// branch `agent/<id>-<slug>`, in `<repo parent>/<repo name>-worktrees/<id>-<slug>`. If
/// `source` is a subfolder of the repository, the agent works in the same subfolder.
pub fn worktree(source: &str, id: &str, title: &str) -> Result<Workdir, String> {
    let src = PathBuf::from(source);
    if !src.is_dir() {
        return Err(format!("not a directory: {source}"));
    }
    let root = ensure_repo(&src)?;
    let root = canon(&root);
    let src_c = canon(&src);
    let rel = src_c.strip_prefix(&root).map(Path::to_path_buf).unwrap_or_default();
    // Worktrees of worktrees still live next to the main checkout: <main>-worktrees/.
    let main = git(&root, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(PathBuf::from)
        .filter(|d| d.file_name().map(|n| n == ".git").unwrap_or(false))
        .and_then(|d| d.parent().map(canon))
        .unwrap_or_else(|| root.clone());
    let repo_name = main.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "project".into());
    let parent = main.parent().map(Path::to_path_buf).unwrap_or_else(|| main.clone());
    let s = slug(title);
    let leaf = if s.is_empty() { id.to_string() } else { format!("{id}-{s}") };
    let dir = unique(&parent.join(format!("{repo_name}-worktrees")).join(&leaf));
    let mut branch = format!("agent/{leaf}");
    let mut i = 2;
    while git(&root, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).is_ok() {
        branch = format!("agent/{leaf}-{i}");
        i += 1;
    }
    // Branch from what the source folder has checked out (a child starts from its parent's branch).
    let base = git(&src, &["rev-parse", "HEAD"])?;
    git(&root, &["worktree", "add", "-q", "-b", &branch, &dir.to_string_lossy(), &base])?;
    let dir = canon(&dir);
    let cwd = if rel.as_os_str().is_empty() { dir } else { dir.join(rel) };
    std::fs::create_dir_all(&cwd).ok();
    Ok(Workdir { cwd: display(&cwd), project: Some(display(&src_c)), branch: Some(branch) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_inside() {
        let t = tempfile::tempdir().unwrap();
        let shared = t.path().join("agents").join("a1").join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let s = |p: std::path::PathBuf| p.to_string_lossy().to_string();
        assert!(inside(&shared, &s(shared.join("log.md"))));
        assert!(inside(&shared, &s(shared.join("new").join("deeper").join("x.md"))), "folders that do not exist yet");
        assert!(!inside(&shared, &s(shared.clone())), "the folder itself is not a file in it");
        assert!(!inside(&shared, &s(shared.join("..").join("memory.md"))));
        assert!(!inside(&shared, &s(t.path().join("agents").join("a1").join("shared-not").join("x"))));
        assert!(!inside(&shared, &s(t.path().join("agents").join("a2").join("shared").join("x"))));
        assert!(!inside(&shared, "shared/log.md"), "relative paths never count");
        if cfg!(windows) {
            assert!(inside(&shared, &s(shared.join("log.md")).to_uppercase()), "case-insensitive on Windows");
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Fix the rename bug!"), "fix-the-rename-bug");
        assert_eq!(slug("  ** "), "");
        assert_eq!(slug("Tic Tac Toe"), "tic-tac-toe");
    }

    #[test]
    fn fresh_worktree_and_direct() {
        let t = tempfile::tempdir().unwrap();
        let projects = t.path().join("projects");
        let a = fresh_project(&projects, "Tic Tac Toe", "a1").unwrap();
        assert!(a.cwd.replace('\\', "/").ends_with("projects/tic-tac-toe"), "{}", a.cwd);
        assert!(Path::new(&a.cwd).join(".git").exists());
        // same title again: a new folder, never a shared one
        let b = fresh_project(&projects, "Tic Tac Toe", "a2").unwrap();
        assert_ne!(key(&a.cwd), key(&b.cwd));

        // two agents on the same project get two worktrees on two branches
        let w1 = worktree(&a.cwd, "a3", "Board UI").unwrap();
        let w2 = worktree(&a.cwd, "a4", "Board UI").unwrap();
        assert_ne!(key(&w1.cwd), key(&w2.cwd));
        assert_eq!(w1.branch.as_deref(), Some("agent/a3-board-ui"));
        assert_eq!(branch_of(&w1.cwd).as_deref(), Some("agent/a3-board-ui"));
        assert!(w1.cwd.replace('\\', "/").contains("tic-tac-toe-worktrees/a3-board-ui"), "{}", w1.cwd);
        assert_eq!(key(w1.project.as_deref().unwrap()), key(&a.cwd));
        // a child worktree branches from its parent's worktree
        std::fs::write(Path::new(&w1.cwd).join("f.txt"), "x").unwrap();
        git(Path::new(&w1.cwd), &["add", "f.txt"]).unwrap();
        git(Path::new(&w1.cwd), &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "f"]).unwrap();
        let c = worktree(&w1.cwd, "a5", "child").unwrap();
        assert!(Path::new(&c.cwd).join("f.txt").exists());

        // a plain folder with files becomes a repo (its files in the first commit), then a worktree
        let plain = t.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("readme.md"), "hi").unwrap();
        let p = worktree(&plain.to_string_lossy(), "a6", "").unwrap();
        assert!(p.cwd.replace('\\', "/").ends_with("plain-worktrees/a6"), "{}", p.cwd);
        assert!(Path::new(&p.cwd).join("readme.md").exists(), "existing files are in the worktree");
        // pointed at a subfolder of a repository: same subfolder inside the worktree
        std::fs::create_dir_all(Path::new(&w1.cwd).join("web")).unwrap();
        std::fs::write(Path::new(&w1.cwd).join("web/app.ts"), "x").unwrap();
        git(Path::new(&w1.cwd), &["add", "web"]).unwrap();
        git(Path::new(&w1.cwd), &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "web"]).unwrap();
        let s = worktree(&Path::new(&w1.cwd).join("web").to_string_lossy(), "a7", "web").unwrap();
        assert!(s.cwd.replace('\\', "/").ends_with("tic-tac-toe-worktrees/a7-web/web"), "{}", s.cwd);
        assert!(Path::new(&s.cwd).join("app.ts").exists());

        // initialising a folder never commits secrets, build output or large files
        let app = t.path().join("app");
        for (f, body) in [("readme.md", "keep"), (".env", "TOKEN=x"), ("node_modules/pkg/index.js", "x"), ("dist/app.js", "x"), ("src/main.ts", "keep")] {
            std::fs::create_dir_all(app.join(f).parent().unwrap()).unwrap();
            std::fs::write(app.join(f), body).unwrap();
        }
        let w = worktree(&app.to_string_lossy(), "a8", "app").unwrap();
        let wp = Path::new(&w.cwd);
        assert!(wp.join("readme.md").exists() && wp.join("src/main.ts").exists() && wp.join(".gitignore").exists());
        assert!(!wp.join(".env").exists() && !wp.join("node_modules").exists() && !wp.join("dist").exists());
        assert!(app.join(".env").exists(), "the user's files stay where they are");
        // a folder with its own .gitignore keeps it unchanged; secrets and large files still stay out
        let own = t.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join(".gitignore"), "custom\n").unwrap();
        std::fs::write(own.join(".env.local"), "x").unwrap();
        std::fs::write(own.join("ok.txt"), "x").unwrap();
        std::fs::File::create(own.join("huge.dat")).unwrap().set_len(LARGE + 1).unwrap();
        let w = worktree(&own.to_string_lossy(), "a9", "own").unwrap();
        let wp = Path::new(&w.cwd);
        assert_eq!(std::fs::read_to_string(own.join(".gitignore")).unwrap(), "custom\n");
        assert!(wp.join("ok.txt").exists());
        assert!(!wp.join(".env.local").exists() && !wp.join("huge.dat").exists());

        // direct use: a missing folder is created and initialised
        let d = direct(&t.path().join("mine").to_string_lossy(), true).unwrap();
        assert!(Path::new(&d.cwd).join(".git").exists());
        assert!(d.project.is_none());
        // ... or left a plain folder when asked: no git init, no branch
        let plain = t.path().join("plain-empty");
        std::fs::create_dir_all(&plain).unwrap();
        let d = direct(&plain.to_string_lossy(), false).unwrap();
        assert!(!plain.join(".git").exists() && std::fs::read_dir(&plain).unwrap().next().is_none());
        assert!(d.branch.is_none() && d.project.is_none());
    }
}
