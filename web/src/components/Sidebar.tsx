import { createEffect, createMemo, createRoot, createSelector, createSignal, For, onCleanup, Show } from "solid-js";
import { archivedOpen, connected, current, engineLabel, openNode, send, setArchivedOpen, tree, turn, unread, userName } from "../store";
import type { TreeNode } from "../types";
import { confirmDialog, openNewDialog, openSettings } from "./Dialogs";
import { CleanupDialog, openCleanup } from "./Cleanup";
import { Icon, stripeColor, type IconName } from "./icons";
import { AgentAvatar, avatarOf, UserAvatar } from "./Profile";
import { openPalette } from "./Palette";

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

// ---------- context menu (right-click, Shift+F10 or the Menu key on a row) ----------
interface MenuState { id: string; x: number; y: number; anchor: HTMLElement }
const [menu, setMenu] = createSignal<MenuState | null>(null);
function openMenu(id: string, x: number, y: number, anchor: HTMLElement) {
  setMenu({ id, x, y, anchor });
}
function closeMenu(refocus = true) {
  const m = menu();
  setMenu(null);
  if (m && refocus) m.anchor.focus();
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

interface Item { label: string; icon: IconName; run: () => void; danger?: boolean }
const SEP = "sep" as const;
function itemsFor(n: TreeNode): (Item | typeof SEP)[] {
  const inTurn = !!turn[n.id] || n.status === "working" || n.status === "waiting";
  const out: (Item | typeof SEP)[] = [{ label: "Rename", icon: "pencil", run: () => rename(n.id) }];
  if (!n.parent && !n.readonly)
    out.push(
      n.main
        ? { label: "Unset main bot", icon: "star", run: () => send({ op: "set_main", node: n.id, main: false }) }
        : { label: "Make main bot", icon: "star", run: () => send({ op: "set_main", node: n.id, main: true }) },
    );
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

function ContextMenu() {
  let el!: HTMLDivElement;
  const node = () => (menu() ? tree.nodes[menu()!.id] : undefined);
  // Keep the menu inside the viewport and focus its first item once it is laid out.
  createEffect(() => {
    const m = menu();
    if (!m) return;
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
    const items = [...el.querySelectorAll<HTMLElement>(".item")];
    const i = items.indexOf(document.activeElement as HTMLElement);
    const go = (j: number) => items[(j + items.length) % items.length]?.focus();
    if (e.key === "ArrowDown") go(i + 1);
    else if (e.key === "ArrowUp") go(i - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(items.length - 1);
    else if (e.key === "Escape" || e.key === "Tab") closeMenu();
    else return;
    e.preventDefault();
  };
  return (
    <Show when={node()}>
      {(n) => (
        <div class="menu" role="menu" aria-label={`Actions for ${n().title}`} ref={el} onKeyDown={onKey} onContextMenu={(e) => e.preventDefault()}>
          <For each={itemsFor(n())}>
            {(it) =>
              it === SEP ? (
                <div class="sep" role="separator" />
              ) : (
                <button
                  type="button"
                  class={"item" + (it.danger ? " danger" : "")}
                  role="menuitem"
                  onClick={() => {
                    closeMenu(!it.danger);
                    it.run();
                  }}
                >
                  <Icon name={it.icon} />
                  {it.label}
                </button>
              )
            }
          </For>
        </div>
      )}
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

const baseName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;
const monthOf = (ms: number) => new Date(ms).toLocaleDateString([], { month: "long", year: "numeric" });

/** A project folder and the agents working in it (Delta's Projects group). */
function ProjectGroup(p: { path: string; ids: string[] }) {
  const key = () => "p:" + p.path;
  const open = () => !folds()[key()];
  return (
    <div class="project" data-project={p.path}>
      <div
        class="folder-row"
        role="button"
        tabindex={0}
        aria-expanded={open()}
        title={p.path}
        onClick={() => toggleFold(key())}
        onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), toggleFold(key()))}
      >
        <span class="folder-ic">
          <Icon name={open() ? "folder-open" : "folder"} />
        </span>
        <span class="title">{baseName(p.path) || p.path}</span>
      </div>
      <Show when={open()}>
        <For each={p.ids}>{(id) => <Subtree id={id} depth={0} />}</For>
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
  const liveRoots = () => (byParent().get(null) || []).filter((id) => !tree.nodes[id]?.archived);
  // Pinned: the main bot. Projects: every other top-level agent, under its project folder.
  const pinned = () => liveRoots().filter((id) => tree.nodes[id]?.main);
  const folderOf = (id: string) => tree.nodes[id]?.project || tree.nodes[id]?.cwd || "";
  const projects = () => {
    const m = new Map<string, string[]>();
    for (const id of liveRoots()) {
      const k = folderOf(id);
      if (tree.nodes[id]?.main || !k) continue;
      const list = m.get(k);
      if (list) list.push(id);
      else m.set(k, [id]);
    }
    return [...m.entries()].map(([path, ids]) => ({ path, ids }));
  };
  const loose = () => liveRoots().filter((id) => !tree.nodes[id]?.main && !folderOf(id));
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
        <button id="btn-cleanup" class="icon-btn" title="Clean up finished: archive children whose job is done" aria-label="Clean up finished" onClick={openCleanup}>
          <Icon name="sweep" />
        </button>
      </div>
      <nav id="tree" aria-label="Agents">
        <Show when={!liveRoots().length && !archivedRoots().length}>
          <div class="tree-empty">
            No agents yet. Press <kbd>Ctrl</kbd>+<kbd>N</kbd> to start one.
          </div>
        </Show>
        <Show when={pinned().length}>
          <div class="tree-group" id="tree-pinned">
            <div class="group-label">Pinned</div>
            <For each={pinned()}>{(id) => <Subtree id={id} depth={0} />}</For>
          </div>
        </Show>
        <Show when={projects().length}>
          <div class="tree-group" id="tree-projects">
            <div class="group-label">Projects</div>
            <For each={projects()}>{(g) => <ProjectGroup path={g.path} ids={g.ids} />}</For>
          </div>
        </Show>
        <Show when={loose().length}>
          <div class="tree-group" id="tree-threads">
            <div class="group-label">Threads</div>
            <For each={loose()}>{(id) => <Subtree id={id} depth={0} />}</For>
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
