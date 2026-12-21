import { expect, test } from "bun:test";
import { queueOp, queueRows } from "../web/src/queue";

test("a click targets the rendered B even if the live queue changes", () => {
  const agent = { id: "a1", queue: ["A", "B", "C"], queue_revision: "before" };
  const b = queueRows(agent)[1];
  agent.queue.shift();
  agent.queue_revision = "after";
  for (const action of ["next", "now", "remove"] as const) {
    expect(queueOp(b, action)).toEqual({ op: "queue_action", node: "a1", index: 1, revision: "before", action });
  }
});

test("solo boundaries survive reload and keep identical rows distinct", () => {
  const rows = queueRows({ id: "a1", queue: ["same", "same", "C"], queue_solo: 1, queue_revision: "r" });
  expect(rows.map(r => [r.solo, r.up, r.down])).toEqual([
    [true, false, false], [false, false, true], [false, true, false],
  ]);
  expect(queueOp(rows[0], "now")).not.toEqual(queueOp(rows[1], "now"));
});

test("an older host never receives a bulk interruption from a per-message request", () => {
  const row = queueRows({ id: "a1", queue: ["A"] })[0];
  expect(() => queueOp(row, "now")).toThrow();
  expect(queueOp(row, "start_queue")).toEqual({ op: "send_now", node: "a1" });
  expect(queueOp(row, "remove")).toEqual({ op: "unqueue", node: "a1", index: 0 });
});
