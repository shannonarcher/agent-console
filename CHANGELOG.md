# Changelog

The rolling nightly prerelease uses the `nightly` tag on the `nightly` branch.

## [Unreleased]

## [0.1.20] - 2026-12-21 (nightly)

### Added
- Choose **Send next** to send one queued message after the current turn,
  or **Send this now** to interrupt and send it immediately. Other messages
  keep their order and attachments.
- Change the shared projects folder in Settings or through MCP. New projects
  use the new location immediately. Existing folders stay in place.
- Enable Google Antigravity with the native agy CLI. Choose a model for
  each child and mix engines within a project.
- Check remaining Codex and Antigravity quota in the title bar. Open a ring
  for details about individual limits and reset times.
- Preview registered Markdown and JSON documents from chat.
- Upgrade the web server and engine host from the sidebar. Compare versions,
  wait for idle or upgrade now, and reconnect to chats after a state backup
  and restart. Interrupted turns continue before their queued messages.
- Switch between Development and Life Admin with separate agents, projects,
  Main chats and task lists. Phones default to Life Admin and desktops to
  Development. Star a workspace to change the default for this browser.
- Resize the agent list, Tasks and agent details separately. Drag the inner
  edge or focus it and use the arrow keys. Double-click or press Enter to reset.
  Each browser remembers the widths.
- Attach files and images with the **+** button, paste or drag and drop. Review
  and remove individual files before sending, even without a text prompt (#18).
- Show local PNGs from agent Markdown or the new `show_image` tool. Delegated
  reports keep their screenshots after the original worktree is removed (#16).
- Search Vercel AI Gateway language models in omp, including Gemini 4 Neon and
  Amazon Ergo. Refresh the list from Settings or use the bundled catalog offline.

### Changed
- Unified sidebar sections and projects. Reorder projects, move whole agent
  trees, or use **No project**. Existing placements migrate automatically.
- **Merge into** combines project knowledge, libraries, pending edits and agents.
  The Knowledge tab manages shared material for the selected agent's project.
- Development coordinators now ask children to handle actionable feedback
  and reuse the same child for follow-up work.

### Fixed
- After an unexpected host exit, eligible chats resume before their queue
  runs. If recovery needs review, the queue waits for your decision.
- Keep Settings, pinned actions and chat controls reachable on narrow screens.
  Child progress appears below each title and multiline queue cards keep
  their actions together.
- Advertise available engines in the MCP launch tools. Explain how to enable a
  missing omp engine and accept the native `vercel-ai-gateway/` prefix (#15).

## [0.1.19] - 2026-12-18 (nightly)

**Before using Codex**, check the permissions chip in the chat header. Full bypass is
on by default and allows commands and edits without prompts or a sandbox. To review
requests, choose Console approvals and Ask mode.

### Fixed
- Limit the amount of recent history sent to Codex after compaction. Large tool results
  can no longer crowd out the next short prompt. Full history stays searchable.
- Keep Main in the selected sidebar section and save edits to tasks even when their
  status stays the same.
- Prevent a blank tab when opening a chat that contains a child report.

### Changed
- New agents can follow the last engine and model you used or use a fixed choice.
- Long conversations render the visible rows. Press Backspace in an empty composer
  to edit the last queued message.

### Added
- Check ChatGPT usage and reset times from Codex chats.
- Generate and revoke named tokens for trusted local MCP clients in Settings.
- Read Markdown tables and view registered PNG images and MP4 videos in chat.
  Media registration is explicit and local to the console.
- Pin links, actions and notes above a chat. Keep personal tasks in Mine and project
  roadmap items in Tasks. Review saved facts in Memory.

### Added
- **Reorder project folders.** Drag a folder in the sidebar's Projects group to a new place (a line shows
  where it lands), or use Move up / Move down in the folder's right-click menu, or Alt+Up / Alt+Down on the
  focused folder. The order is saved on the host (`layout.projects`) and survives reloads and restarts.
  Existing sidebars keep the order they had, and a new project goes at the end. Agents stay in their folders.
- **Enter on the empty composer sends the queue now.** While a turn runs and a message is queued, pressing
  Enter again with nothing typed does what "Send now" does (interrupts and sends the queued messages). The
  queue shows "Enter on the empty box sends now". With nothing queued it stays a no-op.
- **A banner for the Codex sign-in.** A Codex chat that is not signed in shows "Codex is not signed in" at the
  top with a Sign in to Codex button (and a device code option); it follows the sign-in live and says
  who signed in. A "not logged in" error from a turn brings it up and re-checks the login.
- **Themed dropdowns.** The model, effort and engine pickers (status bar and the chat's menu) are the app's
  own dark lists with a tick on the current row, groups (Latest, Older), short notes on the right and
  keyboard control, instead of the OS select popup. `bun run e2e` is unchanged; `e2e/codex-shots.sh`
  takes screenshots of them in the container.
- **Codex engine.** Pick "Codex (OpenAI)" in the New dialog. Each agent runs `codex app-server`
  signed in with ChatGPT; commands and patches ask first and the console's cards, ask rules and
  auto mode answer them. The console's tools are wired in as the MCP server `console` (token in
  the environment, never on the command line). Settings > Engines shows the Codex login.
- **Sign in to Codex from the console.** Settings > Engines > Codex has "Sign in with ChatGPT" (runs
  `codex login` on the PC: the browser opens there, and the link is shown in case it did not), a
  device-code fallback, live status (account and plan) and Sign out. Idle Codex agents restart
  on their next message so they pick the login up.
- **Switch an agent's engine.** The agent menu has an Engine picker (Claude, Codex, omp, Grok): the
  chat and transcript stay, and a fresh session of the new engine starts from the working context
  (latest compaction summary plus recent turns) on the next message.

## [0.1.18] - 2026-12-11 (nightly)

A new engine: **omp** ([Oh My Pi](https://github.com/can1357/oh-my-pi)), with configurable model
providers and the Vercel AI Gateway built in.

### Added
- **omp engine.** Pick "omp (Oh My Pi)" in the New dialog. Each agent runs `omp --mode rpc` with
  approvals always asked over RPC (never `--yolo`) and extensions off; the console's cards, ask
  rules and auto mode answer them like Claude's. The console's own tools (spawn, list, steer
  agents, tasks, history) work inside omp, registered before the first prompt. Agents resume by
  omp session id; a failed resume falls back to resending the working context.
- **Model providers.** A model is `provider/model`. Built in: `vercel`, the Vercel AI Gateway
  (OpenAI-compatible, `https://ai-gateway.vercel.sh/v1`), defaulting to
  `vercel/anthropic/claude-sonnet-5.5`, with Opus 5.5, Haiku 5.5, GPT-5.5 and Gemini 3.8 Flash
  listed; any other gateway model works as `vercel/<creator>/<model>`. More OpenAI-compatible
  providers (a local LM Studio, another gateway) and omp's own providers can be added in
  `state/omp/settings.json`.
- **Settings > Engines > omp.** Paste the AI Gateway key (kept on the host in
  `state/omp/keys.json`, never shown again), or set `AI_GATEWAY_API_KEY` where the console
  starts; set the default omp model and extra models. Engine health shows where the key comes
  from, or that it is missing.

### Security
- omp's own `task` subagents stay on, but they run headless and never reach the console's
  approval cards, so the console's omp policy marks every tool that writes or runs as "prompt":
  a subagent's write or command is refused, while the main session still asks you. Reads,
  searches and the subagent's report work.
- Provider keys in the console's environment are removed from omp processes; only the agent's
  own provider key is passed in. Writes under `~/.omp` and the console's per-agent omp folders
  are hard-denied, like `~/.claude` and `~/.grok`.

### Fixed
- Health shows a keyless OpenAI-compatible provider (e.g. a local server) as ready.

## [0.1.17] - 2026-12-10 (nightly)

A reliability release, from running the console hard for a week: ~50 fixes found by dogfooding
it, stress-testing routines and replaying work-style scenarios.

### Fixed
- **Restarts.** After the console or engine host restarts, approval cards and "running" tools
  that nothing can answer any more are closed as "interrupted by a console restart" (one line
  with a Resume button), a stale click shows an error instead of doing nothing, and idle agents
  come back idle instead of "ended".
- **Routines never hang on you.** A routine run that asks a question answers it for itself
  ("decide yourself"); one waiting on an approval card is stopped after 10 minutes (default;
  `ROUTINE_CARD_TIMEOUT_MINUTES`, or `card_timeout_minutes` per routine, 0 waits for you) and its run is
  marked failed, so the next fire is not skipped. Runs now work as their owner agent, in the
  owner's folder with its model, effort and profile. Saving a routine with an existing id edits
  it instead of making a duplicate.
- **Memory and speed under load.** The console's memory stays flat during heavy routine use, the
  first message a browser gets on connecting stays small (finished routine runs are left out and
  fetched on demand; a routine shows its last runs), and the clean-up preview checks every
  child at once (about a second instead of one git call per child).
- **No stray processes.** A routine's poll command that times out is killed together with
  everything it started.
- **Folders.** A folder that holds git repositories is never `git init`ed. A plain folder of
  your own files is used as it is: no `git init`, no worktree. A folder that does not exist is
  an error, not a new agent. Delegated children get short, human titles and branches.
- **Pull requests.** A refused or failed PR close-out no longer leaves the task stuck on
  "closing out". Clean up and "Done, archive" work in repositories with no remote; deleting an
  agent removes its empty worktree and branch.
- **Approvals.** Hard-deny cards are in the danger colour and offer only Allow once and Deny.
  A tool waiting on a card is shown once, in the card. A denial tells the agent "The user denied
  this request" instead of blaming Agent Console. A stopped turn says "stopped".
- **Chat.** Inline code keeps its asterisks (no accidental italics); a long command stays inside
  the thread column; short reports are no longer hidden behind "Show all"; compacting a short
  history says "nothing to compact yet" instead of writing a bogus summary; an agent's cost
  is a running total across engine sessions; profile changes reach a running agent with its
  next message; history search finds child and routine reports.
- **Secrets.** Keys pasted into a chat are masked in the transcript and in history search (the
  agent still receives the real text for that turn).
- **Quieter.** A failed daily update check and engine-health problems no longer post into an
  agent's chat; they show in Settings and, when notifications are on, make one notification
  (and not again after a restart).
- **Messages.** A message routine on "any" fires once per exchange, not twice.

### Added
- **Autostart at logon (Windows).** `contrib/service/install-windows-task.ps1` registers a
  per-user logon task (or a Startup shortcut where a task is refused; no admin rights) that
  starts the console and restarts it a few seconds after a crash; `-Start` points it at
  another instance's `start-instance.cmd`.
- **New routine triggers.** *Message* fires a routine when a message matching a regex lands in an
  agent's chat (from you, from the agent, or either). *Watch* checks a value every N minutes
  (an HTTP JSON field, with optional secret headers, or a command's output) and fires when it
  changes or goes up. The existing *New events* poll trigger is unchanged.
- A routine's owner shows a "routine" badge in the sidebar while it owns enabled routines. A
  routine can set its own approval timeout. The `routine_runs` op returns a routine's whole run
  history, and `node_get` fetches one agent the tree left out.

### Known issues
- A usage-limit error shows the CLI's raw text and the unfinished turn can mark its task done.
- Main cannot tell that a stream's last turn failed, and has no "what changed since I last
  asked" feed of routine reports and other streams.
- Nothing caps how many children an agent can spawn over MCP (set `MCP_MAX_AGENTS`).
- In auto mode an agent can run a deploy command such as `vercel deploy` without asking; add
  an ask rule for it in the agent's settings.
- An agent cannot stop a dev server it started itself (`kill` is always hard-denied).
- A `CLAUDE_BIN` that points at a `.cmd` file does not start; use the `.exe`.

## [0.1.16] - 2026-12-09 (nightly)

### Added
- **Sidebar sections.** Organise top-level agents into named sections in the sidebar. Create,
  rename, collapse, reorder and delete sections; deleting a section never deletes its agents,
  which fall back to the ungrouped list. Move an agent with drag and drop, the right-click
  "Move to section" menu, or the Ctrl+K palette, and choose a section in the New agent dialog.
  Child agents stay with their parent (there are no nested sections or grandchildren). The
  layout is saved by the engine host, so it survives restarts and browser reloads, and Main
  can organise agents into sections through MCP tools. The `spawn` websocket op takes an
  optional `section`.

### Changed
- Release workflow (CI only): Windows and Linux builds decide when a nightly prerelease is
  published. The macOS build runs beside them and no longer holds the release back; if it
  finishes, its archive is added to the same release afterwards. Macs without an archive build
  from source when they update.

## [0.1.15] - 2026-12-09 (nightly)

### Changed
- **Delta-style interface.** The console is restyled after Delta: a dense, quiet, readable
  layout where a thread reads like a document instead of a chat. Messages sit in a gutter with
  avatars, tool calls are compact one-line rows that fold (runs of three or more collapse into
  a summary), the sidebar lists agents grouped by project, and the title bar, composer line and
  status bar are slimmer. Settings is now a Delta-style settings editor with a search box and
  sections (General, Engines, Notifications and more), and there is a Ctrl+K command palette
  for jumping to an agent. Two new themes, Delta Dark (the default) and Delta Light, are
  followed by "System". IBM Plex Sans and Lilex are bundled (SIL Open Font License, licence
  files included). Your display name in the bottom-left corner is set in Settings > General.
  The notification, engine health, ask-rule and routine settings from 0.1.1-0.1.14 are all
  kept, restyled.
- The theme picker shows the theme that is actually applied.

### Added
- **Skills library.** A shared library of `SKILL.md` skills that every agent can list, load,
  save and delete through MCP tools, with a Skills tab in the right rail and a change card in
  the main chat when a skill is saved or deleted. Three starter skills are written on first start.
- **Draft-PR close-out.** An agent working in its own worktree can open a draft pull request
  with `open_draft_pr`: it runs the project's checks, pushes only its own `agent/*` branch,
  and opens or updates a draft PR. It never pushes the base branch, never marks a PR ready and
  never merges. Finished tasks wait in a "review" state until the PR is merged or closed.
- **Update channels.** Settings > Updates picks the `stable` or `nightly` channel. The
  console checks daily, downloads a checksum-verified build, waits for agents to finish their
  turns, restarts, health-checks the new build and rolls back on failure (`--apply-update`).
  A release workflow builds archives and a manifest on every push to `nightly` and every
  `v*` tag.
- **Child cleanup.** Finished child agents are archived automatically after a grace period.
  "Clean up finished" shows a preview first, a Done archive button sits on finished cards,
  Main can archive finished children, and worktrees are removed only when their branch is
  pushed and clean. Restoring an archived agent re-adds a missing worktree.

### Fixed
- The Archived section lists each agent once, routine-run rows no longer take the Routines
  card styles, and archived rows are muted with Restore on hover.

## [0.1.14] - 2026-12-08 (nightly)

### Fixed
- The "writes under ~/.grok or ~/.claude" approval card no longer stops read-only shell
  commands. `jq`, `head`, `sed -n` and similar reads are allowed, and so is an interpreter
  (`python3`, `node` ...) that parses an engine's saved tool output under
  `~/.claude/projects/<project>/tool-results/`. The card still shows for real writes there:
  redirects (`>`, `>>`), `rm`, `mv`, `cp`, `tee`, `sed -i`, `find -delete`, PowerShell
  `Set-Content` and similar, a write after `cd ~/.claude`, and other programs given a path
  under those folders (#14).

## [0.1.13] - 2026-12-07 (nightly)

### Added
- Engine health (Settings > Engines): whether each engine CLI is signed in (account, plan),
  its login expiry when the CLI reports one, and each MCP connector's state. Read from
  `claude auth status --json` and `claude mcp list` on start and hourly
  (`HEALTH_CHECK_MINUTES`) or with "Check now", keeping names and states only. New problems
  (signed out, expiring or expired login, a connector needing a sign-in or failing) are
  noted once in the main chat and notified when notifications are on (#12).

## [0.1.12] - 2026-12-07 (nightly)

### Added
- Optional outbound notifications (Settings > Notifications, off by default): an OS desktop
  notification and/or a webhook POST (Slack and Discord compatible JSON with a link to the
  chat) when a routine reports or fails, or an agent waits on an approval or question. The
  webhook URL is stored in `state/notify.json` and only shown masked. Includes "Send a test" (#11).

## [0.1.11] - 2026-12-07 (nightly)

### Added
- Routine cursors: a run can end its final message with `[cursor] <value>`. The line is left
  out of the report, saved on the routine, and handed to the next run so it resumes after
  it. This lets a cron routine read a chat channel through an engine connector and handle each
  message once. Clear it with `cursor: null` (#3).
- Docs: a poll-trigger example for new messages in a Slack channel (#3).

## [0.1.10] - 2026-12-07 (nightly)

### Added
- New-event routine trigger (`poll`): a local command run on an interval that prints events
  with ids (JSON lines, a JSON array, or one id per line). Each new id is one run with the
  event as its input, delivered once and in order, with no inbound webhook needed. The first
  poll notes existing events unless `backfill`. The UI has a "New events" trigger with a
  `gh` example (merged pull requests, pushes by an author), and errors show on the routine.
  Agents cannot create poll triggers over MCP. `POLL_SHELL` picks the shell (#2).

### Fixed
- A regex example in PROGRESS.md (0.1.9) had a stray control character.

## [0.1.9] - 2026-12-07 (nightly)

### Added
- Per-agent ask rules ("Ask before" in the rail's Profile tab, websocket op `ask_rules`):
  requests matching a rule always get an approval card, even in auto mode, while everything
  else follows the mode. Rules are regexes on shell commands, or globs on tool names
  (`mcp__*__create_*`, `tool:WebFetch`). Children and routine runs follow their ancestors'
  rules, and the card names the matching rule (#1).
- `ROUTINE_CARD_TIMEOUT_MINUTES` (off by default): a routine run whose card waits that long
  is stopped and marked failed, so its next fire isn't skipped (#1).

## [0.1.8] - 2026-12-07 (nightly)

### Added
- Example user-service definitions in `contrib/service/`: a systemd user unit, a macOS
  LaunchAgent and a Windows logon task installer. They start the release binary, restart
  the web server after a crash while the engine host keeps the agents, and log to a file.
  README section "Run as a user service" (#10).

## [0.1.7] - 2026-12-07 (nightly)

### Added
- A notes folder per agent, `state/agents/<id>/shared`, shared by every run of its
  routines. Each run's system prompt names it, and file writes inside it never ask for
  approval (the hard-deny rules still apply) (#4).
- Mock engine keyword `writefile:<path>` for testing file-write approvals.

## [0.1.6] - 2026-12-07 (nightly)

### Fixed
- The `scripted_ops_reply_with_ids` websocket test now shuts down its web server and engine
  host like the other tests, so no engine host outlives it (follow-up to #8). The 0.1.5
  push went out before a full `cargo test` had finished (that run hung in this test and was
  stopped); the full suite has since passed on 0.1.5 and on this version.

## [0.1.5] - 2026-12-07 (nightly)

### Fixed
- Engine processes no longer inherit provider credential or endpoint variables from the
  shell that started the console. `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`,
  `ANTHROPIC_BASE_URL`, the Bedrock/Vertex switches, `XAI_API_KEY` and similar are removed
  from Claude and Grok sessions and from summary calls, so the CLI's own login is used (#5).

### Added
- `ENGINE_ENV_UNSET` sets which variables are removed (`default`, `none`, or names).
- Engine info carries a `warning` when such a variable is set (removed, or still in use),
  shown in the New dialog (#5).

## [0.1.4] - 2026-12-07 (nightly)

### Added
- Websocket ops accept an optional `request_id`. `spawn` replies `{"type":"created","kind":"agent","id",...}`,
  `routine_save` replies `created` (new routine) or `saved` with the routine id, other ops
  reply `ok`, and failures reply `error`, all echoing the request id (#8).

### Docs
- PROGRESS.md documents every websocket op for scripted setup, the routine fields and the
  replies, with a short Bun example (#8).

## [0.1.3] - 2026-12-07 (nightly)

### Changed
- A new or empty folder named for a new agent can stay a plain folder: the New dialog has a
  "git init a new or empty folder" box (on by default) with a note on what happens to each
  kind of folder, and the `spawn` websocket op and MCP `spawn_agent` take `git_init: false`.
  Previously such a folder was always silently `git init`ed (#9).

## [0.1.2] - 2026-12-07 (nightly)

### Added
- `agent-console --stop` stops the web server and the engine host without Bun or curl
  (`--stop --web` stops only the web server), plus `--version` and `--help` (#7).

### Docs
- Bun is listed as a development-only requirement: `static/` is committed, so building and
  running the release binary does not need it (#7).
- Run instructions use `agent-console` (no `.exe` outside Windows) and document stopping the
  console with `--stop` or a `curl` call to `/admin/shutdown` (#7).

## [0.1.1] - 2026-12-07 (nightly)

### Fixed
- Declared the minimum supported Rust version (`rust-version = "1.95"` in Cargo.toml) and
  added `rust-toolchain.toml` pinning 1.95, so an older default stable toolchain gets the
  right compiler automatically instead of failing on a dependency (#6).
- README requirements now state Rust 1.95 or newer.
