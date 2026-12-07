import { createSignal, For, onMount, Show } from "solid-js";
import { current, node, send, setTheme, toast, turn, view } from "../store";
import { THEME_ALIASES } from "../themes";
import type { TreeNode } from "../types";
import { openNewDialog } from "./Dialogs";
import { Icon } from "./icons";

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
        <span class="hint">Queued for the next turn:</span>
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
          {" "}
          <button class="btn small" id="btn-send-now" onClick={() => send({ op: "send_now", node: n()!.id })}>
            Send now
          </button>
        </Show>
      </Show>
    </div>
  );
}

export function Composer() {
  let input!: HTMLTextAreaElement;
  const [menu, setMenu] = createSignal<[string, string][] | null>(null);
  const [sel, setSel] = createSignal(0);
  const [hasText, setHasText] = createSignal(false);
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

  onMount(autosize);

  return (
    <>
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
          <textarea
            id="input"
            ref={input}
            rows={1}
            placeholder={
              node(current())?.delegated
                ? "Step in: message this child directly (its parent gets a note)… (/ for commands)"
                : "Message the agent… (/ for commands, Shift+Enter for a new line)"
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
                submit();
              }
            }}
          />
          <button id="btn-send" class={"send-btn" + (hasText() ? " ready" : "")} title="Send (Enter)" aria-label="Send" disabled={ro() || !hasText()} onClick={submit}>
            <Icon name="send" />
          </button>
        </div>
        <div id="readonly-note" class="readonly-note" hidden={!ro()}>
          This is a subagent: read-only.
        </div>
      </footer>
    </>
  );
}
