# Engineering config

Read by `/verify`, `/judge`, `/build`, `/ship`, `/ui` and `/release`.

## Risk

- floor: medium
- sensitive: no
- high-risk paths:
  - `.github/workflows/**`, `tools/ci/**`, `deny.toml`: CI gate, supply chain and release pipeline (read `docs/devops.md` first)
  - `crates/oxide-core/src/updates.rs`, `crates/oxide-core/src/updates/**`, `crates/oxide-app/linux/**`: in-app update check, download and signature verification, and Linux maintainer scripts (ADR-0016, ADR-0021)
  - `crates/oxide-platform/**`: the only place with OS-specific code, `unsafe` and signals to processes, and home of the process, locking and diagnostics primitives every child process goes through; the Windows implementation can't be compiled by a Mac compiler, so run `node tools/check.mjs windows` (ADR-0016, ADR-0031)
  - `crates/oxide-ui/src/shortcuts/**`, `crates/oxide-app/src/platform_ui/**`, `crates/oxide-terminal-ui/**`: OS-sensitive UI boundaries (shortcuts & Terminal priority, non-macOS titlebar/menu bar, ConPTY input, gestures); verify full macOS/Linux/Windows parity against `docs/platform-parity.md` (ADR-0031)
  - `crates/oxide-core/**`: Projects, the shells Core owns, files, Git and GitHub, and the database migrations (ADR-0016, ADR-0018)
  - `Cargo.lock`: dependency changes

## Recipe

- setup: install `cargo-nextest` (`cargo install --locked cargo-nextest`); an `oxide-core` test (`language_server_transports_unsaved_diagnostics_and_completion`) runs a fixture language server with the command `python`, so a modern `python` must be on the PATH, not only `python3` (macOS ships only `python3`: symlink it into a directory on the PATH). Without it `rust-test` fails with "Pyright is not installed", which is misleading
- checks:
  - `node tools/check.mjs fast` (rustfmt, platform-layer, process-builders, crate-dependencies, maintainer-scripts, adr-numbers)
  - `node tools/check.mjs` (everything the PR lanes run on this OS: fast checks, tooling tests, Clippy, Rust + GPUI tests, release build)
- run: `cargo run -p oxide-app`, a native GPUI desktop window
- exercise: Core through the `oxide-core` Rust tests (real shells on PTYs, a fake `gh`, temporary repositories); the UI through `#[gpui_kit::test]` integration tests (a capability's in its crate's `tests/`, such as `crates/oxide-code-ui/tests/ui_integration.rs`; flows across capabilities in `crates/oxide-app/tests/ui_integration.rs`) and by running the app
- screenshots: none automated; capture the app window by hand (see `/ship` for upload)
- test data: fixtures in the test suites; use synthetic Projects and temporary folders, never real ones

## Review

- second_opinion: none

## Release

- release: agents and Release Managers may tag releases and open draft releases; the `release` environment still requires Release Manager approval; the runbook is in `docs/devops.md` (ADR 0008)
