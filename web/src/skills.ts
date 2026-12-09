// The Skills view and the PR card, the pure parts (bun tests them): searching the library,
// splitting SKILL.md, the "used by" line, a new skill's template, and how a PR card sums up
// its checks and state.
import type { Skill } from "./types";

/** Skills whose slug, name, description or when-to-use contain every word of `q`. */
export function filterSkills(list: Skill[], q: string): Skill[] {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return list;
  return list.filter((k) => {
    const hay = `${k.slug} ${k.name} ${k.description} ${k.when_to_use ?? ""}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/** SKILL.md without its frontmatter. */
export function bodyOf(text: string): string {
  const t = text.replace(/\r\n/g, "\n");
  if (!t.startsWith("---\n")) return t.trim();
  const end = t.indexOf("\n---", 4);
  if (end < 0) return t.trim();
  return t.slice(t.indexOf("\n", end + 4) + 1).trim();
}

/** "fixer, Main · 3m ago" from the newest uses; empty when nobody loaded it. */
export function usedLine(k: Skill, ago: (ms: number) => string, max = 3): string {
  const u = k.uses ?? [];
  if (!u.length) return "";
  const names = u.slice(0, max).map((x) => x.title || x.agent);
  const more = u.length > max ? ` +${u.length - max}` : "";
  return `${names.join(", ")}${more} · ${ago(u[0].at)}`;
}

/** "updated by fixer: why" for the last change. */
export function changeLine(k: Skill): string {
  const c = k.change;
  if (!c) return "";
  const who = c.by_title || c.by || "you";
  return `${c.action} by ${who}` + (c.why ? `: ${c.why}` : "");
}

export const NEW_SKILL = `---
name: my-new-skill
description: One line: what it does.
when_to_use: One line: when an agent should load it.
---

## Steps

1. …

## Report

What to say when done.
`;

export interface Check {
  cmd: string;
  ok: boolean;
  secs: number;
  tail?: string;
}

/** "3 checks passed" / "1 of 2 checks failed" / "no checks configured". */
export function checksSummary(checks: Check[] | undefined): string {
  const c = checks ?? [];
  if (!c.length) return "no checks configured";
  const bad = c.filter((x) => !x.ok).length;
  if (!bad) return `${c.length === 1 ? "check" : `${c.length} checks`} passed`;
  return `${bad} of ${c.length} check${c.length === 1 ? "" : "s"} failed`;
}

/** The PR card's label by close-out state. */
export const PR_LABEL: Record<string, string> = { draft: "Draft PR", push_failed: "Not pushed", gh_failed: "No PR yet" };

/** The brief a PR card's "Ask to revise" sends (a redirect). */
export function reviseBrief(url: string | undefined, what: string): string {
  return `Revise your draft PR${url ? ` ${url}` : ""}: ${what.trim()}\n\nKeep the work so far. Commit on your branch, then call open_draft_pr again: it updates the same PR (title and body too). Report what changed.`;
}
