//! Stamps the build with its commit, channel and commit date (unix seconds), for the
//! updater and Settings > Updates. CI sets AC_COMMIT / AC_CHANNEL / AC_DATE; a local build
//! asks git and is channel "dev".
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

fn main() {
    for k in ["AC_COMMIT", "AC_CHANNEL", "AC_DATE"] {
        println!("cargo:rerun-if-env-changed={k}");
    }
    println!("cargo:rerun-if-changed=build.rs");
    // rebuild the stamp when HEAD moves (a worktree's HEAD and its branch ref)
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]).and_then(|r| git(&["rev-parse", "--git-path", &r])) {
        println!("cargo:rerun-if-changed={r}");
    }
    let commit = std::env::var("AC_COMMIT").ok().filter(|s| !s.is_empty()).or_else(|| git(&["rev-parse", "--short=7", "HEAD"])).unwrap_or_else(|| "unknown".into());
    let channel = std::env::var("AC_CHANNEL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "dev".into());
    let date = std::env::var("AC_DATE").ok().filter(|s| !s.is_empty()).or_else(|| git(&["log", "-1", "--format=%ct"])).unwrap_or_else(|| "0".into());
    println!("cargo:rustc-env=AC_COMMIT={}", &commit[..commit.len().min(12)]);
    println!("cargo:rustc-env=AC_CHANNEL={channel}");
    println!("cargo:rustc-env=AC_DATE={date}");
}
