import { createEffect, createMemo, createRoot, createSelector, createSignal, For, onCleanup, Show } from "solid-js";
import { archivedOpen, connected, current, engineLabel, openNode, send, setArchivedOpen, tree, turn } from "../store";
import type { TreeNode } from "../types";
import { confirmDialog, openNewDialog, openSettings } from "./Dialogs";
import { Icon, stripeColor, type IconName } from "./icons";
import { AgentAvatar, avatarOf } from "./Profile";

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

function NodeRow(p: { id: string }) {
  const n = () => tree.nodes[p.id] ?? GHOST;
  let row!: HTMLDivElement;
  const menuHere = () => {
    const r = row.getBoundingClientRect();
    openMenu(p.id, r.left + 44, r.bottom - 2, row);
  };
  return (
    <div
      ref={row}
      class={"node " + n().status + (isActive(p.id) ? " active" : "") + (n().readonly ? " readonly" : "") + (n().perm_mode === "ask" ? " ask" : "") + (n().routine ? " routine" : "")}
      data-id={p.id}
      tabindex={0}
      style={{ "--stripe": stripeColor(p.id) }}
      title={`${p.id} · ${engineLabel(n().engine)} ${n().model}@${n().effort}\n${n().cwd}${n().branch ? ` (${n().branch})` : ""}`}
      onClick={(e) => {
        const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
        if (act === "menu") {
          e.stopPropagation();
          const b = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")!.getBoundingClientRect();
          openMenu(p.id, b.left, b.bottom + 4, row);
          return;
        }
        if (act === "child") {
          e.stopPropagation();
          openNewDialog(p.id);
          return;
        }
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
        else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          const rows = [...document.querySelectorAll<HTMLElement>("#tree .node")];
          rows[rows.indexOf(row) + (e.key === "ArrowDown" ? 1 : -1)]?.focus();
        } else return;
        e.preventDefault();
      }}
    >
      <AgentAvatar avatar={avatarOf(n())} />
      <span class="title">{n().title}</span>
      <Show when={n().routine}>
        <span class="routine-mark" title="A routine run">
          <Icon name="repeat" />
        </span>
      </Show>
      <Show when={n().main}>
        <span class="main-mark" title="Main bot">
          <Icon name="star" />
        </span>
      </Show>
      <span class="badge">{n().readonly ? "sub" : n().effort}</span>
      <span class={"dot " + n().status} title={n().status} />
      <span class="actions">
        <Show when={!n().readonly}>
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

/** Children of `parent`. At the root only non-archived agents; below a node, all of them. */
function Branch(p: { parent: string | null }) {
  const kids = () => {
    const list = byParent().get(p.parent) || [];
    // a finished routine run is tucked away (its report card and the routine's history open it)
    if (p.parent !== null) return list.filter((id) => !(tree.nodes[id]?.routine && tree.nodes[id]?.archived));
    // the main bot is listed first
    const live = list.filter((id) => !tree.nodes[id]?.archived);
    return [...live.filter((id) => tree.nodes[id]?.main), ...live.filter((id) => !tree.nodes[id]?.main)];
  };
  return <For each={kids()}>{(id) => <Subtree id={id} />}</For>;
}

function Subtree(p: { id: string }) {
  return (
    <>
      <NodeRow id={p.id} />
      <Show when={byParent().get(p.id)?.length}>
        <div class="children">
          <Branch parent={p.id} />
        </div>
      </Show>
    </>
  );
}

export function Sidebar() {
  const archivedRoots = () =>
    tree.order.filter((id) => {
      const n = tree.nodes[id];
      return n?.archived && (!n.parent || !tree.nodes[n.parent]?.archived);
    });
  const liveRoots = () => (byParent().get(null) || []).filter((id) => !tree.nodes[id]?.archived);
  return (
    <aside id="sidebar" hidden={!sideOpen()}>
      <div class="side-head">
        <span class="brand">
          <span class="brand-mark" aria-hidden="true" />
          Agent Console
        </span>
        <button id="btn-new" class="btn small" title="New agent (Ctrl+N)" onClick={() => openNewDialog(null)}>
          + New
        </button>
        <button id="btn-side-close" class="icon-btn" title="Hide the agent list" aria-label="Hide the agent list" onClick={() => setSideOpen(false)}>
          <Icon name="sidebar" />
        </button>
      </div>
      <nav id="tree" aria-label="Agents">
        <Show when={!liveRoots().length && !archivedRoots().length}>
          <div class="tree-empty">
            No agents yet.
            <br />
            Use <b>+ New</b> or press <kbd>Ctrl</kbd>+<kbd>N</kbd> to start one.
          </div>
        </Show>
        <Branch parent={null} />
        <Show when={archivedRoots().length}>
          <div class={"tree-group-title" + (archivedOpen() ? " open" : "")} onClick={() => setArchivedOpen((v) => !v)}>
            <Icon name="chevron" />
            {`Archived (${archivedRoots().length})`}
          </div>
          <Show when={archivedOpen()}>
            <For each={archivedRoots()}>{(id) => <Subtree id={id} />}</For>
          </Show>
        </Show>
      </nav>
      <ContextMenu />
      <div class="side-foot">
        <button id="btn-end-idle" class="icon-btn" title="End all idle agents now" onClick={() => send({ op: "end_idle" })}>
          <Icon name="broom" />
        </button>
        <span class="grow" />
        <span id="conn" class={"conn" + (connected() ? " on" : "")} title={connected() ? "connected" : "disconnected"}>
          ●
        </span>
        <button id="btn-settings" class="icon-btn" title="Settings" onClick={openSettings}>
          <Icon name="gear" />
        </button>
      </div>
    </aside>
  );
}
