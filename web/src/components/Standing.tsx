// The standing doc pinned to an agent (src/standing.rs): a strip under the chat head with the
// agent's links (one click opens them) and actions (one click runs them, with a stop button
// while they run), plus a drawer for the notes, an action's output and the editor. The agent
// keeps it current with the standing_doc tool; the user edits it here. Everything arrives
// over the websocket; nothing polls.
import { createEffect, createSignal, For, on, onCleanup, Show } from "solid-js";
import { current, docConfirm, docRuns, docs, node, send, setDocConfirm } from "../store";
import { md } from "../markdown";
import type { DocAction, DocLink, DocRunState, StandingDoc } from "../types";
import { docEmpty, hostOf, stripAnsi } from "../standing";
import { Icon } from "./icons";

type Drawer = "" | "notes" | "edit" | { out: string };
const [drawer, setDrawer] = createSignal<Drawer>("");
export { drawer as docDrawer };

const runOf = (id: string, action: string): DocRunState | undefined => docRuns[id + "/" + action];

/** The pin button in the chat head: shows the notes (or opens the editor on an empty doc). */
export function DocButton() {
  const d = () => docs[current() ?? ""];
  const on_ = () => drawer() !== "";
  return (
    <button
      id="btn-doc"
      class={"icon-btn" + (on_() ? " on" : "")}
      title={docEmpty(d()) ? "Standing doc: pin links, actions and notes for this agent" : "Standing doc: notes and editor"}
      aria-label="Standing doc"
      aria-pressed={on_()}
      hidden={!!node(current())?.readonly}
      onClick={() => setDrawer(on_() ? "" : docEmpty(d()) ? "edit" : d()!.notes.trim() ? "notes" : "edit")}
    >
      <Icon name="pin" />
    </button>
  );
}

function LinkChip(p: { l: DocLink }) {
  return (
    <a class="pin-link" href={p.l.url} target="_blank" rel="noopener noreferrer" title={p.l.url} data-link={p.l.id}>
      <Icon name="globe" />
      <span class="pin-text">{p.l.label}</span>
      <span class="pin-host">{hostOf(p.l.url)}</span>
    </a>
  );
}

function ActionChip(p: { id: string; a: DocAction }) {
  const r = () => runOf(p.id, p.a.id);
  const running = () => r()?.state === "running";
  const showing = () => {
    const d = drawer();
    return typeof d === "object" && d.out === p.a.id;
  };
  const title = () =>
    (p.a.trusted ? "" : p.a.by === "agent" ? "Added by the agent: you confirm it before it runs\n" : "") + p.a.command + (p.a.cwd ? "\nin " + p.a.cwd : "");
  return (
    <span class="pin-group" data-action={p.a.id}>
      <button
        type="button"
        class={"pin-action " + (r()?.state ?? "idle") + (p.a.trusted ? "" : " untrusted") + (showing() ? " on" : "")}
        title={running() ? "Running: show its output" : title()}
        onClick={() => {
          if (running()) return setDrawer(showing() ? "" : { out: p.a.id });
          // an unconfirmed action opens its output once the user confirms it
          if (p.a.trusted) setDrawer({ out: p.a.id });
          send({ op: "doc_run", node: p.id, action: p.a.id });
        }}
      >
        <Show when={r()} fallback={<Icon name={p.a.trusted ? "play" : "shield"} />}>
          <span class="dot" />
        </Show>
        <span class="pin-text">{p.a.label}</span>
      </button>
      <Show when={running()}>
        <button type="button" class="icon-btn pin-stop" title={"Stop " + p.a.label} aria-label={"Stop " + p.a.label} onClick={() => send({ op: "doc_stop", node: p.id, action: p.a.id })}>
          <Icon name="stop" />
        </button>
      </Show>
    </span>
  );
}

function Output(p: { id: string; a: DocAction }) {
  const r = () => runOf(p.id, p.a.id);
  let pre!: HTMLPreElement;
  createEffect(
    on(
      () => r()?.out,
      () => {
        if (!pre) return;
        const stick = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 40;
        queueMicrotask(() => stick && (pre.scrollTop = pre.scrollHeight));
      },
    ),
  );
  const state = () => {
    const x = r();
    if (!x) return "not run yet";
    if (x.state === "running") return "running" + (x.pid ? " · pid " + x.pid : "");
    return x.state + (x.code != null ? " · exit " + x.code : "");
  };
  return (
    <div class="pin-output" id="pin-output">
      <div class="pin-out-head">
        <span class="pin-out-title">{p.a.label}</span>
        <span class={"pin-out-state " + (r()?.state ?? "")}>{state()}</span>
        <code class="pin-out-cmd" title={p.a.command}>{p.a.command}</code>
        <span class="grow" />
        <Show
          when={r()?.state === "running"}
          fallback={
            <button type="button" class="btn small" onClick={() => send({ op: "doc_run", node: p.id, action: p.a.id })}>
              <Icon name="play" />
              Run
            </button>
          }
        >
          <button type="button" class="btn small danger" onClick={() => send({ op: "doc_stop", node: p.id, action: p.a.id })}>
            <Icon name="stop" />
            Stop
          </button>
        </Show>
        <button type="button" class="icon-btn" title="Close" aria-label="Close the output" onClick={() => setDrawer("")}>
          <Icon name="x" />
        </button>
      </div>
      <pre class="pin-out" ref={pre}>{stripAnsi(r()?.out ?? "") || (r() ? "" : "Waiting to start…")}</pre>
    </div>
  );
}

type Row = Record<string, string>;
function Editor(p: { id: string; d: StandingDoc | undefined }) {
  const [notes, setNotes] = createSignal(p.d?.notes ?? "");
  const [links, setLinks] = createSignal<Row[]>((p.d?.links ?? []).map((l) => ({ ...l })));
  const [actions, setActions] = createSignal<Row[]>((p.d?.actions ?? []).map((a) => ({ id: a.id, label: a.label, command: a.command, cwd: a.cwd })));
  const edit = (set: (f: (r: Row[]) => Row[]) => void, i: number, k: string, v: string) => set((rows) => rows.map((r, j) => (j === i ? { ...r, [k]: v } : r)));
  const save = () => {
    send({ op: "doc_save", node: p.id, doc: { notes: notes(), links: links(), actions: actions() } });
    setDrawer("");
  };
  return (
    <form
      class="pin-edit"
      id="pin-editor"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <h4>Links</h4>
      <For each={links()}>
        {(l, i) => (
          <div class="pin-erow link">
            <input placeholder="Label" aria-label="Link label" value={l.label ?? ""} onInput={(e) => edit(setLinks, i(), "label", e.currentTarget.value)} />
            <input class="mono" placeholder="http://localhost:5173" aria-label="Link url" value={l.url ?? ""} onInput={(e) => edit(setLinks, i(), "url", e.currentTarget.value)} />
            <button type="button" class="icon-btn" title="Remove link" aria-label="Remove link" onClick={() => setLinks((r) => r.filter((_, j) => j !== i()))}>
              <Icon name="x" />
            </button>
          </div>
        )}
      </For>
      <div>
        <button type="button" class="btn small ghost" id="pin-add-link" onClick={() => setLinks((r) => [...r, { label: "", url: "" }])}>
          <Icon name="plus" />
          Add link
        </button>
      </div>
      <h4>Actions</h4>
      <For each={actions()}>
        {(a, i) => (
          <div class="pin-erow action">
            <input placeholder="Label" aria-label="Action label" value={a.label ?? ""} onInput={(e) => edit(setActions, i(), "label", e.currentTarget.value)} />
            <input class="mono" placeholder="bun run dev" aria-label="Action command" value={a.command ?? ""} onInput={(e) => edit(setActions, i(), "command", e.currentTarget.value)} />
            <input class="mono" placeholder="folder (default: the agent's)" aria-label="Action folder" value={a.cwd ?? ""} onInput={(e) => edit(setActions, i(), "cwd", e.currentTarget.value)} />
            <button type="button" class="icon-btn" title="Remove action" aria-label="Remove action" onClick={() => setActions((r) => r.filter((_, j) => j !== i()))}>
              <Icon name="x" />
            </button>
          </div>
        )}
      </For>
      <div>
        <button type="button" class="btn small ghost" id="pin-add-action" onClick={() => setActions((r) => [...r, { label: "", command: "", cwd: "" }])}>
          <Icon name="plus" />
          Add action
        </button>
      </div>
      <h4>Notes</h4>
      <textarea id="pin-notes-edit" rows={5} placeholder="How to run and test this, in Markdown" value={notes()} onInput={(e) => setNotes(e.currentTarget.value)} />
      <div class="pin-edit-actions">
        <span class="pin-hint">The agent keeps this up to date with its standing_doc tool. Actions it adds wait for your confirmation.</span>
        <span class="grow" />
        <button type="button" class="btn" onClick={() => setDrawer("")}>
          Cancel
        </button>
        <button type="submit" class="btn primary" id="pin-save">
          Save
        </button>
      </div>
    </form>
  );
}

/** The confirmation for an action the user has not confirmed yet (or that the danger check flags). */
function ConfirmDialog() {
  let dlg!: HTMLDialogElement;
  createEffect(() => {
    const c = docConfirm();
    if (c && !dlg.open) dlg.showModal();
    else if (!c && dlg.open) dlg.close();
  });
  const close = () => setDocConfirm(null);
  return (
    <dialog id="dlg-doc-confirm" ref={dlg} onClose={close}>
      <Show when={docConfirm()}>
        {(c) => (
          <form
            method="dialog"
            onSubmit={(e) => {
              e.preventDefault();
              send({ op: "doc_run", node: c().node, action: c().action, confirm: true });
              setDrawer({ out: c().action });
              close();
            }}
          >
            <h2>{"Run \u201c" + c().label + "\u201d?"}</h2>
            <p>
              {c().changed
                ? "Its command changed since you last confirmed it. Check it before it runs."
                : c().by === "agent"
                  ? "The agent added this action. Check the command before it runs for the first time."
                  : "Check the command before it runs."}
            </p>
            <pre class="doc-cmd">{c().command}</pre>
            <p class="doc-cwd">{"in " + c().cwd}</p>
            <Show when={c().reason}>
              <p class="doc-warn">{"Flagged: " + c().reason}</p>
            </Show>
            <div class="dlg-actions">
              <button type="button" class="btn" onClick={close}>
                Cancel
              </button>
              <button type="submit" class={"btn " + (c().reason ? "danger" : "primary")} id="doc-confirm-ok">
                Run
              </button>
            </div>
          </form>
        )}
      </Show>
    </dialog>
  );
}

export function PinStrip() {
  const id = () => current() ?? "";
  const d = () => docs[id()];
  createEffect(on(current, () => setDrawer(""), { defer: true }));
  // Escape closes the drawer (unless a dialog or another popover has it)
  const esc = (e: KeyboardEvent) => {
    if (e.key === "Escape" && drawer() && !e.defaultPrevented && !document.querySelector("dialog[open]")) setDrawer("");
  };
  document.addEventListener("keydown", esc);
  onCleanup(() => document.removeEventListener("keydown", esc));
  const outAction = () => {
    const x = drawer();
    return typeof x === "object" ? d()?.actions.find((a) => a.id === x.out) : undefined;
  };
  return (
    <>
      <Show when={!docEmpty(d()) || drawer() !== ""}>
        <div id="pin-strip" role="region" aria-label="Standing doc">
          <Show when={!docEmpty(d())}>
            <div class="pin-row">
              <span class="pin-label" title="Pinned by the agent for you: links, actions and notes">
                <Icon name="pin" />
              </span>
              <For each={d()?.links}>{(l) => <LinkChip l={l} />}</For>
              <Show when={d()?.links.length && d()?.actions.length}>
                <span class="bar-sep" />
              </Show>
              <For each={d()?.actions}>{(a) => <ActionChip id={id()} a={a} />}</For>
              <span class="grow" />
              <Show when={d()?.notes.trim()}>
                <button type="button" id="pin-notes" class={"ghost-btn" + (drawer() === "notes" ? " on" : "")} aria-pressed={drawer() === "notes"} onClick={() => setDrawer(drawer() === "notes" ? "" : "notes")}>
                  <Icon name="doc" />
                  Notes
                </button>
              </Show>
              <button type="button" id="pin-edit" class={"icon-btn" + (drawer() === "edit" ? " on" : "")} title="Edit the standing doc" aria-label="Edit the standing doc" onClick={() => setDrawer(drawer() === "edit" ? "" : "edit")}>
                <Icon name="pencil" />
              </button>
            </div>
          </Show>
          <Show when={drawer() !== ""}>
            <div class="pin-drawer">
              <Show when={drawer() === "notes"}>
                <div class="pin-notes md" innerHTML={md(d()?.notes ?? "")} />
              </Show>
              <Show when={drawer() === "edit"}>
                <Editor id={id()} d={d()} />
              </Show>
              <Show when={outAction()}>{(a) => <Output id={id()} a={a()} />}</Show>
            </div>
          </Show>
        </div>
      </Show>
      <ConfirmDialog />
    </>
  );
}
