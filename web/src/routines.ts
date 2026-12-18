// Routines in the browser: which belong to an agent's view, how a run's outcome reads, and
// "5m ago" labels. Pure, so bun tests it.
import type { Routine, RoutineRun, TreeNode } from "./types";

/** The agent and its descendants. */
export function subtree(nodes: Record<string, TreeNode | undefined>, order: string[], id: string): Set<string> {
  const out = new Set([id]);
  let grew = true;
  while (grew) {
    grew = false;
    for (const k of order) {
      const p = nodes[k]?.parent;
      if (p && out.has(p) && !out.has(k)) {
        out.add(k);
        grew = true;
      }
    }
  }
  return out;
}

/** Routines owned by the agent or one of its descendants: enabled first, then by name. */
export function routinesOf(all: Routine[], nodes: Record<string, TreeNode | undefined>, order: string[], id: string): Routine[] {
  const ids = subtree(nodes, order, id);
  return all.filter((r) => ids.has(r.owner)).sort((a, b) => Number(b.enabled) - Number(a.enabled) || a.name.localeCompare(b.name));
}

export const OUTCOME_LABEL: Record<string, string> = {
  running: "running",
  reported: "reported",
  quiet: "quiet",
  failed: "failed",
  skipped: "skipped",
  sent: "sent to the chat",
};
/** The status icon of a run's outcome (icons.tsx). */
export const OUTCOME_ICON: Record<string, string> = {
  running: "st-working",
  reported: "st-done",
  sent: "st-done",
  quiet: "st-queued",
  failed: "st-failed",
  skipped: "st-stopped",
};

export const HOW_LABEL: Record<string, string> = {
  schedule: "scheduled",
  once: "one-off",
  webhook: "webhook",
  event: "new event",
  watch: "watch",
  message: "message",
  manual: "run now",
  "catch-up": "catch-up",
};

export function lastRun(r: Routine): RoutineRun | undefined {
  return r.runs[r.runs.length - 1];
}

/** "now", "45s ago", "12m ago", "3h ago", "2d ago". */
export function ago(ms: number, now = Date.now()): string {
  const s = Math.round((now - ms) / 1000);
  if (s < 5) return "now";
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

/** "in 45s", "in 12m", "in 3h", "in 2d" (or "due" once it has passed). */
export function until(ms: number, now = Date.now()): string {
  const s = Math.round((ms - now) / 1000);
  if (s <= 0) return "due";
  if (s < 60) return `in ${s}s`;
  if (s < 3600) return `in ${Math.round(s / 60)}m`;
  if (s < 86400) return `in ${Math.floor(s / 3600)}h ${Math.round((s % 3600) / 60)}m`;
  return `in ${Math.floor(s / 86400)}d`;
}

/** The line under a routine's name: when it runs next, or why it does not. */
export function nextLine(r: Routine, now = Date.now()): string {
  if (!r.enabled) return "Paused";
  if (r.trigger.kind === "webhook") return "Runs on each webhook POST";
  if (r.trigger.kind === "poll") {
    const p = r.poll;
    const waiting = p?.queued ? ` · ${p.queued} event${p.queued === 1 ? "" : "s"} waiting` : "";
    return p?.last_poll ? `Last checked ${ago(p.last_poll, now)}${waiting}` : "Checks for events soon";
  }
  if (r.trigger.kind === "watch") return r.watch_value == null ? "Waiting for the first watch (a baseline)" : `Last value: ${r.watch_value.length > 80 ? r.watch_value.slice(0, 80) + "…" : r.watch_value}`;
  if (r.trigger.kind === "message") return "Runs on each matching message";
  if (r.next_run) return `Next ${r.next_text ?? new Date(r.next_run).toLocaleString()} · ${until(r.next_run, now)}`;
  return "No upcoming run";
}

/** "YYYY-MM-DDTHH:MM" (a datetime-local value) to "YYYY-MM-DD HH:MM", read on the routine's clock. */
export const atFromInput = (v: string) => v.trim().replace("T", " ");
