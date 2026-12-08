# Changelog

All notable changes to Agent Console. Nightly builds are tagged `nightly-v<version>`
on the `nightly` branch.

## [0.1.1] - 2026-12-07 (nightly)

### Fixed
- Declared the minimum supported Rust version (`rust-version = "1.95"` in Cargo.toml) and
  added `rust-toolchain.toml` pinning 1.95, so an older default stable toolchain gets the
  right compiler automatically instead of failing on a dependency (#6).
- README requirements now state Rust 1.95 or newer.
