//! Agent Console: a local web console that runs Claude Code and Grok agents as a
//! tree of tabs. Two processes share this library:
//! - `agent-console-host` (src/bin/host.rs): the long-lived engine host that owns
//!   the manager actor, the agent child processes and the state on disk;
//! - `agent-console` (src/main.rs): the stateless web server, restartable at any
//!   time (hot reload), attached to the host over a loopback link.
pub mod agents;
pub mod approvals;
pub mod automation;
pub mod bus;
pub mod cleanup;
pub mod closeout;
pub mod config;
pub mod context;
pub mod engines;
pub mod health;
pub mod history;
pub mod host;
pub mod ipc;
pub mod link;
pub mod mcp;
pub mod metrics;
pub mod notify;
pub mod protocol;
pub mod routines;
pub mod sections;
pub mod server;
pub mod skills;
pub mod store;
pub mod tasks;
pub mod updater;
pub mod workdir;

/// Builds the tokio runtime both binaries use: one thread by default (tightest
/// latency tails), `WORKER_THREADS=n` for a pool.
pub fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    let threads: usize = std::env::var("WORKER_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    if threads <= 1 {
        tokio::runtime::Builder::new_current_thread().enable_all().build()
    } else {
        tokio::runtime::Builder::new_multi_thread().worker_threads(threads).enable_all().build()
    }
}

pub fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_target(false)
        .compact()
        .try_init();
}
