# Oxide

A desktop terminal app that knows your GitHub Projects: you open as many clean terminals as you like and run whatever you want in them; a terminal in a Project's folder joins that Project, with its GitHub Issues, pull requests and files at hand. Oxide does not know about agents; an agent CLI is just a command typed in a terminal. See ADR-0018.

## Language

## Projects

**Project**:
A folder on the user's machine holding a Git repository, usually linked to a GitHub repository. The unit everything else belongs to. Repositories found by the scan of the scan roots, those inside another repository's folders included, are known Projects, so the **New Terminal picker** lists them.
_Avoid_: Workspace, repo (when meaning the Oxide concept)

## Terminals

**Terminal**:
A shell session in a folder, shown in the centre of the window and listed in the sidebar. It belongs to the innermost known Project whose folder contains the folder its shell is in, or to no Project; this changes at the shell prompt as the user moves with `cd` (a `cd` inside a running command moves nothing), and at once when a Project containing its folder is added (ADR-0032). A projectless Terminal shows its folder (`~`, `~/Desktop`) above its name. New Terminals are named `Terminal N`, numbered across all Terminals. Core owns each shell, independent of the UI layer, so switching to another Terminal and back shows the same scrollback and a still-running process keeps running. A Terminal can be renamed in place from the sidebar (double-click, Force Click or Rename on its menu, as a file in the Finder) and closed there. Until it is renamed, its sidebar row shows the program a long-running command runs (`dnf` for `sudo dnf update`) and its default name again once the shell is idle; the name is a label, not a status. For an agent CLI it recognises (from the command, the shell's foreground process or what it prints, so `cc` aliased to `claude` counts) the row shows the agent's icon and, as its name, the session name the agent puts in the window title, else the agent's name (`Claude Code`, also after `/clear`); both are cosmetic and change nothing in how the Terminal behaves (ADR-0033). The shell is the user's own zsh (with their startup files, so aliases, `PATH` and plugins load as in any terminal) where zsh is their login shell, else bash; PowerShell on Windows. Ctrl+C reaches the running program as a key. It is a plain shell that Oxide does not interpret: whatever the user runs in it, an agent CLI included, runs with no Oxide launch flags, prompts or permissions; Oxide listens only for the **Terminal status** it reports and for links to a **New pull request** in its output. Terminals end when the user closes them or when Oxide quits. With **Session restore** on, the next launch reopens them with their names, folder and recent Command blocks, in new shells. See ADR-0018 and ADR-0032.
_Avoid_: Thread, session, console, tab, Agent terminal

**Terminal status**:
The mark on a Terminal's sidebar row: working (a turning arc), needs input, done or failed (each its own glyph, with the row tinted); no mark when there is nothing to tell. An agent CLI says it through OSC 7501 (an idle one has no mark); any other command is working while it runs, except on the alternate screen (an editor, a pager) and in an interactive SSH session, and ends done or failed by its exit status. Done, failed and needs input go once the user looks at the Terminal. A folded group shows its most urgent one. See ADR-0033.
_Avoid_: Thread status, running dot, badge

**New Terminal picker**:
The overlay opened by New terminal (the sidebar's top button or ⌘N). It asks where to open a Terminal: Home first; then the known Projects from most to least recently used (a Project is used when one of its Terminals is opened or selected); then never-used Projects alphabetically. It opens with the selected Terminal's Project highlighted (Home when that Terminal is in no Project), so ⌘N then Enter opens another Terminal where the user already is. Typing filters it and Esc closes it. At its bottom it registers new Projects (an existing folder, a new folder with `git init`, a clone from a Git URL or of one of the user's GitHub repositories found through `gh`) and opens a Terminal in them. Project discovery does not depend on Settings: scan roots are built-in folders.
_Avoid_: Project palette, Project switcher, quick open

**Command block**:
One command entered in a Terminal, grouped with its output and exit status. It belongs to a persistent shell session, so its working directory and shell variables carry into the next Command block.
_Avoid_: Turn, Thread, agent message

**SSH host**:
A server the user connects to natively over multiplexed SSHv2 and SFTP (`russh`), listed by the **Footer** and the **New Terminal picker**. It is either a non-wildcard `Host` alias from `~/.ssh/config` and the files it includes, read-only in Oxide (`Match exec` is refused), or a host added in Oxide (alias, address, user, port, authentication mode — password, key file, or SSH agent — optional jump host, optional default remote folder, and persistent-session toggle), kept in Oxide's own data, editable and deletable, and never written to `~/.ssh`. Password secrets are stored exclusively in the OS-native credential store (`oxide_platform::secrets`), never in SQLite, `ui-state.json`, or `~/.ssh`. Choosing a host connects natively (verifying `known_hosts`), deploys or reattaches `oxide-remote` when persistent sessions are enabled (falling back cleanly to direct SSHv2 PTY channels), and groups its remote Terminals as a Project-like group in the **Terminals view**. See ADR-0038.
_Avoid_: Remote, server, connection

## Layout

**Surface**:
One of the two tools in the right dock: Issues or Pull request. Each Terminal has its own right dock: whether it is open, which Surface it shows and which issue or pull request it has open; the dock's width is the same for all. When a Terminal shows a link to a **New pull request**, its dock opens on it (ADR-0035). They are plain GitHub tools: they list, show and create issues, and list, show, create, review and merge pull requests, through `gh`, with no action of their own that sends anything to an agent. A new issue or new pull request left half filled keeps everything entered, for its Terminal and Project, until it is created, discarded or Oxide quits. An issue or pull request row can be dragged onto a Terminal, which, as for a dropped file, only types its URL, without Enter, into whatever is there (the running program, or the command line at the prompt). Files is not a Surface: it is the **Files view** of the sidebar.
_Avoid_: Tab, pane, widget

**New pull request**:
A pull request of the user's, open, in the Project's repository, opened during the command or agent turn that shows its link. The first Terminal to show it opens its right dock on it, once, without being selected; a Settings switch, on by default, turns this off. See ADR-0035.
_Avoid_: detected PR

**Footer**:
The thin bar along the bottom of the window, below the sidebar, the centre and the right dock. Its right side holds, from left to right, **Oxygen**, the memory of Oxide and everything running in it (split by Terminal on click), **Local servers** and the **SSH hosts**, the last shown as its mark and the word *SSH* only. Its left side is empty. A Settings switch (*Show footer*, on by default) hides the whole bar. Its items are reached with the keyboard like the rest of Oxide.
_Avoid_: Status bar (that is the Code workspace's own bar), bottom bar

**Oxygen**:
The **Footer** control that keeps the computer from sleeping on idle: *Off* (the default), *Always*, or *While working* (only while a Terminal's **Terminal status** is working). The display may still sleep. Its mark, two oxygen atoms drawn as one, fills and turns to the accent while Oxide is keeping the computer awake. The mode is remembered across launches.
_Avoid_: Caffeinate, keep awake, no-sleep, Agent mode

**Local servers**:
The **Footer** item listing what listens on TCP ports on the machine. Under *In Oxide*: every program running in an Oxide Terminal (background jobs and programs with no port included), with its ports. These can be opened in the browser, have their URL copied, be jumped to, or be stopped as Ctrl+C would after a confirmation. Under *Outside Oxide*, shown only once the user turns on *Show servers started outside Oxide* (off by default, remembered across launches): the user's own processes started outside Oxide that listen on a port, which can be opened or copied and which Oxide never stops. Its badge counts only the ports listening in Oxide's Terminals.
_Avoid_: Ports panel, services, Project Services (removed, ADR-0018)

**Terminals view**:
The top of the sidebar, above the **Files view**: the Terminals, initially in the order they were created. A Project (or connected **SSH host**) shows up only through its Terminals: with one, as the first line of that Terminal's two-line row; with two or more, as a foldable group headed by its name (and SSH icon for remote hosts, with `+` new remote Terminal and **Disconnect (keep running)** / **Reconnect** actions), placed where its oldest Terminal is. Terminals within a group, Projects/SSH host groups (whether single-Terminal, folded, or unfolded), and single open Terminals can be dragged to reorder, and **Session restore** preserves that order. A folded group shows its Terminal count and unfolds when one of its Terminals is selected. The selected Terminal's Project or SSH host is marked with the accent. A group header offers New terminal here, Reveal, Copy path and Close all terminals (or Disconnect / Reconnect for an SSH host).
_Avoid_: Terminals tab, Projects view

**Files view**:
The bottom of the sidebar, below the **Terminals view** and split from it by a divider that is dragged up and down (a double click restores half and half): the file tree of the folder the selected Terminal's shell is in, inside or outside a Project, or on a connected **SSH host** over SFTP. It follows the shell and the disk (or `oxide-remote` live watch / SFTP polling for remote Terminals): a `cd` shows the new folder, and the end of each command or a change on disk reloads it. When that folder no longer exists, it says so instead. A click selects a file and previews it, and a double click (or Enter/Space) opens it, in the **Code workspace** of the Project or SSH host holding it; outside every Project (and not on a connected SSH host) a file can be dragged, copied as a path or revealed, not opened. Files and folders dragged from the OS file manager are copied into the folder under the pointer: a folder's row is that folder, a file's row is the folder holding it, and anywhere else is the folder shown. The folder is marked while dragging, and a name already taken gets a number, so nothing is replaced. Its shortcut focuses it (ADR-0032, ADR-0038).
_Avoid_: Files panel, Files Surface, explorer, navigator

**Code workspace**:
The Project's (or connected **SSH host**'s) editor, shown in the **Code half** of the centre beside the **Terminal half** while a file is open. Either half can be maximized and restored; maximizing or a narrow centre hides the other half without closing it. It owns the file tabs, the native `gpui-kit` Code editor (with tree-sitter syntax highlighting, Find/Replace, Quick Open, and media previews) and, for local Projects, the language servers; the **Files view** opens files into it (and remote files save atomically over SFTP). Each Project and SSH host keeps its own Code workspace, so moving between Projects, SSH hosts, or Terminals keeps the open buffers and unsaved changes, and remembers the split, divider and maximized half. Opening the first file of a language in a local Project offers to download its language support; downloads happen only after Install is pressed. The language button in its status bar opens a popover to switch the buffer's language mode and to see, install or restart that language's server.
_Avoid_: Editor pane, code tab, work mode

**Terminal half** and **Code half**:
The two halves of the centre, side by side, with a draggable divider. The Terminal half holds the selected Terminal; the Code half exists only while the Project has a file open, so there is never an empty half. Each Project remembers its divider and its maximized half.
_Avoid_: Pane, panel, split view

## Settings

**Settings**:
Oxide's preferences, over the whole window: they take the place of the sidebar, the centre and the right dock, while the title bar stays and the **Footer** moves under their navigation. *Back to Oxide*, Esc, the title bar button and the shortcut close them and give back what was open, with the keyboard focus where it was. The navigation lists eight pages: **General** (**Session restore**, **Oxygen**, the **Footer** and the servers started outside Oxide, and updates: the installed version, the last check and the update install or command), **Appearance** (the built-in System, Oxide Dark or Oxide Light theme, and the font of the interface and of issues and pull requests), **Shortcuts** (customizable VS Code-inspired keyboard shortcuts with strict **Terminal priority**), **Terminal** (its font, *Cursor movement*: how the cursor travels to its next place, *Instant*, *Smooth* (the default), *Elastic* or *Snappy*, applied at once in open Terminals; the shell new Terminals start, whether it loads the user's configuration, and SSH uploads), **Code** (Code workspace editor options, its font, and whether wide tables scroll or wrap in the Markdown preview), **Languages** (the installed and the user's own language servers), **Projects** (the folders Oxide scans for Git repositories, and a rescan) and **GitHub** (whether Git and the GitHub CLI are installed, how long a merged pull request stays listed, and whether a **New pull request** opens on its own). A search field finds options and shortcuts across the pages by name, explanation, choice or everyday word. A change applies as soon as it is made; an option away from its default shows a button that resets it, and a page with such options one that resets the page. When a Terminal has focus, bare `Ctrl+<letter>` and terminal control keys pass straight through to the PTY unless explicitly rebound in Settings. There is no Themes page: Oxide reads no theme files from disk.
_Avoid_: Preferences window, Settings section

**Session restore**:
A Settings switch, on by default. Oxide then reopens what was open when it quit: the local Terminals (names, the folder their shell was in and their last ten Command blocks, shown above a "Restored session" line, in new shells: programs that were running are not restarted), remote SSH Terminals (disconnected: Oxide contacts no SSH host until the user reconnects, which reattaches to live `oxide-remote` PTY sessions with bounded scrollback and offline OSC 7501 status replay, or starts a fresh remote shell if the remote session ended), regrouped by the Project or SSH host they belong to, the folded groups, and each Project's or SSH host's Code workspace with its files. With nothing to restore, Oxide opens one Terminal in the home folder. Turning it off forgets the saved session.
_Avoid_: Workspace restore, persistence

**In-app update**:
How Oxide updates on macOS, Windows and the Linux AppImage: the **Update** button (in the titlebar, left of the Tools panel toggle, only while a newer release exists) or the Updates group of the General page in Settings downloads, verifies, installs and restarts Oxide. The restart asks first only when programs run in the Terminals or files are unsaved; if the user cancels, the button becomes *Restart to update*. See ADR-0021.
_Avoid_: Auto-update, self-update

**Updater package**:
The file an **In-app update** downloads and verifies for one platform: the `.app` archive on macOS, the installer on Windows, the AppImage on Linux. Every release signs it with the update key and lists it in `latest.json`.
_Avoid_: update bundle, updater artifact

**Package install**:
Oxide installed from its `.deb` or `.rpm`, through APT or DNF. It never updates itself: the Update button and the Updates group in Settings show the package-manager command instead.
_Avoid_: System install, distro install
