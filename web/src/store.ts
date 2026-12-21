// All app state and the websocket live here, outside the component tree.
//
// Latency design:
// - Token deltas are appended to a plain per-node buffer (string concat, no reactivity).
//   Once per animation frame the open agent's buffer is reconciled into its live store,
//   which updates exactly one text node (thinking) or the unsettled tail of the markdown
//   (text). Nothing else in the transcript is touched.
// - Transcript events append one row to a keyed store; `update` frames patch one event
//   in place by its seq. The transcript is never rebuilt per token or per event.
// - Each agent's log DOM is built once and cached (see components/Log.tsx); a tab switch
//   only moves the cached element into #log and asks the server for newer events.
import { batch, createMemo, createRoot, createSignal, type Accessor, type Setter } from "solid-js";
import { createStore, reconcile, type SetStoreFunction } from "solid-js/store";
import { appendTail } from "./standing";
import type { CleanupItem, CodexLogin, QuotaSnapshot, Fact, EngineHealth, EngineInfo, Ev, Layout, NotifySettings, Routine, RoutineRun, SearchHit, ServerMsg, Skill, Task, ThemeSettings, TreeNode, UpdateStatus, DocConfirm, DocRunState, StandingDoc, Knowledge } from "./types";
import { contrast, luminance, parseColor, themeId } from "./themes";

import { deviceWorkspace, isWorkspace, workspaceOf, type Workspace } from "./workspaces";

// Defaults belong to this browser. A temporary selection belongs only to this tab.
const DEFAULT_KEY = "ac.workspace.default";
function deviceDefault(): Workspace {
  try {
    const saved = localStorage.getItem(DEFAULT_KEY);
    if (isWorkspace(saved)) return saved;
  } catch {}
  const nav = navigator as Navigator & { userAgentData?: { mobile?: boolean } };
  return deviceWorkspace(nav.userAgent, nav.userAgentData?.mobile);
}
export const [defaultWorkspace, setDefaultWorkspace] = createSignal(deviceDefault());
const initial = new URLSearchParams(location.search).get("workspace");
export const [workspace, setWorkspace] = createSignal<Workspace>(isWorkspace(initial) ? initial : defaultWorkspace());
export function rememberWorkspace() {
  try {
    localStorage.setItem(DEFAULT_KEY, workspace());
    setDefaultWorkspace(workspace());
  } catch { toast("This browser could not save the default workspace", "error"); }
}
window.addEventListener("storage", e => {
  if (e.key === DEFAULT_KEY || e.key === null) setDefaultWorkspace(deviceDefault());
});

// ---------- tree, engines, settings ----------
const [allTree, setTree] = createStore<{ nodes: Record<string, TreeNode>; order: string[] }>({ nodes: {}, order: [] });
/** Sidebar sections and the manual agent order (host state; `layout` frames keep every tab in step). */
const [allLayout, setLayoutStore] = createStore<Layout>({ sections: [], order: [] });
// Keep the shared node cache for incoming events and deep links. Index only
// membership fields here so status and streaming changes leave these lists alone.
export const inWorkspace = (id: string) => !!allTree.nodes[id] && workspaceOf(allTree.nodes[id]) === workspace();
const order = createRoot(() => createMemo(() => allTree.order.filter(inWorkspace)));
const sections = createRoot(() => createMemo(() => allLayout.sections.filter(s => workspaceOf(s) === workspace())));
const loose = createRoot(() => createMemo(() => allLayout.order.filter(inWorkspace)));
export const tree = { get nodes() { return allTree.nodes; }, get order() { return order(); } };
export const layout: Layout = { get sections() { return sections(); }, get order() { return loose(); } };
const setLayout = (l: Layout | undefined) => {
  if (!l) return;
  batch(() => {
    setLayoutStore("unified", !!l.unified);
    setLayoutStore("sections", reconcile(l.sections, { key: "id" }));
    setLayoutStore("order", reconcile(l.order));
  });
};
export const [engines, setEngines] = createSignal<EngineInfo[]>([]);
export const [projects, setProjects] = createSignal<import("./projects").Projects>();
export const [cwd, setCwd] = createSignal("");
export const [theme, setThemeState] = createSignal<ThemeSettings>({ theme: "system", accent: null, stripe: false });
export const [accentWarn, setAccentWarn] = createSignal({ text: "", warn: false });
/** Each engine CLI's login and connectors (health.rs), checked on start and hourly. */
export const [health, setHealth] = createSignal<EngineHealth[]>([]);
/** Host-wide usage for each provider login, separate from every chat's context. */
export const [codexUsage, setCodexUsage] = createSignal<QuotaSnapshot | null>(null);
export const [antigravityUsage, setAntigravityUsage] = createSignal<QuotaSnapshot | null>(null);
export const [quotaOnline, setQuotaOnline] = createSignal(false);
/** The Codex sign-in under way (Settings > Engines > Codex). */
export const [codexLogin, setCodexLogin] = createSignal<CodexLogin>({ state: "idle" });
export const [notifySettings, setNotifySettings] = createSignal<NotifySettings>({ desktop: false, webhook: null, reports: true, needs_you: true });
/** The preset actually on <html> (data-theme), which the settings radio shows as selected.
 *  Watched rather than derived from theme(), so anything that sets the attribute is reflected. */
export const [appliedTheme, setAppliedTheme] = createSignal(themeId(document.documentElement.getAttribute("data-theme") ?? undefined));
new MutationObserver(() => setAppliedTheme(themeId(document.documentElement.getAttribute("data-theme") ?? undefined))).observe(document.documentElement, {
  attributes: true,
  attributeFilter: ["data-theme"],
});
export const [current, setCurrent] = createSignal<string | null>(null);
export const [connected, setConnected] = createSignal(false);
export const [turn, setTurn] = createStore<Record<string, boolean>>({});
export const [openTools, setOpenTools] = createStore<Record<string, boolean>>({});
export const [archivedOpen, setArchivedOpen] = createSignal(false);
/** Agents that finished a turn while another chat was open (a blue dot in the list until opened). */
export const [unread, setUnread] = createStore<Record<string, boolean>>({});
/** The name shown next to the user's avatar (per browser; Settings > General). */
const USER_KEY = "ac.userName";
export const [userName, setUserNameState] = createSignal(
  (() => {
    try {
      return localStorage.getItem(USER_KEY) || "You";
    } catch {
      return "You";
    }
  })(),
);
export function setUserName(v: string) {
  const name = v.trim() || "You";
  setUserNameState(name);
  try {
    localStorage.setItem(USER_KEY, name);
  } catch {}
}
/** History search results for the open agent's search box (null: none asked). */
export const [searchHits, setSearchHits] = createSignal<{ node: string; query: string; hits: SearchHit[] } | null>(null);
/** Routines (all agents, reconciled by id), an agent's memory file per agent, and the
 * secret of a webhook routine this browser just created (shown once). */
const [routineStore, setRoutineStore] = createStore<{ list: Routine[] }>({ list: [] });
export const routines = () => routineStore.list;
const setRoutines = (list: Routine[]) => setRoutineStore("list", reconcile(list, { key: "id" }));
export const [memory, setMemory] = createStore<Record<string, { text: string; path: string }>>({});
/** The Memory tab's facts (the last list asked for) and a counter that moves on every change. */
export const [facts, setFacts] = createSignal<{ node: string | null; query: string; list: Fact[]; total: number } | null>(null);
export const [factsVersion, setFactsVersion] = createSignal(0);
/** The learning system (the Knowledge tab): the last answer, how many proposals wait for the user, and a counter that says "fetch again". */
export const [knowledge, setKnowledge] = createSignal<Knowledge | null>(null);
export const [knowledgePending, setKnowledgePending] = createSignal(0);
export const [knowledgeVersion, setKnowledgeVersion] = createSignal(0);
export const [routineSecret, setRoutineSecret] = createSignal<{ id: string; secret: string; url: string } | null>(null);
/** A routine's whole run history, asked for when its History opens (routines carry only their last few runs). */
export const [routineRuns, setRoutineRuns] = createStore<Record<string, RoutineRun[]>>({});
/** An agent asked for with node_get, to open once it arrives. */
let openWhenFetched: string | null = null;

/** Opens an agent, fetching it first if the tree left it out (an ended routine run). */
export function openOrFetch(id: string) {
  if (tree.nodes[id]) return openNode(id);
  openWhenFetched = id;
  send({ op: "node_get", node: id });
}
/** Every task (delegations and agents' own work), for the task panel. Reconciled by id, so
 * a broadcast only touches the rows whose task changed. */
const [taskStore, setTaskStore] = createStore<{ list: Task[] }>({ list: [] });
export const tasks = createRoot(() => createMemo(() => taskStore.list.filter(t => {
  if (t.scope === "user") return workspaceOf(t) === workspace();
  const agent = (t.owner && allTree.nodes[t.owner]) || (t.creator && allTree.nodes[t.creator]);
  return agent ? workspaceOf(agent) === workspace() : workspaceOf(t) === workspace();
})));
const setTasks = (list: Task[]) => setTaskStore("list", reconcile(list, { key: "id" }));
/** Standing docs by agent id, the latest run of each action ("node/action"), and the action
 * waiting for the user's confirmation. Pushed by the server; nothing here polls. */
export const [docs, setDocs] = createStore<Record<string, StandingDoc | undefined>>({});
export const [docRuns, setDocRuns] = createStore<Record<string, DocRunState | undefined>>({});
export const [docConfirm, setDocConfirm] = createSignal<DocConfirm | null>(null);
function applyDocRun(node: string, action: string, run: DocRunState, append?: string) {
  const k = node + "/" + action;
  const prev = docRuns[k];
  let out = run.out ?? (prev && prev.started === run.started ? prev.out ?? "" : "");
  if (append) out = appendTail(out, append);
  setDocRuns(k, { ...run, out });
}
/** The skills library (reconciled by slug), and the full SKILL.md of skills opened in the
 * Skills view. */
const [skillStore, setSkillStore] = createStore<{ list: Skill[] }>({ list: [] });
export const skills = () => skillStore.list;
const setSkills = (list: Skill[]) => setSkillStore("list", reconcile(list, { key: "slug" }));
export const [skillText, setSkillText] = createStore<Record<string, { text: string; files: string[]; dir: string }>>({});
/** The slug of a skill this browser just saved (the view opens it). */
export const [savedSkill, setSavedSkill] = createSignal<string | null>(null);
/** The "Clean up finished" preview (null while it is being checked). */
export const [cleanupPreview, setCleanupPreview] = createSignal<CleanupItem[] | null>(null);
/** Settings > Updates, as the server last reported it. */
export const [updateStatus, setUpdateStatus] = createSignal<UpdateStatus | null>(null);
/** Agents with an open question card (seqs of pending "question" events per agent). */
export const [asking, setAsking] = createStore<Record<string, boolean>>({});
const openQuestions = new Map<string, Set<number>>();
function noteQuestion(node: string, e: Ev) {
  if (e.kind !== "question") return;
  let s = openQuestions.get(node);
  if (!s) openQuestions.set(node, (s = new Set()));
  if (e.status === "pending") s.add(e.seq);
  else s.delete(e.seq);
  setAsking(node, s.size > 0);
}

export const node = (id: string | null) => (id ? tree.nodes[id] : undefined);
/** The main bot's id, if there is one. */
export const mainBot = () => tree.order.find((id) => tree.nodes[id]?.main && !tree.nodes[id]?.archived);
/** Start the main bot: a top-level agent on the default engine that delegates to children. */
export function createMainBot() {
  // The server resolves the current defaults, just like an untouched New dialog.
  send({ op: "spawn", title: "Main", main: true });
}
/** In a turn: working, or waiting on the user mid-turn. */
export const inTurnOf = (x: TreeNode | undefined) => !!x && (!!turn[x.id] || x.status === "working" || x.status === "waiting");
/** The models offered for an agent: its engine's list plus its current one. */
export const modelsOf = (x: TreeNode | undefined) => {
  if (!x) return [];
  const eng = engines().find((e) => e.name === x.engine);
  if (x.engine === "antigravity") return eng?.models ?? [];
  return [...new Set([...(eng?.models ?? []), x.model])];
};
export const engineLabel = (name: string) => engines().find((e) => e.name === name)?.label ?? name;

// ---------- toasts ----------
export interface Toast { id: number; text: string; level: string }
export const [toasts, setToasts] = createSignal<Toast[]>([]);
let toastId = 0;
export function toast(text: string, level = "info") {
  const t = { id: ++toastId, text, level };
  setToasts((l) => [...l, t]);
  setTimeout(() => setToasts((l) => l.filter((x) => x !== t)), level === "error" ? 6000 : 3000);
}

// ---------- per-agent transcript ----------
/**
 * A transcript row: one event, a run of consecutive tool calls, or a run of stop lines.
 * Events are plain immutable objects (no store proxies: building 400 rows must not
 * create a signal per field). A row's `items` signal changes only when the run grows
 * or one of its events is replaced by an `update`.
 */
export interface Row { key: string; kind: "single" | "tools" | "stops"; items: Accessor<Ev[]>; setItems: Setter<Ev[]>; fresh?: boolean }
export interface LiveBlock { key: string; block: "text" | "thinking"; text: string }

function newRow(e: Ev): Row {
  const [items, setItems] = createSignal([e]);
  return { key: e.kind + e.seq, kind: runKind(e.kind), items, setItems };
}

export class NodeLog {
  events: Ev[] = [];
  loaded = false;
  private where = new Map<number, Row>(); // seq -> row holding it
  rows: Accessor<Row[]>;
  private setRows: Setter<Row[]>;
  s: { live: LiveBlock[] };
  set: SetStoreFunction<{ live: LiveBlock[] }>;
  hasMore: Accessor<boolean>;
  setHasMore: Setter<boolean>;

  constructor(readonly id: string) {
    [this.rows, this.setRows] = createSignal<Row[]>([]);
    [this.s, this.set] = createStore({ live: [] as LiveBlock[] });
    [this.hasMore, this.setHasMore] = createSignal(false);
  }

  /** Replace the whole transcript (first open, or a page of earlier events). */
  reset(events: Ev[]) {
    this.events = events;
    this.loaded = true;
    this.where.clear();
    const rows: Row[] = [];
    let run: Ev[] = [];
    for (const e of events) {
      const last = rows[rows.length - 1];
      const k = runKind(e.kind);
      if (last && k !== "single" && last.kind === k) run.push(e);
      else {
        if (last) last.setItems(run);
        const r = newRow(e);
        rows.push(r);
        run = [e];
      }
      this.where.set(e.seq, rows[rows.length - 1]);
    }
    if (rows.length) rows[rows.length - 1].setItems(run);
    this.setRows(rows);
  }

  append(e: Ev) {
    // A replayed frame may overlap with a history page fetched after reconnecting.
    const prev = this.events[this.events.length - 1];
    if (prev && prev.seq >= e.seq) return;
    this.events.push(e);
    const rows = this.rows();
    const last = rows[rows.length - 1];
    const k = runKind(e.kind);
    if (last && k !== "single" && last.kind === k) {
      last.setItems((xs) => [...xs, e]);
      this.where.set(e.seq, last);
    } else {
      // arrived live (not part of a page): the view eases it in
      const r = newRow(e);
      r.fresh = true;
      this.setRows([...rows, r]);
      this.where.set(e.seq, r);
    }
  }

  /** Replace one event (tool status/output, approval decision); only its row re-renders. */
  patch(e: Ev) {
    const i = this.events.findIndex((x) => x.seq === e.seq);
    if (i >= 0) this.events[i] = e;
    const row = this.where.get(e.seq);
    if (row) row.setItems((xs) => xs.map((x) => (x.seq === e.seq ? e : x)));
  }
}
const runKind = (kind: string): Row["kind"] => (kind === "tool_call" ? "tools" : kind === "stop" ? "stops" : "single");

export const logs = new Map<string, NodeLog>();
export function logFor(id: string): NodeLog {
  let l = logs.get(id);
  if (!l) logs.set(id, (l = new NodeLog(id)));
  return l;
}

// Streaming blocks per agent (index:block -> text), kept for every agent like the
// vanilla app so a tab opened mid-stream shows what has arrived so far.
const liveBuf = new Map<string, Map<string, { block: "text" | "thinking"; text: string }>>();

function syncLive(id: string | null) {
  if (!id) return;
  const log = logs.get(id);
  if (!log) return;
  const m = liveBuf.get(id);
  const blocks = m
    ? [...m.entries()]
        .sort((a, b) => a[0].localeCompare(b[0], undefined, { numeric: true }))
        .map(([key, v]) => ({ key, block: v.block, text: v.text }))
    : [];
  log.set("live", reconcile(blocks, { key: "key" }));
}

// ---------- scroll hooks (set by the log view) ----------
export const scroll = {
  atBottom: () => true,
  toBottom: () => {},
  top: () => 0,
  setTop: (_y: number) => {},
  /** Scroll the event with this seq (or the row holding it) into view and flash it. */
  toSeq: (_seq: number) => {},
};

// ---------- history search: jump to a hit ----------
let pendingJump: { node: string; seq: number } | null = null;
/** Show event `seq` of the open agent: scroll to it, loading back to it first if needed. */
export function jumpTo(node: string, seq: number) {
  const log = logFor(node);
  const first = log.events[0]?.seq;
  if (node === current() && log.loaded && first !== undefined && first <= seq) {
    scroll.toSeq(seq);
    return;
  }
  if (node !== current()) openNode(node, true);
  pendingJump = { node, seq };
  // A page reaching back from what is shown to the hit (contiguous, so the log stays one piece).
  if (first !== undefined) send({ op: "open", node, before: first, from: Math.max(1, seq - 5) });
}
export function searchHistory(node: string, query: string) {
  if (!query.trim()) return setSearchHits(null);
  send({ op: "history_search", node, query });
}
/** Bumped when every cached log is dropped (resync), so the open view is rebuilt. */
export const [logsGen, setLogsGen] = createSignal(0);

// ---------- websocket ----------
// Reconnects with backoff; `attach` tells the host the last broadcast sequence this
// page saw, and the host replays what was missed, so a web server restart in the
// middle of a stream loses nothing.
let ws: WebSocket | null = null;
let retry = 100;
export const upgrading = () => updateStatus()?.status === "applying" || !!updateStatus()?.recovering;
let reloadAfterUpgrade = false;
let seq = 0; // last host broadcast sequence seen (replayed on reconnect)
export function connect() {
  const sock = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/ws");
  ws = sock;
  sock.onopen = () => {
    setConnected(true);
    retry = 100;
    if (upgrading()) {
      reloadAfterUpgrade = true;
      seq = 0;
    }
    sock.send(JSON.stringify({ op: "attach", since: seq }));
  };
  sock.onclose = () => {
    setQuotaOnline(false);
    setConnected(false);
    setTimeout(connect, retry);
    retry = Math.min(retry * 2, 5000);
  };
  sock.onmessage = (m) => {
    let msg: ServerMsg;
    try {
      msg = JSON.parse(m.data);
    } catch {
      return;
    }
    onMessage(msg);
  };
}

// An edit pulls text back into a draft only after this tab wins the removal.
let editSeq = 0;
const edits = new Map<string, (ok: boolean) => void>();
export function removeForEdit(op: Record<string, unknown>, done: (ok: boolean) => void) {
  const tag = "edit-" + ++editSeq;
  const timeout = setTimeout(() => {
    toast("Could not confirm the edit. Check the queue and history.", "error");
    edits.get(tag)?.(false);
  }, 15000);
  edits.set(tag, ok => {
    clearTimeout(timeout);
    edits.delete(tag);
    done(ok);
  });
  send({ ...op, request_id: tag });
}

export function send(op: Record<string, unknown>) {
  if (op.op === "spawn") {
    pendingOpen = { workspace: workspace(), tag: "spawn-" + ++spawnSeq };
    op = { ...op, workspace: workspace(), request_id: pendingOpen.tag };
  } else if (op.op === "task_add" || op.op === "section_create" || op.op === "end_idle") {
    op = { ...op, workspace: workspace() };
  }
  if (ws && ws.readyState === 1) ws.send(JSON.stringify(op));
  else toast("not connected", "error");
}

// Stream frames (delta/event/update) are applied once per animation frame, in arrival
// order. Any other message first drains the queue so ordering is never broken.
let queue: ServerMsg[] = [];
let raf = 0;
function onMessage(msg: ServerMsg) {
  if (typeof msg.s === "number" && msg.s > seq) seq = msg.s;
  if (msg.type === "delta" || msg.type === "event" || msg.type === "update") {
    queue.push(msg);
    if (!raf) raf = requestAnimationFrame(drain);
    return;
  }
  drain();
  applyNow(msg);
}

function drain() {
  if (raf) cancelAnimationFrame(raf);
  raf = 0;
  if (!queue.length) return;
  const q = queue;
  queue = [];
  const cur = current();
  let mine = false;
  for (const m of q) if ((m as { node: string }).node === cur) mine = true;
  const keep = mine && scroll.atBottom();
  batch(() => {
    for (const m of q) applyStream(m);
    if (mine) syncLive(cur);
  });
  if (keep) scroll.toBottom();
}

function applyStream(msg: ServerMsg) {
  switch (msg.type) {
    case "delta": {
      let live = liveBuf.get(msg.node);
      if (!live) liveBuf.set(msg.node, (live = new Map()));
      const key = msg.index + ":" + msg.block;
      const cur = live.get(key);
      if (cur) cur.text += msg.text;
      else live.set(key, { block: msg.block, text: msg.text });
      break;
    }
    case "event": {
      noteQuestion(msg.node, msg.event);
      const log = logs.get(msg.node);
      if (log?.loaded) log.append(msg.event);
      if (msg.event.kind === "text" || msg.event.kind === "thinking") {
        const live = liveBuf.get(msg.node);
        if (live) for (const [k, v] of live) if (v.block === msg.event.kind) live.delete(k);
      }
      break;
    }
    case "update":
      noteQuestion(msg.node, msg.event);
      logs.get(msg.node)?.patch(msg.event);
      break;
  }
}

function applyNow(msg: ServerMsg) {
  switch (msg.type) {
    case "ok":
    case "error":
      edits.get(msg.request_id)?.(msg.type === "ok");
      break;
    case "created":
      if (msg.kind === "agent" && pendingOpen && pendingOpen.tag === msg.request_id) {
        pendingOpen.id = msg.id;
        openNewestIfPending();
      }
      break;
    case "resync":
      // The engine host restarted or the replay gap was too large: rebuild from scratch.
      batch(() => {
        logs.clear();
        liveBuf.clear();
        setTurn(reconcile({}));
        setLogsGen((g) => g + 1);
      });
      seq = 0;
      if (current()) openNode(current()!, true);
      break;
    case "antigravity_usage":
      setAntigravityUsage(msg.usage);
      setQuotaOnline(true);
      break;
    case "codex_usage":
      setCodexUsage(msg.usage);
      setQuotaOnline(true);
      break;
    case "host_down":
      setQuotaOnline(false);
      toast("engine host disconnected; reconnecting", "error");
      break;
    case "reload":
      hotReload(msg.files || []);
      break;
    case "routines":
      setRoutines(msg.routines);
      break;
    case "health":
      setHealth(msg.engines);
      break;
    case "codex_login":
      setCodexLogin(msg.login);
      break;
    case "layout":
      setLayout(msg.layout);
      setKnowledgeVersion(v => v + 1);
      break;
    case "doc":
      setDocs(msg.node, reconcile(msg.doc));
      break;
    case "doc_run":
      applyDocRun(msg.node, msg.action, msg.run, msg.append);
      break;
    case "doc_confirm":
      setDocConfirm({ node: msg.node, action: msg.action, label: msg.label, command: msg.command, cwd: msg.cwd, by: msg.by, reason: msg.reason, changed: msg.changed });
      break;
    case "tasks":
      setTasks(msg.tasks);
      break;
    case "skills":
      setSkills(msg.skills);
      break;
    case "cleanup_preview":
      setCleanupPreview(msg.items);
      break;
    case "update_status": {
      const { type: _t, s: _s, ...st } = msg;
      setUpdateStatus(st as UpdateStatus);
      if (reloadAfterUpgrade && !upgrading()) {
        reloadAfterUpgrade = false;
        void hotReload(["app.js"]);
      }
      break;
    }
    case "skill":
      setSkillText(msg.slug, { text: msg.text, files: msg.files, dir: msg.dir });
      break;
    case "skill_saved":
      setSavedSkill(msg.slug);
      break;
    case "memory":
      setMemory(msg.node, { text: msg.text, path: msg.path });
      break;
    case "facts":
      setFacts({ node: msg.node, query: msg.query, list: msg.facts, total: msg.total });
      break;
    case "facts_changed":
      setFactsVersion(msg.version);
      break;
    case "knowledge":
      setKnowledge(msg);
      setKnowledgePending(msg.pending);
      break;
    case "knowledge_changed":
      setKnowledgePending(msg.pending);
      setKnowledgeVersion(v => v + 1);
      break;
    case "routine_runs":
      setRoutineRuns(msg.id, reconcile(msg.runs));
      break;
    case "routine_secret":
      setRoutineSecret({ id: msg.id, secret: msg.secret, url: msg.url });
      break;
    case "history_hits":
      setSearchHits({ node: msg.node, query: msg.query, hits: msg.hits });
      break;
    case "hello":
      if (msg.upgrade) {
        if (updateStatus()?.current.commit && updateStatus()?.current.commit !== msg.upgrade.current.commit) reloadAfterUpgrade = true;
        setUpdateStatus(msg.upgrade);
        if (reloadAfterUpgrade && !upgrading()) {
          reloadAfterUpgrade = false;
          void hotReload(["app.js"]);
        }
      }
      batch(() => {
        setRoutines(msg.routines ?? []);
        setTasks(msg.tasks ?? []);
        setDocs(reconcile(msg.docs ?? {}));
        for (const r of msg.doc_runs ?? []) applyDocRun(r.node, r.action, r.run);
        setSkills(msg.skills ?? []);
        setTreeFrom(msg.tree);
        setLayout(msg.layout);
        setEngines(msg.engines);
        setCwd(msg.cwd);
        setProjects(msg.projects);
        if (msg.notify) setNotifySettings(msg.notify);
        setHealth(msg.health ?? []);
        setCodexUsage(msg.codex_usage ?? null);
        setAntigravityUsage(msg.antigravity_usage ?? null);
        setQuotaOnline(true);
        setCodexLogin(msg.codex_login ?? { state: "idle" });
      });
      applyTheme(msg.theme);
      if (!current()) {
        const want = new URLSearchParams(location.search).get("chat");
        if (want && tree.nodes[want]) openNode(want);
        else openWorkspaceChat();
      } else if (inWorkspace(current()!)) openNode(current()!, true);
      else openWorkspaceChat();
      break;
    case "tree":
      if (msg.last_agent) setThemeState((t) => ({ ...t, last_agent: msg.last_agent }));
      setTreeFrom(msg.tree);
      if (current() && !inWorkspace(current()!)) openWorkspaceChat();
      openNewestIfPending();
      break;
    case "node": {
      const n = msg.node;
      batch(() => {
        if (!tree.nodes[n.id]) {
          setTree("nodes", n.id, n);
          setTree("order", allTree.order.length, n.id);
        } else setTree("nodes", n.id, reconcile(n));
      });
      if (openWhenFetched === n.id) {
        openWhenFetched = null;
        openNode(n.id);
      }
      break;
    }
    case "removed":
      batch(() => {
        logs.delete(msg.node);
        setTree("order", (o) => o.filter((x) => x !== msg.node));
        setTree("nodes", msg.node, undefined!);
      });
      if (msg.node === current()) showEmpty();
      break;
    case "history": {
      const log = logFor(msg.node);
      const isCur = msg.node === current();
      // Stay pinned to the bottom unless the reader scrolled up (reconnects re-render too).
      const keep = isCur && (scroll.atBottom() || (!msg.before && !log.events.length));
      const top = isCur ? scroll.top() : 0;
      batch(() => {
        for (const e of msg.events) noteQuestion(msg.node, e);
        if (msg.before) {
          log.reset([...msg.events, ...log.events]);
          log.setHasMore(msg.hasMore);
        } else if (msg.after !== undefined && log.loaded && log.events.length) {
          // Only events newer than what the tab already had (instant switch from cache).
          const last = log.events[log.events.length - 1].seq;
          for (const e of msg.events) if (e.seq > last) log.append(e);
        } else {
          log.reset(msg.events);
          log.setHasMore(msg.hasMore);
        }
        if (isCur) syncLive(msg.node);
      });
      if (isCur) {
        if (keep) scroll.toBottom();
        // an earlier page goes in above: the virtualized log keeps the rows in view where they
        // were (anchorTo "end"), so the old scrollTop is not put back
        else if (!msg.before) scroll.setTop(top);
        notePerf(msg.node, "tab_switch");
        if (restoreScroll && restoreScroll.chat === msg.node) {
          if (!restoreScroll.atBottom) scroll.setTop(restoreScroll.scrollTop);
          restoreScroll = null;
        }
        const j = pendingJump;
        if (j && j.node === msg.node && (msg.events[0]?.seq ?? Infinity) <= j.seq + 5) {
          pendingJump = null;
          requestAnimationFrame(() => scroll.toSeq(j.seq));
        } else if (j && j.node === msg.node && !msg.before && !msg.after) {
          // the first page of a tab opened for a jump: now reach back to the hit
          pendingJump = null;
          jumpTo(j.node, j.seq);
        }
      }
      break;
    }
    case "turn": {
      const keep = msg.node === current() && scroll.atBottom();
      batch(() => {
        setTurn(msg.node, msg.state === "start");
        if (msg.state !== "start" && msg.node !== current()) setUnread(msg.node, true);
        if (msg.state !== "start") liveBuf.delete(msg.node);
        if (msg.node === current()) syncLive(msg.node);
      });
      if (keep) scroll.toBottom();
      break;
    }
    case "toast":
      toast(msg.text, msg.level);
      break;
  }
}

function setTreeFrom(list: TreeNode[]) {
  const nodes: Record<string, TreeNode> = {};
  // ended routine runs are left out of the tree the server sends (fetched one by one with
  // node_get): keep those this tab fetched; a deleted one comes as "removed"
  const kept = allTree.order.map((id) => tree.nodes[id]).filter((n) => n && n.routine && n.archived && !list.some((x) => x.id === n.id));
  list = [...list, ...kept];
  for (const n of list) nodes[n.id] = n;
  batch(() => {
    setTree("nodes", reconcile(nodes));
    setTree("order", reconcile(list.map((n) => n.id)));
  });
}

// ---------- opening an agent ----------
export const view = {
  /** Set by the composer: focus the message box, read and restore its draft. */
  focusInput: () => {},
  getDraft: () => "",
  setDraft: (_text: string) => {},
};

// ---------- hot reload of the frontend (no server restart) ----------
// CSS swaps in place. For JS/HTML the new app.js is fetched and parsed first, so the
// page never reloads into a file that fails to parse; draft, scroll and the open tab
// survive the reload.
let restoreScroll: { chat: string | null; scrollTop: number; atBottom: boolean } | null = null;

async function hotReload(files: string[]) {
  const css = files.filter((f) => f.endsWith(".css"));
  const rest = files.filter((f) => !f.endsWith(".css"));
  for (const f of css) {
    const link = [...document.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"]')].find((l) => new URL(l.href).pathname === "/" + f);
    if (link) link.href = "/" + f + "?v=" + Date.now();
  }
  if (!rest.length) return;
  try {
    const src = await (await fetch("/app.js?v=" + Date.now(), { cache: "no-store" })).text();
    new Function(src); // throws on a parse error: keep the running page
  } catch {
    toast("app.js does not parse yet; waiting for the next save", "error");
    return;
  }
  try {
    sessionStorage.setItem("ac.reload", JSON.stringify({ draft: view.getDraft(), scrollTop: scroll.top(), atBottom: scroll.atBottom(), chat: current() }));
  } catch {}
  location.reload();
}

export function restoreAfterReload() {
  let saved: { draft?: string; scrollTop: number; atBottom: boolean; chat: string | null } | null = null;
  try {
    saved = JSON.parse(sessionStorage.getItem("ac.reload") || "null");
    sessionStorage.removeItem("ac.reload");
  } catch {}
  if (!saved) return;
  if (saved.draft) view.setDraft(saved.draft);
  restoreScroll = saved;
}

const lastChat = new Map<Workspace, string>();
function openWorkspaceChat() {
  const last = lastChat.get(workspace());
  const id = last && inWorkspace(last) && !tree.nodes[last]?.archived ? last
    : mainBot() ?? tree.order.find(id => !tree.nodes[id]?.archived && !tree.nodes[id]?.parent);
  if (id) openNode(id, true);
  else showEmpty();
}
export function switchWorkspace(next: Workspace) {
  if (!isWorkspace(next) || next === workspace()) return;
  pendingOpen = null;
  openWhenFetched = null;
  batch(() => {
    setWorkspace(next);
    setArchivedOpen(false);
    openWorkspaceChat();
  });
}

export function showEmpty() {
  setCurrent(null);
  history.replaceState(null, "", location.pathname + "?workspace=" + workspace());
}

// Tab switch timing: from the click to the frame after the log is rendered.
const perfOpen = new Map<string, { t0: number; cached: boolean }>();
function notePerf(id: string, name: string) {
  const p = perfOpen.get(id);
  if (!p) return;
  perfOpen.delete(id);
  requestAnimationFrame(() => send({ op: "perf", name: p.cached ? name + "_cached" : name, ms: performance.now() - p.t0 }));
}

export function openNode(id: string, keep?: boolean) {
  if (!tree.nodes[id]) return showEmpty();
  const target = workspaceOf(tree.nodes[id]);
  if (target !== workspace()) setWorkspace(target);
  lastChat.set(target, id);
  if (unread[id]) setUnread(id, false);
  const t0 = performance.now();
  const url = new URL(location.href);
  url.searchParams.delete("workspace");
  url.searchParams.set("chat", id);
  history.replaceState(null, "", url);
  const log = logFor(id);
  if (log.loaded) {
    // Instant switch: show what the tab already has, then ask only for newer events.
    syncLive(id);
    setCurrent(id);
    scroll.toBottom();
    perfOpen.set(id, { t0, cached: true });
    notePerf(id, "tab_switch");
    send({ op: "open", node: id, after: log.events.length ? log.events[log.events.length - 1].seq : 0 });
  } else {
    setCurrent(id);
    perfOpen.set(id, { t0, cached: false });
    send({ op: "open", node: id });
  }
  if (!keep) setTimeout(() => view.focusInput(), 0);
}

let spawnSeq = 0;
let pendingOpen: { workspace: Workspace; tag: string; id?: string } | null = null;
function openNewestIfPending() {
  if (!pendingOpen || pendingOpen.workspace !== workspace()) return;
  // The Rust host acknowledges only the requesting tab. Legacy hosts have no acknowledgement.
  let id = pendingOpen.id;
  if (!id && !allLayout.unified) {
    id = tree.order.filter(k => !tree.nodes[k]?.readonly && tree.nodes[k]!.created > Date.now() - 5000)
      .sort((a,b) => tree.nodes[b]!.created - tree.nodes[a]!.created)[0];
  }
  if (!id || !inWorkspace(id)) return;
  pendingOpen = null;
  openNode(id);
}

// ---------- theme ----------
export function applyTheme(t: Partial<ThemeSettings>) {
  const s = { ...theme(), ...t };
  setThemeState(s);
  const id = themeId(s.theme);
  const html = document.documentElement;
  html.setAttribute("data-theme", id);
  html.classList.toggle("stripe", !!s.stripe);
  if (s.accent) html.style.setProperty("--accent", s.accent);
  else html.style.removeProperty("--accent");
  try {
    localStorage.setItem("ac.theme", id);
    if (s.accent) localStorage.setItem("ac.accent", s.accent);
    else localStorage.removeItem("ac.accent");
  } catch {}
  // text on the accent picks black or white, whichever contrasts more (black from L > 0.179)
  const cs = getComputedStyle(html);
  const rgb = parseColor(cs.getPropertyValue("--accent").trim());
  if (rgb) {
    document.body.style.setProperty("--accent-fg", luminance(rgb) > 0.179 ? "#000" : "#fff");
    const bgRgb = parseColor(cs.getPropertyValue("--bg").trim());
    if (bgRgb) {
      const ratio = contrast(rgb, bgRgb);
      setAccentWarn({
        warn: ratio < 3,
        text: s.accent ? `Accent on background: ${ratio.toFixed(2)}:1${ratio < 3 ? " (below AA for UI, 3:1)" : ""}` : "",
      });
    }
  }
}

export function setTheme(partial: Partial<ThemeSettings>) {
  applyTheme(partial);
  send({ op: "theme", settings: partial });
}
