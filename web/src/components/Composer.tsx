import { createSignal, For, onMount, Show } from "solid-js";
import { current, engineLabel, engines, inTurnOf, modelsOf, node, send, setTheme, toast, turn, view } from "../store";
import { THEME_ALIASES } from "../themes";
import type { TreeNode } from "../types";
import { openNewDialog } from "./Dialogs";
import { Icon } from "./icons";
import { Dropdown } from "./Dropdown";
import { effortItems, engineItems, modelItems } from "../menus";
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

function runCommand(n: TreeNode, text: string) {
  const [cmd, ...rest] = text.split(/\s+/);
  const arg = rest.join(" ");
  switch (cmd) {
    case "/model": {
      if (!arg) return toast("usage: /model <model>[@effort]", "error");
      const [model, effort] = arg.split("@");
      send({ op: "model", node: n.id, model, effort: effort || undefined });
      break;
    }
    case "/effort":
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
      toast(COMMANDS.map(([c]) => c.trim()).join("  "));
      break;
    default:
      toast(`unknown command ${cmd}`, "error");
  }
}

function Queue(p: { input: () => HTMLTextAreaElement; autosize: () => void }) {
  const n = () => node(current());
  const q = () => n()?.queue ?? [];
  return (
    <div id="queue" class="queue" hidden={!q().length}>
      <Show when={q().length}>
        <span class="hint">Queued for the next turn</span>
        <Show when={turn[n()!.id]}>
          <span class="hint queue-enter" id="queue-enter-hint">Enter on the empty box sends now</span>
        </Show>
        <For each={q()}>
          {(t, i) => (
            <span
              class="chip"
              data-i={i()}
              title="Click to edit"
              onClick={(e) => {
                const id = n()!.id;
                if ((e.target as HTMLElement).dataset.x !== undefined) {
                  send({ op: "unqueue", node: id, index: i() });
                  return;
                }
                const el = p.input();
                el.value = t;
                p.autosize();
                send({ op: "unqueue", node: id, index: i() });
                el.focus();
              }}
            >
              {t.slice(0, 60) + (t.length > 60 ? "…" : "") + " "}
              <b data-x={i()} title="Remove">
                ✕
              </b>
            </span>
          )}
        </For>
        <Show when={turn[n()!.id]}>
          <button class="ghost-btn" id="btn-send-now" onClick={() => send({ op: "send_now", node: n()!.id })}>
            Send now
          </button>
        </Show>
      </Show>
    </div>
  );
}

// The composer and the status bar share the draft state: Send lives in the status bar.
const [hasText, setHasText] = createSignal(false);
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

  function updateSlash() {
    const v = input.value;
    if (!v.startsWith("/") || v.includes("\n") || v.includes(" ")) return setMenu(null);
    const word = v.split(" ")[0];
    const list = COMMANDS.filter(([c]) => c.trim().startsWith(word));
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
    if (!x || x.readonly) return;
    const text = input.value.trim();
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
    <footer id="composer">
      <Queue input={() => input} autosize={autosize} />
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
        <textarea
          id="input"
          ref={input}
          rows={1}
          placeholder={
            n()?.delegated
              ? `Step in: message ${n()!.title} directly (its parent gets a note)…  / for commands`
              : `Message ${n()?.title ?? "the agent"}…  / for commands, Shift+Enter for a new line`
          }
          aria-label="Message"
          disabled={ro()}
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
              if (!input.value.trim() && x && !x.readonly && (x.queue?.length ?? 0) > 0 && turn[x.id]) {
                send({ op: "send_now", node: x.id });
                return;
              }
              submit();
            }
            if (e.key === "Backspace" && !e.isComposing && e.keyCode !== 229) {
              // Backspace on the empty box pulls the last queued message back for editing
              // (the same as clicking that queued chip).
              const x = n();
              const q = x?.queue ?? [];
              if (x && !x.readonly && input.value === "" && input.selectionStart === 0 && input.selectionEnd === 0 && q.length) {
                e.preventDefault();
                input.value = q[q.length - 1];
                autosize();
                send({ op: "unqueue", node: x.id, index: q.length - 1 });
                input.setSelectionRange(input.value.length, input.value.length);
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
  const stopping = () => inTurn() && !hasText() && !ro();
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
        class={"send-btn" + (hasText() ? " ready" : "") + (stopping() ? " stop" : "")}
        title={stopping() ? "Stop the current turn" : "Send (Enter)"}
        aria-label={stopping() ? "Stop" : "Send"}
        disabled={ro() || (!hasText() && !stopping())}
        onClick={() => (stopping() ? send({ op: "interrupt", node: current() }) : submitDraft())}
      >
        <Icon name={stopping() ? "stop" : "plane"} />
      </button>
    </footer>
  );
}
