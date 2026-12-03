# Writing an ADR

Read [docs/agents/domain.md](../agents/domain.md) for how ADRs fit the domain docs. This page is the format for ADRs written from now on. Older ADRs have no Status or Date line; do not add one, and do not change their decision text.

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
