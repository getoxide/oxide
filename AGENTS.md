## Agent skills

Workflow: see `/ask`. Before verifying or reviewing, read `docs/agents/engineering.md`.

### Issue tracker

Issues live in GitHub Issues for `getoxide/oxide` (via the `gh` CLI). See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.

### Workflow and PRs

- Claim assigned tickets via `gh issue edit <id> --add-assignee @me`.
- Branching model: trunk-based, `main` is the only long-lived branch. Never commit or push directly to it. Branch off `main` and open the Pull Request with `--base main`. Full rules in `docs/agents/git-workflow.md`.
- Put `Closes #<id>` in the PR body: `main` is the repo's default branch, so GitHub links the PR to the issue and closes it on merge. No manual `gh issue close` needed.

### Layout

Rust crates: `crates/oxide-platform` (OS-specific code and the process, lock and diagnostics primitives), `crates/oxide-core` (Projects, storage, terminals, files, Git, GitHub, language servers, in-app updates; no UI dependency), `crates/oxide-code` (the Code workspace's rules that do not draw: comments and line commands, indentation and pairs, snippets, symbol navigation, a language server's workspace edits, the language server protocol client with no I/O; no UI dependency), `crates/oxide-github-ui` (the Issues and Pull request Surfaces, the per-Project GitHub cache and the GitHub-only widgets: timeline, people, reactions, avatars, state badges, detail tabs, split button, search field, back swipe, Markdown editor and the link drag; depends only on `oxide-ui` and Core), `crates/oxide-code-ui` (the Code workspace: the Files view, the multi-tab Code workbench, the language server adapter (completions, diagnostics, editing rules for the editor component) and the previews; depends only on `oxide-ui`, `oxide-code` and Core) and `crates/oxide-app` (the native GPUI + `gpui-kit` desktop app, grouped into `theme/`, `shortcuts/`, `workspace/`, `projects/`, `terminal/`, `settings/`, `footer/`, `preferences/`, `shared/`, `updates.rs` (the window side of in-app updates), and `platform_ui/`). Every UI preference is read and written through `preferences/`; `settings/` and `footer/` use only it, the shared UI (theme, assets, shortcuts, shared widgets, the Core bridge, the update glue) and Core, and the shell passes the Footer what it shows of the Terminals. A large view is split in two (ADR-0036): in `terminal/`, `model/` is the session's state and rules as a plain struct that needs no window, and `session_view.rs` with `session_view/` is the view that owns it (input, focus, scrolling, selection and drawing). The Code workspace in `oxide-code-ui` follows the same split: `workbench/model.rs` is its state and rules as a plain struct that needs no window, and `workbench.rs` with the rest of `workbench/` is the view that owns it (input, focus, popovers, the split drag and drawing). In `oxide-github-ui`, in `issues/`, `model/` is the list, the open issue and the new issue form, with the navigation between them, and `surface.rs` with `surface/` is the view (`list*`, `detail*` with `actions.rs` for the timeline and header actions, and `compose*`). The Pull request Surface in `pull_requests/` follows it too: `model/` is its state and rules, and `surface.rs` with `surface/` is the view that owns it, one file per part for behaviour (`list.rs`, `detail.rs`, `merge.rs`, `compose.rs`) and one for its drawing (`*_view.rs`). In `oxide-core`, `lib.rs` only declares `Core`, with its construction and shutdown; each area's operations are an `impl Core` in that area's module (`projects.rs`, `terminal.rs`, `files.rs`, `git.rs`, `github/operations.rs`, `language_server.rs`, `updates.rs` (with `updates/package.rs` for the feed and download and `updates/signature.rs` for the signature check), `ssh_hosts.rs` and `ssh_upload.rs` for SSH, `system.rs`). Parsing that does not draw sits under its area: `terminal/blocks.rs` (Command blocks from the shell-integration markers) and `github/templates.rs` (issue templates). `assets/` holds the app icon masters and palette tokens; `crates/oxide-ui/assets/` the embedded fonts and SVG/agent/file icons. Oxide has Projects and plain Terminals only (ADR-0018): do not reintroduce the vocabulary of the removed features (Thread, Provider, agent sessions, approvals, worktrees, Project Services).

### OS-specific code and cross-platform parity

Code that needs an API existing on one OS only (`#[cfg(windows)]`, `unix`, `target_os`, `std::os::*`, `libc`, `windows-sys`, `objc2`), or that behaves differently per OS, goes in `crates/oxide-platform`, in three levels: declare and document the function once in its contract module at the crate root (`src/fs.rs`, `process.rs`, `system.rs`, `terminal.rs`, `env.rs`), implement it with the same signature in each of `src/imp/macos/`, `src/imp/linux/` and `src/imp/windows/` (or `src/imp/posix/` for the two Unix ones), and call the contract. Code that is the same on every OS sits beside the contract. A value that only differs per OS (a shell name, a flag, a suffix) uses `if cfg!(windows) { .. } else { .. }` anywhere. `node tools/checks/platform-layer.mjs` (part of `node tools/check.mjs fast`) enforces it against a baseline that only shrinks. After changing `crates/oxide-platform/src/imp/windows/` or a contract, run `node tools/check.mjs windows` on macOS or Linux.

Every user-facing feature must ship with **full behavioural parity across macOS, Linux, and Windows in the same PR** ([ADR-0031](docs/adr/0031-platform-layer-and-cross-platform-parity.md); parity contract, matrix, and hazard checklist in [docs/platform-parity.md](docs/platform-parity.md)): no silent no-op stubs in `oxide-platform`, parameterize OS-branching logic so unit tests run macOS, Linux, and Windows cases on every host, and cover new behaviour with cross-platform contract, Core, and `#[gpui_kit::test]` tests without OS-skipping assertions.

### Checks

Verify your work the way CI does: `node tools/check.mjs` runs what the PR lanes run on this OS, and `node tools/check.mjs fast` runs rustfmt, `platform-layer`, `process-builders`, `crate-dependencies` (dependency direction, ADR-0036), `adr-numbers` (unique ADR numbers; format in `docs/adr/README.md`), and `maintainer-scripts`. It needs `cargo-nextest` (`cargo install --locked cargo-nextest`). Pipeline decisions live in `tools/ci/policy.mjs`; change them test-first in `tools/ci/policy.test.mjs`. See CONTRIBUTING's "Local checks". Read [docs/devops.md](docs/devops.md) before changing a workflow, a CI check or the release process: it has every job, its reason and the release runbook. Security rules that review and CI check against are in [ADR-0016](docs/adr/0016-security-boundaries.md): read it before adding a process, a file access or an `unsafe` block.
