# Terminal sidebar labels and status

Status: Accepted. Date: 2026-12-16.

> Supersedes [ADR-0028](0028-agent-clis-name-their-terminal-row.md) (a running agent CLI names its Terminal row), [ADR-0029](0029-terminal-status-from-program-reports.md) (a Terminal's status comes from what its program reports), and [ADR-0030](0030-full-screen-programs-are-not-working.md) (a full-screen program is not working just because it is open).
> Amends [ADR-0018](0018-projects-and-plain-terminals.md) (a Terminal's sidebar row cosmetically labels recognised agent CLIs and shows a Terminal status mark, without changing how the plain shell runs).
>
> Amended by [ADR-0035](0035-new-pull-requests-open-themselves.md) (a shown pull request link and the end of a reported turn also open the Terminal's dock).
> Amended by [ADR-0038](0038-native-ssh-transport-and-oxide-remote.md) (`oxide-remote` delivers out-of-band foreground process, cwd, and offline OSC 7501 status replay for persistent remote Terminals).

While every Terminal remains a plain shell that Oxide does not interpret ([ADR-0018](0018-projects-and-plain-terminals.md)), its sidebar row surfaces two cosmetic cues so users can tell parallel Terminals apart at a glance: **what is running** (program name, or recognised agent CLI icon and session title) and **Terminal status** (from OSC 7501 reports, command exit status, and alternate-screen mode). Neither installs hooks, passes launch flags, reads agent session files, or alters shell behaviour.

## Background

A plain `Terminal N` row with a single static running dot left multiple agent CLIs indistinguishable (`claude`, `cc`, `cx`), made idle prompts and open editors (`vim`, `less`, `htop`) look busy, and failed to show when background work needed input, finished, or failed. `ADR-0028`, `ADR-0029`, and `ADR-0030` solved these in three small consecutive ADRs; this decision consolidates them into one.

## Decision

### 1. Sidebar row labels and agent CLI recognition

- **Precedence.** A name explicitly given by the user always wins. Otherwise, while a long-running command runs, the row shows the program name (`dnf` for `sudo dnf update`) and returns to its default `Terminal N` name once the shell is idle.
- **Recognised agent CLIs.** While a recognised agent CLI runs (`Claude Code`, `Codex`, `Antigravity`, `OpenCode`), the row shows the agent's icon and the session name the agent sets in the terminal window title, falling back to the agent's name (also after `/clear` or an unrecognised title format). Codex's default `thread | project` title names the row; Claude Code and Antigravity titles are shown as set.
- **Recognition order.** Command line first, then the shell's foreground processes (read off the UI thread at 250 ms and 2 s for unrecognised commands still running, so aliases like `cc`, functions, and wrapper scripts count), then output as fallback.
- **Read-only and sanitized.** Window titles are untrusted program output: control, zero-width, and bidirectional characters are stripped and the length is bounded ([ADR-0016](0016-security-boundaries.md)). Oxide passes no launch flags, installs no hooks, edits no agent config, and reads no agent session files.

### 2. Terminal status marks

- **At most one mark per row:** **working** (turning blue arc), **needs input** (amber speech bubble), **done** (green check), or **failed** (red triangle) — each with a distinct shape so colour is not the only cue. The last three also tint the row. A folded Project group shows the most urgent mark among the Terminals it hides.
- **Alerts clear on view.** `done`, `failed`, and `needs input` are alerts: they never appear for a Terminal the user is already viewing with Oxide in front, and clear as soon as the user views that Terminal.
- **OSC 7501 (Program Status Protocol) is authoritative.** A program that emits OSC 7501 reports is believed, and Oxide answers its `7501;?` query (`Claude Code`, `Codex`, `OpenCode`, and `Antigravity` emit it with no configuration). A turn that ends in `idle` instead of `done` counts as `done`.
- **Non-reporting commands.** Any other command is `working` while running and ends `done` (exit 0) or `failed` (non-zero); exit 130 (the user's own `Ctrl+C`) leaves no mark.
- **When a running command has no `working` mark:**
  - a recognised agent CLI that sends no OSC 7501 report (being open at a prompt is not working),
  - an interactive SSH session without OSC 7501 reports (sitting at a remote shell is not working), and
  - any command on the **alternate screen** (an editor, pager, or multiplexer) without an OSC 7501 report; the mark returns if it leaves the alternate screen while still running.
- **Never inferred from screen text.** Status uses only OSC 7501 reports, terminal screen mode (alternate vs. normal), and command exit status — never scraped spinner characters or prompt text.

## Considered options

- **Hooks, status-line scripts, or reading agent session files.** Rejected: violates ADR-0018 (editing user/agent config) and depends on private, changing file formats.
- **Scraping spinners, "esc to interrupt", or recent PTY output as work.** Rejected: brittle across CLI releases, and idle agents redraw too.
- **Hardcoding a list of full-screen program names (`vim`, `nvim`, `less`, `htop`).** Rejected: unbounded and bypassed by aliases and wrappers; alternate-screen mode is a standard terminal control.
- **Expanding shell aliases inside shell-integration markers.** Rejected: complicates the marker contract across every shell and misses functions and scripts.

## Consequences

- Agent recognition lasts for the duration of the Command block, so in `claude; npm run dev` the later command keeps the agent label and gets no automatic `working` mark. A non-agent program naming an agent as a word in its window title (`claude notes - VIM`) can match it cosmetically.
- On Windows, the process table lists all shell descendants (so a background agent can label a subsequent command), and PowerShell does not report exit 130 for `Ctrl+C`, so an interrupted command may show `done` or `failed`.
- Work running on the alternate screen without OSC 7501 (such as a build inside `tmux`) shows no `working` mark while running, and still shows `done` or `failed` on exit; a pager that stays on the normal screen (such as `less -FRX`) still shows `working`.
- OSC 7501 is a 0.x proposal: any program can print a report and change its own row's mark, and can do nothing else with it; if a program stops sending it, it loses its live mark and still shows `done` or `failed` on exit.
