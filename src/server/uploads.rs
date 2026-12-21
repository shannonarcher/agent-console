//! Local, same-origin binary uploads. The first line describes the following
//! byte ranges. Only the host chooses the destination, never the browser.
use super::{AppState, same_origin};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

const MIB: usize = 1024 * 1024;
pub const MAX_BODY: usize = 17 * MIB;

#[derive(Deserialize)]
struct Batch {
    node: String,
    text: String,
    files: Vec<Part>,
}
#[derive(Deserialize)]
struct Part {
    name: String,
    size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Image {
    path: String,
    relative: String,
    hash: String,
    mime: String,
}

fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if super::previews::png_ok(bytes) {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

impl Image {
    pub fn in_message(&self, text: &str) -> bool {
        text.lines()
            .any(|line| line.strip_prefix("- ") == Some(&self.relative))
    }

    // A queued file can change before delivery. Never inline replacement bytes.
    pub fn block(&self, engine: &str) -> Option<Value> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let path = Path::new(&self.path);
        let data = crate::screenshots::regular_bytes(
            path.parent()?.parent()?,
            &Path::new(path.parent()?.file_name()?).join(path.file_name()?),
        )
        .ok()?;
        if format!("{:x}", Sha256::digest(&data)) != self.hash {
            return None;
        }
        if engine == "codex" {
            return Some(json!({"type":"localImage","path":self.path}));
        }
        let encoded = STANDARD.encode(data);
        Some(if engine == "claude" {
            json!({"type":"image","source":{"type":"base64","media_type":self.mime,"data":encoded}})
        } else {
            json!({"type":"image","mimeType":self.mime,"data":encoded})
        })
    }
}

fn parse(body: Bytes) -> Result<(Batch, Bytes), &'static str> {
    let n = body
        .iter()
        .position(|&v| v == b'\n')
        .ok_or("Missing upload metadata")?;
    let batch: Batch = serde_json::from_slice(&body[..n]).map_err(|_| "Invalid upload metadata")?;
    let data = body.slice(n + 1..);
    if !(1..=8).contains(&batch.files.len()) || data.len() > 16 * MIB {
        return Err("Send up to 8 files and 16 MiB total");
    }
    let mut total = 0;
    for part in &batch.files {
        if part.size > 8 * MIB {
            return Err("Maximum file size is 8 MiB");
        }
        if part.name.is_empty()
            || part.name.len() > 255
            || part.name.contains(['/', '\\', ':'])
            || part.name.chars().any(char::is_control)
        {
            return Err("Invalid file name");
        }
        total += part.size;
    }
    if total != data.len() {
        return Err("Incomplete upload");
    }
    Ok((batch, data))
}

fn save(
    cwd: &str,
    batch: Batch,
    data: Bytes,
    native: bool,
) -> std::io::Result<(tempfile::TempDir, Value)> {
    let dir = tempfile::Builder::new()
        .prefix(".ac-files-")
        .tempdir_in(cwd)?;
    fs::write(dir.path().join(".gitignore"), b"*\n")?;
    let mut text = batch.text;
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str("Attached files (relative to the working directory):");
    let mut images = Vec::new();
    let mut offset = 0;
    for (i, part) in batch.files.iter().enumerate() {
        let bytes = &data[offset..offset + part.size];
        offset += part.size;
        let name: String = part
            .name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || "._- ".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .take(120)
            .collect();
        let name = format!("{}-{}", i + 1, name.trim_end_matches([' ', '.']));
        let path = dir.path().join(&name);
        use std::io::Write;
        fs::File::create_new(&path)?.write_all(bytes)?;
        let relative = format!(
            "{}/{}",
            dir.path().file_name().unwrap().to_string_lossy(),
            name
        );
        text.push_str(&format!("\n- {relative}"));
        if native
            && bytes.len() <= 4 * MIB
            && let Some(mime) = image_type(bytes)
        {
            images.push(Image {
                relative,
                path: path.to_string_lossy().into_owned(),
                hash: format!("{:x}", Sha256::digest(bytes)),
                mime: mime.into(),
            });
        }
    }
    Ok((
        dir,
        json!({"node":batch.node,"cwd":cwd,"text":text,"images":images}),
    ))
}

// A web-only upgrade can leave an older host serving existing sessions.
// Resolve destinations only from the host, even for path-only delivery.
fn legacy_cwd<'a>(agent: &'a Value, node: &str) -> Result<&'a str, String> {
    if agent["id"] == node
        && agent["readonly"] == false
        && agent["archived"] == false
        && let Some(cwd) = agent["cwd"].as_str()
        && Path::new(cwd).is_absolute()
    {
        return Ok(cwd);
    }
    Err("Open a writable agent to send files".into())
}

pub async fn upload(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !crate::mcp::host_ok(&headers, s.port)
        || !headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|o| same_origin(o, &s.host, s.port))
        || !headers.get("x-console-upload").is_some_and(|v| v == "1")
        || !headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "same-origin")
    {
        return Err((
            StatusCode::FORBIDDEN,
            "Local same-origin uploads only".into(),
        ));
    }
    let (batch, data) = parse(body).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    deliver(batch, data, |tool, args| s.link.mcp(None, tool, args)).await
}

async fn deliver<F>(
    batch: Batch,
    data: Bytes,
    call: impl Fn(&'static str, Value) -> F,
) -> Result<Json<Value>, (StatusCode, String)>
where
    F: Future<Output = Result<Value, String>>,
{
    let conflict = |e| (StatusCode::CONFLICT, e);
    let node = batch.node.clone();
    let target = json!({"node":node});
    let (cwd, legacy) = match call("_upload_target", target.clone()).await {
        Ok(v) => {
            let cwd = v
                .as_str()
                .filter(|p| Path::new(p).is_absolute())
                .ok_or_else(|| conflict("Upload unavailable".into()))?;
            (cwd.to_owned(), false)
        }
        Err(e) if e == "unknown tool: _upload_target" => {
            let agent = call("get_agent", target.clone()).await.map_err(conflict)?;
            (
                legacy_cwd(&agent, &node).map_err(conflict)?.to_owned(),
                true,
            )
        }
        Err(e) => return Err(conflict(e)),
    };
    let failure = || {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to save files in the agent folder".into(),
        )
    };
    let (dir, mut args) = tokio::task::spawn_blocking(move || save(&cwd, batch, data, !legacy))
        .await
        .map_err(|_| failure())?
        .map_err(|_| failure())?;
    if legacy {
        // Recheck the folder after disk I/O. Before dispatch, dropping dir
        // cleans up the batch if the agent disappeared or became read-only.
        let agent = call("get_agent", target).await.map_err(conflict)?;
        if args["cwd"] != legacy_cwd(&agent, &node).map_err(conflict)? {
            return Err(conflict("Agent folder changed".into()));
        }
        args = json!({"node":node,"text":args["text"].take()});
    }
    // The host may have received the message even if we lose its reply.
    // Keep the batch and never retry a dispatch.
    let _ = dir.keep();
    let tool = if legacy {
        "send_message"
    } else {
        "_send_upload"
    };
    let result = call(tool, args).await.map_err(conflict)?;
    if legacy {
        if result["ok"] != true {
            return Err(conflict("Upload was not acknowledged".into()));
        }
        return Ok(Json(json!({"sent":true,"path_only":true})));
    }
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    fn screenshots() -> (Batch, Bytes) {
        let png = STANDARD.decode(PIXEL).unwrap();
        let files = vec![json!({"name":"Screenshot.png","size":png.len()}); 2];
        let meta = json!({"node":"a1","text":"compare","files":files});
        let mut body = format!("{meta}\n").into_bytes();
        body.extend(png.repeat(2));
        parse(body.into()).unwrap()
    }

    #[tokio::test]
    async fn only_an_unknown_target_can_enable_legacy_delivery() {
        for error in [
            "engine host did not answer",
            "Open a writable agent to send files",
            "unknown tool: _send_upload",
        ] {
            let (batch, data) = screenshots();
            let result = deliver(batch, data, |tool, _| {
                assert_eq!(tool, "_upload_target");
                std::future::ready(Err(error.to_owned()))
            })
            .await;
            assert_eq!(result.unwrap_err().1, error);
        }
    }

    #[tokio::test]
    async fn ambiguous_send_keeps_both_files_without_retrying() {
        for legacy in [false, true] {
            let cwd = tempfile::tempdir().unwrap();
            let (batch, data) = screenshots();
            let sends = std::cell::Cell::new(0);
            let result = deliver(batch, data, |tool, args| {
                std::future::ready(match tool {
                    "_upload_target" if legacy => Err("unknown tool: _upload_target".into()),
                    "_upload_target" => Ok(json!(cwd.path())),
                    "get_agent" if legacy => {
                        Ok(json!({"id":"a1","cwd":cwd.path(),"archived":false,"readonly":false}))
                    }
                    _ => {
                        sends.set(sends.get() + 1);
                        if legacy {
                            assert_eq!(tool, "send_message");
                            assert!(args.get("images").is_none());
                        } else {
                            assert_eq!(tool, "_send_upload");
                            let images: Vec<Image> =
                                serde_json::from_value(args["images"].clone()).unwrap();
                            assert_eq!(images.len(), 2);
                            for image in images {
                                assert_eq!(image.block("codex").unwrap()["type"], "localImage");
                            }
                        }
                        Err("engine host did not answer".into())
                    }
                })
            })
            .await;
            assert_eq!(result.unwrap_err().1, "engine host did not answer");
            assert_eq!(sends.get(), 1);
            let dir = fs::read_dir(cwd.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            for i in 1..=2 {
                assert_eq!(
                    fs::read(dir.join(format!("{i}-Screenshot.png"))).unwrap(),
                    STANDARD.decode(PIXEL).unwrap()
                );
            }
        }
    }

    #[tokio::test]
    async fn revoked_legacy_access_discards_batch_before_dispatch() {
        let cwd = tempfile::tempdir().unwrap();
        let (batch, data) = screenshots();
        let checked = std::cell::Cell::new(false);
        let result = deliver(batch, data, |tool, _| {
            std::future::ready(match tool {
                "_upload_target" => Err("unknown tool: _upload_target".into()),
                "get_agent" => Ok(json!({"id":"a1","cwd":cwd.path(),"archived":false,"readonly":checked.replace(true)})),
                _ => panic!("unexpected dispatch to {tool}"),
            })
        }).await;
        assert_eq!(result.unwrap_err().1, "Open a writable agent to send files");
        assert_eq!(fs::read_dir(cwd.path()).unwrap().count(), 0);
    }

    #[test]
    fn legacy_destination_requires_the_exact_writable_agent() {
        let dir = tempfile::tempdir().unwrap();
        let agent = json!({"id":"a1","cwd":dir.path(),"archived":false,"readonly":false});
        assert_eq!(Path::new(legacy_cwd(&agent, "a1").unwrap()), dir.path());
        assert!(legacy_cwd(&agent, "a2").is_err());
        for (key, value) in [
            ("archived", json!(true)),
            ("readonly", json!(true)),
            ("readonly", Value::Null),
            ("cwd", json!("../not-absolute")),
        ] {
            let mut bad = agent.clone();
            bad[key] = value;
            assert!(legacy_cwd(&bad, "a1").is_err());
        }
    }

    #[test]
    fn rejects_paths_bad_lengths_and_large_batches() {
        for (name, size) in [
            ("../outside", 1),
            (r"C:\tmp\file", 1),
            ("a:b", 1),
            ("evil\nname", 1),
            ("short", 2),
            ("huge", 8 * MIB + 1),
        ] {
            let meta = json!({"node":"a1","text":"","files":[{"name":name,"size":size}]});
            assert!(parse(format!("{meta}\nx").into()).is_err());
        }
        let files = vec![json!({"name":"a","size":0}); 9];
        let meta = json!({"node":"a1","text":"","files":files});
        assert!(parse(format!("{meta}\n").into()).is_err());
    }

    #[test]
    fn upload_has_paths_and_native_image_inputs() {
        let cwd = tempfile::tempdir().unwrap();
        let mut data = STANDARD.decode(PIXEL).unwrap();
        let meta = json!({"node":"a1","text":"inspect","files":[{"name":"a.png","size":data.len()},{"name":"a.png","size":3}]});
        let mut body = format!("{meta}\n").into_bytes();
        body.append(&mut data);
        body.extend_from_slice(b"log");
        let (batch, data) = parse(body.into()).unwrap();
        let (dir, args) = save(cwd.path().to_str().unwrap(), batch, data, true).unwrap();
        assert_eq!(fs::read(dir.path().join("2-a.png")).unwrap(), b"log");
        let images: Vec<Image> = serde_json::from_value(args["images"].clone()).unwrap();
        assert_eq!(images.len(), 1);
        let image = &images[0];
        assert!(image.in_message(args["text"].as_str().unwrap()));
        assert!(!image.in_message("some other turn"));
        assert_eq!(image.block("codex").unwrap()["type"], "localImage");
        assert_eq!(image.block("claude").unwrap()["source"]["data"], PIXEL);
        assert_eq!(image.block("omp").unwrap()["data"], PIXEL);
        assert_eq!(image.block("grok").unwrap()["mimeType"], "image/png");
        fs::write(dir.path().join("1-a.png"), b"replacement").unwrap();
        assert!(image.block("claude").is_none());
    }
}
