# Agent Console: progress

A local web console that runs Claude Code and Grok agents as a tree of tabs, with
token-by-token streaming, approval cards, auto/ask modes, persistence and resume.
The backend is Rust (tokio + axum), built for latency; the frontend is Solid +
TypeScript (`web/`, built into `static/`). This file is the source of truth for behaviour.

## Design principles (in this order)

1. **Latency first.** One actor owns the state, no locks on the hot path, every token is
   serialized once and written to the sockets immediately, TCP_NODELAY everywhere, release
   builds for every number that is reported.
2. **Resilience and robustness.** No lost sessions and no lost events across web-server
   restarts, crashes or disconnects. The engine host outlives the web server; every
   broadcast frame carries a sequence number and is kept in a ring so a reconnecting
   client gets exactly what it missed; events reach the browser before they reach the
   disk, and the disk log is append-only; agent processes are only ever stopped on
   purpose and resume from their session ids. Each of these has a test
   (`tests/hot_reload.rs`, `tests/ws_flow.rs`, `tests/console.test.ts`), and new
   failure modes get a test before a fix.

## Websocket reconnect protocol (for any frontend, including the SolidJS port)

- Every broadcast frame from the host carries `s`, a global sequence number.
- On (re)connect the client sends `{"op":"attach","since":<last s seen, 0 if none>}` as
  its first message. The server replies with `hello` (full tree, theme, engines), then
  replays every broadcast frame after `since`, then live frames continue with no gap or
  duplicate. A client that sends anything else first, or nothing for 500 ms, is attached
  at "now".
- `{"type":"resync"}` means the replay could not cover the gap (the host restarted or the
  ring was exceeded): drop caches, keep the open tab, request history again with
  `open`. `{"type":"host_down"}` is informational. `{"type":"reload","files":[...]}`
  means frontend files changed on disk.
- Reconnect with backoff (100 ms doubling to 5 s). Finalized events carry `seq` per
  agent; drop any event whose `seq` is not greater than the last one held for that
  agent, since a replayed frame can overlap a history page fetched after reconnecting.
- Server-side guarantees behind this: live frames for a client are held until the host
  confirms the replay point, so replayed and live frames never interleave; a client's
  replay point is remembered by the web server and re-sent if its link to the host is
  re-established; and if no confirmation arrives within 3 s the gate opens anyway and
  the client is sent `resync`, so a browser can never be left waiting on held frames.

## Run it

Two processes. The **engine host** (`agent-console-host`) owns the Claude/Grok/mock child
processes, the session state and the jsonl logs, and never needs to restart for a code
change. The **web server** (`agent-console`) is stateless: it serves the frontend and the
websocket, forwards to the host over a loopback link (127.0.0.1, TCP_NODELAY, binary
frames) and can be rebuilt and restarted at any time. If no host is running, the web
server starts one detached.

**Prod**

```
cargo build --release
./target/release/agent-console      # Windows: agent-console.exe; or: bun start
```

Open **http://127.0.0.1:4810**. The web server starts the engine host on first use
(logs in `state/host.log`, address in `state/host.addr`). `agent-console --stop` (or
`bun run stop`) ends the web server and the host (every agent process); `--stop --web`
(`bun run stop --web`) stops only the web server, agents keep running. Windows keeps a running executable locked, so to rebuild
the release binaries while the console runs from `target/release`, stop the web server
first (`bun run stop --web`), build, start it again; the host keeps the sessions. The dev
loop below avoids the lock by running staged copies. 4790 stays with the existing console; 5173, 5174,
5180 to 5182, 5190 and 8090 are untouched. The Bun implementation remains as a
reference server on **:4820** (`bun run start:bun`) until it is removed.

**Dev (hot reload)**

```
bun run dev              # debug build, fastest rebuilds
bun run dev --release    # release build
```

`tools/dev.ts` builds the web server when a file under `src/` or `Cargo.toml` changes,
copies the binary aside (Windows locks running executables), stops the old web process
gracefully and starts the new one. The engine host keeps running the whole time, so
Claude and Grok sessions and in-flight streams survive. The browser reconnects with
backoff (100 ms doubling to 5 s), sends the last broadcast sequence it saw, and the host
replays what it missed from a ring buffer: a stream that was mid-token continues without
a gap. The open tab, scroll position and composer draft survive. Files under `static/`
hot-reload without any restart: CSS swaps in place; for JS/HTML the page fetches the new
`app.js`, checks that it parses, and only then reloads.

If the engine host itself is restarted (`bun run stop`, then start again), agents come
back ended and resume on the next message through `claude --resume <session id>` and
Grok's `session/resume` (or `session/load`), as before.

- `cargo test` runs the unit tests and three integration tests: the main websocket flow
  with a full restart, the MCP bot flow, and `tests/hot_reload.rs`, which kills the web
  server in the middle of a streaming turn, starts a new one on the same port, reconnects
  and asserts that every token reached the client exactly once.
- `bun test` runs the websocket end-to-end suite against the Rust release binary.
- `bun run bench [url] [turns]` prints the latency table below for either server.
- `bun run e2e` builds Linux binaries and runs the Playwright suite inside a locked-down
  Docker container (no network, read-only root, no capabilities, pid and memory limits).
  Screenshots and `metrics.json` land in `e2e/out/`. Browsers never run on the host.

Environment: `PORT` (4810), `HOST` (127.0.0.1), `STATE_DIR` (`state/`), `STATIC_DIR`,
`AGENT_CWD` (default working directory for new agents), `IDLE_MINUTES` (15; 0 disables
idle auto-end), `ENGINES` (`claude,grok,mock`), `CLAUDE_BIN`, `GROK_BIN`,
`WORKER_THREADS` (1; the single-thread runtime has the tightest tails), `RUST_LOG`,
`WATCH_STATIC` (1). Host link: `HOST_ADDR` (use a specific host), `HOST_PORT` (host
side, default 4811; 0 picks a free port), `HOST_BIN`, `HOST_IDLE_EXIT_SECS` (host exits
after that long with no web server attached; 0 = never).

No API keys are used or stored: the Claude and Grok CLIs run as child processes with
their own logins. Provider credential and endpoint variables are removed from every engine
process (sessions and summary calls), so a key or base URL exported in the launching shell
cannot switch the account, billing or endpoint. Defaults: Claude `ANTHROPIC_API_KEY`,
`ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `ANTHROPIC_BEDROCK_BASE_URL`,
`ANTHROPIC_VERTEX_BASE_URL`, `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`; Grok
`XAI_API_KEY`, `XAI_BASE_URL`, `GROK_API_KEY`, `GROK_BASE_URL`. `ENGINE_ENV_UNSET` replaces
the list (comma separated; `default` stands for the defaults, `none` removes nothing), e.g.
`ENGINE_ENV_UNSET=default,CLAUDE_CODE_OAUTH_TOKEN`. The engine info (`hello.engines[].warning`,
shown in the New dialog) says which of these are set and whether sessions use them. `POST /admin/shutdown` with header `x-console-admin: 1` stops the web
server; add `x-console-scope: all` to end every agent and the host too (scripts only; a
browser page cannot call it).

## Websocket ops for scripts

Agents, profiles, memory and routines can be set up from a script over the same websocket
the browser uses: `ws://127.0.0.1:4810/ws`. Send no `Origin` header (or the console's own);
other browser origins are refused. Every message is one JSON object with an `op`. The
server first sends `hello` (the tree, theme, engines, routines). An op that fails is
answered with a `toast` of level `error`.

**Request ids.** Any op may carry `request_id` (a string or a number). The reply echoes it:

- `spawn`: `{"type":"created","kind":"agent","id":"a7","request_id":...}` once the agent exists
  (its folder is prepared first, so this can take a moment).
- `routine_save` without `id`: `{"type":"created","kind":"routine","id":"r3","request_id":...}`;
  with `id`: `{"type":"saved","kind":"routine","id":...,"request_id":...}`. A webhook
  routine's secret arrives once, just before, as `routine_secret`.
- any other op: `{"type":"ok","request_id":...}` once it was applied.
- a failure (bad JSON, unknown op, invalid fields): `{"type":"error","request_id":...,"text":"..."}`.

Ops (fields marked `?` are optional):

| op | fields | does |
|---|---|---|
| `spawn` | `engine` (`claude`, `grok`, `mock`), `title?`, `parent?`, `model?`, `effort?` (`low`/`medium`/`high`), `mode?` (`auto`/`ask`), `cwd?`, `git_init?` (default true), `prompt?`, `profile?`, `main?` | start an agent (see "Own folder per agent" for `cwd`) |
| `send` | `node`, `text` | send a message (queued while a turn runs) |
| `send_now` | `node` | interrupt and send the queued messages now |
| `unqueue` | `node`, `index` | drop a queued message |
| `interrupt` / `end` / `resume` | `node` | stop the turn / end the process / start it again |
| `archive` / `restore` / `delete` | `node` | archive or restore a subtree; delete the console record |
| `rename` | `node`, `title` | |
| `mode` | `node`, `mode` (`auto`/`ask`) | approval mode |
| `model` | `node`, `model?`, `effort?` | |
| `cwd` | `node`, `cwd` | change the agent's working folder (an existing directory) |
| `set_main` | `node`, `main` | make (or unmake) the main bot |
| `approve` | `node`, `id`, `decision` (`allow`, `always`, `deny`), `message?` | answer an approval card |
| `answer` | `node`, `id`, `answers` (question → label, labels or text) | answer a question card |
| `profile_save` | `node`, `profile` (`persona`, `instructions`, `rules` [list], `avatar` {`shape`, `color`}) | |
| `memory_get` | `node` | answered with `memory` |
| `memory_save` | `node`, `text` | replace the agent's `memory.md` |
| `routine_save` | `id?`, `routine` (below) | create (no `id`; `routine.owner` names the owner) or change |
| `routine_toggle` | `id`, `enabled` | |
| `routine_run` | `id` | fire now |
| `routine_delete` | `id` | |
| `task_close` | `id` | close a task by hand |
| `open` | `node`, `before?`, `after?`, `from?` | a history page, answered with `history` |
| `history_search` | `node`, `query` | answered with `history_hits` |
| `compact` | `node` | compact the working context |
| `theme` | `settings` (`theme`, `accent`, `stripe`, `default_engine`, `default_model`, `default_effort`) | |
| `end_idle` | | end every idle agent |

A `routine` object: `owner` (create only), `name?`, `prompt`, one trigger (`schedule`
"0 8 * * 1-5" with `timezone?` and `flexible_minutes?`; `at` "2026-12-08 08:00"; `in_minutes`;
`webhook: true`; or a full `trigger` object), `mode?` (`child`/`direct`), `quiet?`, `model?`,
`project?`, `enabled?`, `expires?` or `expires_in_days?`. The same fields are accepted by
the MCP `routine_create` tool.

A minimal Bun script:

```ts
const ws = new WebSocket("ws://127.0.0.1:4810/ws");
const pending = new Map<string, (m: any) => void>();
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.request_id != null) pending.get(String(m.request_id))?.(m);
};
let n = 0;
const call = (op: object) =>
  new Promise<any>((ok, fail) => {
    const request_id = `r${++n}`;
    pending.set(request_id, (m) => (m.type === "error" ? fail(new Error(m.text)) : ok(m)));
    ws.send(JSON.stringify({ ...op, request_id }));
  });
await new Promise((r) => (ws.onopen = r));
const { id } = await call({ op: "spawn", engine: "claude", title: "Ops bot", cwd: "/path/to/project" });
await call({ op: "memory_save", node: id, text: "# Notes\n" });
const r = await call({ op: "routine_save", routine: { owner: id, name: "Morning", schedule: "0 8 * * 1-5", prompt: "Check CI" } });
console.log("agent", id, "routine", r.id);
ws.close();
```

Bots inside the console use the MCP tools instead (below), which return ids directly.

## Latency (release build, Windows 11, mock engine, measured from a websocket client)

Engine host + web server (the current layout; the web process can restart at any time):

| metric | p50 | p95 | max | n |
|---|---|---|---|---|
| websocket round trip (ping → pong) | 0.05 ms | 0.12 ms | 0.30 ms | 40 |
| spawn → tree frame with the new agent | 0.25 ms | 0.42 ms | 0.42 ms | 5 |
| send → first streamed token on the wire | 0.77 ms | 0.94 ms | 1.00 ms | 30 |
| wire delay per token frame (host stamp → client, clock-calibrated) | 0.21 ms | 0.78 ms | 1.42 ms | 2448 |
| open → history page (124 events; tab switch, uncached) | 0.37 ms | 0.85 ms | 1.06 ms | 30 |
| token frames per second during a long answer | 42,291 (438 frames in 10 ms) | | | |
| web server restart under a live Claude turn: old socket closed → new server answering | 53 ms | | | 1 |

The loopback hop between host and web costs about 0.2 ms per frame at p50 (the earlier
single-process build measured 0.61 ms send → first token, 0.02 ms wire delay, 0.60 ms
open → history with the same bench). In exchange a web crash or rebuild no longer touches
a session: in the Claude check a stream of 51 tokens continued through the restart with
no gap and no duplicate.

Server-side (`/metrics`): prompt written → first token from the engine p50 0.49 ms,
one engine event parse + persist + serialize + broadcast p50 0.004 ms.

Real engines, cold process start, through the console: Claude (haiku) first text in
4.8 to 5.6 s, Grok (grok-4.7, low) first text in 5.6 s; resumed Claude turns answer in
about 2 s. Warm spare processes (spec section 3) are not built yet, so these are cold
numbers.

Browser side: the tab switch is measured from the click to the next animation frame and
reported to `/metrics` as `client.tab_switch` and `client.tab_switch_cached`. Cached tabs
render immediately and fetch only newer events. Token frames are applied to the DOM once
per animation frame.

**Solid frontend vs the vanilla one** (`BENCH=1 bun run e2e`, `e2e/console.bench.ts`,
headless Chromium in the CPU-limited Docker container, same harness for both builds, a
400-event transcript seeded with the mock engine):

| measure | vanilla | Solid |
|---|---|---|
| first open of the 400-event transcript, p50 / p95 (7 fresh pages) | 31.1 / 63.5 ms | 29.8 / 41.1 ms |
| cached switch to the 400-event tab, p50 | 20.3 ms | 15.8 ms |
| cached switch to a small tab, p50 | 6.4 ms | 6.0 ms |
| streaming a long answer into the 400-event log: frames over 20 ms | 6 (+ one 58 ms long task) | 0 |
| same stream: script / layout / style time (CDP) | 193 / 310 / 110 ms | 106 / 149 / 42 ms |

Why: a delta appends to a plain buffer and is reconciled into the open agent's live block
once per frame (thinking updates one text node; text re-renders only the markdown after
the last settled blank line), an event appends one keyed row, an `update` replaces one
event, and each agent's log DOM is cached and moved into place on a tab switch instead of
rebuilt. Events are plain objects with one signal per row (an early store-proxy version
was slower than vanilla on first open: 40 vs 28 ms).

For comparison the Bun reference server measured 0.48 ms send → first token, 0.09 ms wire
delay per frame and 0.17 ms open → history with the same bench.

## What works now

- **Engines.** Claude Code over `claude -p` stream-json with stdio permission prompts
  (verified live through the Rust server: streaming, approval card answered, tool ran,
  read-only command auto-allowed, end then resume with `--resume`). Grok over ACP
  (`grok agent ... stdio`; verified live: handshake, streamed answer, tool call with
  status updates, session id). Mock engine that streams a scripted turn with tool calls,
  approvals and a subagent, for user testing and benchmarks without cost.
- **Tree of tabs.** Root agents, `+ Child` under any agent, read-only subagent nodes for
  `Task`/`Agent` tool calls, archive/restore a subtree, delete (console record only),
  rename, per-agent stripe color, status dots (idle, working, waiting, ended).
- **Chat.** Streaming text and thinking, muted tool rows that collapse into one line when
  three or more run back to back, merged stop lines, context meter (amber at 70%, red at
  90%), cost per agent, `Load earlier` paging (400 events per page), `?chat=<id>` in the
  URL, instant switch to a tab that was already open.
- **Approvals.** Per-agent `auto`/`ask` mode (⚡/🛡, inherited by children), allow list
  (read/search/think kinds, `git status|diff|log|show`, `rg`, `ls`, `cat`, `head`...),
  hard-deny list that always shows a card with the reason (`.env*`, shell config,
  `rm -rf`, `git push`, `gh pr merge`, `kill`, `printenv`, writes under `~/.grok` or
  `~/.claude`), and "Yes, and don't ask again" saved per agent in `state/tree.json`.
  A shell command counts as a write under `~/.grok`/`~/.claude` when it redirects there,
  runs a writing command (`rm`, `mv`, `cp`, `tee`, `sed -i`, `find -delete`, `Set-Content`
  ...) in a line that names them, writes after `cd` there, or runs any other program with a
  path there; reads (`cat`, `jq`, `head`, `sed -n`, `find` ...) and interpreters that only
  name saved tool results (`~/.claude/projects/*/tool-results/`, no `..`) do not ask.
  Grok still sends no permission requests (spec section 13, item 1).
- **Ask rules** ("Ask before" in the rail's Profile tab, `{op:"ask_rules",node,rules}`): per-agent
  rules for requests that always get a card, in auto mode too, so an agent can run unattended
  but ask before anything that leaves the machine as the user. A rule is a regular expression
  searched in a shell command (`\bgh\s+pr\s+(create|merge|comment|review)`), or a glob on a
  tool name: `mcp__*__create_*`, or `tool:<glob>` for any tool (`tool:WebFetch`). They are
  checked right after the hard-deny list, before "don't ask again", the allow list and the
  mode. Children and routine runs follow their ancestors' rules; the card names the rule;
  like hard-deny cards, a bot can only deny them. Removing a rule lets waiting cards through.
  `ROUTINE_CARD_TIMEOUT_MINUTES` (default 10; 0 waits for the user; a routine can set its own
  `card_timeout_minutes`) stops a routine run whose approval card has waited that long, denies
  its cards and marks the run failed, so its next fire is not skipped. A routine run's question
  is answered at once with "decide yourself".
- **Queue, never cancel.** Messages sent during a turn wait as chips (click to edit, ✕
  to remove) and go out as one prompt when the turn ends; `Send now` interrupts.
- **Lifecycle.** End, Resume, idle auto-end, 🧹 end all idle, graceful shutdown that
  closes every agent's stdin first. Nothing is spawned on startup; agents come back
  ended and resume on the next message.
- **Persistence.** `state/tree.json` plus `state/<node>.jsonl` per agent (append-only,
  patch lines for approval decisions and tool results, folded in on load). The whole
  transcript tail stays in memory, so opening a tab never reads the disk. Events are
  broadcast to the browser before they are written.
- **Themes.** System plus 17 presets, custom accent with an AA warning, per-agent tab
  stripe. Saved in `state/theme.json` and mirrored to localStorage so the first paint is
  themed.
- **Frontend.** Solid + TypeScript + Vite in `web/`; `bun run build` writes `static/`
  (committed, so `cargo run` needs no bun); `bun run dev:web` rebuilds on save and the
  server's static watcher hot-reloads the page. Event rendering is a map keyed by event
  kind (`web/src/components/rows.tsx`); markdown is a pure module (`web/src/markdown.ts`,
  output pinned by a snapshot test).
- **Own folder per agent.** An agent pointed at a project (top-level or child, UI or MCP)
  works in its own git worktree on branch `agent/<id>-<slug>` in `<repo>-worktrees/`; a
  child with no folder named works in a worktree of its parent's; no project means a fresh
  `PROJECTS_DIR/<slug>` (default the parent of AGENT_CWD). Folders the console git-inits
  get a .gitignore and `.git/info/exclude` so secrets, build output and files over 50 MB
  are never committed. A new or empty folder named explicitly is used directly and git-initialised
  unless the New dialog box "git init a new or empty folder" is off (`git_init: false` on the
  `spawn` op or MCP `spawn_agent`), which keeps it a plain folder. One live owner per folder (spawn, resume and set_cwd are refused
  otherwise); agents from before worktrees move into a worktree if their folder is taken.
  The git work runs off the actor, so other agents keep streaming during a spawn.
- **New agents default** to Sonnet at high effort; Settings > New agents changes the
  engine, model and effort (saved in `state/theme.json`).
- **Question cards.** Claude AskUserQuestion and Grok `_x.ai/ask_user_question` (both
  verified live) show as cards: options with descriptions, multi-select, "Other…" free
  text; the agent waits even in auto mode; the header says "waiting for your answer";
  interrupt/end cancel the card. MCP: `answer_question`.
- **Agents are bots.** One kind of agent: every agent, children included, has an
  animated avatar (a default picked from its id, or chosen in the New dialog), a profile
  (persona, instructions, rules; Claude: `--append-system-prompt`; other engines: in the
  working context, not in the transcript) and a notes file `state/agents/<id>/memory.md`.
  The right rail (header toggle) edits the profile and memory on every agent, and lists its
  **routines** (see "Routines" below; they replaced the old schedules and webhooks).
- **Durable history and compaction** (SPEC section 10). The jsonl is the full history and
  is never rewritten; removed agents move to `state/archived/`. At 75% of the window
  (`CONTEXT_COMPACT_PCT`) or on request, a compaction starts at the turn boundary: a model
  (haiku for Claude, the agent's model for Grok, `COMPACT_MODEL` to override; the
  deterministic extract if it fails) writes the rolling summary in the background, and the
  summary in `<id>.compactions.jsonl` plus the last 16 turns verbatim become the working
  context of a fresh engine session, behind a visible divider. At or above 90%
  (`CONTEXT_HARD_PCT`) sends wait for it; below, they go out at once. Resumed sessions get
  the working context too, once (`context_mark`). SQLite FTS5 index `state/history.sqlite`
  (rebuilt from the jsonl when missing or changed, by size, mtime and tail hash) behind the
  header search box and the MCP tools `history_search` / `history_read`; `memory_read` /
  `memory_write`; `compact`.
- **Composer.** Grows to 200px, `/` command menu (`/model`, `/effort`, `/mode`, `/end`,
  `/resume`, `/interrupt`, `/child`, `/archive`, `/theme`, `/help`), Enter sends,
  Shift+Enter for a new line, clicking the log focuses the composer.
- **Security.** The websocket rejects browser origins other than the console's own, so
  another page open in the browser cannot drive agents.

## Engine health

Settings > Engines shows, per engine CLI, whether it is signed in (account, plan, method),
when the login expires if the CLI reports it, and each MCP connector's state. Read from the
CLI's own commands (`claude auth status --json`, `claude mcp list`) 3 seconds after start
and every `HEALTH_CHECK_MINUTES` (60; 0 turns it off), or with "Check now"
(`{op:"health_check"}`). They run in an empty `state/health` folder (so only the user's own
connectors are listed) with the same environment as sessions (`ENGINE_ENV_UNSET`). Only
names and states are kept, never a connector's command, URL or a token. Results are in
`hello.health` and `{type:"health"}`. Each new problem (not signed in, a login expiring
within 3 days or expired, a connector that needs a sign-in or cannot connect) is noted once
in Settings > Engines and, when notifications are on, notified once (the noted set is saved in
`state/health/noted.json`, so a restart does not repeat it); it is notified again only if it
goes away and comes back. Nothing is ever posted into an agent's chat. The Claude CLI does not report a login
expiry today, so that warning shows only if a CLI reports one; the grok CLI reports neither
its login nor its connectors, which the panel says. Tests: `src/health.rs`,
`tests/health_flow.rs` (a stand-in `claude` CLI).

## omp engine (Oh My Pi) and model providers

`omp` ([Oh My Pi](https://github.com/can1357/oh-my-pi), 19.4) is a third real engine, next
to claude and grok. Each agent runs `omp --mode rpc` (JSON lines over stdio) with
`--approval-mode always-ask --no-extensions --no-title`, never `--yolo`. `src/engines/omp.rs`
is the driver, `src/engines/omp_config.rs` the providers and models.

**Providers.** A model is `provider/model`. Built in: `vercel`, the Vercel AI Gateway
(OpenAI-compatible, `https://ai-gateway.vercel.sh/v1`), with `vercel/anthropic/claude-sonnet-5.5`
(the default), `opus-5.5`, `haiku-5.5`, `openai/gpt-5.5` and `google/gemini-3.8-flash`; any
other model the gateway serves works as `vercel/<creator>/<model>` (add it under "Extra omp
models"). More providers go in `state/omp/settings.json` (`providers`: `{id, label, kind:
"openai", base_url, key_env?, api?, headers?, models: [{id, context_window, max_tokens}]}`, or
`kind: "omp"` with `omp_provider` for one of omp's own providers). The console writes them into
the agent's omp `models.yml` as `ac-<id>`, so they never shadow omp's built-ins; a model whose
prefix is not a console provider goes to omp unchanged. A keyless OpenAI-compatible endpoint
(LM Studio, a local proxy) is written with `auth: "none"`.

**Keys.** The gateway key comes from Settings > Engines (saved in `state/omp/keys.json`, 0600,
never sent back to the browser) or `AI_GATEWAY_API_KEY` in the console's environment
(Settings wins). Every provider key is scrubbed from omp's environment (`ENGINE_ENV_UNSET`
default for omp) and only the agent's own provider key is passed back in. Health shows
"key from Settings" / "key from AI_GATEWAY_API_KEY", or "has no provider key". A start without
a key fails with how to add one.

**Per-agent omp folder.** `state/omp/agents/<node>/agent` is the agent's `PI_CODING_AGENT_DIR`:
`models.yml`, `config.yml` (the approval policy), `mcp.json` (the console's MCP server with the
agent's node id; project MCP configs off; `mcp.startupTimeoutMs` 10 s so the console's tools are
registered before the first prompt) and omp's session files. Writes under `~/.omp` and
`state/omp/agents` are hard-denied, like `~/.claude` and `~/.grok`. Resume is
`--resume <session_id>`; a failed resume takes the usual resend-context path.

**Approvals.** omp asks over RPC (`extension_ui_request` select: Approve / Deny); the driver
matches the dialog to the tool call and the console's cards and rules answer it. omp's own
`task` subagents stay on (the console manages only its own agents and child sessions; what a
harness does inside is its business), but they run headless with omp's yolo mode, which never
reaches RPC. So the policy sets `tools.approval.<tool>: prompt` for every tool that writes or
runs (bash, edit, write, eval, task, browser, ...) and for the console's MCP tools: the main
session still gets a card, and a subagent's call is refused ("requires approval but no
interactive UI available"). Verified in `tests/omp_flow.rs`: the subagent's bash does not run.
Reads, searches and the subagent's report still work. A `task` call itself is a card in ask
mode (tool kind "other", not a console delegation).

**Tests.** `src/engines/omp.rs` (the driver against recorded RPC frames),
`src/engines/omp_config.rs`, `src/health.rs`, `tests/omp_flow.rs` (a real omp against a
scripted fake OpenAI server: a card, the console's MCP tools, a subagent refused, resume, no
key; skipped when no omp binary is found, `OMP_TEST_BIN` to point at one).

## Notifications

Optional, off by default (Settings > Notifications, `{op:"notify_save",settings}`; saved in
`state/notify.json`). When a routine reports (or fails) or an agent starts waiting on an
approval or question card (at most once per agent every 3 minutes), the console can:

- show an **OS desktop notification**: a Windows toast through PowerShell, `osascript` on
  macOS, `notify-send` on Linux. It comes from the engine host, so it works with no browser open;
- **POST JSON to a webhook**: `{"text", "content", "kind", "title", "message", "agent", "url", "ts"}`,
  where `text`/`content` hold "title: summary" plus a link that opens the agent's chat, so a
  Slack or Discord incoming webhook works as is. Sent with `curl`.

The webhook URL is often a secret: it stays in `state/notify.json` and the browser only ever
gets a masked form (`https://hooks.slack.com/•••`). "Send a test" (`{op:"notify_test"}`)
checks both channels. Routine reports and needs-you can be switched off separately. The text
reaches the notifiers as arguments or environment variables, never as part of a script.
Tests: `src/notify.rs`, `tests/notify_flow.rs` (a local webhook listener).

## Try it (mock engine)

Start an agent with engine **Mock** and send any of these words: `tools` (collapsed tool
run), `ask` (question card), `approve` (card in ask mode), `danger` (hard-deny card in
both modes), `child` (subagent), `long`, `slow` (good for Stop and the queue), `fast` (no
pacing), `error`, `writefile:<absolute path>` (asks to write that file).

## MCP: bots drive the console

`POST http://127.0.0.1:4810/mcp` (Streamable HTTP, JSON replies) exposes the same operations as the
websocket: `spawn_agent`, `send_message`, `wait_for_agent`, `get_agent`, `read_transcript`,
`list_agents`, `interrupt`, `end_agent`, `resume_agent`, `archive_agent`, `delete_agent`,
`rename_agent`, `set_mode`, `set_model`, `set_cwd`, `list_pending_approvals`, `approve`,
`answer_question`, routines (`routine_*`), and the
history tools `history_search`, `history_read`, `memory_read`, `memory_write`, `compact` (an agent
sees only itself and its descendants). Whatever an agent does shows up in the UI tree live,
because the manager actor runs it.

- **Auth:** bearer token in `state/mcp-token` (created on first start, never in the repo). Requests
  with an `Origin` header or a non-loopback `Host` are refused.
- **Claude agents started by the console** get their own `state/mcp/<id>.json` config (url, token,
  node id header) via `--mcp-config`, so `spawn_agent` creates a real, steerable child under the
  caller. The built-in `Task`/`Agent` tool is disabled for them (it cannot be steered).
- **Guard rails:** bot-spawned agents are tagged `origin: "mcp"`. There are no limits on count or depth by default;
  set `MCP_MAX_AGENTS` or `MCP_MAX_DEPTH` to opt in. Only those can be deleted over MCP; hard-deny approvals can only be denied by a
  bot, and an agent cannot answer its own approvals.
- **Connect an external Claude Code session:**
  `claude mcp add --transport http agent-console http://127.0.0.1:4810/mcp --header "Authorization: Bearer $(cat state/mcp-token)"`
- **Tests:** `cargo test` (`tests/mcp_flow.rs`, mock engine). Checked live with a real Claude agent
  spawning and reading a child. Grok is not wired yet (needs ACP `mcpServers` + a shim if it is stdio only).

## The main bot and delegation

One top-level agent can be the **main bot** (`main` on the node; set it in the New dialog,
with "Make main bot" in a row's context menu, or `{op:"set_main"}`). It is the chat a page
opens when the URL names none, it is listed first with a star, and its system prompt tells it
to stay responsive and hand anything long to children. With no project named it lives in a
home folder of its own, `state/agents/<id>/home`.

- `delegate` (MCP: brief, project, optional title/model/effort/mode) starts a Claude Code
  child, Sonnet by default (Opus only when asked), in its own git worktree of the project (a folder name under
  `PROJECTS_DIR` or an absolute path; `list_projects` lists them), briefs it with
  `[from <parent>] <brief>`, leaves a delegation card in the parent's chat and returns at once.
- When a delegated child's turn ends, its final message is recorded in the parent's chat
  (`child_report`) and queued in the parent's `inbox`; a report wakes the parent (a turn with
  no user message: the report plus "relay this"). Every finished turn reports, including one
  followed straight away by a queued message. Interrupted turns do not report. A child whose
  own children still work holds its report (a status line says so); their reports wake it and
  its next turn reports up, so results climb one level at a time.
- `message_child` (queued, or `now=true` to interrupt), `stop_child` (interrupt, `end=true`
  also ends the process) and `resume_child` steer any descendant, never anything outside the
  caller's subtree. These, `list_projects`, `memory_read`, the history tools and
  `memory_write` on one's own notes never ask for approval.
- The user can open any child or grandchild: it is a normal chat with tool calls, approvals,
  stop/resume. A message, interrupt, end or resume there is logged in the child and posts a
  `child_note` to the parent (shown now, read by the parent's engine with its next turn).
- Memory: each agent's `memory.md` (sections for profile facts and behavior rules) is in its
  system prompt; a child also gets its top-level ancestor's memory as shared, read-only
  memory. When either changes (in the rail, or by another agent) the next message to the
  agent starts with `[memory updated]` and the new text; the agent's own writes are not re-sent.
- Inboxes persist in `tree.json`; after a host restart a parent with a waiting report gets its
  turn as soon as the MCP endpoint is known.

Tests: `tests/delegate_flow.rs` (reports up two levels, step-in notes, stop/end/resume,
message now, held reports, queued turns, approvals in a child, live and shared memory) and
`e2e/main-bot.spec.ts` (default chat, child card with live status, Open, parent link,
stepping in, the report card).

## Tasks, progress and steering (milestone 2)

- **Tasks** (`src/tasks.rs`, saved in `state/tasks.json`): every `delegate` makes one (title,
  owner, creator, brief, a one-line update). Its status follows the child: `queued` while the
  worktree is made, `working` when a turn starts, `needs_you` while an approval or question
  waits, then `done` or `failed` when the report goes up, `stopped` when the turn is
  interrupted or the agent is ended, archived or deleted. A new turn reopens it. A report held
  for grandchildren keeps it working ("waiting for a5 to finish"). In-flight delegations are
  marked stopped when the console restarts. `task_create` makes a task for work an agent does
  itself (its status is set by hand), `task_update` rewrites a task's update, status or title
  (without `task`: the caller's own delegated task), `task_list` lists the caller's subtree.
  Closed tasks are dropped after a week. The user can close a task (`{op:"task_close"}`).
- **Progress notes** (`progress` events in the top-level chat): a task started, needs you,
  finished or failed. A direct child's start and finish are not repeated (its delegation and
  report cards say so). A child's own update (`task_update` with no status) posts a note at
  most every 2 minutes; the panel line always changes, and the latest update waits in the
  parent's inbox for its next turn.
- **Needs you**: when any agent in the tree waits on an approval or a question, its task goes
  to `needs_you` with what it waits on, the panel highlights it, the main chat gets a note,
  and the first time per task the main bot is woken with `[needs you] ...` to mention it in a
  line (it is told never to answer for the user).
- **`inspect_child`**: a descendant's status, a one-line summary ("working for 3m 10s;
  running Bash: bun test for 40s", "waiting for the user to approve ..."), its task, the tool
  running now, pending approvals and questions, the last N tool calls, the tail of its log,
  queued messages and its own children. No message to the child.
- **`redirect_child`**: stops the child's turn (no report; its busy children stop too),
  records a `redirect` event with the old and new brief, and sends the new brief, which starts
  its next turn. The task keeps its id and takes the new brief.
- **UI**: a task panel (`#tasks`) next to the main chat (any top-level chat whose tree has
  tasks): open tasks with needs-you first, each with status, update line and age; the title
  opens the agent; the × closes it. "Recently closed" (last 24 hours) is collapsed below. A
  status line in the chat head ("3 open · 1 needs you") shows or hides the panel. Child cards
  show their task's status and update; progress notes and redirect cards are rows in the chat.

Tests: `tests/tasks_flow.rs` (task lifecycle, inspect, throttled updates, redirect, a
grandchild's notes, needs-you with one mention, own tasks, scope, stop and close,
`tasks.json`), unit tests in `src/tasks.rs`, `tests/tasks.test.ts` (panel grouping) and
`e2e/tasks.spec.ts` (panel, highlight, open from a task, redirect card, recently closed).

## Sleek UI pass

- **Theme:** Console Dark and Console Light are the default (System follows the OS). They
  use refined neutrals and one restrained accent. Primary buttons are monochrome (text colour
  on background), and status colours appear only for status. The other 18 presets are
  unchanged. `tools/contrast.ts` checks all 20.
- **Design tokens:** spacing, radii, shadows and motion live in tokens at the top of
  `web/src/style.css`. Motion runs 150 to 180 ms. Only rows that arrive live ease in, never a
  whole log on open.
- **Header:** the avatar, title, a "Main" mark and a status pill, plus one quiet line: parent
  link · engine · model · effort · mode · folder · branch. The ⋯ menu (`#btn-agent-menu`,
  `#agent-pop`) holds the model, effort and approval controls, End/Resume, New child,
  Archive and Delete. Stop, the task status line, the context meter, search and the rail stay
  in view.
- **Cards:** child, report, redirect, approval and question cards share one family (`.xcard`
  / `.card`), with a kind icon, a status pill whose dot breathes while working, an Open
  button, and a smooth expand for the brief and the report. Progress notes and step-in notes
  are slim one-line rows with a status icon.
- **Task panel:** slim rows with status icons. A needs-you task gets an amber tint and an
  edge, and a collapse chevron hides the panel. The status line shows an icon and a count.
- **Tree rail:**
  - Cleaner 30px rows with indentation guides.
  - A hover menu (+ child, ⋯ actions) overlays the row, so hovering never reflows it.
  - The rail collapses (`#btn-side-close`, `#btn-side-open`).
  - Agent colours show only on the open row unless Settings → "Agent colours in the list"
    is on. That setting is the old `stripe` and is now off by default.
- **Composer:** a floating rounded input with a soft shadow. Send is disabled until there is
  text.
- **e2e:** an `agentMenu()` helper opens the ⋯ menu. Screenshots are dark-first
  (`colorScheme: "dark"`) and wait for animations to settle. The new shots are
  `26-agent-menu`, `32-tree-rail` and `33-light-main`.

## Sidebar sections

Top-level agents can be grouped into named sections in the sidebar (children stay with their
parent, so there are no nested sections). Create, rename, collapse, reorder and delete sections;
deleting one keeps its agents, which fall back to the ungrouped list. Move an agent by drag and
drop, the right-click "Move to section" menu or the Ctrl+K palette, or pick a section in the New
agent dialog (the `spawn` op takes an optional `section`). The layout lives in the engine host
(`layout` in `hello` and `{type:"layout"}`), so it survives restarts and reloads; Main can
organise agents through MCP tools. Tests: `e2e/sections.spec.ts`.

## Routines (milestone 3)

A routine is a saved prompt plus a trigger, owned by an agent (usually the main bot). Its
record is in `src/routines.rs`, saved in `state/routines.json`; the manager side is in
`src/agents/runs.rs`.

- **Triggers:**
  - `cron`: 5 fields, in a timezone (IANA, default America/Chicago, or "local"),
    evaluated in UTC steps so DST is handled. An optional `flexible` (minutes) adds a random
    delay per fire.
  - `once`: an absolute time.
  - `webhook`: `POST /hooks/{id}`, authenticated by `X-Routine-Secret`,
    `Authorization: Bearer <secret>`, or an HMAC-SHA256 `X-Hub-Signature-256`. The body is
    passed into the run. The secret lives in `state/webhook-secrets/<id>` and is shown once.
  - `poll` ("New events" in the UI): a command run every `every` seconds (UI: minutes) in
    the routine's folder that prints events: JSON lines or a JSON array of objects with an
    `id` (string or number), or one id per line. Each id not seen before is one run, with
    the event as its input ("New event: ..."); runs go one at a time, in order. The first
    poll only notes what is already there, unless `backfill`. Ids seen (the last 5000) and
    waiting events are kept in `routines.json`, so a restart neither repeats nor loses one.
    Works locally with no inbound network. Run now checks at once. Errors show on the
    routine. Because it runs a command without an approval card, only the user sets one up
    (Routines tab or websocket); MCP `routine_create`/`routine_update` refuse it. The
    command runs with `sh -c` (Windows: `cmd /C`); `POLL_SHELL` picks another shell:
    `pwsh`/`powershell`, or a POSIX shell such as Git Bash
    (`POLL_SHELL=C:\Program Files\Git\bin\bash.exe`) to use the same commands everywhere.
    Examples (GitHub CLI):
    - pull requests merged into main:
      `gh pr list -R owner/repo --state merged --base main --json number,title,url,author --jq '.[] | {id: "pr-\(.number)", number, title, url, author: .author.login}'`
    - every push to open pull requests by one author (the head commit is part of the id):
      `gh pr list -R owner/repo --author someone --json number,title,headRefOid,url --jq '.[] | {id: "\(.number)@\(.headRefOid)", number, title, url}'`
    - new commits on the default branch:
      `gh api repos/owner/repo/commits --jq '.[] | {id: .sha, message: .commit.message, author: .commit.author.name}'`
    - new messages in a Slack channel (a bot token in the console's environment):
      `curl -s -H "Authorization: Bearer $SLACK_BOT_TOKEN" "https://slack.com/api/conversations.history?channel=C0123456&limit=50" | jq -c '.messages[] | {id: .ts, user, text}'`
  - `message`: `{"kind":"message","node":"a1","pattern":"deploy|release","from":"user"|"agent"|"any"}`
    fires when a message matching the case-insensitive regex lands in that agent's chat: a user
    message as its turn starts, or the agent's reply when the turn ends. An `any` routine fires
    once per exchange. A routine's own prompt, its replies and anything in a routine run's chat
    never fire one, so a routine cannot set itself off. The run's prompt carries the message.
  - `watch`: `{"kind":"watch","source":"http","url","pointer","every":5,"on":"change"|"increase"}`
    or `{"kind":"watch","source":"command","command","cwd",...}`: checks a value every `every`
    minutes (at least 1; `ROUTINE_WATCH_MINUTE_MS` shortens a minute for tests), http through
    `curl` (optional request headers are stored like webhook secrets, never in `routines.json`)
    or a command's trimmed stdout (20 s timeout, killed with its process tree). The first check
    only records a baseline; a change (or a numeric increase) fires with "Before:" and "Now:" in
    the prompt. Unlike `poll`, it compares one value instead of listing events.
- **Cursor:** a run can end its final message with a line `[cursor] <value>` (the newest
  message it handled, a timestamp, a page token). The line is left out of the report, the
  value is saved on the routine (`cursor`), and the next run's system prompt says "The
  previous run's cursor: ... Start after it." So a cron routine that reads a chat channel
  through an engine's own connector (MCP), which the console itself cannot poll, still
  handles each message once. `routine_save`/`routine_update` with `cursor: null` clears it.
- **Plain words:** `describe_cron` writes "every weekday at 8:00 AM" for the UI and the tools.
- **A run** (`mode: child`, the default) is a fresh child of the owner:
  - Model: Sonnet for Claude unless the routine names one.
  - Folder: the routine's scratch folder `state/routines/<id>/work`, which is kept between
    runs so a run can leave notes for the next one. With `project` set, it is a worktree of
    that project instead.
  - Shared notes: `state/agents/<owner>/shared` is shared by every run of the owner's
    routines (a log one routine appends to and another reads). The run's system prompt names
    it, and file writes (Write/Edit tools) inside it never ask for approval, even in ask mode;
    the hard-deny rules still apply. The owner can write there without asking too.
  - Context: the owner's memory, plus a system prompt saying it is a routine run whose
    final message is a report.
- **When the run's turn ends:**
  - Its final message is recorded in the owner's chat as a `routine_report` card and also
    waits in the owner's inbox for its next turn.
  - With `quiet` and a `[quiet]` reply, nothing is posted.
  - The child is ended and archived; the tree hides it, and its card and the history open
    it. Only the last 5 run children per routine are kept.
  - A task ("Routine: name") tracks each run.
- **Other run behaviour:** `mode: direct` sends `[routine "name"] prompt` into the owner's
  own conversation instead. A fire while the previous run still works is recorded as
  skipped. Each routine keeps the last 30 runs (outcome running, reported, quiet, failed,
  skipped or sent, plus a summary).
- **Startup:** once the MCP endpoint is known, a fire missed while the console was down runs
  once as `catch-up` if it is within the flexible window (1 hour of grace for one-offs).
  Otherwise it is recorded as skipped and logged. In-flight runs from before the stop are
  marked failed.
- **Migration:** `automation.json` schedules and webhooks become `direct` routines with the
  same ids and secrets (timezone "local"). The file is renamed to `automation.json.migrated`.
- **MCP:** `routine_create`, `routine_update`, `routine_pause`, `routine_resume`,
  `routine_delete`, `routine_list` and `routine_run`. They act on the caller's own routines
  and its descendants', and never ask for approval. The `schedule_*` and `hook_*` tools
  are gone.
- **UI:** the rail's **Routines** tab shows each routine's trigger in plain words, next run,
  last outcome pill and tags, plus an on/off switch, Run now, the run history (Open goes to a
  run's child), delete, and a New routine form. A new webhook's secret and curl line show
  once. Routine report cards appear in chat. While the rail is open the task panel steps
  aside.

Tests:
- Rust unit tests in `automation.rs` (cron, timezones, DST, plain words, signatures),
  `routines.rs` (store, webhook auth, runs, missed fires, migration) and `agents/runs.rs`.
- `tests/routines_flow.rs`: one-off, quiet, direct, webhook auth, the tools, overlap,
  catch-up.
- The routines parts of `ws_flow` and `mcp_flow`.
- `tests/routines.test.ts` (Bun).
- `e2e/routines.spec.ts`, plus the rail section of `e2e/parity.spec.ts`.

## Skills, draft PRs and update channels (milestone 4)

### Skills library

- **Store** (`src/skills.rs`): one folder per skill under `state/skills/<kebab-slug>/`, holding
  `SKILL.md` (frontmatter `name`, `description`, optional `when_to_use`, then the steps) and
  any helper files. The folder is read on every call, so a SKILL.md edited by hand shows up
  at once. `state/skills/.log.json` keeps each skill's last change (who, why) and its recent
  loads (which agents, when).
- **Seeds:** three skills are written on first start, and never again, so a deleted seed
  stays deleted (`src/skills-seed/`):
  - `draft-pr-closeout`;
  - `repo-status-check`;
  - `write-a-delegation-brief`.
- **Catalog:** every agent's system prompt gets one line per skill (slug, description,
  "Use when"), never the bodies.
- **MCP tools** (`src/agents/skillflow.rs`), all auto-approved:
  - `list_skills` (optional query);
  - `load_skill`: the body, the folder and the helper files; recorded as a use;
  - `save_skill`: create or rewrite, with optional helper files and a `why`;
  - `delete_skill`.
- **Cards:** any save or delete, by an agent or by the user in the Skills view, puts a
  `skill_change` card in the main chat: who, why, and what changed ("+3 −1 lines,
  description changed"). A child's change also reaches the main bot's engine as a note.
- **UI:** the rail's **Skills** tab: search, each skill's description, when to use it, who
  used it lately and its last change. Opening one shows its steps rendered, with Edit (the
  whole SKILL.md, plus a "why") and Delete.

### Draft-PR close-out

- **The tool:** `open_draft_pr` (`src/closeout.rs`, `src/agents/prflow.rs`), for an agent
  working in its own git worktree. Agents still cannot `git push`; this is the one
  controlled path. In order:
  1. Refuses a title that is not readable: a bare number, a branch name, under three words.
  2. Commits uncommitted work, with the title as the message.
  3. Runs the package's checks. By default the nearest `package.json`'s `check` script,
     else its `lint`/`typecheck`/`test`, else `cargo test`; `bun install` first when
     `node_modules` is missing. `checks` overrides them.
  4. Pushes only the agent's own `agent/*` branch, to the same name.
  5. `gh pr create --draft` against the branch the worktree started from, or `gh pr edit`
     on the branch's open PR.
- **Never:** it never pushes `main`/`master`/the base, never marks a PR ready, never merges.
- **Failures:**
  - Failing checks: nothing is pushed, and the child gets the failure tails to fix
    (`allow_failing` opens the draft anyway).
  - No remote, a failed push, or `gh` missing or signed out: reported plainly; the branch is
    kept; no token workarounds.
- **Timing:** the tool answers when it is done (the MCP link waits up to 30 minutes for it).
- **PR card:** in the parent's chat, and also the main chat for a deeper child. It shows:
  - title with number, repo, branch → base, summary;
  - files, +/−, commit, each check with its time;
  - actions: Open PR, Ask to revise (a `redirect` with a revise brief; calling
    `open_draft_pr` again updates the same PR), Close child.
- **Tasks:** the task gets `pr` and the status `review`.
  - A later turn of the child goes back to review instead of closing it.
  - Every 5 minutes (`PR_POLL_SECS`) `gh pr view` checks the PR: merged → done, closed →
    stopped, marked ready → noted.
  - The task panel shows "in review" and a PR link.
- **Prompts:** the main bot is told that coding work in a repo with a GitHub remote ends as
  a draft PR. A delegated child is told to close out with `open_draft_pr` (and to load the
  close-out skill first).

### Update channels and daily self-update

- **Releases:** `.github/workflows/release.yml`, for the public repo.
  - Every push to `nightly` replaces a rolling `nightly` prerelease.
  - Every `v*` tag makes a normal, "latest" release: the stable channel.
  - Builds: Windows x86_64, macOS arm64, Linux x86_64. Each archive
    (`agent-console-<target>.tar.gz`) holds both binaries, `static/` and `version.json`.
  - `tools/release-manifest.ts` writes `manifest.json`: build, changes since the previous
    release of the channel, and each archive's sha256.
- **Build stamp:** `build.rs` stamps the commit, channel (`dev` for local builds) and commit
  date. A `version.json` next to the executable wins over the stamp. `/healthz` reports it.
- **Updater** (`src/updater.rs`, manager side `src/agents/updates.rs`):
  - **Settings:** saved in `state/update.json`: channel (stable by default), daily
    auto-update (on) and its local time (04:00).
  - **Check:** fetches the channel's manifest with curl. "Newer" means another commit with a
    later commit date, so a local build never downgrades.
  - **Stage:** downloads this platform's archive, verifies the sha256, unpacks it with
    `tar` into `state/updates/staged/`.
  - **No archive for this platform** (or no release at all): the channel's branch (stable:
    the latest `v*` tag) is fetched into the console's own clone (`state/updates/src`) and
    built with `bun install`, `bun run build` and `cargo build --release`.
  - **Waiting:** a staged update installs when no agent is in a turn and no close-out is
    running. After 3 hours of waiting (`UPDATE_MAX_WAIT_MINS`) it posts a note in the main
    chat and tries again at the next daily check.
- **Apply:** a copy of the running server binary runs detached as
  `agent-console --apply-update state/updates/plan.json`.
  1. It stops the console (`/admin/shutdown`, scope all).
  2. It moves the old binaries, `version.json` and `static/` (when the static folder is
     inside the install folder) to `state/updates/backup/`, and installs the new ones.
  3. It starts the server with the same port and working folder and a random engine-host
     port.
  4. It health-checks for 90 seconds (`UPDATE_HEALTH_SECS`): the new commit, attached to
     its engine host. On failure it stops the new build, puts the old files back and
     starts them.
  5. It writes the outcome to `state/updates/last.json`. The host posts an `update` card in
     the main chat ("Updated to nightly 2026-12-08, 3 changes", "… rolled back").
  The state folder is never touched.
- **UI:** Settings > Updates shows:
  - the running build;
  - the Stable/Nightly picker;
  - "Update automatically every day" with the time;
  - Check now and Update now;
  - the status, and the change list of an available build.
- **Config:** `UPDATE_REPO` (default `shannonarcher/agent-console`), `UPDATE_BASE_URL` (another
  URL or a local release folder, for tests), `UPDATE_HEALTH_SECS`, `UPDATE_MAX_WAIT_MINS`,
  `GH_BIN`.

Tests:
- **Rust unit tests:**
  - `skills.rs`: seeds once, catalog, save/parse/diff, files, uses.
  - `closeout.rs`: against a local bare "origin" and a stand-in gh; commit, push, draft,
    update, checks failing, gh signed out, no remote, guards, check detection.
  - `updater.rs`: newer, labels, schedule, sources, staging with checksum, tampered archive,
    no archive.
- `tests/skills_flow.rs`: the library, cards, uses and the Skills view ops; then a real
  close-out to a local bare origin with a fake gh, and the task going review, back to review,
  then done when "GitHub" says merged.
- `tests/update_flow.rs`, with real processes:
  - a console in its own install folder updates from a local release folder;
  - agents, chats, routines, skills and update settings survive;
  - a broken build fails its health check and is rolled back;
  - cards for both.
- `tests/skills.test.ts` and `tests/updates.test.ts` (Bun).
- `e2e/skills.spec.ts` (fake gh in `e2e/fake-gh.sh`): skill card, Skills view, PR card,
  Settings > Updates.
- `e2e/sidebar-archive.spec.ts`: archived rows (an archived agent and archived routine runs)
  are normal one-line rows, muted, with Restore inside the row. They used to pick up the
  Routines view's `.routine` card styles; those are now scoped to `.routine-list`.

## Cleaning up finished children

The rules and the git side are in `src/cleanup.rs`; the manager side is in
`src/agents/cleanup.rs`.

- **Finished** (`judge`) means all of these:
  - the child's task is `done` (its report was delivered) or in `review` with a pushed draft
    PR;
  - it is not in a turn, waiting on the user, or holding queued messages, and none of its
    descendants is busy;
  - its worktree has no uncommitted changes and no commits that exist only there (not on a
    remote, not on another local branch). Its descendants' worktrees are checked the same
    way.
- **Archiving** uses the usual archive. It stops the process, and the subtree goes too. The
  branch, transcript and memory stay.
- **Worktrees:** a worktree is removed (`git worktree remove`, never forced) only when HEAD
  is on a remote and the tree is clean. The node keeps its folder in `parked`, and Restore
  re-adds the worktree on its branch.
- **Auto pass:** every `AUTO_ARCHIVE_TICK_SECS` (60) seconds it archives children that have
  been finished for `archive_after_min`. That setting (default 10) and `auto_archive`
  (default on) are in Settings > Finished children. The grace period counts from the task's
  last move or the agent's last change, so a restored child gets a fresh one.
- **Ways to trigger it:**
  - "Clean up finished" (the sweep icon at the top of the agent list) previews which children
    go, what happens to each worktree, and which stay and why; then it archives the ticked
    ones, checking each again first.
  - "Done, archive" on a report or PR card archives that child, or explains why it is kept.
  - The main bot's `archive_finished` tool (`node`, `dry_run`) works on its own descendants.
- **Notes:** each archive leaves a status line in the child's chat and in its parent's.
- **Tests:**
  - unit tests in `cleanup.rs` (the rules; git states against a bare origin; remove and
    restore a worktree);
  - `tests/cleanup_flow.rs`: dry run, preview and apply, Done archive refused and then
    allowed, restore, the auto pass; working, waiting, dirty and unpushed children are kept;
  - `e2e/sidebar-cleanup.spec.ts`, screenshot `41-cleanup-preview.png`.
- **Tests no longer reach GitHub:** test consoles now point the update check at an empty
  local folder (`UPDATE_BASE_URL`). A fresh state is due its daily check at once, so they had
  been calling GitHub.

## Layout

- `src/`: the Rust crate. `bin/host.rs` is the engine host; `main.rs` the web server.
  `agents.rs` is the single actor that owns the state; `bus.rs` stamps and replays
  broadcast frames; `ipc.rs`, `host.rs` and `link.rs` are the loopback link;
  `engines/{claude,grok,mock}.rs` are the backends; `store.rs` persistence;
  `approvals.rs` rules; `server.rs` HTTP and websocket; `mcp.rs`; `metrics.rs`.
- `web/`: the Solid frontend source; `static/`: its build, served by both servers (same
  JSON protocol). `src/workdir.rs` worktrees and project folders; `src/automation.rs`
  cron, timezones and webhook signatures; `src/routines.rs` the routine store; `src/tasks.rs` tasks;
  `src/agents/{spawn,profile,compact,tools,delegate,taskflow,runs,skillflow,prflow,updates,cleanup}.rs` spawning, profiles,
  compaction, MCP tools, delegation, tasks, routine runs, skills, draft PRs and updates;
  `src/skills.rs` the skills store; `src/cleanup.rs` what counts as finished, and worktree removal; `src/closeout.rs` the draft-PR close-out; `src/updater.rs` releases, staging and the applier; `src/context.rs` working context and summaries; `src/history.rs`
  the FTS5 index.
- `server/`: the Bun reference implementation (to be removed).
- `tests/`: websocket suite (Bun) that runs against either server; `tools/bench.ts`.
- `e2e/`: Playwright suite and the locked-down Docker harness.

## Not yet

- Warm spare processes per model@effort (new agent ready in 0 to 2 ms, spec section 3).
- Grok side of MCP (see above).
- Spec and to-dos in the right rail (the rail has profile, memory, routines and skills).
- Signed release archives (today: sha256 in the manifest, over HTTPS from GitHub).
- Image paste.
- A contrast checker for the presets (`tools/contrast.py` in the spec).
- Removing the Bun reference server once the Rust server has been used for a while.
