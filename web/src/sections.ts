// Sidebar sections: the pure parts (no DOM, no store), so they can be unit-tested.
// The host owns the layout (src/sections.rs); the client turns a drop or a "Move up"
// into one `agent_move` / `section_move` op and waits for the `layout` frame.
import type { Layout } from "./types";

export const emptyLayout = (): Layout => ({ sections: [], order: [], next: 1 });

/** The section holding an agent: its id, null when it is in no section, undefined when the
 * layout does not know it (the pinned main bot, a child, or an agent the host has not placed yet). */
export function sectionOf(l: Layout, id: string): string | null | undefined {
  for (const s of l.sections) if (s.agents.includes(id)) return s.id;
  return l.order.includes(id) ? null : undefined;
}

/** The full list an agent sits in (a section's agents, or the unsectioned order). */
export function listOf(l: Layout, section: string | null): string[] {
  if (section === null) return l.order;
  return l.sections.find((s) => s.id === section)?.agents ?? [];
}

/** `ids` sorted by their place in `order`; ids not in it keep their order, after the rest. */
export function orderBy(ids: string[], order: string[]): string[] {
  const at = new Map(order.map((id, i) => [id, i]));
  return ids
    .map((id, i) => [id, at.get(id) ?? order.length + i] as const)
    .sort((a, b) => a[1] - b[1])
    .map(([id]) => id);
}

export interface AgentMove { op: "agent_move"; node: string; section: string | null; before?: string }

/** Where a dragged agent lands: before or after `target` in `section`'s list, or at its end
 * (no target). `before` is computed on the list without the dragged agent, so dropping next
 * to itself is a no-op rather than a jump to the end. */
export function dropAgent(l: Layout, node: string, section: string | null, target?: string, where: "before" | "after" = "before"): AgentMove {
  const list = listOf(l, section).filter((x) => x !== node);
  const op: AgentMove = { op: "agent_move", node, section };
  if (!target || target === node) {
    if (target === node) {
      // dropped on itself: stay put
      const full = listOf(l, section);
      const next = full[full.indexOf(node) + 1];
      if (next) op.before = next;
    }
    return op;
  }
  const i = list.indexOf(target);
  if (i < 0) return op;
  const anchor = where === "before" ? target : list[i + 1];
  if (anchor) op.before = anchor;
  return op;
}

/** Whether a move would change anything (a drop back where the agent was does not). */
export function moveChanges(l: Layout, op: AgentMove): boolean {
  const from = sectionOf(l, op.node) ?? null;
  if (from !== op.section) return true;
  const full = listOf(l, from);
  const rest = full.filter((x) => x !== op.node);
  const at = op.before ? rest.indexOf(op.before) : -1;
  return (at < 0 ? rest.length : at) !== full.indexOf(op.node);
}

/** "Move up" / "Move down" among `peers` (the agents shown next to it, in display order).
 * Null at either end. */
export function stepAgent(l: Layout, node: string, section: string | null, peers: string[], dir: -1 | 1): AgentMove | null {
  const i = peers.indexOf(node);
  const j = i + dir;
  if (i < 0 || j < 0 || j >= peers.length) return null;
  return dropAgent(l, node, section, peers[j], dir < 0 ? "before" : "after");
}

/** The index a dragged section moves to when dropped before or after `target`. */
export function dropSection(l: Layout, id: string, target: string, where: "before" | "after"): number | null {
  const ids = l.sections.map((s) => s.id).filter((x) => x !== id);
  const i = ids.indexOf(target);
  if (i < 0) return null;
  return i + (where === "after" ? 1 : 0);
}

/** "Move up" / "Move down" for a section: its new index, or null at either end. */
export function stepSection(l: Layout, id: string, dir: -1 | 1): number | null {
  const i = l.sections.findIndex((s) => s.id === id);
  const j = i + dir;
  if (i < 0 || j < 0 || j >= l.sections.length) return null;
  return j;
}
