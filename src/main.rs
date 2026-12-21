//! `agent-console`: the web server. Stateless and restartable; everything that
//! matters lives in the engine host (`agent-console-host`), which this process
//! attaches to over a loopback link, starting one if none is running.
use std::sync::Arc;
use std::time::Instant;

use agent_console::{config, link, mcp, server};


const USAGE: &str = "usage: agent-console [--stop [--web]] [--version] [--help]

  (no flags)    start the web server (and the engine host if none is running)
  --stop        stop the web server and the engine host (ends every agent process)
  --stop --web  stop only the web server; agents keep running
  --version     print the version

Configuration comes from environment variables (PORT, HOST, STATE_DIR, ...); see README.md.";

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    // the self-updater: swap the install, restart, health-check, roll back (updater.rs)
    if args.first().map(String::as_str) == Some("--apply-update") {
        std::process::exit(agent_console::updater::apply_main(args.get(1).map(String::as_str).unwrap_or("")));
    }
    if has("--help") || has("-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if has("--version") || has("-V") {
        println!("agent-console {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if has("--stop") {
        return stop(has("--web"));
    }
    if let Some(a) = args.first() {
        anyhow::bail!("unknown argument {a:?}\n\n{USAGE}");
    }
    agent_console::keep_std_handles_to_self();
    agent_console::runtime()?.block_on(run())
}

/// `--stop`: the same request as `bun run stop`, so stopping needs neither Bun nor curl.
fn stop(web_only: bool) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    let cfg = config::Config::from_env();
    let host = if cfg.host == "0.0.0.0" { "127.0.0.1" } else { cfg.host.as_str() };
    let addr = format!("{host}:{}", cfg.port);
    let mut conn = match std::net::TcpStream::connect(&addr) {
        Ok(c) => c,
        Err(e) => {
            println!("nothing listening on {addr} ({e})");
            return Ok(());
        }
    };
    conn.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let scope = if web_only { "" } else { "x-console-scope: all\r\n" };
    write!(
        conn,
        "POST /admin/shutdown HTTP/1.1\r\nHost: {addr}\r\nx-console-admin: 1\r\n{scope}Content-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    let mut reply = String::new();
    let _ = conn.read_to_string(&mut reply);
    let status = reply.lines().next().unwrap_or("no reply");
    let body = reply.split("\r\n\r\n").nth(1).unwrap_or("").trim();
    println!("shutdown ({}): {status} {body}", if web_only { "web" } else { "all" });
    Ok(())
}

async fn run() -> anyhow::Result<()> {
    agent_console::init_tracing();
    let cfg = config::Config::from_env();
    // host frames to the browsers: nothing is kept once they have them (fanout.rs, B24)
    let bcast = agent_console::fanout::Fanout::default();
    let link = link::HostLink::start(&cfg, bcast.clone()).await?;

    let mut engines: Vec<String> = cfg.engines.iter().filter(|e| ["claude", "codex", "grok", "omp", "antigravity"].contains(&e.as_str())).cloned().collect();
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
