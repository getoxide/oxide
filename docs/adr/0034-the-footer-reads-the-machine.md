# The Footer reads the machine, stops only Oxide's programs and stores no SSH secret

Status: Accepted. Date: 2026-12-16.

> Amends [ADR-0016](0016-security-boundaries.md) (Oxide reads its user's process, port and memory tables, interrupts programs in its own Terminals, holds a sleep assertion and types one command it built itself: the `ssh` of an SSH host).
>
> Amended by [ADR-0038](0038-native-ssh-transport-and-oxide-remote.md) (SSH hosts connect natively via `russh`/SFTP and `oxide-remote` with password, key, agent, and `ProxyJump` authentication instead of typing `ssh` into a local shell).

## Context

The Footer (#861) shows the memory of Oxide and of everything running in it, the TCP ports listening on the machine, a way to keep the computer awake and the user's SSH hosts. Until now Oxide only read the processes of its own Terminals' sessions, to ask before closing them.

## Decision

- The platform layer offers two reads, implemented for macOS, Linux and Windows: the process table (pid, parent, session and process group where the OS has them, program name, resident memory) and the TCP ports in the listening state, both for the current user's processes only. macOS reads them through `ps` and `lsof` started as OS helpers, Linux through procfs, Windows through ToolHelp, the process memory API and GetExtendedTcpTable. Output is bounded as for the running-programs read. No new crate.
- Reads run off the UI thread, at most every 3 seconds, and only while the Footer is shown (or the Local servers list is open in its dialog). One reading of the process table and the ports serves both Memory and Local servers. Nothing read is stored or leaves the machine.
- Local servers' badge counts only the ports listening in Oxide's Terminals. The user's servers started outside Oxide are listed only once the user turns on *Show servers started outside Oxide*, a choice remembered across launches; the ports read is the same either way, since it is needed for Oxide's own programs.
- Memory is resident memory (RSS; the working set on Windows), summed. Pages shared between processes count once per process, so the figure can be higher than Activity Monitor's.
- Core attributes a process to a Terminal when it descends from the Terminal's shell or, on Unix, sits in the shell's session. Everything else under Oxide (language servers, `git`, `gh`) is Oxide itself, so the rows always add up to the total.
- **Stop** takes a Terminal id and a pid, never a path or a command. Core reads the table again and acts only when the pid belongs to that Terminal and is not its shell. It sends SIGINT to the program's process group, which is what Ctrl+C does for a foreground job and also reaches a background job. Windows has no such signal for a console program, so the program's process tree ends; a process counts as a child there only if it started after its parent, so an orphan whose parent pid was reused is never ended. Oxide never signals a process outside its Terminals. The existing foreground force-interrupt, which kills the whole session, is not used for Stop.
- **Oxygen** holds an idle system sleep assertion (and, when the user enables *Keep display on*, also prevents the display from turning off): an IOKit power assertion named after Oxide on macOS (`PreventUserIdleSystemSleep` or `PreventUserIdleDisplaySleep`), `SetThreadExecutionState` with `ES_SYSTEM_REQUIRED` (plus `ES_DISPLAY_REQUIRED` when keeping the display on) on Windows, a `systemd-inhibit --what=sleep` (or `--what=sleep:idle` when keeping the display on) child that ends with Oxide on Linux (unavailable without systemd; logind's sleep lock also holds back a suspend the user asks for, which macOS and Windows allow). It is released as soon as the mode no longer needs it, and when Oxide quits.
- **SSH hosts** added in Oxide are Oxide's own private data, validated in Core (alias, address, user, port, authentication mode, an existing key file under `~/.ssh`, optional jump host, optional default remote folder, and persistent-session preference). Nothing under `~/.ssh` is written. Passwords are never written to Oxide's SQLite database, session state, `~/.ssh`, logs, or command arguments; when password authentication is selected, the secret is stored exclusively in the OS-native credential store (`oxide_platform::secrets`: macOS Keychain, Windows Credential Manager, or Linux Secret Service D-Bus). On Linux without an unlocked Secret Service keyring, Oxide refuses to save the password with an actionable error rather than falling back to plaintext, and switching away from password authentication or deleting a host removes its stored credential immediately. Connecting to an SSH host builds an `ssh` argument list in Core from the validated non-secret fields (or `ssh -- <alias>` for a `~/.ssh/config` host), each argument quoted for the Terminal's shell, run as the Terminal's first Command block.

## Considered options

- Reusing the foreground force-interrupt for Stop: rejected, it kills every process of the session, other background jobs included, and is not what Ctrl+C does.
- A `caffeinate` child on macOS: rejected, `pmset -g assertions` would name `caffeinate`, not Oxide.
- `phys_footprint` on macOS for memory: rejected, it needs FFI and gives a different measure on each OS.
- Crates such as `sysinfo` or `listeners`: rejected, each OS already offers the reads without a new dependency.

## Consequences

A double-forked daemon that leaves the shell's session no longer counts towards its Terminal. Programs started outside Oxide that listen on no port do not appear. On Linux without systemd, Oxygen shows it is unavailable.
