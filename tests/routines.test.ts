// The Routines view's helpers (web/src/routines.ts): which routines an agent's view shows,
// the next-run line, and the relative time labels.
import { describe, expect, test } from "bun:test";
import { ago, atFromInput, lastRun, nextLine, routinesOf, until } from "../web/src/routines";
import type { Routine, TreeNode } from "../web/src/types";

const NOW = 1_000_000_000_000;
const node = (id: string, parent: string | null = null) => ({ id, parent, title: id }) as TreeNode;
const nodes: Record<string, TreeNode> = { a1: node("a1"), a2: node("a2", "a1"), a9: node("a9") };
const order = ["a1", "a2", "a9"];
const rt = (id: string, owner: string, extra: Partial<Routine> = {}): Routine => ({
  id,
  name: id,
  owner,
  prompt: "p",
  trigger: { kind: "cron", cron: "0 8 * * 1-5", tz: "", flexible: 0 },
  enabled: true,
  mode: "child",
  quiet: false,
  runs: [],
  run_count: 0,
  created: 0,
  when: "every weekday at 8:00 AM (America/Chicago)",
  ...extra,
});

describe("routines view", () => {
  test("an agent's view: its own and its descendants' routines, enabled first", () => {
    const all = [rt("zeta", "a1"), rt("alpha", "a1", { enabled: false }), rt("kid", "a2"), rt("other", "a9")];
    expect(routinesOf(all, nodes, order, "a1").map((r) => r.id)).toEqual(["kid", "zeta", "alpha"]);
    expect(routinesOf(all, nodes, order, "a9").map((r) => r.id)).toEqual(["other"]);
  });

  test("next-run line", () => {
    expect(nextLine(rt("x", "a1", { enabled: false }), NOW)).toBe("Paused");
    expect(nextLine(rt("x", "a1", { trigger: { kind: "webhook" } }), NOW)).toBe("Runs on each webhook POST");
    expect(nextLine(rt("x", "a1", { next_run: NOW + 5 * 60_000, next_text: "Mon Dec 7, 8:00 AM" }), NOW)).toBe("Next Mon Dec 7, 8:00 AM · in 5m");
    expect(nextLine(rt("x", "a1", { next_run: null }), NOW)).toBe("No upcoming run");
  });

  test("relative times and inputs", () => {
    expect(ago(NOW - 2000, NOW)).toBe("now");
    expect(ago(NOW - 30_000, NOW)).toBe("30s ago");
    expect(ago(NOW - 12 * 60_000, NOW)).toBe("12m ago");
    expect(ago(NOW - 3 * 3600_000, NOW)).toBe("3h ago");
    expect(ago(NOW - 49 * 3600_000, NOW)).toBe("2d ago");
    expect(until(NOW - 1, NOW)).toBe("due");
    expect(until(NOW + 45_000, NOW)).toBe("in 45s");
    expect(until(NOW + 90 * 60_000, NOW)).toBe("in 1h 30m");
    expect(until(NOW + 3 * 86400_000, NOW)).toBe("in 3d");
    expect(atFromInput("2026-12-08T08:00")).toBe("2026-12-08 08:00");
    const r = rt("x", "a1", { runs: [{ id: "x#1", at: 1, how: "manual", outcome: "quiet", summary: "" }, { id: "x#2", at: 2, how: "schedule", outcome: "reported", summary: "ok" }] });
    expect(lastRun(r)?.id).toBe("x#2");
  });
});
