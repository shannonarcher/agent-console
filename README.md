# Agent Console

A desktop console for running a hierarchy of Claude Code agents, Grok-Bot style.

You talk to a **Main** agent. Main delegates work to child agents (each a real Claude Code
session, optionally in its own git worktree), tracks their tasks, and reports back into its
chat. Children report up the tree, you can step into any of them, and a **routines** system
(cron, one-off, webhook, event and message triggers) lets agents run prompts on a schedule and report back.

> **Status: early and experimental.** Expect rough edges, breaking changes and missing
> features. It runs locally and is built for one person driving their own agents. Feedback is
> very welcome, see [CONTRIBUTING.md](CONTRIBUTING.md).

## What it does

- A tree of agent tabs with token-by-token streaming, approval cards, auto and ask modes,
  persistence and resume.
- A default **Main** bot that delegates, inspects and redirects children, keeps a task
  panel, and raises "needs you" when it is blocked.
- **Sidebar sections**: group top-level agents into named, collapsible sections (drag and
  drop, right-click "Move to section", or the Ctrl+K palette); the layout survives restarts.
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
./target/release/agent-console      # Windows: .	argeteleaseagent-console.exe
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
`STATIC_DIR`, `AGENT_CWD` (default working directory for new agents), `ENGINES`
(`claude,grok,omp,mock`), `CLAUDE_BIN`, `GROK_BIN`, `OMP_BIN`, `AI_GATEWAY_API_KEY`, `ENGINE_ENV_UNSET` (variables removed from engine processes; see
below), `IDLE_MINUTES`, `RUST_LOG`. See
[PROGRESS.md](PROGRESS.md) for the full list and for design notes on the engine host,
reconnect protocol, routines and context compaction.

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
3. Pick "omp (Oh My Pi)" in the New dialog. Models are `provider/model`; the default is
   `vercel/anthropic/claude-sonnet-5.5`. Any gateway model works as `vercel/<creator>/<model>`
   (add favourites under "Extra omp models").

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

Settings > Updates switches between the `stable` and `nightly` channels and checks once a
day for a newer build; a downloaded build is checksum-verified, installed once agents are
between turns, health-checked after the restart, and rolled back if it does not come up.
Skills live as `SKILL.md` folders under `state/skills/` and are shared by every agent (the
Skills tab in the right rail). See [PROGRESS.md](PROGRESS.md) for the details and the
`UPDATE_*` settings.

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