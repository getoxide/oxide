# Workspace layout, split sidebar, and Terminal place

Status: Accepted. Date: 2026-12-16.

> Supersedes [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md) (Files in the sidebar and split Terminal | Code centre), [ADR-0023](0023-terminals-follow-their-folder-into-projects.md) (Terminals follow their folder into Projects), [ADR-0026](0026-files-follow-the-terminal-in-a-split-sidebar.md) (Files follow the Terminal's folder in a split sidebar), and [ADR-0027](0027-adding-a-project-regroups-a-running-terminal.md) (adding a Project regroups a running Terminal at once).
> Amends [ADR-0018](0018-projects-and-plain-terminals.md) (a Terminal lives in a folder rather than an "Open Project", the sidebar splits into Terminals and Files views, the right dock holds only Issues and Pull request, and the Code workspace opens beside the Terminal).
>
> Amended by [ADR-0035](0035-new-pull-requests-open-themselves.md) (each Terminal has its own right dock).
> Amended by [ADR-0038](0038-native-ssh-transport-and-oxide-remote.md) (connected SSH hosts group as Projects in the Terminals view, with SFTP-backed Files view and per-host Code workspace).
> Amended by [ADR-0039](0039-side-by-side-editor-groups.md) (up to two side-by-side editor groups inside the Code half).

Oxide's window is organized around three regions: a **split left sidebar** (**Terminals view** above, **Files view** below), a **split centre** (**Terminal half** left, **Code half** right while a file is open), and one **right dock** holding the two GitHub **Surfaces** (Issues and Pull request). A Terminal lives in a folder, joins the innermost known Project containing that folder (or none), moves as the shell `cd`s, and regroups at once when a Project is added.

## Background

Oxide's layout and Terminal-to-Project model evolved across four separate decisions (`ADR-0020`, `ADR-0023`, `ADR-0026`, `ADR-0027`) as Files moved out of the right dock into the sidebar, "Open Projects" gave way to folder-following Terminals, the sidebar split so Terminals and Files stay visible together, and adding a Project was clarified to regroup running Terminals immediately. Consolidating them into one decision removes the intermediate amendments and superseded webview/Files-button history while keeping the exact current rules in one place.

## Decision

### 1. Terminal place and Project membership

- **Place is computed by Core.** Core tracks each Terminal's current folder, the innermost known (non-hidden) Project whose canonical folder contains it (compared component by component), and — when projectless — the root of the enclosing Git repository, if any. Core sends the place on its own channel beside PTY output, never as a marker in the PTY stream (a program could print a fake marker).
- **Folder moves only at prompt or block end.** Core updates a Terminal's folder only on an OSC 633 `prompt` marker outside a block or an `end` marker carrying the running block's token ([`crates/oxide-platform/src/terminal.rs`](../../crates/oxide-platform/src/terminal.rs)), so a `cd` inside a running command moves nothing.
- **Membership regroups immediately when Projects change.** Adding a Project (which also unhides a hidden one) or rescanning Projects recomputes every Terminal's membership at once — even while a command is running — without moving its folder or restarting its shell ([docs/terminal-lifecycle.md](../terminal-lifecycle.md), E8 in Running).
- **Known Projects only; no "Open Projects".** Only known, non-hidden Projects group Terminals; Oxide never registers a repository automatically. A projectless Terminal inside an unregistered Git repository offers **Add as Project** on its row. A Project leaves the sidebar when its last Terminal closes and stays known in the **New Terminal picker**; there is no "Close project" (a group header offers **Close all terminals**).
- **Projectless Terminals.** A Terminal can open in the user's home folder outside any Project; its sidebar row shows its folder (`~`, `~/Desktop`) above its name.
- **Ids across the UI/Core boundary ([ADR-0016](0016-security-boundaries.md)).** A Terminal starts by Project id or in the home folder; **Add as Project** takes a Terminal id; a restored Terminal reaches its saved folder by typing `cd` into its new shell.

### 2. Split left sidebar (Terminals view + Files view)

- **Split sidebar.** The sidebar shows both views at once: **Terminals view** on top and **Files view** on bottom, separated by a draggable divider clamped so neither view shrinks below 15% (and 96 px). The share persists across launches (`oxide.layout.sidebar-files`), and double-clicking the divider restores 50/50. The Files shortcut (and View › Files) reveals the sidebar and focuses the Files view.
- **Terminals view grouping and order.** A Project appears in the sidebar only through its Terminals: with one Terminal, as a two-line row (Project name, then Terminal name); with two or more, as a foldable group headed by the Project name with one-line Terminal rows underneath. Initial placement follows creation order (a group sits where its oldest Terminal is; nothing reorders on activity). Terminals within a group, Projects (single-Terminal, folded, or unfolded), and standalone Terminals can be dragged to reorder, and **Session restore** preserves that order. Folded groups show their Terminal count and unfold when one of their Terminals is selected; the selected Terminal's Project carries the accent.
- **Files view follows the selected Terminal's folder.** The Files view lists the folder the selected Terminal's shell last reported, inside or outside a Project. A `cd` re-roots the tree; the end of every command and a filesystem watcher on the folder and its open subfolders reload it automatically (with no Refresh button; unwatcheable folders still reload on `cd` and command end).
- **Dropping files on the Files view copies them in.** Files and folders dragged from the OS file manager are copied, never moved, into the folder under the pointer: a folder's row is that folder, a file's row is the folder holding it, and everywhere else (blank space, the header) is the Terminal's folder. That folder is marked while dragging, a closed folder opens when the drag rests on it, and the tree scrolls near its edges. A taken name gets a number (`logo 2.png`), so nothing is replaced; what could not be copied is said in the view until the user closes it. A link inside a dropped folder stays a link, as in Finder, so nothing outside what was dropped is read. On an SSH host the same drop uploads over SFTP; there, and where Windows refuses links, a link to a file of the dropped folder becomes a copy of that file and any other link is left out and counted.
- **Core validates Files operations against the Terminal.** `list_terminal_dir`, `create_terminal_file`, `import_terminal_entries`, `terminal_file_in_project`, `watch_terminal_folders`, and `reveal_terminal_folder` take a Terminal id and resolve paths through Core's single canonical resolve function ([ADR-0016](0016-security-boundaries.md)). Actions that create, open, or watch also pass the folder the UI showed and fail if the shell has moved since.
- **Opening a file.** A single click selects and previews a file; a double click (or Enter/Space) opens it in the **Code workspace** of the innermost Project holding that file, even if the shell's folder itself is outside every Project. Outside every Project there is no Code workspace: files can be dragged into a Terminal, copied as a path, or revealed, but not opened.

### 3. Split centre (Terminal half | Code half) and right dock (Surfaces)

- **Split centre.** Opening a file splits the centre 50/50 with a draggable divider: **Terminal half** on the left, **Code half** on the right. Additional files open as tabs in the Code half; closing the last file closes the Code half so there is never an empty half.
- **Maximize and Code | Preview.** Each half has a maximize/restore button that hides the other half without closing it (shell, scrollback, tabs, and unsaved changes stay alive). For a dual-mode file while the Code half is maximized (and the Terminal half is hidden), the Code half may show same-file **Code | Preview** with a draggable divider; restoring the Terminal half collapses that inner split first so the outer centre never exceeds two visible columns.
- **Per-Project state and fitting.** Each Project owns its **Code workspace** (open buffers, split divider, maximized half) and keeps it while the user switches Terminals or Projects; selecting a projectless Terminal hides the Code half without closing open Project buffers. At narrow centre widths (< 720 px, two halves of 360 px), only the last-chosen half is shown using the same maximize mechanism. At the minimum window width, opening the right dock suspends the sidebar and vice versa.
- **Right dock.** Holds only the two GitHub **Surfaces** — **Issues** and **Pull request** — following the selected Terminal's Project (or stating that the Terminal is not in a Project).

## Considered options

- **Keep Open Projects in the sidebar and pin each Terminal to the Project it started in.** Rejected: stale Projects accumulate, quick shells in `~` are awkward, and the sidebar misrepresents where the shell actually is after `cd`.
- **Switch the sidebar between Terminals and Files (via a Files button or tab switch) instead of splitting it.** Rejected: hiding Terminals to browse files (or always rooting Files at the Project root instead of the shell's folder) added friction whenever `cd`ing around.
- **Defer Project regrouping until a running Command block finishes.** Rejected: leaves a Terminal outside a Project the user just added for its folder and adds pending-place complexity without strengthening the folder-stability guarantee.
- **Allow arbitrary nested editor splits in the centre.** Rejected: keeps the outer centre strictly **Terminal | Code**, with same-file **Code | Preview** allowed only when Code is maximized.

## Consequences

- A Terminal's identity is its own id: changing Projects never restarts its shell.
- Core resolves known Projects' canonical folders on startup, Project addition, and rescan; a Project whose folder is missing groups no Terminal until Projects are read again.
- `projects.opened_at` stays unread in SQLite for backwards compatibility ([docs/data.md](../data.md)).
- Terminal lifecycle state transitions and regrouping edge cases are pinned in [docs/terminal-lifecycle.md](../terminal-lifecycle.md) and Core's `terminal_places` / `project_terminals` / `terminal_files` tests.
