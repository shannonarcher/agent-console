import type { TreeNode } from "./types";

export type QueueAction = "next" | "now" | "remove" | "start_queue" | "up" | "down";

// Capture index and revision together when rendering, including duplicate strings.
export function queueRows(n?: Pick<TreeNode, "id" | "queue" | "queue_revision" | "queue_solo">) {
  const solo = n?.queue_solo ?? 0;
  return n?.queue?.map((text, index, all) => ({
    node: n.id, revision: n.queue_revision, text, index,
    solo: index < solo,
    up: index > 0 && index !== solo,
    down: index + 1 < all.length && index + 1 !== solo,
  })) ?? [];
}

export type QueueRow = ReturnType<typeof queueRows>[number];

export function queueOp({ node, revision, index }: QueueRow, action: QueueAction) {
  if (revision) return { op: "queue_action", node, revision, index, action };
  // Older hosts only understand bulk send_now and positional unqueue.
  if (action === "remove") return { op: "unqueue", node, index };
  if (action === "start_queue") return { op: "send_now", node };
  throw new Error("This host cannot prioritize messages.");
}
