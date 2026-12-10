# Every Project is a group; selection outweighs status

Status: Accepted. Date: 2026-12-10.

> Supersedes [ADR-0023](0023-terminals-follow-their-folder-into-projects.md) (its "Sidebar shape": a Project with one Terminal as a two-line row).
> Supersedes [ADR-0029](0029-terminal-status-from-program-reports.md) (the row tint of the done, failed and needs input marks).
> Supersedes [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md) (the accent tint and leading accent bar of the active Project row).

## Context

A UX audit of the running app (#770) found that a Terminal row changed shape when a second Terminal opened in its Project (a two-line row became a group header with one-line rows), that a status tint could outweigh the selected row so the user lost track of which Terminal was selected, and that a leading accent bar and a tinted header competed with the selection.

## Decision

- In the Terminals view every Project with at least one Terminal is a foldable group headed by its name, with a disclosure chevron that shows its folded state, even with one Terminal. Projectless Terminals sit under a heading of their own, "No Project", and keep their folder above their name.
- Rows keep creation order; a group, and the projectless heading, sits where its oldest Terminal is.
- The selected row is marked only by its own fill, with no leading coloured bar. The selected Terminal's Project is marked by its accent icon and bright name, with no fill on its header.
- A Terminal status mark keeps its own glyph and colour but no longer tints the row, so the selection stays the most prominent state in the sidebar.
- A new or newly selected Terminal is scrolled into view in the Terminals view.
- A Terminal row's menu and a Project group's menu name the actions they share the same way (New terminal here, Reveal, Copy path) and list them in the same order. Add as Project is not offered for the home folder.

## Consequences

- Rows no longer change shape when a second Terminal opens. A single Terminal in a Project takes a header line more than before.
- The glossary entries Terminals view and Terminal status change accordingly.

The decisions are recorded in [the spec (#770)](https://github.com/getoxide/oxide/issues/770).
