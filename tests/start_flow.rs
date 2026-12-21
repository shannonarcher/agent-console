//! START: a console started like start.cmd (`agent-console >> web.log 2>&1`) can be started
//! again after a stop. The engine host outlives the web server on purpose, but must not
//! hold the web server's log open: the next `>> web.log` then failed ("being used by
//! another process") and the start script started nothing.
use std::time::Duration;

#[tokio::test]
async fn a_stopped_console_leaves_its_log_free() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().to_path_buf();
    let log = state.join("web.log");
    let exe = env!("CARGO_BIN_EXE_agent-console");
    let shell = |line: String| {
        #[cfg(windows)]
        let mut c = {
            use std::os::windows::process::CommandExt;
            let mut c = std::process::Command::new("cmd");
            c.raw_arg(format!("/d /c \"{line}\""));
            c.creation_flags(0x0800_0000);
            c
        };
        #[cfg(not(windows))]
        let mut c = {
            let mut c = std::process::Command::new("sh");
            c.arg("-c").arg(line);
            c
        };
        c.env("PORT", "0")
            .env("HOST_PORT", "0")
            .env("STATE_DIR", &state)
            .env("PROJECTS_DIR", state.join("projects"))
            .env("AGENT_CWD", state.join("projects"))
            .env("HOST_IDLE_EXIT_SECS", "3")
            .env("ENGINES", "mock")
            .env("UPDATE_BASE_URL", state.join("no-releases"))
            .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"));
        c
    };
    let mut started = shell(format!("\"{exe}\" >> \"{}\" 2>&1", log.display())).spawn().unwrap();
    // its address, from the log
    let mut base = None;
    for _ in 0..150 {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if let Some(i) = text.find("http://") {
            base = Some(text[i..].split_whitespace().next().unwrap().to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let base = base.expect("the console wrote its address to the log");
    assert!(state.join("host.addr").exists(), "its engine host runs");
    // stop the web server only; the host stays up for the next one
    let host = base.trim_start_matches("http://").to_string();
    let mut s = std::net::TcpStream::connect(&host).unwrap();
    use std::io::{Read, Write};
    s.write_all(format!("POST /admin/shutdown HTTP/1.1\r\nHost: {host}\r\nx-console-admin: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
    let _ = s.read_to_end(&mut Vec::new());
    let _ = tokio::task::spawn_blocking(move || started.wait()).await;
    assert!(state.join("host.addr").exists(), "the host outlives the web server");
    // the next start appends to the same log
    let ok = shell(format!("echo second start >> \"{}\"", log.display())).status().unwrap().success();
    assert!(ok, "the log is still held open by the engine host");
    // the host stops by itself when nobody attaches (HOST_IDLE_EXIT_SECS)
    for _ in 0..100 {
        if !state.join("host.addr").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// B20: a restart loop that runs the start command with its output piped (the logon task's
/// PowerShell `& cmd ... *>> log`) sees the command end as soon as the web server dies,
/// though the engine host lives on: the host must not hold the loop's pipe.
#[tokio::test]
async fn a_restart_loop_sees_the_web_server_end() {
    use tokio::io::AsyncReadExt;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().to_path_buf();
    let log = state.join("web.log");
    let exe = env!("CARGO_BIN_EXE_agent-console");
    let line = format!("\"{exe}\" >> \"{}\" 2>&1", log.display());
    #[cfg(windows)]
    let mut c = {
        let mut c = tokio::process::Command::new("cmd");
        c.raw_arg(format!("/d /c \"{line}\""));
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&line);
        c
    };
    c.env("PORT", "0")
        .env("HOST_PORT", "0")
        .env("STATE_DIR", &state)
        .env("PROJECTS_DIR", state.join("projects"))
        .env("AGENT_CWD", state.join("projects"))
        .env("HOST_IDLE_EXIT_SECS", "3")
        .env("ENGINES", "mock")
        .env("UPDATE_BASE_URL", state.join("no-releases"))
        .env("STATIC_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/static"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut loop_cmd = c.spawn().unwrap();
    let mut pipe = loop_cmd.stdout.take().unwrap();
    let mut base = None;
    for _ in 0..150 {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if let Some(i) = text.find("http://") {
            base = Some(text[i..].split_whitespace().next().unwrap().to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let base = base.expect("the console wrote its address to the log");
    // the web server goes (a crash, or a stop of the web server only); its host stays
    let host = base.trim_start_matches("http://").to_string();
    let mut s = std::net::TcpStream::connect(&host).unwrap();
    use std::io::{Read, Write};
    s.write_all(format!("POST /admin/shutdown HTTP/1.1\r\nHost: {host}\r\nx-console-admin: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
    let _ = s.read_to_end(&mut Vec::new());
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(5), pipe.read_to_end(&mut rest)).await;
    assert!(state.join("host.addr").exists(), "the host outlives the web server");
    assert!(ended.is_ok(), "the loop's pipe stayed open after the web server ended (held by its host)");
    let _ = tokio::time::timeout(Duration::from_secs(5), loop_cmd.wait()).await;
    for _ in 0..100 {
        if !state.join("host.addr").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
