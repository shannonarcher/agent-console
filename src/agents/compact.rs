//! Compaction and the working context, run by the manager (the pure parts are in
//! context.rs). Compaction starts at a turn boundary, never mid-turn: after a turn that
//! ends at or above CONTEXT_COMPACT_PCT of the window, or when asked (MCP `compact`, the
//! rail). It takes a snapshot of what to summarize on the actor, then a model writes the
//! summary off the actor (engines/summarize.rs); the deterministic extract is the fallback.
//! While the summary is being written:
//! - at or above CONTEXT_HARD_PCT, anything sent waits in the queue until the compaction
//!   is applied, then goes out into the new session;
//! - below it, messages go out to the current session at once, and the compaction is
//!   applied at the next turn boundary.
//!
//! Applying it appends the summary to `<id>.compactions.jsonl`, records a visible
//! `compaction` row, and moves the agent to a new engine session that starts from the
//! working context. The jsonl is never rewritten.
use std::io::Write;
use std::time::Duration;

use serde_json::{json, Value};

use super::Manager;
use crate::context::{self, choose_tail, est_tokens, merge, render_summary, render_tail, tail_events, Compaction, SummaryState};
use crate::engines::summarize::SummaryJob;
use crate::engines::Registry;
use crate::protocol::now_ms;
use crate::store::seq_of;

/// The start of the answer when every turn is still in the verbatim tail.
const NOTHING_YET: &str = "nothing to compact yet";
/// The summary written from the events alone, with no model.
const MECHANICAL: &str = "mechanical";

/// What a compaction covers, fixed when it starts.
pub(super) struct CompactJob {
    token: u64,
    why: String,
    n: u64,
    prev_up: u64,
    up_to_seq: u64,
    tail_from_seq: u64,
    state: SummaryState,
    /// The deterministic summary, used when the model's is missing or unusable.
    mechanical: String,
    usage_before: u64,
    model: String,
}

/// A summary call finished (sent back to the actor).
pub struct CompactDone {
    pub node: String,
    pub token: u64,
    pub result: Result<String, String>,
}

/// A compaction whose summary is ready, waiting for the current turn to end.
pub(super) struct ReadyCompaction {
    job: CompactJob,
    summary: String,
    by: String,
}

impl Manager {
    /// The latest compaction of an agent (read from disk once, then cached).
    pub(super) fn latest_compaction(&mut self, id: &str) -> Option<Compaction> {
        if let Some(c) = self.compactions.get(id) {
            return c.clone();
        }
        let path = self.store.compactions_path(id);
        let last = std::fs::read_to_string(&path).ok().and_then(|s| s.lines().rev().find_map(|l| serde_json::from_str::<Compaction>(l).ok()));
        self.compactions.insert(id.to_string(), last.clone());
        last
    }

    pub(super) fn usage_pct(&self, id: &str) -> u64 {
        self.store.get(id).map(|n| n.usage.context * 100 / n.usage.window.max(1)).unwrap_or(0)
    }

    /// A compaction has started and not been applied yet.
    pub(super) fn compaction_pending(&self, id: &str) -> bool {
        self.rt.get(id).map(|r| r.compacting.is_some() || r.compact_ready.is_some()).unwrap_or(false)
    }

    /// Sends wait for the pending compaction: the context is at or above CONTEXT_HARD_PCT.
    pub(super) fn held_for_compaction(&self, id: &str) -> bool {
        self.compaction_pending(id) && self.usage_pct(id) >= self.hard_pct
    }

    /// At the end of a turn: apply a compaction whose summary is ready, or start one if it
    /// was asked for or the context is over the threshold.
    pub(super) fn compact_at_turn_end(&mut self, id: &str) {
        if let Some(ready) = self.rt.get_mut(id).and_then(|r| r.compact_ready.take()) {
            self.apply_compaction(id, ready);
            return;
        }
        let Some(n) = self.store.get(id) else { return };
        if n.readonly || self.compaction_pending(id) {
            return;
        }
        let asked = self.rt.get(id).map(|r| r.compact_requested).unwrap_or(false);
        let pct = self.usage_pct(id);
        if !asked && pct < self.compact_pct {
            return;
        }
        if let Some(r) = self.rt.get_mut(id) {
            r.compact_requested = false;
        }
        let why = if asked { "requested".to_string() } else { format!("context at {pct}%") };
        match self.compact(id, &why) {
            // too early to summarize: said when it was asked for, quiet when automatic
            Err(e) if e.starts_with(NOTHING_YET) => {
                if asked {
                    self.record(id, json!({"kind": "status", "text": e}));
                }
            }
            Err(e) => {
                self.record(id, json!({"kind": "error", "text": format!("compaction failed: {e}")}));
            }
            Ok(_) => {}
        }
    }

    /// The turn ended without a Stop (the process exited): apply a compaction waiting for it.
    pub(super) fn apply_ready_compaction(&mut self, id: &str) {
        if let Some(ready) = self.rt.get_mut(id).and_then(|r| r.compact_ready.take()) {
            self.apply_compaction(id, ready);
        }
    }

    /// Compact now if the agent is between turns, else when its turn ends.
    pub(super) fn request_compact(&mut self, id: &str) -> Result<Value, String> {
        let n = self.need(id)?;
        if n.readonly {
            return Err("subagent nodes are read-only".into());
        }
        if self.compaction_pending(id) {
            return Ok(json!({"compacting": true, "note": "a compaction is already under way"}));
        }
        if self.rt.get(id).map(|r| r.turn).unwrap_or(false) {
            self.rt.entry(id.to_string()).or_default().compact_requested = true;
            return Ok(json!({"scheduled": "at the end of the current turn"}));
        }
        self.compact(id, "requested")
    }

    /// Fixes what to fold into the rolling summary (everything older than the recent tail)
    /// and asks a model to write it. The result comes back as a CompactDone.
    pub(super) fn compact(&mut self, id: &str, why: &str) -> Result<Value, String> {
        let n = self.need(id)?;
        let window = n.usage.window.max(1);
        let prev = self.latest_compaction(id);
        let prev_up = prev.as_ref().map(|c| c.up_to_seq).unwrap_or(0);
        let k = prev.as_ref().map(|c| c.n).unwrap_or(0) + 1;
        let (state, up_to_seq, tail_from_seq, turns, nothing_older) = {
            let events = self.store.all(id);
            if !events.iter().any(|e| e.get("kind").and_then(|k| k.as_str()) == Some("user")) {
                return Err(NOTHING_YET.into());
            }
            let i = choose_tail(events, window);
            // never re-show what an earlier compaction already summarized
            let tail_from_seq = events.get(i).map(seq_of).unwrap_or_else(|| events.last().map(seq_of).unwrap_or(0) + 1).max(prev.as_ref().map(|c| c.tail_from_seq).unwrap_or(0));
            let slice: Vec<Value> = events.iter().filter(|e| seq_of(e) > prev_up && seq_of(e) < tail_from_seq).cloned().collect();
            // A summary covers the turns before the verbatim tail. With none there, asking a
            // model only gets a summary of nothing (describing its own folder). Asked for:
            // there is nothing to do yet. Over the threshold: the session still restarts on
            // the tail, with the mechanical summary and no model call.
            let nothing_older = !slice.iter().any(|e| e.get("kind").and_then(|k| k.as_str()) == Some("user"));
            if nothing_older && why == "requested" {
                let kept = events.iter().filter(|e| seq_of(e) >= tail_from_seq && e.get("kind").and_then(|k| k.as_str()) == Some("user")).count();
                return Err(format!("{NOTHING_YET}: all {kept} recent {} still kept word for word", if kept == 1 { "turn is" } else { "turns are" }));
            }
            let state = merge(prev.as_ref().map(|c| &c.state), &slice);
            let up_to_seq = prev_up.max(tail_from_seq.saturating_sub(1));
            (state, up_to_seq, tail_from_seq, render_tail(&slice), nothing_older)
        };
        let mechanical = render_summary(&state, k, up_to_seq);
        let model = if nothing_older { MECHANICAL.to_string() } else { Registry::summary_model(&n.engine, &n.model, self.compact_model.as_deref()) };
        self.compact_token += 1;
        let token = self.compact_token;
        let sj = SummaryJob {
            engine: n.engine.clone(),
            model: model.clone(),
            cwd: self.state_dir.join("summaries"),
            system: context::SUMMARY_SYSTEM.to_string(),
            prompt: context::summary_prompt(&n.title, prev.as_ref().map(|c| c.summary.as_str()), &mechanical, &turns),
        };
        let reply = json!({"compacting": true, "n": k, "up_to_seq": up_to_seq, "tail_from_seq": tail_from_seq, "turns_summarized": state.turns, "summary_model": model});
        let doing = if nothing_older { "no earlier turns to summarize".to_string() } else { format!("{model} is writing the summary") };
        self.record(id, json!({"kind": "status", "text": format!("compacting context ({why}); {doing}")}));
        let job = CompactJob { token, why: why.to_string(), n: k, prev_up, up_to_seq, tail_from_seq, state, mechanical, usage_before: n.usage.context, model };
        self.rt.entry(id.to_string()).or_default().compacting = Some(job);
        let (reg, tx, node, timeout) = (self.registry.clone(), self.compact_tx.clone(), id.to_string(), Duration::from_secs(self.compact_timeout_secs));
        if nothing_older {
            let _ = tx.send(CompactDone { node, token, result: Err(String::new()) });
            return Ok(reply);
        }
        tokio::spawn(async move {
            let result = reg.summarize(sj, timeout).await;
            let _ = tx.send(CompactDone { node, token, result });
        });
        Ok(reply)
    }

    /// A summary call came back: use it (or the mechanical summary), and apply the
    /// compaction now, or at the end of the turn in flight.
    pub(super) fn finish_compact(&mut self, done: CompactDone) {
        let id = done.node.as_str();
        let Some(r) = self.rt.get_mut(id) else { return };
        if r.compacting.as_ref().map(|j| j.token) != Some(done.token) {
            return; // the agent was deleted meanwhile
        }
        let job = r.compacting.take().unwrap();
        let in_turn = r.turn;
        if self.store.get(id).is_none() {
            return;
        }
        let model_text = match &done.result {
            Ok(t) => context::model_summary(t, job.n, job.state.turns, job.up_to_seq, &job.model).ok_or_else(|| "its answer did not have the summary's sections".to_string()),
            Err(e) => Err(e.clone()),
        };
        let (summary, by) = match model_text {
            Ok(s) => (s, job.model.clone()),
            Err(_) if job.model == MECHANICAL => (job.mechanical.clone(), MECHANICAL.to_string()),
            Err(e) => {
                self.record(id, json!({"kind": "status", "text": format!("the summary model ({}) failed: {e}; used the mechanical summary", job.model)}));
                (job.mechanical.clone(), MECHANICAL.to_string())
            }
        };
        let ready = ReadyCompaction { job, summary, by };
        if in_turn {
            self.rt.get_mut(id).unwrap().compact_ready = Some(ready);
            return;
        }
        self.apply_compaction(id, ready);
        // messages held back for this compaction go out into the new session
        if self.store.get(id).map(|n| !n.queue.is_empty()).unwrap_or(false) {
            self.flush_queue(id);
        }
    }

    /// Records the compaction and moves the agent to a new engine session that starts
    /// from the working context. The verbatim tail runs up to now, so turns that went out
    /// while the summary was being written are in it.
    fn apply_compaction(&mut self, id: &str, ready: ReadyCompaction) {
        let ReadyCompaction { job, summary, by } = ready;
        let Some(n) = self.store.get(id).cloned() else { return };
        let tail = render_tail(&tail_events(self.store.all(id), job.tail_from_seq));
        let profile = self.profile_prompt(&n);
        let wc = context::working_context(Some(&profile), Some(&summary), &tail, self.has_console_tools(&n.engine), false).unwrap_or_default();
        let usage_after = est_tokens(&wc);
        let c = Compaction {
            ts: now_ms(),
            up_to_seq: job.up_to_seq,
            summary: summary.clone(),
            tail_from_seq: job.tail_from_seq,
            usage_before: job.usage_before,
            usage_after,
            n: job.n,
            state: job.state.clone(),
            by: by.clone(),
        };
        let path = self.store.compactions_path(id);
        let written = serde_json::to_string(&c).map_err(|e| e.to_string()).and_then(|line| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut f| writeln!(f, "{line}"))
                .map_err(|e| format!("could not write {}: {e}", path.display()))
        });
        if let Err(e) = written {
            self.record(id, json!({"kind": "error", "text": format!("compaction failed: {e}")}));
            return;
        }
        self.compactions.insert(id.to_string(), Some(c));
        // The visible boundary in the transcript (and in the search index).
        self.record(
            id,
            json!({
                "kind": "compaction", "text": summary, "n": job.n, "why": job.why, "by": by,
                "from_seq": job.prev_up + 1, "up_to_seq": job.up_to_seq, "tail_from_seq": job.tail_from_seq, "turns": job.state.turns,
                "usage_before": job.usage_before, "usage_after": usage_after,
            }),
        );
        // A new engine session from the working context: end the old process, forget its session.
        let was_alive = self.alive(id);
        if let Some(h) = self.rt.get_mut(id).and_then(|r| r.handle.take()) {
            h.end();
        }
        if let Some(m) = self.store.get_mut(id) {
            m.session_id = None;
            m.context_mark = None;
            m.usage.context = usage_after;
        }
        self.touch(id);
        if was_alive {
            self.start(id, false);
        }
    }

    pub(super) fn has_console_tools(&self, engine: &str) -> bool {
        self.mcp.is_some() && (engine == "claude" || engine == "omp")
    }

    /// The compaction number the working context is built from (0: none yet).
    pub(super) fn context_n(&mut self, id: &str) -> u64 {
        self.latest_compaction(id).map(|c| c.n).unwrap_or(0)
    }

    /// Whether resuming this agent's engine session needs the working context again: not
    /// when that session was already given the one for the latest compaction.
    pub(super) fn needs_context_on_resume(&mut self, id: &str) -> bool {
        let k = self.context_n(id);
        let Some(n) = self.store.get(id) else { return false };
        match (&n.session_id, &n.context_mark) {
            (Some(sid), Some(mark)) => *mark != format!("{sid}#{k}"),
            _ => true,
        }
    }

    /// The working context for an engine session (None for an agent without history and
    /// without a profile to send): the latest compaction's summary and everything after
    /// its tail start verbatim (less than the compaction threshold, or it would have
    /// compacted again). Without a compaction yet: a summary built on the fly of whatever
    /// is older than the last 16 turns, and those turns.
    pub(super) fn working_context_for(&mut self, id: &str, profile: Option<&str>, resumed: bool) -> Option<String> {
        let n = self.store.get(id)?.clone();
        let prev = self.latest_compaction(id);
        let prev_up = prev.as_ref().map(|c| c.up_to_seq).unwrap_or(0);
        let tools = self.has_console_tools(&n.engine);
        let events = self.store.all(id);
        if !events.iter().any(|e| e.get("kind").and_then(|k| k.as_str()) == Some("user")) {
            return context::working_context(profile, None, "", tools, resumed);
        }
        let (summary, tail_from_seq) = match &prev {
            Some(c) => (Some(c.summary.clone()), c.tail_from_seq),
            None => {
                let i = choose_tail(events, n.usage.window.max(1));
                let tail_from_seq = events.get(i).map(seq_of).unwrap_or(u64::MAX);
                let older: Vec<Value> = events.iter().filter(|e| seq_of(e) > prev_up && seq_of(e) < tail_from_seq).cloned().collect();
                let summary = older
                    .iter()
                    .any(|e| e.get("kind").and_then(|k| k.as_str()) == Some("user"))
                    .then(|| render_summary(&merge(None, &older), 0, tail_from_seq.saturating_sub(1)));
                (summary, tail_from_seq)
            }
        };
        let tail = render_tail(&tail_events(events, tail_from_seq));
        context::working_context(profile, summary.as_deref(), &tail, tools, resumed)
    }
}
