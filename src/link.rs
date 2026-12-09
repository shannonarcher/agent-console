//! The web server's link to the engine host: one loopback TCP connection with
//! TCP_NODELAY. Broadcast frames from the host go straight to the browser
//! sockets as bytes; targeted frames go to one browser; requests (metrics, MCP,
//! shutdown) get a reply by id. If no host is running, one is spawned detached,
//! so a web restart never takes the agents with it.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::Utf8Bytes;
use bytes::Bytes;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::config::Config;
use crate::ipc::{self, encode, read_frame};

struct Inner {
    cfg: Config,
    bcast: broadcast::Sender<(u64, Utf8Bytes)>,
    writer: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    clients: Mutex<HashMap<u32, ClientEntry>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Bytes>>>,
    next_req: AtomicU64,
    next_client: AtomicU32,
    connected: AtomicBool,
    addr: Mutex<Option<String>>,
    mcp_endpoint: Mutex<Option<(String, String)>>,
    reconnects: AtomicU64,
    shutting_down: AtomicBool,
}

/// A browser socket known to this web server: its frame sender and the replay
/// point it asked for, re-sent to the host whenever the link is (re)established.
struct ClientEntry {
    tx: mpsc::UnboundedSender<Utf8Bytes>,
    since: Option<u64>,
}

#[derive(Clone)]
pub struct HostLink(Arc<Inner>);

impl HostLink {
    /// Connects to the engine host, starting one if none answers. Fails only when a
    /// host cannot be started at all; later disconnects are retried in the background.
    pub async fn start(cfg: &Config, bcast: broadcast::Sender<(u64, Utf8Bytes)>) -> anyhow::Result<HostLink> {
        let link = HostLink(Arc::new(Inner {
            cfg: cfg.clone(),
            bcast,
            writer: Mutex::new(None),
            clients: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            next_req: AtomicU64::new(1),
            next_client: AtomicU32::new(1),
            connected: AtomicBool::new(false),
            addr: Mutex::new(None),
            mcp_endpoint: Mutex::new(None),
            reconnects: AtomicU64::new(0),
            shutting_down: AtomicBool::new(false),
        }));
        let stream = link.connect_or_spawn().await?;
        link.install(stream);
        Ok(link)
    }

    pub fn connected(&self) -> bool {
        self.0.connected.load(Ordering::Relaxed)
    }

    pub fn addr(&self) -> Option<String> {
        self.0.addr.lock().clone()
    }

    pub fn reconnects(&self) -> u64 {
        self.0.reconnects.load(Ordering::Relaxed)
    }

    // ---- connecting ----
    async fn try_connect(addr: &str) -> Option<TcpStream> {
        match tokio::time::timeout(Duration::from_millis(500), TcpStream::connect(addr)).await {
            Ok(Ok(s)) => Some(s),
            _ => None,
        }
    }

    fn addr_file(&self) -> PathBuf {
        self.0.cfg.state_dir.join("host.addr")
    }

    fn read_addr_file(&self) -> Option<String> {
        std::fs::read_to_string(self.addr_file()).ok().and_then(|s| s.lines().next().map(|l| l.trim().to_string())).filter(|s| !s.is_empty())
    }

    async fn connect_or_spawn(&self) -> anyhow::Result<TcpStream> {
        if let Some(a) = &self.0.cfg.host_addr {
            if let Some(s) = Self::try_connect(a).await {
                *self.0.addr.lock() = Some(a.clone());
                return Ok(s);
            }
            anyhow::bail!("engine host at HOST_ADDR={a} does not answer");
        }
        let previous = std::fs::read_to_string(self.addr_file()).ok();
        if let Some(a) = self.read_addr_file() {
            if let Some(s) = Self::try_connect(&a).await {
                *self.0.addr.lock() = Some(a);
                return Ok(s);
            }
        }
        spawn_host(&self.0.cfg)?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let now = std::fs::read_to_string(self.addr_file()).ok();
            if now.is_some() && now != previous {
                if let Some(a) = self.read_addr_file() {
                    if let Some(s) = Self::try_connect(&a).await {
                        *self.0.addr.lock() = Some(a);
                        return Ok(s);
                    }
                }
            }
        }
        anyhow::bail!("engine host did not start (see {})", self.0.cfg.state_dir.join("host.log").display())
    }

    fn install(&self, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let (rd, mut wr) = stream.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        *self.0.writer.lock() = Some(tx);
        self.0.connected.store(true, Ordering::Relaxed);
        tracing::info!("attached to engine host at {}", self.addr().unwrap_or_default());

        // Tell the host where /mcp lives and re-register the browsers we still have.
        if let Some((url, token)) = self.0.mcp_endpoint.lock().clone() {
            self.send_frame(ipc::K_MCP_ENDPOINT, 0, 0, json!({ "url": url, "token": token }).to_string().as_bytes());
        }
        // Each browser is re-registered and re-attached at the replay point it asked
        // for; an attach sent while the link was down is therefore never lost.
        let entries: Vec<(u32, Option<u64>)> = self.0.clients.lock().iter().map(|(id, c)| (*id, c.since)).collect();
        for (id, since) in entries {
            self.send_frame(ipc::K_CLIENT_OPEN, id, 0, &[]);
            if let Some(since) = since {
                self.send_frame(ipc::K_ATTACH, id, since, &[]);
            }
        }

        tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::with_capacity(1 << 16);
            while let Some(first) = rx.recv().await {
                buf.clear();
                buf.extend_from_slice(&first);
                while let Ok(more) = rx.try_recv() {
                    buf.extend_from_slice(&more);
                }
                if wr.write_all(&buf).await.is_err() {
                    break;
                }
            }
        });

        let link = self.clone();
        tokio::spawn(async move {
            let mut rd = BufReader::with_capacity(1 << 16, rd);
            loop {
                match read_frame(&mut rd).await {
                    Ok(f) => link.dispatch(f),
                    Err(_) => break,
                }
            }
            link.on_disconnect().await;
        });
    }

    fn dispatch(&self, f: ipc::Frame) {
        match f.kind {
            ipc::K_BCAST => {
                if let Ok(t) = Utf8Bytes::try_from(f.payload) {
                    let _ = self.0.bcast.send((f.seq, t));
                }
            }
            ipc::K_TO => {
                if let Some(c) = self.0.clients.lock().get(&f.client) {
                    if let Ok(t) = Utf8Bytes::try_from(f.payload) {
                        let _ = c.tx.send(t);
                    }
                }
            }
            ipc::K_REPLY => {
                if let Some(tx) = self.0.pending.lock().remove(&f.seq) {
                    let _ = tx.send(f.payload);
                }
            }
            ipc::K_RESYNC => {
                if let Some(c) = self.0.clients.lock().get(&f.client) {
                    let _ = c.tx.send(Utf8Bytes::from_static(r#"{"type":"resync"}"#));
                }
            }
            _ => {}
        }
    }

    async fn on_disconnect(&self) {
        self.0.connected.store(false, Ordering::Relaxed);
        *self.0.writer.lock() = None;
        self.0.pending.lock().clear();
        if self.0.shutting_down.load(Ordering::Relaxed) {
            return; // the host was asked to stop; do not start another one
        }
        // The host restarted or went away: browsers refresh against the new one.
        let stale: Vec<mpsc::UnboundedSender<Utf8Bytes>> = self.0.clients.lock().values().map(|c| c.tx.clone()).collect();
        for tx in stale {
            let _ = tx.send(Utf8Bytes::from_static(r#"{"type":"host_down"}"#));
        }
        tracing::warn!("engine host link lost; reconnecting");
        let mut delay = Duration::from_millis(100);
        loop {
            tokio::time::sleep(delay).await;
            match self.connect_or_spawn().await {
                Ok(s) => {
                    self.0.reconnects.fetch_add(1, Ordering::Relaxed);
                    self.install(s);
                    // Every browser gets a fresh hello from the new host.
                    let txs: Vec<mpsc::UnboundedSender<Utf8Bytes>> = self.0.clients.lock().values().map(|c| c.tx.clone()).collect();
                    for tx in txs {
                        let _ = tx.send(Utf8Bytes::from_static(r#"{"type":"resync"}"#));
                    }
                    return;
                }
                Err(e) => tracing::warn!("engine host unavailable: {e}"),
            }
            delay = (delay * 2).min(Duration::from_secs(2));
        }
    }

    fn send_frame(&self, kind: u8, client: u32, seq: u64, payload: &[u8]) -> bool {
        let mut buf = Vec::with_capacity(ipc::HEADER + payload.len());
        encode(&mut buf, kind, client, seq, payload);
        match self.0.writer.lock().as_ref() {
            Some(w) => w.send(buf).is_ok(),
            None => false,
        }
    }

    // ---- browsers ----
    pub fn client_open(&self, tx: mpsc::UnboundedSender<Utf8Bytes>) -> u32 {
        let id = self.0.next_client.fetch_add(1, Ordering::Relaxed);
        self.0.clients.lock().insert(id, ClientEntry { tx, since: None });
        self.send_frame(ipc::K_CLIENT_OPEN, id, 0, &[]);
        id
    }

    pub fn client_close(&self, id: u32) {
        self.0.clients.lock().remove(&id);
        self.send_frame(ipc::K_CLIENT_CLOSE, id, 0, &[]);
    }

    pub fn op(&self, client: u32, raw: &[u8]) -> bool {
        self.send_frame(ipc::K_OP, client, 0, raw)
    }

    pub fn attach(&self, client: u32, since: u64) {
        if let Some(c) = self.0.clients.lock().get_mut(&client) {
            c.since = Some(since);
        }
        self.send_frame(ipc::K_ATTACH, client, since, &[]);
    }

    pub fn set_mcp_endpoint(&self, url: String, token: String) {
        *self.0.mcp_endpoint.lock() = Some((url.clone(), token.clone()));
        self.send_frame(ipc::K_MCP_ENDPOINT, 0, 0, json!({ "url": url, "token": token }).to_string().as_bytes());
    }

    // ---- requests ----
    async fn request(&self, kind: u8, payload: &[u8], timeout: Duration) -> Result<Bytes, String> {
        let req = self.0.next_req.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.0.pending.lock().insert(req, tx);
        if !self.send_frame(kind, 0, req, payload) {
            self.0.pending.lock().remove(&req);
            return Err("engine host is not connected".into());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(b)) => Ok(b),
            Ok(Err(_)) => Err("engine host link lost".into()),
            Err(_) => {
                self.0.pending.lock().remove(&req);
                Err("engine host did not answer".into())
            }
        }
    }

    pub async fn metrics(&self) -> Value {
        match self.request(ipc::K_METRICS, &[], Duration::from_secs(5)).await {
            Ok(b) => serde_json::from_slice(&b).unwrap_or(Value::Null),
            Err(e) => json!({ "error": e }),
        }
    }

    pub async fn mcp(&self, caller: Option<String>, tool: &str, args: Value) -> Result<Value, String> {
        let payload = json!({ "caller": caller, "tool": tool, "args": args }).to_string();
        // a draft-PR close-out runs the project's checks before it answers
        let wait = if tool == "open_draft_pr" { 30 * 60 } else { 60 };
        let b = self.request(ipc::K_MCP, payload.as_bytes(), Duration::from_secs(wait)).await?;
        let v: Value = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
        if let Some(err) = v.get("err").and_then(|e| e.as_str()) {
            return Err(err.to_string());
        }
        Ok(v.get("ok").cloned().unwrap_or(Value::Null))
    }

    /// Asks the host to end every agent and exit, then waits for the link to drop so a
    /// web server started right after cannot attach to the dying host.
    pub async fn shutdown_host(&self) -> bool {
        self.0.shutting_down.store(true, Ordering::Relaxed);
        let ok = self.request(ipc::K_SHUTDOWN, &[], Duration::from_secs(5)).await.is_ok();
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.connected() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        ok
    }
}

fn host_binary(cfg: &Config) -> anyhow::Result<PathBuf> {
    if let Some(b) = &cfg.host_bin {
        return Ok(PathBuf::from(b));
    }
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or_else(|| anyhow::anyhow!("no exe dir"))?;
    let name = if cfg!(windows) { "agent-console-host.exe" } else { "agent-console-host" };
    let p = dir.join(name);
    if p.is_file() {
        return Ok(p);
    }
    anyhow::bail!("engine host binary not found at {} (set HOST_BIN)", p.display())
}

/// Starts the engine host detached, logging to state/host.log. It outlives this process.
fn spawn_host(cfg: &Config) -> anyhow::Result<()> {
    let bin = host_binary(cfg)?;
    std::fs::create_dir_all(&cfg.state_dir)?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(cfg.state_dir.join("host.log"))?;
    let mut cmd = std::process::Command::new(&bin);
    cmd.env("STATE_DIR", &cfg.state_dir)
        .env("HOST_PORT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A hidden console of its own (not DETACHED_PROCESS: a detached host has no console,
        // so every console program it starts, such as git, would open a visible window).
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    let child = cmd.spawn()?;
    tracing::info!("started engine host {} (pid {})", bin.display(), child.id());
    Ok(())
}
