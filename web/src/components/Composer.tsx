import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { connected, upgrading, current, engineLabel, engines, inTurnOf, modelsOf, node, removeForEdit, send, setTheme, toast, turn, view } from "../store";
import { THEME_ALIASES } from "../themes";
import type { TreeNode } from "../types";
import { openNewDialog } from "./Dialogs";
import { Icon } from "./icons";
import { Dropdown } from "./Dropdown";
import { effortItems, engineItems, modelItems } from "../menus";
import { queueOp, queueRows, type QueueRow } from "../queue";
import { UserAvatar } from "./Profile";

const COMMANDS: [string, string][] = [
  ["/model ", "set model (e.g. /model sonnet@high)"],
  ["/effort ", "low | medium | high"],
  ["/mode ", "auto | ask"],
  ["/end", "end this agent's process (resumes on next message)"],
  ["/resume", "resume an ended agent"],
  ["/interrupt", "stop the current turn"],
  ["/child", "start a child agent"],
  ["/archive", "archive this subtree"],
  ["/theme ", "set theme (e.g. /theme tokyo-night)"],
  ["/help", "list commands"],
];

function commands(n?: TreeNode) {
  if (n?.engine !== "antigravity") return COMMANDS;
  return COMMANDS.filter(([cmd]) => cmd !== "/effort ").map(([cmd, help]): [string, string] =>
    [cmd, cmd === "/model " ? "exact ID from agy models (includes effort)" : help]);
}

function runCommand(n: TreeNode, text: string) {
  const [cmd, ...rest] = text.split(/\s+/);
  const arg = rest.join(" ");
  switch (cmd) {
    case "/model": {
      if (n.engine === "antigravity") {
        if (!modelsOf(n).includes(arg)) return toast("Choose an exact ID from agy models. Effort is part of the ID.", "error");
        send({ op: "model", node: n.id, model: arg });
        break;
      }
      if (!arg) return toast("usage: /model <model>[@effort]", "error");
      const [model, effort] = arg.split("@");
      send({ op: "model", node: n.id, model, effort: effort || undefined });
      break;
    }
    case "/effort":
      if (n.engine === "antigravity") return toast("Choose a model ID with the desired effort.", "error");
      if (!["low", "medium", "high"].includes(arg)) return toast("usage: /effort low|medium|high", "error");
      send({ op: "model", node: n.id, effort: arg });
      break;
    case "/mode":
      if (!["auto", "ask"].includes(arg)) return toast("usage: /mode auto|ask", "error");
      send({ op: "mode", node: n.id, mode: arg });
      break;
    case "/end":
      send({ op: "end", node: n.id });
      break;
    case "/resume":
      send({ op: "resume", node: n.id });
      break;
    case "/interrupt":
      send({ op: "interrupt", node: n.id });
      break;
    case "/child":
      openNewDialog(n.id);
      break;
    case "/archive":
      send({ op: n.archived ? "restore" : "archive", node: n.id });
      break;
    case "/theme":
      setTheme({ theme: THEME_ALIASES[arg] || arg });
      break;
    case "/help":
      toast(commands(n).map(([c]) => c.trim()).join("  "));
      break;
    default:
      toast(`unknown command ${cmd}`, "error");
  }
}

function Queue(p: { edit: (row: QueueRow) => void }) {
  const n = () => node(current());
  const rows = () => queueRows(n());
  const disabled = () => !connected() || upgrading() || n()?.readonly || n()?.archived || uploading();
  const waiting = () => n()?.status === "waiting";
  return (
    <div id="queue" class="queue" hidden={!n()?.queue?.length}>
      <div class="queue-head">
        <span class="hint">Queued ({n()?.queue?.length})</span>
        <Show when={turn[n()?.id ?? ""] && n()?.queue?.length}>
          <span class="hint queue-enter" id="queue-enter-hint">Empty Enter starts the queue</span>
          <button class="ghost-btn" id="btn-send-now" disabled={disabled() || waiting()}
            onClick={() => send(queueOp(rows()[0], "start_queue"))}>
            Interrupt &amp; start queue
          </button>
        </Show>
      </div>
      <For each={rows()}>
        {(row) => (
          <div class="chip" role="group" data-i={row.index} aria-label={"Queued message " + (row.index + 1)}>
            <button class="queue-edit" aria-label={"Edit queued message " + (row.index + 1) + ", " + row.text} title={"Edit queued message\n" + row.text} disabled={disabled()}
              onClick={() => p.edit(row)}>
              <Show when={row.solo}><strong>{row.index ? "Solo" : "Next"} &middot; </strong></Show>
              {row.text}
            </button>
            <div class="queue-actions">
              <Show when={row.revision}>
                <button class="ghost-btn" disabled={disabled() || (row.solo && !row.index)}
                  title="Send alone after this turn" onClick={() => send(queueOp(row, "next"))}>Send next</button>
                <button class="ghost-btn" disabled={disabled() || waiting()}
                  title="Interrupt this turn and send only this message"
                  onClick={() => send(queueOp(row, "now"))}>Send this now</button>
                <button class="ghost-btn" aria-label="Move up" title="Move up" disabled={disabled() || !row.up}
                  onClick={() => send(queueOp(row, "up"))}>&#8593;</button>
                <button class="ghost-btn" aria-label="Move down" title="Move down" disabled={disabled() || !row.down}
                  onClick={() => send(queueOp(row, "down"))}>&#8595;</button>
              </Show>
              <button class="ghost-btn" aria-label="Remove" title="Remove" disabled={disabled()}
                onClick={() => send(queueOp(row, "remove"))}>&#215;</button>
            </div>
          </div>
        )}
      </For>
    </div>
  );
}

// The composer and the status bar share the draft state: Send lives in the status bar.
const [hasText, setHasText] = createSignal(false);
const [byChat, setByChat] = createSignal<Record<string, File[]>>({});
const [sending, setSending] = createSignal<Record<string, boolean>>({});
const files = () => byChat()[current() ?? ""] ?? [];
const uploading = () => !!sending()[current() ?? ""];
const hasDraft = () => hasText() || !!files().length;
const MiB = 1024 * 1024;

function FileChip(p: { file: File; remove: () => void }) {
  const url = /^image\/(png|jpeg|webp|gif)$/.test(p.file.type) ? URL.createObjectURL(p.file) : "";
  onCleanup(() => { if (url) URL.revokeObjectURL(url); });
  return (
    <span class="file-chip" title={p.file.name}>
      <Show when={url} fallback={<Icon name="file" />}><img src={url} alt="" /></Show>
      <span>{p.file.name}</span>
      <button type="button" class="icon-btn" aria-label={"Remove " + p.file.name} disabled={uploading()} onClick={p.remove}><Icon name="x" /></button>
    </span>
  );
}

let submitDraft: () => void = () => {};

/** Delta's composer: a blank line at the end of the document, the user's avatar in the
 * gutter and a bare textarea. Its controls are in the status bar below the thread. */
export function Composer() {
  let input!: HTMLTextAreaElement;
  const [menu, setMenu] = createSignal<[string, string][] | null>(null);
  const [sel, setSel] = createSignal(0);
  const n = () => node(current());
  const ro = () => !!n()?.readonly;

  // Grows with the draft from one line up to the CSS max-height (about ten lines), then scrolls.
  const autosize = () => {
    input.style.height = "auto";
    input.style.height = input.scrollHeight + "px";
    setHasText(input.value.trim().length > 0);
  };
  view.focusInput = () => {
    if (!input.disabled) input.focus();
  };
  view.getDraft = () => input.value;
  view.setDraft = (text) => {
    input.value = text;
    autosize();
  };

  let picker!: HTMLInputElement;
  const drafts = new Map<string, string>();
  let last: string | null = null;
  createEffect(() => {
    const id = current();
    if (last && last !== id) {
      if (input.value) drafts.set(last, input.value);
      else drafts.delete(last);
      input.value = "";
    }
    if (id) input.value = drafts.get(id) ?? input.value;
    last = id;
    setMenu(null);
    autosize();
  });

  function editQueued(row: QueueRow) {
    const id = row.node;
    if (id !== current() || !connected() || uploading() || upgrading()) return;
    if (input.value || files().length) return toast("Finish your draft before editing a queued message.");
    const restore = (ok: boolean) => {
      setSending(prev => ({ ...prev, [id]: false }));
      if (!ok) return;
      if (current() !== id) drafts.set(id, row.text);
      else {
        input.value = row.text;
        autosize();
        input.focus();
        input.setSelectionRange(input.value.length, input.value.length);
      }
    };
    const op = queueOp(row, "remove");
    if (row.revision) {
      setSending(prev => ({ ...prev, [id]: true }));
      removeForEdit(op, restore);
    } else {
      send(op);
      restore(true);
    }
  }

  function addFiles(incoming: FileList | null) {
    const id = current();
    if (!id || ro() || uploading() || !incoming?.length) return;
    const next = files().concat(Array.from(incoming));
    if (next.some(f => f.size > 8 * MiB)) return toast("Each file must be 8 MiB or smaller.", "error");
    if (next.length > 8 || next.reduce((sum, f) => sum + f.size, 0) > 16 * MiB)
      return toast("Attach up to 8 files and 16 MiB per message.", "error");
    setByChat(prev => ({ ...prev, [id]: next }));
    setMenu(null);
    input.focus();
  }

  async function sendFiles(id: string, text: string, selected: File[]) {
    setSending(prev => ({ ...prev, [id]: true }));
    setMenu(null);
    try {
      const meta = { node: id, text, files: selected.map(({ name, size }) => ({ name, size })) };
      const response = await fetch("/chat-upload", {
        method: "POST", headers: { "x-console-upload": "1" },
        body: new Blob([JSON.stringify(meta) + "\n", ...selected], { type: "application/octet-stream" }),
      });
      if (!response.ok) throw new Error(response.status === 413 ? "Message and files are too large." : (await response.text()).slice(0, 180));
      const delivery = await response.json();
      if (!delivery.sent) throw new Error("Upload was not acknowledged.");
      if (delivery.path_only) toast("Files sent by path. This host can’t attach images directly.");
      setByChat(prev => ({ ...prev, [id]: [] }));
      drafts.delete(id);
      if (current() === id) {
        input.value = "";
        autosize();
      }
    } catch (err) {
      toast("Could not confirm file delivery. " + (err instanceof Error ? err.message : "Check the connection."), "error");
    } finally {
      setSending(prev => ({ ...prev, [id]: false }));
      if (current() === id) input.focus();
    }
  }

  function updateSlash() {
    if (files().length) return setMenu(null);
    const v = input.value;
    if (!v.startsWith("/") || v.includes("\n") || v.includes(" ")) return setMenu(null);
    const word = v.split(" ")[0];
    const list = commands(n()).filter(([c]) => c.trim().startsWith(word));
    if (!list.length) return setMenu(null);
    setSel(0);
    setMenu(list);
  }

  function pick(cmd: string) {
    input.value = cmd;
    setMenu(null);
    input.focus();
    if (!cmd.endsWith(" ")) submit();
  }

  function submit() {
    const x = n();
    if (!x || x.readonly || uploading() || !connected() || upgrading()) return;
    const text = input.value.trim();
    if (files().length) {
      void sendFiles(x.id, text, files());
      return;
    }
    if (!text) return;
    input.value = "";
    autosize();
    setMenu(null);
    if (text.startsWith("/")) return runCommand(x, text);
    send({ op: "send", node: x.id, text });
  }
  submitDraft = submit;

  onMount(autosize);

  return (
    <footer id="composer"
      onDragOver={(e) => { if (e.dataTransfer?.types.includes("Files")) e.preventDefault(); }}
      onDrop={(e) => {
        if (!e.dataTransfer?.files.length) return;
        e.preventDefault();
        addFiles(e.dataTransfer.files);
      }}
    >
      <Queue edit={editQueued} />
      <div id="slash-menu" class="slash-menu" hidden={!menu()}>
        <For each={menu() ?? []}>
          {([c, d], i) => (
            <div data-cmd={c} class={i() === sel() ? "sel" : ""} onClick={() => pick(c)}>
              <code>{c}</code>
              <span>{d}</span>
            </div>
          )}
        </For>
      </div>
      <div class="composer-box">
        <span class="gutter composer-gutter">
          <UserAvatar />
        </span>
        <Show when={files().length}>
          <div class="file-chips" aria-label="Attachments">
            <For each={files()}>{(file, index) => (
              <FileChip file={file} remove={() => {
                const id = current()!;
                setByChat(prev => ({ ...prev, [id]: prev[id].filter((_, i) => i !== index()) }));
                input.focus();
              }} />
            )}</For>
            <Show when={uploading()}><span role="status">Sending files...</span></Show>
          </div>
        </Show>
        <input type="file" multiple hidden ref={picker} onChange={(e) => {
          addFiles(e.currentTarget.files);
          e.currentTarget.value = "";
        }} />
        <button type="button" class="icon-btn attach-files" title="Attach files or images (8 MiB each, 16 MiB total)" aria-label="Attach files or images"
          disabled={ro() || uploading()} onClick={() => picker.click()}><Icon name="plus" /></button>
        <textarea
          id="input"
          onPaste={(e) => {
            if (!e.clipboardData?.files.length) return;
            e.preventDefault();
            addFiles(e.clipboardData.files);
          }}
          ref={input}
          rows={1}
          placeholder={
            n()?.delegated
              ? `Step in: message ${n()!.title} directly (its parent gets a note)…  / for commands`
              : `Message ${n()?.title ?? "the agent"}…  / for commands, Shift+Enter for a new line`
          }
          aria-label="Message"
          disabled={ro() || uploading()}
          onInput={() => {
            autosize();
            updateSlash();
          }}
          onKeyDown={(e) => {
            const list = menu();
            if (list) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                setSel((s) => (s + (e.key === "ArrowDown" ? 1 : -1) + list.length) % list.length);
                return;
              }
              if ((e.key === "Tab" || e.key === "Enter") && list.length) {
                e.preventDefault();
                pick(list[Math.max(sel(), 0)][0]);
                return;
              }
              if (e.key === "Escape") {
                setMenu(null);
                return;
              }
            }
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              // Enter on the empty box while a message waits in the queue: the same as "Send now"
              // (the second Enter after queueing a message during a turn).
              if (e.isComposing || e.keyCode === 229) return;
              const x = n();
              if (!files().length && !input.value.trim() && x && !x.readonly && (x.queue?.length ?? 0) > 0 && turn[x.id]) {
                if (x.status !== "waiting") send(queueOp(queueRows(x)[0], "start_queue"));
                return;
              }
              submit();
            }
            if (e.key === "Backspace" && !e.isComposing && e.keyCode !== 229) {
              // Backspace on the empty box pulls the last queued message back for editing
              // (the same as clicking that queued chip).
              const x = n();
              const q = x?.queue ?? [];
              if (!files().length && x && !x.readonly && input.value === "" && input.selectionStart === 0 && input.selectionEnd === 0 && q.length) {
                e.preventDefault();
                editQueued(queueRows(x)[q.length - 1]);
              }
            }
          }}
        />
      </div>
      <div id="readonly-note" class="readonly-note" hidden={!ro()}>
        This is a subagent: read-only.
      </div>
    </footer>
  );
}

const fmtTokens = (n: number) => (n >= 1000 ? (n / 1000).toFixed(n >= 100000 ? 0 : 1) + "k" : String(n));
const baseName = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;
const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** The thread's status bar: project / branch on the left; run state, approvals, effort,
 * context, model and Send (Stop while a turn runs and the draft is empty) on the right. */
export function StatusBar() {
  const n = () => node(current());
  const ro = () => !!n()?.readonly;
  const inTurn = () => inTurnOf(n());
  const usage = () => n()?.usage || { context: 0, window: 200000 };
  const pct = () => {
    const u = usage();
    return u.window ? Math.min(100, (u.context / u.window) * 100) : 0;
  };
  const stopping = () => inTurn() && !hasDraft() && !ro();
  return (
    <footer id="statusbar" class="statusbar">
      <span class="sb-item sb-project" title={(n()?.cwd ?? "") + (n()?.project ? `\nworktree of ${n()!.project}` : "")}>
        <Icon name="folder" />
        <span id="head-cwd" class="path" data-path={n()?.cwd ?? ""}>
          {baseName(n()?.project || n()?.cwd || "")}
        </span>
      </span>
      <Show when={n()?.branch}>
        <span class="sb-slash">/</span>
      </Show>
      <span id="head-branch" class="path branch" title="Git branch in this agent's folder" hidden={!n()?.branch}>
        {n()?.branch}
      </span>
      <Show when={n()?.project && n()?.cwd !== n()?.project}>
        <span class="sb-sep" />
        <span class="sb-item sb-icon" title={`Worktree: ${n()?.cwd}`}>
          <Icon name="branch" />
        </span>
      </Show>
      <span class="grow" />
      <span class={"sb-spin" + (inTurn() ? " on" : "")} title={inTurn() ? "Working" : "Idle"} aria-hidden="true" />
      <button
        id="sb-mode"
        type="button"
        class={"sb-btn sb-icon mode " + (n()?.perm_mode ?? "")}
        disabled={ro()}
        title={n()?.perm_mode === "ask" ? "Ask mode: approvals come to you. Click for auto mode" : "Auto mode: the console answers approvals. Click for ask mode"}
        aria-label={`Approval mode: ${n()?.perm_mode ?? ""}`}
        onClick={() => n() && send({ op: "mode", node: n()!.id, mode: n()!.perm_mode === "auto" ? "ask" : "auto" })}
      >
        <Icon name={n()?.perm_mode === "auto" ? "zap" : "shield"} />
      </button>
      <Show when={n()?.engine !== "antigravity"}>
        <Dropdown
          id="sb-effort"
          variant="bar"
          right
          title="Effort"
          disabled={ro()}
          items={effortItems(n()?.effort ?? "")}
          onPick={(v) => send({ op: "model", node: current(), effort: v })}
          label={
            <>
              <Icon name="bulb" />
              <span>{cap(n()?.effort ?? "")}</span>
            </>
          }
        />
      </Show>
      <span
        id="ctx-meter"
        class={"sb-item ctx" + (pct() >= 90 ? " hot" : pct() >= 70 ? " warn" : "")}
        title={(() => {
          const u = usage();
          return `${u.context.toLocaleString()} tokens in context of ${u.window.toLocaleString()} (${pct().toFixed(0)}%)` + (u.turns ? ` · ${u.turns} turns` : "") + (u.cost ? ` · $${u.cost.toFixed(4)}` : "");
        })()}
      >
        <span class="ctx-label">{`${fmtTokens(usage().context)} / ${fmtTokens(usage().window)}`}</span>
      </span>
            <Dropdown
        id="head-engine"
        variant="bar"
        right
        class="sb-model"
        title="Engine: switching starts a fresh session of the new engine from a summary of this chat"
        disabled={ro() || inTurn()}
        items={engineItems(engines(), n()?.engine ?? "")}
        onPick={(v) => send({ op: "engine", node: current(), engine: v })}
        label={
          <>
            <Icon name="spark" />
            <span class="engine">{n() ? engineLabel(n()!.engine) : ""}</span>
          </>
        }
      />
      <span class="sb-slash">/</span>
      <Dropdown
        id="sb-model"
        search={n()?.engine === "omp" || n()?.engine === "antigravity" ? "Search models" : undefined}
        variant="bar"
        right
        class="sb-model"
        title="Model"
        disabled={ro()}
        width={300}
        items={modelItems(n()?.engine ?? "", modelsOf(n()), n()?.model ?? "")}
        onPick={(v) => send({ op: "model", node: current(), model: v })}
        label={<span class="model">{n()?.model}</span>}
      />
      <button
        id="btn-send"
        class={"send-btn" + (hasDraft() ? " ready" : "") + (stopping() ? " stop" : "")}
        title={stopping() ? "Stop the current turn" : "Send (Enter)"}
        aria-label={stopping() ? "Stop" : "Send"}
        disabled={!connected() || upgrading() || ro() || uploading() || (!hasDraft() && !stopping())}
        onClick={() => (stopping() ? send({ op: "interrupt", node: current() }) : submitDraft())}
      >
        <Icon name={stopping() ? "stop" : "plane"} />
      </button>
    </footer>
  );
}
