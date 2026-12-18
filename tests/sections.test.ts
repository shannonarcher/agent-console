// Sidebar sections, client side: how a drop or a "Move up / down" turns into one op.
import { expect, test } from "bun:test";
import { dropAgent, dropSection, moveChanges, orderBy, sectionOf, stepAgent, stepSection } from "../web/src/sections";
import type { Layout } from "../web/src/types";

const L = (): Layout => ({
  sections: [
    { id: "sec1", name: "Research", collapsed: false, agents: ["a2", "a3", "a4"] },
    { id: "sec2", name: "Ops", collapsed: true, agents: [] },
    { id: "sec3", name: "Later", collapsed: false, agents: ["a9"] },
  ],
  order: ["a5", "a6", "a7"],
});

test("sectionOf tells sectioned, unsectioned and unknown apart", () => {
  expect(sectionOf(L(), "a3")).toBe("sec1");
  expect(sectionOf(L(), "a6")).toBeNull();
  expect(sectionOf(L(), "a1")).toBeUndefined();
});

test("orderBy keeps manual order and puts unknown ids last", () => {
  expect(orderBy(["a7", "x", "a5", "y"], ["a5", "a6", "a7"])).toEqual(["a5", "a7", "x", "y"]);
});

test("drop before / after an agent, between sections and at the end", () => {
  expect(dropAgent(L(), "a4", "sec1", "a2", "before")).toEqual({ op: "agent_move", node: "a4", section: "sec1", before: "a2" });
  // after the last one: no anchor, the end
  expect(dropAgent(L(), "a2", "sec1", "a4", "after")).toEqual({ op: "agent_move", node: "a2", section: "sec1" });
  // after a2 when a3 follows: before a3
  expect(dropAgent(L(), "a4", "sec1", "a2", "after").before).toBe("a3");
  // after a3, where the dragged a4 is next: computed without a4, so the end
  expect(dropAgent(L(), "a4", "sec1", "a3", "after").before).toBeUndefined();
  // into another section, onto an empty one (header drop), and out to no section
  expect(dropAgent(L(), "a3", "sec3", "a9", "before")).toEqual({ op: "agent_move", node: "a3", section: "sec3", before: "a9" });
  expect(dropAgent(L(), "a3", "sec2")).toEqual({ op: "agent_move", node: "a3", section: "sec2" });
  expect(dropAgent(L(), "a3", null, "a6", "before")).toEqual({ op: "agent_move", node: "a3", section: null, before: "a6" });
  // dropped on itself: stays where it is
  expect(dropAgent(L(), "a3", "sec1", "a3", "before").before).toBe("a4");
});

test("Move up / Move down use the peers shown, skipping hidden ones", () => {
  // a3 is archived (hidden): a4 moving up lands before a2
  expect(stepAgent(L(), "a4", "sec1", ["a2", "a4"], -1)?.before).toBe("a2");
  expect(stepAgent(L(), "a2", "sec1", ["a2", "a4"], 1)).toEqual({ op: "agent_move", node: "a2", section: "sec1" });
  expect(stepAgent(L(), "a2", "sec1", ["a2", "a4"], -1)).toBeNull();
  expect(stepAgent(L(), "a7", null, ["a5", "a7"], 1)).toBeNull();
  expect(stepAgent(L(), "a5", null, ["a5", "a7"], 1)?.before).toBeUndefined();
});

test("sections reorder by drop and by step", () => {
  expect(dropSection(L(), "sec3", "sec1", "before")).toBe(0);
  expect(dropSection(L(), "sec1", "sec3", "after")).toBe(2);
  expect(dropSection(L(), "sec1", "sec2", "before")).toBe(0);
  expect(dropSection(L(), "sec1", "nope", "before")).toBeNull();
  expect(stepSection(L(), "sec2", -1)).toBe(0);
  expect(stepSection(L(), "sec3", 1)).toBeNull();
});

test("a drop back where the agent was sends nothing", () => {
  expect(moveChanges(L(), dropAgent(L(), "a3", "sec1", "a3", "before"))).toBe(false);
  expect(moveChanges(L(), dropAgent(L(), "a3", "sec1", "a2", "after"))).toBe(false);
  expect(moveChanges(L(), dropAgent(L(), "a3", "sec1", "a4", "before"))).toBe(false);
  expect(moveChanges(L(), dropAgent(L(), "a4", "sec1"))).toBe(false);
  expect(moveChanges(L(), dropAgent(L(), "a3", "sec1", "a4", "after"))).toBe(true);
  expect(moveChanges(L(), dropAgent(L(), "a3", "sec1", "a2", "before"))).toBe(true);
  expect(moveChanges(L(), dropAgent(L(), "a4", "sec3"))).toBe(true);
});
