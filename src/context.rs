//! Working context and compaction (pure functions; the manager runs them, see
//! agents/compact.rs).
//!
//! The console owns the conversation: the jsonl is the full history and is never
//! rewritten. What an engine session sees is the *working context*: the agent's profile,
//! the latest compaction summary, and a bounded projection of recent turns. A compaction
//! folds everything older than the tail into a rolling structured summary, merged with
//! the previous one so it can repeat indefinitely. A model writes the summary from the
//! previous summary, a deterministic extract (goal, near-verbatim user instructions,
//! decisions/results, files and ids, open tasks, current work, next step) and the turns
//! being folded in; the extract alone is the fallback when the model call fails.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::seq_of;

/// Preferred recent turn count before applying the window and wire limits.
pub const TAIL_TURNS: usize = 16;
// Prefer six turns of instructions, never six turns of unbounded payloads.
pub const MIN_TAIL_TURNS: usize = 6;
pub const TAIL_SHARE: f64 = 0.25;

const KEEP_INSTRUCTIONS: usize = 40;
const KEEP_DECISIONS: usize = 30;
const KEEP_FILES: usize = 80;
const KEEP_TASKS: usize = 20;

/// The rolling summary, kept structured so the next compaction can merge into it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SummaryState {
    pub goal: String,
    pub instructions: Vec<String>,
    pub decisions: Vec<String>,
    pub files: Vec<String>,
    pub open_tasks: Vec<String>,
    pub current: String,
    pub next: String,
    /// User turns summarized so far (all compactions).
    pub turns: u64,
}

/// One line of `<id>.compactions.jsonl`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Compaction {
    pub ts: u64,
    /// Every event with seq <= up_to_seq is covered by the summary.
    pub up_to_seq: u64,
    pub summary: String,
    /// The recent history projection starts here.
    pub tail_from_seq: u64,
    pub usage_before: u64,
    pub usage_after: u64,
    /// 1 for the first compaction of this agent.
    #[serde(default)]
    pub n: u64,
    #[serde(default)]
    pub state: SummaryState,
    /// Who wrote the summary: the model's name, or "mechanical" for the extract alone.
    #[serde(default)]
    pub by: String,
}

/// Markers around the deterministic extract inside a summary prompt.
pub const EXTRACT_START: &str = "[Deterministic extract]";
pub const EXTRACT_END: &str = "[End of deterministic extract]";
/// Headings a summary must have (a model answer without most of them is not used).
pub const SUMMARY_HEADINGS: [&str; 7] = ["Goal", "User instructions", "Decisions", "Files", "Open tasks", "Current work", "Next step"];
const PROMPT_TURNS_MAX: usize = 60_000;
const MODEL_SUMMARY_MAX: usize = 16_000;

pub const SUMMARY_SYSTEM: &str = "You write the rolling summary of a long conversation between a user and a coding agent, so the agent can continue the work in a fresh session that only sees your summary plus the most recent turns. Be faithful and specific; never invent facts. Keep exact file paths, ids, commands, names and numbers. Answer with the summary only, in Markdown, using exactly these level-2 headings in this order: ## Goal, ## User instructions (near-verbatim, oldest first), ## Decisions and results, ## Files, paths and ids, ## Open tasks, ## Current work, ## Next step.";

/// The prompt for a model-written summary: the previous summary, the deterministic extract
/// of everything summarized so far, and the turns being folded in now (the newest part
/// when they are long).
pub fn summary_prompt(agent: &str, prev: Option<&str>, extract: &str, turns: &str) -> String {
    let mut p = format!("Agent: {agent}\n\nUpdate the rolling summary of this agent's conversation.\n\n");
    match prev {
        Some(s) => p.push_str(&format!("[Previous summary]\n{s}\n[End of previous summary]\n\n")),
        None => p.push_str("There is no previous summary: this is the first compaction.\n\n"),
    }
    p.push_str(&format!("{EXTRACT_START}\n{extract}\n{EXTRACT_END}\n\n"));
    let turns = turns.trim();
    let shown = if turns.len() > PROMPT_TURNS_MAX {
        let cut = turns.char_indices().map(|(i, _)| i).find(|&i| i >= turns.len() - PROMPT_TURNS_MAX).unwrap_or(0);
        format!("(older part omitted; the extract covers it)\n{}", &turns[cut..])
    } else {
        turns.to_string()
    };
    p.push_str(&format!("[Turns to fold into the summary]\n{shown}\n[End of turns]\n\n"));
    p.push_str("Write the updated summary now: merge the previous summary with these turns, keep what still matters, drop what is resolved or superseded.");
    p
}

/// A model's answer as a recorded summary, or None when it does not look like one.
pub fn model_summary(answer: &str, n: u64, turns: u64, up_to_seq: u64, by: &str) -> Option<String> {
    let body = answer.trim();
    let lower = body.to_lowercase();
    let found = SUMMARY_HEADINGS.iter().filter(|h| lower.contains(&format!("## {}", h.to_lowercase()))).count();
    if body.len() < 40 || found < 5 {
        return None;
    }
    Some(format!("Summary of earlier turns (compaction #{n}, {turns} user turns, events up to seq {up_to_seq}; written by {by}).\n\n{}", clip(body, MODEL_SUMMARY_MAX)))
}

pub fn est_tokens(s: &str) -> u64 {
    (s.len() as u64).div_ceil(4)
}

fn kind(e: &Value) -> &str {
    e.get("kind").and_then(|k| k.as_str()).unwrap_or("")
}
fn text(e: &Value) -> &str {
    e.get("text").and_then(|k| k.as_str()).unwrap_or("")
}

pub fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.len() <= max {
        return s.to_string();
    }
    let cut = s.char_indices().map(|(i, _)| i).take_while(|&i| i <= max).last().unwrap_or(0);
    format!("{} …", &s[..cut])
}

/// One event as a line of the recent history (None: not part of the conversation).
pub fn render_event(e: &Value) -> Option<String> {
    let s = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("");
    match kind(e) {
        "user" => Some(format!("User: {}", text(e))),
        "text" => Some(format!("Assistant: {}", text(e))),
        "error" => Some(format!("Error: {}", text(e))),
        "tool_call" => {
            let mut line = format!("Tool {} ({}) [{}]", clip(s("name"), 128), clip(s("title"), 1500), clip(s("status"), 128));
            let out = s("output");
            if !out.is_empty() {
                line.push_str(&format!(": {}", clip(out, 1500)));
            }
            Some(line)
        }
        "question" => {
            let qs = e.get("questions").map(|q| q.to_string()).unwrap_or_default();
            let ans = e.get("answers").map(|a| a.to_string()).unwrap_or_else(|| "(no answer)".into());
            Some(format!("Question to the user: {} Answer: {}", clip(&qs, 800), ans))
        }
        "subagent" => Some(format!("Subagent: {}", clip(s("title"), 1500))),
        _ => None,
    }
}

pub fn render_tail(events: &[Value]) -> String {
    events.iter().filter_map(render_event).collect::<Vec<_>>().join("\n\n")
}

// Budget the JSON string on the wire, including escaped control characters. Bytes
// also bound Unicode character count. Leave room for turn/start's RPC envelope.
pub(crate) const INPUT_BUDGET: usize = 1024 * 1024 - 4096;

pub(crate) fn wire_len(s: &str) -> usize {
    serde_json::to_string(s).unwrap().len() - 2
}

fn tail_budget(window: u64) -> usize {
    ((window as f64 * TAIL_SHARE * 4.0) as usize).min(384 * 1024)
}

/// Keep both ends (the actual request often follows pasted data). Never cut UTF-8.
pub(crate) fn excerpt(s: &str, budget: usize) -> String {
    const GAP: &str = "\n[... excerpt shortened ...]\n";
    if wire_len(s) <= budget {
        return s.to_string();
    }
    // Even a JSON control escape costs at most six bytes per input byte.
    let side = budget.saturating_sub(wire_len(GAP)) / 12;
    if side == 0 {
        return String::new();
    }
    format!("{}{GAP}{}", &s[..s.floor_char_boundary(side)], &s[s.ceil_char_boundary(s.len() - side)..])
}

/// Batch on message boundaries, never shorten a user message. Reserve half
/// the available input for context. A single large message travels alone.
/// Zero for a nonempty queue means even the first message cannot safely fit.
pub(crate) fn batch_len(queue: &[String]) -> usize {
    let mut room = INPUT_BUDGET / 2;
    for (i, message) in queue.iter().enumerate() {
        let cost = wire_len(message) + 4;
        if cost > INPUT_BUDGET {
            return i;
        }
        if cost > room {
            return i.max(1);
        }
        room -= cost;
    }
    queue.len()
}

/// Preserve queued instructions verbatim. Only the generated prefix is expendable.
pub(crate) fn prepend(prefix: &str, message: String) -> String {
    let room = INPUT_BUDGET.saturating_sub(wire_len(&message) + 4);
    let prefix = excerpt(prefix, room);
    if prefix.is_empty() { message } else { format!("{prefix}\n\n{message}") }
}

/// Choose a summary boundary in one backwards pass. The preferred recent turns
/// are themselves subject to the hard byte budget in bounded_tail, even on resume.
pub fn choose_tail(events: &[Value], window: u64) -> usize {
    let mut remaining = tail_budget(window);
    let mut start = events.len();
    let mut turns = 0;
    for (i, event) in events.iter().enumerate().rev() {
        if remaining > 0 && let Some(line) = render_event(event) {
            remaining = remaining.saturating_sub(wire_len(&line) + 4);
        }
        if kind(event) == "user" {
            if turns >= MIN_TAIL_TURNS && remaining == 0 {
                break;
            }
            start = i;
            turns += 1;
            if turns == TAIL_TURNS {
                break;
            }
        }
    }
    start
}

/// Bound old persisted tails too. Select newest-first within each priority,
/// then restore transcript order. Never modify the log, search index or cursor.
pub fn bounded_tail(events: &[Value], from: u64, window: u64) -> String {
    let mut left = tail_budget(window);
    let last = events.last().map(seq_of).unwrap_or(from);
    let notice = format!("[Recent history shortened. Full events {from}..{last} are in the console history.]");
    let reserved = wire_len(&notice) + 4;
    let show_notice = left >= reserved;
    if show_notice {
        left -= reserved;
    }
    let mut rows = Vec::new();
    let mut omitted = false;
    let tail = &events[events.partition_point(|e| seq_of(e) < from)..];
    for priority in 0..4 {
        for event in tail.iter().rev() {
            let rank = match kind(event) {
                "user" => 0,
                "question" => 1,
                "text" | "error" => 2,
                "tool_call" | "subagent" => 3,
                _ => continue,
            };
            if rank != priority {
                continue;
            }
            if left <= 4 {
                omitted = true;
                break;
            }
            let Some(line) = render_event(event) else { continue };
            let cost = wire_len(&line) + 4;
            if cost <= left {
                rows.push((seq_of(event), line));
                left -= cost;
            } else {
                omitted = true;
                if rank < 3 {
                    let part = excerpt(&line, left - 4);
                    if !part.is_empty() {
                        left -= wire_len(&part) + 4;
                        rows.push((seq_of(event), part));
                    }
                }
            }
        }
    }
    rows.sort_by_key(|r| r.0);
    let mut lines: Vec<_> = rows.into_iter().map(|(_, line)| line).collect();
    if omitted && show_notice {
        lines.insert(0, notice);
    }
    lines.join("\n\n")
}

fn push_capped(v: &mut Vec<String>, item: String, cap: usize) {
    if item.is_empty() || v.contains(&item) {
        return;
    }
    v.push(item);
    if v.len() > cap {
        let extra = v.len() - cap;
        v.drain(..extra);
    }
}

/// Paths, file names and agent ids mentioned in a piece of text.
fn mentions(s: &str, out: &mut Vec<String>) {
    for w in s.split(|c: char| c.is_whitespace() || "`'\"()[]{}<>,;|*".contains(c)) {
        let w = w.trim_end_matches(['.', ':', '!', '?']);
        if w.len() < 3 || w.len() > 200 || w.starts_with("http") {
            continue;
        }
        let has_sep = w.contains('/') || w.contains('\\');
        let ext = w.rsplit_once('.').map(|(a, e)| !a.is_empty() && (1..=8).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric()) && e.chars().any(|c| c.is_ascii_alphabetic())).unwrap_or(false);
        if (has_sep && (ext || w.matches(['/', '\\']).count() >= 2)) || (ext && w.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && !w.chars().next().unwrap().is_ascii_digit()) {
            push_capped(out, w.to_string(), usize::MAX);
        }
    }
}

fn task_lines(s: &str, out: &mut Vec<String>) {
    for l in s.lines() {
        let t = l.trim();
        let low = t.to_ascii_lowercase();
        if t.starts_with("- [ ]") || low.starts_with("todo") || low.starts_with("next:") || low.starts_with("next step") || low.starts_with("remaining") || low.starts_with("open:") {
            out.push(clip(t, 300));
        }
    }
}

/// The last paragraph of a reply, as the "next step" hint.
fn last_paragraph(s: &str) -> String {
    let p = s.trim().rsplit("\n\n").next().unwrap_or("");
    clip(p, 600)
}

/// Folds `slice` (events after the previous summary, before the new tail) into `prev`.
pub fn merge(prev: Option<&SummaryState>, slice: &[Value]) -> SummaryState {
    let mut s = prev.cloned().unwrap_or_default();
    let mut last_user = String::new();
    let mut last_reply = String::new();
    let mut reply_of_turn = String::new();
    let mut files = s.files.clone();
    let mut tasks: Vec<String> = vec![];
    for e in slice {
        match kind(e) {
            "user" => {
                if !reply_of_turn.is_empty() {
                    push_capped(&mut s.decisions, clip(&reply_of_turn, 400), KEEP_DECISIONS);
                    reply_of_turn.clear();
                }
                let t = text(e);
                if s.goal.is_empty() {
                    s.goal = clip(t, 1500);
                }
                push_capped(&mut s.instructions, clip(t, 600), KEEP_INSTRUCTIONS);
                mentions(t, &mut files);
                last_user = t.to_string();
                s.turns += 1;
            }
            "text" => {
                let t = text(e);
                mentions(t, &mut files);
                task_lines(t, &mut tasks);
                reply_of_turn = t.to_string();
                last_reply = t.to_string();
            }
            "tool_call" => {
                if let Some(input) = e.get("input") {
                    for k in ["file_path", "path", "notebook_path"] {
                        if let Some(p) = input.get(k).and_then(|v| v.as_str()) {
                            push_capped(&mut files, clip(p, 512), usize::MAX);
                        }
                    }
                    if let Some(c) = input.get("command").and_then(|v| v.as_str()) {
                        mentions(c, &mut files);
                    }
                }
            }
            "question" => {
                if let Some(a) = e.get("answers") {
                    push_capped(&mut s.instructions, clip(&format!("(answered a question) {a}"), 600), KEEP_INSTRUCTIONS);
                }
            }
            _ => {}
        }
    }
    if !reply_of_turn.is_empty() {
        push_capped(&mut s.decisions, clip(&reply_of_turn, 400), KEEP_DECISIONS);
    }
    let start = files.len().saturating_sub(KEEP_FILES);
    s.files = files[start..].to_vec();
    for t in tasks {
        push_capped(&mut s.open_tasks, t, KEEP_TASKS);
    }
    if !last_user.is_empty() || !last_reply.is_empty() {
        s.current = format!("Last request: {}\nLast reply: {}", clip(&last_user, 800), clip(&last_reply, 800));
    }
    if !last_reply.is_empty() {
        s.next = last_paragraph(&last_reply);
    }
    s
}

pub fn render_summary(s: &SummaryState, n: u64, up_to_seq: u64) -> String {
    let list = |v: &[String]| if v.is_empty() { "- (none)".to_string() } else { v.iter().map(|x| format!("- {}", x.replace('\n', "\n  "))).collect::<Vec<_>>().join("\n") };
    // n = 0: built on the fly for a new session, not a recorded compaction
    let which = if n == 0 { String::new() } else { format!("compaction #{n}, ") };
    format!(
        "Summary of earlier turns ({which}{} user turns, events up to seq {up_to_seq}).\n\n\
         ## Goal\n{}\n\n\
         ## User instructions (near-verbatim, oldest first)\n{}\n\n\
         ## Decisions and results\n{}\n\n\
         ## Files, paths and ids\n{}\n\n\
         ## Open tasks\n{}\n\n\
         ## Current work\n{}\n\n\
         ## Next step\n{}",
        s.turns,
        if s.goal.is_empty() { "(not stated)" } else { &s.goal },
        list(&s.instructions),
        list(&s.decisions),
        if s.files.is_empty() { "(none)".to_string() } else { s.files.join(", ") },
        list(&s.open_tasks),
        if s.current.is_empty() { "(none)" } else { &s.current },
        if s.next.is_empty() { "(none)" } else { &s.next },
    )
}

/// What a new engine session is given ahead of the user's message: the profile (for
/// engines without a system prompt flag), the latest summary, and the bounded tail.
/// `resumed`: the engine resumed its own session, which may already hold some of these turns.
pub fn working_context(profile: Option<&str>, summary: Option<&str>, tail: &str, has_tools: bool, resumed: bool) -> Option<String> {
    if profile.is_none() && summary.is_none() && tail.trim().is_empty() {
        return None;
    }
    let mut s = String::from("[Working context from Agent Console]\n");
    if let Some(p) = profile {
        s.push_str(&excerpt(p, 128 * 1024));
        s.push_str("\n\n");
    }
    if summary.is_some() || !tail.trim().is_empty() {
        s.push_str(if resumed {
            "This session resumes a conversation the console keeps in full. Your session may already hold some of the turns below; where it differs, this record is the one to go by. "
        } else {
            "This conversation continues from earlier turns that are not in this session. "
        });
        if summary.is_some() {
            s.push_str("Below is a summary of the older turns, then the most recent turns (some details may be shortened).");
        } else {
            s.push_str("Below are the most recent turns (some details may be shortened).");
        }
        if has_tools {
            s.push_str(" To look up details of the full history, use the console tools history_search (full-text) and history_read (raw events by seq).");
        }
        s.push_str("\n\n");
    }
    if let Some(sum) = summary {
        s.push_str(&excerpt(sum, 96 * 1024));
        s.push_str("\n\n");
    }
    if !tail.trim().is_empty() {
        s.push_str("## Recent turns\n");
        s.push_str(tail);
        s.push('\n');
    }
    s.push_str("[End of working context]");
    Some(s)
}

/// Raw events for history readers. Engine replay uses bounded_tail instead.
pub fn tail_events(events: &[Value], tail_from_seq: u64) -> Vec<Value> {
    events.iter().filter(|e| seq_of(e) >= tail_from_seq && kind(e) != "compaction").cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn convo(turns: usize, reply_len: usize) -> Vec<Value> {
        let mut out = vec![];
        let mut seq = 0;
        for i in 0..turns {
            seq += 1;
            out.push(json!({"seq": seq, "kind": "user", "text": format!("request {i}: edit src/mod{i}.rs please")}));
            seq += 1;
            out.push(json!({"seq": seq, "kind": "tool_call", "name": "Edit", "title": "edit", "status": "done", "input": {"file_path": format!("C:/proj/src/mod{i}.rs")}}));
            seq += 1;
            out.push(json!({"seq": seq, "kind": "text", "text": format!("done with {i}. {}\n\nNext: run the tests for {i}", "x".repeat(reply_len))}));
            seq += 1;
            out.push(json!({"seq": seq, "kind": "stop", "reason": "end_turn"}));
        }
        out
    }

    #[test]
    fn tail_is_sixteen_turns_when_small() {
        let ev = convo(30, 10);
        let i = choose_tail(&ev, 200_000);
        assert_eq!(ev[i]["text"], "request 14: edit src/mod14.rs please");
        assert_eq!(ev[i..].iter().filter(|e| e["kind"] == "user").count(), 16);
    }

    #[test]
    fn small_window_keeps_six_instruction_turns_but_bounds_their_payloads() {
        // each turn ~ 2500 tokens; 25% of 100k = 25k tokens -> about 9-10 turns
        let ev = convo(30, 10_000);
        let i = choose_tail(&ev, 100_000);
        let n = ev[i..].iter().filter(|e| e["kind"] == "user").count();
        assert!((6..16).contains(&n), "kept {n}");
        assert!(est_tokens(&render_tail(&ev[i..])) <= 25_000);
        // a tiny window still keeps six turns
        let i = choose_tail(&ev, 1_000);
        assert_eq!(ev[i..].iter().filter(|e| e["kind"] == "user").count(), 6);
        let projected = bounded_tail(&ev, seq_of(&ev[i]), 1_000);
        assert!(wire_len(&projected) <= 1_000);
        assert_eq!(projected.matches("User: request").count(), 6);
        // fewer turns than six: all of them
        let ev = convo(3, 10);
        assert_eq!(choose_tail(&ev, 1_000), 0);
    }

    #[test]
    fn one_giant_turn_is_bounded_even_without_older_turns() {
        let events = [
            json!({"seq":1,"kind":"user","text":"keep this instruction"}),
            json!({"seq":2,"kind":"tool_call","title":"t".repeat(1_100_000),"output":"z".repeat(1_100_000)}),
            json!({"seq":3,"kind":"question","answers":["a".repeat(1_100_000)]}),
            json!({"seq":4,"kind":"text","text":format!("start {} end", "\u{1f680}".repeat(300000))}),
        ];
        assert_eq!(choose_tail(&events, 258400), 0);
        let tail = bounded_tail(&events, 1, 258400);
        assert!(tail.contains("keep this instruction") && tail.contains("start ") && tail.contains(" end"));
        assert!(wire_len(&tail) <= 258400);
        assert_eq!(batch_len(&["x".repeat(INPUT_BUDGET + 1)]), 0);
    }

    #[test]
    fn summary_has_the_required_parts_and_merges() {
        let ev = convo(10, 10);
        let first = merge(None, &ev[..20]);
        assert_eq!(first.turns, 5);
        assert_eq!(first.goal, "request 0: edit src/mod0.rs please");
        assert!(first.files.iter().any(|f| f == "C:/proj/src/mod3.rs"));
        assert!(first.open_tasks.iter().any(|t| t.contains("Next: run the tests for 4")));
        let second = merge(Some(&first), &ev[20..]);
        assert_eq!(second.turns, 10);
        assert_eq!(second.goal, first.goal, "the goal survives merges");
        assert_eq!(second.instructions.len(), 10);
        assert!(second.instructions[0].starts_with("request 0"));
        assert!(second.current.contains("request 9"));
        assert!(second.next.contains("run the tests for 9"));
        let text = render_summary(&second, 2, 40);
        for h in ["## Goal", "## User instructions", "## Decisions and results", "## Files, paths and ids", "## Open tasks", "## Current work", "## Next step"] {
            assert!(text.contains(h), "missing {h}");
        }
        assert!(text.contains("src/mod7.rs"));
    }

    #[test]
    fn working_context_layout() {
        let ev = convo(2, 5);
        let wc = working_context(Some("You are \"Pixel\"."), Some("SUMMARY"), &render_tail(&ev), true, false).unwrap();
        let p = wc.find("Pixel").unwrap();
        let s = wc.find("SUMMARY").unwrap();
        let t = wc.find("User: request 1").unwrap();
        assert!(p < s && s < t);
        assert!(wc.contains("history_search"));
        assert!(wc.contains("Assistant: done with 1"));
        assert!(working_context(None, None, "", true, false).is_none());
        assert!(working_context(None, Some("S"), "", false, true).unwrap().contains("may already hold"));
    }

    #[test]
    fn summary_prompt_and_model_answers() {
        let extract = render_summary(&merge(None, &convo(3, 4)), 1, 9);
        let p = summary_prompt("Keeper", Some("OLD SUMMARY"), &extract, "User: hi");
        let (a, b) = (p.find("OLD SUMMARY").unwrap(), p.find(EXTRACT_START).unwrap());
        assert!(a < b && b < p.find("User: hi").unwrap() && p.contains(EXTRACT_END) && p.starts_with("Agent: Keeper"));
        // long turns keep their newest part
        let long = format!("User: OLDEST {}\n\nUser: NEWEST", "x".repeat(PROMPT_TURNS_MAX));
        let p = summary_prompt("K", None, "", &long);
        assert!(p.contains("NEWEST") && !p.contains("OLDEST") && p.contains("older part omitted"));
        // an answer with the sections is used, with our header; anything else is not
        let good = "## Goal\nShip it.\n\n## User instructions\n- be brief\n\n## Decisions and results\n- ok\n\n## Files, paths and ids\nsrc/a.rs\n\n## Open tasks\n- none\n\n## Current work\nx\n\n## Next step\ny";
        let s = model_summary(good, 2, 7, 40, "haiku").unwrap();
        assert!(s.starts_with("Summary of earlier turns (compaction #2, 7 user turns, events up to seq 40; written by haiku).\n\n## Goal"));
        assert!(model_summary("I can't help with that.", 2, 7, 40, "haiku").is_none());
        assert!(model_summary("## Goal\nonly a goal, and nothing else at all here", 2, 7, 40, "haiku").is_none());
    }
}
