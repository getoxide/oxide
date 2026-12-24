# DevOps guide

How Oxide is checked, built and released, and why each piece exists. The structural decisions are recorded in [ADR-0008](adr/0008-continuous-delivery-with-human-published-releases.md); this guide is the operating manual.

Oxide has **CI** (every pull request and every `main` commit is verified) and **continuous delivery**: every `main` commit is proven releasable, but only a Release Manager turns one into an official release, and publishing stays a human click. There is no continuous deployment.

- [The pipeline](#the-pipeline)
- [Roles and how they are enforced](#roles-and-how-they-are-enforced)
- [CI jobs](#ci-jobs)
- [Lanes](#lanes)
- [Test layers](#test-layers)
- [Release workflows](#release-workflows)
- [Scheduled and automatic workflows](#scheduled-and-automatic-workflows)
- [Release runbook](#release-runbook)
- [Secrets and the fork/PR threat model](#secrets-and-the-forkpr-threat-model)
- [Pinned versions Dependabot can't bump](#pinned-versions-dependabot-cant-bump)
- [What to do with a flaky test](#what-to-do-with-a-flaky-test)
- [GitHub settings](#github-settings)

## The pipeline

```
pull_request ──► CI ─ changes ─┬─ rust-fmt ────────── (Linux)
                               ├─ rust (macos)        Clippy + nextest
                               ├─ rust (windows)      Clippy + nextest
                               ├─ rust (linux)        Clippy + nextest
                               ├─ supply-chain ────── (Linux) deny, dependency review
                               ├─ automation ──────── (Linux) actionlint, zizmor, schemas, tooling tests
                               ├─ pr-title ────────── (Linux)
                               ├─ bundle (macos)      only when packaging inputs change
                               ├─ bundle (windows)    only when packaging inputs change
                               ├─ bundle (windows-arm64), (linux), (linux-arm64)   likewise
                               └─► gate   ◄── the ONE required check

push main / release/** ──► CI, every lane forced on (incl. every bundle) ──► gate on that commit

tag vX.Y.Z  (immutable once pushed)
   └─► Release ─ verify ─► [approval: environment `release`] ─► build macOS, Windows (x64, arm64) and Linux (x64, arm64) ─► [approval] repositories ─► publish DRAFT
                              (refuses a missing update or repository key)                                          (signs .rpm, APT index, DNF archive)   (dmg, exe, AppImage, deb, signed rpm, updater packages, latest.json,
                                                                                                                                                              APT InRelease/Packages/key, dnf-site.tar.gz, notes, checksums; metadata/SBOM as run artifact)
Release Manager reviews and clicks Publish ──► immutable release ──► Verify release (checksums and attestations)
                                                                  └─► [approval: `release`] deploy update site (Cloudflare Workers: `_redirects` + latest stable `rpm/`) ──► update feeds (stable + API) ──► Linux repositories (APT + DNF on updates.getoxide.dev)

daily  ──► Advisories (RustSec) ──► tracking issue on failure
weekly ──► Dependabot ──► auto-merge low-risk / `manual-review`
```

Every decision the pipeline makes (which lanes a change needs, whether the gate passes, whether a PR title is valid, whether a tag matches the versions, the release notes, the Dependabot verdict, the Downloads table) is a pure function in [`tools/ci/policy.mjs`](../tools/ci/policy.mjs) with tests in `policy.test.mjs`. The workflows only gather inputs and act on the answers through [`tools/ci/cli.mjs`](../tools/ci/cli.mjs). YAML can't be unit-tested, so logic doesn't live there. To change a decision, change it test-first in `policy.test.mjs`.

## Roles and how they are enforced

**Release Managers** are `cavallinilorenzo` and `itsmrma`. They alone may approve a release build and publish a release. Everything below enforces that one rule from a different side.

| Control | What it does |
| --- | --- |
| `release` environment | Required reviewers are exactly the two Release Managers. Any signing secret would be readable only by jobs of this environment, so no release is built, and no key is touched, until one of them approves. Deployment refs are limited to `v*` tags, so a workflow edited on a branch can't request the secrets. |
| `release tags` ruleset | `refs/tags/v*` can't be updated or deleted by anyone but the repository admin. Creation stays open to write collaborators. |
| `main protection` ruleset | PR required, required check `gate`, squash only, no force-push, no deletion. The same for `release/**`. |
| `verify` job | Refuses a tag that isn't on `main` or `release/*`, doesn't match `Cargo.toml`, or whose commit has no green `gate`. |
| Draft releases | The pipeline never publishes. A Release Manager reads the draft and clicks Publish. |
| Immutable releases | A published release's tag and assets can't change. |

**Why the tag ruleset can't limit who creates a tag.** Oxide lives in a personal repository: there is only the owner (admin) and collaborators (write), no Maintain role, and ruleset bypass lists take roles, not users. So tag creation can't be restricted to exactly two people. The `release` environment is the binding control: a tag pushed by anyone else just waits for approval that never comes. Moving to an organization would add a Maintain role. Revisit if more collaborators get write access.

**Why self-approval is allowed.** With two Release Managers, strict four-eyes would block every release while one is away. The approval is still a deliberate second act: the approver sees `verify`'s result before the keys unlock.

## CI jobs

The workflow is [`.github/workflows/ci.yml`](../.github/workflows/ci.yml). Triggers: `pull_request`, `push` to `main` and `release/**`, and manual dispatch. The token is read-only by default and each job asks for more only if it needs it. Concurrency is per ref: a new push cancels the superseded PR run, but a `main` run always finishes. Every job has a timeout sized to its normal duration, and every network-dependent step (GitHub API, tool downloads, package indexes, dependency review) has an explicit step timeout of at most 2 minutes and names the failing service on error. Runners are pinned to `ubuntu-24.04`, `macos-26` (Apple Silicon) and `windows-2025`; the shared build also uses `windows-11-arm`, `ubuntu-22.04` and `ubuntu-22.04-arm` (the native Arm runners are free for public repositories).

In the tables, **Blocking** means a red job turns `gate` red. Every job below blocks.

The local runner is `node tools/check.mjs` (everything the PR lanes run on this OS) or `node tools/check.mjs fast` (rustfmt, platform-layer, process-builders, crate-dependencies, adr-numbers, maintainer-scripts). Where a job has no individual command, the entry says so.

Local compilation reuses a persistent Cargo target across runs, with incremental
development builds and no debug information. It warns above 12 GiB; an explicit
`OXIDE_BUILD_BUDGET_GIB` enforces a hard limit. See CONTRIBUTING's "Local build
disk usage" for cache maintenance and output locations. CI keeps its existing
`CARGO_INCREMENTAL=0` setting and release builds keep their existing profiles.

### `changes`

- **What:** lists the PR's changed files through the GitHub API (retrying briefly with a short per-attempt timeout inside a 2-minute step timeout) and calls `lanesFor`, which decides which lanes run.
- **Why:** a docs-only PR shouldn't wait for a Windows build, and a GitHub API outage shouldn't fail `changes` or hang it until the job timeout.
- **When / where:** every run, Linux.
- **Blocking:** yes, indirectly. It fails open: if the GitHub API call still fails after retries, it warns naming the GitHub API and leaves the list absent so every lane runs and `gate` decides normally.
- **Local:** `node tools/ci/cli.mjs lanes <file-with-changed-paths>`.

### `rust-fmt`

- **What:** `cargo fmt --all --check`, then `node tools/checks/process-builders.mjs`, which fails on a `Command::new` of `git` or `gh` outside the hardened builders (`git_command.rs`, `github.rs`; integration tests under `tests/` are exempt). See [ADR-0016](adr/0016-security-boundaries.md). Then `node tools/checks/platform-layer.mjs`, which fails when OS-specific conditional compilation or an OS-only API appears outside `crates/oxide-platform` (and `tests/support/`), compared with the baseline in `tools/checks/platform-layer-baseline.json`, when the macOS, Linux and Windows implementations of the platform layer stop offering the same items or an implementation module has no contract module ([ADR-0022](adr/0022-platform-contract-and-implementations.md)), and when another crate depends on an OS binding crate. See [ADR-0019](adr/0019-platform-layer.md). Then `node tools/checks/crate-dependencies.mjs`, which reads the manifests through `cargo metadata --no-deps` and fails when a crate dependency goes the wrong way: a UI-framework dependency outside the `*-ui` crates and `oxide-app`, a capability UI crate depending on a sibling or on the shell, or a lower layer depending on a higher one ([ADR-0036](adr/0036-structure-the-workspace-by-capability.md)). Then `node tools/checks/adr-numbers.mjs`, which fails when two files under `docs/adr/` share a number ([docs/adr/README.md](adr/README.md)).
- **Why:** all of them are mechanical and fail in seconds without waiting for a compile. The builder check keeps a repository's own configuration from running programs on Oxide's behalf.
- **When / where:** `rust` lane, Linux.
- **Local:** `cargo fmt --all --check`, `node tools/checks/process-builders.mjs`, `node tools/checks/platform-layer.mjs`, `node tools/checks/crate-dependencies.mjs` and `node tools/checks/adr-numbers.mjs` (all also in `fast`). To check the Windows build from macOS or Linux, run `node tools/check.mjs windows` (needs `cargo install --locked cargo-xwin` and LLVM's `llvm-lib`, `brew install llvm`). The CI Windows lane stays the authority.

### `rust (macos)`, `rust (windows)` and `rust (linux)`

- **What:** Clippy (`--locked --workspace --all-targets -D warnings`), then `cargo nextest run --locked --workspace --profile ci`, followed by building the debug binary (`cargo build --locked -p oxide-app`) and running `node tools/ci/startup-check.mjs` (`OXIDE_STARTUP_CHECK=1`, wrapped with `xvfb-run` and software Vulkan on Linux) to verify the app reaches its ready signal and exits cleanly. Failures list flaky tests in the job summary and upload JUnit.
- **Why:** all three are shipped platforms, and `cfg`-specific code (Metal and objc2 on macOS; Job Objects, the registry and the PowerShell PTY on Windows; the Unix PTY and `xdg-open` paths on Linux) only compiles on its own OS. The Linux job installs GPUI/X11/Wayland/Vulkan and native libraries through the shared `install-linux-deps` action (kept separate from `setup-rust` so toolchain/cache restore and `apt-get` each have their own 2-minute step timeout). The Arm builds are not run through Clippy and the tests: the Rust code does not differ by architecture, and the release builds prove they compile.
- **When / where:** `rust` lane, macOS, Windows and Linux.
- **Local:** `node tools/check.mjs` runs Clippy and the tests on your OS. It needs `cargo install --locked cargo-nextest`. The local run uses nextest's default profile, with no retries and no timeouts.

### `supply-chain`

- **What:** `cargo deny check bans licenses sources` against the macOS, Windows (x64, arm64) and Linux (x64, arm64) graphs, using [`deny.toml`](../deny.toml); on PRs, GitHub's dependency review (`fail-on-severity: high`, licence allowlist). Toolchain setup, `cargo-deny` download, `cargo-deny` index check, and dependency review each have a 2-minute step timeout and name the failing service (`Rustup`, `GitHub Releases`, `crates.io`, or `GitHub Dependency Review API`).
- **Why:** it is policy over lockfiles and needs no build. It stops a licence we can't ship, a git source, a wildcard version, or a new dependency with a high advisory from reaching `main`.
- **When / where:** `supplyChain` lane (any manifest, lockfile or `deny.toml`), Linux.
- **Local:** `cargo deny check bans licenses sources` after `cargo install --locked cargo-deny`. Dependency review runs only in CI.

### `automation`

- **What:** actionlint, offline `zizmor` (`--offline`, making no GitHub API call), JSON-schema checks of the issue forms and `dependabot.yml`, and `node --test "tools/**/*.test.mjs"` (the tooling suite). Tool downloads (`zizmor`, `actionlint`) and `pip install check-jsonschema` have 2-minute step timeouts and name the failing service (`GitHub Releases`, `PyPI`). Online `zizmor` audits run daily in [`advisories.yml`](../.github/workflows/advisories.yml).
- **Why:** broken automation must fail a PR instead of silently stopping, while GitHub API outages must not fail `gate` on PRs or `main`. A typo in `dependabot.yml` otherwise disables updates; an expression injection or over-broad permission otherwise ships.
- **When / where:** `automation` lane (`.github/`, `tools/`, `docs/adr/`), Linux.
- **Local:** `node --test "tools/**/*.test.mjs"` (in `check.mjs`). actionlint, zizmor and check-jsonschema run only in CI; the versions are in [Pinned versions](#pinned-versions-dependabot-cant-bump).

### `pr-title`

- **What:** `checkPrTitle`. The title must be `<type>(<scope>): <description>`; the scope is optional and `!` before the colon marks a breaking change. Types: `feat`, `fix`, `docs`, `chore`, `refactor`, `test`, `research`, `perf`, `build`, `ci`, `revert`.
- **Why:** PRs are squash-merged, so the title *is* the `main` commit and the release-notes line.
- **When / where:** pull requests only, Linux.
- **Local:** `PR_TITLE="fix(x): y" node tools/ci/cli.mjs pr-title`.

### `bundle (macos)`, `bundle (windows)`, `bundle (windows-arm64)`, `bundle (linux)` and `bundle (linux-arm64)`

- **What:** call the shared [`build.yml`](../.github/workflows/build.yml) with `release: false`: an unsigned release-profile native GPUI build (`cargo build --release --locked -p oxide-app` + platform packaging). The artifact is kept 7 days.
- **Why:** a debug `cargo test` never runs a full release build and packaging. This catches icon, resource, asset embedding, and packaging breakage.
- **When / where:** `bundle` lane on PRs, running only the platforms whose packaging inputs changed (shared inputs like manifests, lockfiles, toolchain, `setup-rust`, `build.yml`, and embedded app assets run all five; platform-specific icons, installer resources, maintainer scripts, and packaging scripts run only that OS); **always** all five shipped platforms on `main` and `release/**`, so no commit is released without a proven build.
- **Local:** `node tools/check.mjs` runs the release build on your OS (native architecture). It reports the other OS's builds as skipped.

### `gate`

- **What:** `needs` every job above and runs `evaluateGate` (`if: always()`).
- **Why:** it is the one required status check, so adding, renaming or removing a job never touches the ruleset.
- **Passes** when every job succeeded, or was skipped because its lane is off (or `pr-title` on a push). **Fails** when any job failed, was cancelled, or was skipped although its lane was on.
- **When / where:** every run, Linux. On a `main` push, a green `gate` is what makes the commit releasable.
- **Local:** `node tools/check.mjs`.

### `prune-caches` (main only, non-blocking)

- **What:** runs `cachePrunePlan` (`node tools/ci/cli.mjs prune-caches`) over `refs/heads/main` Actions caches and deletes superseded or legacy `v0-rust-` entries via the GitHub API.
- **Why:** GitHub caps repository caches at **10 GB** and evicts least-recently-used entries once exceeded. Keeping one cache per lane and OS/platform (`rust-macos`, `rust-windows`, `rust-linux`, and one `bundle-<platform>` per shipped platform), saving only from `main` (PRs restore `main`'s cache read-only; `release: true` tag builds use no cache), and pruning superseded `main` caches prevents eviction-driven cache misses on Linux and other runners.
- **When / where:** `main` only, after `gate`, Linux. Holds `actions: write` (the only job in `ci.yml` that does) and warns rather than failing `main` on transient GitHub API errors.

## Lanes

`lanesFor` turns lanes on from the paths a PR changes. Pushes, schedules and manual runs turn everything on, and so does any input it can't judge.

| Lane | Turns on when the PR changes… |
| --- | --- |
| `rust` | crates, Cargo manifests or lock, the toolchain file, Cargo config, the nextest config, `clippy.toml`, the shared `setup-rust` and `install-linux-deps` actions, `docs/data.md` and `docs/contracts.md` (Rust tests read them) |
| `bundle` | selective by platform on PRs: shared inputs (Cargo manifests and lockfiles, `rust-toolchain.toml`, `setup-rust`, `build.yml`, `crates/oxide-ui/assets/` and `crates/oxide-app/icons-dev/`) run all five platforms; macOS (`dmg/`, `icon.icns`, `tools/packaging/`), Windows (`windows/`, `icon.ico`, `build.rs`, `package-windows.mjs`), and Linux (`linux/`, PNG icons, `package-linux.mjs`, `linux-packaging.mjs`, `install-linux-deps`) inputs run only that OS (`docs/licenses/` runs macOS and Linux). All five platforms run on `main` and `release/**` |
| `supplyChain` | any Cargo manifest or lockfile, `deny.toml` |
| `automation` | `.github/`, `tools/`, `docs/adr/` (the tooling tests include the ADR-number check), `docs/contracts.md`, `crates/oxide-core/src/updates/package.rs` (read by `tools/ci/contracts.test.mjs`) and `updates/signature.rs` (read by `tools/ci/policy.test.mjs`) |

Docs and the assets folder (icon masters and palette) match no lane, so a docs-only PR runs `changes`, `pr-title` and `gate` only. The exceptions are `docs/licenses/`, which is bundled as app resources and turns on `bundle`, `docs/adr/`, which turns on `automation` so the ADR-number test runs, and `docs/data.md` and `docs/contracts.md`, which turn on the lanes of the tests that read them.

## Test layers

| Layer | What it proves | Where |
| --- | --- | --- |
| Rust unit tests | Local logic per crate | `rust (macos)`, `rust (windows)`, `rust (linux)` |
| `oxide-core` integration tests | Behaviour through the Core API (Projects, terminals, files, git, GitHub through a fake `gh`, the upgrade migration…) with temp repositories | all three Rust jobs |
| `oxide-app` GPUI UI tests | Native GPUI + `gpui-kit` headless UI integration tests (`#[gpui_kit::test]`) | all three Rust jobs |
| Tooling tests | Every pipeline decision | `automation` |
| Startup check | Built app launches and exits cleanly (`OXIDE_STARTUP_CHECK=1` via `tools/ci/startup-check.mjs`) | every `rust (...)` (debug) and `bundle (...)` (packaged) job |
| App bundles | Release build succeeds with real icons, resources, and embedded fonts/assets | every `bundle (...)` job |
| Live language installs (`#[ignore]`) | The language-support downloads still work | A Release Manager's machine, before publishing. Never in CI: they need network |

nextest runs each test in its own process with the settings in [`.config/nextest.toml`](../.config/nextest.toml): a hard per-test timeout of 5 minutes, one retry (a pass on retry is reported as flaky, not hidden), JUnit output, and a `process-heavy` test group capped at 2 threads for the suites that spawn child processes and PTYs (the terminal tests, `project_terminals` and the whole `workbench` binary, whose shell-completion test drives a shell under a 5 s budget), which time out under full parallelism.

## Release workflows

### `build.yml` (shared build)

- **What:** the one place installers are built. Inputs: `platform` (`macos-aarch64`, `windows-x64`, `windows-aarch64`, `linux-x64` or `linux-aarch64`) and `release`.
  - `release: false` (CI): unsigned; `main` pushes restore and save a per-platform release-profile cache (`bundle-<platform>`), and PRs restore `main`'s cache read-only without saving.
  - `release: true`: no caches at all, frozen installs. the `Apple signing and notarization` step imports the Developer ID certificate into a throwaway keychain and `tools/packaging/macos.mjs` signs, notarizes (`notarytool`) and staples the app and the disk image ([ADR-0037](adr/0037-sign-and-notarize-macos-builds.md)). Without the Apple secrets the macOS build is ad-hoc signed (Apple Silicon refuses to launch an app with no signature) and the notes say so.
- **Why:** PR bundles and release bundles come from one definition, so what `main` proves is what ships. It declares the `release` environment itself, because a job that calls a reusable workflow can't name one, and the approval must guard the job that reads the secrets.
- **Build & bundles:** `build.yml` compiles the native GPUI binary with `cargo build --release --locked -p oxide-app` and packages each platform, then runs `tools/ci/startup-check.mjs` on the packaged macOS `.app`, Linux AppImage (`APPIMAGE_EXTRACT_AND_RUN=1`), and silently installed Windows `oxide-app.exe`. On CI (`release: false`), it signs the updater package with an ephemeral `keygen` key, verifies it via `stage --pubkey`, and uploads `oxide-app` / `oxide-app.exe` alongside `staged/*`. On `macos-aarch64`, `linux-x64`, and `linux-aarch64`, it also builds `oxide-remote` for `macos-arm64`, `macos-x86_64`, `linux-x86_64`, and `linux-aarch64`, signs each binary with `sign-remote` (producing `oxide-remote-<target>`, `.minisig`, and `.sha256`), and verifies them with `verify-remote` (against an ephemeral `keygen` key on CI, or `UPDATE_PUBKEY_LINE` on release). Release targets expect macOS `Oxide.dmg` and `Oxide.app.tar.gz`, Windows `Oxide-<arch>.exe` (NSIS), and Linux `Oxide-<arch>.AppImage`, `.deb`, and `.rpm` (plus `.sig` minisign signatures for the in-app updater packages, [ADR-0021](adr/0021-update-channels-per-platform.md), [ADR-0025](adr/0025-native-packaging-without-bundler.md)). `Stage the release deliverables` runs `node tools/ci/cli.mjs stage` using `RELEASE_MANIFEST` in `tools/ci/policy.mjs` and verifies every updater package against `UPDATE_PUBKEY_LINE` in `crates/oxide-core/src/updates/signature.rs`. The disk image artwork and layout coordinates live in `crates/oxide-app/dmg/`. The first release step after the checkout and tool set-up runs `require-secrets`: a release without `OXIDE_UPDATE_SIGNING_KEY`, `OXIDE_UPDATE_SIGNING_KEY_PASSWORD`, `OXIDE_REPOSITORY_SIGNING_KEY` or `OXIDE_REPOSITORY_SIGNING_KEY_PASSPHRASE` in the `release` environment fails there, naming the missing secret, before anything is built. The check passes each secret only as a presence flag (`HAS_<NAME>: ${{ secrets.<NAME> != '' }}`, `require-secrets --present`), so no key's value enters the build jobs' environment through it. The build jobs never read the repository key.
- **Runners:** Windows on Arm builds natively on `windows-11-arm`, and Linux on `ubuntu-22.04` and `ubuntu-22.04-arm`: an AppImage or `.deb` links the glibc it was built against, so the oldest supported image keeps it running on older distributions. Move to `ubuntu-24.04*` only when 22.04 is retired.
- **Local:** `node tools/check.mjs` builds an unsigned bundle for your OS. Signed builds are never made locally.

### `release.yml` (Release)

Trigger: a `v*.*.*` tag. Concurrency is per tag and never cancelled.

1. **`verify`** and **`audit-rust`** (parallel, read-only). `audit-rust` runs `cargo deny --locked check advisories`; `build` needs both. *Why:* a daily scan only finds an advisory within a day, and nothing else stopped a tag from shipping one; failing here means no signing secret is unlocked and nothing is built. A high advisory with no fix blocks the release until it is resolved. `verify`: the tagged commit is an ancestor of `main` or a `release/*` branch; `checkReleaseVersion` finds the tag equal to the version in `Cargo.toml`; `gate` succeeded on that commit's push run. *Why the last one:* the ruleset doesn't require up-to-date branches, so two individually green PRs can break together. Each refusal says what failed and how to fix it.
2. **`build`** (all five platforms in parallel, `release: true`) waits for approval of the `release` environment.
3. **`repositories`** (needs `build`; names the `release` environment, so it is approved like the builds; `contents: read`; the only job that reads the repository key). It checks the repository secrets first, downloads the Linux builds, stages them under their versioned R2 names (`r2-stage`), and runs [`tools/ci/sign-repositories.sh`](../tools/ci/sign-repositories.sh), which: signs every `.rpm` with the repository key (`rpmsign`); builds the APT flat repository (`dpkg-scanpackages` over the amd64 and arm64 `.deb` files, the pure `aptReleaseFile` for `Release`, then `InRelease` by clear-signing it); exports the public key as `oxide-repository.gpg` (binary, for `signed-by`) and `oxide-repository.asc`; builds the DNF metadata with `createrepo_c --baseurl https://dl.getoxide.dev/releases/<tag>/` and signs `repomd.xml` (`repomd.xml.asc`); then checks its own output with the public key only (`gpgv`, `gpg --verify`, `rpmkeys --checksig`). Which packages form a repository, and whether the DNF metadata is for the site (stable only), is the tested `repositoryPlan` in `tools/ci/policy.mjs`. It archives `repository/dnf/rpm` into `dnf-site.tar.gz` alongside the signed `.rpm` files and APT flat repository in `repository-release`. Pre-releases go through it too, so an `-rc` draft's assets can rehearse signing, but their metadata is never deployed to the update site. It needs a second approval of the `release` environment (GitHub asks per job); publishing the draft needs none, because everything is already signed.
4. **`publish`** (the only job with `contents`, `id-token` and `attestations: write`; it holds no signing secrets; it needs `build` and `repositories`): stages the installers under their versioned R2 names (`r2-stage`) alongside `Oxide.app.tar.gz`, the signed `oxide-remote-<target>` daemon binaries (`.minisig` + `.sha256` verified via `verify-remote` against `UPDATE_PUBKEY_LINE`), and the signed repository files in `deliverables/`, writes `latest.json` from the signatures (the pure `buildUpdateFeed`, which fails on a missing or empty signature; its entries point at `https://dl.getoxide.dev/releases/<tag>/...`) after `checkUpdaterSignature` verified each `.sig` against its package and `UPDATE_PUBKEY_LINE` in `crates/oxide-core/src/updates/signature.rs`, attests build provenance for all deliverables (`deliverables/*`), writes `SHA256SUMS.txt` and the SPDX SBOM to `metadata/` (uploaded as the `release-metadata` workflow artifact), uploads `deliverables/*` as the `release-deliverables` workflow artifact, embeds the SHA-256 checksums of the installers and `oxide-remote` binaries in the notes, and creates a **draft** release (a pre-release when the tag has a suffix such as `-rc.1`) attaching only the lightweight verification files (`SHA256SUMS.txt` and the SPDX SBOM), without desktop installers or `oxide-remote-*` daemon artifacts (which are hosted on R2).

**Why rebuild at release instead of promoting `main`'s CI bundle:** release signing runs only in the `release` environment, so promoting would mean giving every `main` push signing secrets without approval. A clean, cache-free rebuild of the same commit, with locked dependencies and a pinned toolchain, is the safer trade.

**Why no "prepare release" workflow that opens the bump PR:** a PR made with `GITHUB_TOKEN` triggers no workflows, so its `gate` would never run. Avoiding that needs an extra credential just to save one local command.

**Release notes** come from the Conventional Commit titles merged since the previous `v*` tag, grouped into Breaking changes, Features, Fixes, Dependencies, Documentation and Other, with PR links. `chore(release)` commits are omitted. They continue with a **Downloads** table that says which installer is for which platform (for example `Oxide-x64.AppImage` is "Linux (Intel/AMD, 64-bit)"), and end with a per-platform signing notice.

**Local:** `node tools/ci/cli.mjs bump X.Y.Z` (see the runbook), `node tools/ci/cli.mjs release-version vX.Y.Z` (does the tag match the manifests?), `node tools/ci/cli.mjs release-notes vX.Y.Z` (needs full git history).

### `verify-release.yml` (Verify release)

- **What:** when a release is published, first checks that the release's pre-release flag agrees with its tag (flagged if and only if the tag has a `-` suffix; the pure `checkPrerelease`, `cli.mjs check-prerelease`) and fails before downloading or writing anything when it does not; releases v0.0.2 to v0.0.4 were flagged as pre-releases by hand without a suffix, which GitHub's `latest` link, the stable feed and the repositories all skip, so untick *Set as a pre-release* on a stable release before publishing it (a stable release can only be corrected by rolling forward). Then it re-downloads every installer and checks `SHA256SUMS.txt` from the `release-metadata` run artifact and runs `gh attestation verify` on each file.
- **Why:** it checks what users will actually download, and keeping the checksums and the SBOM off the release keeps the release page limited to the installers. A failure opens a `needs-triage` issue, so it is triaged even if nobody watches Actions.
- **Blocking:** it can't block a publish that already happened. The remedy is to roll forward.
- **Local:** `gh attestation verify <file> --repo getoxide/oxide` and compare SHA-256 against the release notes.

The same workflow has a second job, **`deploy update site`** (needs `verify`, `environment: release`, `update-site` concurrency group). For **stable** releases only (pre-releases skip this step completely so R2, `releases/latest.json`, and `updates.getoxide.dev` are never overwritten): it uploads the 9 versioned installers, `Oxide.app.tar.gz`, and the signed `oxide-remote-<target>` daemon artifacts to Cloudflare R2 (`https://dl.getoxide.dev/releases/<tag>/`), generates and uploads `releases/latest.json` (`Cache-Control: no-cache`) for `getoxide/website`, removes any older `releases/v*/` prefixes from R2 so only the latest stable release remains, assembles `site/` (`latest.json`, `apt/`, `rpm/` from `dnf-site.tar.gz`, and `_redirects` redirecting `/apt/*.deb` to `https://dl.getoxide.dev/releases/<tag>/...`), and deploys `site/` to Cloudflare Workers Static Assets (`oxide-updates` at `https://updates.getoxide.dev/`) via `wrangler deploy`. A failed deployment leaves the previous site online and opens a `needs-triage` issue.

The third job, **`update feeds`** (needs `deploy update site`), checks `https://updates.getoxide.dev/latest.json` and `https://dl.getoxide.dev/releases/latest.json` with `checkPublishedFeeds`: for a stable release both must name the published version and every package URL must resolve on `dl.getoxide.dev`, and it then dispatches `content-sync.yml` on `getoxide/website` (via `WEBSITE_SYNC_APP_ID` / `WEBSITE_SYNC_APP_PRIVATE_KEY`) so the website updates immediately; for a pre-release neither may name the pre-release version. A failure opens a `needs-triage` issue.

The fourth job, **`linux repositories`** (needs `update feeds`), decides with `repositoryPlan` and for stable releases checks both repositories the way a user's system fetches them: APT from `https://updates.getoxide.dev/apt/` (whose `.deb` redirects resolve to `https://dl.getoxide.dev/releases/<tag>/...`): `gpgv` verifies `InRelease` against the published key, `Release` must match it and pin `Packages`, and `Packages` must name the amd64 and arm64 packages with the SHA-256 of the published files (`checkAptRepository`); DNF from `https://updates.getoxide.dev/rpm/`: the key is the release's key, `repomd.xml.asc` verifies, `repomd.xml` pins `primary`, every package location points to `https://dl.getoxide.dev/releases/<tag>/` with the published hash (`checkDnfRepository`), and every `.rpm` passes `rpmkeys --checksig`. A failure opens a `needs-triage` issue. The checks prove the repository is consistent with itself and with the release; they cannot prove the key is the one users trust, so compare the fingerprint of `oxide-repository.asc` with the one you recorded when the key was made.

### The Linux repositories

| | Address | Where it lives |
| --- | --- | --- |
| APT (flat) | `deb [signed-by=/usr/share/keyrings/oxide.gpg] https://updates.getoxide.dev/apt/ ./` | `updates.getoxide.dev/apt/*` redirects (302) to the latest stable release's assets: `InRelease`, `Release`, `Packages` (one index for amd64 and arm64), the `.deb` files, `oxide-repository.gpg` |
| DNF | `https://updates.getoxide.dev/rpm/` (`oxide.repo` is served next to the metadata) | `rpm/` on the `oxide-updates` Cloudflare Worker: `repodata/`, `oxide-repository.asc`, `oxide.repo`; each package's location is the release's own `.rpm` asset |

The addresses are written into users' systems: changing them means every Linux install has to be set up again by hand. One OpenPGP key (RSA 4096: older RPM cannot verify EdDSA) signs the APT `InRelease`, every `.rpm` (so `gpgcheck` and `repo_gpgcheck` both pass) and `repomd.xml`. Make it once and keep the private half only in the `release` environment:

```sh
gpg --quick-generate-key "Oxide Repository" rsa4096 sign never   # choose a passphrase; the user ID needs no email
gpg --armor --export-secret-keys <fingerprint>   # the value of OXIDE_REPOSITORY_SIGNING_KEY
```

Then export its public half into the repository, where the `.deb` picks it up: `tools/ci/export-repository-key.sh <armored public key>` writes `crates/oxide-app/linux/repository/oxide-repository.gpg`, and `sign-repositories.sh` refuses to sign a release whose key differs from that file. The committed file is the release key, fingerprint `A8EC EB47 63D8 6F2E AB14  6450 FFDA 5E71 B9FC AA6B` (made 2026-11-26).

Record the fingerprint where Release Managers can find it. Rotating the key means every user imports the new key by hand (the setup instructions in the README fetch it from the latest release, so an APT user who re-runs them gets it; DNF users re-run `dnf`'s key import).

**Package maintainer scripts** (they run as root on users' systems; ADR-0016). The `.deb` and `.rpm` packages add the repository themselves, written in POSIX sh under `crates/oxide-app/linux/`:

- `.deb` `postinst` (on `configure`, so on install and upgrade): copies the shipped public key to `/usr/share/keyrings/oxide.gpg` and writes the one-line source to `/etc/apt/sources.list.d/oxide.list`, unless that file or any other APT source already names the repository. `postrm` runs only on `purge`: it deletes `oxide.list` while it is still exactly the line above and the keyring while no source uses it. `apt remove` keeps both.
- `.rpm` `%post` writes `/etc/yum.repos.d/oxide.repo` (the same content as the documented `oxide.repo`) unless it, or another repo file that names the repository, exists; `%preun` removes it on erase only (`$1` is 0, never on upgrade) while it is unchanged. rpm holds the keyring lock for the whole transaction, so a scriptlet can neither import nor delete a key: `dnf` imports the key from the repo file's `gpgkey` on first use (the prompt the documented setup has), and it stays in the rpm keyring after an erase (remove it by hand with `rpm -qa gpg-pubkey --qf '%{NAME}-%{VERSION}-%{RELEASE} %{SUMMARY}\n' | grep -i oxide`, then `sudo rpm -e <that name>`). The repo file sets `skip_if_unavailable=1` so an unreachable repository never breaks the user's `dnf`. Both scripts add nothing when the package's own version is a pre-release (`-` in the `.deb` version, `-`, `_` or `~` in the `.rpm` one), because pre-releases never enter the repositories.
- The scripts touch nothing else: `tools/ci/maintainer-scripts.test.mjs` pins the paths, the lines against `tools/ci/policy.mjs` (`aptSourceFile`, `dnfRepoFile`) and the README commands, and runs shellcheck. A file the user edited is never overwritten or deleted.

**Local Linux repository rehearsal.** Publish two `-rc` drafts, download their assets into a directory laid out like the published repositories (APT files at the root, `rpm/` with the DNF metadata, each tag's assets under `download/<tag>/`), serve it over HTTP and point Debian, Ubuntu and Fedora containers (x64 and arm64, `--platform`) at it: follow the README steps with the local addresses, install from the first draft and upgrade to the second with signature checking on. `tools/ci/sign-repositories.sh` takes a fourth argument, the base URL of the packages, so the DNF metadata of a rehearsal can name the local server.

### The update feeds

Every install reads one feed ([ADR-0021](adr/0021-update-channels-per-platform.md)); the addresses are compiled into the app (`crates/oxide-core/src/updates.rs`) and cannot change without every install updating by hand once.

| Feed | Read by | Address | Served from |
| --- | --- | --- | --- |
| Stable | installs whose version has no pre-release suffix | `https://updates.getoxide.dev/latest.json` | redirects (302) via Cloudflare `_redirects` to the `latest.json` asset of the latest stable release (`releases/latest/download/latest.json`) |
| Pre-release | installs whose version is `-rc.N` | `https://api.github.com/repos/getoxide/oxide/releases?per_page=10` | GitHub's releases API; Oxide picks the newest published release (pre-releases included) and reads its `latest.json` asset |

The format of `latest.json` and what the app checks is in [docs/contracts.md](contracts.md#the-update-feeds).

Debug builds may point the app at another feed for local trials (see CONTRIBUTING); a release build ignores that ([ADR-0016](adr/0016-security-boundaries.md)).

The update key is a minisign Ed25519 key pair. The public key is compiled into `crates/oxide-core/src/updates/signature.rs` (`UPDATE_PUBKEY_LINE`, minisign key ID `692A8984428B953D`); the private key and its password are the `release` environment secrets `OXIDE_UPDATE_SIGNING_KEY` and `OXIDE_UPDATE_SIGNING_KEY_PASSWORD`. Losing the key means every install updates by hand once. Rotating it means shipping one release signed with the old key that carries the new public key.

## Scheduled and automatic workflows

### `advisories.yml` (Advisories)

- **What:** daily (and on manual dispatch) two independent jobs run: `cargo-deny` runs `cargo deny check advisories` over the whole Rust tree (yanked crates are denied; unmaintained crates are reported for direct dependencies only), and `zizmor` runs the online workflow audit (`zizmor --format github .github` with `GH_TOKEN`). On failure each job opens, or comments on, its `needs-triage` tracking issue ("Security advisories found in Rust dependencies" or "Workflow audit findings from zizmor").
- **Why not on PRs:** a new advisory against an untouched dependency or a transient GitHub API outage during online workflow audits would block unrelated PRs and `main`. *Why on top of Dependabot alerts:* RustSec also reports unmaintained and yanked crates. The advisory scans are listed in `ADVISORY_SCANS` in `policy.mjs`, and a test requires both `advisories.yml` and `release.yml` to run them.
- **Blocking:** not for PRs; `cargo deny check advisories` does block a release (`audit-rust` in `release.yml`). **Local:** `cargo deny --locked check advisories`.

### `dependabot-auto-merge.yml` (Dependabot auto-merge)

- **What:** acts only on PRs *authored* by `dependabot[bot]` into `main` (the author, not the actor, so a human re-run still qualifies and a human PR never does). `dependabotDecision` picks: **auto** (patches, and minors of packages at 1.0 or later) enables squash auto-merge, and `gate` stays the only judge; **manual** (majors, 0.x minors, 0.0.x patches, the `gpui-kit` group, anything unreadable) applies the `manual-review` label and a comment.
- **Why a GitHub App token:** a merge made with `GITHUB_TOKEN` triggers no `push` workflow, so the merge commit would never get a `gate` result and could never be released. The App credentials are the Dependabot secrets `AUTOMERGE_APP_ID` and `AUTOMERGE_APP_PRIVATE_KEY`. Without them the workflow only labels and comments.
- **Config:** [`.github/dependabot.yml`](../.github/dependabot.yml) covers Cargo, GitHub Actions and the Rust toolchain, weekly on Monday at 07:00 Europe/Rome, with cooldowns (Cargo: 3 days patch, 7 minor, 14 major; Actions and the toolchain: 7; security updates are not delayed) and groups (`gpui-kit`, `actions`) for packages that break when moved alone. [CONTRIBUTING](../CONTRIBUTING.md#dependencies-and-supply-chain-policy) has the details.

## Release runbook

Only a Release Manager does this. Hotfixes on `release/x.y` branches follow the same steps and the same gates.

**Manual step for the Release Manager (secret rename).** Before the next tag, add `OXIDE_UPDATE_SIGNING_KEY` and `OXIDE_UPDATE_SIGNING_KEY_PASSWORD` to the `release` environment, with the same values as the old update-key secrets. Delete the old ones after the first successful release.

1. **Bump.** `node tools/ci/cli.mjs bump X.Y.Z` writes the version into `Cargo.toml` and refreshes the workspace entries of `Cargo.lock`. Open a PR titled `chore(release): vX.Y.Z`, and merge it like any other. Use `X.Y.Z-rc.N` for a release candidate.
2. **Wait for `gate`** on the `main` run of the merge commit. That run also builds every bundle.
3. **Tag** the merged commit, annotated, and push it:

   ```sh
   git tag -a vX.Y.Z <sha> -m "Oxide vX.Y.Z"
   git push origin vX.Y.Z
   ```

   If `verify` refuses, its message says what to fix. A pushed tag can't be moved or deleted (only the admin can); fix forward with the next version, or have the admin delete a mistaken tag.
4. **Approve** the `release` deployment: Actions → Release → *Review deployments*. Either Release Manager may approve. GitHub asks again for the `repositories` job once the builds finish (it reads the repository key); approve it too.
5. **Smoke test.** When `publish` finishes there is a **draft** release. Download its builds, open a terminal in a Project and check Files (below the terminals in the sidebar, following a `cd`), Issues and Pull request (right dock) on each platform you can. Run the live language-install tests where the network allows:

   ```sh
   cargo test -p oxide-core --test language_install_live -- --ignored
   ```

6. **Publish.** Edit the notes, then click Publish. The release becomes immutable.
7. **Watch** the *Verify release* run. If it opens an issue, roll forward. Its first step refuses a release whose *pre-release* box disagrees with the tag (a `-rc` tag must be ticked, a stable tag must not): GitHub's "latest" link, the stable feed and the repositories skip a flagged release. Nothing is written in that case; a published release is immutable, so fix it forward.
   The `deploy update site`, `update feeds` and `linux repositories` jobs are gated by `needs:`: when an earlier job fails, the later jobs are skipped. After fixing the cause, re-run them by hand: open the failed run → *Re-run failed jobs*, or from the CLI `gh run rerun <run-id> --failed --repo getoxide/oxide`. Because `dnf-site.tar.gz` is attached to each release, the update site can be rebuilt from any published stable release at any time.

**Domain and update site setup (done once).**
1. Ensure auto-renewal is enabled on `getoxide.dev` at the registrar and point its nameservers at Cloudflare (Free plan).
2. In Cloudflare Workers & Pages, create a Worker with Static Assets named `oxide-updates` (Upload your static files).
3. Under **Settings → Domains & Routes → Add → Custom domain**, bind `updates.getoxide.dev` (Cloudflare provisions DNS and HTTPS automatically).
4. Create an API token using the **Edit Cloudflare Workers** template, copy the token and your **Account ID**, and save `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` in GitHub's `release` environment secrets (alongside the four signing secrets).
5. Create a dedicated R2 bucket for installers, bind `dl.getoxide.dev` as its custom domain, create an R2 API token with Object Read & Write permissions, and save `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, `R2_ENDPOINT`, and `R2_BUCKET` in GitHub's `release` environment secrets.
5. `verify-release.yml` generates `site/_redirects` alongside `rpm/` so `/latest.json` redirects (302) to `releases/latest/download/latest.json` and `/apt/*` redirects (302) to `releases/latest/download/:splat`.
6. Verify each address over HTTPS (`curl -fsSLI https://updates.getoxide.dev/latest.json`, `.../apt/InRelease`, `.../rpm/oxide.repo`) after the first stable release deploys `_redirects` and `/rpm/`.

**Moving `updates.getoxide.dev` to another host later.** Serve the same paths over HTTPS on the new server: `/latest.json` (or 302 to `latest.json`), `/apt/*` (or 302 to the APT flat repository assets), and `/rpm/` (the DNF `repodata/`, `oxide-repository.asc`, `oxide.repo`), then switch the DNS record for `updates.getoxide.dev`. Existing installs and Linux systems need no change.

**Rehearsal and first stable GPUI release.**
1. Bump to `X.Y.Z-rc.1` (for example `1.0.3-rc.1`), merge, tag `vX.Y.Z-rc.1`, approve `release`, and publish it as a **pre-release**. Repeat for `X.Y.Z-rc.2`.
2. Install `-rc.1` from its assets on each platform, update to `-rc.2` via the *Update* button, and record the result for every platform on the tracker:
   - **macOS (Apple Silicon):** open from `.dmg` first (verify the drag-to-Applications layout and move-to-Applications notice), move to `/Applications`, update to `-rc.2`, restart, verify Session restore and that **exactly one** Oxide is installed reporting `-rc.2`, and record whether Gatekeeper or privacy permissions (Files and Folders, Full Disk Access) ask again.
   - **Windows x64 & arm64:** update once with *Restart now* and once with *Later* followed by quitting; verify and record that both install with no wizard pages, start `-rc.2`, and leave **exactly one** Oxide entry in Apps & features.
   - **Linux AppImage x64 & arm64:** verify and record that the launched AppImage file is replaced by `-rc.2` and reports the new version.
   - **Debian, Ubuntu, Fedora (x64 & arm64):** download the `-rc` drafts into a local HTTP directory (re-signing DNF with `sign-repositories.sh` pointing at the local URL) and record that install, upgrade, and purge/erase succeed both from the downloaded package and from the documented setup, with no signature warning.
3. Publish `X.Y.Z` as a **stable** release (untick *Set as a pre-release*). `-rc` installs update to it automatically.
4. **Verify 1.0.x → GPUI upgrade on real 1.0.x installs** at the first stable GPUI release (a stable 1.0.x install never reads the pre-release feed, so it cannot be offered an `-rc`):
   - **macOS, Windows (x64 & arm64), Linux AppImage (x64 & arm64):** launch an official 1.0.x install, confirm it is offered `X.Y.Z` from `https://updates.getoxide.dev/latest.json` and verifies its minisign signature (`692A8984428B953D`), click *Update*, and after restart confirm **exactly one** Oxide is installed, reporting `X.Y.Z`, with Projects and settings preserved.
   - **Debian, Ubuntu, Fedora (x64 & arm64):** on a 1.0.x package install, run `sudo apt update && sudo apt upgrade` (Debian/Ubuntu) or `sudo dnf upgrade` (Fedora), confirm the package upgrades cleanly with no signature warning, and confirm the launcher starts the GPUI app at `X.Y.Z`.

**Rollback is rolling forward.** Published releases are immutable and users only move forward. Never try to edit one under pressure: publish `vX.Y.Z+1`. While Oxide is pre-1.0, a minor bump may break and a patch bump only fixes.

**A database migration has no way back.** A release that adds a migration to `crates/oxide-core/src/db.rs` upgrades the database on first launch, and an older Oxide then refuses to open it (`DatabaseTooNew`). Core copies the database to `oxide.db.bak-<version>` (the version migrated away from) before migrating, so a user who must go back to an older release quits Oxide, replaces `oxide.db` in Oxide's home with that backup (`oxide.db.bak-1` for the first migration after the baseline) and loses only what changed since. Say so in the release notes of any release that adds a migration.

## Secrets and the fork/PR threat model

- **Signing secrets exist only in the `release` environment:** `OXIDE_UPDATE_SIGNING_KEY` (the content of the minisign update key, not a path), `OXIDE_UPDATE_SIGNING_KEY_PASSWORD`, `OXIDE_REPOSITORY_SIGNING_KEY` (the armored private OpenPGP key of the APT and DNF repositories) and `OXIDE_REPOSITORY_SIGNING_KEY_PASSPHRASE`. A release fails at its first build step when any is missing. Only the release build/signing steps read the update key, and only the `repositories` job reads the repository key. They are readable only by a job for a `v*` tag after a Release Manager approves.
- **The Apple secrets sign and notarize macOS** ([ADR-0037](adr/0037-sign-and-notarize-macos-builds.md)): `APPLE_CERTIFICATE` (the Developer ID Application certificate and its private key as a base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY` (the certificate's full name), and the App Store Connect API key as `APPLE_API_ISSUER`, `APPLE_API_KEY` (the key id) and `APPLE_API_PRIVATE_KEY` (the `.p8` file's content). Only the build step reads them, and it imports the certificate into a throwaway keychain without exporting its value. If they are missing the build is ad-hoc signed and its notice says so. **Moving to another Apple account** means creating the certificate and API key there and replacing these six secrets, then rehearsing an `-rc` (check `codesign -dv --verbose=4`, `spctl --assess`, `stapler validate` and an update from a build signed by the old identity). Do not revoke the old certificate: that can make Gatekeeper refuse builds already distributed.
- **Fork PRs** run on `pull_request` with a read-only token and no secrets. Actions settings require approval for first-time contributors.
- **No `pull_request_target` workflow checks out PR code.** Untrusted code never gets a write token.
- **Every workflow starts from `contents: read`** (auto-merge from none) and grants more per job: `prune-caches` in `ci.yml` alone writes Actions caches (`actions: write`, `main` only), `publish` alone writes releases and attestations, `verify-release` writes failure issues (and `deploy-site` deploys to Cloudflare using `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`), `advisories` alone writes issues, and the auto-merge job alone writes pull requests. Auto-merge also mints a short-lived GitHub App token, scoped to contents, pull requests and workflows, only for low-risk Dependabot PRs.
- **Checkouts don't persist credentials,** so later steps can't push with the token.
- **Third-party actions are pinned to a full commit SHA** with a version comment, so a moved tag can't inject code. Dependabot keeps the pins current.
- **Release builds are clean:** no cache is restored or saved, so a poisoned cache can't reach a shipped binary.
- **actionlint and zizmor** run on every PR that touches `.github/`.
- **Dependency intake:** cooldowns on Dependabot, `cargo-deny` licences and sources, dependency review on PRs.
- **Users can verify a download** with the SHA-256 checksums in the release notes or `gh attestation verify`, which ties it to the exact workflow run and commit.
- **CodeQL** (default setup for Actions and Rust) is advisory, not merge-blocking: Rust analysis is young and its false-positive rate here is unknown. Promote it to a code-scanning ruleset rule once the baseline is clean.

## Pinned versions Dependabot can't bump

| What | Pinned in | Bumped by |
| --- | --- | --- |
| Rust toolchain, rustfmt, clippy | `rust-toolchain.toml` | Dependabot |
| Actions | full SHA + version comment | Dependabot |
| Node (22) | `.node-version` | by hand |
| cargo-nextest | `ci.yml` (`taiki-e/install-action` input) | by hand |
| cargo-deny | `ci.yml` (`supply-chain`) and `advisories.yml` | by hand |
| zizmor | `ci.yml` (`automation`) and `advisories.yml` (`zizmor`) (`taiki-e/install-action` input) | by hand |
| actionlint (version and SHA-256) | `ci.yml`, `automation` job | by hand |
| wrangler (exact version) | `verify-release.yml`, `deploy-site` job | by hand |
| check-jsonschema | `ci.yml`, `automation` job | by hand |
| dmgbuild (version and SHA-256) | `tools/packaging/macos-requirements.txt` | by hand |
| nsis `3.11` (SHA-256 `c7d27f780ddb6cffb4730138cd1591e841f4b7edb155856901cdf5f214394fa1`), nsis_tauri_utils `0.6.1` (SHA-256 `83aede92017ac290a7f2bd606b01950cab2c0e88093d5f2dc9d2ae83bd94db96`) | `tools/ci/package-windows.mjs` | by hand |
| nfpm, appimagetool, type2-runtime (version and SHA-256) | `tools/ci/linux-packaging.mjs` | by hand |
| Runner images (`ubuntu-24.04`, `ubuntu-22.04`, `ubuntu-22.04-arm`, `macos-26`, `windows-2025`, `windows-11-arm`) | workflow `runs-on` | by hand, when GitHub announces a deprecation |

When bumping a tool by hand, change it everywhere it appears (`grep` for the version) and keep the local install instructions in CONTRIBUTING in step.

## What to do with a flaky test

A test that fails and then passes on retry is **flaky**: nextest retries once and lists it under "Flaky tests" in the job summary, so it is visible and countable. A retry is not a fix.

1. **Open an issue** naming the test, the OS and the failing output. Link the CI run.
2. **Find the cause.** Usually shared state, a fixed port or path, a wall-clock timing assumption, or contention. For process-heavy suites, check whether they belong in the `process-heavy` group in `.config/nextest.toml`.
3. **Fix it** in the same PR if the cause is clear.
4. **Otherwise quarantine it explicitly:** mark it `#[ignore = "flaky: #<issue>"]` so the reason and the issue are in the code. Don't raise `retries`, lengthen a timeout to hide it, or merge past a red `gate`.
5. A test that fails twice is a real failure, not a flaky one.

## GitHub settings

These live in the GitHub UI, not in the repository, so they are recorded here. An admin sets them.

- **Repository:** squash merge only (merge commits and rebase off); auto-merge and delete-branch-on-merge on; **immutable releases** on. Actions: default workflow token read-only, "Allow Actions to create and approve PRs" off, approval required for fork PRs from first-time contributors.
- **Ruleset `main protection`** (and the same for `release/**`): PR required with 0 approvals; required status check `gate` (up-to-date branch not required); squash only; no force-push; no deletion.
- **Ruleset `release tags`** on `refs/tags/v*`: block update and deletion; bypass for the repository admin only.
- **Environment `release`:** required reviewers `cavallinilorenzo` and `itsmrma`; deployment refs `v*` tags only; secrets `OXIDE_UPDATE_SIGNING_KEY`, `OXIDE_UPDATE_SIGNING_KEY_PASSWORD`, `OXIDE_REPOSITORY_SIGNING_KEY`, `OXIDE_REPOSITORY_SIGNING_KEY_PASSPHRASE`, `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`.
- **Update site (Cloudflare):** Worker with Static Assets named `oxide-updates` serving custom domain `updates.getoxide.dev` over HTTPS, deployed by `verify-release.yml` with no git branch.
- **Labels:** `dependencies`, `manual-review`, plus the triage labels.
- **Dependabot secrets** `AUTOMERGE_APP_ID` and `AUTOMERGE_APP_PRIVATE_KEY` (optional, for auto-merge).
- **Security:** secret scanning, push protection, Dependabot alerts and security updates, private vulnerability reporting, and CodeQL default setup.
