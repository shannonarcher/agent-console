// Transcript rows. `renderers` is the pluggable map from event kind to component: add a
// kind (question cards, tables in text, ...) by adding an entry here.
import { createMemo, createSignal, For, Show, type Component } from "solid-js";
import { md, settledCut } from "../markdown";
import { asking, jumpTo, openNode, openTools, send, setOpenTools, tasks, tree, turn, type NodeLog, type Row } from "../store";
import { STATUS_LABEL as TASK_LABEL } from "../tasks";
import type { Ev } from "../types";
import { QuestionCard } from "./QuestionCard";
import { RoutineReportCard } from "./Routines";
import { Icon, type IconName } from "./icons";

// tool kind (src/approvals.rs) -> row icon
const KIND_ICON: Record<string, IconName> = { read: "file", search: "search", edit: "pencil", execute: "terminal", delegate: "branch", web: "globe", fetch: "globe" };

export type RowProps = { ev: Ev; node: string };

const shortPath = (p: unknown) => {
  const parts = String(p).split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(p);
};
const toggleOpen = (key: string) => setOpenTools(key, (v) => !v);

// Every row root carries data-seq, so a history-search jump can find it.
export const renderers: Record<string, Component<RowProps>> = {
  user: (p) => <UserRow ev={p.ev} node={p.node} />,
  text: (p) => <div class="row text" data-seq={p.ev.seq} innerHTML={md(p.ev.text ?? "")} />,
  thinking: (p) => (
    <div class="row thinking" data-seq={p.ev.seq}>
      <details>
        <summary>Thinking</summary>
        <span>{p.ev.text}</span>
      </details>
    </div>
  ),
  tool_call: (p) => <ToolRow t={p.ev} />,
  approval: (p) => <ApprovalCard a={p.ev} node={p.node} />,
  question: (p) => <QuestionCard q={p.ev} node={p.node} />,
  subagent: (p) => <div class="row subagent" data-seq={p.ev.seq}>{`Subagent: ${p.ev.title}`}</div>,
  status: (p) => <div class="row status" data-seq={p.ev.seq}>{p.ev.text}</div>,
  error: (p) => <div class="row error" data-seq={p.ev.seq}>{p.ev.text}</div>,
  compaction: (p) => <CompactionRow ev={p.ev} node={p.node} />,
  delegation: (p) => <ChildCard ev={p.ev} node={p.node} />,
  child_report: (p) => <ReportCard ev={p.ev} node={p.node} />,
  progress: (p) => <ProgressRow ev={p.ev} node={p.node} />,
  routine_report: (p) => <RoutineReportCard ev={p.ev} node={p.node} />,
  redirect: (p) => <RedirectRow ev={p.ev} node={p.node} />,
  child_note: (p) => (
    <div class="row slim child-note" data-seq={p.ev.seq}>
      <span class="slim-ic">
        <Icon name="pencil" />
      </span>
      <span class="what">
        {`You stepped in on `}
        <a href={"?chat=" + p.ev.child} onClick={(e) => (e.preventDefault(), openNode(String(p.ev.child)))}>
          {String(p.ev.title ?? p.ev.child)}
        </a>
        {`: ${p.ev.text}`}
      </span>
    </div>
  ),
};

// what a progress note says, by the task's new state
const PROGRESS_VERB: Record<string, string> = { started: "started", needs_you: "needs you", done: "finished", failed: "failed", update: "update" };
const PROGRESS_ICON: Record<string, IconName> = { started: "st-working", update: "st-working", needs_you: "st-needs_you", done: "st-done", failed: "st-failed" };

/** A short progress note in the main chat: a task started, needs the user, finished or failed,
 * or its agent posted an update. */
function ProgressRow(p: RowProps) {
  const id = String(p.ev.child ?? "");
  const state = String(p.ev.state ?? "");
  return (
    <div class={"row slim progress " + state} data-seq={p.ev.seq} data-task={String(p.ev.task ?? "")}>
      <span class={"slim-ic st " + state}>
        <Icon name={PROGRESS_ICON[state] ?? "st-working"} />
      </span>
      <a href={"?chat=" + id} onClick={openChild(id)}>
        {String(p.ev.title ?? id)}
      </a>
      <span class="verb">{PROGRESS_VERB[state] ?? state}</span>
      <Show when={p.ev.text && p.ev.text !== state}>
        <span class="what">{p.ev.text}</span>
      </Show>
    </div>
  );
}

/** The parent changed this agent's course: the old brief and the new one. */
function RedirectRow(p: RowProps) {
  const [open, setOpen] = createSignal(false);
  return (
    <div class={"row xcard redirect-card" + (open() ? " open" : "")} data-seq={p.ev.seq}>
      <div class="head">
        <span class="kind-ic">
          <Icon name="branch" />
        </span>
        <span class="label">{`Redirected by ${String(p.ev.by ?? "its parent")}`}</span>
        <span class="grow" />
        <button type="button" class="more" onClick={() => setOpen(!open())}>
          {open() ? "Show less" : "Show the old brief"}
        </button>
      </div>
      <Show when={open()}>
        <div class="old">
          <span class="lbl">Was</span>
          {String(p.ev.old ?? "")}
        </div>
      </Show>
      <div class="new">
        <span class="lbl">Now</span>
        {String(p.ev.new ?? "")}
      </div>
    </div>
  );
}

/** A user message. One from a parent agent ("[from Main] ...") is labelled as such. */
function UserRow(p: RowProps) {
  const m = () => /^\[from ([^\]]+)\] ([\s\S]*)$/.exec(p.ev.text ?? "");
  return (
    <Show when={m()} fallback={<div class="row user" data-seq={p.ev.seq}>{p.ev.text}</div>}>
      <div class="row user from-parent" data-seq={p.ev.seq}>
        <span class="from">{`from ${m()![1]}`}</span>
        {m()![2]}
      </div>
    </Show>
  );
}

// ---------- delegated children (the parent's view) ----------
const STATUS_LABEL: Record<string, string> = { working: "working", idle: "idle", waiting: "waiting", ended: "ended" };
function statusText(id: string) {
  const c = tree.nodes[id];
  if (!c) return "removed";
  if (c.status === "waiting") return asking[id] ? "waiting for an answer" : "waiting for approval";
  if (turn[id] && c.status !== "working") return "working";
  return STATUS_LABEL[c.status] ?? c.status;
}
/** The pill's colour class: what the child is doing, live. */
function pillOf(id: string) {
  const c = tree.nodes[id];
  if (!c) return "removed";
  if (c.status === "waiting") return "waiting";
  if (turn[id] || c.status === "working") return "working";
  return c.status;
}
const openChild = (id: string) => (e: MouseEvent) => {
  e.preventDefault();
  e.stopPropagation();
  if (tree.nodes[id]) openNode(id);
};
/** Its descendants, depth first, with their depth below it. */
function descendants(id: string, depth = 1): { id: string; depth: number }[] {
  const out: { id: string; depth: number }[] = [];
  for (const k of tree.order) {
    if (tree.nodes[k]?.parent === id && !tree.nodes[k].readonly) {
      out.push({ id: k, depth });
      out.push(...descendants(k, depth + 1));
    }
  }
  return out;
}

function ChildLine(p: { id: string; depth: number }) {
  const c = () => tree.nodes[p.id];
  return (
    <li style={{ "padding-left": `${(p.depth - 1) * 16}px` }}>
      <span class={"sdot " + (c()?.status ?? "ended")} />
      <a href={"?chat=" + p.id} onClick={openChild(p.id)}>
        {c()?.title ?? p.id}
      </a>
      <span class="st">{statusText(p.id)}</span>
    </li>
  );
}

/** The card a `delegate` leaves in the parent's chat: the child's live status and an Open link. */
function ChildCard(p: RowProps) {
  const id = String(p.ev.child);
  const c = () => tree.nodes[id];
  const [open, setOpen] = createSignal(false);
  const kids = () => descendants(id);
  const task = () => (p.ev.task ? tasks().find((t) => t.id === p.ev.task) : undefined);
  const where = () => [p.ev.project ? shortPath(p.ev.project) : "", c()?.branch ?? (p.ev.branch as string | undefined) ?? "", c()?.model ?? (p.ev.model as string | undefined) ?? ""].filter(Boolean).join(" · ");
  return (
    <div class={"row xcard child-card " + pillOf(id) + (open() ? " open" : "")} data-seq={p.ev.seq} data-child={id}>
      <div class="head">
        <span class="kind-ic" title="Delegated">
          <Icon name="branch" />
        </span>
        <a class="title" href={"?chat=" + id} onClick={openChild(id)}>
          {c()?.title ?? String(p.ev.title)}
        </a>
        <span class={"status-chip pill " + pillOf(id)}>{statusText(id)}</span>
        <span class="grow" />
        <Show when={c()}>
          <a class="btn small open" href={"?chat=" + id} onClick={openChild(id)}>
            Open <Icon name="open" />
          </a>
        </Show>
      </div>
      <div class="meta" title={String(p.ev.cwd ?? "")}>
        {where()}
      </div>
      <Show when={task()}>
        <div class={"task-line " + task()!.status}>
          <Show when={task()!.status === "needs_you"}>
            <span class={"task-st " + task()!.status}>{TASK_LABEL[task()!.status] ?? task()!.status}</span>
          </Show>
          <span class="upd">{task()!.status === "needs_you" && task()!.needs ? task()!.needs : task()!.update}</span>
        </div>
      </Show>
      <div class={"brief" + (open() ? " open" : "")} onClick={() => setOpen(!open())} title={open() ? "Show less" : "Show the whole brief"}>
        {String(p.ev.brief ?? "")}
      </div>
      <Show when={kids().length}>
        <ul class="kids">
          <For each={kids()}>{(k) => <ChildLine id={k.id} depth={k.depth} />}</For>
        </ul>
      </Show>
    </div>
  );
}

/** A child's report, as it arrived in the parent's chat (the parent then relays it). */
function ReportCard(p: RowProps) {
  const id = String(p.ev.child);
  const [open, setOpen] = createSignal(false);
  const ok = () => p.ev.ok !== false;
  const facts = () => {
    const bits: string[] = [];
    if (typeof p.ev.duration_ms === "number") bits.push((p.ev.duration_ms / 1000).toFixed(0) + "s");
    if (typeof p.ev.cost === "number" && p.ev.cost >= 0.01) bits.push("$" + p.ev.cost.toFixed(2));
    if (p.ev.branch) bits.push(String(p.ev.branch));
    if (!ok() && p.ev.reason) bits.push(String(p.ev.reason));
    return bits.join(" · ");
  };
  return (
    <div class={"row xcard report-card" + (ok() ? "" : " failed") + (open() ? " open" : "")} data-seq={p.ev.seq} data-child={id}>
      <div class="head">
        <span class={"kind-ic " + (ok() ? "ok" : "bad")}>
          <Icon name={ok() ? "st-done" : "st-failed"} />
        </span>
        <span class="label">{ok() ? "Report from" : "Stopped:"}</span>
        <a class="title" href={"?chat=" + id} onClick={openChild(id)}>
          {String(p.ev.title ?? id)}
        </a>
        <span class="facts">{facts()}</span>
        <span class="grow" />
        <Show when={tree.nodes[id]}>
          <a class="btn small open" href={"?chat=" + id} onClick={openChild(id)}>
            Open <Icon name="open" />
          </a>
        </Show>
      </div>
      <div class="body-wrap">
        <div class="body" innerHTML={md(String(p.ev.text ?? ""))} />
      </div>
      <button type="button" class="more" onClick={() => setOpen(!open())}>
        {open() ? "Show less" : "Show all"}
      </button>
    </div>
  );
}
const Fallback: Component<RowProps> = (p) => <div class="row status" data-seq={p.ev.seq}>{p.ev.kind}</div>;

const clock = (ms: unknown) => (typeof ms === "number" ? new Date(ms).toLocaleString([], { dateStyle: "short", timeStyle: "short" }) : "");

/** A visible, quiet boundary: the working context was compacted here. Opens to the summary. */
function CompactionRow(p: RowProps) {
  const [open, setOpen] = createSignal(false);
  const turns = () => Number(p.ev.turns ?? 0);
  const label = () => `Context compacted · ${clock(p.ev.ts)} · ${turns()} earlier turn${turns() === 1 ? "" : "s"} summarized`;
  return (
    <div class={"row compaction" + (open() ? " open" : "")} data-seq={p.ev.seq}>
      <button type="button" class="divider" aria-expanded={open()} onClick={() => setOpen(!open())} title="Show the summary the agent continues from">
        <span class="rule" />
        <span class="label">{label()}</span>
        <span class="rule" />
      </button>
      <Show when={open()}>
        <div class="summary">
          <pre>{p.ev.text}</pre>
          <button type="button" class="btn small" onClick={() => jumpTo(p.node, Number(p.ev.from_seq ?? 1))}>
            Show the summarized turns
          </button>
        </div>
      </Show>
    </div>
  );
}

export function RowView(p: { row: Row; node: string }) {
  // A row's kind never changes, so the component is picked once, without a reactive switch.
  const r = p.row;
  if (r.kind === "tools")
    // a run of >= 3 consecutive tool calls collapses into one line
    return (
      <Show when={r.items().length >= 3} fallback={<For each={r.items()}>{(t) => <ToolRow t={t} />}</For>}>
        <ToolGroup items={r.items()} />
      </Show>
    );
  if (r.kind === "stops") return <StopRow items={r.items()} />;
  const C = renderers[r.items()[0].kind] ?? Fallback;
  return <C ev={r.items()[0]} node={p.node} />;
}

function ToolRow(p: { t: Ev }) {
  const key = () => "t" + p.t.seq;
  const open = () => !!openTools[key()];
  const title = () => (p.t.toolKind === "read" || p.t.toolKind === "edit" ? shortPath(p.t.title) : p.t.title);
  const st = () => (p.t.status === "running" ? "running…" : p.t.status === "failed" ? "failed" : "");
  // The output box is hidden until the row is opened, so its text is only built then.
  const out = () =>
    (p.t.input && Object.keys(p.t.input).length ? "input: " + JSON.stringify(p.t.input, null, 1).slice(0, 2000) + "\n\n" : "") + (p.t.output ?? "");
  return (
    <div
      class={"row tool " + p.t.status + (open() ? " open" : "")}
      data-seq={p.t.seq}
      onClick={(e) => {
        if ((e.target as HTMLElement).closest(".out")) return;
        toggleOpen(key());
      }}
    >
      <span class="ic">
        <Icon name={KIND_ICON[p.t.toolKind ?? ""] ?? "tool"} />
      </span>
      <span class="name">{p.t.name}</span>
      <span class="t" title={p.t.title}>
        {title()}
      </span>
      <span class="st">{st()}</span>
      <div class="out">{open() ? out() : ""}</div>
    </div>
  );
}

function ToolGroup(p: { items: Ev[] }) {
  const key = () => "g" + p.items[0].seq;
  const open = () => !!openTools[key()];
  const running = () => p.items.some((t) => t.status === "running");
  const failed = () => p.items.filter((t) => t.status === "failed").length;
  const names = () => [...new Set(p.items.map((t) => t.name))].slice(0, 4).join(", ");
  return (
    <div class={"row toolgroup" + (running() ? " running" : "") + (open() ? " open" : "")} data-seq={p.items[0].seq}>
      <div class="sum" onClick={() => toggleOpen(key())}>
        {`${p.items.length} tool calls · ${names()}` + (failed() ? ` · ${failed()} failed` : "") + (running() ? " · running" : "")}
      </div>
      <div class="items">
        <Show when={open()}>
          <For each={p.items}>{(t) => <ToolRow t={t} />}</For>
        </Show>
      </div>
    </div>
  );
}

const STOP_LABELS: Record<string, string> = {
  end_turn: "turn ended", success: "turn ended", interrupted: "interrupted", cancelled: "interrupted",
  ended: "agent ended", done: "subagent done", error: "turn failed",
};

function StopRow(p: { items: Ev[] }) {
  const last = () => p.items[p.items.length - 1];
  const err = () => /error|fail|exited/.test(last().reason ?? "");
  const text = () => {
    const l = last();
    const bits = [STOP_LABELS[l.reason ?? ""] || l.reason];
    if (l.duration_ms) bits.push((l.duration_ms / 1000).toFixed(1) + "s");
    if (l.cost) bits.push("$" + l.cost.toFixed(4));
    return (p.items.length > 1 ? `${p.items.length}× ` : "") + bits.join(" · ");
  };
  return <div class={"row stop" + (err() ? " err" : "")} data-seq={p.items[0].seq}>{text()}</div>;
}

const BY_LABEL: Record<string, string> = { auto: "auto mode", rule: "allow list", always: "don't-ask-again rule", user: "you", memory: "own notes", shared: "shared notes folder" };

function ApprovalCard(p: { a: Ev; node: string }) {
  const decided = () => p.a.status !== "pending";
  const input = () => (p.a.input && typeof p.a.input === "object" ? p.a.input : {}) as Record<string, unknown>;
  const detail = () => {
    const i = input();
    return i.command ?? i.file_path ?? i.path ?? i.url ?? i.pattern ?? "";
  };
  const byLabel = () => BY_LABEL[p.a.by ?? ""] || p.a.by || "";
  const decide = (decision: string) => send({ op: "approve", node: p.node, id: p.a.id, decision });
  return (
    <div class={"row card" + (decided() ? " decided" : "")} data-seq={p.a.seq}>
      <div class="head">
        <span class="kind">{p.a.name}</span>
        <span class="badge">{p.a.toolKind}</span>
        <Show when={p.a.reason}>
          <span class="why" title={p.a.rule ? String(p.a.rule) : undefined}>{p.a.rule ? `ask rule: ${String(p.a.rule)}` : `always asks: ${p.a.reason}`}</span>
        </Show>
      </div>
      <pre>{detail() ? String(detail()) : JSON.stringify(input(), null, 1).slice(0, 1500)}</pre>
      <Show
        when={decided()}
        fallback={
          <div class="acts">
            <button class="btn primary" onClick={() => decide("allow")}>
              Allow
            </button>
            <button class="btn" title={`Allow every ${p.a.toolKind} tool for this agent and its children, now and after restart`} onClick={() => decide("always")}>
              {`Yes, and don't ask again for ${p.a.toolKind}`}
            </button>
            <button class="btn danger" onClick={() => decide("deny")}>
              Deny
            </button>
          </div>
        }
      >
        <div class="outcome">
          {(p.a.status === "allowed" ? "Allowed" : "Denied") + (byLabel() ? " by " + byLabel() : "")}
        </div>
      </Show>
    </div>
  );
}

/**
 * Streaming markdown. Everything before the last blank line outside a code fence is
 * final, so it is rendered once when that cut point moves; only the tail is
 * re-rendered per frame. md(head) + md(tail) === md(head + "\n\n" + tail).
 */
function LiveMd(p: { text: string }) {
  const cut = createMemo(() => settledCut(p.text));
  const head = createMemo(() => (cut() < 0 ? "" : p.text.slice(0, cut())));
  const headHtml = createMemo(() => md(head()));
  const tailHtml = () => md(cut() < 0 ? p.text : p.text.slice(cut() + 2));
  return (
    <>
      <div style={{ display: "contents" }} innerHTML={headHtml()} />
      <div style={{ display: "contents" }} innerHTML={tailHtml()} />
    </>
  );
}

export function Live(p: { log: NodeLog }) {
  const working = () => !p.log.s.live.length && turn[p.log.id] && tree.nodes[p.log.id]?.status !== "waiting";
  return (
    <div id="live">
      <For each={p.log.s.live}>
        {(b) =>
          b.block === "thinking" ? (
            <div class="row thinking live">
              <details open>
                <summary>Thinking</summary>
                <span>
                  {b.text}
                  <span class="cursor" />
                </span>
              </details>
            </div>
          ) : (
            <div class="row text live">
              <LiveMd text={b.text} />
              <span class="cursor" />
            </div>
          )
        }
      </For>
      <Show when={working()}>
        <div class="row status">working…</div>
      </Show>
    </div>
  );
}
