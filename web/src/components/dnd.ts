// Dragging agents and sections in the sidebar, with pointer events (not HTML5 DnD): the
// drop line, the dimmed row and the spring-open of a collapsed section are all ours, and
// Playwright drives it with plain mouse moves. A drag starts after 4px of movement, so a
// click still opens the agent. Escape cancels. One op is sent on drop; the sidebar
// re-renders from the `layout` frame that comes back.
import { createSignal } from "solid-js";
import { layout, send, tree } from "../store";
import { dropAgent, dropSection, moveChanges } from "../sections";

export interface DragState { kind: "agent" | "section" | "project"; id: string }
export interface Line { top: number; left: number; width: number }

const [dragging, setDragging] = createSignal<DragState | null>(null);
const [line, setLine] = createSignal<Line | null>(null);
/** The section header (or empty section) an agent would be dropped into. */
const [hoverSection, setHoverSection] = createSignal<string | null>(null);
export { dragging, line, hoverSection };

const folderOf = (id: string) => tree.nodes[id]?.project || tree.nodes[id]?.cwd || "";

type Drop =
  | { kind: "agent"; section: string | null; target?: string; where?: "before" | "after" }
  | { kind: "section"; target: string; where: "before" | "after" }
  | { kind: "project"; target: string; where: "before" | "after" };

let pending: { kind: DragState["kind"]; id: string; x: number; y: number; pointer: number } | null = null;
let drop: Drop | null = null;
let springTimer = 0;
let springFor: string | null = null;
let scrollTimer = 0;

function lineAt(r: DOMRect, y: number, tree: DOMRect): Line {
  return { top: Math.round(y) - 1, left: Math.max(r.left, tree.left), width: Math.min(r.right, tree.right) - Math.max(r.left, tree.left) };
}

function spring(id: string | null) {
  if (springFor === id) return;
  clearTimeout(springTimer);
  springFor = id;
  if (!id) return;
  const s = layout.sections.find((x) => x.id === id);
  if (!s?.collapsed) return;
  // a collapsed section opens after a short hover, so an agent can be placed inside it
  springTimer = window.setTimeout(() => {
    if (dragging() && springFor === id) send({ op: "section_collapse", id, collapsed: false });
  }, 600);
}

/** What is under the pointer, and where the line goes. */
function locate(x: number, y: number) {
  const d = dragging()!;
  const treeEl = document.getElementById("tree");
  const el = document.elementFromPoint(x, y) as HTMLElement | null;
  drop = null;
  setLine(null);
  setHoverSection(null);
  if (!treeEl || !el || !treeEl.contains(el)) return spring(null);
  const tr = treeEl.getBoundingClientRect();
  if (d.kind === "project") {
    spring(null);
    const proj = el.closest<HTMLElement>(".project[data-project]");
    if (!proj || proj.dataset.project === d.id) return;
    const r = proj.getBoundingClientRect();
    const h = proj.querySelector<HTMLElement>(":scope > .folder-row")!.getBoundingClientRect();
    const where = y < r.top + r.height / 2 ? "before" : "after";
    drop = { kind: "project", target: proj.dataset.project!, where };
    setLine(lineAt(r, where === "before" ? h.top - 3 : r.bottom + 2, tr));
    return;
  }
  if (d.kind === "section") {
    spring(null);
    const sec = el.closest<HTMLElement>(".section[data-sec]");
    if (!sec) return;
    const r = sec.getBoundingClientRect();
    const h = sec.querySelector<HTMLElement>(":scope > .sec-head")!.getBoundingClientRect();
    const where = y < r.top + r.height / 2 ? "before" : "after";
    drop = { kind: "section", target: sec.dataset.sec!, where };
    // in the gap above the header, or just below the section's last row
    setLine(lineAt(r, where === "before" ? h.top - 4 : r.bottom + 4, tr));
    return;
  }
  // an agent: onto a header or an empty section (its end), next to an agent, or anywhere
  // in Projects (no section)
  const head = el.closest<HTMLElement>(".sec-head, .sec-empty");
  const secEl = el.closest<HTMLElement>(".section[data-sec]");
  if (head && secEl) {
    const sid = secEl.dataset.sec!;
    spring(sid);
    drop = { kind: "agent", section: sid };
    setHoverSection(sid);
    const last = [...secEl.querySelectorAll<HTMLElement>(":scope > .sec-body > .tl")].pop();
    const r = (last ?? head).getBoundingClientRect();
    setLine(lineAt(r, r.bottom, tr));
    return;
  }
  spring(secEl?.dataset.sec ?? null);
  const tl = el.closest<HTMLElement>(".tl[data-zone]");
  if (tl) {
    const zone = tl.dataset.zone!;
    const section = zone === "none" ? null : zone;
    const target = tl.dataset.tl!;
    // outside sections the agents are grouped by folder: a drop in another folder's group
    // just takes the agent out of its section
    if (section !== null || folderOf(target) === folderOf(d.id)) {
      const r = tl.getBoundingClientRect();
      const row = tl.querySelector<HTMLElement>(".node")!.getBoundingClientRect();
      const where = y < row.top + row.height / 2 ? "before" : "after";
      drop = { kind: "agent", section, target, where };
      setLine(lineAt(r, where === "before" ? r.top : r.bottom, tr));
      if (section) setHoverSection(section);
      return;
    }
  }
  if (secEl) {
    const sid = secEl.dataset.sec!;
    drop = { kind: "agent", section: sid };
    setHoverSection(sid);
    const r = secEl.getBoundingClientRect();
    setLine(lineAt(r, r.bottom, tr));
    return;
  }
  const area = el.closest<HTMLElement>("#tree-projects, #tree-threads");
  if (area) {
    drop = { kind: "agent", section: null };
    const r = area.querySelector<HTMLElement>(".group-label")!.getBoundingClientRect();
    setLine(lineAt(r, r.bottom, tr));
  }
}

/** Scrolls the list while the pointer is near its top or bottom edge. */
function autoscroll(y: number) {
  clearInterval(scrollTimer);
  const t = document.getElementById("tree");
  if (!t) return;
  const r = t.getBoundingClientRect();
  const dir = y < r.top + 24 ? -1 : y > r.bottom - 24 ? 1 : 0;
  if (dir) scrollTimer = window.setInterval(() => t.scrollBy(0, dir * 8), 16);
}

function onMove(e: PointerEvent) {
  if (!pending || e.pointerId !== pending.pointer) return;
  if (!dragging()) {
    if (Math.hypot(e.clientX - pending.x, e.clientY - pending.y) < 4) return;
    setDragging({ kind: pending.kind, id: pending.id });
    document.body.classList.add("dragging");
  }
  e.preventDefault();
  locate(e.clientX, e.clientY);
  autoscroll(e.clientY);
}

function finish(commit: boolean) {
  const d = dragging();
  const target = drop;
  document.removeEventListener("pointermove", onMove, true);
  document.removeEventListener("pointerup", onUp, true);
  document.removeEventListener("keydown", onKey, true);
  window.removeEventListener("blur", onBlur);
  clearTimeout(springTimer);
  clearInterval(scrollTimer);
  springFor = null;
  pending = null;
  drop = null;
  setDragging(null);
  setLine(null);
  setHoverSection(null);
  document.body.classList.remove("dragging");
  if (!d) return;
  // the click that follows a drag must not open the agent or toggle the section
  const swallow = (ev: MouseEvent) => {
    ev.stopPropagation();
    ev.preventDefault();
  };
  window.addEventListener("click", swallow, { capture: true, once: true });
  setTimeout(() => window.removeEventListener("click", swallow, true), 0);
  if (!commit || !target) return;
  if (target.kind === "project" && d.kind === "project") {
    const paths = [...document.querySelectorAll<HTMLElement>("#tree-projects .project[data-project]")].map((e) => e.dataset.project!).filter((p) => p !== d.id);
    const i = paths.indexOf(target.target);
    if (i >= 0) {
      const before = target.where === "before" ? target.target : paths[i + 1];
      send({ op: "project_move", path: d.id, ...(before ? { before } : {}) });
    }
  } else if (target.kind === "section" && d.kind === "section") {
    const index = dropSection(layout, d.id, target.target, target.where);
    const now = layout.sections.findIndex((s) => s.id === d.id);
    if (index !== null && index !== now) send({ op: "section_move", id: d.id, index });
  } else if (target.kind === "agent" && d.kind === "agent") {
    const op = dropAgent(layout, d.id, target.section, target.target, target.where);
    if (moveChanges(layout, op)) send({ ...op });
  }
}

function onUp(e: PointerEvent) {
  if (pending && e.pointerId === pending.pointer) finish(true);
}
function onKey(e: KeyboardEvent) {
  if (e.key === "Escape" && pending) {
    e.preventDefault();
    e.stopPropagation();
    finish(false);
  }
}
function onBlur() {
  finish(false);
}

/** pointerdown on a draggable row or section header. */
export function beginDrag(e: PointerEvent, kind: DragState["kind"], id: string) {
  if (e.button !== 0 || pending) return;
  const t = e.target as HTMLElement;
  if (t.closest("button, input, [data-act]")) return;
  pending = { kind, id, x: e.clientX, y: e.clientY, pointer: e.pointerId };
  document.addEventListener("pointermove", onMove, true);
  document.addEventListener("pointerup", onUp, true);
  document.addEventListener("keydown", onKey, true);
  window.addEventListener("blur", onBlur);
}
