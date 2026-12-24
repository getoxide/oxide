## Docs & Guardrails

- **Workflow**: `/ask`. Read `docs/agents/engineering.md` before verifying or reviewing.
- **Domain**: single-context `GLOSSARY.md` + `docs/adr/` (`docs/agents/domain.md`). Projects & plain Terminals only (ADR-0018); never reintroduce Thread, Provider, agent sessions, approvals, worktrees, or Project Services.
- **Issues**: `getoxide/oxide` via `gh` (`docs/agents/issue-tracker.md`). Triage labels: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix` (`docs/agents/triage-labels.md`).
- **Security**: read `docs/adr/0016-security-boundaries.md` before adding a process, file access, or `unsafe`.
- **CI / releases**: read `docs/devops.md` before changing workflows, checks, or releases.

## Workflow & PRs

- Claim tickets: `gh issue edit <id> --add-assignee @me`. Add `Closes #<id>` to the PR body (auto-closes on merge; no `gh issue close`).
- Trunk-based on `main`: never commit/push to `main`; branch off `main` and open PRs with `--base main` (`docs/agents/git-workflow.md`).

## Layout

Crates under `crates/` (ADR-0036):
- `oxide-platform`: OS-specific code; process/lock/diagnostics primitives.
- `oxide-core`: headless `Core` (no UI); `lib.rs` declares `Core`, area modules hold `impl Core` and non-drawing parsers.
- `oxide-code`: UI-free Code workspace rules and I/O-free LSP client.
- `oxide-ui`: theme, `assets/`, shortcuts, shared widgets, Core bridge, typed `preferences/`, update glue.
- Capability UI (`oxide-terminal-ui`, `oxide-github-ui`, `oxide-code-ui`, `oxide-settings-ui`, `oxide-footer-ui`): depend only on `oxide-ui`, `oxide-core`, and UI-free crates — never siblings or `oxide-app`.
- `oxide-app`: shell (startup, windows, `workspace/`, command palette, `shared/`, `platform_ui/`); no capability state/rules/views (exception: `workspace/shell/sidebar.rs`, moving to `oxide-terminal-ui`).
- Root `assets/`: app icon masters and palette tokens.
- Large views split into a plain windowless `model` (state/rules) and an owning view (input, focus, scroll, drawing).

## OS-Specific Code & Parity

- OS-only APIs (`#[cfg(windows)]`, `unix`, `target_os`, `std::os::*`, `libc`, `windows-sys`, `objc2`) and OS-divergent behavior live in `crates/oxide-platform`: declare/doc in `src/{fs,process,system,terminal,env}.rs`, implement identically in `src/imp/{macos,linux,windows}/` (or `imp/posix/`), call contract. Shared code sits beside contract. Simple OS values may use `if cfg!(windows) { .. } else { .. }` anywhere.
- `platform-layer` enforces this (baseline only shrinks). After changing `imp/windows/` or a contract, run `node tools/check.mjs windows` (macOS/Linux).
- Full macOS/Linux/Windows parity in the same PR (ADR-0031, `docs/platform-parity.md`): no silent no-op stubs in `oxide-platform`; parameterize OS-branching logic to test all 3 OSes on every host; add contract, Core, and `#[gpui_kit::test]` tests without OS-skipping assertions.

## Checks

- `node tools/check.mjs`: PR-lane checks (needs `cargo-nextest`; see `CONTRIBUTING.md` "Local checks").
- `node tools/check.mjs fast`: `rustfmt`, `platform-layer`, `process-builders`, `crate-dependencies` (ADR-0036), `adr-numbers` (`docs/adr/README.md`), `maintainer-scripts`.
- CI policy: edit `tools/ci/policy.mjs` test-first via `tools/ci/policy.test.mjs`.
