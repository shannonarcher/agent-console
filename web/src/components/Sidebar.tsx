import { createEffect, createMemo, createRoot, createSelector, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { archivedOpen, connected, current, engineLabel, layout, openNode, routines, send, setArchivedOpen, tree, turn, unread, userName } from "../store";
import { orderBy, stepAgent, stepSection } from "../sections";
import type { Section, TreeNode } from "../types";
import { confirmDialog, openNewDialog, openSettings } from "./Dialogs";
import { CleanupDialog, openCleanup } from "./Cleanup";
import { beginDrag, dragging, hoverSection, line } from "./dnd";
import { Icon, stripeColor, type IconName } from "./icons";
import { AgentAvatar, avatarOf, UserAvatar } from "./Profile";
import { openPalette } from "./Palette";
import { nextLine } from "../routines";

// parent id -> child ids, in server order. Recomputed only when the tree's shape changes,
// not when a node's status or title changes.
const byParent = createRoot(() => createMemo(() => {
  const m = new Map<string | null, string[]>();
  for (const id of tree.order) {
    const n = tree.nodes[id];
    if (!n) continue;
    const k = n.parent ?? null;
    const list = m.get(k);
    if (list) list.push(id);
    else m.set(k, [id]);
  }
  return m;
}));
const isActive = createRoot(() => createSelector(current));

const folderOf = (id: string) => tree.nodes[id]?.project || tree.nodes[id]?.cwd || "";
const sameList = (a: string[], b: string[]) => a.length === b.length && a.every((x, i) => x === b[i]);

/** Where each live top-level agent shows: a section, Pinned (unsectioned Main), or a project
 * folder group (Threads: no folder), each list in the user's order. It reads the layout and
 * each node's parent, archived, main and folder, never its status, so a turn starting or
 * ending does not recompute it. */
export const view = createRoot(() =>
  createMemo(() => {
    const roots = (byParent().get(null) || []).filter((id) => !tree.nodes[id]?.archived);
    const remaining = new Set(roots);
    const inSection = new Map<string, string>();
    const sections = new Map<string, string[]>();
    for (const s of layout.sections) {
      const ids = s.agents.filter((id) => remaining.delete(id));
      for (const id of ids) inSection.set(id, s.id);
      sections.set(s.id, ids);
    }
    const pinned = [...remaining].filter((id) => tree.nodes[id]?.main);
    for (const id of pinned) remaining.delete(id);
    const rest = orderBy([...remaining], layout.order);
    // folder groups keep today's order (by their first agent in the tree); the agents in a
    // group follow the layout's order
    const groups = new Map<string, string[]>();
    for (const id of remaining) if (!groups.has(folderOf(id))) groups.set(folderOf(id), []);
    for (const id of rest) groups.get(folderOf(id))!.push(id);
    const loose = groups.get("") ?? [];
    groups.delete("");
    return { pinned, sections, inSection, groups, loose };
  }),
);
/** The project folders shown, as a stable list (it only changes when a folder comes or goes). */
const projectPaths = createRoot(() => createMemo(() => orderBy([...view().groups.keys()], layout.projects ?? []), [], { equals: sameList }));

/** The section a shown agent is in (null: none), and the agents shown next to it. */
function placeOf(id: string): { section: string | null; peers: string[] } {
  const v = view();
  const section = v.inSection.get(id) ?? null;
  if (section) return { section, peers: v.sections.get(section) ?? [] };
  if (v.pinned.includes(id)) return { section: null, peers: v.pinned };
  const f = folderOf(id);
  return { section: null, peers: f ? v.groups.get(f) ?? [] : v.loose };
}
/** A top-level agent that can go in a section: live and writable. */
export const placeable = (n: TreeNode) => !n.parent && !n.readonly && !n.archived;

/** A row or header moved from the keyboard keeps its focus once the new layout is drawn
 * (a selector, applied after the next redraw). */
let refocus: string | null = null;
function stepRow(id: string, dir: -1 | 1) {
  const { section, peers } = placeOf(id);
  const op = stepAgent(layout, id, section, peers, dir);
  if (!op) return;
  refocus = `#tree .tl[data-tl="${id}"] > .node`;
  send({ ...op });
}

// The agent list can be collapsed away (remembered per browser); the chat head shows a
// button to bring it back.
const SIDE_KEY = "ac.side";
const [sideOpen, setSideOpenState] = createSignal(
  (() => {
    try {
      return localStorage.getItem(SIDE_KEY) !== "0";
    } catch {
      return true;
    }
  })(),
);
export { sideOpen };
export function setSideOpen(v: boolean) {
  setSideOpenState(v);
  try {
    localStorage.setItem(SIDE_KEY, v ? "1" : "0");
  } catch {}
}
const GHOST = { id: "", title: "", status: "", engine: "", model: "", effort: "", perm_mode: "", cwd: "", created: 0, parent: null } as TreeNode;

// ---------- creating and renaming sections (inline, in the list) ----------
/** A new-section name field after the last section; `node`: move that agent in once made. */
const [creating, setCreating] = createSignal<{ node?: string } | null>(null);
const [renaming, setRenaming] = createSignal<string | null>(null);
export function startNewSection(node?: string) {
  if (!sideOpen()) setSideOpen(true);
  setRenaming(null);
  setCreating({ node });
}
export function startRenameSection(id: string) {
  if (!sideOpen()) setSideOpen(true);
  setCreating(null);
  setRenaming(id);
}
export function deleteSection(s: Section) {
  const shown = (view().sections.get(s.id) ?? []).length;
  const hidden = s.agents.length - shown;
  const go = () => send({ op: "section_delete", id: s.id });
  if (!s.agents.length) return go();
  const destination = s.agents.some((id) => tree.nodes[id]?.main) ? "outside the section (the main bot returns to Pinned)" : "back to Projects";
  const what = s.agents.length === 1 ? "its agent moves" : `its ${s.agents.length} agents move`;
  confirmDialog("Delete section?", `"${s.name}" goes away and ${what} ${destination}${hidden ? ` (${hidden} archived)` : ""}. No agent is archived or deleted.`, go);
}
const focusSection = (id: string) => setTimeout(() => document.querySelector<HTMLElement>(`.section[data-sec="${id}"] > .sec-head`)?.focus(), 0);
/** Moves a project folder one place up or down among the projects shown. */
function moveProject(path: string, dir: -1 | 1) {
  const paths = projectPaths();
  const i = paths.indexOf(path);
  const j = i + dir;
  if (i < 0 || j < 0 || j >= paths.length) return;
  refocus = projectSel(path);
  // up: before the previous folder; down: before the one after the next, or the end
  const before = dir < 0 ? paths[j] : paths[j + 1];
  send({ op: "project_move", path, ...(before ? { before } : {}) });
}
const projectSel = (path: string) => "#tree .project[data-project=" + JSON.stringify(path) + "] > .folder-row";
function projectItems(path: string): Entry[] {
  const paths = projectPaths();
  const i = paths.indexOf(path);
  const out: Entry[] = [];
  if (i > 0) out.push({ label: "Move up", icon: "up", run: () => moveProject(path, -1) });
  if (i >= 0 && i < paths.length - 1) out.push({ label: "Move down", icon: "down", run: () => moveProject(path, 1) });
  return out;
}

function moveSection(id: string, dir: -1 | 1) {
  const index = stepSection(layout, id, dir);
  if (index === null) return;
  refocus = `#tree .section[data-sec="${id}"] > .sec-head`;
  send({ op: "section_move", id, index });
}
/** The fold state last asked for, per section: two quick clicks (a double-click on the
 * name) cancel out instead of both reading the state from before the host answered. */
const asked = new Map<string, { collapsed: boolean; at: number }>();
function toggleSection(s: Section) {
  const a = asked.get(s.id);
  const now = a && performance.now() - a.at < 1000 ? a.collapsed : s.collapsed;
  asked.set(s.id, { collapsed: !now, at: performance.now() });
  send({ op: "section_collapse", id: s.id, collapsed: !now });
}
export function newAgentIn(s: Section) {
  openNewDialog(null, { id: s.id, name: s.name });
}

/** The name field that creates or renames a section. Enter or leaving the field saves,
 * Escape cancels; a blank name is never sent. */
function NameField(p: { value: string; label: string; done: (name: string | null) => void }) {
  let input!: HTMLInputElement;
  let closed = false;
  const close = (name: string | null) => {
    if (closed) return;
    closed = true;
    p.done(name === null ? null : name.trim() || null);
  };
  onMount(() => {
    input.focus();
    input.select();
  });
  return (
    <input
      ref={input}
      class="sec-input"
      value={p.value}
      placeholder="Section name"
      aria-label={p.label}
      maxlength={120}
      spellcheck={false}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") close(input.value);
        else if (e.key === "Escape") close(null);
        else return;
        e.preventDefault();
      }}
      onBlur={() => close(input.value)}
    />
  );
}

// ---------- context menus (right-click, Shift+F10 or the Menu key; ⋯ on hover) ----------
interface MenuState { kind: "agent" | "section" | "project"; id: string; x: number; y: number; anchor: HTMLElement }
const [menu, setMenu] = createSignal<MenuState | null>(null);
function openMenu(id: string, x: number, y: number, anchor: HTMLElement, kind: MenuState["kind"] = "agent") {
  setMenu({ kind, id, x, y, anchor });
}
function closeMenu(refocusAnchor = true) {
  const m = menu();
  setMenu(null);
  if (m && refocusAnchor && m.anchor.isConnected) m.anchor.focus();
}

/** Open the agent and put the cursor in its title (the header title is the rename field). */
function rename(id: string) {
  openNode(id);
  setTimeout(() => {
    const t = document.getElementById("head-title") as HTMLInputElement | null;
    t?.focus();
    t?.select();
  }, 0);
}
function deleteNode(n: TreeNode) {
  const kids = tree.order.filter((id) => tree.nodes[id]?.parent === n.id).length;
  confirmDialog(
    "Delete agent?",
    `Remove "${n.title}"${kids ? " and its children" : ""} from the console. The engine's own session files are not touched.`,
    () => send({ op: "delete", node: n.id }),
  );
}

interface Item { label: string; icon: IconName; run?: () => void; danger?: boolean; sub?: () => Entry[]; current?: boolean; keep?: boolean }
const SEP = "sep" as const;
type Entry = Item | typeof SEP;

/** "Move to section ▸": every section, then No section and New section…. */
function sectionChoices(n: TreeNode): Entry[] {
  const here = view().inSection.get(n.id) ?? null;
  const out: Entry[] = layout.sections.map((s) => ({
    label: s.name,
    icon: (s.id === here ? "check" : "folder") as IconName,
    current: s.id === here,
    run: () => s.id !== here && send({ op: "agent_move", node: n.id, section: s.id }),
  }));
  if (out.length) out.push(SEP);
  if (here) out.push({ label: "No section", icon: "x", run: () => send({ op: "agent_move", node: n.id, section: null }) });
  out.push({ label: "New section…", icon: "folder-plus", keep: true, run: () => startNewSection(n.id) });
  return out;
}

function itemsFor(n: TreeNode): Entry[] {
  const inTurn = !!turn[n.id] || n.status === "working" || n.status === "waiting";
  const out: Entry[] = [{ label: "Rename", icon: "pencil", run: () => rename(n.id) }];
  if (!n.parent && !n.readonly)
    out.push(
      n.main
        ? { label: "Unset main bot", icon: "star", run: () => send({ op: "set_main", node: n.id, main: false }) }
        : { label: "Make main bot", icon: "star", run: () => send({ op: "set_main", node: n.id, main: true }) },
    );
  if (placeable(n)) {
    out.push({ label: "Move to section", icon: "folder", sub: () => sectionChoices(n) });
    const { peers } = placeOf(n.id);
    const i = peers.indexOf(n.id);
    if (i > 0) out.push({ label: "Move up", icon: "up", run: () => stepRow(n.id, -1) });
    if (i >= 0 && i < peers.length - 1) out.push({ label: "Move down", icon: "down", run: () => stepRow(n.id, 1) });
  }
  if (!n.readonly) {
    out.push({ label: "New child", icon: "plus", run: () => openNewDialog(n.id) });
    out.push(SEP);
    if (inTurn) out.push({ label: "Interrupt", icon: "stop", run: () => send({ op: "interrupt", node: n.id }) });
    if (n.status === "ended") out.push({ label: "Resume", icon: "play", run: () => send({ op: "resume", node: n.id }) });
    else out.push({ label: "End", icon: "power", run: () => send({ op: "end", node: n.id }) });
    out.push(
      n.perm_mode === "auto"
        ? { label: "Switch to ask mode", icon: "shield", run: () => send({ op: "mode", node: n.id, mode: "ask" }) }
        : { label: "Switch to auto mode", icon: "zap", run: () => send({ op: "mode", node: n.id, mode: "auto" }) },
    );
  }
  out.push(SEP);
  out.push({ label: n.archived ? "Restore" : "Archive", icon: "archive", run: () => send({ op: n.archived ? "restore" : "archive", node: n.id }) });
  out.push({ label: "Delete…", icon: "trash", run: () => deleteNode(n), danger: true });
  return out;
}

function sectionItems(s: Section): Entry[] {
  const i = layout.sections.findIndex((x) => x.id === s.id);
  const out: Entry[] = [
    { label: "Rename", icon: "pencil", keep: true, run: () => startRenameSection(s.id) },
    { label: "New agent here", icon: "plus", run: () => newAgentIn(s) },
  ];
  if (i > 0) out.push({ label: "Move up", icon: "up", run: () => moveSection(s.id, -1) });
  if (i < layout.sections.length - 1) out.push({ label: "Move down", icon: "down", run: () => moveSection(s.id, 1) });
  out.push(SEP, { label: "Delete section…", icon: "trash", run: () => deleteSection(s), danger: true });
  return out;
}

/** One menu's buttons. An item with `sub` opens a flyout (hover, click, → or Enter). */
function MenuItems(p: { items: Entry[]; onRun: (it: Item) => void; onHover: (it: Item, btn: HTMLElement) => void; subOpen?: string }) {
  return (
    <For each={p.items}>
      {(it) =>
        it === SEP ? (
          <div class="sep" role="separator" />
        ) : (
          <button
            type="button"
            class={"item" + (it.danger ? " danger" : "") + (it.current ? " current" : "") + (it.sub ? " has-sub" : "")}
            role={it.current ? "menuitemradio" : "menuitem"}
            aria-checked={it.current ? true : undefined}
            aria-haspopup={it.sub ? "menu" : undefined}
            aria-expanded={it.sub ? p.subOpen === it.label : undefined}
            data-label={it.label}
            onPointerEnter={(e) => p.onHover(it, e.currentTarget)}
            onClick={(e) => (it.sub ? p.onHover(it, e.currentTarget) : p.onRun(it))}
          >
            <Icon name={it.icon} />
            <span class="label">{it.label}</span>
            <Show when={it.sub}>
              <span class="sub-chev">
                <Icon name="chevron" />
              </span>
            </Show>
          </button>
        )
      }
    </For>
  );
}

function ContextMenu() {
  let el!: HTMLDivElement;
  let subEl: HTMLDivElement | undefined;
  const node = () => (menu()?.kind === "agent" ? tree.nodes[menu()!.id] : undefined);
  const section = () => (menu()?.kind === "section" ? layout.sections.find((s) => s.id === menu()!.id) : undefined);
  const project = () => (menu()?.kind === "project" ? menu()!.id : undefined);
  const entries = (): Entry[] => (node() ? itemsFor(node()!) : section() ? sectionItems(section()!) : project() ? projectItems(project()!) : []);
  const [sub, setSub] = createSignal<{ label: string; items: Entry[]; top: number; focus: boolean } | null>(null);
  const hover = (it: Item, btn: HTMLElement, focus = false) => {
    if (!it.sub) {
      // another item of the main menu closes the flyout
      if (sub() && !subEl?.contains(btn)) setSub(null);
      return;
    }
    if (sub()?.label === it.label && !focus) return;
    setSub({ label: it.label, items: it.sub(), top: btn.offsetTop - 5, focus });
  };
  createEffect(on(menu, () => setSub(null)));
  // the flyout opens to the right, or to the left when there is no room
  createEffect(() => {
    const s = sub();
    if (!s || !subEl) return;
    const r = el.getBoundingClientRect();
    subEl.classList.toggle("left", r.right + subEl.offsetWidth > window.innerWidth - 8);
    // and stays above the bottom of the window
    const over = r.top + s.top + subEl.offsetHeight - (window.innerHeight - 8);
    if (over > 0) subEl.style.top = Math.max(-r.top + 8, s.top - over) + "px";
    if (s.focus) subEl.querySelector<HTMLElement>(".item")?.focus();
  });
  const run = (it: Item) => {
    // items that open a field or a dialog leave the focus to it
    closeMenu(!it.danger && !it.keep);
    it.run?.();
  };
  // Keep the menu inside the viewport and focus its first item once it is laid out.
  createEffect(() => {
    const m = menu();
    if (!m || !entries().length) return;
    const r = el.getBoundingClientRect();
    el.style.left = Math.max(8, Math.min(m.x, window.innerWidth - r.width - 8)) + "px";
    el.style.top = Math.max(8, Math.min(m.y, window.innerHeight - r.height - 8)) + "px";
    el.querySelector<HTMLElement>(".item")?.focus();
    const away = (e: PointerEvent) => {
      if (!el.contains(e.target as Node)) closeMenu(false);
    };
    const bye = () => closeMenu(false);
    document.addEventListener("pointerdown", away, true);
    window.addEventListener("resize", bye);
    window.addEventListener("blur", bye);
    onCleanup(() => {
      document.removeEventListener("pointerdown", away, true);
      window.removeEventListener("resize", bye);
      window.removeEventListener("blur", bye);
    });
  });
  const onKey = (e: KeyboardEvent) => {
    const inSub = !!subEl && subEl.contains(document.activeElement);
    const box = inSub ? subEl! : el;
    const items = [...box.querySelectorAll<HTMLElement>(":scope > .item")];
    const cur = document.activeElement as HTMLElement;
    const i = items.indexOf(cur);
    const go = (j: number) => items[(j + items.length) % items.length]?.focus();
    if (e.key === "ArrowDown") go(i + 1);
    else if (e.key === "ArrowUp") go(i - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(items.length - 1);
    else if (!inSub && (e.key === "ArrowRight" || e.key === "Enter" || e.key === " ") && cur?.classList.contains("has-sub")) {
      const it = entries().find((x) => x !== SEP && x.label === cur.dataset.label) as Item | undefined;
      if (it) hover(it, cur, true);
    } else if (inSub && (e.key === "ArrowLeft" || e.key === "Escape")) {
      setSub(null);
      el.querySelector<HTMLElement>(":scope > .item.has-sub")?.focus();
    } else if (e.key === "Escape" || e.key === "Tab") closeMenu();
    else return;
    e.preventDefault();
  };
  const title = () => node()?.title ?? section()?.name ?? (project() ? baseName(project()!) : "");
  return (
    <Show when={entries().length}>
      <div class="menu" role="menu" aria-label={`Actions for ${title()}`} ref={el} onKeyDown={onKey} onContextMenu={(e) => e.preventDefault()}>
        <MenuItems items={entries()} onRun={run} onHover={(it, b) => hover(it, b)} subOpen={sub()?.label} />
        <Show when={sub()}>
          {(s) => (
            <div class="menu submenu" role="menu" aria-label={s().label} ref={subEl} style={{ top: s().top + "px" }}>
              <MenuItems items={s().items} onRun={run} onHover={() => {}} />
            </div>
          )}
        </Show>
      </div>
    </Show>
  );
}

// Folded rows (agents whose children are hidden, project folders), per browser.
const FOLD_KEY = "ac.folds";
const [folds, setFolds] = createSignal<Record<string, boolean>>(
  (() => {
    try {
      return JSON.parse(localStorage.getItem(FOLD_KEY) || "{}") as Record<string, boolean>;
    } catch {
      return {};
    }
  })(),
);
function toggleFold(key: string) {
  const next = { ...folds(), [key]: !folds()[key] };
  if (!next[key]) delete next[key];
  setFolds(next);
  try {
    localStorage.setItem(FOLD_KEY, JSON.stringify(next));
  } catch {}
}

/** A row's status on the right: a spinner while working, amber while it waits on the user,
 * blue when a turn finished while another chat was open, nothing when idle. */
function dotClass(n: TreeNode) {
  if (n.status === "waiting") return "waiting";
  if (turn[n.id] || n.status === "working") return "working";
  if (unread[n.id]) return "unread";
  return n.status;
}

function NodeRow(p: { id: string; depth: number }) {
  const n = () => tree.nodes[p.id] ?? GHOST;
  const ownRoutines = () => routines().filter((r) => r.owner === p.id && r.enabled);
  const hasKids = () => !!byParent().get(p.id)?.length;
  let row!: HTMLDivElement;
  const menuHere = () => {
    const r = row.getBoundingClientRect();
    openMenu(p.id, r.left + 44, r.bottom - 2, row);
  };
  return (
    <div
      ref={row}
      class={
        "node " + n().status + (isActive(p.id) ? " active" : "") + (n().readonly ? " readonly" : "") + (n().perm_mode === "ask" ? " ask" : "") +
        (n().routine ? " routine-run" : "") + (n().archived ? " archived" : "") + (unread[p.id] ? " unread" : "")
      }
      data-id={p.id}
      onPointerDown={(e) => placeable(n()) && beginDrag(e, "agent", p.id)}
      tabindex={0}
      style={{ "--stripe": stripeColor(p.id), "--depth": p.depth }}
      title={`${n().title}\n${engineLabel(n().engine)} ${n().model}@${n().effort}${n().readonly ? " · subagent" : ""}\n${n().cwd}${n().branch ? ` (${n().branch})` : ""}`}
      onClick={(e) => {
        const btn = (e.target as HTMLElement).closest<HTMLElement>("[data-act]");
        const act = btn?.dataset.act;
        if (act) e.stopPropagation();
        if (act === "fold") return toggleFold(p.id);
        if (act === "menu") {
          const b = btn!.getBoundingClientRect();
          openMenu(p.id, b.left, b.bottom + 4, row);
          return;
        }
        if (act === "restore") return send({ op: "restore", node: p.id });
        if (act === "child") return openNewDialog(p.id);
        openNode(p.id);
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        openMenu(p.id, e.clientX, e.clientY, row);
      }}
      onKeyDown={(e) => {
        if (e.target !== row) return;
        if (e.key === "Enter" || e.key === " ") openNode(p.id);
        else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) menuHere();
        else if (e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp") && placeable(n())) stepRow(p.id, e.key === "ArrowDown" ? 1 : -1);
        else if ((e.key === "ArrowRight" || e.key === "ArrowLeft") && hasKids() && !!folds()[p.id] === (e.key === "ArrowRight")) toggleFold(p.id);
        else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          const rows = [...document.querySelectorAll<HTMLElement>("#tree .node")];
          rows[rows.indexOf(row) + (e.key === "ArrowDown" ? 1 : -1)]?.focus();
        } else return;
        e.preventDefault();
      }}
    >
      <span class={"chev" + (folds()[p.id] ? "" : " open")} data-act={hasKids() ? "fold" : undefined} aria-hidden="true">
        <Show when={hasKids()}>
          <Icon name="chevron" />
        </Show>
      </span>
      <AgentAvatar avatar={avatarOf(n())} />
      <span class="title">{n().title}</span>
      <Show when={n().routine}>
        <span class="routine-mark" title="A routine run">
          <Icon name="repeat" />
        </span>
      </Show>
      <Show when={!n().archived && ownRoutines().length}>
        <span
          class={"owns-routines" + (ownRoutines().some((r) => r.waiting) ? " needs-you" : "")}
          title={ownRoutines().map((r) => (r.waiting ? `${r.name}: needs you since ${r.waiting.since_text} (${r.waiting.what})` : `${r.name}: ${nextLine(r)}`)).join("\n")}
        >
          <Icon name="repeat" />
          {ownRoutines().some((r) => r.waiting) ? "needs you" : ownRoutines().length > 1 ? `${ownRoutines().length} routines` : "routine"}
        </span>
      </Show>
      <Show when={n().readonly}>
        <span class="sub-mark" title="Subagent (read-only)">
          <Icon name="eye" />
        </span>
      </Show>
      <span class={"dot " + dotClass(n())} title={unread[p.id] ? "new output" : n().status} />
      <span class="actions">
        <Show when={n().archived}>
          <button class="ghost-btn restore" data-act="restore" tabindex={-1} title="Restore" aria-label={`Restore ${n().title}`}>
            Restore
          </button>
        </Show>
        <Show when={!n().readonly && !n().archived}>
          <button class="icon-btn" data-act="child" tabindex={-1} title="New child agent" aria-label="New child agent">
            <Icon name="plus" />
          </button>
        </Show>
        <button class="icon-btn" data-act="menu" tabindex={-1} title="Actions" aria-label={`Actions for ${n().title}`}>
          <Icon name="more" />
        </button>
      </span>
    </div>
  );
}

/** Children of `parent`: all but the archived ones, which are listed once, in Archived
 * (finished routine runs among them); under an archived parent its whole subtree shows there. */
function Branch(p: { parent: string; depth: number }) {
  const kids = () => {
    const list = byParent().get(p.parent) || [];
    return tree.nodes[p.parent]?.archived ? list : list.filter((id) => !tree.nodes[id]?.archived);
  };
  return <For each={kids()}>{(id) => <Subtree id={id} depth={p.depth} />}</For>;
}

function Subtree(p: { id: string; depth: number }) {
  return (
    <>
      <NodeRow id={p.id} depth={p.depth} />
      <Show when={byParent().get(p.id)?.length && !folds()[p.id]}>
        <div class="children">
          <Branch parent={p.id} depth={p.depth + 1} />
        </div>
      </Show>
    </>
  );
}

/** A top-level agent that can be dragged: its row and its children move as one block.
 * `zone`: the section it is shown in, or "none" (Projects / Threads). */
function TopLevel(p: { id: string; zone: string }) {
  return (
    <div class={"tl" + (dragging()?.id === p.id ? " dragging" : "")} data-tl={p.id} data-zone={p.zone}>
      <Subtree id={p.id} depth={0} />
    </div>
  );
}

const baseName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;
const monthOf = (ms: number) => new Date(ms).toLocaleDateString([], { month: "long", year: "numeric" });

/** A project folder and the agents working in it (Delta's Projects group). */
function ProjectGroup(p: { path: string }) {
  const key = () => "p:" + p.path;
  const open = () => !folds()[key()];
  const ids = () => view().groups.get(p.path) ?? [];
  return (
    <div class={"project" + (dragging()?.kind === "project" && dragging()?.id === p.path ? " dragging" : "")} data-project={p.path}>
      <div
        class="folder-row"
        onPointerDown={(e) => beginDrag(e, "project", p.path)}
        onContextMenu={(e) => {
          e.preventDefault();
          openMenu(p.path, e.clientX, e.clientY, e.currentTarget, "project");
        }}
        role="button"
        tabindex={0}
        aria-expanded={open()}
        title={p.path}
        onClick={() => toggleFold(key())}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") toggleFold(key());
          else if (e.altKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) moveProject(p.path, e.key === "ArrowDown" ? 1 : -1);
          else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
            const r = e.currentTarget.getBoundingClientRect();
            openMenu(p.path, r.left + 24, r.bottom - 2, e.currentTarget, "project");
          } else return;
          e.preventDefault();
        }}
      >
        <span class="folder-ic">
          <Icon name={open() ? "folder-open" : "folder"} />
        </span>
        <span class="title">{baseName(p.path) || p.path}</span>
      </div>
      <Show when={open()}>
        <For each={ids()}>{(id) => <TopLevel id={id} zone="none" />}</For>
      </Show>
    </div>
  );
}

/** A user's section: a quiet header (chevron, name, count; + and ⋯ on hover) and its agents. */
function SectionBlock(p: { s: Section }) {
  const ids = () => view().sections.get(p.s.id) ?? [];
  const open = () => !p.s.collapsed;
  let head!: HTMLDivElement;
  const toggle = () => toggleSection(p.s);
  const menuAt = (x: number, y: number) => openMenu(p.s.id, x, y, head, "section");
  return (
    <div
      class={"section" + (p.s.collapsed ? " collapsed" : "") + (dragging()?.id === p.s.id ? " dragging" : "") + (hoverSection() === p.s.id ? " drop-into" : "")}
      data-sec={p.s.id}
    >
      <div
        ref={head}
        class={"sec-head" + (renaming() === p.s.id ? " editing" : "")}
        role="button"
        tabindex={0}
        aria-expanded={open()}
        title={p.s.name}
        onPointerDown={(e) => beginDrag(e, "section", p.s.id)}
        onClick={(e) => {
          const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
          if (act === "new") return newAgentIn(p.s);
          if (act === "menu") {
            const b = (e.target as HTMLElement).closest("button")!.getBoundingClientRect();
            return menuAt(b.left, b.bottom + 4);
          }
          if (renaming() !== p.s.id) toggle();
        }}
        onDblClick={(e) => (e.target as HTMLElement).closest(".sec-name") && startRenameSection(p.s.id)}
        onContextMenu={(e) => {
          e.preventDefault();
          menuAt(e.clientX, e.clientY);
        }}
        onKeyDown={(e) => {
          if (e.target !== head) return;
          if (e.key === "Enter" || e.key === " ") toggle();
          else if (e.key === "F2") startRenameSection(p.s.id);
          else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
            const r = head.getBoundingClientRect();
            menuAt(r.left + 24, r.bottom - 2);
          } else if (e.altKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) moveSection(p.s.id, e.key === "ArrowDown" ? 1 : -1);
          else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
            if (p.s.collapsed === (e.key === "ArrowRight")) toggle();
          } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            const rows = [...document.querySelectorAll<HTMLElement>("#tree .node, #tree .sec-head")];
            rows[rows.indexOf(head) + (e.key === "ArrowDown" ? 1 : -1)]?.focus();
          } else return;
          e.preventDefault();
        }}
      >
        <span class={"chev" + (open() ? " open" : "")} aria-hidden="true">
          <Icon name="chevron" />
        </span>
        <Show
          when={renaming() === p.s.id}
          fallback={<span class="sec-name">{p.s.name}</span>}
        >
          <NameField
            value={p.s.name}
            label="Section name"
            done={(name) => {
              setRenaming(null);
              if (name && name !== p.s.name) send({ op: "section_rename", id: p.s.id, name });
              focusSection(p.s.id);
            }}
          />
        </Show>
        <span class="sec-count" aria-label={`${ids().length} agents`}>
          {ids().length || ""}
        </span>
        <span class="actions">
          <button class="icon-btn" data-act="new" tabindex={-1} title={`New agent in ${p.s.name}`} aria-label={`New agent in ${p.s.name}`}>
            <Icon name="plus" />
          </button>
          <button class="icon-btn" data-act="menu" tabindex={-1} title="Section actions" aria-label={`Actions for section ${p.s.name}`}>
            <Icon name="more" />
          </button>
        </span>
      </div>
      <Show when={open()}>
        <div class="sec-body">
          <For each={ids()} fallback={<div class="sec-empty">Drop agents here</div>}>
            {(id) => <TopLevel id={id} zone={p.s.id} />}
          </For>
        </div>
      </Show>
    </div>
  );
}

export function Sidebar() {
  const archivedRoots = () =>
    tree.order.filter((id) => {
      const n = tree.nodes[id];
      return n?.archived && (!n.parent || !tree.nodes[n.parent]?.archived);
    });
  const anyLive = () => !!(byParent().get(null) || []).some((id) => !tree.nodes[id]?.archived);
  // Archived: newest first, by month
  const archivedMonths = () => {
    const at = (id: string) => tree.nodes[id]?.updated ?? tree.nodes[id]?.created ?? 0;
    const m = new Map<string, string[]>();
    for (const id of [...archivedRoots()].sort((a, b) => at(b) - at(a))) {
      const k = monthOf(at(id));
      const list = m.get(k);
      if (list) list.push(id);
      else m.set(k, [id]);
    }
    return [...m.entries()];
  };
  const toggleArchived = () => setArchivedOpen((v) => !v);
  // while an agent is dragged, Projects stays a drop target even when it has no agents
  const draggingAgent = () => dragging()?.kind === "agent";
  // a row moved with Alt+Arrow or "Move up / down" gets its focus back after the redraw
  createEffect(
    on([view, projectPaths], () => {
      const sel = refocus;
      if (!sel) return;
      refocus = null;
      requestAnimationFrame(() => document.querySelector<HTMLElement>(sel)?.focus());
    }),
  );
  return (
    <aside id="sidebar" hidden={!sideOpen()}>
      <div class="side-head bar">
        <button id="btn-side-close" class="icon-btn" title="Hide the agent list" aria-label="Hide the agent list" onClick={() => setSideOpen(false)}>
          <Icon name="sidebar" />
        </button>
        <button id="btn-palette" class="icon-btn" title="Search agents and commands (Ctrl+K)" aria-label="Search agents and commands" onClick={() => openPalette()}>
          <Icon name="search" />
        </button>
        <span class="grow" />
        <button id="btn-new" class="icon-btn" title="New agent (Ctrl+N)" aria-label="New agent" onClick={() => openNewDialog(null)}>
          <Icon name="plus" />
        </button>
      </div>
      <div class="side-org">
        <span class="org-name">Agent Console</span>
        <span class="grow" />
        <button id="btn-new-section" class="icon-btn" title="New section" aria-label="New section" onClick={() => startNewSection()}>
          <Icon name="folder-plus" />
        </button>
        <button id="btn-cleanup" class="icon-btn" title="Clean up finished: archive children whose job is done" aria-label="Clean up finished" onClick={openCleanup}>
          <Icon name="sweep" />
        </button>
      </div>
      <nav id="tree" aria-label="Agents">
        <Show when={!anyLive() && !archivedRoots().length && !layout.sections.length && !creating()}>
          <div class="tree-empty">
            No agents yet. Press <kbd>Ctrl</kbd>+<kbd>N</kbd> to start one.
          </div>
        </Show>
        <Show when={view().pinned.length}>
          <div class="tree-group" id="tree-pinned">
            <div class="group-label">Pinned</div>
            <For each={view().pinned}>{(id) => <Subtree id={id} depth={0} />}</For>
          </div>
        </Show>
        <Show when={layout.sections.length || creating()}>
          <div class="tree-group" id="tree-sections">
            <For each={layout.sections}>{(s) => <SectionBlock s={s} />}</For>
            <Show when={creating()}>
              {(c) => (
                <div class="section new-section">
                  <div class="sec-head editing">
                    <span class="chev open" aria-hidden="true">
                      <Icon name="chevron" />
                    </span>
                    <NameField
                      value=""
                      label="New section name"
                      done={(name) => {
                        const node = c().node;
                        setCreating(null);
                        if (name) send({ op: "section_create", name, ...(node ? { node } : {}) });
                      }}
                    />
                  </div>
                </div>
              )}
            </Show>
          </div>
        </Show>
        <Show when={projectPaths().length || (draggingAgent() && !view().loose.length)}>
          <div class="tree-group" id="tree-projects">
            <div class="group-label">Projects</div>
            <For each={projectPaths()}>{(path) => <ProjectGroup path={path} />}</For>
            <Show when={!projectPaths().length}>
              <div class="sec-empty">Drop here for no section</div>
            </Show>
          </div>
        </Show>
        <Show when={view().loose.length}>
          <div class="tree-group" id="tree-threads">
            <div class="group-label">Threads</div>
            <For each={view().loose}>{(id) => <TopLevel id={id} zone="none" />}</For>
          </div>
        </Show>
        <Show when={archivedRoots().length}>
          <div class="tree-group">
            <div
              class={"tree-group-title group-label" + (archivedOpen() ? " open" : "")}
              role="button"
              tabindex={0}
              aria-expanded={archivedOpen()}
              onClick={toggleArchived}
              onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), toggleArchived())}
            >
              {`Archived (${archivedRoots().length})`}
              <Icon name="chevron" />
            </div>
            <Show when={archivedOpen()}>
              <div class="archived-list" id="archived-list">
                <For each={archivedMonths()}>
                  {([month, ids]) => (
                    <>
                      <div class="month-label">{month}</div>
                      <For each={ids}>{(id) => <Subtree id={id} depth={0} />}</For>
                    </>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </Show>
        <Show when={line()}>{(l) => <div class="drop-line" style={{ top: l().top + "px", left: l().left + "px", width: l().width + "px" }} />}</Show>
      </nav>
      <ContextMenu />
      <CleanupDialog />
      <div class="side-foot bar">
        <UserAvatar />
        <span class="user-name" title="Your name: Settings > General">
          {userName()}
        </span>
        <span class="grow" />
        <span id="conn" class={"conn" + (connected() ? " on" : "")} title={connected() ? "connected" : "disconnected"} role="status" aria-label={connected() ? "connected" : "disconnected"} />
        <button id="btn-end-idle" class="icon-btn" title="End all idle agents now" aria-label="End all idle agents now" onClick={() => send({ op: "end_idle" })}>
          <Icon name="broom" />
        </button>
        <button id="btn-settings" class="icon-btn" title="Settings" aria-label="Settings" onClick={openSettings}>
          <Icon name="gear" />
        </button>
      </div>
    </aside>
  );
}
