# Changelog

All notable changes to Agent Console. Nightly builds are tagged `nightly-v<version>`
on the `nightly` branch.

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
