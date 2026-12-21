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
pub mod facts;
pub mod fanout;
pub mod health;
pub mod history;
pub mod host;
pub mod ipc;
pub mod knowledge;
pub mod link;
pub mod mcp;
pub mod metrics;
pub mod notify;
pub mod protocol;
pub mod redact;
pub mod routines;
pub mod sections;
pub mod server;
mod screenshots;
pub mod skills;
pub mod standing;
pub mod store;
pub mod tasks;
pub mod updater;
pub mod workdir;

/// On Windows a child inherits every inheritable handle its parent has, not only its
/// stdio: whatever launched this process (cmd's `>> web.log`, a scheduled task's pipe, a
/// test harness's pipe) handed it handles, and the detached engine host (from the web
/// server) or the engine CLIs (from the host) would carry them on and hold them open after
/// this process is gone. The next `>>` to that log then fails, and a reader waiting for
/// the end of the pipe (a restart loop, a test) waits forever. Both binaries call this
/// first: no handle they were given reaches their children (START, B20). Rust duplicates
/// what a child really gets (its stdio) as inheritable when it spawns it.
#[cfg(windows)]
pub fn keep_std_handles_to_self() {
    type Handle = *mut std::ffi::c_void;
    unsafe extern "system" {
        fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    // handle values are small multiples of 4 in a fresh process; an unused value only makes
    // SetHandleInformation fail, which is ignored
    for v in (4..0x1_0000usize).step_by(4) {
        // SAFETY: only the inherit flag of this process's own handle table changes
        unsafe {
            SetHandleInformation(v as Handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

#[cfg(not(windows))]
pub fn keep_std_handles_to_self() {}

/// Waits up to `timeout` for process `pid` to exit: true when it is gone.
pub fn wait_process_exit(pid: u32, timeout: std::time::Duration) -> bool {
    #[cfg(windows)]
    {
        type Handle = *mut std::ffi::c_void;
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
            fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
            fn CloseHandle(h: Handle) -> i32;
        }
        const SYNCHRONIZE: u32 = 0x0010_0000;
        // SAFETY: a handle opened here is waited on and closed here; null means it is gone
        unsafe {
            let h = OpenProcess(SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true;
            }
            let r = WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
            CloseHandle(h);
            r == 0
        }
    }
    #[cfg(not(windows))]
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let alive = std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
            if !alive {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Kills a process and everything it started (`taskkill /T /F` on Windows, the process
/// group elsewhere). Best effort.
pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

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
