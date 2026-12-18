// Tasks for the panel next to the main chat: which ones belong to a tree, open ones in the
// order that matters (needs you first), and recently closed ones. Pure, so bun tests it.
import type { Task, TreeNode } from "./types";

/** Not closed: at work, waiting on the user, or a draft PR waiting for review. */
export const OPEN = new Set(["queued", "working", "needs_you", "review"]);
export const isOpen = (t: Task) => OPEN.has(t.status);

export const STATUS_LABEL: Record<string, string> = {
  queued: "queued",
  working: "working",
  needs_you: "needs you",
  review: "in review",
  done: "done",
  failed: "failed",
  stopped: "stopped",
};

const RANK: Record<string, number> = { needs_you: 0, working: 1, queued: 2, review: 3 };
/** How long closed tasks stay in the panel's "recently closed" list. */
export const RECENT_MS = 24 * 3600 * 1000;

/** The top-level agent above `id` (itself if it is one). */
export function rootOf(nodes: Record<string, TreeNode | undefined>, id: string | null | undefined): string | null {
  let cur = id ? nodes[id] : undefined;
  if (!cur) return null;
  for (let i = 0; cur.parent && nodes[cur.parent] && i < 1000; i++) cur = nodes[cur.parent]!;
  return cur.id;
}

/** The tasks of the tree under top-level agent `root`, split for the panel. A task whose
 * agent is gone stays with the tree of the agent that made it. */
export function tasksOf(all: Task[], nodes: Record<string, TreeNode | undefined>, root: string | null, now = Date.now()) {
  const mine = all.filter((t) => t.scope !== "user" && root && (rootOf(nodes, t.owner) ?? rootOf(nodes, t.creator)) === root);
  const open = mine.filter(isOpen).sort((a, b) => (RANK[a.status] ?? 9) - (RANK[b.status] ?? 9) || a.created - b.created);
  const closed = mine
    .filter((t) => !isOpen(t) && now - (t.closed ?? t.updated) < RECENT_MS)
    .sort((a, b) => (b.closed ?? b.updated) - (a.closed ?? a.updated));
  return { open, closed };
}

/** The user's own list (scope user, the Mine view): open ones by due date (undated last),
 * then recently closed ones. */
export function userTasks(all: Task[], now = Date.now()) {
  const mine = all.filter((t) => t.scope === "user");
  const open = mine.filter(isOpen).sort((a, b) => (a.due ?? "9999").localeCompare(b.due ?? "9999") || a.created - b.created);
  const closed = mine
    .filter((t) => !isOpen(t) && now - (t.closed ?? t.updated) < RECENT_MS)
    .sort((a, b) => (b.closed ?? b.updated) - (a.closed ?? a.updated));
  return { open, closed };
}

/** "due today", "due Dec 18", "2d overdue" for a YYYY-MM-DD due date (local time). */
export function dueLabel(due: string, now = Date.now()): { text: string; overdue: boolean } {
  const [y, m, d] = due.split("-").map(Number);
  const day = new Date(y!, (m ?? 1) - 1, d ?? 1).getTime();
  const t = new Date(now);
  const today = new Date(t.getFullYear(), t.getMonth(), t.getDate()).getTime();
  const days = Math.round((day - today) / 86_400_000);
  if (days === 0) return { text: "due today", overdue: false };
  if (days === 1) return { text: "due tomorrow", overdue: false };
  if (days < 0) return { text: `${-days}d overdue`, overdue: true };
  const month = new Date(day).toLocaleString("en-US", { month: "short" });
  return { text: `due ${month} ${d}`, overdue: false };
}

/** "3 open · 1 needs you · 1 in review" for the status line; empty when nothing is open. */
export function statusLine(open: Task[]): string {
  if (!open.length) return "";
  const needs = open.filter((t) => t.status === "needs_you").length;
  const review = open.filter((t) => t.status === "review").length;
  const active = open.length - review;
  const parts = active ? [`${active} open`] : [];
  if (needs) parts.push(`${needs} need${needs === 1 ? "s" : ""} you`);
  if (review) parts.push(`${review} in review`);
  return parts.join(" · ");
}

/** "45s", "12m", "3h", "2d" since `ms`. */
export function since(ms: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}
