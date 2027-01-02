# Terminal and Code

The centre shows the selected Terminal: a shell in the home folder or in a
Project's folder (ADR-0018, ADR-0032). Opening a file from the **Files view** shows that Project's Code
workspace in a half beside the Terminal, with a divider and maximize/restore
buttons; switching keeps open buffers and terminal processes alive. The Files view,
the lower part of the sidebar below the Terminals (ADR-0032), is the navigator for the
selected Terminal's current folder, not an editor: it follows the shell's `cd`, a single
click selects a file, and a double click (or Enter/Space on a focused row) opens it in
the Code half of the Project holding it.

## Sidebar and focus mode

Use the top-left title bar button to hide or restore the Terminals and Files
sidebar. Oxide remembers its width and visibility across launches.

**Toggle Focus Mode** hides both side panels. Press **⌘⇧M** on macOS or
**Ctrl+Shift+M** on Windows and Linux to enter focus mode, then press it again
to restore the layout. Opening either panel manually leaves focus mode and
shows only that panel. Focus mode ends when you quit Oxide.

Change the shortcut under **Settings → Shortcuts → Navigation → Toggle focus mode**.

### Preview a hidden panel

Pause at the left or right edge below the title bar to slide the hidden panel
over the workspace. The Terminal keeps its width and keyboard focus. You can
browse Files or switch between Issues and Pull requests even in focus mode.

Move back to the centre to dismiss the preview, or use the corresponding title
bar button to keep the panel open. While you edit a field or use a context menu,
the preview waits for you to finish. Both edges are enabled by default. Change
either under **Settings → General → Reveal panels on hover**.

## Terminal

Commands entered in the bottom composer run in one persistent PowerShell session
on Windows and a POSIX shell on macOS/Linux. Each block keeps command output and
exit status together. `cd` and shell variables carry over between commands.

- Ctrl+C clears the unsubmitted command and discards the draft saved when
  browsing history. On Windows and Linux, Ctrl+C copies selected command or
  output text first, preserving the draft.
- Enter runs a command; Shift+Enter adds another line.
- Right accepts the inline suggestion from your latest matching command.
- Tab requests shell completion, independently of history. Windows uses
  PowerShell's `TabExpansion2` in the live session, including its current directory,
  aliases and registered completers. POSIX completion covers files and PATH commands.
- Up opens the history picker; Up/Down navigate it, Enter inserts a command, and
  Escape dismisses it. Ctrl+R focuses its search field.
- Interact with a running program directly in its output terminal; Ctrl+C
  interrupts it. A shell that exits offers "Start a new shell".
- Cursor-addressed and alternate-screen applications use the central viewport.
  Output redraws do not resize the PTY. On every shell a Command block marks its
  own end as soon as its command finishes; the shell prompt marks the end only of
  a block stopped by Ctrl+C, so Ctrl+C leaves the shell usable. Tab completes in
  the folder the shell last reported: at the end of the running block, or at a
  prompt outside any block. A long command is typed in short lines, so one sent
  while startup files run is not cut at the terminal's line limit.
- Each Terminal's states, what every event does in each of them, and how its Project membership changes: [docs/terminal-lifecycle.md](terminal-lifecycle.md).
- The Terminal header shows the shell and its current directory, which follows
  every `cd`. A Command block shows only its command and one status: a spinner
  while it runs, then its duration, or `exit N` beside the duration when it
  fails. Output is always shown; select it to copy. `clear` or Ctrl+L clears
  the blocks.

History retains up to 300 commands per Terminal in local application storage.
Output is session-only: the latest 24 blocks retain up to 256 KiB each, with an
explicit truncation notice. This is a local terminal workflow, not a Warp account
integration or Warp's AI service.

## Code

The Code workspace opens files in tabs. The Files view navigates the Terminal's folder:
a click selects a file and a double click (or Enter/Space on a focused row) opens
it here, in the Code half. The native `gpui-kit` `Editor` provides tree-sitter
syntax highlighting, indentation, bracket pairing, undo/redo, and Find/Replace.
Local LSP servers add diagnostics, completion, hover information, and go-to-definition
where supported. Problems shows errors and warnings in open files and jumps to
their locations.

- The **Find file** button (or Quick Open) finds a file by name in the Project.
- Ctrl+S / ⌘S: save; Ctrl+Shift+S / ⌘Shift+S: save all.
- Ctrl+F / ⌘F: Find in file.

The editor handles complete UTF-8 text files up to 1 MiB. Larger and binary files
are not opened for editing; they remain listed in Files. Saves replace files
atomically and refuse to overwrite a buffer whose original content has changed on
disk. Quitting asks about unsaved buffers and offers Save all, Discard, or Cancel.

## First-use language support

Opening a supported file offers **Install support** when its server is missing.
Choosing Later dismisses that language's offer. The download does not start
merely by opening a file.

The language button at the right of the Code status bar shows the buffer's
language mode and, for a managed language, its server's state. Clicking it opens
a popover that:

- switches the buffer's language mode (filter the list, then pick one); moving
  into or out of a managed language opens the buffer on that language's server or
  closes it on the old one, so diagnostics and completion follow the mode;
- shows the server's state: Ready, Connecting, Not installed or Stopped, with the
  reason when it stopped;
- offers **Install support** (or **Reinstall support** once installed) with live
  progress, whether or not the first-use offer was dismissed;
- offers **Restart server**, which restarts only that language's server and
  reopens its buffers on it.

Escape or a click outside closes it and returns focus to the button. Language
server messages point here rather than to Settings.

The editor has no Save or Format buttons and no file path row under the tabs:
save with Ctrl+S / ⌘S, and find the full path on the tab's tooltip, the open
files list or the tab's Copy path.

| Files | Server |
| --- | --- |
| Python | Pyright |
| C / C++ | clangd |
| JavaScript / TypeScript, JSX / TSX | typescript-language-server |
| Rust | rust-analyzer |

Tools install under Oxide's `tools/` directory in its application home.
clangd and rust-analyzer come from their official GitHub releases. Python and
TypeScript use npm packages in a private prefix, run by a private Node.js
downloaded from nodejs.org. Every download is pinned and verified by SHA-256
before it is used. No elevated installer is used by the default Install action.
The sources, pins and checksum rules are in
[docs/contracts.md](contracts.md#language-support-downloads).

TypeScript uses a Project's JavaScript SDK when available, otherwise its compatible
managed TypeScript 6 SDK. TypeScript 7's native package does not ship tsserver.js.
Python/TypeScript package versions are pinned to the tested versions. Updates are
explicit installs, not background activity.

A server can also be named by hand in `language-servers.json` in the application
home (`~/.oxide`): an executable, a JSON array of arguments and an optional Python interpreter.
Rust project diagnostics need a Rust toolchain; Python imports depend on the
selected environment. For C/C++ project flags, provide `compile_commands.json` or
clangd arguments such as `--compile-commands-dir`.

Official clangd Linux binaries target x86_64. Other architectures can name a
server installed through their own package manager in `language-servers.json`.

## Dropping files

Dropping files onto a terminal types their paths, quoted literally and without
submitting them. Pasting images no longer saves a file: Oxide has no attachments
(ADR-0018).

## Validation

Offline workbench integration tests use a local LSP fixture and real shell PTYs:

```sh
cargo test -p oxide-core --test workbench
```

Opt-in tests download and launch the real four language servers inside disposable
application homes; ordinary CI skips these network-dependent tests:

```sh
cargo test -p oxide-core --test language_install_live -- --ignored --nocapture
```

Headless GPUI UI integration tests cover the shell layout, Terminal view,
Settings, and Code workbench:

```sh
cargo nextest run -p oxide-app --test ui_integration
```
