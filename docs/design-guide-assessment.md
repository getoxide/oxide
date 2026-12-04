# Oxide against the Software Project Design guide

This report reviews Oxide's design documents against the
[IoT Software Project Design](https://github.com/Marco-Picone-Teaching/iot-software-project-design) guide, a short,
general method for structuring a software project (requirements, decisions, architecture, data, behaviour, contracts,
plan). The guide is IoT-flavoured but not IoT-specific. It was written for small teams, and it names the risk this
review is about: where the documents are silent, "the model fills the gaps with plausible guesses".

It is an assessment only. It changes no code and no existing document. Each recommendation the maintainers might act on
was opened as its own follow-up issue, labelled `needs-triage`, so adopting it is a separate decision. The maintainers
have since triaged them: [#678](https://github.com/getoxide/oxide/issues/678) groups the approved ones, and #677 awaits
a decision. The report was written for
[#665](https://github.com/getoxide/oxide/issues/665), against `main` as of December 2026.

**How to read it.** Every item of the guide gets a verdict:

- **covered**: Oxide already does what the item asks, possibly under another name;
- **partial**: Oxide does part of it, or does it for some boundaries or data only;
- **gap**: nothing in the repository answers the item's question;
- **not applicable**: the item does not fit a desktop app, with the reason.

Evidence is always something a reader can open: an ADR, a [GLOSSARY.md](../GLOSSARY.md) entry, a doc, an issue, or a
named part of the code. Recommendations are numbered **R1**–**R10** and ranked in the
[last section](#ranked-recommendations). Each says who it helps (maintainer, contributor, coding agent) and what keeping
it current would cost.

**Contents**

1. [What Oxide already has](#what-oxide-already-has)
2. [Principles P1–P7](#principles-p1p7)
3. [The eight document types](#the-eight-document-types)
4. [Consistency rules](#consistency-rules)
5. [Checklist](#checklist)
6. [The guide's agent loop and Oxide's workflow](#the-guides-agent-loop-and-oxides-workflow)
7. [Other sections of the guide](#other-sections-of-the-guide)
8. [IoT-specific items](#iot-specific-items)
9. [Boundaries: written contract or defined by the code](#boundaries-written-contract-or-defined-by-the-code)
10. [Ranked recommendations](#ranked-recommendations)

## What Oxide already has

Several of the guide's documents exist in Oxide under another name. They are evidence, not gaps:

| Guide | Oxide counterpart |
| --- | --- |
| Ubiquitous language (named under "Domain modeling" in *Beyond these guidelines*) | [GLOSSARY.md](../GLOSSARY.md), with an _Avoid_ list per term, read first by every agent ([docs/agents/domain.md](agents/domain.md)) |
| Requirements with acceptance criteria | Issue specs: Problem, Solution, user stories, acceptance criteria and Out of scope, for example [#635](https://github.com/getoxide/oxide/issues/635) and #665 |
| ADRs | [docs/adr/](adr/), 25 records, with supersession noted at the top of each superseded one |
| Architecture overview | The "How it works" section of [README.md](../README.md) and the "Layout" section of [AGENTS.md](../AGENTS.md) |
| A written contract for one boundary | The platform contract of [ADR-0022](adr/0022-platform-contract-and-implementations.md): every OS-dependent function declared and documented once in `crates/oxide-platform/src/{fs,process,system,terminal,env}.rs`, enforced by `tools/checks/platform-layer.mjs` |
| Behaviour descriptions | [docs/workbench.md](workbench.md) for the Terminal and the Code workspace, and the glossary entries |
| Implementation plan | GitHub Issues with sub-issues, native blocking links and assignees ([docs/agents/issue-tracker.md](agents/issue-tracker.md)), one ticket per branch and per pull request ([docs/agents/git-workflow.md](agents/git-workflow.md)) |
| README with execution instructions | [README.md](../README.md) (Install, Build from source, Tests and checks) and [CONTRIBUTING.md](../CONTRIBUTING.md) (Local checks) |
| Delivery and operations (named under *Beyond these guidelines*) | [docs/devops.md](devops.md) and [ADR-0008](adr/0008-continuous-delivery-with-human-published-releases.md) |

## Principles P1–P7

### P1 – Understand the problem before the solution

**Verdict: covered.**

**Evidence.** [PRODUCT.md](../PRODUCT.md) starts from who Oxide is for and what it must let them do, not from the stack.
Issue specs open with `## Problem` and close with `## Out of scope` (#635, #665). ADRs open with a Background section
that states the problem ([ADR-0018](adr/0018-projects-and-plain-terminals.md),
[ADR-0023](adr/0023-terminals-follow-their-folder-into-projects.md)). Exclusions are explicit: "Oxide does not know
about agents" (glossary), the list of removed concepts in ADR-0018, and the "Out of scope" line of ADR-0023's
Consequences.

### P2 – Make expectations verifiable

**Verdict: partial.**

**Evidence.** Each spec has an observable acceptance-criteria checklist and a stable identifier, its issue number.
Pull requests close their spec (`Closes #<id>`, [AGENTS.md](../AGENTS.md)). Three things the guide asks for are missing:

- The specs are closed when their pull request merges, and later specs change the behaviour they describe. No document
  lists the requirements Oxide meets today. The nearest are the glossary and docs/workbench.md, which describe
  behaviour without identifiers or criteria.
- The guide's five kinds of statement (functional, quality, constraint, assumption, exclusion) are not told apart.
  Constraints sit in PRODUCT.md (platforms) and ADR-0013 (no notarization). Assumptions sit in the README's Requirements
  (`git`, optionally `gh`). Exclusions sit in specs and ADRs.
- Quality requirements are rare and seldom measurable. docs/workbench.md has hard limits (300 history commands per
  Terminal, the latest 24 blocks of up to 256 KiB, files up to 1 MiB), and [ADR-0016](adr/0016-security-boundaries.md)
  has security rules. Nothing states a speed or resource target with its operating conditions.

**Recommendation.** See [R9](#r9-record-that-issue-specs-are-oxides-requirements). Do not add `FR-xx` identifiers or a
requirements file. Record on purpose that issue specs are Oxide's requirements and the issue number is their
identifier. Add a measurable quality requirement only when a spec needs one. Helps maintainers and coding agents. Cost:
one short ADR, nothing to maintain afterwards.

### P3 – Separate responsibilities

**Verdict: partial.**

**Evidence.** The code is split by responsibility, and the split is written down. `oxide-platform` holds OS-specific
code, `oxide-core` holds Projects, storage, Terminals, files, Git, GitHub and language servers with no UI dependency,
and `oxide-app` is the GPUI app (AGENTS.md "Layout", README "How it works", [ADR-0016](adr/0016-security-boundaries.md),
[ADR-0022](adr/0022-platform-contract-and-implementations.md), [ADR-0024](adr/0024-native-gpui-frontend.md)). The
guide's third part, a data model that names each datum's type and owner, is missing (see [Data model](#4-data-model)).

**Recommendation.** [R2](#r2-a-data-dictionary-for-what-oxide-stores).

### P4 – Make interfaces explicit

**Verdict: partial.**

**Evidence.** One boundary has a full written contract: the platform layer (ADR-0022), checked by
`tools/checks/platform-layer.mjs`. Two are half written: the update feeds (addresses in
[docs/devops.md](devops.md) "The update feeds", not the manifest's fields) and the language-server downloads (sources
and checks in docs/workbench.md "First-use language support" and `crates/oxide-core/src/language_pins.rs`). The rest are
defined by the code. The [boundary table](#boundaries-written-contract-or-defined-by-the-code) gives the detail.

**Recommendation.** [R3](#r3-a-contract-for-the-shell-integration-markers) for the shell-integration markers, then
[R5](#r5-contracts-for-the-other-external-boundaries) for the other external boundaries.

### P5 – Record decisions when you make them

**Verdict: covered.**

**Evidence.** 25 ADRs, written while deciding. ADR-0023 ends by pointing to the spec where its decisions were taken
(#635). ADR-0017 carried its own rollout plan. Superseded ADRs say so in their first line (ADR-0001 to ADR-0007,
ADR-0009 to ADR-0012, ADR-0014, ADR-0017). The format's limits are under
[Architecture decision records](#2-architecture-decision-records).

### P6 – Build incrementally and integrate early

**Verdict: covered.**

**Evidence.** Trunk-based development with short-lived topic branches and a required CI `gate` on every pull request
([docs/agents/git-workflow.md](agents/git-workflow.md), [docs/devops.md](devops.md)). Every `main` commit is kept
releasable ([ADR-0008](adr/0008-continuous-delivery-with-human-published-releases.md)). Large changes are cut into
slices that each merge on their own (native packaging went in per platform: issues #654 for macOS and #656 for Linux),
and each slice is checked end to end by the Core and UI integration tests (`crates/oxide-core/tests/`,
`crates/oxide-app/tests/ui_integration.rs`).

### P7 – Keep documents and code consistent, with just enough documentation

**Verdict: partial.**

**Evidence.** Oxide keeps few documents and updates them with the code. Behaviour changes carry their glossary,
docs/workbench.md and ADR edits in the same pull request (#640 changed GLOSSARY.md together with Core and the app). Some
docs are tied to the code by tests: `tools/ci/maintainer-scripts.test.mjs` checks that the README's APT and DNF
instructions match the packaging scripts, and `tools/ci/policy.test.mjs` checks README text. The review still found
drift that nothing catches:

- [CONTRIBUTING.md](../CONTRIBUTING.md) "Coding agents" says "the skills agents use are in `.agents/skills/`". That
  folder was removed (`a76bb54`, #141).
- In `crates/oxide-core/src/db.rs`, the baseline schema documents `hidden` as "Hidden from the Project palette", a name
  the glossary lists under _Avoid_ for the New Terminal picker. The `opened_at` column is no longer read. ADR-0023 and
  the comment on the second migration say so, but the column's declaration in the baseline still describes it as live
  ("When the user opened it into the sidebar").
- ADR-0023 still speaks of "the webview" and "IPC". [ADR-0024](adr/0024-native-gpui-frontend.md) amends ADR-0023 for
  exactly this, but ADR-0023 has no line pointing to ADR-0024 (see [ADRs](#2-architecture-decision-records)).

**Recommendation.** [R7](#r7-fix-the-drift-this-review-found) fixes these once.
[R1](#r1-an-architecture-overview-and-communication-matrix)–[R5](#r5-contracts-for-the-other-external-boundaries) each
say what keeps them current.

## The eight document types

### 1. Requirements

**Verdict: partial.** As [P2](#p2--make-expectations-verifiable). Issue specs hold verifiable acceptance criteria and a
stable identifier. They are not kept as a current set, and the five kinds of statement are not told apart.

**Recommendation.** [R9](#r9-record-that-issue-specs-are-oxides-requirements).

### 2. Architecture decision records

**Verdict: partial.**

**Evidence**, item by item against the guide's template (Status, Date, Related, Context, Alternatives, Decision,
Consequences):

| Template field | In Oxide's ADRs |
| --- | --- |
| Status | Implicit. A superseded or amended ADR has a blockquote in its first lines ("Superseded by…", "Amended by…", "Partly superseded by…"). An ADR without one is in force. No ADR says *Proposed* or *Accepted*. |
| Date | None. Git history has it. One amendment is dated in its heading (ADR-0009, "Amendment — 2026-11-07"). |
| Related | Inline links to other ADRs, sometimes to the spec (ADR-0023 → #635). |
| Context | Yes: "Background" or "Background and problem". |
| Alternatives | 5 of 25 have a "Considered options" section (0006, 0017, 0018, 0020, 0023). Others argue in prose (ADR-0013 "Why") or list none. |
| Decision | Yes. |
| Consequences | Yes, in every ADR. |

Superseding is clear to a reader who opens a single ADR, because the note is the first thing in the file. Amending is
less clear, for three reasons:

- **Old ADRs are edited in place.** ADR-0018 carries inline "*Amended:*" bullets, ADR-0020 two "Amendment" sections and
  ADR-0009 one. The guide says to write a new ADR instead and leave the old one untouched.
- **Some amendments are noted on one side only.** ADR-0024 amends ADR-0020 and ADR-0023, but neither of them points to
  ADR-0024. [ADR-0025](adr/0025-native-packaging-without-bundler.md) amends ADR-0021 and ADR-0024, but neither of them
  points to ADR-0025 (ADR-0021 does point to ADR-0024). A reader of ADR-0023 alone meets "the webview" with no hint
  that it is gone.
- **ADR numbers can collide.** `main` has `0025-native-packaging-without-bundler.md`, and the open branch
  `feat/sidebar-files-follow-terminal` adds `0025-files-follow-the-terminal-in-a-split-sidebar.md`. #665 itself cites
  "ADR-0025" for the second one. Nothing fails until both are on `main`. The branch was unmerged when this report was
  written. Once it merges, R6's check catches the collision.

**Recommendation.** [R6](#r6-adr-status-back-links-and-unique-numbers). No ADR defines the ADR format
(docs/agents/domain.md gives only the file layout), so this contradicts none. It does not
touch existing ADRs: it asks for a Status and Date line on new ones, a back-link whenever an ADR amends another, and a
check that numbers are unique.

### 3. Architecture and components

**Verdict: partial.**

**Evidence.** README "How it works" has a Mermaid diagram of the three crates and an arrow to "git · gh · language
servers", with one paragraph per crate. That is the guide's component view. The architecture overview is missing: the
running parts and every external system, with the direction, protocol and purpose of each flow. Oxide's running parts,
read from the code, are:

- one app process (`oxide-app`) holding `Core` in-process, called through `bridge::run_core` (ADR-0024);
- one shell per Terminal on a PTY (zsh, bash or PowerShell; glossary "Terminal"), plus short-lived `git` and `gh`
  child processes (`crates/oxide-core/src/git_command.rs`, `github.rs`), all started through `oxide-platform`;
- one language server per managed language, over LSP on stdio (`crates/oxide-core/src/language_server.rs`).

Shells and language servers are recorded in `processes.json` (`oxide_platform::registry::ProcessRegistry`), so a
later launch can stop the ones a crash left behind.

Its external systems are GitHub (through `gh`), the update feeds (`updates.getoxide.dev` and the GitHub releases API,
`crates/oxide-core/src/updates.rs`), the download sources for language support (GitHub releases, nodejs.org, the npm
registry; `language_pins.rs`, `language_install.rs`), and the APT and DNF repositories for package installs
([ADR-0021](adr/0021-update-channels-per-platform.md)), and the website, which copies parts of the README (see the
[boundary table](#boundaries-written-contract-or-defined-by-the-code)). None of this is drawn in one place. A reader
collects it from ADR-0016, ADR-0021, docs/workbench.md and docs/devops.md.

**Recommendation.** [R1](#r1-an-architecture-overview-and-communication-matrix).

### 4. Data model

**Verdict: gap.**

**Evidence.** No data dictionary exists. Oxide keeps data in five places, owned by two crates:

| Store | Owner | What it holds |
| --- | --- | --- |
| `oxide.db` (SQLite, `crates/oxide-core/src/db.rs`) | `oxide-core` | `projects` (id, name, path, created_at, hidden, opened_at, acted_upon, last_used_at) and `app_state` key–value rows (`selection`, `terminal_settings`) |
| `ui-state.json` (`crates/oxide-app/src/storage.rs`) | `oxide-app` | Versioned keys: appearance, Code editor options, split layouts, Session restore switch and session (`oxide:session:v2`), shortcuts, per-Terminal history and session, Code tabs, dismissed language offers |
| `processes.json` (`oxide_platform::registry`) | `oxide-core` via `oxide-platform` | The process groups of running shells and language servers, so stale ones can be stopped |
| `language-servers.json` | the user, read by `oxide-core` | Servers named by hand (docs/workbench.md) |
| `tools/` in the application home | `oxide-core` | Installed language support |

Settings are split across two stores: the Terminal section lives in `oxide.db` (`terminal_settings`), the rest in
`ui-state.json`. No tables from removed features remain. The migration history was reset to a baseline, and
`adopt_legacy` drops every older table when it upgrades a database written before the baseline. What is left over is one
column, `opened_at`, which is kept and no longer read (ADR-0023), and the "Project palette" comment noted under
[P7](#p7--keep-documents-and-code-consistent-with-just-enough-documentation). An agent reading `ui-state.json` or the
schema today cannot tell which fields are live without reading every caller.

**Recommendation.** [R2](#r2-a-data-dictionary-for-what-oxide-stores).

### 5. UML class diagrams

**Verdict: not applicable.**

**Evidence.** Oxide is Rust with no class hierarchy, and its static structure changes often. The guide's goal for this
document, names that match the code and fit new code into the design, is met by the module list in AGENTS.md "Layout"
and README "How it works", whose names match `crates/oxide-app/src/`, and by rustdoc on `Core`
(`crates/oxide-core/src/lib.rs`).

**Recommendation.** None. Class diagrams for Oxide would go stale faster than they help: a P7 cost with no reader asking
for them.

### 6. Sequence and state diagrams

**Verdict: gap.**

**Evidence.** The repository has no sequence or state diagram. Two entities have states that change Oxide's behaviour,
and both are described in prose only:

- **A Terminal.** It starts (in a Project by id, or in the home folder), sits at a prompt, runs a Command block, may
  have its shell exit ("A shell that exits offers Start a new shell", docs/workbench.md), and ends when closed or when
  Oxide quits. With Session restore on, it comes back in a new shell (glossary "Terminal", "Session restore").
- **Its Project membership.** It changes only at a prompt or at the end of the running block, never while a command
  runs, and it is worked out again when a Project is added (ADR-0023 "Place").

The guide asks for a transition table beside each state diagram, so every (state, event) pair is decided. Two pairs are
decided only in the code: what a marker from a finished block does, and what a Project added while a command runs
changes. The main interactions (running a Command block, Ctrl+C, an in-app update, a language install) have their
failure flows in tests (`crates/oxide-core/tests/project_terminals.rs`, `crates/oxide-core/tests/workbench.rs`,
`crates/oxide-core/src/updates.rs`) and nowhere else.

**Recommendation.** [R4](#r4-a-terminal-state-diagram-with-its-transition-table) for the Terminal. Sequence diagrams:
[R10](#r10-sequence-diagrams-only-where-a-contract-needs-one), not now.

### 7. Communication contracts

**Verdict: partial.** As [P4](#p4--make-interfaces-explicit). See the
[boundary table](#boundaries-written-contract-or-defined-by-the-code).

**Recommendation.** [R3](#r3-a-contract-for-the-shell-integration-markers), then
[R5](#r5-contracts-for-the-other-external-boundaries).

### 8. Implementation plan

**Verdict: covered.**

**Evidence.** The plan lives in GitHub Issues rather than in a file. A spec is cut into tickets that are sub-issues of a
map or parent, with native blocking links, an assignee as the owner and acceptance criteria as the completion criterion
([docs/agents/issue-tracker.md](agents/issue-tracker.md) "Wayfinding operations"). Progress is GitHub's own: a merged
pull request closes its ticket. That gives the guide's increment table, dependencies, owners and completion criteria,
and it cannot drift from the work because it is the work queue.

## Consistency rules

### Requirements have stable identifiers referenced by the design, implementation increments and checks

**Verdict: partial.** Issue numbers are referenced by pull requests (`Closes #<id>`), branch names
(`feat/<id>-<topic>`, docs/agents/git-workflow.md) and some ADRs (ADR-0023 → #635). Tests do not reference them: no
test in `crates/*/tests/` cites an issue number. Code comments cite ADRs instead (52 lines under `crates/` name an
`ADR-00xx`). **Recommendation:** [R9](#r9-record-that-issue-specs-are-oxides-requirements). Keep the identifiers
in pull requests, branches and ADRs, and do not require them in tests.

### Class and method names in the final UML diagrams match the code

**Verdict: not applicable**, with no UML diagrams (see [document type 5](#5-uml-class-diagrams)). Translated to Oxide,
the module names in AGENTS.md "Layout" and README "How it works" match `crates/oxide-app/src/`: **covered**.

### The data model, the DTOs and the payload fields agree

**Verdict: partial.** Inside the process, one Rust type serves both sides (for example `TerminalPlace` in
`crates/oxide-core/src/place.rs`), and the compiler keeps them in agreement. Out of the process, nothing written exists
to agree with. The shell-integration markers are parsed twice: by `ShellMarkers` in `crates/oxide-core/src/terminal.rs`
and by the Command block parser in `crates/oxide-app/src/terminal/block_parser.rs`, with separate constants for the
prefix and the size limit. **Recommendation:** [R2](#r2-a-data-dictionary-for-what-oxide-stores),
[R3](#r3-a-contract-for-the-shell-integration-markers).

### Every flow of the architecture diagram corresponds to a contract, and vice versa

**Verdict: gap.** The README diagram's only external arrow, "git · gh · language servers", has no contract. The
platform contract, the one written contract, is not a flow of that diagram. **Recommendation:**
[R1](#r1-an-architecture-overview-and-communication-matrix) with [R3](#r3-a-contract-for-the-shell-integration-markers)
and [R5](#r5-contracts-for-the-other-external-boundaries). The matrix names, for each flow, where its contract is or
that it is defined by the code.

### Sequence diagrams agree with the class operations and communication contracts they represent

**Verdict: not applicable** today: there are no sequence diagrams. It applies if R10 is adopted.

### Interface changes include corresponding contract updates

**Verdict: partial.** For the platform contract it is enforced: the contract module and its three implementations
must keep one signature, and `node tools/check.mjs fast` fails otherwise (ADR-0022, AGENTS.md "OS-specific code").
For the other boundaries there is no contract to update. **Recommendation:** R3 and R5. Each new contract names the
test that pins it.

### Significant decisions are recorded when made and superseded explicitly when replaced

**Verdict: partial.** Decisions are recorded when made ([P5](#p5--record-decisions-when-you-make-them)), and
supersession is explicit at the top of the superseded ADR. Amendments are not always explicit on the amended side, and
old ADRs are edited in place (see [ADRs](#2-architecture-decision-records)). **Recommendation:**
[R6](#r6-adr-status-back-links-and-unique-numbers).

### Implementation plans reflect actual progress and remaining work

**Verdict: covered.** See [document type 8](#8-implementation-plan): merged pull requests close their tickets, and
open sub-issues and blocking links are the remaining work.

### The README explains how to install, configure and run the system

**Verdict: covered.** README "Install", "Build from source" (per OS) and "Tests and checks"; CONTRIBUTING "Local
checks", "Development data folder" and "Trying updates locally"; the `setup` line of
[docs/agents/engineering.md](agents/engineering.md) for the `python` symlink the test suite needs.

## Checklist

### Every requirement has an ID, a single expectation and an observable acceptance criterion

**Verdict: partial.** A spec has an ID (its number) and observable criteria, but holds many expectations, which is by
design (one spec, one pull request). Shipped behaviour in the glossary and docs/workbench.md has neither IDs nor
criteria. **Recommendation:** [R9](#r9-record-that-issue-specs-are-oxides-requirements).

### Scope exclusions and assumptions are written down

**Verdict: covered.** Exclusions: every spec's "Out of scope", ADR-0018's list of removed concepts, ADR-0023's "Out of
scope", the glossary's "Oxide does not know about agents". Assumptions: README "Requirements" (`git`, optionally
`gh`), the glossary's shell rules (zsh where it is the login shell, else bash; PowerShell on Windows).

### The architecture diagram shows all running parts, external systems and the direction and protocol of each flow

**Verdict: partial.** The README diagram shows the crates and one arrow to external tools, without protocols. The
update feeds, download sources, package repositories and the website's README sync are missing (see
[document type 3](#3-architecture-and-components)). **Recommendation:**
[R1](#r1-an-architecture-overview-and-communication-matrix).

### The data model has a data dictionary with types, units, constraints and owner

**Verdict: gap.** See [document type 4](#4-data-model). Relationships are few (a Terminal's place names a Project by
id), so an ER diagram is not needed. **Recommendation:** [R2](#r2-a-data-dictionary-for-what-oxide-stores).

### Class diagrams use the same names as the code

**Verdict: not applicable.** No class diagrams; the module list's names match the code (see
[document type 5](#5-uml-class-diagrams)).

### Each important interaction has a sequence diagram with at least one failure flow overall

**Verdict: gap.** No sequence diagrams. Failure flows exist as tests: a block stopped by Ctrl+C, `gh` logged out (the
fake `gh` in `crates/oxide-core/fixtures/gh/gh.py`), an unreadable releases response (`updates.rs`). **Recommendation:**
[R4](#r4-a-terminal-state-diagram-with-its-transition-table) first;
[R10](#r10-sequence-diagrams-only-where-a-contract-needs-one).

### The protocol specifications state the delivery guarantees (e.g., QoS, retained) of each message, with the reason

**Verdict: partial**, translated. Oxide has no broker, so QoS and retained messages do not apply. The question behind
them still does: what happens when a message is lost, split, repeated or forged. Oxide answers it in code and partly in
ADRs. A marker split across two PTY reads is joined, and an unterminated one longer than 8 KiB is dropped
(`ShellMarkers`). A Terminal's place travels on its own channel, never as a PTY marker, because a program could print a
fake one (ADR-0023 "Place"). Core sends a `closed` marker when a shell's output ends
(`crates/oxide-core/src/terminal.rs`); since #683 it ends the output channel instead, which a program cannot fake. When `updates.getoxide.dev` is unreachable, the stable check falls back to
GitHub's releases (`crates/oxide-core/src/updates.rs`). None of this is written as a guarantee with its reason in one
place. **Recommendation:** [R3](#r3-a-contract-for-the-shell-integration-markers),
[R5](#r5-contracts-for-the-other-external-boundaries).

### Every topic/endpoint used in the code is described in the contracts, with an example and validation rules

**Verdict: partial**, translated as "every external command, URL and marker". The feed URLs are in docs/devops.md, and
the download sources and checksum rules are in docs/workbench.md and `language_pins.rs`. The `gh` subcommands with the
`--json` fields Oxide reads (`PR_FIELDS`, `ISSUE_DETAIL_FIELDS` in `crates/oxide-core/src/github.rs`) and the
`633;Oxide` markers are described only in code. **Recommendation:** R3, R5.

### Each message has a DTO shared by its producer and its consumers

**Verdict: partial.** In-process messages share one Rust type. The shell-integration markers have three producers (zsh
and bash hooks in `crates/oxide-platform/src/imp/posix/terminal.rs`, PowerShell in
`crates/oxide-platform/src/imp/windows/terminal.rs`) and two consumers (Core's `ShellMarkers`, the app's
`block_parser.rs`), with no definition they share. **Recommendation:**
[R3](#r3-a-contract-for-the-shell-integration-markers).

### At least two ADRs describe real choices, with alternatives and consequences

**Verdict: covered.** ADR-0018, ADR-0020 and ADR-0023 each have "Considered options" and "Consequences".

### The implementation plan has small increments with completion criteria and owners

**Verdict: covered.** See [document type 8](#8-implementation-plan).

### Every requirement is realized by at least one component and built in one increment

**Verdict: partial.** Each spec is built by the pull request that closes it, so the forward link exists. The backward
link, from a piece of shipped behaviour to the spec that asked for it, needs `git log` or the occasional ADR link.
**Recommendation:** [R9](#r9-record-that-issue-specs-are-oxides-requirements). The ADR records that this backward
lookup goes through Git history, on purpose.

### The README explains how to install, configure and run the project

**Verdict: covered.** See the [consistency rule](#the-readme-explains-how-to-install-configure-and-run-the-system).

## The guide's agent loop and Oxide's workflow

The guide's section on LLMs and agents (§1.1 of its principles) applies directly: Oxide is mostly developed by coding
agents ([CONTRIBUTING.md](../CONTRIBUTING.md) "Coding agents"), working from specs, one ticket per branch.

| Guide practice | Oxide | Verdict |
| --- | --- | --- |
| Documents as context, in the repository | AGENTS.md, GLOSSARY.md, docs/adr/, docs/agents/ are read before work (docs/agents/domain.md) | covered |
| ADRs stop the agent re-deciding | docs/agents/domain.md "Flag ADR conflicts"; AGENTS.md forbids the vocabulary ADR-0018 removed | covered |
| One increment at a time, citing identifiers | One ticket per branch and pull request, branch named after the issue (docs/agents/git-workflow.md) | covered |
| Limit what an agent can do | Topic branches only, `main` protected by a ruleset, no merge without a human (docs/agents/git-workflow.md); synthetic test data only (docs/agents/engineering.md) | covered |
| When the agent had to guess, fix the documents first | Partly: domain.md asks agents to note a missing glossary term. Nothing asks them to report a guessed contract field, state or limit, and the guess lands in the code. | partial |

The last row is where this report's recommendations matter most. R1–R5 give an agent written answers for exactly the
questions it guesses today: which system it talks to, which datum is live, which marker means what, which state comes
next. For the partial row itself, see [R8](#r8-a-guessed-detail-line-in-the-agent-workflow).

## Other sections of the guide

The acceptance criteria of #665 cover the principles, document types, consistency rules and checklist. The guide's
other sections are covered here briefly, so none is skipped silently:

| Guide section | Verdict | Evidence |
| --- | --- | --- |
| §2 From an idea to working software (iterative workflow) | covered | Spec → slices → one pull request each, design revised when implementation shows new evidence (ADR amendments, for example ADR-0020's two) |
| §4 Complementary views | partial | The decision view (ADRs), the requirements view (specs) and the process view (issues) exist. The structural, information, behavioural and interface views are R1, R2, R4 and R3/R5. |
| §5 Traceability | partial | See the [first consistency rule](#requirements-have-stable-identifiers-referenced-by-the-design-implementation-increments-and-checks) and [R9](#r9-record-that-issue-specs-are-oxides-requirements) |
| §6 Living documentation | partial | See [P7](#p7--keep-documents-and-code-consistent-with-just-enough-documentation). Documents live in the repository next to the code, as the guide asks. |
| §7 Working as a team | covered | Specs and acceptance criteria are the shared objective, issues assign the work, ADRs avoid re-discussion (docs/agents/) |
| §8 Common pitfalls | partial | Avoided: starting from the technology (P1), vague requirements (specs have criteria), late ADRs (P5), late integration (P6), "works on my machine" (README, CI on three OSes). Present: payloads "defined by the code" (R3, R5), happy path only in docs (R4), "the agent will write it" where docs are silent (R8). |

## IoT-specific items

| Guide item | For Oxide |
| --- | --- |
| Sensors, actuators, devices | **Not applicable**: Oxide drives no hardware. The nearest counterparts are child processes (shells, `git`, `gh`, language servers), covered in the architecture overview (R1). |
| MQTT broker, topics, publish/subscribe | **Translated**: Oxide has no broker. Its flows are in-process calls and channels (`bridge::bridge_channel`, ADR-0024), PTY byte streams, LSP over stdio, child-process argument arrays and JSON output, and HTTPS. These are the "topics" of the boundary table and R1's communication matrix. |
| QoS, retained messages, sessions, client ids | **Translated** as delivery guarantees: what happens to a lost, split, repeated or forged message (see the [checklist item](#the-protocol-specifications-state-the-delivery-guarantees-eg-qos-retained-of-each-message-with-the-reason)). Client ids and sessions have no counterpart. |
| Last Will (offline detection) | **Translated**: the end of a shell (Core's `closed` marker, since #683 the end of its output channel; "Start a new shell"), part of R4's Terminal states. |
| SenML and content types | **Translated** as payload encodings: `633;Oxide` text markers (with base64 JSON for completion results), `gh --json` output, `latest.json`. These go in R3 and R5. |
| Units and time conventions | **Translated**: sizes (KiB caps in docs/workbench.md and ADR-0016) and timestamps (ISO-8601 UTC text in `oxide.db`). These are fields of R2's data dictionary. |
| Command sent vs command executed | **Covered**, translated: a command typed into a Terminal is confirmed by its block's end marker with its exit status (docs/workbench.md). |
| Comfort policies, alerts, rooms (running example) | **Not applicable**: example domain only. |

## Boundaries: written contract or defined by the code

For a coding agent, this table answers where it would be guessing:

| Boundary | Producer → consumer | Written down | Where |
| --- | --- | --- | --- |
| Platform contract | `oxide-core`, `oxide-app` → `oxide-platform` | **Contract** | ADR-0022; contract modules at `crates/oxide-platform/src/`; `tools/checks/platform-layer.mjs` |
| Core API | `oxide-app` → `Core`, in-process | **Defined by the code**, which is enough here: one repository, one compiler, rustdoc on `Core` | `crates/oxide-core/src/lib.rs`; ADR-0024 (`bridge::run_core`) |
| Shell-integration markers | shell hooks (zsh, bash, PowerShell) → Core and the app | **Defined by the code**, one doc comment | `crates/oxide-core/src/terminal.rs` (`ShellMarker`), `terminal_completion.rs`, `crates/oxide-app/src/terminal/block_parser.rs`, `crates/oxide-platform/src/imp/{posix,windows}/terminal.rs` |
| Terminal place | Core → app, own channel | **Partly**: ADR-0023 states the rule, not the message | `crates/oxide-core/src/place.rs` (`TerminalPlace`) |
| `gh` JSON | `gh` → Core | **Defined by the code** and a fake `gh` in tests | `crates/oxide-core/src/github.rs`; `crates/oxide-core/fixtures/gh/gh.py` |
| `git` | `git` → Core | **Partly**: ADR-0016 sets the security rules for invoking it, not the output read | ADR-0016 "Git filters, hooks and the home"; `git.rs`, `git_command.rs` |
| Update feeds | release pipeline → app | **Partly**: addresses, redirect and signing key in docs/devops.md; manifest fields not written | docs/devops.md "The update feeds"; ADR-0021; `crates/oxide-core/src/updates.rs`, `crates/oxide-app/src/updates.rs` |
| Language-server downloads | GitHub releases, nodejs.org, npm → Core | **Partly**: sources and checksum rule written | docs/workbench.md "First-use language support"; `language_pins.rs`, `language_install.rs` |
| Language servers | Core ↔ server, LSP over stdio | **Standard** (LSP); Oxide's choices (which servers, how they start) in docs/workbench.md | `language_server.rs` |
| README content sync | README.md → the website's content sync (getoxide/website) | **Partly**: a comment asks not to remove or rename the `site:` markers (`site:definition`, `site:features`, `site:install`, `site:quick-start`, `site:faq`); what the website does with each lives in the website's repository | README.md, the comment under the title |

## Ranked recommendations

The approved follow-ups are grouped under the spec [#678](https://github.com/getoxide/oxide/issues/678).

Ranked by value for Oxide: how many guesses a recommendation removes, against what it costs to keep current. "Act"
means the report advises acting on it now, and it has a follow-up issue.

| Rank | Recommendation | Helps | Upkeep | Act | Follow-up |
| --- | --- | --- | --- | --- | --- |
| 1 | R1 Architecture overview and communication matrix | coding agent, contributor | low | yes | [#669](https://github.com/getoxide/oxide/issues/669) |
| 2 | R2 Data dictionary for what Oxide stores | coding agent, maintainer | medium | yes | [#670](https://github.com/getoxide/oxide/issues/670) |
| 3 | R3 Contract for the shell-integration markers | coding agent, maintainer | low | yes | [#671](https://github.com/getoxide/oxide/issues/671) |
| 4 | R4 Terminal state diagram with its transition table | coding agent, contributor | low | yes | [#672](https://github.com/getoxide/oxide/issues/672) |
| 5 | R5 Contracts for the other external boundaries | coding agent, maintainer | medium | yes | [#673](https://github.com/getoxide/oxide/issues/673) |
| 6 | R6 ADR status, back-links and unique numbers | maintainer, coding agent | low | yes | [#674](https://github.com/getoxide/oxide/issues/674) |
| 7 | R7 Fix the drift this review found | contributor, coding agent | none (one-off) | yes | [#675](https://github.com/getoxide/oxide/issues/675) |
| 8 | R8 A guessed-detail line in the agent workflow | maintainer | low | yes | [#676](https://github.com/getoxide/oxide/issues/676) |
| 9 | R9 Record that issue specs are Oxide's requirements | maintainer | none | yes | [#677](https://github.com/getoxide/oxide/issues/677) |
| 10 | R10 Sequence diagrams only where a contract needs one | contributor | medium | not now | — |

### R1 An architecture overview and communication matrix

Follow-up: [#669](https://github.com/getoxide/oxide/issues/669).

One Mermaid diagram of the running parts (app process, one shell per Terminal, `git`, `gh`, language servers) and
the external systems (GitHub through `gh`, the update feeds, download sources, package repositories), each flow with
direction, protocol and purpose. Next to it, a table with one row per flow, naming its contract or "defined by the
code" (the [boundary table](#boundaries-written-contract-or-defined-by-the-code) is a start). It can extend README
"How it works" or be a new `docs/architecture.md` linked from it.

- **Helps**: coding agents first (the guide's "which parts, which external systems"), then contributors.
- **Upkeep**: low. It changes only when a running part or an external system is added or removed, which is rare.
- **ADRs**: consistent with ADR-0016 (Core owns files, repositories and shells) and ADR-0024. It contradicts none.

### R2 A data dictionary for what Oxide stores

Follow-up: [#670](https://github.com/getoxide/oxide/issues/670).

One table per store (`oxide.db` tables and `app_state` keys, `ui-state.json` keys, `processes.json`,
`language-servers.json`, `tools/`): each field's type, valid values, owner crate, whether it is live, and when it is
written. Mark `opened_at` as unread and keep Settings' split across two stores visible.

- **Helps**: coding agents (no invented or misread field), maintainers deciding a migration.
- **Upkeep**: medium. Every new migration in `MIGRATIONS` or key in `storage::keys` needs a line. A test that fails
  when a migration or key is missing from the doc would make this cheap to keep.
- **ADRs**: consistent with ADR-0018 (no removed-feature data comes back) and ADR-0023 (the unread column).

### R3 A contract for the shell-integration markers

Follow-up: [#671](https://github.com/getoxide/oxide/issues/671).

Write the `ESC ] 633;Oxide;…` protocol once: each marker (`start`, `end`, `prompt`, `complete`, `closed`), its
fields and encoding, who prints it (zsh and bash hooks, PowerShell, Core for `closed`), who reads it, and the
validation and delivery rules: the 8 KiB limit, the per-block token, the folder accepted only when absolute and
existing, and why a Terminal's place never travels as a marker (ADR-0023). It belongs beside the contract in
`crates/oxide-platform/src/terminal.rs` or in a short doc that the code links. Name the tests that pin it
(`crates/oxide-core/tests/project_terminals.rs`, `workbench.rs`).

- **Helps**: coding agents changing any of the five places that print or parse markers; maintainers reviewing them.
- **Upkeep**: low. The protocol changes rarely, and a change touches three shells at once, which is when the doc is
  read.
- **ADRs**: extends ADR-0022's practice to a second boundary. It contradicts none.

### R4 A Terminal state diagram with its transition table

Follow-up: [#672](https://github.com/getoxide/oxide/issues/672).

A `stateDiagram-v2` and a transition table for a Terminal (starting, at a prompt, running a Command block, shell
exited, closed, restored), with its Project membership as the events that change it (`cd` at a prompt, end of a block,
a Project added). Fill every (state, event) pair, including "nothing happens". Place it with the Terminal section of
docs/workbench.md or beside the glossary entry.

- **Helps**: coding agents (the cases now decided only in code), contributors new to the Terminal.
- **Upkeep**: low. It changes when the lifecycle changes, which is an ADR-level event (ADR-0018, ADR-0023).
- **ADRs**: draws what ADR-0023 decides. It must not reintroduce any concept ADR-0018 removed.

### R5 Contracts for the other external boundaries

Follow-up: [#673](https://github.com/getoxide/oxide/issues/673).

Short contracts, one section each, for what Oxide reads from systems it does not own: the `gh` subcommands and
`--json` fields it requests, and what happens when a field is missing or `gh` is logged out; the `latest.json`
manifest fields per platform, with the signature check; the download sources, already half written in docs/workbench.md
and `language_pins.rs`. The Core API stays defined by the code.

- **Helps**: coding agents and maintainers when `gh` or the release pipeline changes.
- **Upkeep**: medium. Mostly stable, but `gh` fields grow with features: each new `--json` field needs a line. The fake
  `gh` fixture can be its executable example.
- **ADRs**: consistent with ADR-0016 and ADR-0021.

### R6 ADR status, back-links and unique numbers

Follow-up: [#674](https://github.com/getoxide/oxide/issues/674).

Three small rules for ADRs written from now on, with no edit to existing ones: a `Status` and `Date` line under the
title; when an ADR amends or supersedes another, a one-line note in the older ADR too, so a reader of either sees it;
and a fast check (`tools/check.mjs fast`) that fails when two files under `docs/adr/` share a number.

- **Helps**: maintainers (the collision found above), coding agents opening one ADR.
- **Upkeep**: low. One line per new ADR; the check is automatic.
- **ADRs**: no ADR defines the ADR format (docs/agents/domain.md gives only the file layout), so this
  contradicts none. Back-links on existing ADRs would amend them, which
  is outside #665's scope. The follow-up decides whether to add them.

### R7 Fix the drift this review found

Follow-up: [#675](https://github.com/getoxide/oxide/issues/675).

A one-off cleanup: the `.agents/skills/` line in CONTRIBUTING.md, the "Project palette" comment and the baseline
declaration of `opened_at` in `crates/oxide-core/src/db.rs`, and the missing pointers: from ADR-0020 and ADR-0023 to
ADR-0024, and from ADR-0021 and ADR-0024 to ADR-0025.

- **Helps**: contributors and coding agents reading those files.
- **Upkeep**: none.
- **ADRs**: the pointer lines amend four ADRs, so the follow-up must decide that explicitly (see R6).

### R8 A guessed-detail line in the agent workflow

Follow-up: [#676](https://github.com/getoxide/oxide/issues/676).

The guide's two-way loop: when an agent had to guess a contract field, a state or a limit, it says so in the pull
request, and the maintainer turns the guess into a document change or a follow-up. In Oxide this is one line in
`.github/pull_request_template.md` or in docs/agents/, not a new document.

- **Helps**: maintainers, who see where the documents fall short.
- **Upkeep**: low. One line to fill per pull request, often "none".
- **ADRs**: none involved.

### R9 Record that issue specs are Oxide's requirements

Follow-up: [#677](https://github.com/getoxide/oxide/issues/677).

A short ADR that decides on purpose what the guide leaves open for Oxide. Issue specs are the requirements and the issue
number is their identifier. There is no `FR-xx` scheme and no traceability matrix. Traceability goes spec → pull
request (`Closes #<id>`) → tests in that pull request, and backwards through Git history. A measurable quality
requirement is written into a spec only when one is needed.

- **Helps**: maintainers (the question is settled), coding agents (they stop proposing requirement IDs).
- **Upkeep**: none.
- **ADRs**: new ADR. It contradicts none.

### R10 Sequence diagrams only where a contract needs one

Not now. If R3 or R5 shows an interaction that a table cannot explain (the in-app update with a failed signature, a
Command block stopped by Ctrl+C), draw that one, with its failure flow, in the contract that needs it. Do not draw a
general set.

- **Helps**: contributors.
- **Upkeep**: medium. Sequence diagrams drift quickly with refactors, which is why this one waits.
