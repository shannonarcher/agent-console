// Transcript rows. `renderers` is the pluggable map from event kind to component: add a
// kind by adding an entry here.
import { createMemo, For, Show, type Component } from "solid-js";
import { md, settledCut, userHtml, withScreenshots } from "../markdown";
import { asking, jumpTo, openNode, openTools, send, setOpenTools, tasks, tree, turn, type NodeLog, type Row } from "../store";
import { STATUS_LABEL as TASK_LABEL } from "../tasks";
import type { Ev } from "../types";
import { QuestionCard } from "./QuestionCard";
import { keptFlag, setKeptFlag } from "../kept";
import { AgentAvatar, avatarOf, showSkill, UserAvatar } from "./Profile";
import { RoutineReportCard } from "./Routines";
import { DoneArchive } from "./Cleanup";
import { ReportBody } from "./ReportBody";
import { PrCard, SkillChangeCard } from "./Skills";
import { UpdateCard } from "./Updates";
import { Icon, type IconName } from "./icons";


export type RowProps = { ev: Ev; node: string };

const shortPath = (p: unknown) => {
  const parts = String(p).split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(p);
};
const toggleOpen = (key: string) => setOpenTools(key, (v) => !v);

// Every row root carries data-seq, so a history-search jump can find it.
export const renderers: Record<string, Component<RowProps>> = {
  user: (p) => <UserRow ev={p.ev} node={p.node} />,
  text: (p) => <div class="row text" data-seq={p.ev.seq} innerHTML={md(withScreenshots(p.ev.text ?? "", p.ev.screenshots))} />,
  screenshot: (p) => <div class="row text" data-seq={p.ev.seq} innerHTML={md(withScreenshots("", p.ev.screenshots))} />,
  thinking: (p) => (
    <div class="row thinking" data-seq={p.ev.seq}>
      <details
        open={keptFlag(p.node + ":think:" + p.ev.seq)}
        onToggle={(e) => {
          // only a toggle of a block that is on screen (a detached one reports closed)
          if (e.currentTarget.isConnected) setKeptFlag(p.node + ":think:" + p.ev.seq, e.currentTarget.open);
        }}
      >
        <summary>Thinking</summary>
        <span>{p.ev.text}</span>
      </details>
    </div>
  ),
  tool_call: (p) => <ToolRow t={p.ev} />,
  approval: (p) => <ApprovalCard a={p.ev} node={p.node} />,
  question: (p) => <QuestionCard q={p.ev} node={p.node} />,
  subagent: (p) => (
    <div class="row slim subagent" data-seq={p.ev.seq}>
      <span class="slim-ic">
        <Icon name="eye" />
      </span>
      <span class="what">
        <span class="lbl">Started subagent:</span> {String(p.ev.title ?? "")}
      </span>
    </div>
  ),
  status: (p) => <div class="row status" data-seq={p.ev.seq}>{p.ev.text}</div>,
  restarted: (p) => <RestartedRow ev={p.ev} node={p.node} />,
  error: (p) => <div class="row error" data-seq={p.ev.seq}>{p.ev.text}</div>,
  compaction: (p) => <CompactionRow ev={p.ev} node={p.node} />,
  delegation: (p) => <ChildCard ev={p.ev} node={p.node} />,
  child_report: (p) => <ReportCard ev={p.ev} node={p.node} />,
  progress: (p) => <ProgressRow ev={p.ev} node={p.node} />,
  routine_report: (p) => <RoutineReportCard ev={p.ev} node={p.node} />,
  skill_change: (p) => <SkillChangeCard ev={p.ev} showSkill={showSkill} />,
  pr: (p) => <PrCard ev={p.ev} />,
  update: (p) => <UpdateCard ev={p.ev} />,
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
const PROGRESS_VERB: Record<string, string> = { started: "started", needs_you: "needs you", done: "finished", failed: "failed" };
const PROGRESS_ICON: Record<string, IconName> = { started: "st-working", update: "st-working", needs_you: "st-needs_you", done: "st-done", failed: "st-failed" };

/** A short progress note in the main chat: a task started, needs the user, finished or failed,
 * or its agent posted an update. */
function ProgressRow(p: RowProps) {
  const id = String(p.ev.child ?? "");
  const state = String(p.ev.state ?? "");
  return (
    <div class={"row slim progress " + state} data-seq={p.ev.seq} data-task={String(p.ev.task ?? "")}>
      <span class={"slim-ic st " + state} role={state === "update" ? "img" : undefined} aria-label={state === "update" ? "Progress update" : undefined}>
        <Icon name={PROGRESS_ICON[state] ?? "st-working"} />
      </span>
      <div class="progress-head">
        <a href={"?chat=" + id} onClick={openChild(id)}>
          {String(p.ev.title ?? id)}
        </a>
        <Show when={state !== "update"}>
          <span class="verb">{PROGRESS_VERB[state] ?? state}</span>
        </Show>
      </div>
      <Show when={p.ev.text && p.ev.text !== state}>
        <span class="what">{p.ev.text}</span>
      </Show>
    </div>
  );
}

/** The parent changed this agent's course: the old brief and the new one. */
function RedirectRow(p: RowProps) {
  const k = () => p.node + ":redirect:" + p.ev.seq;
  const open = () => keptFlag(k());
  const setOpen = (v: boolean) => setKeptFlag(k(), v);
  return (
    <div class={"row xcard redirect-card"} data-seq={p.ev.seq}>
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
  const m = createMemo(() => /^\[from ([^\]]+)\] ([\s\S]*)$/.exec(p.ev.text ?? ""));
  const text = () => m()?.[2] ?? p.ev.text ?? "";
  return (
    <div class="row user" classList={{ "from-parent": !!m() }} data-seq={p.ev.seq}>
      <Show when={m()}>{(match) => <span class="from">{`from ${match()[1]}`}</span>}</Show>
      <Show when={text().includes("](") || (text().includes("|") && text().includes("\n"))} fallback={text()}>
        <div innerHTML={userHtml(text())} />
      </Show>
    </div>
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
  const k = () => p.node + ":child:" + p.ev.seq;
  const open = () => keptFlag(k());
  const setOpen = (v: boolean) => setKeptFlag(k(), v);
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
// The card itself has no open state (its body clamps and expands in ReportBody). It used to
// add an " open" class from a bare open(), which is window.open(): every render of a report
// card opened a blank browser tab.
function ReportCard(p: RowProps) {
  const id = String(p.ev.child);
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
    <div class={"row xcard report-card" + (ok() ? "" : " failed")} data-seq={p.ev.seq} data-child={id}>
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
        <DoneArchive child={id} />
        <Show when={tree.nodes[id]}>
          <a class="btn small open" href={"?chat=" + id} onClick={openChild(id)}>
            Open <Icon name="open" />
          </a>
        </Show>
      </div>
      <ReportBody text={withScreenshots(String(p.ev.text ?? ""), p.ev.screenshots)} keep={p.node + ":report:" + p.ev.seq} />
    </div>
  );
}
/** A turn the console's restart cut off. Resume (while the agent is still ended) continues
 * its session with a note saying where it stopped. */
function RestartedRow(p: RowProps) {
  const k = () => p.node + ":restarted:" + p.ev.seq;
  const sent = () => keptFlag(k());
  const setSent = (v: boolean) => setKeptFlag(k(), v);
  const resume = () => {
    setSent(true);
    send({ op: "send", node: p.node, text: "The console restarted during your last turn and cut it off. Carry on from where you stopped." });
  };
  return (
    <div class="row status restarted" data-seq={p.ev.seq}>
      <span>{String(p.ev.text ?? "The console restarted during this turn")}</span>
      <Show when={!sent() && tree.nodes[p.node]?.status === "ended"}>
        <button type="button" class="btn small" onClick={resume}>
          Resume
        </button>
      </Show>
    </div>
  );
}
const Fallback: Component<RowProps> = (p) => <div class="row status" data-seq={p.ev.seq}>{p.ev.kind}</div>;

const clock = (ms: unknown) => (typeof ms === "number" ? new Date(ms).toLocaleString([], { dateStyle: "short", timeStyle: "short" }) : "");

/** A visible, quiet boundary: the working context was compacted here. Opens to the summary. */
function CompactionRow(p: RowProps) {
  const k = () => p.node + ":compact:" + p.ev.seq;
  const open = () => keptFlag(k());
  const setOpen = (v: boolean) => setKeptFlag(k(), v);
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
  if (r.kind === "tools") {
    // a call waiting on its approval or question card is shown once, in the card
    const shown = createMemo(() => r.items().filter((t) => !(t.card && t.status === "running")));
    // a run of >= 3 consecutive tool calls collapses into one summary line
    return (
      <Show when={shown().length >= 3} fallback={<For each={shown()}>{(t) => <ToolRow t={t} />}</For>}>
        <ToolGroup items={shown()} />
      </Show>
    );
  }
  if (r.kind === "stops") return <StopRow items={r.items()} />;
  const C = renderers[r.items()[0].kind] ?? Fallback;
  return <C ev={r.items()[0]} node={p.node} />;
}

// ---------- the gutter: who speaks, at x = 12px, as in Delta ----------
export type Side = "user" | "agent" | "stop";
/** Whose row this is: the user's message, the agent's turn, or the end-of-turn line. */
export const sideOf = (r: Row): Side => (r.kind === "stops" ? "stop" : r.kind === "tools" ? "agent" : r.items()[0].kind === "user" ? "user" : "agent");
const NO_AVATAR = { shape: "round", color: "#808486" };

/** The avatar in the gutter: the user's on their messages (the parent agent's on a message it
 * sent), the agent's once at the start of each turn. */
export function Gutter(p: { row?: Row; node: string }) {
  const user = () => !!p.row && sideOf(p.row) === "user";
  const parent = () => {
    if (!user()) return undefined;
    const m = /^\[from ([^\]]+)\] /.exec(p.row!.items()[0].text ?? "");
    const par = tree.nodes[p.node]?.parent;
    return m && par ? tree.nodes[par] : undefined;
  };
  const me = () => tree.nodes[p.node];
  return (
    <span class={"gutter " + (user() ? "user" : "agent")} aria-hidden="true">
      <Show when={user()} fallback={<AgentAvatar avatar={me() ? avatarOf(me()!) : NO_AVATAR} />}>
        <Show when={parent()} fallback={<UserAvatar />}>
          {(n) => <AgentAvatar avatar={avatarOf(n())} />}
        </Show>
      </Show>
    </span>
  );
}

// ---------- tool calls ----------
/** Delta's summary phrases per tool kind: [one, many]. */
const KIND_PHRASE: Record<string, [string, string]> = {
  read: ["read a file", "read # files"],
  edit: ["edited a file", "edited # files"],
  execute: ["ran a command", "ran # commands"],
  search: ["ran a search", "ran # searches"],
  web: ["searched the web", "searched the web # times"],
  fetch: ["fetched a page", "fetched # pages"],
  delegate: ["started a subagent", "started # subagents"],
};
/** "Read 2 files, ran 3 commands": what a run of tool calls did, in order of first use. */
export function toolSummary(items: { toolKind?: string }[]): string {
  const counts = new Map<string, number>();
  for (const t of items) {
    const k = t.toolKind && KIND_PHRASE[t.toolKind] ? t.toolKind : "other";
    counts.set(k, (counts.get(k) ?? 0) + 1);
  }
  const parts = [...counts].map(([k, n]) => {
    const [one, many] = KIND_PHRASE[k] ?? ["called a tool", "called # tools"];
    return n === 1 ? one : many.replace("#", String(n));
  });
  const s = parts.join(", ");
  return s.charAt(0).toUpperCase() + s.slice(1);
}

const stOf = (status: unknown) => (status === "running" ? "running…" : status === "failed" ? "failed" : status === "interrupted" ? "interrupted" : status === "stopped" ? "stopped" : "");
const lines = (s: string) => s.replace(/\n+$/, "").split("\n");
const TAIL = 12;

/** A Bash-like tool as a terminal block: the command, then its output (the last lines; the
 * rest behind "Show N more lines"). Running: accent border. Failed: error border. */
function TermRow(p: { t: Ev }) {
  const shut = () => !!openTools["x" + p.t.seq];
  const full = () => !!openTools["f" + p.t.seq];
  const cmd = () => String((p.t.input as Record<string, unknown> | null | undefined)?.command ?? p.t.title ?? p.t.name ?? "");
  const out = () => (p.t.output ? lines(String(p.t.output)) : []);
  const hidden = () => (full() ? 0 : Math.max(0, out().length - TAIL));
  const shown = () => (shut() ? "" : out().slice(hidden()).join("\n"));
  const st = () => stOf(p.t.status);
  return (
    <div class={"row tool term " + p.t.status + (shut() ? "" : " open")} data-seq={p.t.seq}>
      <div class="term-box">
        <button type="button" class="term-head" aria-expanded={!shut()} title={cmd()} onClick={() => toggleOpen("x" + p.t.seq)}>
          <span class="name" hidden>
            {p.t.name}
          </span>
          <code class="cmd">{cmd()}</code>
          <span class="chev">
            <Icon name="chevron-down" />
          </span>
          <span class="grow" />
          <span class="st">{st()}</span>
        </button>
        <Show when={!shut() && hidden() > 0}>
          <button type="button" class="more-lines" onClick={() => toggleOpen("f" + p.t.seq)}>
            {`Show ${hidden()} more line${hidden() === 1 ? "" : "s"}`}
            <Icon name="chevron" />
          </button>
        </Show>
        <Show when={!shut() && out().length}>
          <pre class="out term-out">{shown()}</pre>
        </Show>
      </div>
    </div>
  );
}

/** An edit's change as Delta's diff block: removed lines red, added lines green. */
function Diff(p: { input: Record<string, unknown> }) {
  const edits = () => {
    const i = p.input;
    const list = Array.isArray(i.edits) ? (i.edits as Record<string, unknown>[]) : [i];
    return list.map((e) => ({ old: String(e.old_string ?? ""), add: String(e.new_string ?? e.content ?? "") }));
  };
  return (
    <div class="diff">
      <For each={edits()}>
        {(e) => (
          <>
            <For each={e.old ? lines(e.old) : []}>{(l) => <div class="del">{"- " + l}</div>}</For>
            <For each={e.add ? lines(e.add) : []}>{(l) => <div class="add">{"+ " + l}</div>}</For>
          </>
        )}
      </For>
    </div>
  );
}

function ToolRow(p: { t: Ev }) {
  if (p.t.toolKind === "execute") return <TermRow t={p.t} />;
  const key = () => "t" + p.t.seq;
  const open = () => !!openTools[key()];
  const title = () => (p.t.toolKind === "read" || p.t.toolKind === "edit" ? shortPath(p.t.title) : p.t.title);
  const st = () => stOf(p.t.status);
  const input = () => (p.t.input && typeof p.t.input === "object" ? p.t.input : null);
  const isDiff = () => p.t.toolKind === "edit" && !!input() && ("old_string" in input()! || "new_string" in input()! || Array.isArray(input()!.edits));
  // The output box is hidden until the row is opened, so its text is only built then.
  const out = () =>
    (input() && Object.keys(input()!).length && !isDiff() ? "input: " + JSON.stringify(input(), null, 1).slice(0, 2000) + "\n\n" : "") + (p.t.output ?? "");
  return (
    <div
      class={"row tool " + p.t.status + (open() ? " open" : "") + (p.t.toolKind ? " k-" + p.t.toolKind : "")}
      data-seq={p.t.seq}
      onClick={(e) => {
        if ((e.target as HTMLElement).closest(".out")) return;
        toggleOpen(key());
      }}
    >
      <div class="tool-line">
        <span class="name">{p.t.name}</span>
        <span class={"t" + (p.t.toolKind === "read" || p.t.toolKind === "edit" ? " file" : "")} title={p.t.title}>
          {title()}
        </span>
        <span class="chev">
          <Icon name="chevron" />
        </span>
        <span class="st">{st()}</span>
      </div>
      <div class="out">
        <Show when={open()}>
          <Show when={isDiff()} fallback={out()}>
            <div class="diff-file">
              {shortPath(p.t.title)}
              <Icon name="chevron-down" />
            </div>
            <Diff input={input()!} />
            <Show when={p.t.output}>
              <div class="diff-note">{p.t.output}</div>
            </Show>
          </Show>
        </Show>
      </div>
    </div>
  );
}

function ToolGroup(p: { items: Ev[] }) {
  const key = () => "g" + p.items[0].seq;
  const open = () => !!openTools[key()];
  const running = () => p.items.some((t) => t.status === "running");
  const failed = () => p.items.filter((t) => t.status === "failed").length;
  return (
    <div class={"row toolgroup" + (running() ? " running" : "") + (open() ? " open" : "")} data-seq={p.items[0].seq}>
      <div class="sum" role="button" tabindex={0} aria-expanded={open()} title={`${p.items.length} tool calls`} onClick={() => toggleOpen(key())} onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), toggleOpen(key()))}>
        {toolSummary(p.items)}
        <Show when={failed()}>
          <span class="bad">{` · ${failed()} failed`}</span>
        </Show>
        <Show when={running()}>
          <span class="run">{" · running"}</span>
        </Show>
        <span class="chev">
          <Icon name="chevron" />
        </span>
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
  end_turn: "turn ended", success: "turn ended", interrupted: "interrupted", cancelled: "interrupted", stopped: "stopped",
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

/** Delta's approval block: tool and kind, the command, Allow / Always / Deny. Decided: one
 * line, "Allowed by you: bun test". A hard-deny ("always asks") card is in the danger color
 * with its reason up front, and offers only Allow once / Deny: "don't ask again" there would
 * allow every tool of its kind as a side effect. */
function ApprovalCard(p: { a: Ev; node: string }) {
  const decided = () => p.a.status !== "pending";
  const input = () => (p.a.input && typeof p.a.input === "object" ? p.a.input : {}) as Record<string, unknown>;
  const detail = () => {
    const i = input();
    return i.command ?? i.file_path ?? i.path ?? i.url ?? i.pattern ?? "";
  };
  const text = () => (detail() ? String(detail()) : JSON.stringify(input(), null, 1).slice(0, 1500));
  const byLabel = () => BY_LABEL[p.a.by ?? ""] || p.a.by || "";
  const ok = () => p.a.status === "allowed";
  const gone = () => p.a.status === "interrupted";
  const decide = (decision: string) => send({ op: "approve", node: p.node, id: p.a.id, decision });
  return (
    <Show
      when={decided()}
      fallback={
        <div class={"row card approval" + (p.a.reason ? " hard" : "")} data-seq={p.a.seq}>
          <div class="head">
            <span class="pending-dot" />
            <span class="kind">{p.a.name}</span>
            <span class="badge">{p.a.toolKind}</span>
            <Show when={p.a.reason}>
              <span class="why" title={p.a.rule ? String(p.a.rule) : undefined}>{p.a.rule ? `ask rule: ${String(p.a.rule)}` : `always asks: ${p.a.reason}`}</span>
            </Show>
          </div>
          <Show when={p.a.reason}>
            <div class="hard-why">{`Always asks: ${p.a.reason}. Only you can allow this, and only once.`}</div>
          </Show>
          <pre>{text()}</pre>
          <div class="acts">
            <button class={"btn " + (p.a.reason ? "danger-solid" : "primary")} onClick={() => decide("allow")}>
              {p.a.reason ? "Allow once" : "Allow"}
            </button>
            <Show when={!p.a.reason}>
              <button class="btn ghost" title={`Allow every ${p.a.toolKind} tool for this agent and its children, now and after restart`} onClick={() => decide("always")}>
                {`Yes, and don't ask again for ${p.a.toolKind}`}
              </button>
            </Show>
            <button class="btn ghost danger" onClick={() => decide("deny")}>
              Deny
            </button>
          </div>
        </div>
      }
    >
      <div class={"row card approval decided" + (gone() ? " interrupted" : ok() ? " ok" : " no")} data-seq={p.a.seq} title={text()}>
        <span class="outcome">
          <span class="verdict">{gone() ? "Interrupted" : ok() ? "Allowed" : "Denied"}</span>
          {gone() ? " by a console restart" : byLabel() ? " by " + byLabel() : ""}
        </span>
        <span class="detail">{text()}</span>
      </div>
    </Show>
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
  // the agent's avatar when its turn starts here (nothing of it in the rows yet)
  const startsTurn = () => {
    const rows = p.log.rows();
    const last = rows[rows.length - 1];
    return (p.log.s.live.length > 0 || working()) && (!last || sideOf(last) !== "agent");
  };
  return (
    <div id="live">
      <Show when={startsTurn()}>
        <Gutter node={p.log.id} />
      </Show>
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
        <div class="row status working">
          <span class="spin" />
          Working…
        </div>
      </Show>
    </div>
  );
}
