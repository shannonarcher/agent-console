//! `agent-console-host`: the long-lived engine host. Owns the manager actor, the
//! Claude/Grok/mock child processes, tree.json and the transcript logs, and serves
//! the loopback link that web servers attach to. Restart the web server as often
//! as you like; this process keeps every session alive.
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use agent_console::{agents, config, host};
use tokio::sync::mpsc;

fn main() -> anyhow::Result<()> {
    agent_console::keep_std_handles_to_self();
    agent_console::runtime()?.block_on(run())
}

async fn run() -> anyhow::Result<()> {
    agent_console::init_tracing();
    let cfg = config::Config::from_env();
    // Two web processes can both observe a stale host.addr after a crash.
    // Only one may read, claim and dispatch the saved turns.
    std::fs::create_dir_all(&cfg.state_dir)?;
    let owner = std::fs::File::create(cfg.state_dir.join("host.lock"))?;
    owner.try_lock()?;
    let agent_count = Arc::new(AtomicUsize::new(0));
    let manager = agents::Manager::new(&cfg, agent_count);
    let (mgr_tx, mgr_rx) = mpsc::unbounded_channel();
    tokio::spawn(manager.run(mgr_rx));
    host::serve_host(&cfg, mgr_tx).await
}
