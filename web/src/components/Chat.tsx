import { createEffect, createRoot, createSignal, For, on, onCleanup, onMount, Show, type JSX } from "solid-js";
import {
  asking, current, engineLabel, engines, jumpTo, logFor, logsGen, node, openNode, scroll, searchHistory, searchHits, send, setSearchHits, tree, turn, view, type NodeLog,
} from "../store";
import { Live, RowView } from "./rows";
import { Composer } from "./Composer";
import { confirmDialog, openNewDialog } from "./Dialogs";
import { setSideOpen, sideOpen } from "./Sidebar";
import { Icon } from "./icons";
import { AgentAvatar, avatarOf, railOpen, setRailOpen } from "./Profile";
import { TaskStatus } from "./Tasks";

// ---------- cached per-agent log views ----------
// Each agent's transcript is rendered once into its own element and kept while detached;
// a tab switch moves it into #log (one DOM move, no rebuild).
const views = new Map<string, { log: NodeLog; el: Element; dispose: () => void }>();

function LogView(p: { log: NodeLog }) {
  return (
    <div style={{ display: "contents" }}>
      <Show when={p.log.hasMore()}>
        <button class="btn small load-earlier" onClick={() => send({ op: "open", node: p.log.id, before: p.log.events[0]?.seq })}>
          Load earlier
        </button>
      </Show>
      <For each={p.log.rows()}>
        {(row) => {
          const el = <RowView row={row} node={p.log.id} />;
          if (row.fresh && el instanceof HTMLElement) el.classList.add("enter");
          return el;
        }}
      </For>
      <Live log={p.log} />
    </div>
  );
}

function viewFor(id: string): Element {
  const log = logFor(id);
  let v = views.get(id);
  if (!v || v.log !== log) {
    v?.dispose();
    v = createRoot((dispose) => ({ log, el: (<LogView log={log} />) as Element, dispose }));
    views.set(id, v);
  }
  return v.el;
}

export function dropView(id: string) {
  views.get(id)?.dispose();
  views.delete(id);
}

// ---------- history search (FTS5 on the server, same path as the history_search tool) ----------
const [searchOpen, setSearchOpen] = createSignal(false);
const KIND_LABEL: Record<string, string> = { user: "you", text: "agent", thinking: "thinking", tool_call: "tool", compaction: "summary", question: "question", error: "error" };
const when = (ms: number) => new Date(ms).toLocaleString([], { dateStyle: "short", timeStyle: "short" });

/** A snippet with «matches» as <mark>. */
function Snippet(p: { text: string }) {
  const parts = () => p.text.split(/[«»]/);
  return <For each={parts()}>{(s, i) => (i() % 2 ? <mark>{s}</mark> : s)}</For>;
}

function SearchBar() {
  let input!: HTMLInputElement;
  let timer = 0;
  const run = () => current() && searchHistory(current()!, input.value);
  const close = () => {
    setSearchOpen(false);
    setSearchHits(null);
    view.focusInput();
  };
  createEffect(on(searchOpen, (o) => o && setTimeout(() => input.focus(), 0)));
  // a new tab starts without old results
  createEffect(on(current, () => {
    setSearchHits(null);
    if (input) input.value = "";
  }, { defer: true }));
  const hits = () => {
    const h = searchHits();
    return h && h.node === current() ? h.hits : null;
  };
  return (
    <Show when={searchOpen()}>
      <div id="search-bar" role="search">
        <div class="search-field">
          <Icon name="search" />
          <input
            id="history-q"
            ref={input}
            type="search"
            placeholder="Search this agent's full history"
            aria-label="Search history"
            autocomplete="off"
            spellcheck={false}
            onInput={() => {
              clearTimeout(timer);
              timer = window.setTimeout(run, 150);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                clearTimeout(timer);
                run();
              } else if (e.key === "Escape") {
                e.preventDefault();
                close();
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                document.querySelector<HTMLElement>("#search-results .hit")?.focus();
              }
            }}
          />
          <button type="button" class="icon-btn" title="Close search (Esc)" onClick={close}>
            <Icon name="x" />
          </button>
        </div>
        <Show when={hits()}>
          <ul
            id="search-results"
            onKeyDown={(e) => {
              const items = [...document.querySelectorAll<HTMLElement>("#search-results .hit")];
              const i = items.indexOf(document.activeElement as HTMLElement);
              if (e.key === "ArrowDown") items[Math.min(items.length - 1, i + 1)]?.focus();
              else if (e.key === "ArrowUp") (i <= 0 ? input : items[i - 1])?.focus();
              else if (e.key === "Escape") close();
              else return;
              e.preventDefault();
            }}
          >
            <For each={hits()!} fallback={<li class="none">No matches.</li>}>
              {(h) => (
                <li>
                  <button type="button" class="hit" onClick={() => jumpTo(h.node, h.seq)}>
                    <span class="meta">{`${KIND_LABEL[h.kind] ?? h.kind} · ${when(h.ts)}`}</span>
                    <span class="snip">
                      <Snippet text={h.snippet} />
                    </span>
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </div>
    </Show>
  );
}

const fmtTokens = (n: number) => (n >= 1000 ? (n / 1000).toFixed(n >= 100000 ? 0 : 1) + "k" : String(n));

function Head() {
  const n = () => node(current());
  let title!: HTMLInputElement;
  let model!: HTMLSelectElement;
  let effort!: HTMLSelectElement;
  // the title field hugs its text, like an inline heading
  const fit = () => {
    title.style.width = Math.min(48, Math.max(8, title.value.length + 2)) + "ch";
  };
  createEffect(() => {
    const t = n()?.title ?? "";
    if (document.activeElement !== title) {
      title.value = t;
      fit();
    }
  });
  const models = () => {
    const x = n();
    if (!x) return [];
    const eng = engines().find((e) => e.name === x.engine);
    return [...new Set([...(eng?.models ?? []), x.model])];
  };
  createEffect(() => {
    models();
    const m = n()?.model;
    if (m !== undefined) model.value = m;
  });
  createEffect(() => {
    const e = n()?.effort;
    if (e !== undefined) effort.value = e;
  });
  const inTurn = () => {
    const x = n();
    return !!x && (!!turn[x.id] || x.status === "working" || x.status === "waiting");
  };
  const usage = () => n()?.usage || { context: 0, window: 200000 };
  const pct = () => {
    const u = usage();
    return u.window ? Math.min(100, (u.context / u.window) * 100) : 0;
  };
  const ro = () => !!n()?.readonly;
  const status = () => {
    const x = n();
    if (!x) return "";
    if (x.status === "waiting") return asking[x.id] ? "waiting for your answer" : "waiting for approval";
    return x.status;
  };
  // the agent menu: model, effort and approvals, then the lifecycle actions
  const [menuOpen, setMenuOpen] = createSignal(false);
  let pop!: HTMLDivElement;
  let menuBtn!: HTMLButtonElement;
  createEffect(() => {
    if (!menuOpen()) return;
    const away = (e: PointerEvent) => {
      if (!pop.contains(e.target as Node) && !menuBtn.contains(e.target as Node)) setMenuOpen(false);
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setMenuOpen(false);
        menuBtn.focus();
      }
    };
    document.addEventListener("pointerdown", away, true);
    document.addEventListener("keydown", esc);
    onCleanup(() => {
      document.removeEventListener("pointerdown", away, true);
      document.removeEventListener("keydown", esc);
    });
  });
  createEffect(on(current, () => setMenuOpen(false), { defer: true }));
  const act = (f: () => void) => () => {
    setMenuOpen(false);
    f();
  };
  return (
    <header id="chat-head">
      <div class="head-row">
        <Show when={!sideOpen()}>
          <button id="btn-side-open" class="icon-btn" title="Show the agent list" aria-label="Show the agent list" onClick={() => setSideOpen(true)}>
            <Icon name="sidebar" />
          </button>
        </Show>
        <Show when={n()}>
          <AgentAvatar id="head-avatar" avatar={avatarOf(n()!)} />
        </Show>
        <div class="head-titles">
          <div class="title-line">
            <input
              id="head-title"
              ref={title}
              class="title-input"
              aria-label="Agent title"
              spellcheck={false}
              onInput={fit}
              onChange={() => n() && send({ op: "rename", node: n()!.id, title: title.value })}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  title.blur();
                }
              }}
            />
            <Show when={n()?.main}>
              <span class="main-chip" title="The main bot: the chat that opens first. It delegates work to children.">
                <Icon name="star" />
                Main
              </span>
            </Show>
            <span id="head-status" class={"status-chip pill " + (n()?.status ?? "")}>
              {status()}
            </span>
          </div>
          <div class="head-meta" id="head-meta">
            <Show when={n()?.parent && tree.nodes[n()!.parent!]}>
              <a
                id="head-parent"
                href={"?chat=" + n()!.parent}
                title={n()!.delegated ? "Delegated by this agent: each finished turn is reported to it" : "Parent agent"}
                onClick={(e) => {
                  e.preventDefault();
                  openNode(n()!.parent!);
                }}
              >
                <Icon name="up" />
                {(n()!.delegated ? "reports to " : "child of ") + tree.nodes[n()!.parent!].title}
              </a>
            </Show>
            <span id="head-engine">{n() ? engineLabel(n()!.engine) : ""}</span>
            <span class="model">{n() ? `${n()!.model} · ${n()!.effort}` : ""}</span>
            <span class={"mode " + (n()?.perm_mode ?? "")} title={n()?.perm_mode === "ask" ? "Ask mode: approvals come to you" : "Auto mode: the console answers approvals"}>
              <Icon name={n()?.perm_mode === "auto" ? "zap" : "shield"} />
              {n()?.perm_mode}
            </span>
            <span id="head-cwd" class="path" title={(n()?.cwd ?? "") + (n()?.project ? `\nworktree of ${n()!.project}` : "")}>
              {n()?.cwd}
            </span>
            <span id="head-branch" class="path branch" title="Git branch in this agent's folder" hidden={!n()?.branch}>
              {n()?.branch}
            </span>
          </div>
        </div>
        <span class="grow" />
        <button id="btn-interrupt" class="btn small danger" hidden={!inTurn()} onClick={() => send({ op: "interrupt", node: current() })}>
          <Icon name="stop" />
          Stop
        </button>
        <TaskStatus />
        <div
          id="ctx-meter"
          class={"ctx" + (pct() >= 90 ? " hot" : pct() >= 70 ? " warn" : "")}
          title={(() => {
            const u = usage();
            return `${u.context.toLocaleString()} tokens in context of ${u.window.toLocaleString()} (${pct().toFixed(0)}%)` + (u.turns ? ` · ${u.turns} turns` : "") + (u.cost ? ` · $${u.cost.toFixed(4)}` : "");
          })()}
        >
          <span class="ctx-bar">
            <span class="ctx-fill" style={{ width: pct().toFixed(1) + "%" }} />
          </span>
          <span class="ctx-label">{`${fmtTokens(usage().context)} / ${fmtTokens(usage().window)}`}</span>
        </div>
        <div class="head-tools">
          <button
            id="btn-search"
            class={"icon-btn" + (searchOpen() ? " on" : "")}
            title="Search this agent's history"
            aria-pressed={searchOpen()}
            onClick={() => (searchOpen() ? (setSearchOpen(false), setSearchHits(null)) : setSearchOpen(true))}
          >
            <Icon name="search" />
          </button>
          <button
            id="btn-rail"
            class={"icon-btn" + (railOpen() ? " on" : "")}
            title={n()?.parent ? "Profile and memory" : "Profile, memory, schedules and webhooks"}
            aria-pressed={railOpen()}
            hidden={ro()}
            onClick={() => setRailOpen(!railOpen())}
          >
            <Icon name="panel" />
          </button>
          <button
            id="btn-agent-menu"
            ref={menuBtn}
            class={"icon-btn" + (menuOpen() ? " on" : "")}
            title="Agent settings and actions"
            aria-label="Agent settings and actions"
            aria-haspopup="true"
            aria-expanded={menuOpen()}
            onClick={() => setMenuOpen(!menuOpen())}
          >
            <Icon name="more" />
          </button>
          <div id="agent-pop" class="popover" ref={pop} hidden={!menuOpen()} role="dialog" aria-label="Agent settings">
            <div class="pop-sec">
              <label class="pop-field">
                <span>Model</span>
                <span class="select">
                  <select id="head-model" ref={model} title="Model" disabled={ro()} onChange={(e) => send({ op: "model", node: current(), model: e.currentTarget.value })}>
                    <For each={models()}>{(m) => <option value={m}>{m}</option>}</For>
                  </select>
                </span>
              </label>
              <label class="pop-field">
                <span>Effort</span>
                <span class="select">
                  <select id="head-effort" ref={effort} title="Effort" disabled={ro()} onChange={(e) => send({ op: "model", node: current(), effort: e.currentTarget.value })}>
                    <option value="low">low</option>
                    <option value="medium">medium</option>
                    <option value="high">high</option>
                  </select>
                </span>
              </label>
              <div class="pop-field">
                <span>Approvals</span>
                <button
                  id="btn-mode"
                  type="button"
                  class={"seg " + (n()?.perm_mode ?? "")}
                  title="Approval mode for this agent and everything under it"
                  disabled={ro()}
                  onClick={() => n() && send({ op: "mode", node: n()!.id, mode: n()!.perm_mode === "auto" ? "ask" : "auto" })}
                >
                  <Icon name={n()?.perm_mode === "auto" ? "zap" : "shield"} />
                  {n()?.perm_mode === "auto" ? "auto" : "ask"}
                </button>
              </div>
            </div>
            <div class="pop-sep" />
            <button id="btn-end" type="button" class="pop-item" hidden={n()?.status === "ended" || ro()} onClick={() => send({ op: "end", node: current() })}>
              <Icon name="power" />
              End agent
            </button>
            <button id="btn-resume" type="button" class="pop-item" hidden={n()?.status !== "ended" || ro()} onClick={() => send({ op: "resume", node: current() })}>
              <Icon name="play" />
              Resume
            </button>
            <button id="btn-child" type="button" class="pop-item" hidden={ro()} onClick={act(() => openNewDialog(current()))}>
              <Icon name="plus" />
              New child agent
            </button>
            <button
              id="btn-archive"
              type="button"
              class="pop-item"
              title={n()?.archived ? "Restore subtree" : "Archive subtree"}
              onClick={act(() => n() && send({ op: n()!.archived ? "restore" : "archive", node: n()!.id }))}
            >
              <Icon name="archive" />
              {n()?.archived ? "Restore" : "Archive"}
            </button>
            <button
              id="btn-delete"
              type="button"
              class="pop-item danger"
              title="Delete from the console (engine session files are kept)"
              onClick={act(() => {
                const x = n();
                if (!x) return;
                const kids = tree.order.filter((id) => tree.nodes[id]?.parent === x.id).length;
                confirmDialog(
                  "Delete agent?",
                  `Remove "${x.title}"${kids ? " and its children" : ""} from the console. The engine's own session files are not touched.`,
                  () => send({ op: "delete", node: x.id }),
                );
              })}
            >
              <Icon name="trash" />
              Delete…
            </button>
          </div>
        </div>
      </div>
      <SearchBar />
    </header>
  );
}

export function Chat(): JSX.Element {
  let wrap!: HTMLDivElement;
  let log!: HTMLDivElement;
  onMount(() => {
    scroll.atBottom = () => wrap.scrollHeight - wrap.scrollTop - wrap.clientHeight < 80;
    scroll.toBottom = () => {
      wrap.scrollTop = wrap.scrollHeight;
    };
    scroll.top = () => wrap.scrollTop;
    scroll.setTop = (y) => {
      wrap.scrollTop = y;
    };
    scroll.toSeq = (seq) => {
      // the row holding this event: the last one starting at or before it (tool runs group several)
      let best: HTMLElement | null = null;
      for (const el of log.querySelectorAll<HTMLElement>("[data-seq]")) {
        if (Number(el.dataset.seq) <= seq) best = el;
        else break;
      }
      if (!best) return;
      best.scrollIntoView({ block: "center" });
      best.classList.remove("flash");
      void best.offsetWidth; // restart the animation
      best.classList.add("flash");
    };
  });
  createEffect(() => {
    const id = current();
    logsGen();
    if (!id) return;
    log.replaceChildren(viewFor(id));
  });
  return (
    <section id="chat" hidden={!current()}>
      <Head />
      <div
        id="log-wrap"
        ref={wrap}
        onClick={(e) => {
          // Clicking the log focuses the composer (unless selecting text or clicking a control).
          if ((e.target as HTMLElement).closest("button, a, details, .out, pre, input, .card")) return;
          if (String(getSelection())) return;
          view.focusInput();
        }}
      >
        <div id="log" ref={log} role="log" aria-live="polite" />
      </div>
      <Composer />
    </section>
  );
}
