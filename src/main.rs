//! `agent-console`: the web server. Stateless and restartable; everything that
//! matters lives in the engine host (`agent-console-host`), which this process
//! attaches to over a loopback link, starting one if none is running.
use std::sync::Arc;
use std::time::Instant;

use agent_console::{config, link, mcp, server};
use tokio::sync::broadcast;

fn main() -> anyhow::Result<()> {
    agent_console::runtime()?.block_on(run())
}

async fn run() -> anyhow::Result<()> {
    agent_console::init_tracing();
    let cfg = config::Config::from_env();
    let (bcast, _keep) = broadcast::channel::<(u64, axum::extract::ws::Utf8Bytes)>(8192);
    let link = link::HostLink::start(&cfg, bcast.clone()).await?;

    let mut engines: Vec<String> = cfg.engines.iter().filter(|e| ["claude", "grok"].contains(&e.as_str())).cloned().collect();
    engines.push("mock".into());
    let mcp_token: Arc<str> = mcp::load_or_create_token(&cfg.state_dir).into();
    let state = server::AppState {
        link,
        bcast,
        engines,
        host: cfg.host.clone(),
        port: cfg.port,
        mcp_token,
        started: Instant::now(),
    };
    server::serve(cfg, state).await
}
