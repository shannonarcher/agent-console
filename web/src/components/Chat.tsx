import { createEffect, createSignal, ErrorBoundary, For, on, onCleanup, onMount, Show, type JSX } from "solid-js";
import { render } from "solid-js/web";
import { createVirtualizer, type Virtualizer } from "@tanstack/solid-virtual";
import {
  asking, current, engineLabel, engines, inTurnOf, jumpTo, logFor, logsGen, modelsOf, node, openNode, scroll, searchHistory, searchHits, send, setSearchHits, tree, view, type NodeLog, type Row,
} from "../store";
import { Gutter, Live, RowView, sideOf } from "./rows";
import { Composer, StatusBar } from "./Composer";
import { confirmDialog, openNewDialog } from "./Dialogs";
import { setSideOpen, sideOpen } from "./Sidebar";
import { Icon } from "./icons";
import { Dropdown } from "./Dropdown";
import { AccountUsage } from "./AccountUsage";
import { CodexLoginBanner } from "./CodexLogin";
import { cap, effortItems, engineItems, modelItems } from "../menus";
import { railOpen, setRailOpen } from "./Profile";
import { TaskStatus } from "./Tasks";
import { DocButton, PinStrip } from "./Standing";
import { CodexPermsChip } from "./CodexPerms";

// ---------- the transcript: a virtualized list ----------
// Only the rows near the viewport are in the DOM (TanStack Virtual), with measured heights,
// so a chat of thousands of rows costs about the same as a short one. Each agent's scroll
// position is remembered while another tab is open.
const savedScroll = new Map<string, { top: number; bottom: boolean }>();
let activeVirt: Virtualizer<HTMLDivElement, HTMLDivElement> | null = null;
let activeLog: NodeLog | null = null;
let activeList: HTMLDivElement | null = null;
let wrapEl: HTMLDivElement | null = null;

const rowSeqs = (r: Row) => r.items();

function LogView(p: { log: NodeLog }) {
  const rows = () => p.log.rows();
  let list!: HTMLDivElement;
  const virt = createVirtualizer<HTMLDivElement, HTMLDivElement>({
    get count() {
      return rows().length;
    },
    getScrollElement: () => wrapEl,
    estimateSize: () => 56,
    overscan: 8,
    anchorTo: "end",
    scrollEndThreshold: 80,
    getItemKey: (i) => p.log.id + ":" + (rows()[i]?.key ?? i),
  });
  const margin = () => {
    // distance from the top of the scroll content to the list (log padding, Load earlier)
    if (!list || !wrapEl) return 0;
    return list.getBoundingClientRect().top - wrapEl.getBoundingClientRect().top + wrapEl.scrollTop;
  };
  const [m, setM] = createSignal(0);
  const syncMargin = () => {
    const v = Math.round(margin());
    if (v !== m()) setM(v);
    if (virt.options.scrollMargin !== v) virt.setOptions({ ...virt.options, scrollMargin: v });
  };
  onMount(() => {
    activeVirt = virt;
    activeLog = p.log;
    activeList = list;
    syncMargin();
    const saved = savedScroll.get(p.log.id);
    requestAnimationFrame(() => {
      syncMargin();
      if (saved && !saved.bottom && wrapEl) wrapEl.scrollTop = saved.top;
      else if (wrapEl) wrapEl.scrollTop = wrapEl.scrollHeight;
    });
    const ro = new ResizeObserver(syncMargin);
    ro.observe(list);
    onCleanup(() => {
      ro.disconnect();
      if (wrapEl) savedScroll.set(p.log.id, { top: wrapEl.scrollTop, bottom: wrapEl.scrollHeight - wrapEl.scrollTop - wrapEl.clientHeight < 80 });
      if (activeVirt === virt) {
        activeVirt = null;
        activeLog = null;
        activeList = null;
      }
    });
  });
  createEffect(() => {
    rows();
    p.log.hasMore();
    queueMicrotask(syncMargin);
  });
  const gutterAt = (i: number) => {
    const all = rows();
    const side = sideOf(all[i]);
    return side === "user" || (side === "agent" && (i === 0 || sideOf(all[i - 1]) !== "agent"));
  };
  return (
    <>
      <Show when={p.log.hasMore()}>
        <button class="btn small load-earlier" onClick={() => send({ op: "open", node: p.log.id, before: p.log.events[0]?.seq })}>
          Load earlier
        </button>
      </Show>
      <div ref={list} class="vlist" data-rows={rows().length} style={{ height: virt.getTotalSize() + "px", position: "relative" }}>
        <For each={virt.getVirtualItems()}>
          {(vi) => {
            const row = () => rows()[vi.index];
            return (
              <Show when={row()}>
                {(r) => (
                  <div
                    class="vitem"
                    data-index={vi.index}
                    ref={(el) => {
                      el.setAttribute("data-index", String(vi.index));
                      virt.measureElement(el);
                    }}
                    style={{ position: "absolute", top: "0", left: "0", width: "100%", transform: `translateY(${vi.start - m()}px)` }}
                  >
                    <Show when={gutterAt(vi.index)}>
                      <Gutter row={r()} node={p.log.id} />
                    </Show>
                    {(() => {
                      const el = <RowView row={r()} node={p.log.id} />;
                      if (r().fresh && el instanceof HTMLElement) el.classList.add("enter");
                      return el;
                    })()}
                  </div>
                )}
              </Show>
            );
          }}
        </For>
      </div>
      <Live log={p.log} />
    </>
  );
}

function flashSeq(seq: number) {
  let best: HTMLElement | null = null;
  for (const el of (activeList?.parentElement ?? document).querySelectorAll<HTMLElement>("[data-seq]")) {
    if (Number(el.dataset.seq) <= seq) best = el;
    else break;
  }
  if (!best) return;
  best.classList.remove("flash");
  void best.offsetWidth; // restart the animation
  best.classList.add("flash");
}

/** Index of the row holding event `seq` (the last row starting at or before it). */
function rowIndexFor(seq: number): number {
  const rows = activeLog?.rows() ?? [];
  let idx = -1;
  for (let i = 0; i < rows.length; i++) {
    if (rowSeqs(rows[i])[0].seq <= seq) idx = i;
    else break;
  }
  return idx;
}

// ---------- history search (FTS5 on the server, same path as the history_search tool) ----------
const [searchOpen, setSearchOpen] = createSignal(false);
const KIND_LABEL: Record<string, string> = { user: "you", text: "agent", thinking: "thinking", tool_call: "tool", compaction: "summary", question: "question", error: "error", child_report: "child report", routine_report: "routine report" };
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

function Head() {
  const n = () => node(current());
  let title!: HTMLInputElement;
  // the title field hugs its text, like Delta's title bar title
  // the title is as wide as its text (measured: `ch` overshoots a proportional font), so the
  // status sits right after it
  const measure = document.createElement("canvas").getContext("2d");
  const fit = () => {
    const cs = getComputedStyle(title);
    if (!measure) return void (title.style.width = Math.min(56, Math.max(6, title.value.length + 1)) + "ch");
    measure.font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
    const pad = parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight) + parseFloat(cs.borderLeftWidth) + parseFloat(cs.borderRightWidth);
    title.style.width = Math.ceil(measure.measureText(title.value || " ").width + pad + 2) + "px";
  };
  document.fonts?.ready.then(() => fit());
  createEffect(() => {
    const t = n()?.title ?? "";
    if (document.activeElement !== title) {
      title.value = t;
      fit();
    }
  });
  const models = () => modelItems(n()?.engine ?? "", modelsOf(n()), n()?.model ?? "");
  const inTurn = () => inTurnOf(n());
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
      if (e.key === "Escape" && !e.defaultPrevented) {
        // (a dropdown inside the menu handles its own Escape and marks the key as used)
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
      <div class="titlebar head-row">
        <div class="head-summary">
          <Show when={!sideOpen()}>
            <button id="btn-side-open" class="icon-btn" title="Show the agent list" aria-label="Show the agent list" onClick={() => setSideOpen(true)}>
              <Icon name="sidebar" />
            </button>
          </Show>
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
              Main
            </span>
          </Show>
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
              {(n()!.delegated ? "reports to " : "child of ") + tree.nodes[n()!.parent!].title}
            </a>
          </Show>
          <Show when={n()?.engine === "codex"}>
            <CodexPermsChip id={n()!.id} />
          </Show>
          <span id="head-status" title={status()} class={"status-text " + (n()?.status ?? "")}>
            {status()}
          </span>
        </div>
        <span class="grow" />
        <Show when={!!current()}><AccountUsage /></Show>
        <button id="btn-interrupt" class="ghost-btn danger" hidden={!inTurn()} title="Stop the current turn" onClick={() => send({ op: "interrupt", node: current() })}>
          <Icon name="stop" />
          Stop
        </button>
        <TaskStatus />
        <DocButton />
        <button
          id="btn-search"
          class={"icon-btn" + (searchOpen() ? " on" : "")}
          title="Search this agent's history"
          aria-label="Search this agent's history"
          aria-pressed={searchOpen()}
          onClick={() => (searchOpen() ? (setSearchOpen(false), setSearchHits(null)) : setSearchOpen(true))}
        >
          <Icon name="search" />
        </button>
        <div class="head-tools">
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
            <div class="pop-title">Agent</div>
            <div class="pop-field">
              <span>Engine</span>
              <Dropdown
                id="head-engine-pick"
                title="Switch this chat to another engine: a fresh session of it starts from a summary of the conversation"
                disabled={ro() || inTurn()}
                items={engineItems(engines(), n()?.engine ?? "")}
                onPick={(v) => send({ op: "engine", node: current(), engine: v })}
                label={<span>{engineLabel(n()?.engine ?? "")}</span>}
              />
            </div>
            <div class="pop-field">
              <span>Model</span>
              <Dropdown
                id="head-model"
                search={n()?.engine === "omp" || n()?.engine === "antigravity" ? "Search models" : undefined}
                title="Model"
                disabled={ro()}
                items={models()}
                onPick={(v) => send({ op: "model", node: current(), model: v })}
                label={<span>{n()?.model}</span>}
              />
            </div>
            <Show when={n()?.engine !== "antigravity"}>
              <div class="pop-field">
                <span>Effort</span>
                <Dropdown
                  id="head-effort"
                  title="Effort"
                  disabled={ro()}
                  items={effortItems(n()?.effort ?? "")}
                  onPick={(v) => send({ op: "model", node: current(), effort: v })}
                  label={<span>{cap(n()?.effort ?? "")}</span>}
                />
              </div>
            </Show>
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
            <div class="pop-sep" />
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
        <span class="bar-sep" />
        <button
          id="btn-rail"
          class={"icon-btn" + (railOpen() ? " on" : "")}
          title={n()?.parent ? "Profile and memory" : "Profile, memory, routines and skills"}
          aria-label="Toggle the right pane"
          aria-pressed={railOpen()}
          hidden={ro()}
          onClick={() => setRailOpen(!railOpen())}
        >
          <Icon name="panel" />
        </button>
      </div>
      <SearchBar />
    </header>
  );
}

/** Shown in place of the transcript when rendering it throws, so a broken row is a visible
 * message (with the error) instead of an empty pane. */
function LogError(p: { node: string; err: unknown; reset: () => void }) {
  const text = () => (p.err instanceof Error ? p.err.message : String(p.err));
  console.error("chat log failed to render", p.node, p.err);
  return (
    <div class="log-error" role="alert" data-node={p.node}>
      <p>
        <strong>This chat could not be displayed.</strong> Something in its transcript failed to render.
      </p>
      <pre>{text()}</pre>
      <button type="button" class="btn small" onClick={() => p.reset()}>
        Try again
      </button>
    </div>
  );
}

let disposeLog: (() => void) | null = null;
function mountLog(host: HTMLElement, id: string) {
  disposeLog?.();
  host.replaceChildren();
  const log = logFor(id);
  disposeLog = render(
    () => (
      <ErrorBoundary fallback={(err, reset) => <LogError node={id} err={err} reset={reset} />}>
        <LogView log={log} />
      </ErrorBoundary>
    ),
    host,
  );
}

export function Chat(): JSX.Element {
  let wrap!: HTMLDivElement;
  let log!: HTMLDivElement;
  onMount(() => {
    wrapEl = wrap;
    scroll.atBottom = () => wrap.scrollHeight - wrap.scrollTop - wrap.clientHeight < 80;
    // rows below the viewport may still have estimated heights, so aim again once they settled
    scroll.toBottom = () => {
      wrap.scrollTop = wrap.scrollHeight;
      requestAnimationFrame(() => {
        wrap.scrollTop = wrap.scrollHeight;
        requestAnimationFrame(() => (wrap.scrollTop = wrap.scrollHeight));
      });
    };
    scroll.top = () => wrap.scrollTop;
    scroll.setTop = (y) => {
      wrap.scrollTop = y;
    };
    scroll.toSeq = (seq) => {
      // the row holding this event: the last one starting at or before it (tool runs group several)
      const idx = rowIndexFor(seq);
      if (idx < 0 || !activeVirt) return;
      activeVirt.scrollToIndex(idx, { align: "center" });
      // the row is mounted after the scroll; flash it once it is there
      let tries = 0;
      const flash = () => {
        const el = log.querySelector('[data-index="' + idx + '"]');
        if (el || tries++ > 20) flashSeq(seq);
        else requestAnimationFrame(flash);
      };
      requestAnimationFrame(flash);
    };
  });
  createEffect(() => {
    const id = current();
    logsGen();
    if (!id) return;
    const k = id + ":" + logsGen();
    if (log.dataset.key === k) return;
    log.dataset.key = k;
    mountLog(log, id);
  });
  return (
    <section id="chat" hidden={!current()}>
      <ErrorBoundary fallback={(err, reset) => <LogError node={current() ?? ""} err={err} reset={reset} />}>
        <Head />
      </ErrorBoundary>
      <PinStrip />
      <CodexLoginBanner />
      <div
        id="log-wrap"
        ref={wrap}
        onClick={(e) => {
          // Clicking the document focuses the composer (unless selecting text or clicking a control).
          if ((e.target as HTMLElement).closest("button, a, details, .out, pre, input, select, textarea, .card, .xcard")) return;
          if (String(getSelection())) return;
          view.focusInput();
        }}
      >
        <div id="log" ref={log} role="log" aria-live="polite" />
        <Composer />
      </div>
      <StatusBar />
    </section>
  );
}
