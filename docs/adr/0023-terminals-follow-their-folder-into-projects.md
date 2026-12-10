# Terminals follow their folder into Projects

> Supersedes, in [ADR-0018](0018-projects-and-plain-terminals.md), "a Terminal is a shell in a Project's folder", "the sidebar lists the Open Projects and, under each, its Terminals" and "closing a Project ends all its Terminals"; in [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md), the Terminals view as Open Projects with their Terminals and the Project row (its Files button, its name folding its Terminals).
> Amended by [ADR-0024](0024-native-gpui-frontend.md) (the webview is replaced by the native GPUI app).
> Amended by [ADR-0026](0026-files-follow-the-terminal-in-a-split-sidebar.md) (the Files view follows the selected Terminal's folder, not its Project).
> Amended by [ADR-0027](0027-adding-a-project-regroups-a-running-terminal.md) (adding a Project regroups a Terminal at once, even while a command runs).
> Superseded in part by [ADR-0032](0032-every-project-is-a-group-selection-outweighs-status.md) (every Project is a group, even with one Terminal; projectless Terminals sit under their own heading).

The sidebar lists Terminals, not Projects. A Terminal lives in a folder; it belongs to the innermost known Project whose folder contains the folder its shell is in, or to no Project, and that changes as the user moves with `cd`. A Project appears in the sidebar only through its Terminals.

## Background

The sidebar listed every Open Project until the user closed it by hand, so it filled with Projects nobody was working in. Every Terminal had to belong to a Project, so a quick shell in `~` or on the Desktop was impossible, and a Terminal stayed under its Project after the user `cd`'d elsewhere.

## Decision

- **Place.** Core works out each Terminal's place: its folder, the innermost known Project containing it (compared component by component on canonical paths), and, when it is in no Project, the root of the Git repository it is in, if any. Core already moves a Terminal's folder only at a prompt, or at the end of the block that is running, so membership never changes while a command runs. Core sends the place on a channel of its own, next to the Terminal's output, never as a marker in the PTY stream (a program could print a fake one). When a Project is added, Core works out every Terminal's place again.
- **Known Projects only.** Only known, non-hidden Projects group Terminals. A Git repository that is not a Project leaves the Terminal projectless, and its row offers Add as Project, which registers the repository root. Oxide never registers a Project by itself.
- **Projectless Terminals.** A Terminal can be opened without a Project, in the user's home folder. Its row shows its folder (`~`, `~/Desktop`) above its name.
- **Sidebar shape.** A Project with one Terminal is one two-line row (Project name, then Terminal name). With two or more, it is a foldable group headed by the Project name, with the Terminals as one-line rows. Entries keep creation order; a group sits where its oldest Terminal is; nothing reorders on activity. Groups start unfolded; a folded group shows its count and unfolds when one of its Terminals is selected. The selected Terminal's Project carries the accent.
- **No Open Projects.** A Project leaves the sidebar when its last Terminal closes and stays known. There is no Close project: a group header offers Close all terminals.
- **Tools follow the Terminal.** The Files view, the Code workspace, Issues and Pull request follow the Project of the selected Terminal. With a projectless Terminal selected, the Code half is hidden (its buffers and unsaved changes stay) and Files, Issues and Pull request say the Terminal is not in a Project.
- **IPC takes ids** ([ADR-0016](0016-security-boundaries.md)). A Terminal starts either in a Project (by id) or in the home folder. Add as Project takes the Terminal's id and registers the repository Core found for it. A restored Terminal still reaches its old folder through a `cd` typed into its new shell, so the webview never hands Core a path to start in.

## Consequences

- Oxide no longer stores whether a Project is open. The column stays in the database, unread.
- Core resolves the known Projects' folders when it opens and when a Project is added or the Projects are scanned again. A Project whose folder is missing then groups no Terminal until the next time they are read, even once its folder is back.
- A Terminal's identity is its own id, so a change of Project never restarts its shell.
- Out of scope: registering repositories automatically, sorting by activity or drag and drop, keeping a Terminal in a Project after it leaves the folder, reading window titles set by the shell (OSC 0/2).

## Considered options

- **Keep a Terminal in the Project it was opened in.** Rejected: the sidebar would claim the user is somewhere they are not.
- **Group by any Git repository.** Rejected: tool and system repositories the user passes through would show up as Projects.
- **Work out membership in the webview.** Rejected: Core already knows the folder and the Projects, compares canonical paths the same way on every OS, and needs membership itself to mark a Project acted upon.

The decisions are recorded in [the spec (#635)](https://github.com/getoxide/oxide/issues/635).
