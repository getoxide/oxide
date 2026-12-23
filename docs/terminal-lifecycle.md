# Terminal lifecycle

What a Terminal does from its start to its end, and what each event does in each state. Behaviour in prose:
[docs/workbench.md](workbench.md) "Terminal" and the glossary ("Terminal", "Session restore"). The decisions drawn here are
[ADR-0018](adr/0018-projects-and-plain-terminals.md) (Projects and plain Terminals) and
[ADR-0032](adr/0032-workspace-layout-and-terminal-place.md) (workspace layout and folder-following Terminal place, consolidating ADR-0020, ADR-0023, ADR-0026, and ADR-0027).
Markers are named, not defined: their format is the contract in the module docs of
[`crates/oxide-platform/src/terminal.rs`](../crates/oxide-platform/src/terminal.rs). Core reads them in `ShellMarkers`
(`crates/oxide-core/src/terminal.rs`) and the view reads them with Core's `BlockParser` (`crates/oxide-core/src/terminal/blocks.rs`).

A Terminal has two halves with different lifetimes. The **view** (`TerminalSessionView`, `crates/oxide-terminal-ui/src/session_view.rs`)
is the Terminal's identity: its tab id, name, Command blocks and saved session. Its state and rules are in the plain
`TerminalModel` the view owns (`crates/oxide-terminal-ui/src/model/`), tested without a window; input, focus, scrolling
and drawing are in the view (`crates/oxide-terminal-ui/src/session_view/`). The **shell** is a Core
`TerminalSession` (`crates/oxide-core/src/terminal.rs`) with its own id. A new shell replaces the old one under the same
view, and a change of Project never restarts a shell (ADR-0032).

## States

```mermaid
stateDiagram-v2
    state "At a prompt" as AtPrompt
    state "Running a Command block" as Running
    state "Shell exited" as Exited

    [*] --> Starting: New terminal
    [*] --> Restored: launch, Session restore on
    Restored --> Starting: view starts a shell
    Starting --> AtPrompt: first prompt marker
    Starting --> Running: command sent before the first prompt
    AtPrompt --> Running: Enter
    AtPrompt --> AtPrompt: prompt marker, cd moves the place
    Running --> AtPrompt: end marker with the block's token
    Running --> Running: Project added, place worked out again
    Starting --> Exited: shell ends
    AtPrompt --> Exited: shell ends
    Running --> Exited: shell ends
    Exited --> Starting: Start a new shell
    Starting --> Closed: close
    AtPrompt --> Closed: close
    Running --> Closed: close
    Exited --> Closed: close
    Restored --> Closed: close
    Closed --> [*]
```

| State | What it is | Decided by |
| --- | --- | --- |
| Starting | The shell is spawned and its startup files run. No `prompt` marker has arrived. The folder is the one it was started in: the Project's, or home. | `Core::start_block_terminal`, `TerminalSession::spawn` |
| At a prompt | The shell is alive and no block runs (`block_token` is empty). Its first `prompt` marker means the startup files ran and the line editor reads input. | `TerminalSession::runs_block` is false |
| Running a Command block | `run_block` set the block's token and no `end` marker with it has arrived. | `TerminalSession::run_block`, `follow` |
| Shell exited | The PTY output ended, so Core ended every view's output channel and the view shows "Shell exited." with "Start a new shell". The end is the channel's, never a marker: a program cannot print it. Core also drops a view that falls behind, which ends its channel too, so the view asks Core (`terminal_output_ended`) before it shows the shell exited. Core still holds the shell's record, its last folder and its place. | `read_output` (`Subscribers::end`), `bridge_channel_until_end`, `output_channel_ended` and `shell_exited` in the view |
| Closed | Core removed the shell (`close_terminal`, which kills its process group) and the view removed the Terminal with its saved session. Final. | `Core::close_terminal`, `WorkspaceModel::close_terminal` |
| Restored | After a launch with Session restore on, the view exists with its name, saved folder, Project and last ten blocks above a "Restored session" line, and has no shell yet. Programs that were running are not restarted. | `TerminalModel::new`, `preferences::restore_session`, `CommandBlock::from_restored` |

Quit is not a state: it ends every shell (`Core::shutdown`) and keeps the saved sessions, so each Terminal comes back as Restored. With
Session restore off, nothing is saved and the next launch opens one Terminal in the home folder.

## Events

| Id | Event | Source |
| --- | --- | --- |
| E1 | The user presses Enter on a command | `submit_command` (view), `Core::run_terminal_block`, `TerminalSession::run_block` |
| E2 | A `prompt` marker with a different folder: `cd` at a prompt | `follow`, `PlaceTracker::moved_to` |
| E3 | A `prompt` marker with the same folder | `follow` |
| E4 | An `end` marker with the running block's token: the end of a block | `follow`, `process_pty_bytes` |
| E5 | An `end` marker that does not match: another token, or the same token again after its block ended | `follow`, `process_pty_bytes` |
| E6 | A `start` marker | `process_pty_bytes` (Core does not read it) |
| E7 | The shell ends (PTY output ends, and with it every view's output channel) | `read_output`, `shell_exited` |
| E8 | A Project is added (or Projects are scanned again) | `Core::refresh_places`, `PlaceTracker::refresh` |
| E9 | A shell is started: Start a new shell, or the view starts it at launch | `start_shell`, `Core::start_block_terminal` |
| E10 | The user closes the Terminal | `Core::close_terminal` |
| E11 | Oxide quits and is launched again | `Core::shutdown`, `read_session` |

The folder in E2 and E4 is the one the marker carries. Core moves the Terminal only when it is absolute and an existing
folder (`follow`); otherwise nothing moves.

## Transitions

Each cell is the new state, then what else happens. "Nothing" means no change in the state, the folder or the place.

### Starting

| Event | Result |
| --- | --- |
| E1 | **Running.** The block's token is set at once and its script waits in Core's `InputGate`: each of its lines (a long command is typed in short lines) is typed at a `prompt` marker, the first one at the first prompt, so a slow start cannot drop input. After `PROMPT_WAIT` without a prompt the rest is typed anyway, until the shell marks a prompt again. Keys sent after a waiting block wait behind it, and stopping the block (`interrupt_terminal`, or a Ctrl+C with no other key waiting before it: the view sends keys one write at a time) drops what still waits: `run_terminal_block` returns `Error::CommandBlockStopped`, and the view ends the block with exit status 130, as Ctrl+C ends a running one, and shows no error. For the folder, the `prompt` markers that follow are E2/E3 in Running: ignored. |
| E2 | **At a prompt.** The folder moves; the place is worked out again (it can change the Project). |
| E3 | **At a prompt.** The place is worked out again, and it is sent only if it changed. |
| E4 | Nothing. No block runs, so Core's token (`None`) matches nothing. |
| E5 | Nothing (same reason). |
| E6 | Nothing. |
| E7 | **Shell exited** (for example a startup file that exits). |
| E8 | Stays Starting. The place of the start folder is worked out again; the Terminal can join or leave a Project. |
| E9 | Nothing. The view starts its shell once; the button is offered only in Shell exited. |
| E10 | **Closed.** |
| E11 | Closed with Oxide, then **Restored** on the next launch. |

A start that fails (`start_block_terminal` returns an error: no shell, unknown Project id) leaves the view with no shell and shows
the error; no Core Terminal exists.

### At a prompt

| Event | Result |
| --- | --- |
| E1 | **Running.** Core sets the token and types the block's script, a line per `prompt` marker (`InputGate`). |
| E2 | Stays. The folder moves and the place is worked out again: the Terminal joins, changes or leaves a Project. The shell, the view and its blocks are untouched. |
| E3 | Nothing visible. The place is worked out again (a `git init` in the folder puts it in a repository); nothing is sent if it is equal. |
| E4 | Cannot happen: there is no running block. If a program prints one, it is E5. |
| E5 | Nothing. Core ignores it (`follow`: the token is empty or different) and the view ignores it (no `active_token`). This is a marker that arrives after its block ended. |
| E6 | Nothing. |
| E7 | **Shell exited.** |
| E8 | Stays. The place of the last reported folder is worked out again; the Terminal can join or leave a Project. |
| E9 | Nothing (not offered). |
| E10 | **Closed.** |
| E11 | Closed with Oxide, then **Restored**. |

### Running a Command block

| Event | Result |
| --- | --- |
| E1 | Nothing. `submit_command` returns while the view is running; the keys go to the running program as input (`write_terminal`), after any lines of the block still waiting in `InputGate`. A Ctrl+C is a key too: the shell ends the block by its own prompt hook, as E4, unless the block still waits in `InputGate`: then it is dropped, as in E1 of Starting. |
| E2 | Nothing. `follow` returns while a token is set, so the folder and the place stay where they were, even if the program `cd`'d. |
| E3 | Nothing (same reason). |
| E4 | **At a prompt.** The token is cleared; the folder moves; the place is worked out again (the only moment a block can change the Terminal's folder); the branch is read again; the view shows the exit status, updates the history and saves the session. |
| E5 | Nothing. The token differs, so Core and the view ignore it. A program inside the block cannot move the Terminal by printing one. |
| E6 | Nothing for Core. The view marks its block started. |
| E7 | **Shell exited.** The view ends every unfinished block with no exit status ("shell exited"). Core's token stays set, so `runs_block` stays true for the dead shell. |
| E8 | Stays Running. The place of the last reported folder is worked out again, so the Terminal can join or leave a Project while its command runs, though its folder has not moved. `PlaceTracker::update` does not look at the block. |
| E9 | Nothing (not offered). |
| E10 | **Closed.** Core ends the shell and its process group. |
| E11 | Closed with Oxide, then **Restored**. The running command is not restarted. |

### Shell exited

| Event | Result |
| --- | --- |
| E1 | Nothing. `submit_command` returns when the view is closed. |
| E2, E3, E4, E5, E6 | Cannot arrive. The output thread ended and every output channel with it. |
| E7 | Cannot happen again. |
| E8 | Stays. Core keeps the shell's record, so its last folder is worked out again; the Terminal can join or leave a Project and the sidebar follows. |
| E9 | **Starting.** `start_shell` closes the old shell in Core, starts a new one in the folder of the Project the view was built with (or the home folder), then types a `cd` to the folder the old shell was last in, as a restored Terminal does (`forget_shell`, `change_directory_line`); the next `prompt` marker is E2. If the folder is gone the `cd` fails silently. The old blocks stay above. |
| E10 | **Closed.** |
| E11 | Closed with Oxide, then **Restored**. |

### Closed

Every event on a closed Terminal is nothing. The row is gone from the sidebar, `Core::terminal` answers `unknown terminal`,
and nothing is saved.

| Event | Result |
| --- | --- |
| E1 | Nothing. Not reachable. |
| E2 to E7 | Nothing. The shell is gone and nothing reads its output. |
| E8 | Nothing. `refresh_places` visits only the open shells. |
| E9 | Nothing. Not offered. |
| E10 | Nothing. A second close is an `unknown terminal` error that the callers discard. |
| E11 | Nothing. `WorkspaceModel::close_terminal` removed the saved session, so it is not restored. |

### Restored

| Event | Result |
| --- | --- |
| E1 | Nothing. The view has no shell (`shell_id` is none), so the command line is disabled. |
| E2 to E7 | Nothing. There is no shell to print a marker. |
| E8 | Nothing in Core (it has no shell for this Terminal). The saved Project stays on the row until the new shell reports its place. |
| E9 | **Starting.** The view starts a shell in its saved Project's folder (or home), then types a `cd` to the saved folder into it (`change_directory_line`); the next `prompt` marker is E2 and moves the place. If the folder is gone the `cd` fails silently and the shell stays where it started. If the Project no longer exists, `start_block_terminal` fails and the view shows the error. |
| E10 | **Closed.** There is no shell to end; the saved session is removed. |
| E11 | Stays Restored. Nothing was started, and the saved session is kept. |

## Project membership

Core works out a Terminal's place (`TerminalPlace`: folder, Project id, repository) with `place::locate`: the innermost known,
non-hidden Project whose canonical folder contains the shell's folder, else the repository root around it, else nothing. It sends
the place on its own channel (`subscribe_terminal_place`), never as a marker in the PTY output, so a program cannot fake one.

```mermaid
stateDiagram-v2
    state "In a Project" as In
    state "In no Project" as Out

    [*] --> In: started in a Project
    [*] --> Out: started in the home folder
    Out --> In: folder moves into a known Project
    Out --> In: a Project containing the folder is added
    Out --> In: Add as Project
    In --> Out: folder moves out of every Project
    In --> In: folder moves into an inner Project, or into another one
```

| Event | Effect on membership | Decided by |
| --- | --- | --- |
| `cd` at a prompt (E2) | Worked out for the new folder. | `follow`, `locate` |
| End of a block (E4) | Worked out for the folder the shell reports at the end. | `follow`, `locate` |
| `cd` or any folder change inside a running block | Nothing until its end marker. | `follow` |
| A Project is added (which also shows a hidden one again), or Projects are scanned again (E8) | Every open shell's place is worked out again, in every state that has a shell, including while a command runs. | `Core::refresh_places` |
| Add as Project on a Terminal that is in no Project but in a repository | Registers the repository root and the Terminal joins it at once, in any state that has a shell. It fails for a Terminal in a Project or in no repository. | `Core::add_terminal_project` |
| The folder of a known Project is missing | It groups no Terminal until the Projects are read again, even when the folder is back. | `known_projects` (ADR-0032) |

A change of Project changes the sidebar grouping and the tools that follow the Terminal's Project (Code, Issues, Pull request) and nothing else; the Files view follows the shell's folder, not its Project (ADR-0032):
the shell, its blocks and its id stay.

## Decided in #683

[#683](https://github.com/getoxide/oxide/issues/683) settled the cases the code decided beyond ADR-0023:

- A Project added while a command runs regroups the Terminal at once (E8 in Running). ADR-0027 records it: the folder moves only at a
  prompt or at the end of a block, but membership follows the known Projects at any time.
- The end of a shell is the end of Core's output channel, not a `closed` marker. A program that prints the old marker shows nothing and
  changes no state.
- "Start a new shell" returns to the folder the old shell was in (E9 in Shell exited).

## Remote SSH Terminals (disconnect and reattach)

A remote SSH Terminal is grouped under its **SSH host** rather than a local Project ([ADR-0038](adr/0038-native-ssh-transport-and-oxide-remote.md)). When connected in **Persistent** mode (`oxide-remote`), the remote PTY lives in the `oxide-remote` daemon on the server rather than inside Oxide's local process, so disconnecting or restarting Oxide does not end the remote shell.

```mermaid
stateDiagram-v2
    state "Connected (live remote PTY)" as RemoteLive
    state "Disconnected (keep running)" as RemoteDetached
    state "Shell exited" as Exited

    [*] --> RemoteLive: open SSH Terminal
    [*] --> Restored: launch, Session restore on
    RemoteLive --> RemoteDetached: Disconnect (keep running) / network drop
    RemoteLive --> Exited: remote shell exits (EOF)
    RemoteLive --> Closed: close Terminal (terminates remote PTY)
    RemoteDetached --> RemoteLive: Reconnect & reattach (scrollback + offline OSC 7501 replay)
    RemoteDetached --> Exited: Reconnect & remote session already gone
    RemoteDetached --> Closed: close Terminal
    Restored --> RemoteLive: Reconnect & reattach (when remote_session_id alive)
    Restored --> RemoteLive: Reconnect & open fresh remote shell (when gone or DirectFallback)
    Closed --> [*]
```

| Event | Result |
| --- | --- |
| **Disconnect (keep running)** or network drop | `Core::disconnect_ssh_host` closes the `russh` transport; local `TerminalSession` channels close without sending `CloseSession` to `oxide-remote`, so the remote PTY stays alive on the server. The sidebar group shows **Disconnected** with **Reconnect**. |
| **Reconnect** (`oxide-remote` session alive) | `Core::connect_ssh_host` opens a new `russh` session, `oxide-remote stdio` lists live sessions, and `Core::attach_ssh_terminal` reattaches to `remote_session_id`, replaying bounded scrollback, current `cwd`, foreground process, and any offline OSC 7501 status. |
| **Reconnect** (`oxide-remote` session ended or `DirectFallback`) | If `remote_session_id` is no longer alive (or host uses direct SSHv2 PTY channels), reconnecting marks the old Terminal exited or opens a fresh remote shell in the saved folder. |
| **Explicit Close** (`close_terminal`) | Sends `CloseSession` to `oxide-remote` (terminating the remote PTY and removing it from `list_remote_ssh_sessions`), or closes the direct SSHv2 PTY channel, and removes the saved session. |
| **Quit & Session restore** | `Core::shutdown` tears down the local SSH transport without terminating `oxide-remote` PTYs; on next launch, restored SSH Terminals carry their `ssh_host_key` and `remote_session_id` so reconnecting reattaches seamlessly. |

## What keeps this current

The lifecycle changes only by an ADR-level event: a new state or a new kind of marker, a change to when Core moves a Terminal's folder
(ADR-0032), or to who decides membership. The change that does it, with its ADR or amendment, must update the diagrams and the
tables here in the same pull request. Tests pin the decisions the tables depend on, and a change that breaks one is a change to this
document:

- `only_the_running_block_or_a_prompt_outside_one_moves_the_folder` (`crates/oxide-core/src/terminal.rs`): E2 to E5.
- `a_project_added_while_a_block_runs_regroups_the_terminal_at_once` (same file): E8 in Running.
- `the_innermost_project_containing_the_folder_wins_and_a_sibling_prefix_does_not_count` (`crates/oxide-core/src/place.rs`): membership.
- `markers_are_read_across_split_reads` (`terminal.rs`): how markers reach `follow`.
- `the_output_ends_by_closing_every_view_channel_not_by_a_marker` (`terminal.rs`) and
  `ignores_the_markers_the_app_has_no_use_for_and_a_printed_closed_one` (`crates/oxide-core/src/terminal/blocks.rs`),
  `a_view_dropped_for_falling_behind_is_not_the_end_of_the_output` (`terminal.rs`) and
  `only_an_ended_output_shows_the_shell_exited` (`crates/oxide-terminal-ui/src/session_view/tests.rs`): E7.
- `a_new_shell_goes_back_to_the_folder_the_old_shell_was_in` (`crates/oxide-terminal-ui/src/session_view/tests.rs`): E9 in Shell exited.
