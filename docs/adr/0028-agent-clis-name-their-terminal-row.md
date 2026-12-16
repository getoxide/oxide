# A running agent CLI names its Terminal row

Status: Superseded by [ADR-0033](0033-terminal-sidebar-labels-and-status.md). Date: 2026-12-07.

> Amends [ADR-0018](0018-projects-and-plain-terminals.md) (the sidebar row of a Terminal running an agent CLI shows the agent's name or session name, not the command).
> Superseded by [ADR-0033](0033-terminal-sidebar-labels-and-status.md) (consolidated with ADR-0029 and ADR-0030 into one Terminal sidebar labels and status ADR).

ADR-0018 keeps a Terminal a plain shell, and the sidebar row of a running command shows the program's name. For an agent CLI that name says little: several rows read `claude`, or the user's alias (`cc`, `cx`), while the agent already knows what each session is about and says so in the window title, as any terminal shows it.

## Decision

- **Name.** While a recognised agent CLI runs, its row shows the session name the agent set in the window title, else the agent's name (`Claude Code`, `Codex`, `Antigravity`, `OpenCode`). A name given by the user still wins. When the command ends the row shows the Terminal's own name again.
- **Recognition.** The command line, then the shell's foreground processes (so an alias, function or script is recognised), then the output as before.
- **Session names are read, never asked for.** Only the window title is read, for the formats of Claude Code, Codex, OpenCode and Antigravity; it follows the session as it changes, so a new or cleared session shows the agent's name again. Oxide passes no launch flags, installs no hooks, edits no agent configuration and reads no agent's session files.

## Consequences

- Antigravity sets no window title unless the user configures its `title` command, so without one its row reads `Antigravity`. A command that prints `conversation_title` names the row.
- The title formats belong to the agents and can change. An unknown format falls back to the agent's name (Claude Code and Antigravity titles are shown as they are). Codex names the row only with its default `thread | project` title.
- A command still running after 250 ms whose command line names no agent has the process table read twice (at once and 2 s later), off the UI thread.
- A command that starts an agent in the foreground (a script running `claude -p`) is named after it. On Windows the process list holds every descendant of the shell, so an agent left running in the background can name a later command that names none.
- Recognition lasts as long as the command: in `claude; npm run dev` the row keeps the agent's label after the agent exits. A program that is not an agent but names one as a word in its window title (`claude notes - VIM`) is taken for it, and the title becomes the row name.
- "Session name" is the agent's own notion, read as a label. Oxide gains no session of its own: the concepts ADR-0018 removed stay removed.
- The title is program output: control, zero-width and bidirectional characters are removed and the name is bounded (ADR-0016). It changes a label only.

## Considered options

- **Hooks or status line scripts.** Rejected: Oxide would have to write into each agent's configuration, which ADR-0018 rules out.
- **Reading each agent's session files.** Rejected: undocumented formats, and no reliable link between a file and a Terminal.
- **Expanding aliases in the shell integration.** Rejected: it changes the marker contract in every shell and misses functions and scripts.
