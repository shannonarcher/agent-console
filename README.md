# Agent Console

A desktop console for running a hierarchy of agents, Grok-Bot style.

You talk to a **Main** agent. Main delegates work to child agents (each a separate
session, optionally in its own git worktree), tracks their tasks, and reports back into its
chat. Children report up the tree, you can step into any of them, and a **routines** system
(cron, one-off, webhook, event and message triggers) lets agents run prompts on a schedule and report back.

In Development, a writable top-level chat with a title ending in ` Main` (such as
`Codex Main`) also coordinates project work. This leaves the workspace's default
Main unchanged. Rename the chat to remove that suffix to return to ordinary work.
Both roles are instructed to hand off actionable feedback before investigating or
editing, reuse active children for refinements, and confirm the child and task IDs.
Quick questions, planning alone and explicit requests to work directly stay with
the coordinator. A queued message alone does not assign a child.

The mock tests in `tests/delegate_flow.rs` verify instructions on fresh, queued
and resumed turns and exercise the delegation tools separately. The model decides
whether to call a tool. Console neither launches children from keywords nor
enforces the handoff by blocking edits.

> **Status: early and experimental.** Expect rough edges, breaking changes and missing
> features. It runs locally and is built for one person driving their own agents. Feedback is
> very welcome, see [CONTRIBUTING.md](CONTRIBUTING.md).

In **Settings > New agents**, choose automatic to reuse the last engine and model you
started, or fixed to keep a saved pair. A selection in the New dialog overrides it for
that launch. New child dialogs inherit their parent. The `delegate` tool uses the console
preference unless given an explicit engine or model, then falls back to the parent if
there is no available preference.

## What it does

- A tree of agent tabs with token-by-token streaming, approval cards, auto and ask modes,
  persistence and resume.
- A default **Main** bot that delegates, inspects and redirects children, keeps a task
  panel, and raises "needs you" when it is blocked.
- **Workspaces** separate the sidebar, chats, projects and tasks. Use the
  selector above the agent list to switch between **Development** and **Life
  Admin**. Existing data starts in Development. Each workspace can have its own
  Main. Phones open Life Admin by default and desktops open Development.
  Select the star to make the current workspace this browser's default.
  Switching in one tab leaves the others alone. A direct chat link opens its
  workspace without changing the default.
- **Moving work** is available in the project menu or an agent's **Move to
  project** submenu. Moving a project keeps its knowledge and library links.
  Moving a single top-level agent takes its children and their tasks to **No
  project** in the other workspace. Personal **Mine** tasks stay where created.
  Workspaces share the host, files, accounts and settings. They organize the
  console and provide no access isolation.
- **Sidebar projects** keep agents together. Drag a header to reorder projects, or
  drag an agent to a project or **No project**. The **Move to project** menu and
  Ctrl+K palette work too. Children always follow their parent. Moving a chat
  leaves its working directory, branch and parent unchanged.
- **Merge into** is on each project's menu. Choose the project to keep and confirm.
  The destination receives the source's agents (including archived ones), project
  knowledge, pending edits and attached libraries. Shared libraries are attached
  once. The destination keeps its settings. A source knowledge routine is paused.
  A merge over the 64 KB knowledge limit is refused before either project changes.
- **Knowledge** in the details pane lets you enable project knowledge and attach
  libraries. Renaming a project keeps its knowledge key. On the first start, the
  Rust host keeps explicit sidebar placements, then imports remaining folder
  groups in their previous order. Projects containing only archived agents
  appear when you expand Archived. Existing MCP section tools manage these same
  projects. Folder selection for Git worktrees still uses filesystem paths.
- **Routines**: saved prompts with cron (with a timezone), one-off, webhook (HMAC or
  bearer secret), message (a regex on an agent's chat), watched-value and new-event triggers (a local command polled for events such as merged
  pull requests, one run per new event), owned by an agent, whose reports land in that
  agent's chat.
- Optional notifications (desktop and/or a webhook such as Slack) when a routine reports or
  an agent needs you.
- Engine health in Settings: whether each CLI is signed in and which connectors need a
  sign-in, checked hourly, with a notification (when on) when something needs you.
- Durable history and compaction, so agents keep their context across long sessions.
- Engines: Claude Code (default), Grok, omp (Oh My Pi, any model through the Vercel AI
  Gateway or another provider), and a mock engine for tests (no keys needed).
- Backend in Rust (tokio + axum); UI in Solid + TypeScript.

The console stores no API keys except one you give it for omp (below). The Claude and Grok CLIs run as child
processes with their own logins: provider key and endpoint variables in the shell that
starts the console (`ANTHROPIC_API_KEY`, `ANTHROPIC_BASE_URL`, `XAI_API_KEY`, ...) are removed
from engine processes, and the New dialog warns when one is set. `ENGINE_ENV_UNSET` changes
the list.

## Requirements

- [Rust](https://rustup.rs) 1.95 or newer (edition 2024). `rust-toolchain.toml` pins 1.95,
  so rustup installs it automatically on the first build even if your default stable is
  older; `cargo +stable build` uses your own toolchain instead
- [Bun](https://bun.sh), only for development (rebuilding the UI, checks and tests). The
  built UI in `static/` is committed, so building and running the release binary does not
  need it
- The [Claude Code](https://docs.claude.com/en/docs/claude-code) CLI, logged in, for real
  agents (the mock engine works without it)
- Docker, only for the browser end-to-end suite

## Quick start

```sh
cargo build --release
./target/release/agent-console      # Windows: .	arget
eleaseagent-console.exe
```

The UI is prebuilt in `static/`, so that is all you need to run it. To change the UI, also
run `bun install` (web toolchain and pre-commit hook) and `bun run build` (rebuilds
`static/`); `bun start` is a shortcut for the two cargo steps.

Open <http://127.0.0.1:4810>. Try it without any engine login using the mock engine:

```sh
ENGINES=mock ./target/release/agent-console
```

To stop it (the web server and the engine host, which ends every agent process):

```sh
./target/release/agent-console --stop         # --stop --web stops only the web server
# or, without the binary at hand:
curl -X POST -H "x-console-admin: 1" -H "x-console-scope: all" http://127.0.0.1:4810/admin/shutdown
# or, with Bun: bun run stop
```

Leave out `x-console-scope: all` to stop only the web server; agents keep running in the
engine host and the next start reattaches to them.

State (agent history, routines, config) is written to `state/` by default. Set `STATE_DIR`
to put it elsewhere. It is git-ignored and never needs to be committed.

### After an unexpected shutdown

Start the console again with the same `STATE_DIR`. A surviving engine host keeps running
and the web server reconnects. A new host resumes interrupted interactive turns once it
has a web endpoint. It requests a continuation using the native session when available,
plus the saved summary and recent messages. It then delivers queued messages in order,
using the usual batching. Settings restarts and upgrades still use the updater checkpoint.

The host saves active turns, image references, queues and retry counts together in
`tree.json`. Protect this directory like the chat history. Recovery starts with turns
saved by this version. Idle and finished chats, archived agents, explicit stops and
unattended routine runs do not automatically resume after a crash. A full `--stop`
ends active work. Use Settings to restart and continue it.

After two interrupted recovery attempts, or when a question, permission or potentially
state-changing tool is unresolved, the chat shows a recovery error and holds its queue.
Review the transcript, files and any external effects, remove unwanted queued messages,
then send instructions to continue. Old permission cards cannot authorize a new process.
The console never resends a recorded tool call. A crash can precede a provider reporting
an action or a disk accepting a write, so external effects cannot be guaranteed exactly
once. Streaming fragments and unsaved data may be lost. Recovery requires intact state
and a working engine.

### Run as a user service

Example service definitions in [`contrib/service/`](contrib/service) keep the console running
across logouts (Linux) and reboots. Each one starts the release binary, restarts the web
server if it crashes (the engine host and its agents keep running, and the new web server
reattaches), and writes logs to a file. A clean stop (`agent-console --stop`) is not restarted.
Build first with `cargo build --release`.

- **Linux (systemd user unit):** edit the paths in `agent-console.service` if your clone is
  not `~/agent-console`, then
  ```sh
  cp contrib/service/agent-console.service ~/.config/systemd/user/
  systemctl --user daemon-reload && systemctl --user enable --now agent-console
  loginctl enable-linger "$USER"     # keep running after logout, start at boot
  ```
  Logs: `~/.local/state/agent-console/console.log`.
- **macOS (LaunchAgent, starts at login):**
  ```sh
  sed "s#/Users/YOU#$HOME#g" contrib/service/dev.agent-console.plist > ~/Library/LaunchAgents/dev.agent-console.plist
  launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.agent-console.plist
  ```
  The plist assumes the clone is `~/agent-console`; edit it if not. Logs:
  `~/Library/Logs/agent-console.log`. To remove it:
  `launchctl bootout gui/$(id -u)/dev.agent-console`, then `agent-console --stop`.
- **Windows (scheduled task at logon):**
  `powershell -ExecutionPolicy Bypass -File contrib\service\install-windows-task.ps1`
  (`-Uninstall` removes it). Logs: `state\console.log`.

Service managers do not read your shell profile, so make sure the engine CLIs (`claude`,
`grok`) are on the `PATH` set in the service file. The engine host always logs to
`<STATE_DIR>/host.log`.

### Development

```sh
bun run dev        # rebuilds and hot-reloads the server; engine sessions survive
bun run check      # typecheck (tsc) and lint (oxlint)
cargo test         # Rust unit and integration tests
bun test           # websocket end-to-end tests against the release binary
bun run e2e        # Playwright suite, only ever inside a locked-down Docker container
```

### Configuration

Environment variables: `PORT` (4810), `HOST` (127.0.0.1), `STATE_DIR` (`state/`),
`STATIC_DIR`, `AGENT_CWD` (base for the default projects folder), `ENGINES`
(`claude,codex,grok,omp,mock`), `CLAUDE_BIN`, `CODEX_BIN`, `GROK_BIN`, `OMP_BIN`, `AI_GATEWAY_API_KEY`, `ENGINE_ENV_UNSET` (variables removed from engine processes; see
below), `IDLE_MINUTES`, `RUST_LOG`. See
[PROGRESS.md](PROGRESS.md) for the full list and for design notes on the engine host,
reconnect protocol, routines and context compaction.

### Projects folder

In **Settings > General > Projects folder**, enter an absolute path on the host
(such as `F:\Projects` or `/home/me/projects`) and choose **Save**. Use a
drive-letter path on Windows. The console creates missing directories and
checks read and write access. Failed changes leave the current selection in
place. **Reset** returns to `PROJECTS_DIR` or, when unset, the parent of
`AGENT_CWD` (the launch directory if `AGENT_CWD` is unset).

The host saves the override in `STATE_DIR/projects-dir.json` and updates open
clients immediately. Both workspaces share it. `list_projects`, relative
project names, new projects and new Git worktrees use this folder. Even for a
repo elsewhere, new worktrees go under `<repo>-worktrees/<agent>-<title>` in
the selected folder. Existing files, agents and worktrees stay where they are.
Use an absolute path to select an older checkout. A creation already underway
finishes in the folder it started with.

Ask a top-level agent to check or change the folder with `get_projects_dir`
or `set_projects_dir` (`{"path":"F:\\Projects"}` or `{"reset":true}`).
Authenticated external MCP clients have the same control. Children and routine
runs can read the setting only. The local Settings API uses `GET` and `POST`
at `/admin/projects-dir`. POST requires JSON with the same arguments and
`X-Console-Admin: 1`. Browser calls must come from the console origin.

### Google Antigravity (opt in)

The Rust console can run native `agy acp` over stdio. Add `antigravity` to the
engine host's `ENGINES` list only when authorized to use Google. `AGY_BIN`
overrides `agy`. Enabling this engine can run `agy models` during discovery.
While the console is visible, the host can also run `agy usage` to read
account limits. Open tabs share a five-minute cache. Only recognized quota
rows and reset times are shown.
Repeat discovery with Settings > Engines > Google Antigravity > Refresh models.
Pick an exact ID in New or the chat model menu. The model includes effort.

For an authorized Windows instance, edit its **launcher** environment before
starting the engine host. Append `,antigravity` to the existing `ENGINES`
value. If the launcher uses the defaults, these PowerShell settings preserve
the other engines for that process and its children.

```powershell
$env:ENGINES = 'claude,codex,grok,omp,mock,antigravity'
# Optional if agy is outside the host account's PATH
# $env:AGY_BIN = 'C:\path\to\agy.exe'
```

Use a host build containing the native selector fix, under the account
signed in to the CLI. An existing engine host must be restarted through
its launcher for environment changes to take effect. Check that the
instance's `/healthz` lists `antigravity` before refreshing models.
Signing in or reloading the web UI alone leaves a disabled engine disabled.

For example, select `gemini-4-neon-high` with no separate effort. With
split ACP controls the host sets `model` to `gemini-4-neon`, sets
`thought_level` to `high` if needed and checks both values before sending
the first prompt, including on resume. An unavailable or unconfirmed
choice stops startup. No bridge is required for this protocol.

See [isolated testing and mixed Codex/Google children](docs/antigravity.md)
for a mock-only launch, routing examples and error checks.

### The Codex engine

[Codex](https://github.com/openai/codex) runs on your ChatGPT plan. To use it:

1. Install it: `bun add -g @openai/codex` (the console finds it in `~/.bun/bin`, `~/.local/bin` or
   on `PATH`; `CODEX_BIN` points at it explicitly).
2. Sign in once: `codex login` (or `codex login --device-auth` without a browser) and choose
   Sign in with ChatGPT. Settings > Engines shows whether it is signed in. OpenAI keys in the
   console's environment are removed from Codex sessions (`ENGINE_ENV_UNSET`).
   Or use Settings > Engines > Codex > Sign in with ChatGPT.
3. Pick "Codex (OpenAI)" in the New dialog (or move an existing agent from its menu > Engine). The default model is `gpt-6.3-astra`.

**Codex defaults to full permission bypass.** Commands and edits can run without asking
and without a sandbox. Before sending a prompt, turn off **Settings > Engines > Codex:
full permission bypass** or select **Console approvals** in the chat header to route
requests through the console. Select Ask mode for interactive review. The permissions
setting takes effect on the next turn and does not add a sandbox.

Each agent uses one Codex thread over `codex app-server` and resumes by thread ID.
The console provides its tools through the `console` MCP server.

### Account usage

The Codex and Google Antigravity rings in the title bar show the percentage **left**
in the most consumed window of each provider's first quota pool. At 20% used,
the ring is 80% full. Warning colors start at 30% left and turn critical at
10% left. Hover, focus or tap a logo to see which window drives the ring,
other model pools, percentages left and used, and local reset times. A dashed
ring means a current reading is unavailable. Account limits are shared across
chats. Each chat has its own context meter.

### The omp engine and the Vercel AI Gateway

[omp (Oh My Pi)](https://github.com/can1357/oh-my-pi) is an open coding agent that talks to many
model providers. To use it:

1. Install it: `bun install -g @oh-my-pi/pi-coding-agent` (the console finds it in
   `~/.bun/bin`, `%LOCALAPPDATA%\omp`, `~/.local/bin` or on `PATH`; `OMP_BIN` points at it
   explicitly).
2. Add a [Vercel AI Gateway](https://vercel.com/docs/ai-gateway) API key: Settings > Engines >
   omp ("Vercel AI Gateway key"), or `AI_GATEWAY_API_KEY` in the environment that starts the
   console. A key saved in Settings stays on your machine (`state/omp/keys.json`) and wins over
   the variable.
3. Pick "omp (Oh My Pi)" in the New dialog. Search by provider or model, for example
   `neon` or `ergo`. The default is `vercel/anthropic/claude-sonnet-5.5`. You can also
   search in the chat model menus and the fixed default picker.

The console bundles Vercel's public language model catalog for offline browsing.
Use **Settings > Engines > omp > Refresh models** to fetch the current list with
`curl` from `https://ai-gateway.vercel.sh/v1/models`. This uses no Gateway key.
A failed refresh keeps the previous list. Custom providers and Extra omp models
stay separate. Model access and tool support depend on your account and the model.

For MCP `delegate` or `spawn_agent`, use `"engine": "omp"` and
`"model": "vercel/google/gemini-4-neon"` or `"vercel/amazon/ergo-1.0"`.
The native `vercel-ai-gateway/` prefix is also accepted. If omp is missing,
check that the host's `ENGINES` includes `omp` and that it can find the CLI.
Restart the engine host after changing its environment and reconnect MCP clients.

Other OpenAI-compatible providers go in `state/omp/settings.json`:

```json
{
  "default_model": "local/qwen3",
  "providers": [
    { "id": "local", "label": "LM Studio", "kind": "openai",
      "base_url": "http://127.0.0.1:1234/v1",
      "models": [{ "id": "qwen3", "context_window": 32000 }] }
  ]
}
```

Add `"key_env": "MY_PROVIDER_KEY"` for a provider that needs a key (set it in Settings or that
variable). `"kind": "omp", "omp_provider": "anthropic"` uses one of omp's own providers instead.
omp's own subagents can read and search but cannot write files or run commands, so every change
goes through your approval cards. See [PROGRESS.md](PROGRESS.md) for the details.

### Updates and skills

Open **Upgrade** in the sidebar or **Settings > Updates > Upgrade Agent Console**.
Choose Stable or Nightly to check the channel and compare the running build with
the available one. Self-upgrade requires the Rust web server on a fixed port and
its bundled engine host.

- **Wait until idle** stages the build and waits for active agents to finish.
  Cancel the wait from the same dialog. Scheduled upgrades also wait for idle.
- **Upgrade now** can interrupt running tools. Pending approvals and questions
  must be resolved first. The console never answers them for you.

The updater verifies the downloaded archive, saves active turns and queues,
then stops both services. It copies durable local state to
`state/updates/state-backup` before replacing the installation. The snapshot
excludes update artifacts, runtime logs, the host address and symlinks.
Treat it as private because it can contain credentials and transcripts.
The previous installation is kept under `state/updates/backup`.

The browser reconnects to the same chat. Both services must pass the startup
check before the host continues interrupted turns from saved context, then
delivers queued messages in order. If startup fails, the updater puts back
the previous build. Recovery continues the conversation. It cannot restore
a running shell process or undo external actions a tool already performed.

To run the disposable upgrade browser test, use
`bash e2e/run.sh bash e2e/run-inside.sh upgrade.spec.ts`. The fixture uses
a local release archive and mock agents inside the isolated test container.

Skills live as `SKILL.md` folders under `state/skills/` and are shared by every agent (the
Skills tab in the right rail). See [PROGRESS.md](PROGRESS.md) for the details and the
`UPDATE_*` settings.

### Connect a local MCP client

Open the Rust console directly on loopback and go to **Settings > MCP tokens**.
Enter a client name, choose **Generate token**, then **Copy**. Save it in the
client's secret store before closing Settings. Clear the clipboard after use.
The token is shown once. Never paste it into a chat, URL or command history.

Choose Streamable HTTP and use the exact local `/mcp` URL shown in Settings.
Send this header on every request, replacing the placeholder with the saved token.

```http
Authorization: Bearer <YOUR_TOKEN>
```

Only authorize trusted clients. External clients can read conversations, start
agents and approve actions across the console. They have no agent identity.
Omit `x-console-node` and `Origin`. Tools that require an agent caller remain
unavailable. Try `initialize` followed by `tools/call` with `list_agents`.

Use **Revoke** and **Confirm revoke** to block future requests. This does not
cancel work already started. For a lost token, revoke it and generate another.
Up to 100 tokens can be active. The web server stores names, IDs, creation
times and SHA-256 digests in `STATE_DIR/mcp-clients.sqlite3`. It keeps internal
agent credentials separate. Leave `STATE_DIR/mcp-token` alone.

Management requires a direct, same-origin browser with Fetch Metadata support.
Client tokens require a loopback listener and peer. Do not proxy or tunnel the
console. Local applications can send HTTP requests too, so only run the console
on a trusted machine.

### Send files to an agent

In a local Rust console, click **+** beside the message box, paste a screenshot,
or drop files onto the composer. Remove individual files with the **?** on each
chip. Send with or without text. Switching chats keeps drafts separate. Selected
files stay in browser memory until the console confirms delivery or you
reload the page. If confirmation fails, check the chat before sending again.

Attach up to eight files of any type, 8 MiB each and 16 MiB total. Each send
creates a separate `.ac-files-*` folder in the agent's working directory with
a local `.gitignore`. Files remain there for later turns until you delete them
or remove the worktree. Other agents sharing that folder can read them. A
failed send can leave a copy there. Only attach files you intend to share
with the agent and its model provider.

Every attachment includes a relative path. If a web-only upgrade leaves an
older engine host running, the console shows **Files sent by path**. The
agent can open both screenshots and other files from its working directory.

With a current host, the console also sends PNG, JPEG and WebP files up to
4 MiB each as native image input to Codex, Claude,
Grok with image support and omp models marked for vision. For custom omp
models set `"vision": true` in the model definition if supported. Other
files are available by path. Uploads require a loopback server and a
same-origin browser with Fetch Metadata support.

### Inline Markdown and JSON previews

Paste links such as `[Summary](file:///D:/reports/summary.md)` and
`[Index](file:///D:/reports/index.json)` into chat. User messages, replies
and child reports show expandable excerpts, including in older conversations.
Markdown is a limited subset with inert links and images. JSON is indented.
For an unavailable preview, **Choose file for this preview** opens a matching
filename on your device. The copy stays in that card until it leaves the page.
It is never uploaded or saved to chat.

To share exact files with everyone using a loopback Rust console, set
`CONSOLE_DOCUMENT_FILES` in the web server's startup environment. For example
in PowerShell, before starting the web server, run

```powershell
$env:CONSOLE_DOCUMENT_FILES = 'D:\reports\summary.md;D:\reports\index.json'
```

Separate absolute paths with `;` on Windows or `:` elsewhere. Use the same
path spelling and case as the links. The first 64 entries are considered.
Each must be a regular UTF-8 file ending in `.md`, `.markdown` or `.json`,
up to 256 KiB, with no symlinks or junctions. Only share trusted files.
No working folder or screenshot directory is automatically shared.
The web server reads snapshots into memory at startup. Restart the web server
with the updated list and refresh the page to replace or revoke snapshots.

### Inline PNG and MP4 previews

On loopback, agents can show a local PNG by writing `![After](shots/after.png)`
in a reply or calling the `show_image` MCP tool with `path` and optional `alt`.
The host takes a snapshot when it receives the completed message or tool call.
The child chat and its report in the parent chat share the snapshot. Click to
enlarge. This works for new messages and does not rescan old transcripts.

Paths can be absolute or relative to the agent's working folder. To allow other
local screenshot folders, set `CONSOLE_SCREENSHOT_DIRS` on the host to absolute
directories separated by the platform path separator (`;` on Windows, `:` elsewhere).
Use absolute paths for images there. Avoid sensitive folders. Directory traversal,
symlink paths and remote image downloads are blocked. Only an identified agent
can call `show_image`. Markdown in user messages does not attach local files.

Snapshots live in `state/screenshots` by content hash and are visible to users
of this console. They persist independently of worktree and chat cleanup.
Remove a stored snapshot to revoke that copy across all chats. Each PNG is
limited to 8 MiB, 8192 pixels per side and 16 megapixels. The host considers up
to 12 image references per agent message and forwards up to 12 shots per report.

#### Manually registered previews

The web server also supports operator-managed packs of screenshots and clips.
Publish a private pack next to the web executable, outside the static directory.
List every file to keep on each run. For example, from a source checkout with an
installed executable in `bin`, run

```sh
bun tools/chat-previews.ts bin/chat-media.pack e2e/out/desktop.png e2e/out/phone.png clips/play.mp4
```

The tool replaces the pack atomically. The web server checks for changes every
two seconds. Refresh the browser to re-render existing messages. Remove the pack
to revoke all registrations. The optional `CONSOLE_PREVIEW_BUNDLE` setting overrides
the default pack location and also accepts legacy PNG-only JSON bundles.
Use `[Desktop](file:///.../desktop.png)`, `![Desktop](file:///.../desktop.png)`
or `[Clip](D:/clips/play.mp4)` with the original absolute path. Select a PNG
to enlarge it. MP4 playback requires browser support for the clip's codec.
Remote images remain links. Browsers must send same-origin Fetch Metadata headers.

The pack contains the actual snapshots. Keep it in a trusted private directory
outside source control. Include only media safe for every local console user.
Limits are 8 MiB per PNG (8192 pixels per side and 16 megapixels), 256 MiB per MP4
and 512 MiB per pack. Chat cannot modify a pack. Editing an original file has
no effect until the next publication.

## Security notes

The server listens on `127.0.0.1` only. It is not hardened for exposure to a network or the
internet; if you put a tunnel in front of the webhook endpoint, use a strong secret. Agents
can run commands and edit files on your machine, so review approval cards and keep ask mode
on for anything you do not trust.

## Contributing and feedback

Issues are welcome. They are public, so **only include public information**: no proprietary
code, internal URLs, customer data or secrets. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE) © 2026 Shannon Archer
