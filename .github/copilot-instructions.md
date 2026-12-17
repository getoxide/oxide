# Copilot instructions for Oxide

## Repository shape and architecture

Oxide is a pure-Rust native desktop application built with GPUI and `gpui-kit`. The Rust workspace contains:

- `crates/oxide-platform`: the platform layer (ADR-0031). The only crate with OS-specific code (`src/imp/{macos,linux,windows,posix}/`) behind root contract modules (`fs`, `process`, `system`, `terminal`, `env`), plus the primitives every child process goes through: process groups and Job Objects, the live-process registry, command lookup, bounded line reading, lock recovery and diagnostics (ADR-0016). It depends on no other Oxide crate.
- `crates/oxide-core`: headless application and domain logic. It owns Projects, persistence (SQLite), Terminals and their shells, files, Git/GitHub integration, language servers and background work. Keep this crate independent of GPUI and UI crates so its behavior can be tested headlessly.
- `crates/oxide-ui`: the UI foundation every capability builds on (ADR-0036): theme, assets and fonts, the Core bridge, UI storage and typed preferences, shortcuts and menus, link opening, the update glue, generic widgets and drag payloads.
- `crates/oxide-code`: the Code workspace's logic that does not draw (editing rules, snippets, symbol navigation, workspace edits and the language server protocol client). No UI dependency.
- One UI crate per capability, each depending only on `oxide-ui`, Core and UI-free crates, never on a sibling: `crates/oxide-terminal-ui` (the Terminal session model and view, grid and Command block drawing, the New Terminal picker), `crates/oxide-code-ui` (the Code workspace and Files view, language server adapter, previews), `crates/oxide-github-ui` (the Issues and Pull request Surfaces and the GitHub-only widgets), `crates/oxide-settings-ui` and `crates/oxide-footer-ui`.
- `crates/oxide-app`: the shell of the native GPUI + `gpui-kit` desktop app: start-up, windows, the `workspace/` that composes the capabilities and the sidebar, the command palette, `shared/` and the platform window chrome in `platform_ui/`. Put a capability's state, rules and views in its own crate, not here.

The normal flow is `oxide-app` view -> `bridge::run_core` / `bridge::bridge_channel` -> `oxide_core::Core` -> Git/GitHub/filesystem/LSP/process services. Blocking filesystem, Git, network, and process work runs on GPUI's background executor or dedicated worker threads off the UI thread, and external processes are tracked by the process registry in `oxide-platform`. Core persists application state in SQLite (`~/.oxide/oxide.db`), while UI state and preferences persist in `~/.oxide/ui-state.json` via `UiStorage`.

Use the vocabulary in `GLOSSARY.md` (especially Project, Terminal, Command block, and Surface) and check relevant decisions in `docs/adr/` before changing cross-cutting behavior.

## Commands

Prerequisites are the pinned Rust toolchain from `rust-toolchain.toml` (with `cargo-nextest` for the full test runner), Node.js 22 (for `tools/check.mjs` and tooling tests; no npm install required), CMake, and platform GPUI build dependencies (see `README.md#build-from-source`).

Preferred CI-equivalent checks:

```sh
node tools/check.mjs       # all PR-lane checks available on this OS
node tools/check.mjs fast  # rustfmt, process-builders, platform-layer, and adr-numbers checks
node tools/check.mjs windows # macOS/Linux: cross-compile clippy for Windows
```

The full runner uses `cargo-nextest`; install it once if needed:

```sh
cargo install --locked cargo-nextest
```

Individual checks:

```sh
cargo fmt --all --check
node tools/checks/process-builders.mjs
node tools/checks/platform-layer.mjs
node tools/checks/adr-numbers.mjs
node --test "tools/**/*.test.mjs"
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo nextest run --locked --workspace
cargo build --release --locked -p oxide-app
```

Run a single Rust test by package/test target and name:

```sh
cargo test -p oxide-core test_name
cargo nextest run -p oxide-core -E 'test(test_name)'
cargo nextest run -p oxide-code-ui --test ui_integration
cargo nextest run -p oxide-app --test ui_integration
```

Run the app in development mode:

```sh
cargo run -p oxide-app
```

## Codebase conventions

- Treat `oxide-core` as the source of application behavior. Keep `oxide-core` independent of `gpui-kit` and UI state.
- Use Core's headless tests for deterministic behavior (real shells on PTYs, a fake `gh`, temporary repositories), and use `#[gpui_kit::test]` integration tests for UI flows and layout regressions (a capability's tests live in its crate's `tests/`; flows across capabilities stay in `crates/oxide-app/tests/ui_integration.rs`). Do not make ordinary tests depend on installed external tools, logins, network access, or secrets.
- Keep blocking filesystem, Git, network, and process work off the GPUI UI thread by using `bridge::run_core` or `bridge::bridge_channel`. Follow the existing process-registry patterns for work that needs cancellation.
- Keep OS-specific APIs and behavior inside `crates/oxide-platform` and maintain full behavioural parity across macOS, Linux, and Windows in the same PR (`ADR-0031`, `docs/platform-parity.md`): use `if cfg!(windows) { .. } else { .. }` only for simple OS-dependent values, do not ship silent no-op stubs in `oxide-platform`, parameterize OS-branching logic so unit tests exercise all three OSes on every host, and check the cross-platform hazard checklist before opening a PR.
- `tools/ci/policy.mjs` is the source of truth for CI lane selection, gate evaluation, PR-title validation, release version alignment, and related pipeline policy. Change its pure functions and tests together rather than encoding policy only in workflow YAML.
- Use the repository branch model: branch from `main` with a type such as `feat`, `fix`, `docs`, `chore`, `refactor`, `test`, or `research`; open PRs against `main`; use Conventional Commit PR titles; include `Closes #<id>` when a change addresses an issue. Do not push directly to `main` or create release tags.

For CI, workflow changes, release work, or changes to checks, read `docs/devops.md` and the relevant files under `docs/agents/` before editing.
