//! The engine host's side of the loopback link: accepts web server connections,
//! turns their frames into manager messages and writes the manager's frames back.
//! The host is the long-lived process; web servers come and go.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

use crate::agents::ManagerMsg;
use crate::bus::Client;
use crate::config::Config;
use crate::ipc::{self, read_frame, OutFrame};
use crate::protocol::ClientOp;

pub async fn serve_host(cfg: &Config, mgr: mpsc::UnboundedSender<ManagerMsg>) -> anyhow::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", cfg.host_port)).await?;
    let port = listener.local_addr()?.port();
    let addr_file = cfg.state_dir.join("host.addr");
    std::fs::create_dir_all(&cfg.state_dir)?;
    std::fs::write(&addr_file, format!("127.0.0.1:{port}\n{}\n", std::process::id()))?;
    println!(
        "Agent Console engine host listening on 127.0.0.1:{port}  (state: {}, engines: {})",
        cfg.state_dir.display(),
        cfg.engines.join(", ")
    );

    let active = Arc::new(AtomicUsize::new(0));
    if cfg.host_idle_exit_secs > 0 {
        // Nobody attached for a while (tests, abandoned dev runs): stop cleanly.
        let active = active.clone();
        let mgr = mgr.clone();
        let addr_file = addr_file.clone();
        let limit = cfg.host_idle_exit_secs;
        tokio::spawn(async move {
            let mut idle = 0u64;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                idle = if active.load(Ordering::Relaxed) == 0 { idle + 1 } else { 0 };
                if idle >= limit {
                    shutdown_and_exit(&mgr, &addr_file).await;
                }
            }
        });
    }

    loop {
        let (sock, _) = listener.accept().await?;
        let _ = sock.set_nodelay(true);
        active.fetch_add(1, Ordering::Relaxed);
        let mgr = mgr.clone();
        let active = active.clone();
        let addr_file = addr_file.clone();
        tokio::spawn(async move {
            connection(sock, mgr, addr_file).await;
            active.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

async fn shutdown_and_exit(mgr: &mpsc::UnboundedSender<ManagerMsg>, addr_file: &std::path::Path) -> ! {
    let (tx, rx) = oneshot::channel();
    let _ = mgr.send(ManagerMsg::Shutdown(tx));
    let _ = tokio::time::timeout(Duration::from_secs(2), rx).await;
    // Agent processes got their stdin closed; give them a moment, then leave.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_file(addr_file);
    std::process::exit(0)
}

async fn connection(sock: TcpStream, mgr: mpsc::UnboundedSender<ManagerMsg>, addr_file: std::path::PathBuf) {
    let (rd, mut wr) = sock.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<OutFrame>();
    let (reply_tx, reply_rx) = oneshot::channel();
    if mgr.send(ManagerMsg::Connect { tx: tx.clone(), reply: reply_tx }).is_err() {
        return;
    }
    let Ok(conn_id) = reply_rx.await else { return };

    // Writer: everything queued right now goes out in one write.
    let writer = tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::with_capacity(1 << 16);
        while let Some(f) = rx.recv().await {
            buf.clear();
            f.encode(&mut buf);
            while let Ok(f) = rx.try_recv() {
                f.encode(&mut buf);
            }
            if wr.write_all(&buf).await.is_err() {
                break;
            }
        }
    });

    let mut rd = BufReader::with_capacity(1 << 16, rd);
    let mut clients: HashMap<u32, Client> = HashMap::new();
    loop {
        let f = match read_frame(&mut rd).await {
            Ok(f) => f,
            Err(_) => break,
        };
        match f.kind {
            ipc::K_CLIENT_OPEN => {
                let c = Client { id: f.client, tx: tx.clone() };
                clients.insert(f.client, c.clone());
                let _ = mgr.send(ManagerMsg::Hello(c));
            }
            ipc::K_CLIENT_CLOSE => {
                clients.remove(&f.client);
            }
            ipc::K_OP => {
                let Some(c) = clients.get(&f.client).cloned() else { continue };
                // A script may tag an op with `request_id`; replies to it echo the id. Looked
                // for only when present, so the browser's ops parse once as before.
                let request_id = if f.payload.windows(10).any(|w| w == b"request_id") {
                    serde_json::from_slice::<Value>(&f.payload).ok().and_then(|v| v.get("request_id").cloned()).filter(|v| !v.is_null())
                } else {
                    None
                };
                match serde_json::from_slice::<ClientOp>(&f.payload) {
                    Ok(op) => {
                        let _ = mgr.send(ManagerMsg::Op { client: c, op, request_id });
                    }
                    Err(e) => {
                        c.send(&json!({"type": "toast", "level": "error", "text": format!("bad op: {e}")}));
                        if let Some(rid) = request_id {
                            c.send(&json!({"type": "error", "request_id": rid, "text": format!("bad op: {e}")}));
                        }
                    }
                }
            }
            ipc::K_ATTACH => {
                if let Some(c) = clients.get(&f.client).cloned() {
                    let _ = mgr.send(ManagerMsg::Attach { client: c, since: f.seq });
                }
            }
            ipc::K_METRICS => {
                let (rtx, rrx) = oneshot::channel();
                let _ = mgr.send(ManagerMsg::Metrics(rtx));
                let tx = tx.clone();
                let req = f.seq;
                tokio::spawn(async move {
                    let v = rrx.await.unwrap_or_else(|_| json!({}));
                    let _ = tx.send(OutFrame::Reply { req, bytes: Bytes::from(v.to_string()) });
                });
            }
            ipc::K_MCP => {
                let req = f.seq;
                let p: Value = serde_json::from_slice(&f.payload).unwrap_or(Value::Null);
                let caller = p.get("caller").and_then(|c| c.as_str()).map(String::from);
                let tool = p.get("tool").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let args = p.get("args").cloned().unwrap_or_else(|| json!({}));
                let (rtx, rrx) = oneshot::channel();
                let _ = mgr.send(ManagerMsg::Mcp { caller, tool, args, reply: rtx });
                let tx = tx.clone();
                tokio::spawn(async move {
                    let v = match rrx.await {
                        Ok(Ok(v)) => json!({ "ok": v }),
                        Ok(Err(e)) => json!({ "err": e }),
                        Err(_) => json!({ "err": "engine host is shutting down" }),
                    };
                    let _ = tx.send(OutFrame::Reply { req, bytes: Bytes::from(v.to_string()) });
                });
            }
            ipc::K_MCP_ENDPOINT => {
                let p: Value = serde_json::from_slice(&f.payload).unwrap_or(Value::Null);
                if let (Some(url), Some(token)) = (p.get("url").and_then(|u| u.as_str()), p.get("token").and_then(|t| t.as_str())) {
                    let _ = mgr.send(ManagerMsg::McpEndpoint { url: url.into(), token: token.into() });
                }
            }
            ipc::K_SHUTDOWN => {
                // No new web server must find this host once the shutdown is acknowledged.
                let _ = std::fs::remove_file(&addr_file);
                let (rtx, rrx) = oneshot::channel();
                let _ = mgr.send(ManagerMsg::Shutdown(rtx));
                let _ = tokio::time::timeout(Duration::from_secs(2), rrx).await;
                let _ = tx.send(OutFrame::Reply { req: f.seq, bytes: Bytes::from_static(b"{}") });
                tokio::time::sleep(Duration::from_millis(200)).await;
                std::process::exit(0);
            }
            _ => {}
        }
    }
    let _ = mgr.send(ManagerMsg::Disconnect(conn_id));
    drop(tx);
    let _ = writer.await;
}
