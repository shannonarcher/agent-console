import { expect, test } from "bun:test";
import { moveTargets, projectKey, proposalBody, proposalLine, proposedBy, targetLabel } from "../web/src/knowledge";
import type { Proposal } from "../web/src/types";

const base: Proposal = { id: "p1", ts: 1, status: "pending", project: "api", library: null, kind: "rule", action: "add", section: "Rules", text: "Review before merge", why: "", evidence: [], source: { agent: "a3", engine: "claude" } };

test("a proposal says what approving it changes", () => {
  expect(proposalLine(base)).toBe("Add in Rules");
  expect(proposalLine({ ...base, section: "" })).toBe("Add");
  expect(proposalLine({ ...base, action: "replace", old: "x" })).toBe("Replace in Rules");
  expect(proposalLine({ ...base, action: "remove", old: "Review before merge", text: "" })).toBe("Remove in Rules");
  expect(proposalBody({ ...base, action: "remove", old: "Review before merge", text: "" })).toBe("Review before merge");
  const doc: Proposal = { ...base, library: "ops", kind: "doc", action: "append", section: "On call", doc: "runbook", text: "x".repeat(900) };
  expect(proposalLine(doc)).toBe("Add to the runbook › On call doc");
  expect(proposalLine({ ...doc, action: "write" })).toBe("Rewrite the runbook doc");
  expect(proposalBody(doc).length).toBe(600);
});

test("who proposed it, and where it lands", () => {
  expect(proposedBy(base, (id) => (id === "a3" ? "api: build" : undefined))).toBe("api: build (claude)");
  expect(proposedBy({ ...base, source: { agent: "a3", engine: "claude", via: "writeup" } }, () => "fixer")).toBe("write-up by fixer (claude)");
  expect(proposedBy({ ...base, source: { agent: "a9", engine: "codex", via: "dream" } }, () => undefined)).toBe("dreaming");
  expect(proposedBy({ ...base, source: { agent: "gone", engine: "" } }, () => undefined)).toBe("gone");
  expect(targetLabel(base)).toBe("Project · api");
  expect(targetLabel({ ...base, library: "ops" })).toBe("Library · ops");
});

test("a rule can be approved into any attached library or the project, a doc stays", () => {
  expect(moveTargets(base, ["ops", "style"])).toEqual([
    { target: "ops", label: "Approve for ops" },
    { target: "style", label: "Approve for style" },
  ]);
  expect(moveTargets({ ...base, library: "ops" }, ["ops", "style"])).toEqual([
    { target: "style", label: "Approve for style" },
    { target: "project", label: "Approve for the project" },
  ]);
  expect(moveTargets({ ...base, kind: "doc", library: "ops" }, ["ops", "style"])).toEqual([]);
  expect(moveTargets(base, [])).toEqual([]);
});

test("keys match the server's", () => {
  expect(projectKey("My Project 2: Next")).toBe("my-project-2-next");
  expect(projectKey("  --odd--  ")).toBe("odd");
});
