// The task panel next to the main chat: open tasks of the tree with their status and
// one-line update (needs-you first, highlighted), click to open the agent doing it;
// recently closed ones collapse below. The status line in the chat head toggles it.
import { createSignal, For, Show } from "solid-js";
import { workspace, current, node, openNode, send, tasks, tree } from "../store";
import { dueLabel, rootOf, since, STATUS_LABEL, statusLine, tasksOf, userTasks } from "../tasks";
import type { Task } from "../types";
import { ResizablePane } from "./ResizablePane";
import { Icon, type IconName } from "./icons";
import { railOpen, setRailOpen } from "./Profile";

const KEY = "ac.tasks";
const [panelOpen, setPanelOpenState] = createSignal(
  (() => {
    try {
      const v = localStorage.getItem(KEY);
      return v === null ? window.innerWidth >= 1100 : v === "1";
    } catch {
      return true;
    }
  })(),
);
export { panelOpen };
export function setPanelOpen(v: boolean) {
  setPanelOpenState(v);
  try {
    localStorage.setItem(KEY, v ? "1" : "0");
  } catch {}
}

// a clock for the "for 3m" labels
const [now, setNow] = createSignal(Date.now());
let timer = 0;
function useClock() {
  if (!timer) timer = window.setInterval(() => setNow(Date.now()), 15_000);
}

/** Which list the panel shows: the open chat's tree, or the user's own (Mine). */
const VIEW_KEY = "ac.tasks.view";
const [view, setViewState] = createSignal<"tree" | "mine">(
  (() => {
    try {
      return localStorage.getItem(VIEW_KEY) === "mine" ? "mine" : "tree";
    } catch {
      return "tree";
    }
  })(),
);
function setView(v: "tree" | "mine") {
  setViewState(v);
  try {
    localStorage.setItem(VIEW_KEY, v);
  } catch {}
}

/** The tasks of the open chat's tree. */
const treeTasks = () => tasksOf(tasks(), tree.nodes, rootOf(tree.nodes, current()), now());
/** The user's own list. */
const userList = () => userTasks(tasks(), now());
/** What the panel shows. */
const mine = () => (view() === "mine" ? userList() : treeTasks());
/** The panel belongs to the main bot's chat, and to any top-level chat whose tree has tasks. */
export const hasPanel = () => {
  const n = node(current());
  if (!n || n.parent) return false;
  const m = treeTasks();
  return !!n.main || m.open.length + m.closed.length > 0 || userList().open.length > 0;
};

/** The panel is on screen: open, and not stepped aside for the rail. */
const shown = () => hasPanel() && panelOpen() && !railOpen();

/** The status line in the chat head: "3 open · 1 needs you", a button that shows the panel. */
export function TaskStatus() {
  useClock();
  const text = () => statusLine(mine().open) || "no open tasks";
  const needs = () => mine().open.some((t) => t.status === "needs_you");
  // only drafts waiting for review: nothing is at work
  const review = () => mine().open.length > 0 && mine().open.every((t) => t.status === "review");
  const ico = () => (needs() ? "needs_you" : review() ? "review" : mine().open.length ? "working" : "done");
  return (
    <Show when={hasPanel()}>
      <button
        type="button"
        id="task-status"
        aria-label={"Tasks: " + text()}
        class={"chip-btn task-status" + (needs() ? " needs" : "") + (shown() ? " on" : "")}
        title="Tasks of this tree: show or hide the task panel"
        aria-pressed={shown()}
        onClick={() => {
          // the rail and the panel share the right side: the panel steps in for the rail
          if (railOpen()) {
            setRailOpen(false);
            setPanelOpen(true);
          } else setPanelOpen(!panelOpen());
        }}
      >
        <span class={"tico " + ico()}>
          <Icon name={mine().open.length ? (`st-${ico()}` as IconName) : "checklist"} />
        </span>
        <span class="task-summary">{text()}</span>
      </button>
    </Show>
  );
}

function TaskRow(p: { t: Task; closed?: boolean }) {
  const owner = () => (p.t.owner ? tree.nodes[p.t.owner] : undefined);
  const go = (e: MouseEvent) => {
    e.preventDefault();
    if (owner()) openNode(owner()!.id);
  };
  const line = () => (p.t.status === "needs_you" && p.t.needs ? p.t.needs : p.t.update);
  const due = () => (p.t.due && !p.closed ? dueLabel(p.t.due, now()) : null);
  const meta = () => {
    const who = owner()?.title ?? p.t.owner ?? "";
    const when = p.closed ? `${since(p.t.closed ?? p.t.updated, now())} ago` : `for ${since(p.t.created, now())}`;
    return [who !== p.t.title ? who : "", when].filter(Boolean).join(" · ");
  };
  return (
    <li class={"task " + p.t.status} data-task={p.t.id} data-owner={p.t.owner ?? ""}>
      <div class="task-head">
        <span class={"tico " + p.t.status} title={STATUS_LABEL[p.t.status] ?? p.t.status}>
          <Icon name={`st-${p.t.status}` as IconName} />
        </span>
        <a class="task-title" href={owner() ? "?chat=" + owner()!.id : undefined} onClick={go} title={owner() ? `Open ${owner()!.title}` : p.t.title}>
          {p.t.title}
        </a>
        <span class={"task-st " + p.t.status}>{STATUS_LABEL[p.t.status] ?? p.t.status}</span>
        <Show when={!p.closed}>
          <button
            type="button"
            class="icon-btn task-close"
            title={p.t.scope === "user" ? "Check it off (done)" : "Close this task (marks it stopped; the agent keeps running)"}
            aria-label={`Close task ${p.t.title}`}
            onClick={() => send({ op: "task_close", id: p.t.id })}
          >
            <Icon name={p.t.scope === "user" ? "check" : "x"} />
          </button>
        </Show>
      </div>
      <Show when={line()}>
        <div class="task-line" title={line()}>
          {line()}
        </div>
      </Show>
      <Show when={p.t.pr?.url}>
        <a class="task-pr" href={p.t.pr!.url!} target="_blank" rel="noopener" title={p.t.pr!.title ?? "Open the pull request"}>
          <Icon name="pr" />
          {`PR #${p.t.pr!.number ?? ""}`}
          <span class={"pr-state " + (p.t.pr!.state ?? "")}>{p.t.pr!.state ?? ""}</span>
        </a>
      </Show>
      <div class="task-meta">
        <Show when={due()}>
          <span class={"task-due" + (due()!.overdue ? " overdue" : "")}>{due()!.text}</span>
        </Show>
        {meta()}
      </div>
    </li>
  );
}

/** A to-do on the user's own list, with an optional due date. */
function AddUserTask() {
  let title!: HTMLInputElement;
  let due!: HTMLInputElement;
  const add = () => {
    const t = title.value.trim();
    if (!t) return;
    send({ op: "task_add", title: t, due: due.value || undefined });
    title.value = "";
    due.value = "";
  };
  return (
    <div class="task-add" id="task-add">
      <input ref={title} id="task-add-title" placeholder="Add a to-do" aria-label="New to-do" onKeyDown={(e) => e.key === "Enter" && add()} />
      <input ref={due} id="task-add-due" type="date" aria-label="Due date" />
      <button type="button" class="icon-btn" title="Add" aria-label="Add to-do" onClick={add}>
        <Icon name="plus" />
      </button>
    </div>
  );
}

export function TaskPanel() {
  useClock();
  const m = mine;
  return (
    <ResizablePane id="tasks" label="Tasks" hidden={!shown()}>
      <div class="tasks-head">
        <span class="tasks-title">Tasks</span>
        <span class="tasks-view" role="tablist" aria-label="Which tasks">
          <button type="button" role="tab" id="tasks-view-tree" class={"chip-btn" + (view() === "tree" ? " on" : "")} aria-selected={view() === "tree"} onClick={() => setView("tree")}>
            This tree
          </button>
          <button type="button" role="tab" id="tasks-view-mine" class={"chip-btn" + (view() === "mine" ? " on" : "")} aria-selected={view() === "mine"} onClick={() => setView("mine")}>
            Mine
          </button>
        </span>
        <span class="tasks-count">{statusLine(m().open)}</span>
        <span class="grow" />
        <button type="button" class="icon-btn" id="tasks-collapse" title="Collapse the task panel" aria-label="Collapse the task panel" onClick={() => setPanelOpen(false)}>
          <Icon name="chevron" />
        </button>
      </div>
      <div class="tasks-body">
        <Show when={view() === "mine"}>
          <Show when={workspace()} keyed>{(_workspace) => <AddUserTask />}</Show>
        </Show>
        <ul class="task-list" id="tasks-open">
          <For each={m().open} fallback={<li class="none">{view() === "mine" ? "Nothing on your list. Add a to-do above, or ask any agent to." : "No open tasks. Work the main bot delegates shows up here."}</li>}>
            {(t) => <TaskRow t={t} />}
          </For>
        </ul>
        <Show when={m().closed.length}>
          <details class="tasks-closed" id="tasks-closed">
            <summary>{`Recently closed (${m().closed.length})`}</summary>
            <ul class="task-list">
              <For each={m().closed}>{(t) => <TaskRow t={t} closed />}</For>
            </ul>
          </details>
        </Show>
      </div>
    </ResizablePane>
  );
}
