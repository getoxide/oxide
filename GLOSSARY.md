# Oxide

A desktop terminal app that knows your GitHub Projects: you open as many clean terminals as you like and run whatever you want in them; a terminal in a Project's folder joins that Project, with its GitHub Issues, pull requests and files at hand. Oxide does not know about agents; an agent CLI is just a command typed in a terminal. See ADR-0018.

## Language

## Projects

**Project**:
A folder on the user's machine holding a Git repository, usually linked to a GitHub repository. The unit everything else belongs to. Repositories found by the scan of the scan roots are known Projects, so the **New Terminal picker** lists them.
_Avoid_: Workspace, repo (when meaning the Oxide concept)

## Terminals

**Terminal**:
A shell session in a folder, shown in the centre of the window and listed in the sidebar. It belongs to the innermost known Project whose folder contains the folder its shell is in, or to no Project; this changes at the shell prompt as the user moves with `cd` (a `cd` inside a running command moves nothing), and at once when a Project containing its folder is added (ADR-0027). A projectless Terminal shows its folder (`~`, `~/Desktop`) above its name. New Terminals are named `Terminal N`, numbered across all Terminals. Core owns each shell, independent of the UI layer, so switching to another Terminal and back shows the same scrollback and a still-running process keeps running. A Terminal can be renamed in place from the sidebar (double-click, Force Click or Rename on its menu, as a file in the Finder) and closed there. Until it is renamed, its sidebar row shows the program a long-running command runs (`dnf` for `sudo dnf update`) and its default name again once the shell is idle; the name is a label, not a status. For an agent CLI it recognises (from the command, the shell's foreground process or what it prints, so `cc` aliased to `claude` counts) the row shows the agent's icon and, as its name, the session name the agent puts in the window title, else the agent's name (`Claude Code`, also after `/clear`); both are cosmetic and change nothing in how the Terminal behaves (ADR-0028). The shell is the user's own zsh (with their startup files, so aliases, `PATH` and plugins load as in any terminal) where zsh is their login shell, else bash; PowerShell on Windows. Ctrl+C reaches the running program as a key. It is a plain shell that Oxide does not interpret: whatever the user runs in it, an agent CLI included, runs with no Oxide launch flags, prompts or permissions; the only thing Oxide listens for is the **Terminal status** it reports. Terminals end when the user closes them or when Oxide quits. With **Session restore** on, the next launch reopens them with their names, folder and recent Command blocks, in new shells. See ADR-0018 and ADR-0023.
_Avoid_: Thread, session, console, tab, Agent terminal

**Terminal status**:
The mark on a Terminal's sidebar row: working (a turning arc), needs input, done or failed (each its own glyph); no mark when there is nothing to tell. The mark never outweighs the selection: it does not tint the row. An agent CLI says it through OSC 7501 (an idle one has no mark); any other command is working while it runs and ends done or failed by its exit status. Done, failed and needs input go once the user looks at the Terminal. A folded group shows its most urgent one. See ADR-0029 and ADR-0032.
_Avoid_: Thread status, running dot, badge

**New Terminal picker**:
The overlay opened by New terminal (the sidebar's top button, ⌘N on macOS, Ctrl+Shift+N on Linux and Windows). It asks where to open a Terminal: Home first; then the known Projects from most to least recently used (a Project is used when one of its Terminals is opened or selected); then never-used Projects alphabetically. It opens with the selected Terminal's Project preselected in a Current Project section above the rest (Home preselected when that Terminal is in no Project), so ⌘N then Enter opens another Terminal where the user already is. Projects show their name, with a short home-relative path (`~/code/oxide`). Typing filters it and Esc closes it. At its bottom, each with its own icon and an ellipsis since each asks for more, it registers new Projects (Add local folder as Project…, New Project… with `git init`, Clone from Git URL…, Clone from GitHub… through `gh`) and opens a Terminal in them; a form's error sits under the field it is about, says what to do and goes once that field changes, and Esc in a form goes back to the list. Project discovery does not depend on Settings: scan roots are built-in folders.
_Avoid_: Project palette, Project switcher, quick open

**Command block**:
One command entered in a Terminal, grouped with its output and exit status. It belongs to a persistent shell session, so its working directory and shell variables carry into the next Command block. While it runs its command line stays at the top with a spinner and elapsed time; a failure is marked by the block edge and an `exit N` badge; `exit` and Ctrl+C are not failures.
_Avoid_: Turn, Thread, agent message

## Layout

**Surface**:
One of the two tools, Issues and Pull requests, in the right panel named "Issues and pull requests". They are plain GitHub tools: they list, show and create issues, and list, show, create, review and merge pull requests, through `gh`, with no action that sends anything to an agent. Files is not a Surface: it is the **Files view** of the sidebar.
_Avoid_: Tab, pane, widget

**Terminals view**:
The top of the sidebar, above the **Files view**: the Terminals, in the order they were created. A Project shows up only through its Terminals, as a foldable group headed by its name, with a disclosure chevron, even with one Terminal, placed where its oldest Terminal is; projectless Terminals sit under their own heading. A folded group shows its Terminal count and unfolds when one of its Terminals is selected. The selected Terminal is marked by its row's fill and its Project by the accent on its icon. A group header offers New terminal here, Reveal, Copy path and Close all terminals, named and ordered as on a Terminal row's menu. See ADR-0032.
_Avoid_: Terminals tab, Projects view

**Files view**:
The bottom of the sidebar, below the **Terminals view** and split from it by a divider that is dragged up and down (a double click restores half and half): the file tree of the folder the selected Terminal's shell is in, inside or outside a Project. It follows the shell and the disk: a `cd` shows the new folder, and the end of each command or a change on disk reloads it. A click selects a file and previews it, and a double click (or Enter/Space) opens it, in the **Code workspace** of the Project holding it; outside every Project a file can be dragged, copied as a path or revealed, not opened. Its shortcut focuses it (ADR-0026).
_Avoid_: Files panel, Files Surface, explorer, navigator

**Code workspace**:
The Project's editor, shown in the **Code half** of the centre beside the **Terminal half** while a file is open. Either half can be maximized and restored; maximizing or a narrow centre hides the other half without closing it. It owns the file tabs, the native `gpui-kit` Code editor (with tree-sitter syntax highlighting) and the language servers; the **Files view** opens files into it. Each Project keeps its own Code workspace, so moving between Projects or Terminals keeps the open buffers and unsaved changes, and remembers the split, divider and maximized half. Opening the first file of a language offers to download its language support; downloads happen only after Install is pressed. The language button in its status bar opens a popover to switch the buffer's language mode and to see, install or restart that language's server.
_Avoid_: Editor pane, code tab, work mode

**Terminal half** and **Code half**:
The two halves of the centre, side by side, with a draggable divider. The Terminal half holds the selected Terminal; the Code half exists only while the Project has a file open, so there is never an empty half. Each Project remembers its divider and its maximized half.
_Avoid_: Pane, panel, split view

## Settings

**Settings**:
A sectioned preferences page, its sections in one navigation column and the open section's title as the page heading: **Appearance** (the built-in System, Oxide Dark or Oxide Light theme, System by default, and the font, weight and size of the interface, the Code editor and the Terminal, applied as soon as they are chosen), **Terminal** (the shell new Terminals start, whether it loads the user's configuration, and **Session restore**), **Code** (Code workspace editor options), **Updates** (the installed version, the last check and the update install or command), **Shortcuts** (customizable VS Code-inspired keyboard shortcuts with strict **Terminal priority**), and **GitHub** (whether Git and the GitHub CLI are installed). Every section, theme and switch is reachable with Tab; Esc closes Settings and returns to the Terminal. When a Terminal has focus, bare `Ctrl+<letter>` and terminal control keys pass straight through to the PTY unless explicitly rebound in Settings; Ctrl+N in a Terminal reaches the shell on Linux and Windows. There is no Themes section: Oxide reads no theme files from disk.

**Session restore**:
A Settings switch, on by default. Oxide then reopens what was open when it quit: the Terminals (names, the folder their shell was in and their last ten Command blocks, shown above a "Restored session" line, in new shells: programs that were running are not restarted), regrouped by the Project their folder is in, the folded groups, and each Project's Code workspace with its files. With nothing to restore, Oxide opens one Terminal in the home folder. Turning it off forgets the saved session.
_Avoid_: Workspace restore, persistence

**In-app update**:
How Oxide updates on macOS, Windows and the Linux AppImage: the **Update** button (in the titlebar, left of the Tools panel toggle, only while a newer release exists) or the Updates section downloads, verifies, installs and restarts Oxide. See ADR-0021.
_Avoid_: Auto-update, self-update

**Updater package**:
The file an **In-app update** downloads and verifies for one platform: the `.app` archive on macOS, the installer on Windows, the AppImage on Linux. Every release signs it with the update key and lists it in `latest.json`.
_Avoid_: update bundle, updater artifact

**Package install**:
Oxide installed from its `.deb` or `.rpm`, through APT or DNF. It never updates itself: the Update button and the Updates section explain the package-manager command and offer to type it in a Terminal, without running it.
_Avoid_: System install, distro install
