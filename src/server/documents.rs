//! Only an operator-provided list of individual files is read, once at startup.
//! A link (even from an old transcript) can only look up an in-memory snapshot.
use axum::{
    extract::Path,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path as FsPath, sync::Arc};

const LIMIT: u64 = 256 * 1024;
type Documents = HashMap<String, Bytes>;

fn snapshot(path: &FsPath) -> Option<(String, Bytes)> {
    let ext = path.extension()?.to_str()?;
    if !path.is_absolute()
        || !["md", "markdown", "json"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s))
    {
        return None;
    }
    // Start at the filesystem root so the link checks include every ancestor.
    #[cfg(windows)]
    if !matches!(path.components().next()?, std::path::Component::Prefix(p)
        if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return None;
    }
    let root = path.ancestors().last()?;
    let rel = path.strip_prefix(root).ok()?;
    let raw = path.to_str()?;
    #[cfg(windows)]
    let raw = &format!(
        "/{}{}",
        raw[..1].to_ascii_uppercase(),
        raw[1..].replace('\\', "/")
    );
    if raw.starts_with("//") || raw.contains(['\0', '\n', '\r']) {
        return None;
    }
    let data = crate::screenshots::bounded_bytes(root, rel, LIMIT).ok()?;
    if std::str::from_utf8(&data).ok()?.contains('\0') {
        return None;
    }
    // Same as the browser's decoded URL pathname, including / before drive letters.
    Some((format!("{:x}", Sha256::digest(raw.as_bytes())), data.into()))
}

pub(super) fn route(port: u16) -> MethodRouter {
    let files = std::env::var_os("CONSOLE_DOCUMENT_FILES").unwrap_or_default();
    let docs = Arc::new(
        std::env::split_paths(&files)
            .take(64)
            .filter_map(|path| snapshot(&path))
            .collect::<Documents>(),
    );
    get(move |Path(id): Path<String>, headers: HeaderMap| {
        let docs = docs.clone();
        async move { serve(&docs, port, &id, &headers) }
    })
}

fn serve(docs: &Documents, port: u16, id: &str, headers: &HeaderMap) -> Response {
    if !crate::mcp::host_ok(headers, port)
        || !headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "same-origin")
        || !headers.get("sec-fetch-dest").is_some_and(|v| v == "empty")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(data) = docs.get(id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
            (
                header::HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ],
        data.clone(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_files_only() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("a b.md");
        fs::write(&path, "# Test").unwrap();
        let (id, data) = snapshot(&path).unwrap();
        assert_eq!(data, "# Test");
        let other = dir.join("more.json");
        fs::write(&other, "{}").unwrap();
        let docs = Documents::from([(id.clone(), data)]);
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "localhost:4810".parse().unwrap());
        h.insert("sec-fetch-site", "same-origin".parse().unwrap());
        h.insert("sec-fetch-dest", "empty".parse().unwrap());
        let get = |key: &str, headers: &HeaderMap| serve(&docs, 4810, key, headers);
        fs::remove_file(&path).unwrap();
        assert!(snapshot(&path).is_none());
        assert_eq!(
            get(&id, &h).headers()["content-type"],
            "text/plain; charset=utf-8"
        );
        assert_eq!(get(&snapshot(&other).unwrap().0, &h).status(), 404);
        for (name, value) in [
            ("host", "bad:4810"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "image"),
        ] {
            let mut bad = h.clone();
            bad.insert(name, value.parse().unwrap());
            assert_eq!(get(&id, &bad).status(), 403);
        }
        for data in [vec![0xff], vec![0], vec![b'a'; LIMIT as usize + 1]] {
            fs::write(&path, data).unwrap();
            assert!(snapshot(&path).is_none());
        }
        fs::write(dir.join("x.txt"), "test").unwrap();
        assert!(snapshot(&dir.join("x.txt")).is_none());
        assert!(snapshot(&dir.join("sub/../more.json")).is_none());
        let alias = dir.join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir, &alias).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&alias)
                .arg(dir)
                .status()
                .unwrap()
                .success()
        );
        assert!(snapshot(&alias.join("more.json")).is_none());
    }
}
