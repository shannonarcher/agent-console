//! The stateless web front: static files, /healthz, /metrics, /mcp, /ws and
//! /admin/shutdown. Every browser frame comes from the engine host over the link;
//! this process can be rebuilt and restarted at any time without touching agents.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::serve::ListenerExt;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::sync::mpsc;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::config::Config;
use crate::link::HostLink;

pub(crate) mod previews;
mod documents;
pub mod uploads;
pub(crate) mod client_tokens;

#[derive(Clone)]
pub struct AppState {
    pub link: HostLink,
    pub bcast: crate::fanout::Fanout,
    pub engines: Vec<String>,
    pub host: String,
    pub port: u16,
    pub mcp_token: Arc<str>,
    pub started: Instant,
}

pub async fn serve(cfg: Config, mut state: AppState) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind((cfg.host.as_str(), cfg.port)).await?;
    let addr = listener.local_addr()?;
    state.port = addr.port(); // PORT=0 picks a free port; the origin check needs the real one
    // Every accepted socket gets TCP_NODELAY so small frames go out immediately.
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    state.link.set_mcp_endpoint(format!("http://{}:{}/mcp", cfg.host, addr.port()), state.mcp_token.to_string());
    let app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/healthz", get(healthz))
        .route("/hooks/{id}", post(webhook))
        .route("/metrics", get(metrics))
        .route("/admin/shutdown", post(shutdown))
        .fallback_service(ServeDir::new(&cfg.static_dir).append_index_html_on_directories(true))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-cache")))
        .route("/chat-preview/{id}", previews::route(addr.ip().is_loopback(), addr.port(), cfg.state_dir.clone())?)
        .route("/mcp", post(crate::mcp::handle).get(|| async { StatusCode::METHOD_NOT_ALLOWED })
            .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))))
        .route("/admin/mcp-tokens", post(client_tokens::manage)
            .layer(axum::extract::DefaultBodyLimit::max(1024)))
        .layer(axum::Extension(client_tokens::Store::new(&cfg.state_dir, addr)))
        .with_state(state.clone());

    let app = if addr.ip().is_loopback() {
        app.route("/admin/projects-dir", get(projects_dir).post(change_projects_dir)
            .layer::<_, std::convert::Infallible>(axum::extract::DefaultBodyLimit::max(16 * 1024))
            .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
            .with_state(state.clone()))
            .route("/chat-document/{id}", documents::route(addr.port()))
            .route("/chat-upload", post(uploads::upload).layer(axum::extract::DefaultBodyLimit::max(uploads::MAX_BODY)).with_state(state.clone()))
    } else { app };

    if cfg.watch_static {
        tokio::spawn(watch_static(cfg.static_dir.clone(), state.bcast.clone()));
    }

    println!(
        "Agent Console (rust) listening on http://{}:{}  (state: {}, engines: {}, host: {})",
        cfg.host,
        addr.port(),
        cfg.state_dir.display(),
        state.engines.join(", "),
        state.link.addr().unwrap_or_default()
    );
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            // Only this process stops; the engine host and its agents keep running.
            std::process::exit(0);
        })
        .await?;
    Ok(())
}

/// Pushes a reload hint to browsers when a frontend file changes (no server restart).
async fn watch_static(dir: PathBuf, bcast: crate::fanout::Fanout) {
    let snapshot = |dir: &PathBuf| -> HashMap<String, SystemTime> {
        let mut m = HashMap::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                if let Ok(md) = e.metadata() {
                    if md.is_file() {
                        if let Ok(t) = md.modified() {
                            m.insert(e.file_name().to_string_lossy().to_string(), t);
                        }
                    }
                }
            }
        }
        m
    };
    let mut last = snapshot(&dir);
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let now = snapshot(&dir);
        let changed: Vec<String> = now.iter().filter(|(k, t)| last.get(*k) != Some(t)).map(|(k, _)| k.clone()).collect();
        if !changed.is_empty() {
            // Wait for the write to settle before telling the browser.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let settled = snapshot(&dir);
            if settled != now {
                last = now;
                continue;
            }
            last = settled;
            bcast.send((0, Utf8Bytes::from(json!({"type": "reload", "files": changed}).to_string())));
        }
    }
}

async fn healthz(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "ok": true,
        "app": "Agent Console",
        "impl": "rust",
        "role": "web",
        "host": s.link.addr(),
        "host_connected": s.link.connected(),
        "host_reconnects": s.link.reconnects(),
        "uptime_s": s.started.elapsed().as_secs(),
        // what the web server holds for its browsers right now (B24)
        "fanout": {"queued_bytes": s.bcast.queued().0, "browsers": s.bcast.queued().1},
        "engines": s.engines,
        "version": crate::updater::current(),
    }))
}

async fn metrics(State(s): State<AppState>) -> Response {
    let mut v = s.link.metrics().await;
    if let Some(o) = v.as_object_mut() {
        o.insert("web".into(), json!({"host_connected": s.link.connected(), "host_reconnects": s.link.reconnects(), "uptime_s": s.started.elapsed().as_secs()}));
    }
    Json(v).into_response()
}

/// Webhook routine deliveries: `POST /hooks/{id}`, HMAC-SHA256 signed (`X-Hub-Signature-256:
/// sha256=<hex>`) or carrying the secret (`X-Routine-Secret`). The host checks it against
/// the routine's secret and fires the routine with the body; the status says what happened.
async fn webhook(State(s): State<AppState>, axum::extract::Path(id): axum::extract::Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if body.len() > 1024 * 1024 {
        return (StatusCode::PAYLOAD_TOO_LARGE, "payload over 1 MB").into_response();
    }
    let sig = ["x-hub-signature-256", "x-signature-256"]
        .iter()
        .find_map(|h| headers.get(*h).and_then(|v| v.to_str().ok()))
        .unwrap_or("")
        .to_string();
    // or the secret itself: X-Routine-Secret, or Authorization: Bearer <secret>
    let secret = headers
        .get("x-routine-secret")
        .and_then(|v| v.to_str().ok())
        .map(String::from)
        .or_else(|| headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(String::from))
        .unwrap_or_default();
    let args = json!({"id": id, "body": String::from_utf8_lossy(&body), "signature": sig, "secret": secret});
    match s.link.mcp(None, "_webhook", args).await {
        Ok(_) => (StatusCode::ACCEPTED, "accepted").into_response(),
        Err(e) => {
            let code = e.get(..3).and_then(|c| c.parse::<u16>().ok()).and_then(|c| StatusCode::from_u16(c).ok()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let msg = if code == StatusCode::INTERNAL_SERVER_ERROR && e.get(..3).and_then(|c| c.parse::<u16>().ok()).is_none() { e.clone() } else { e.get(4..).unwrap_or("").to_string() };
            (code, msg).into_response()
        }
    }
}

/// Graceful stop for scripts. By default only this web process stops (hot reload);
/// `x-console-scope: all` also ends every agent and the engine host. The custom
/// header forces a CORS preflight, which keeps web pages from calling it.
async fn shutdown(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if headers.get("x-console-admin").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let all = headers.get("x-console-scope").and_then(|v| v.to_str().ok()) == Some("all");
    let link = s.link.clone();
    tokio::spawn(async move {
        if all {
            link.shutdown_host().await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::process::exit(0);
    });
    Json(json!({ "ok": true, "scope": if all { "all" } else { "web" } })).into_response()
}

fn same_origin(origin: &str, host: &str, port: u16) -> bool {
    let Some(rest) = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")) else { return false };
    let (h, p) = match rest.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || !p.contains(']') => (h, p.parse::<u16>().ok()),
        _ => (rest, None),
    };
    let local = |h: &str| h == "127.0.0.1" || h == "localhost" || h == "[::1]" || h == host;
    local(h) && p == Some(port)
}

async fn projects_dir(State(s): State<AppState>, headers: HeaderMap) -> Response {
    projects_request(s, headers, None).await
}

async fn change_projects_dir(State(s): State<AppState>, headers: HeaderMap, Json(args): Json<serde_json::Value>) -> Response {
    projects_request(s, headers, Some(args)).await
}

async fn projects_request(s: AppState, headers: HeaderMap, change: Option<serde_json::Value>) -> Response {
    if !crate::mcp::host_ok(&headers, s.port)
        || headers.get_all("sec-fetch-site").iter().any(|v| v != "same-origin")
        || headers.get_all(header::ORIGIN).iter().any(|o| !o.to_str().is_ok_and(|v| same_origin(v, &s.host, s.port)))
        || (change.is_some() && !headers.get("x-console-admin").is_some_and(|h| h == "1"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let tool = if change.is_some() { "set_projects_dir" } else { "get_projects_dir" };
    match s.link.mcp(None, tool, change.unwrap_or_else(|| json!({}))).await {
        Ok(data) => Json(data).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({"error": error}))).into_response(),
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State(s): State<AppState>, headers: HeaderMap) -> Response {
    // A browser page from another origin must not be able to drive agents
    // (cross-site websocket hijacking). Non-browser clients send no Origin.
    if let Some(o) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !same_origin(o, &s.host, s.port) {
            return (StatusCode::FORBIDDEN, "forbidden origin").into_response();
        }
    }
    ws.on_upgrade(move |socket| handle_socket(socket, s))
}

async fn handle_socket(socket: WebSocket, s: AppState) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Utf8Bytes>();
    let mut brx = s.bcast.subscribe();
    let id = s.link.client_open(tx.clone());
    tracing::debug!("websocket client {id} connected");

    // Live broadcast frames are held back until the host says which sequence its
    // replay covered ({"type":"attached","s":N}); then the ones after N are flushed.
    // That keeps replayed and live frames in order with no duplicates.
    let writer = tokio::spawn(async move {
        let mut gate = Gate::default();
        // Resilience: if the host's attach confirmation never shows up (link hiccup,
        // host restart), the gate opens anyway and the browser is told to refresh,
        // so a client can never sit forever with live frames held back.
        let gate_deadline = tokio::time::sleep(Duration::from_secs(3));
        tokio::pin!(gate_deadline);
        loop {
            let frame = tokio::select! {
                biased;
                _ = &mut gate_deadline, if !gate.is_open() => {
                    tracing::warn!("websocket client {id}: no attach confirmation within 3s; releasing held frames and asking for a resync");
                    let mut ok = sink.send(Message::Text(Utf8Bytes::from_static(r#"{"type":"resync"}"#))).await.is_ok();
                    for f in gate.open(0) {
                        if ok && sink.send(Message::Text(f)).await.is_err() {
                            ok = false;
                        }
                    }
                    if !ok {
                        break;
                    }
                    continue;
                }
                m = rx.recv() => match m {
                    Some(m) => {
                        if !gate.is_open() && m.as_str().starts_with("{\"type\":\"attached\"") {
                            let n = serde_json::from_str::<serde_json::Value>(m.as_str()).ok().and_then(|v| v["s"].as_u64()).unwrap_or(0);
                            let mut ok = true;
                            for f in gate.open(n) {
                                if sink.send(Message::Text(f)).await.is_err() {
                                    ok = false;
                                    break;
                                }
                            }
                            if !ok {
                                break;
                            }
                            continue;
                        }
                        m
                    }
                    None => break,
                },
                r = brx.recv() => match r {
                    Ok((seq, m)) => match gate.live(seq, m) {
                        Some(m) => m,
                        None => continue,
                    },
                    Err(crate::fanout::RecvError::Lagged) => {
                        // too far behind: drop the socket, so the browser reconnects and
                        // the host replays (or resyncs) it from its last sequence
                        tracing::warn!("websocket client {id} fell {} MB behind; closing it so it reconnects", crate::fanout::MAX_BACKLOG >> 20);
                        break;
                    }
                    Err(crate::fanout::RecvError::Closed) => break,
                },
            };
            if sink.send(Message::Text(frame)).await.is_err() {
                break;
            }
        }
    });

    // A browser announces its replay point with an attach op; any other first
    // message (or silence) means a fresh client, attached at "now".
    let mut attach_sent = false;
    let first_wait = tokio::time::sleep(Duration::from_millis(500));
    tokio::pin!(first_wait);
    loop {
        let msg = tokio::select! {
            m = stream.next() => match m { Some(Ok(m)) => m, _ => break },
            _ = &mut first_wait, if !attach_sent => {
                attach_sent = true;
                s.link.attach(id, 0);
                continue;
            }
        };
        match msg {
            Message::Text(t) => {
                let raw = t.as_str();
                if !attach_sent {
                    attach_sent = true;
                    if !raw.starts_with("{\"op\":\"attach\"") {
                        s.link.attach(id, 0);
                    }
                }
                if raw.starts_with("{\"op\":\"ping\"") {
                    // Clock calibration for the bench: answered here, without any hop.
                    let t0 = serde_json::from_str::<serde_json::Value>(raw).ok().and_then(|v| v.get("t0").and_then(|x| x.as_f64())).unwrap_or(0.0);
                    let _ = tx.send(Utf8Bytes::from(json!({"type": "pong", "t0": t0, "t": crate::protocol::now_ms_f64()}).to_string()));
                } else if raw.starts_with("{\"op\":\"attach\"") {
                    let since = serde_json::from_str::<serde_json::Value>(raw).ok().and_then(|v| v.get("since").and_then(|x| x.as_u64())).unwrap_or(0);
                    s.link.attach(id, since);
                } else if !s.link.op(id, raw.as_bytes()) {
                    let _ = tx.send(Utf8Bytes::from(json!({"type": "toast", "level": "error", "text": "engine host is not connected"}).to_string()));
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    s.link.client_close(id);
    writer.abort();
}

/// Orders one browser's frames after it (re)connects. Live broadcast frames are held until
/// the host says which sequence its replay covered (`open(n)`); then only frames after n
/// go out. Replayed frames and the attach marker arrive on the client's own channel and
/// live frames on the broadcast channel, so a live frame the replay already covered can
/// still arrive *after* the gate opened: those are dropped too, never sent twice.
#[derive(Default)]
struct Gate {
    attached: Option<u64>,
    held: Vec<(u64, Utf8Bytes)>,
}

impl Gate {
    fn is_open(&self) -> bool {
        self.attached.is_some()
    }

    /// A live broadcast frame: Some(frame) to send now, None if held or already replayed.
    /// Sequence 0 marks unsequenced frames (reload hints), which always pass.
    fn live(&mut self, seq: u64, frame: Utf8Bytes) -> Option<Utf8Bytes> {
        match self.attached {
            None => {
                if self.held.len() < 50_000 {
                    self.held.push((seq, frame));
                }
                None
            }
            Some(n) if seq != 0 && seq <= n => None,
            Some(_) => Some(frame),
        }
    }

    /// The replay covered everything up to `n` (0: nothing was replayed): the held frames
    /// after it, in order.
    fn open(&mut self, n: u64) -> Vec<Utf8Bytes> {
        self.attached = Some(n);
        self.held.drain(..).filter(|(seq, _)| *seq == 0 || *seq > n).map(|(_, f)| f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Gate;
    use axum::extract::ws::Utf8Bytes;

    fn f(s: &str) -> Utf8Bytes {
        Utf8Bytes::from(s.to_string())
    }

    #[test]
    fn gate_never_sends_a_replayed_frame_twice() {
        let mut g = Gate::default();
        // live 65 and 66 arrive before the host confirms the replay up to 66: held
        assert!(g.live(65, f("65")).is_none());
        assert!(g.live(66, f("66")).is_none());
        assert!(g.live(0, f("reload")).is_none());
        // replay covered 66: only unsequenced frames are released
        assert_eq!(g.open(66), vec![f("reload")]);
        // the race that made reconnect_during_fast_stream_is_contiguous flaky: a live frame
        // the replay covered shows up after the gate opened. It must not go out again.
        assert!(g.live(66, f("66 late")).is_none());
        assert_eq!(g.live(67, f("67")), Some(f("67")));
        assert_eq!(g.live(0, f("reload")), Some(f("reload")));
    }

    #[test]
    fn gate_after_timeout_releases_everything() {
        let mut g = Gate::default();
        g.live(5, f("5"));
        g.live(6, f("6"));
        assert_eq!(g.open(0), vec![f("5"), f("6")]);
        assert_eq!(g.live(7, f("7")), Some(f("7")));
    }

    use super::same_origin;

    #[test]
    fn origins() {
        assert!(same_origin("http://127.0.0.1:4811", "127.0.0.1", 4811));
        assert!(same_origin("http://localhost:4811", "127.0.0.1", 4811));
        assert!(!same_origin("http://127.0.0.1:4810", "127.0.0.1", 4811));
        assert!(!same_origin("http://evil.example", "127.0.0.1", 4811));
        assert!(!same_origin("http://evil.example:4811", "127.0.0.1", 4811));
    }
}
