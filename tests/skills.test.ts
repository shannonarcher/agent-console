// The Skills view and PR card helpers (web/src/skills.ts), and the review state in the
// task panel (web/src/tasks.ts).
import { describe, expect, test } from "bun:test";
import { bodyOf, changeLine, checksSummary, filterSkills, reviseBrief, usedLine } from "../web/src/skills";
import { isOpen, STATUS_LABEL, statusLine, tasksOf } from "../web/src/tasks";
import type { Skill, Task, TreeNode } from "../web/src/types";

const sk = (slug: string, description: string, extra: Partial<Skill> = {}): Skill => ({ slug, name: slug, description, files: [], updated: 0, bytes: 0, ...extra });
const LIB = [
  sk("draft-pr-closeout", "Close out finished coding work as a draft pull request", { when_to_use: "a coding child is done" }),
  sk("repo-status-check", "Read-only health check of a git repo"),
  sk("write-a-delegation-brief", "Write a self-contained brief"),
];

describe("skills", () => {
  test("search matches every word across slug, description and when-to-use", () => {
    expect(filterSkills(LIB, "").length).toBe(3);
    expect(filterSkills(LIB, "git").map((k) => k.slug)).toEqual(["repo-status-check"]);
    expect(filterSkills(LIB, "CODING child").map((k) => k.slug)).toEqual(["draft-pr-closeout"]);
    expect(filterSkills(LIB, "brief draft")).toEqual([]);
  });

  test("the body is SKILL.md without its frontmatter", () => {
    expect(bodyOf("---\r\nname: x\r\ndescription: y\r\n---\r\n\r\n## Steps\r\n1. go\r\n")).toBe("## Steps\n1. go");
    expect(bodyOf("plain text")).toBe("plain text");
  });

  test("used-by and last-change lines", () => {
    const k = sk("a", "b", {
      uses: [
        { agent: "a5", title: "fixer", at: 100 },
        { agent: "a1", title: "Main", at: 50 },
        { agent: "a2", title: "", at: 10 },
        { agent: "a3", title: "old", at: 5 },
      ],
      change: { action: "updated", by: "a5", by_title: "fixer", why: "added the push step", at: 1 },
    });
    expect(usedLine(k, (ms) => `${ms}ms`)).toBe("fixer, Main, a2 +1 · 100ms");
    expect(usedLine(sk("x", "y"), String)).toBe("");
    expect(changeLine(k)).toBe("updated by fixer: added the push step");
    expect(changeLine(sk("x", "y", { change: { action: "created", by: null, at: 1 } }))).toBe("created by you");
  });

  test("PR card helpers", () => {
    expect(checksSummary([])).toBe("no checks configured");
    expect(checksSummary([{ cmd: "bun run check", ok: true, secs: 3 }])).toBe("check passed");
    expect(checksSummary([{ cmd: "a", ok: true, secs: 1 }, { cmd: "b", ok: false, secs: 1 }])).toBe("1 of 2 checks failed");
    const b = reviseBrief("https://github.com/o/r/pull/5", "  keep the old label  ");
    expect(b.startsWith("Revise your draft PR https://github.com/o/r/pull/5: keep the old label")).toBe(true);
    expect(b).toContain("open_draft_pr again");
  });
});

describe("review state", () => {
  const nodes: Record<string, TreeNode> = { a1: { id: "a1", parent: null } as TreeNode, a2: { id: "a2", parent: "a1" } as TreeNode };
  const task = (id: string, status: string): Task => ({ id, title: id, owner: "a2", creator: "a1", auto: true, status, update: "", created: 1, updated: 1 });
  test("a task in review stays open, after the active ones, and the status line counts it apart", () => {
    expect(isOpen(task("t1", "review"))).toBe(true);
    expect(STATUS_LABEL.review).toBe("in review");
    const { open } = tasksOf([task("t1", "review"), task("t2", "working"), task("t3", "done")], nodes, "a1");
    expect(open.map((t) => t.id)).toEqual(["t2", "t1"]);
    expect(statusLine(open)).toBe("1 open · 1 in review");
    expect(statusLine([task("t1", "review")])).toBe("1 in review");
  });
});
