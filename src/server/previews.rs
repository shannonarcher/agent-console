//! A trusted operator publishes a bounded snapshot. Updates replace it atomically.
//! Agent screenshots use separate content IDs. HTTP never accepts a source path.
use parking_lot::RwLock;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;

const MAX_BUNDLE: u64 = 32 * 1024 * 1024;
const MAX_PACK: u64 = 512 * 1024 * 1024;
type Images = HashMap<String, Bytes>;

pub(crate) fn png_ok(png: &[u8]) -> bool {
    if png.len() < 45
        || png.len() > 8 * 1024 * 1024
        || !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || !png.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82")
    {
        return false;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    (1..=8192).contains(&width) && (1..=8192).contains(&height) && width * height <= 16_777_216
}

fn mp4_ok(data: &[u8]) -> bool {
    data.len() >= 24
        && data.len() <= 256 * 1024 * 1024
        && &data[4..8] == b"ftyp"
        && matches!(
            &data[8..12],
            b"isom" | b"iso2" | b"mp41" | b"mp42" | b"avc1"
        )
        && (16..=data.len()).contains(&(u32::from_be_bytes(data[..4].try_into().unwrap()) as usize))
}

// Packed bytes avoid base64 overhead for video. Each entry has a 64-byte URL
// digest in hex and a big-endian u32 byte count. No source paths are stored.
fn unpack(mut data: Bytes) -> anyhow::Result<Images> {
    anyhow::ensure!(
        data.len() as u64 <= MAX_PACK && data.starts_with(b"ACMEDIA1"),
        "invalid preview pack"
    );
    let _ = data.split_to(8);
    let mut assets = Images::new();
    while !data.is_empty() {
        anyhow::ensure!(
            data.len() >= 68 && assets.len() < 1024,
            "invalid preview record"
        );
        let header = data.split_to(68);
        let id = std::str::from_utf8(&header[..64])?;
        let len = u32::from_be_bytes(header[64..].try_into()?) as usize;
        anyhow::ensure!(
            id.bytes().all(|c| c.is_ascii_hexdigit()) && len <= data.len(),
            "invalid preview record"
        );
        let value = data.split_to(len);
        anyhow::ensure!(png_ok(&value) || mp4_ok(&value), "unsupported snapshot");
        anyhow::ensure!(
            assets.insert(id.to_owned(), value).is_none(),
            "duplicate preview"
        );
    }
    Ok(assets)
}

fn parse(data: &[u8]) -> anyhow::Result<Images> {
    anyhow::ensure!(data.len() as u64 <= MAX_BUNDLE, "preview bundle too large");
    let encoded: HashMap<String, String> = serde_json::from_slice(data)?;
    let mut images = Images::new();
    for (id, value) in encoded {
        anyhow::ensure!(
            id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid preview id"
        );
        let png = STANDARD.decode(value)?;
        anyhow::ensure!(png_ok(&png), "invalid PNG");
        images.insert(id, png.into());
    }
    Ok(images)
}

fn stamp(path: &FsPath) -> Option<(std::time::SystemTime, u64)> {
    let m = path.symlink_metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return None;
        } // reparse point
    }
    if !m.is_file() || m.len() > MAX_PACK {
        return None;
    }
    Some((m.modified().ok()?, m.len()))
}

fn load(path: &FsPath) -> anyhow::Result<Images> {
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_PACK + 1)
        .read_to_end(&mut data)?;
    if data.starts_with(b"ACMEDIA1") {
        unpack(data.into())
    } else {
        parse(&data)
    }
}

pub(super) fn route(local: bool, port: u16, state: PathBuf) -> anyhow::Result<MethodRouter<super::AppState>> {
    let images = Arc::new(RwLock::new(Images::new()));
    if local {
        let path = std::env::var_os("CONSOLE_PREVIEW_BUNDLE")
            .map(PathBuf::from)
            .unwrap_or(std::env::current_exe()?.with_file_name("chat-media.pack"));
        let cache = images.clone();
        // The reader is independent of HTTP. Missing or invalid packs revoke access.
        let mut previous = stamp(&path);
        if previous.is_some() {
            *cache.write() = load(&path).unwrap_or_default();
        }
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let next = stamp(&path);
                if previous == next {
                    continue;
                }
                previous = next;
                let file = path.clone();
                let fresh = tokio::task::spawn_blocking(move || {
                    next.and_then(|_| load(&file).ok()).unwrap_or_default()
                })
                .await
                .unwrap_or_default();
                *cache.write() = fresh;
            }
        });
    }
    Ok(get(
        move |Path(id): Path<String>, headers: HeaderMap| {
            let state = state.clone();
            let images = images.clone();
            async move {
                if local && let Some(hash) = id.strip_prefix("png-") {
                    if !crate::mcp::host_ok(&headers, port)
                        || !headers.get("sec-fetch-site").is_some_and(|v| v == "same-origin")
                        || !headers.get("sec-fetch-dest").is_some_and(|v| v == "image") {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    let hash = hash.to_owned();
                    let file = tokio::task::spawn_blocking(move || crate::screenshots::read(&state, &hash)).await;
                    let Ok(Some(bytes)) = file else { return StatusCode::NOT_FOUND.into_response() };
                    return serve(&Images::from([(id.clone(), bytes.into())]), port, &id, &headers);
                }
                serve(&images.read(), port, &id, &headers)
            }
        },
    ))
}

fn byte_range(value: &str, len: usize) -> Option<std::ops::Range<usize>> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    if start.is_empty() {
        let suffix = end.parse::<usize>().ok()?;
        return (suffix > 0).then(|| len.saturating_sub(suffix)..len);
    }
    let start = start.parse::<usize>().ok()?;
    let end = if end.is_empty() {
        len
    } else {
        end.parse::<usize>().ok()?.saturating_add(1).min(len)
    };
    (start < end).then_some(start..end)
}

fn serve(images: &Images, port: u16, id: &str, headers: &HeaderMap) -> Response {
    let is = |name: &str, expected: &str| headers.get(name).is_some_and(|v| v == expected);
    if !crate::mcp::host_ok(headers, port)
        || !is("sec-fetch-site", "same-origin")
        || !(is("sec-fetch-dest", "image") || is("sec-fetch-dest", "video"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(image) = images.get(id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let video = mp4_ok(image);
    if video != is("sec-fetch-dest", "video") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let len = image.len();
    let mut body = image.clone();
    let mut partial = None;
    if video && let Some(req) = headers.get(header::RANGE) {
        let Some(r) = req.to_str().ok().and_then(|v| byte_range(v, len)) else {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{len}"))],
            )
                .into_response();
        };
        partial = Some(format!("bytes {}-{}/{len}", r.start, r.end - 1));
        body = image.slice(r);
    }
    let mut response = (
        [
            (
                header::CONTENT_TYPE,
                if video { "video/mp4" } else { "image/png" },
            ),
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
        body,
    )
        .into_response();
    if video {
        response
            .headers_mut()
            .insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
    }
    if let Some(value) = partial {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response
            .headers_mut()
            .insert(header::CONTENT_RANGE, value.parse().unwrap());
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn registered_video_ranges_and_invalid_packs() {
        let id = "e".repeat(64);
        let mut data = format!("ACMEDIA1{id}").into_bytes();
        data.extend_from_slice(&24u32.to_be_bytes());
        assert!(unpack(data.clone().into()).is_err());
        data.extend_from_slice(b"\0\0\0\x18ftypisom0000isommp42");
        let assets = unpack(data.clone().into()).unwrap();
        data[80] = b'<';
        assert!(unpack(data.into()).is_err());
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "localhost:4833".parse().unwrap());
        headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
        headers.insert("sec-fetch-dest", "video".parse().unwrap());
        let full = serve(&assets, 4833, &id, &headers);
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers()["content-type"], "video/mp4");
        assert_eq!(full.headers()["accept-ranges"], "bytes");
        for (range, expected) in [
            ("0-2", "0-2"),
            ("7-", "7-23"),
            ("-4", "20-23"),
            ("19-60", "19-23"),
        ] {
            headers.insert(header::RANGE, format!("bytes={range}").parse().unwrap());
            let r = serve(&assets, 4833, &id, &headers);
            assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(r.headers()["content-range"], format!("bytes {expected}/24"));
        }
        for range in ["24-", "9-7", "0-1,4-5", "-0", "oops"] {
            headers.insert(header::RANGE, format!("bytes={range}").parse().unwrap());
            assert_eq!(
                serve(&assets, 4833, &id, &headers).status(),
                StatusCode::RANGE_NOT_SATISFIABLE
            );
        }
        headers.insert("sec-fetch-dest", "image".parse().unwrap());
        assert_eq!(
            serve(&assets, 4833, &id, &headers).status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn only_registered_png_snapshots() {
        let key = "a".repeat(64);
        let bundle = |id: &str, value: &str| parse(json!({(id): value}).to_string().as_bytes());
        assert!(bundle(&key, PIXEL).is_ok());
        assert!(bundle("../file.png", PIXEL).is_err());
        assert!(bundle(&key, &STANDARD.encode("<svg onload='alert(1)'/>")).is_err());
        let mut png = STANDARD.decode(PIXEL).unwrap();
        png[16] = 255;
        assert!(bundle(&key, &STANDARD.encode(png)).is_err());
    }

    #[test]
    fn only_same_origin_image_subrequests() {
        let id = "a".repeat(64);
        let images = parse(json!({(&id): PIXEL}).to_string().as_bytes()).unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "127.0.0.1:4810".parse().unwrap());
        h.insert("sec-fetch-site", "same-origin".parse().unwrap());
        h.insert("sec-fetch-dest", "image".parse().unwrap());
        let res = serve(&images, 4810, &id, &h);
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "image/png");
        assert_eq!(res.headers()["cache-control"], "private, no-store");
        for bad in [
            "../secret",
            "file:///etc/passwd",
            "%2e%2e%2fsecret",
            &"b".repeat(64),
        ] {
            assert_eq!(
                serve(&images, 4810, bad, &h).status(),
                StatusCode::NOT_FOUND
            );
        }
        for (header, value) in [
            ("host", "other.test:4810"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "document"),
        ] {
            let mut changed = h.clone();
            changed.insert(header, value.parse().unwrap());
            assert_eq!(
                serve(&images, 4810, &id, &changed).status(),
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            serve(&images, 4810, &id, &HeaderMap::new()).status(),
            StatusCode::FORBIDDEN
        );
    }
}
