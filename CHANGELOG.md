# Changelog

All notable changes to Agent Console. Nightly builds are tagged `nightly-v<version>`
on the `nightly` branch.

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
