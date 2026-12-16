# A full-screen program is not working just because it is open

Status: Superseded by [ADR-0033](0033-terminal-sidebar-labels-and-status.md). Date: 2026-12-14.

> Amends [ADR-0029](0029-terminal-status-from-program-reports.md) (a command on the alternate screen has no `working` mark).
> Superseded by [ADR-0033](0033-terminal-sidebar-labels-and-status.md) (consolidated with ADR-0028 and ADR-0029 into one Terminal sidebar labels and status ADR).

An editor left open turned the sidebar's working arc for as long as it stayed open, though it was only waiting for the user.

## Decision

- A command on the alternate screen (an editor, a pager, a multiplexer) that sends no OSC 7501 report has no `working` mark while it stays there. The mark returns if it leaves that screen and keeps running.
- The screen mode is a terminal control the program sets, not screen text, so ADR-0029's rule that status is never read from screen text stands.

## Considered options

- **A list of program names (`nvim`, `vim`, `less`).** Rejected: it never ends, and aliases and wrappers escape it.

## Consequences

Work shown on the alternate screen without reports, such as a build inside `tmux` or a monitor like `htop`, gets no working mark. It still shows done or failed when it exits.

A pager that stays on the normal screen, such as git's default `less -FRX`, still shows working.
