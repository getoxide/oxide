# Architecture Decision Records

Read [docs/agents/domain.md](../agents/domain.md) for how ADRs fit the domain docs. Below is the index of **active** decisions followed by the **superseded** historical record and the writing convention.

## Active ADRs

| ADR | Area | Decision |
| --- | --- | --- |
| [ADR-0008](0008-continuous-delivery-with-human-published-releases.md) | Release | Continuous delivery with human-published releases (`gate`, Release Managers, `policy.mjs`) |
| [ADR-0015](0015-code-hygiene.md) | Quality | Workspace Rust/Clippy lints, dependency scoping, and automated guardrails |
| [ADR-0016](0016-security-boundaries.md) | Security | Core validation, hardened `git`/`gh` builders, private home, `unsafe`, and debug-only overrides |
| [ADR-0018](0018-projects-and-plain-terminals.md) | Product | Oxide is Projects and plain Terminals (no agent harness, Threads, Providers, or worktrees) |
| [ADR-0021](0021-update-channels-per-platform.md) | Updates | Update channels per platform (stable/pre-release feeds, minisign, signed APT & DNF repositories) |
| [ADR-0024](0024-native-gpui-frontend.md) | Frontend | Pure-Rust native GPUI + `gpui-kit` desktop app (`crates/oxide-app`) |
| [ADR-0025](0025-native-packaging-without-bundler.md) | Packaging | Per-OS native packaging scripts (`dmgbuild`, NSIS, `nfpm`, `appimagetool`) and frozen install identity |
| [ADR-0031](0031-platform-layer-and-cross-platform-parity.md) | Platform | Three-level `oxide-platform` layer and full behavioural feature parity across macOS, Linux, and Windows |
| [ADR-0032](0032-workspace-layout-and-terminal-place.md) | Layout | Split sidebar (Terminals + Files), split centre (`Terminal \| Code`), right dock Surfaces, and folder-following Terminal place |
| [ADR-0033](0033-terminal-sidebar-labels-and-status.md) | Terminals | Cosmetic agent CLI row labels (window title) and Terminal status marks (OSC 7501, exit status, alternate screen) |
| [ADR-0034](0034-the-footer-reads-the-machine.md) | Footer | Process, port and memory reads, Stop only for Oxide's own programs, idle sleep assertion, SSH hosts without secrets |
| [ADR-0035](0035-new-pull-requests-open-themselves.md) | GitHub | One right dock per Terminal, which opens on a new pull request the Terminal shows |
| [ADR-0036](0036-structure-the-workspace-by-capability.md) | Structure | Layered crates by capability, one-way dependencies, logic below the UI line |
| [ADR-0037](0037-sign-and-notarize-macos-builds.md) | Release | Sign macOS builds with a Developer ID and notarize them; the identity is a secret, so changing Apple account is replacing secrets |
| [ADR-0038](0038-native-ssh-transport-and-oxide-remote.md) | SSH | Native multiplexed SSHv2/SFTP transport (`russh`) and signed `oxide-remote` persistent PTY sessions |
| [ADR-0039](0039-side-by-side-editor-groups.md) | Layout | Up to two side-by-side editor groups inside the Code half with shared buffers and auto-collapse |
| [ADR-0040](0040-no-split-button-in-the-code-tab-bar.md) | Layout | No split button in the Code tab bar; split with the shortcut, the tab context menu or a drag |

## Superseded ADRs (historical)

Kept untouched as immutable history; do not follow them for new work.

| Superseded ADRs | Replaced by |
| --- | --- |
| [0001](0001-native-provider-adapters-over-acp.md), [0002](0002-oxide-owns-the-transcript.md), [0006](0006-slash-commands-per-provider-catalog.md), [0007](0007-attachments-are-segments-delivered-per-provider.md) | [ADR-0017](0017-threads-run-the-providers-own-cli-in-an-agent-terminal.md) → [ADR-0018](0018-projects-and-plain-terminals.md) |
| [0003](0003-react-frontend.md) | [ADR-0024](0024-native-gpui-frontend.md) |
| [0004](0004-permission-mode-mapping-per-provider.md), [0005](0005-threads-are-deleted-not-archived.md), [0009](0009-thread-centred-window-with-one-surfaces-dock.md), [0010](0010-prioritize-the-path-to-a-confident-merge.md), [0011](0011-checkpoints-can-be-restored-and-chat-threads-use-worktrees.md), [0012](0012-project-services-for-background-processes.md), [0014](0014-remove-the-diff-surface-and-the-verification-dossier.md), [0017](0017-threads-run-the-providers-own-cli-in-an-agent-terminal.md) | [ADR-0018](0018-projects-and-plain-terminals.md) |
| [0019](0019-platform-layer.md), [0022](0022-platform-contract-and-implementations.md) | [ADR-0031](0031-platform-layer-and-cross-platform-parity.md) |
| [0020](0020-files-in-the-sidebar-and-a-split-centre.md), [0023](0023-terminals-follow-their-folder-into-projects.md), [0026](0026-files-follow-the-terminal-in-a-split-sidebar.md), [0027](0027-adding-a-project-regroups-a-running-terminal.md) | [ADR-0032](0032-workspace-layout-and-terminal-place.md) |
| [0013](0013-ship-macos-builds-ad-hoc-signed.md) | [ADR-0037](0037-sign-and-notarize-macos-builds.md) |
| [0028](0028-agent-clis-name-their-terminal-row.md), [0029](0029-terminal-status-from-program-reports.md), [0030](0030-full-screen-programs-are-not-working.md) | [ADR-0033](0033-terminal-sidebar-labels-and-status.md) |

## Writing an ADR

This section is the format for ADRs written from now on. Older ADRs have no Status or Date line; do not add one, and do not change their decision text.

## File

`docs/adr/NNNN-short-title.md`: the next free four-digit number, then a lowercase hyphenated title. Numbers are unique. If a branch and `main` both took the next number, renumber yours before merging and update its links. `node tools/checks/adr-numbers.mjs` (part of `node tools/check.mjs fast`) fails when two files share a number.

## Top of the file

Title, then a Status and Date line, then (if it changes other ADRs) the amends line:

```md
# Title of the decision

Status: Accepted. Date: 2026-12-03.

> Amends [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md) (what changes, in a clause).
```

- **Status** is `Accepted`, or `Superseded by [ADR-NNNN](NNNN-title.md)` once a newer ADR replaces the decision whole. A decision that is only amended stays `Accepted`.
- **Date** is the day the ADR is accepted, as `YYYY-MM-DD`.
- The amends line is `> Amends [ADR-NNNN](file.md) (what changes).` or `> Supersedes [ADR-NNNN](file.md) (what it replaces).`, one per line, as in [ADR-0024](0024-native-gpui-frontend.md) and [ADR-0025](0025-native-packaging-without-bundler.md).

## Pointer in the older ADR

When a new ADR amends or supersedes an older one, add one line to the older ADR in the same pull request, directly under its title (and under its Status and Date line or existing `>` lines, if it has any):

```md
> Amended by [ADR-NNNN](NNNN-title.md) (what changed, in a clause).
> Superseded by [ADR-NNNN](NNNN-title.md) (what replaced it, in a clause).
```

Use `Amended by` for a partial change and `Superseded by` when the new ADR replaces the whole decision (then also set the older ADR's Status line if it has one). Add one line per amending ADR. This is the only edit allowed in an older ADR: its decision text stays as it was.

## What keeps this current

`tools/checks/adr-numbers.mjs` and its test enforce unique numbers. The Status, Date and pointer rules are reviewed by hand: change this page in the same pull request as any change to the convention.
