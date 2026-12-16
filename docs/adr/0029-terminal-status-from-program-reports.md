# A Terminal's status comes from what its program reports

Status: Superseded by [ADR-0033](0033-terminal-sidebar-labels-and-status.md). Date: 2026-12-07.

> Amends [ADR-0018](0018-projects-and-plain-terminals.md) (a Terminal's sidebar row has a status).
> Amended by [ADR-0030](0030-full-screen-programs-are-not-working.md) (a command on the alternate screen has no `working` mark).
> Superseded by [ADR-0033](0033-terminal-sidebar-labels-and-status.md) (consolidated with ADR-0028 and ADR-0030 into one Terminal sidebar labels and status ADR).

The sidebar showed one still blue dot for any running command, so an agent CLI waiting for a prompt looked busy and nothing said when work had ended or failed.

## Decision

- A Terminal's row shows at most one mark: **working** (a turning blue arc), **needs input** (an amber speech bubble), **done** (a green check), **failed** (a red triangle). Each has its own shape, so colour is not the only cue. The last three also tint the row. A folded group shows the most urgent mark of the Terminals it hides.
- Done, failed and needs input are alerts: they go once the Terminal is on screen with Oxide in front, and never appear for a Terminal the user is already looking at.
- A program that sends OSC 7501 (the Program Status Protocol) reports is believed, and Oxide answers its `7501;?` query. Claude Code, Codex, OpenCode and Antigravity CLI do so with no configuration. A turn that ends in `idle` instead of `done` is done.
- Any other command is working while it runs and, when it ends, done (exit 0) or failed; exit 130, the user's own Ctrl+C, leaves nothing.
- A recognised agent CLI that sends no report has no mark while it runs: being open is not working.
- An open interactive SSH session without OSC 7501 reports has no `working` mark while open: sitting at a remote shell is not working.
- The status is never read from screen text or window titles (recognising which agent runs, ADR-0028, may use them), and Oxide adds no launch flags, hooks or provider configuration. The status changes only how the row looks.

## Considered options

- **Reading the spinner or "esc to interrupt" on screen.** Rejected: each CLI words it differently and changes it between releases.
- **Treating recent output as work.** Rejected: an idle agent redraws too.

## Consequences

Agent recognition lasts as long as the command (ADR-0028), so in `claude; npm run dev` the later work gets no working mark. PowerShell does not report exit 130 for Ctrl+C, so on Windows an interrupted command may show failed or done.

OSC 7501 is a 0.x proposal. A program that stops sending it loses its mark while open, and still shows done or failed when it exits. Any program can print a report and set its own row's mark; it can do nothing else with it.
