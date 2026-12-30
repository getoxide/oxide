# Contributing to Oxide

Thanks for your interest! This guide covers how changes flow into the repo, and how to run the checks locally. Build prerequisites are in the [README](README.md#build-from-source). The domain language (Project, Terminal, Command block…) is in [GLOSSARY.md](GLOSSARY.md): please use it in code, issues and PRs.

By participating you agree to the [Code of Conduct](CODE_OF_CONDUCT.md).

## Branch model

The full rules are in [docs/agents/git-workflow.md](docs/agents/git-workflow.md). In short:

- `main` is the only long-lived branch and the default. Nobody pushes to it directly.
- **Branch from `main`**: `git fetch origin && git switch -c <type>/<slug> origin/main`. Here `<type>` is `feat`, `fix`, `docs`, `chore`, `refactor`, `test` or `research`. Include the issue number when there is one, e.g. `feat/42-terminal-surface`.
- **Open PRs against `main`** (`gh pr create --base main`). PRs are squash-merged.
- Put `Closes #<id>` in the PR body. `main` is the default branch, so the issue closes when the PR merges.

## Local checks

One cross-platform command runs what the pull request lanes of CI run on your OS, with the same commands (it works in PowerShell too). The CI workflow (`.github/workflows/ci.yml`) runs these lanes on every pull request, and its `gate` job is the one required check.

```sh
node tools/check.mjs        # everything the PR lanes run on this OS
node tools/check.mjs fast   # rustfmt and the text/tooling checks, in seconds
node tools/check.mjs windows # macOS or Linux: cross-compile for Windows and run Clippy
```

The full tier runs formatting, the platform-layer, process-builder, crate-dependency and unique-ADR-number checks, the tooling tests, Clippy, the Rust tests, and this OS's release build. It prints what it can't run here and why (for example the macOS build on Windows, or cargo-deny, which CI installs), and lists every failed command at the end so you can rerun it directly.

The Rust tests run with [cargo-nextest](https://nexte.st), as in CI. Install it once with `cargo install --locked cargo-nextest`.

Every job, why it exists and its local command are in [docs/devops.md](docs/devops.md#ci-jobs).

**OS-specific code and feature parity.** Code that needs an API existing on one operating system only, or that behaves differently per OS, goes in `crates/oxide-platform`: a contract module at the crate root (`src/fs.rs`, `src/process.rs`, `src/system.rs`, `src/terminal.rs`, `src/env.rs`) declares and documents each function once, and one private implementation per OS (`src/imp/macos/`, `src/imp/linux/`, `src/imp/windows/`, sharing `src/imp/posix/`) provides it; shared code calls the contract. A value that only differs per OS (a shell name, a flag) is written with the expression form `if cfg!(windows) { .. } else { .. }`, which every OS compiles. `node tools/checks/platform-layer.mjs` (in `fast`) fails otherwise, and when the implementations stop matching. The Windows implementation can't be compiled by a Mac compiler, so after changing `crates/oxide-platform/src/imp/windows/` or a contract run `node tools/check.mjs windows` (it needs [cargo-xwin](https://github.com/rust-cross/cargo-xwin) and LLVM: `cargo install --locked cargo-xwin`, `brew install llvm`); the full check reminds you when you haven't. Every user-facing feature must also ship with full behavioural parity across macOS, Linux, and Windows in the same PR — no silent no-op stubs, and OS-branching logic must be parameterized so unit tests exercise all three OSes on every host. See [ADR-0031](docs/adr/0031-platform-layer-and-cross-platform-parity.md) and the parity checklist in [docs/platform-parity.md](docs/platform-parity.md).

The security rules the checks enforce (no `unwrap` on outside data, documented `unsafe`, `git` and `gh` only through the hardened builders, no HTML sinks) are in [ADR-0016](docs/adr/0016-security-boundaries.md).

Before every commit, `node tools/check.mjs fast` is enough. To run it automatically, add it to `.git/hooks/pre-commit` yourself; the repository doesn't install hooks, and CI is the authority.

The pipeline's decisions (which lanes a change needs, the merge gate, PR titles, release versions, release notes, Dependabot auto-merge) live as pure functions in `tools/ci/policy.mjs`, with a command-line wrapper in `tools/ci/cli.mjs`. `node --test "tools/**/*.test.mjs"` runs all the tooling tests.

### Development data folder

A development build (`cargo run -p oxide-app`) keeps its data in `~/.oxide-dev`, not in `~/.oxide`, so it can run beside the installed Oxide, even from one of its Terminals, without touching its database, session, preferences or shells. It starts empty; Projects come back through the usual scan. To use another folder for one run (for example an empty one, to see a first launch), set `OXIDE_HOME` to an absolute path of a folder that is missing, empty or a copy of an Oxide data folder: `OXIDE_HOME=/tmp/oxide-first-launch cargo run -p oxide-app`. Any other folder, and the installed Oxide's `~/.oxide`, is ignored, because Oxide makes its data folder private to you. A release-profile build (`cargo run --release`) is not a development build: it uses `~/.oxide` like the installed app. To reset, quit the build and delete the folder. A release build always uses `~/.oxide` and ignores `OXIDE_HOME` ([ADR-0016](docs/adr/0016-security-boundaries.md)).

Two Oxide processes on the same folder never end each other's Terminals: a launch only ends the shells left by a run that is no longer alive.

### Trying updates locally

A development build never checks for updates. A debug build (`cargo run -p oxide-app`) can be pointed at a local feed, so the Update button can be tried without a release: set `OXIDE_UPDATE_FEED` to the feed address and `OXIDE_UPDATE_CHANNEL` to `in-app` (or `apt`, `dnf`, `none`). A release build ignores both, and a test keeps their code out of it ([ADR-0016](docs/adr/0016-security-boundaries.md)).

```sh
# a feed that offers 99.0.0 to this platform (the signature is only checked when installing)
mkdir /tmp/oxide-feed && cat > /tmp/oxide-feed/latest.json <<'JSON'
{"version":"99.0.0","pub_date":"2030-01-01T00:00:00Z","platforms":{"darwin-aarch64":{"url":"http://127.0.0.1:8099/x.tar.gz","signature":"test"},"linux-x86_64":{"url":"http://127.0.0.1:8099/x.AppImage","signature":"test"},"windows-x86_64":{"url":"http://127.0.0.1:8099/x.exe","signature":"test"}}}
JSON
(cd /tmp/oxide-feed && python3 -m http.server 8099 &)
OXIDE_UPDATE_CHANNEL=in-app OXIDE_UPDATE_FEED=http://127.0.0.1:8099/latest.json cargo run -p oxide-app
```

Use a version equal to the running one to see no button, and stop the server to see that a failed check shows nothing in the window. The real update key is a `release` environment secret and never leaves it.

### Build times

`node tools/build-times.mjs` times a clean development build of the app and the rebuild after a change to one Surface's drawing code, the Terminal's drawing code and Core (median of three), and prints a Markdown table row with the date and commit. Run it on an idle machine; [issue #880](https://github.com/getoxide/oxide/issues/880) tracks the results. It builds in `target/build-times/`, removed at the end, so your build cache is untouched. The files it changes, and puts back, are listed in `SCENARIOS` at the top of the script: a pull request that moves one updates it.

### Local build disk usage

Development builds and tests omit debug information and enable incremental
compilation. Cargo caches unchanged dependencies, while rustc can reuse work
within changed workspace crates. This reduces repeated compilation without
limiting worker counts. Release settings are unchanged; CI explicitly disables
incremental compilation through its existing environment setting.

The local check runner (`node tools/check.mjs`), release app build
(`node tools/build.mjs`) and direct Cargo commands share the persistent
`target/` directory. Set `CARGO_TARGET_DIR` to use another location; the runners
use that directory directly. Successful and failed runs retain their cache.
Cargo coordinates concurrent compilations using its build-directory lock.
Keep toolchain, feature and compiler settings consistent to maximize reuse.
Development and release builds still require separate artifacts.

App binaries remain in Cargo's standard output directories, such as
`target/release/oxide-app` (and platform packaging directories when bundled).
Extra Cargo build flags can follow `node tools/build.mjs`; `--debug`, `--profile`
and `--target` determine the output directory. The runner prints its exact
location and does not make per-run copies.

The runners check artifact size before and after each compilation or bundle.
Above 12 GiB they warn once per run and retain the reusable cache. Set
`OXIDE_BUILD_BUDGET_GIB` to a positive number to enforce an explicit hard limit
instead. This is a checkpoint between commands, not a filesystem quota: one
command can exceed the budget before returning. Hard-linked files count once.

A persistent incremental cache consumes disk in exchange for less compilation;
these settings do not automatically shrink artifacts from older configurations.
Use `cargo clean` only when deliberately discarding the entire cache and local
build outputs: the next build must recompile dependencies. Close a locally built
Oxide first if Windows reports that its executable is in use. Old
`target/check-artifacts/` snapshots and `.oxide-checks-*` scratch directories
from earlier runners are no longer created and are not automatically deleted.

For a debugging session, `CARGO_PROFILE_DEV_DEBUG=line-tables-only` restores
file and line information in backtraces, or `CARGO_PROFILE_DEV_DEBUG=2` restores
full debugger information. `CARGO_INCREMENTAL=0` disables incremental caching.
Changing these settings can require recompilation; debug builds normally omit
source locations and local-variable information.

### Live language-install tests

Language support is downloaded only after the user presses Install, and CI never touches the network for it. The live tests download the real language servers and are `#[ignore]`d. Run them by hand when you change the pinned downloads:

```sh
cargo test -p oxide-core --test language_install_live -- --ignored
```

## Issues and triage

Use the issue forms ([bug report](https://github.com/getoxide/oxide/issues/new?template=bug_report.yml), [feature request](https://github.com/getoxide/oxide/issues/new?template=feature_request.yml)). New issues get `needs-triage`, and the maintainer moves them on to `needs-info`, `ready-for-agent`, `ready-for-human` or `wontfix` (see [docs/agents/triage-labels.md](docs/agents/triage-labels.md)). Report security problems privately as described in [SECURITY.md](SECURITY.md), not in an issue.

## Dependencies and supply-chain policy

**Dependabot** (`.github/dependabot.yml`) watches Cargo, GitHub Actions and the Rust toolchain every Monday at 07:00 (Europe/Rome). Version updates wait out a cooldown first, so a broken or hijacked release is usually pulled before it reaches us: 3 days for patches, 7 for minors and 14 for majors (7 flat for Actions and the toolchain). Security updates skip the cooldown. Related packages move together in groups (`gpui-kit`, `actions`), and the remaining minor and patch updates share one group per ecosystem. Titles are `chore(deps): …` or `chore(deps-dev): …`, with the `dependencies` label.

**Auto-merge.** The *Dependabot auto-merge* workflow acts only on PRs authored by `dependabot[bot]`. `dependabotDecision` in `tools/ci/policy.mjs` decides: patches, and minors of packages at 1.0 or later, may auto-merge (squash) once `gate` is green. Majors, 0.x minors, 0.0.x patches, the `gpui-kit` group, and anything unreadable get the `manual-review` label and a comment. Auto-merge needs a GitHub App installed only on this repository (Contents, Pull requests and Workflows: read and write), whose ID and private key are the **Dependabot** secrets `AUTOMERGE_APP_ID` and `AUTOMERGE_APP_PRIVATE_KEY`. The App token is needed because a merge made with `GITHUB_TOKEN` triggers no `main` run, so the commit would never get a `gate` result. Without those secrets the workflow only labels and comments, and you merge by hand.

**Updating `gpui-kit`.** The command line's moving cursor (`crates/oxide-terminal-ui/src/command_cursor.rs`) leans on parts of `gpui-kit` that no compiler or test guards, so recheck them by reading the new source and watching the cursor slide in the running app:

- `editor_style` is a copy of the style `Input` sets on its field (`input/input.rs` in `gpui-component`). The field's style can't be read back, so a colour that drifts is only seen while the cursor moves.
- `prepaint_caret_geometry` is `#[doc(hidden)]`.
- The order of the drawing passes: the cursor's prepaint runs after the field's prepaint and before its paint, to hide the field's caret for that frame, and its paint runs after the field's, to read how far the field scrolled.

**Licences, sources and advisories.** `deny.toml` is the policy: a licence allowlist (MPL-2.0 and Unlicense are allowed with a stated reason), wildcard versions denied, crates.io as the only source. The `supply-chain` CI job runs `cargo deny check bans licenses sources`, and dependency review rejects new high or critical advisories. The daily *Advisories* workflow runs `cargo deny check advisories` over the whole tree and opens, or comments on, one `needs-triage` issue when it fails. It is not a PR check, so a new advisory against an untouched crate never blocks unrelated work. Run `cargo deny check` locally (`cargo install --locked cargo-deny`).

## Coding agents

Oxide is developed with coding agents. [AGENTS.md](AGENTS.md) is the single source of instructions for them. The agent docs live in [docs/agents/](docs/agents/). The repository holds no skills: the workflow skills AGENTS.md names (such as `/ask`) come from the agent's own setup, and the files in `docs/agents/` tell them how this repo's issue tracker, labels and domain docs work. Human contributors follow the same branch model and checks.

[docs/design-guide-assessment.md](docs/design-guide-assessment.md) compares Oxide's design docs with the [Software Project Design guide](https://github.com/Marco-Picone-Teaching/iot-software-project-design) and lists, boundary by boundary, where the docs are silent and an agent would be guessing.


## Releasing Oxide

Only the two Release Managers, `cavallinilorenzo` and `itsmrma`, release. In short: merge a `chore(release): vX.Y.Z` PR (bump `Cargo.toml` and `Cargo.lock` with `node tools/ci/cli.mjs bump X.Y.Z`), wait for `gate` on the `main` run, push an annotated `vX.Y.Z` tag, approve the `release` deployment, smoke test the draft, then click Publish. The pipeline builds and signs every platform (macOS, Windows x64 and arm64, Linux x64 and arm64) from scratch and creates a **draft**; nothing reaches users until a Release Manager publishes it. Rollback is rolling forward with a patch release.

The full runbook, the roles and how they are enforced, the signing secrets and the rehearsal procedure are in [docs/devops.md](docs/devops.md#release-runbook). The decisions behind them are in [ADR-0008](docs/adr/0008-continuous-delivery-with-human-published-releases.md).
