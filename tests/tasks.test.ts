// The task panel's grouping (web/src/tasks.ts): which tasks belong to the open chat's tree,
// open ones with needs-you first, recently closed ones newest first, and the status line.
import { describe, expect, test } from "bun:test";
import { dueLabel, rootOf, since, statusLine, tasksOf, userTasks } from "../web/src/tasks";
import type { Task, TreeNode } from "../web/src/types";

const node = (id: string, parent: string | null = null) => ({ id, parent, title: id }) as TreeNode;
const nodes: Record<string, TreeNode> = { a1: node("a1"), a2: node("a2", "a1"), a3: node("a3", "a2"), a9: node("a9") };
const NOW = 1_000_000_000;
const task = (id: string, owner: string | null, status: string, extra: Partial<Task> = {}): Task => ({
  id,
  title: id,
  owner,
  creator: "a1",
  auto: true,
  status,
  update: "",
  created: NOW - 1000 * Number(id.slice(1)),
  updated: NOW,
  closed: ["done", "failed", "stopped"].includes(status) ? NOW - 60_000 : null,
  ...extra,
});

describe("task panel", () => {
  test("rootOf walks up to the top-level agent", () => {
    expect(rootOf(nodes, "a3")).toBe("a1");
    expect(rootOf(nodes, "a1")).toBe("a1");
    expect(rootOf(nodes, "gone")).toBeNull();
    expect(rootOf(nodes, null)).toBeNull();
  });

  test("tasks of one tree: needs you first, then working, then queued; closed newest first", () => {
    const all = [
      task("t1", "a2", "working"),
      task("t2", "a3", "needs_you"),
      task("t3", "a2", "queued"),
      task("t4", "a9", "working"),
      task("t5", "a2", "done", { closed: NOW - 5000 }),
      task("t6", "a3", "failed", { closed: NOW - 1000 }),
      task("t7", "a2", "stopped", { closed: NOW - 2 * 24 * 3600 * 1000 }),
      task("t8", null, "queued"), // a delegation whose folder is being made: the creator's tree
      task("t9", "gone", "done", { creator: "a2", closed: NOW - 10 }),
    ];
    const { open, closed } = tasksOf(all, nodes, "a1", NOW);
    expect(open.map((t) => t.id)).toEqual(["t2", "t1", "t8", "t3"]);
    expect(closed.map((t) => t.id)).toEqual(["t9", "t6", "t5"]);
    expect(tasksOf(all, nodes, "a9", NOW).open.map((t) => t.id)).toEqual(["t4"]);
    expect(tasksOf(all, nodes, null, NOW).open).toEqual([]);
  });

  test("queued project work stays visible in its tree and out of Mine", () => {
    const item = task("t1", "a2", "queued", { auto: false, title: "Demo offline mode" });
    const later = NOW + 30 * 24 * 3600 * 1000;
    expect(tasksOf([item], nodes, "a1", later).open).toEqual([item]);
    expect(tasksOf([item], nodes, "a9", later).open).toEqual([]);
    expect(userTasks([item], later).open).toEqual([]);
  });

  test("status line", () => {
    expect(statusLine([])).toBe("");
    expect(statusLine([task("t1", "a2", "working")])).toBe("1 open");
    expect(statusLine([task("t1", "a2", "working"), task("t2", "a2", "needs_you")])).toBe("2 open · 1 needs you");
    expect(statusLine([task("t1", "a2", "needs_you"), task("t2", "a2", "needs_you")])).toBe("2 open · 2 need you");
  });

  test("since", () => {
    expect(since(NOW - 5000, NOW)).toBe("5s");
    expect(since(NOW - 125_000, NOW)).toBe("2m");
    expect(since(NOW - 3 * 3600_000, NOW)).toBe("3h");
    expect(since(NOW - 50 * 3600_000, NOW)).toBe("2d");
  });
});

describe("the user's own list (Mine)", () => {
  const user = (id: string, status: string, due?: string) => task(id, null, status, { scope: "user", auto: false, due: due ?? null });
  test("user tasks stay out of the tree view and sort by due date", () => {
    const all = [user("t1", "queued"), user("t2", "queued", "2026-12-20"), user("t3", "working", "2026-12-16"), user("t4", "done"), task("t5", "a2", "working")];
    const tree = tasksOf(all, nodes, "a1", NOW);
    expect(tree.open.map((t) => t.id)).toEqual(["t5"]);
    const mine = userTasks(all, NOW);
    expect(mine.open.map((t) => t.id)).toEqual(["t3", "t2", "t1"]);
    expect(mine.closed.map((t) => t.id)).toEqual(["t4"]);
  });
  test("due labels", () => {
    const now = new Date(2026, 11, 14, 9, 30).getTime();
    expect(dueLabel("2026-12-14", now)).toEqual({ text: "due today", overdue: false });
    expect(dueLabel("2026-12-15", now)).toEqual({ text: "due tomorrow", overdue: false });
    expect(dueLabel("2026-12-12", now)).toEqual({ text: "2d overdue", overdue: true });
    expect(dueLabel("2026-12-18", now).text).toBe("due Dec 18");
  });
});
