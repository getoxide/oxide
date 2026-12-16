# Structure the workspace by capability

Status: Accepted. Date: 2026-12-16.

> Amends [ADR-0024](0024-native-gpui-frontend.md) (the updater's feed, download and signature logic moves to Core, the language server protocol client moves to a UI-free crate, and the app is split into a UI foundation, capability crates and a shell).

## Background and problem

Almost all of Oxide's code sat in one app crate that mixed drawing with logic that does not draw (update download and signature checks, the language server protocol, editing rules, parsing). The largest views held state, rules, background work and drawing in files of 6k to 10k lines, Core exposed every operation from one file, app modules referred back to each other, and any UI change recompiled the whole app.

## Decision

- **Layers.** `oxide-platform` → `oxide-core` → UI-free capability crates (`oxide-code`) → `oxide-ui` (theme, assets, Core bridge, UI storage and typed preferences, shortcuts, generic widgets, link-opening service, update glue) → capability UI crates (`oxide-terminal-ui`, `oxide-code-ui`, `oxide-github-ui`, `oxide-settings-ui`, `oxide-footer-ui`) → `oxide-app`, the shell that composes windows and capabilities and holds none of their state, rules or views.
- **Dependency rule.** Only `*-ui` crates and `oxide-app` depend on `gpui-kit`. A capability UI crate depends only on `oxide-ui` and UI-free crates, never on a sibling or on the shell. Capabilities talk through plain data, events or small services in `oxide-ui`. A check in `node tools/check.mjs fast` enforces it.
- **Logic below the UI line.** Logic that does not draw lives in Core or in UI-free crates, tested without GPUI.
- **Core by area.** One `Core` type, its methods grouped in one module per area; the root module only wires them.
- **Model and view.** A large view owns a plain-Rust model (state and rules) and keeps only input, focus, scroll and drawing. No source file exceeds 4,000 lines excluding its tests.
- **Tests follow the capability.** UI integration tests of one capability live in its crate; cross-capability flows stay in the shell.

## Considered options

- **Keep three crates and only split modules.** Rejected: no rebuild gain and no boundary the compiler enforces.
- **One crate per screen or helper.** Rejected: churn without a coherent owner, against the gpui-kit Coding Guides.
- **Area handles on Core (`core.github().list_issues(...)`).** Rejected for now: about 200 call sites change for little reading gain over area modules.
- **A separate GPUI entity per model.** Rejected: it changes notification flow on the Terminal's hot path; a plain struct owned by the view keeps it.

## Consequences

- Rebuilding after a change to one capability's views recompiles that crate and the shell, not the whole app; build times are tracked in issue #880.
- New code goes in the crate of its capability; the AGENTS.md Layout section lists every crate with its ownership.
- Moving a file updates the docs and check baselines that name it in the same PR.
