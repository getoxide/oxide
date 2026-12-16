# Files follow the Terminal's folder in a split sidebar

> Superseded by [ADR-0032](0032-workspace-layout-and-terminal-place.md) (consolidated with ADR-0020, ADR-0023, and ADR-0027 into one workspace layout and Terminal place ADR).

The sidebar no longer switches between a Terminals view and a Files view: it shows both at once, the **Terminals view** above and the **Files view** below, split by a divider the user drags up and down. The Files view shows the folder the selected Terminal's shell is in, not its Project's root, and follows it as the shell moves. This supersedes the "two states" part of [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md) and the "Files follows the selected Terminal's Project" part of [ADR-0023](0023-terminals-follow-their-folder-into-projects.md).

## Background

Reaching the files meant Open Files on a Project's menu, which replaced the Terminals with the tree; going back meant the "← Project · Terminals" header. The tree always started at the Project's root, wherever the shell was, and a Terminal outside every Project had no files at all. Users `cd` around and expect the file list to be where they are.

## Decision

- **Split sidebar.** The Terminals view takes the top and the Files view the bottom. The divider's share is clamped so neither view gets smaller than 15% of the sidebar (and 96 px), is remembered across launches, and a double click restores half and half. Open Files leaves the Project group and Terminal row menus; its shortcut (and View › Files) shows the sidebar and focuses the Files view.
- **The Terminal's folder.** The Files view lists the folder the selected Terminal's shell last reported (its OSC 633 marker, ADR-0023), inside or outside a Project. A `cd` re-roots the tree; the end of every command reloads it and its open folders, so files a command made or removed show up without a refresh. It also watches the folder and each open folder inside it, without their subfolders, and reloads when an entry is added, removed, renamed or changed, so changes made by other programs show within a moment and there is no Refresh button. A folder the system will not watch still lists; it just follows the disk only when the shell moves or a command ends.
- **Core takes the Terminal, not a path.** `list_terminal_dir`, `create_terminal_file`, `terminal_file_in_project`, `watch_terminal_folders` and `reveal_terminal_folder` take a Terminal id and resolve paths inside its folder through the one resolve function (ADR-0016). The three that act on a file or watch a folder also take the folder the caller showed and refuse when the shell has moved since, so a file is never created or opened in a folder the user did not see. `create_terminal_file` writes outside a checkout, which its doc comment states; each argument has a negative test.
- **Opening a file.** A file opens in the Code workspace of the innermost Project holding it, even when the shell's folder itself is outside every Project. Outside every Project there is no Code workspace: such files can be dragged into a Terminal, copied as a path or revealed, but not opened.

## Consequences

- `GLOSSARY.md`'s **Terminals view** and **Files view** are now the two halves of the sidebar, not its two states.
- The workspace model loses its Files-open state and gains the divider's share (`oxide.layout.sidebar-files`).
