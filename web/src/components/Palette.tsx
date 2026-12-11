// Ctrl+K: a Delta-style palette over the agents (open one) and a few console commands.
// Fuzzy subsequence match; matched characters are shown in full text colour.
import { createSignal, For, Show } from "solid-js";
import { current, layout, openNode, send, tree } from "../store";
import { openNewDialog, openSettings } from "./Dialogs";
import { openCleanup } from "./Cleanup";
import { deleteSection, setSideOpen, sideOpen, startNewSection, startRenameSection, view } from "./Sidebar";
import { Icon, type IconName } from "./icons";
import { AgentAvatar, avatarOf } from "./Profile";

let dlg!: HTMLDialogElement;
let input!: HTMLInputElement;
const [q, setQ] = createSignal("");
const [sel, setSel] = createSignal(0);

export function openPalette() {
  setQ("");
  setSel(0);
  input.value = "";
  dlg.showModal();
  input.focus();
}

interface Item { key: string; group: "Agents" | "Commands"; label: string; sub?: string; icon?: IconName; agent?: string; run: () => void }

/** Indices of `q`'s characters in `s`, in order (case-insensitive), or null. */
export function fuzzy(s: string, q: string): number[] | null {
  const hay = s.toLowerCase();
  const out: number[] = [];
  let at = 0;
  for (const c of q.toLowerCase()) {
    if (c === " ") continue;
    const i = hay.indexOf(c, at);
    if (i < 0) return null;
    out.push(i);
    at = i + 1;
  }
  return out;
}

const base = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;

function commands(): Item[] {
  return [
    { key: "c:new", group: "Commands", label: "New agent", sub: "Ctrl+N", icon: "plus", run: () => openNewDialog(null) },
    { key: "c:settings", group: "Commands", label: "Settings", icon: "gear", run: openSettings },
    { key: "c:cleanup", group: "Commands", label: "Clean up finished", icon: "sweep", run: openCleanup },
    { key: "c:idle", group: "Commands", label: "End all idle agents", icon: "broom", run: () => send({ op: "end_idle" }) },
    { key: "c:side", group: "Commands", label: sideOpen() ? "Hide the agent list" : "Show the agent list", icon: "sidebar", run: () => setSideOpen(!sideOpen()) },
    { key: "c:section", group: "Commands", label: "New section", icon: "folder-plus", run: () => startNewSection() },
  ];
}

/** Section commands, offered once something is typed: move the open agent, rename, delete. */
function sectionCommands(): Item[] {
  const out: Item[] = [];
  const n = current() ? tree.nodes[current()!] : undefined;
  if (n && !n.parent && !n.main && !n.readonly && !n.archived) {
    const here = view().inSection.get(n.id) ?? null;
    for (const s of layout.sections)
      if (s.id !== here)
        out.push({ key: "m:" + s.id, group: "Commands", label: `Move to section: ${s.name}`, sub: n.title, icon: "folder", run: () => send({ op: "agent_move", node: n.id, section: s.id }) });
    if (here) out.push({ key: "m:none", group: "Commands", label: "Move to section: No section", sub: n.title, icon: "x", run: () => send({ op: "agent_move", node: n.id, section: null }) });
    out.push({ key: "m:new", group: "Commands", label: "Move to a new section…", sub: n.title, icon: "folder-plus", run: () => startNewSection(n.id) });
  }
  for (const s of layout.sections) {
    out.push({ key: "r:" + s.id, group: "Commands", label: `Rename section: ${s.name}`, icon: "pencil", run: () => startRenameSection(s.id) });
    out.push({ key: "d:" + s.id, group: "Commands", label: `Delete section: ${s.name}`, icon: "trash", run: () => deleteSection(s) });
  }
  return out;
}

function items(): Item[] {
  const agents: Item[] = tree.order
    .map((id) => tree.nodes[id])
    .filter((n) => n && !n.archived)
    .map((n) => ({ key: "a:" + n.id, group: "Agents" as const, label: n.title, sub: base(n.project || n.cwd || ""), agent: n.id, run: () => openNode(n.id) }));
  const query = q().trim();
  if (!query) return [...agents, ...commands()].slice(0, 40);
  return [...agents, ...commands(), ...sectionCommands()].filter((i) => fuzzy(i.label, query)).slice(0, 40);
}

function Label(p: { text: string }) {
  const hits = () => new Set(fuzzy(p.text, q().trim()) ?? []);
  return <For each={[...p.text]}>{(c, i) => (hits().has(i()) ? <b>{c}</b> : c)}</For>;
}

export function Palette() {
  const list = () => items();
  const run = (i: Item | undefined) => {
    if (!i) return;
    dlg.close();
    i.run();
  };
  return (
    <dialog id="dlg-palette" class="palette" ref={dlg} onClick={(e) => e.target === dlg && dlg.close()}>
      <input
        ref={input}
        id="palette-q"
        type="text"
        placeholder="Search agents and commands"
        aria-label="Search agents and commands"
        autocomplete="off"
        spellcheck={false}
        onInput={(e) => {
          setQ(e.currentTarget.value);
          setSel(0);
        }}
        onKeyDown={(e) => {
          const n = list().length;
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            if (n) setSel((s) => (s + (e.key === "ArrowDown" ? 1 : -1) + n) % n);
            dlg.querySelector(".pal-item.sel")?.scrollIntoView({ block: "nearest" });
          } else if (e.key === "Enter") {
            e.preventDefault();
            run(list()[sel()]);
          }
        }}
      />
      <div class="pal-list" role="listbox" aria-label="Results">
        <For each={list()} fallback={<div class="pal-none">No matches</div>}>
          {(it, i) => (
            <>
              <Show when={i() === 0 || list()[i() - 1].group !== it.group}>
                <div class="pal-group">{it.group}</div>
              </Show>
              <div class={"pal-item" + (i() === sel() ? " sel" : "")} role="option" aria-selected={i() === sel()} onMouseMove={() => setSel(i())} onClick={() => run(it)}>
                <Show when={it.agent && tree.nodes[it.agent]} fallback={<span class="pal-ic"><Icon name={it.icon ?? "chevron"} /></span>}>
                  <AgentAvatar avatar={avatarOf(tree.nodes[it.agent!])} />
                </Show>
                <span class="pal-label">
                  <Label text={it.label} />
                </span>
                <span class="pal-sub">{it.sub}</span>
              </div>
            </>
          )}
        </For>
      </div>
    </dialog>
  );
}
