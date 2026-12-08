//! One-shot model calls that write compaction summaries. They run off the actor in a
//! separate process of the agent's engine (`claude -p`, `grok -p`) with no tools, no MCP
//! servers and no saved session, so they never touch the agent's own conversation.
//! Anything that goes wrong is an Err: the caller falls back to the mechanical summary.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::{claude, grok, Registry};

pub struct SummaryJob {
    pub engine: String,
    pub model: String,
    /// Where the call runs (a scratch folder, so no project instructions are picked up).
    pub cwd: PathBuf,
    pub system: String,
    pub prompt: String,
}

impl Registry {
    /// The model that writes an agent's compaction summaries: COMPACT_MODEL when set,
    /// else a cheap fast model where the engine has one, else the agent's own model.
    pub fn summary_model(engine: &str, agent_model: &str, over: Option<&str>) -> String {
        if let Some(m) = over.filter(|m| !m.is_empty()) {
            return m.to_string();
        }
        match engine {
            "claude" => "haiku".into(),
            _ => agent_model.to_string(),
        }
    }

    pub async fn summarize(&self, job: SummaryJob, timeout: Duration) -> Result<String, String> {
        match tokio::time::timeout(timeout, self.summarize_once(job)).await {
            Ok(r) => r,
            Err(_) => Err(format!("timed out after {}s", timeout.as_secs())),
        }
    }

    async fn summarize_once(&self, job: SummaryJob) -> Result<String, String> {
        let (mut cmd, input) = match job.engine.as_str() {
            "claude" => {
                let bin = claude::find_claude(self.claude_bin.as_deref()).ok_or("claude CLI not found")?;
                let mut c = Command::new(bin);
                c.args(["-p", "--model", &job.model, "--output-format", "text", "--no-session-persistence", "--tools", "", "--strict-mcp-config", "--system-prompt", &job.system]);
                c.env_remove("CLAUDECODE").env_remove("CLAUDE_CODE_ENTRYPOINT");
                (c, job.prompt)
            }
            "grok" => {
                let bin = grok::find_grok(self.grok_bin.as_deref()).ok_or("grok CLI not found")?;
                let mut c = Command::new(bin);
                c.args(["-p", "-m", &job.model, "--output-format", "plain", "--tools", ""]);
                (c, format!("{}\n\n{}", job.system, job.prompt))
            }
            _ => return mock_summary(self.mock_step_ms, &job).await,
        };
        super::scrub_env(&mut cmd, &job.engine);
        let _ = std::fs::create_dir_all(&job.cwd);
        cmd.current_dir(&job.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("could not start the summary call: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(input.as_bytes()).await.map_err(|e| format!("could not send the summary prompt: {e}"))?;
        }
        let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no output");
            return Err(format!("exited with {}: {}", out.status, last.chars().take(300).collect::<String>()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// The mock engine's "model": the mechanical extract from the prompt, marked as written by
/// the mock. It fails when the prompt mentions "summaryfail" (to test the fallback).
async fn mock_summary(step_ms: u64, job: &SummaryJob) -> Result<String, String> {
    tokio::time::sleep(Duration::from_millis(step_ms * 4)).await;
    if job.prompt.to_lowercase().contains("summaryfail") {
        return Err("the mock summarizer was told to fail".into());
    }
    let extract = job
        .prompt
        .split_once(crate::context::EXTRACT_START)
        .and_then(|(_, rest)| rest.split_once(crate::context::EXTRACT_END))
        .map(|(e, _)| e.trim())
        .unwrap_or("");
    // drop the extract's own header line; the console adds one
    let body = extract.split_once("\n\n").map(|(_, b)| b).unwrap_or(extract);
    Ok(format!("Written by the mock summary model.\n\n{body}"))
}
