import type { Workspace } from "./workspaces";
// Wire types. Mirror src/protocol.rs and the messages built in src/agents.rs.

export interface Usage {
  context: number;
  window: number;
  input?: number;
  output?: number;
  cost?: number;
  turns?: number;
}

export interface TreeNode { workspace?: Workspace;
  id: string;
  parent: string | null;
  title: string;
  engine: string;
  model: string;
  effort: string;
  perm_mode: "auto" | "ask" | string;
  allow_always?: string[];
  /** "Ask before" rules: matching requests always get a card (children follow them too). */
  ask_rules?: string[];
  session_id?: string | null;
  status: string;
  archived?: boolean;
  readonly?: boolean;
  cwd: string;
  created: number;
  updated?: number;
  usage?: Usage;
  queue?: string[];
  queue_revision?: string;
  queue_solo?: number;
  origin?: string;
  /** The project folder this agent's git worktree was made from (absent: it owns its folder). */
  project?: string;
  /** The git branch checked out in the agent's folder. */
  branch?: string;
  /** The console gave it its folder (false for agents from before worktrees). */
  own_folder?: boolean;
  /** Who the agent is and its avatar. Every agent has one (older servers: absent). */
  profile?: Profile | null;
  /** The main bot: the default chat, which delegates work to children. At most one. */
  main?: boolean;
  /** Codex only: this chat's own permission choice (children follow it); absent: an ancestor's, else the console default. */
  codex_perms?: "bypass" | "console" | null;
  /** Started by its parent's `delegate`: each finished turn is reported to the parent. */
  delegated?: boolean;
  /** A routine run's short-lived child: the run id. */
  routine?: string;
  /** Archived as finished with its worktree removed (re-added on restore). */
  parked?: string;
  /** Child reports and notes waiting to go to this agent with its next turn. */
  inbox?: { kind: string; child: string; text: string; wake: boolean }[];
}

export interface Avatar {
  shape: string;
  color: string;
}
export interface Profile {
  persona: string;
  instructions: string;
  rules: string[];
  avatar: Avatar;
}
/** One run of a routine (src/routines.rs). */
export interface RoutineRun {
  id: string;
  at: number;
  /** schedule, once, webhook, manual, catch-up */
  how: string;
  /** running, reported, quiet, failed, skipped, sent */
  outcome: string;
  summary: string;
  child?: string;
  task?: string;
  ended?: number;
}
export type RoutineTrigger =
  | { kind: "cron"; cron: string; tz: string; flexible: number }
  | { kind: "once"; at: number; tz: string }
  | { kind: "webhook" }
  | { kind: "poll"; command: string; every: number; backfill?: boolean }
  | { kind: "watch"; source: "http" | "command"; url?: string; pointer?: string; command?: string; cwd?: string; every: number; on: "change" | "increase" }
  | { kind: "message"; node: string; pattern: string; from: "user" | "agent" | "any" };
/** A saved prompt plus a trigger, owned by an agent; runs report into its chat. */
export interface Routine {
  id: string;
  name: string;
  owner: string;
  prompt: string;
  trigger: RoutineTrigger;
  enabled: boolean;
  expires?: number | null;
  mode: "child" | "direct" | string;
  quiet: boolean;
  model?: string | null;
  project?: string | null;
  last_run?: number | null;
  next_run?: number | null;
  runs: RoutineRun[];
  run_count: number;
  created: number;
  /** The trigger in plain words, and the next run on the routine's clock (from the server). */
  when: string;
  next_text?: string;
  /** Webhook routines: where to POST. */
  url?: string;
  /** Poll routines: event ids seen, events waiting for a run, the last poll and its error. */
  poll?: { seen: number; queued: number; polled: boolean; last_poll?: number | null; error?: string | null };
  /** Where the last run stopped (its `[cursor] ...` line), given to the next run. */
  cursor?: string | null;
  /** Watch routines: the last value seen, why the last watch failed, whether headers are stored. */
  watch_value?: string | null;
  last_error?: string | null;
  has_headers?: boolean;
  /** Minutes a run may wait on an approval card before it is stopped (unset: the default, 0: no limit). */
  card_timeout_minutes?: number | null;
  /** The running run waits on a card in `node` (the routine needs you); it is stopped at `stops_at`. */
  waiting?: { node: string; what: string; since: number; since_text: string; stops_at?: number | null };
}

/** A unit of work: every delegation is one (its status follows the child), and agents can
 * make them for their own work. Mirrors src/tasks.rs. */
export interface Task { workspace?: Workspace;
  id: string;
  title: string;
  owner?: string | null;
  creator?: string | null;
  auto: boolean;
  status: "queued" | "working" | "needs_you" | "review" | "done" | "failed" | "stopped" | string;
  update: string;
  brief?: string;
  /** While it needs the user: what it waits on. */
  needs?: string | null;
  created: number;
  updated: number;
  closed?: number | null;
  /** The draft PR its agent opened (status "review" while it is open). */
  pr?: TaskPr | null;
  /** "user": on the user's own list (the Mine view), shared by every agent. */
  scope?: string | null;
  /** Due date, YYYY-MM-DD. */
  due?: string | null;
}

/** A typed memory fact (src/facts.rs), shared by every agent and harness. */
export interface Fact {
  id: string;
  kind: string;
  /** "user" or "agent:<id>" */
  scope: string;
  text: string;
  source: { agent: string; engine: string };
  created: number;
  updated: number;
  supersedes?: string | null;
}

export interface TaskPr {
  url?: string | null;
  number?: number | null;
  repo?: string;
  branch?: string;
  base?: string;
  title?: string;
  /** draft, ready, merged or closed */
  state?: string;
}

/** One child in the "Clean up finished" preview (src/agents/cleanup.rs). */
export interface CleanupItem {
  id: string;
  title: string;
  parent?: string | null;
  ok: boolean;
  reason: string;
  task?: string | null;
  task_status?: string | null;
  pr?: string | null;
  branch?: string | null;
  worktree?: string | null;
}

/** A build of the console (src/updater.rs). `date`: commit date, unix seconds. */
export interface Build {
  version: string;
  commit: string;
  channel: string;
  date: number;
}

/** Settings > Updates (src/agents/updates.rs). */
export interface UpdateStatus {
  current: Build;
  current_label: string;
  settings: { channel: string; auto: boolean; time: string };
  /** idle, checking, up_to_date, available, downloading, waiting, applying, error */
  status: string;
  message: string;
  available: { build: Build; label: string; changes: string[]; how: string } | null;
  last_check: number;
  target: string;
  can_apply: boolean;
  supports_restart?: boolean;
  active: number;
  held: number;
  now: boolean;
  recovering: boolean;
}

/** A skill in the shared library (src/skills.rs); `body` only when loaded. */
export interface Skill {
  slug: string;
  name: string;
  description: string;
  when_to_use?: string;
  files: string[];
  updated: number;
  bytes: number;
  uses?: { agent: string; title: string; at: number }[];
  change?: { action: string; by?: string | null; by_title?: string; why?: string; at: number } | null;
}

/** A history_search hit; the snippet marks matches with « and ». */
export interface SearchHit {
  node: string;
  seq: number;
  ts: number;
  kind: string;
  snippet: string;
  archived?: boolean;
}

export interface EngineInfo {
  name: string;
  label: string;
  models: string[];
  defaultModel: string;
  available: boolean;
  note?: string;
  /** Provider credentials in the console environment: removed from sessions, or in use. */
  warning?: string;
  /** Engine settings the console keeps (omp: providers, models; never a key itself). */
  settings?: OmpSettings;
}

/** A model provider omp reaches through the console (Settings > Engines). */
export interface OmpProvider {
  id: string;
  label: string;
  kind: "openai" | "omp";
  base_url?: string | null;
  key_env?: string | null;
  key_set: boolean;
  key_source?: "settings" | "env" | null;
  models: string[];
}

export interface OmpSettings {
  gateway_catalog?: boolean;
  default_model: string;
  models: string[];
  providers: OmpProvider[];
}

/** An engine CLI's login and connectors, from its own status commands (no secrets). */
export interface EngineHealth {
  engine: string;
  checked: number;
  logged_in?: boolean | null;
  account?: string | null;
  plan?: string | null;
  method?: string | null;
  expires?: number | null;
  connectors?: { name: string; state: string; status: string }[] | null;
  note?: string | null;
  error?: string | null;
}

/** Outbound notifications (off by default). `webhook` is masked: the server never sends the URL back. */
export interface NotifySettings {
  desktop: boolean;
  webhook?: string | null;
  reports: boolean;
  needs_you: boolean;
}

/** An engine CLI's login and connectors, from its own status commands (no secrets). */
export interface EngineHealth {
  engine: string;
  checked: number;
  logged_in?: boolean | null;
  account?: string | null;
  plan?: string | null;
  method?: string | null;
  expires?: number | null;
  connectors?: { name: string; state: string; status: string }[] | null;
  note?: string | null;
  error?: string | null;
}

/** Outbound notifications (off by default). `webhook` is masked: the server never sends the URL back. */
export interface NotifySettings {
  desktop: boolean;
  webhook?: string | null;
  reports: boolean;
  needs_you: boolean;
}

export interface QuotaWindow {
  used: number;
  minutes: number | null;
  reset: number | null;
}

export interface QuotaSnapshot {
  checkedAt: number;
  allowed: boolean | null;
  pools: { label: string; primary: QuotaWindow | null; secondary: QuotaWindow | null }[];
}

/** The Codex sign-in started from Settings > Engines (agents/codexlogin.rs). */
export interface CodexLogin {
  state: "idle" | "starting" | "waiting" | "done" | "failed" | "cancelled";
  device?: boolean;
  url?: string;
  code?: string;
  message?: string;
  finished?: number;
}

export interface AgentChoice {
  engine: string;
  model: string;
}

export interface ThemeSettings {
  theme: string;
  accent: string | null;
  stripe: boolean;
  /** "New agents" setting: used when a spawn does not name them. */
  fixed_default?: boolean;
  last_agent?: AgentChoice | null;
  default_engine?: string;
  default_model?: string;
  default_effort?: string;
  /** Archive children a while after they finish (default on, 10 minutes). */
  auto_archive?: boolean;
  archive_after_min?: number;
  /** Codex agents run with full bypass unless a chat chooses otherwise (default on). */
  codex_bypass?: boolean;
}

/** One transcript event. `kind` selects the renderer; the other fields depend on it. */
export interface Screenshot {
  id: string;
  alt: string;
  token?: string;
}

export interface Ev {
  screenshots?: Screenshot[];
  seq: number;
  kind: string;
  text?: string;
  // tool_call / approval / subagent
  id?: string;
  name?: string;
  toolKind?: string;
  title?: string;
  status?: string;
  input?: Record<string, unknown> | null;
  output?: string | null;
  /** tool_call: waiting on an open approval or question card (the card shows it) */
  card?: boolean;
  reason?: string;
  by?: string;
  // stop
  duration_ms?: number;
  cost?: number;
  [k: string]: unknown;
}

/** A sidebar project (src/sections.rs): top-level agent ids in the user's order. */
export interface Section { workspace?: Workspace; id: string; key?: string; folders?: string[]; name: string; collapsed: boolean; agents: string[] }
/** Projects in order, then the top-level agents in No project. */
export interface Layout { sections: Section[]; order: string[]; next?: number; unified?: boolean }

/** Standing doc pinned to an agent (src/standing.rs): notes, links and one-click actions. */
export interface DocLink { id: string; label: string; url: string }
export interface DocAction { id: string; label: string; command: string; cwd: string; by: string; trusted: boolean }
export interface StandingDoc { notes: string; links: DocLink[]; actions: DocAction[]; updated: number }
/** An action's latest run; `out` is the tail of its output. */
export interface DocRunState { state: "running" | "exited" | "failed" | "stopped"; started: number; ended?: number | null; code?: number | null; pid?: number | null; out?: string }
/** The server asks the user to confirm an action before it runs. */
export interface DocConfirm { node: string; action: string; label: string; command: string; cwd: string; by: string; reason: string | null; changed: boolean }

export type ServerMsg = { s?: number } & (
  | { type: "ok" | "error"; request_id: string }
  | { type: "created"; kind: string; id: string; request_id?: string }
  | { type: "hello"; projects?: import("./projects").Projects; upgrade?: UpdateStatus; tree: TreeNode[]; engines: EngineInfo[]; cwd: string; theme: ThemeSettings; routines?: Routine[]; tasks?: Task[]; skills?: Skill[]; layout?: Layout; notify?: NotifySettings; health?: EngineHealth[]; codex_login?: CodexLogin; codex_usage?: QuotaSnapshot | null; antigravity_usage?: QuotaSnapshot | null; docs?: Record<string, StandingDoc>; doc_runs?: { node: string; action: string; run: DocRunState }[] }
  | { type: "antigravity_usage"; usage: QuotaSnapshot | null }
  | { type: "codex_usage"; usage: QuotaSnapshot | null }
  | { type: "codex_login"; login: CodexLogin }
  | { type: "health"; engines: EngineHealth[] }
  | { type: "layout"; layout: Layout }
  | { type: "skills"; skills: Skill[] }
  | { type: "cleanup_preview"; items: CleanupItem[] }
  | ({ type: "update_status" } & UpdateStatus)
  | { type: "skill"; slug: string; text: string; files: string[]; dir: string }
  | { type: "skill_saved"; slug: string }
  | { type: "tasks"; tasks: Task[] }
  | { type: "doc"; node: string; doc: StandingDoc }
  | { type: "doc_run"; node: string; action: string; run: DocRunState; append?: string }
  | ({ type: "doc_confirm" } & DocConfirm)
  | { type: "routines"; routines: Routine[] }
  | { type: "health"; engines: EngineHealth[] }
  | { type: "memory"; node: string; text: string; path: string }
  | { type: "facts"; node: string | null; query: string; facts: Fact[]; total: number; kinds: string[] }
  | { type: "facts_changed"; version: number }
  | ({ type: "knowledge" } & Knowledge)
  | { type: "knowledge_changed"; version: number; pending: number }
  | { type: "history_hits"; node: string; query: string; hits: SearchHit[] }
  | { type: "routine_secret"; id: string; secret: string; url: string }
  | { type: "routine_runs"; id: string; runs: RoutineRun[] }
  | { type: "tree"; tree: TreeNode[]; last_agent?: AgentChoice | null }
  | { type: "node"; node: TreeNode }
  | { type: "removed"; node: string }
  | { type: "history"; node: string; events: Ev[]; hasMore: boolean; before?: number; after?: number }
  | { type: "event"; node: string; event: Ev }
  | { type: "update"; node: string; event: Ev }
  | { type: "delta"; node: string; block: "text" | "thinking"; text: string; index: number; t?: number }
  | { type: "turn"; node: string; state: "start" | "end" }
  | { type: "toast"; text: string; level?: string }
  | { type: "resync" }
  | { type: "host_down" }
  | { type: "reload"; files?: string[] }
  | { type: "attached" }
);

/** A change somebody proposed to a project's knowledge or a library; mirrors src/knowledge.rs. */
export interface Proposal {
  id: string;
  ts: number;
  status: "pending" | "approved" | "rejected";
  project?: string | null;
  library?: string | null;
  kind: "rule" | "doc";
  action: string;
  section: string;
  text: string;
  old?: string;
  doc?: string;
  why: string;
  evidence: string[];
  source: { agent: string; engine: string; via?: string };
  decided?: number | null;
}
export interface LibraryDoc { library: string; name: string; title: string; summary: string; bytes: number }
export interface Library { name: string; description: string; docs: LibraryDoc[]; attached: string[] }
export interface KnowledgeProject { name: string; parent?: string | null; learning: boolean; libraries: string[]; dreaming: boolean; dreamed_until: number; pending: number }
/** The Knowledge screen's data (agents/knowledgeflow.rs knowledge_json). */
export interface Knowledge {
  project: string | null;
  folder?: string | null;
  projects: KnowledgeProject[];
  libraries: Library[];
  pending: number;
  proposals: Proposal[];
  knowledge?: string | null;
  parent?: string | null;
  learning?: boolean;
  writeup?: boolean;
  attached?: string[];
  dreaming?: boolean;
  routine?: string | null;
  dreamed_until?: number;
  version: number;
  doc?: { library: string; name: string; text: string | null };
}
