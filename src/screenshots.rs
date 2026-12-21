//! Capture PNGs referenced in assistant output. Reports outlive their worktrees.
use crate::server::previews::png_ok;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

const LIMIT: u64 = 8 * 1024 * 1024;
pub const MAX_SHOTS: usize = 12;

fn plain(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !m.file_type().is_symlink()
}

// Open relative to a trusted root, rejecting links at every step.
#[cfg(unix)]
fn open(root: &Path, rel: &Path) -> Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let mut file = File::open(root)?;
    let mut parts = rel.iter().peekable();
    while let Some(part) = parts.next() {
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        if parts.peek().is_some() {
            flags |= OFlags::DIRECTORY;
        }
        file = openat(&file, part, flags, Mode::empty())?.into();
    }
    Ok(file)
}

#[cfg(windows)]
fn open(root: &Path, rel: &Path) -> Result<File> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let root = root.canonicalize()?;
    let mut path = root.clone();
    for part in rel {
        ensure!(!part.to_string_lossy().contains(':'), "Invalid stream");
        path.push(part);
        ensure!(plain(&path.symlink_metadata()?), "Links are not allowed");
    }
    let file = File::open(&path)?;
    let mut buf = vec![0u16; 32768];
    // SAFETY: file owns a live handle and buf has the supplied number of UTF-16 units.
    let n = unsafe {
        GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
    } as usize;
    ensure!(n > 0 && n < buf.len(), "Invalid file handle");
    let actual = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
    ensure!(actual.starts_with(&root), "Outside screenshot root");
    Ok(file)
}

pub(crate) fn regular_bytes(root: &Path, rel: &Path) -> Result<Vec<u8>> {
    bounded_bytes(root, rel, LIMIT)
}

pub(crate) fn bounded_bytes(root: &Path, rel: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        rel.components().all(|c| matches!(c, Component::Normal(_))) && !rel.as_os_str().is_empty(),
        "Invalid path"
    );
    let file = open(root, rel)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "Expected a regular file up to {limit} bytes"
    );
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "File grew while reading");
    Ok(data)
}

fn bytes(root: &Path, rel: &Path) -> Result<Vec<u8>> {
    let data = regular_bytes(root, rel)?;
    ensure!(png_ok(&data), "Invalid or oversized PNG");
    Ok(data)
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn read(state: &Path, id: &str) -> Option<Vec<u8>> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let dir = state.join("screenshots");
    if !plain(&dir.symlink_metadata().ok()?) {
        return None;
    }
    let data = bytes(&dir, Path::new(id)).ok()?;
    (digest(&data) == id).then_some(data)
}

fn local_path(raw: &str) -> Result<PathBuf> {
    ensure!(
        raw.len() <= 4096 && !raw.is_empty(),
        "Invalid screenshot path"
    );
    let raw = raw.trim();
    let path = if let Some(uri) = raw.strip_prefix("file://") {
        ensure!(
            uri.starts_with('/') && !uri.starts_with("//"),
            "Expected a local file URL"
        );
        #[cfg(windows)]
        let uri = &uri[1..];
        percent_encoding::percent_decode_str(uri)
            .decode_utf8()?
            .into_owned()
    } else {
        raw.to_string()
    };
    ensure!(
        !path.chars().any(char::is_control)
            && !path.starts_with("//")
            && !path.starts_with(r"\\")
            && !path.contains("://"),
        "Expected a local path"
    );
    let path = PathBuf::from(path);
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png")),
        "Only PNG screenshots are supported"
    );
    ensure!(
        !path.components().any(|c| c == Component::ParentDir),
        "Parent paths are not allowed"
    );
    Ok(path)
}

pub fn capture(state: &Path, cwd: &str, raw: &str) -> Result<String> {
    let path = local_path(raw)?;
    let extra = std::env::var_os("CONSOLE_SCREENSHOT_DIRS").unwrap_or_default();
    let roots = std::iter::once(PathBuf::from(cwd)).chain(std::env::split_paths(&extra));
    let mut data = None;
    for root in roots.filter(|r| r.is_absolute() && r.parent().is_some()) {
        let rel = if path.is_absolute() {
            let Ok(rel) = path.strip_prefix(&root) else {
                continue;
            };
            rel
        } else {
            if root != Path::new(cwd) {
                continue;
            }
            path.as_path()
        };
        if !plain(&root.symlink_metadata()?) {
            continue;
        }
        data = Some(bytes(&root, rel)?);
        break;
    }
    let data = data.context("Use the agent folder or CONSOLE_SCREENSHOT_DIRS")?;
    let id = digest(&data);
    let dir = state.join("screenshots");
    fs::create_dir_all(&dir)?;
    ensure!(plain(&dir.symlink_metadata()?), "Invalid screenshot store");
    let dest = dir.join(&id);
    if !dest.exists() {
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(&data)?;
        tmp.persist_noclobber(dest)?;
    }
    Ok(id)
}

// Scan completed agent prose only. A Markdown example in code is not a request.
pub fn scan(state: &Path, cwd: &str, text: &str) -> Vec<Value> {
    if !text.contains("![") {
        return Vec::new();
    }
    static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)\x60[^\x60\n]*\x60|!\[([^\[\]\r\n]{0,160})\]\(([^"\r\n]{1,2048}?\.png)(?:\s+"[^"]*")?\)"#
    ).unwrap()
    });
    let mut shots = Vec::new();
    let mut fence: Option<&str> = None;
    let mut attempts = 0;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(mark) = fence {
            if trimmed.starts_with(mark) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("\x60\x60\x60") || trimmed.starts_with("~~~") {
            fence = Some(&trimmed[..3]);
            continue;
        }
        if !line.contains("![") {
            continue;
        }
        for caps in IMAGE.captures_iter(line) {
            let Some(raw) = caps.get(2) else { continue };
            attempts += 1;
            if attempts > MAX_SHOTS {
                return shots;
            }
            if let Ok(id) = capture(state, cwd, raw.as_str()) {
                shots.push(json!({"id":id, "alt":&caps[1], "token":&caps[0]}));
            }
        }
    }
    shots
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn snapshots_are_scoped_and_immutable() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let root = state.join("work");
        fs::create_dir(&root).unwrap();
        let cwd = root.to_str().unwrap();
        let png = STANDARD.decode(PIXEL).unwrap();
        let path = root.join("after shot.png");
        fs::write(&path, &png).unwrap();
        let id = capture(state, cwd, "after shot.png").unwrap();
        let url = format!(
            "file://{}{}",
            if cfg!(windows) { "/" } else { "" },
            path.display()
                .to_string()
                .replace('\\', "/")
                .replace(' ', "%20")
        );
        assert_eq!(capture(state, cwd, &url).unwrap(), id);
        let text = format!(
            "![after]({})\n\x60![inline](after shot.png)\x60\n~~~\n![code](after shot.png)\n~~~",
            path.display()
        );
        assert_eq!(
            scan(state, cwd, &text),
            vec![json!({"alt":"after","token":text.lines().next().unwrap(),"id":id})]
        );
        fs::remove_file(&path).unwrap();
        assert_eq!(read(state, &id).unwrap(), png);
        fs::write(state.join("screenshots").join(&id), b"bad").unwrap();
        assert!(read(state, &id).is_none());
        assert!(read(state, "../outside").is_none());
        let outside = state.join("outside.png");
        fs::write(&outside, &png).unwrap();
        fs::write(root.join("bad.png"), b"<svg>").unwrap();
        fs::write(root.join("bad.txt"), &png).unwrap();
        for bad in [
            "../outside.png",
            outside.to_str().unwrap(),
            "bad.png",
            "bad.txt",
            "file://server/a.png",
            "https://x/y.png",
            r"\\remote\x.png",
        ] {
            assert!(capture(state, cwd, bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(state, root.join("escape")).unwrap();
            assert!(capture(state, cwd, "escape/outside.png").is_err());
        }
    }
}
