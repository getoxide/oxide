# Adding a Project regroups a running Terminal at once

Status: Superseded by [ADR-0032](0032-workspace-layout-and-terminal-place.md). Date: 2026-12-04.

> Amends [ADR-0023](0023-terminals-follow-their-folder-into-projects.md) (membership can change while a command runs, when a Project is added).
> Superseded by [ADR-0032](0032-workspace-layout-and-terminal-place.md) (consolidated with ADR-0020, ADR-0023, and ADR-0026 into one workspace layout and Terminal place ADR).

ADR-0023 says that "membership never changes while a command runs". That holds for the Terminal's folder: Core moves it only at a prompt, or at the end of the block that is running, so a `cd` inside a command moves nothing. It does not hold for membership. ADR-0023 also says that when a Project is added, Core works out every Terminal's place again, and it does so in every state that has a shell, including while a command runs. A Terminal whose folder is inside the new Project joins it at once.

## Decision

- **The folder moves only at a prompt or at the end of the running block.** Unchanged from ADR-0023.
- **Membership follows the folder and the known Projects.** It changes when the folder moves, and when a Project is added (which also shows a hidden one again) or the Projects are scanned again, whether or not a command runs. The folder does not move in that case: only which Project contains it changes.

## Consequences

- A Terminal running a long command joins a Project the user adds for its folder without waiting for the command to end. The sidebar and the tools that follow the Terminal's Project update at once; the shell, its blocks and its id stay.
- `a_project_added_while_a_block_runs_regroups_the_terminal_at_once` (`crates/oxide-core/src/terminal.rs`) pins it, and [docs/terminal-lifecycle.md](../terminal-lifecycle.md) draws it (E8 in Running).

## Considered options

- **Hold the new place until the running block ends.** Rejected: the Terminal would stay outside a Project that contains its folder, which is what ADR-0023 rejects for a Terminal kept in the Project it was opened in, and Core would need a pending place per Terminal for no gain. The guarantee that matters, that a program cannot move the Terminal, is about the folder, and it holds.

The decision was taken in [#683](https://github.com/getoxide/oxide/issues/683).
