//! A delegated child's image stays available after the source disappears.
mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use serde_json::json;
use std::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn screenshot_in_child_and_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("projects/demo");
    fs::create_dir_all(&project).unwrap();
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
    fs::write(project.join("sample.png"), &png).unwrap();
    init_repo(&project);
    let srv = start_server(tmp.path(), "1").await;
    let mut ui = Browser::connect(&srv.base).await;
    ui.wait("hello", |m| m["type"] == "hello").await;
    ui.send(json!({"op":"spawn","engine":"mock","title":"Parent","main":true}))
        .await;
    let t = ui
        .wait("parent", |m| node_titled(m, "Parent").is_some())
        .await;
    let parent = node_titled(&t, "Parent").unwrap()["id"].as_str().unwrap();
    let child = call(&srv,Some(parent),"delegate",json!({"engine":"mock","project":"demo","brief":"fast echo ![after](sample.png)","title":"Screens"})).await.unwrap();
    let id = child["id"].as_str().unwrap();
    let msg = ui
        .wait("child", |m| {
            ev(m, id, "text") && m["event"]["screenshots"].is_array()
        })
        .await;
    let report = ui.wait("report", |m| ev(m, parent, "child_report")).await;
    let shots = &msg["event"]["screenshots"];
    assert_eq!(report["event"]["screenshots"], *shots);
    assert_eq!(shots[0]["alt"], "after");
    let path = std::path::Path::new(child["cwd"].as_str().unwrap()).join("sample.png");
    assert!(
        call(&srv, None, "show_image", json!({"path":path}))
            .await
            .is_err()
    );
    assert!(
        call(&srv, Some(parent), "show_image", json!({"path":path}))
            .await
            .is_err()
    );
    let reply = call(
        &srv,
        Some(id),
        "show_image",
        json!({"path":path,"alt":"QA"}),
    )
    .await
    .unwrap();
    assert_eq!(reply["attached"], true);
    let image = ui.wait("attached", |m| ev(m, id, "screenshot")).await;
    assert_eq!(image["event"]["screenshots"][0]["id"], shots[0]["id"]);
    fs::remove_file(path).unwrap();
    let host = srv.base.trim_start_matches("http://");
    let hash = shots[0]["id"].as_str().unwrap();
    for (site, expected) in [("same-origin", 200), ("cross-site", 403)] {
        let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
        stream.write_all(format!("GET /chat-preview/png-{hash} HTTP/1.1\r\nHost: {host}\r\nSec-Fetch-Dest: image\r\nSec-Fetch-Site: {site}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut data = Vec::new();
        stream.read_to_end(&mut data).await.unwrap();
        assert!(data.starts_with(format!("HTTP/1.1 {expected}").as_bytes()));
        assert_eq!(data.ends_with(&png), expected == 200);
    }
}
