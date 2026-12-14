# A Terminal's status comes from what its program reports

Status: Accepted. Date: 2026-12-07.

> Amends [ADR-0018](0018-projects-and-plain-terminals.md) (a Terminal's sidebar row has a status).

The sidebar showed one still blue dot for any running command, so an agent CLI waiting for a prompt looked busy and nothing said when work had ended or failed.

## Decision

- A Terminal's row shows at most one mark: **working** (a turning blue arc), **needs input** (an amber speech bubble), **done** (a green check), **failed** (a red triangle). Each has its own shape, so colour is not the only cue. The last three also tint the row. A folded group shows the most urgent mark of the Terminals it hides.
- Done, failed and needs input are alerts: they go once the Terminal is on screen with Oxide in front, and never appear for a Terminal the user is already looking at.
- A program that sends OSC 7501 (the Program Status Protocol) reports is believed, and Oxide answers its `7501;?` query. Claude Code, Codex, OpenCode and Antigravity CLI do so with no configuration. A turn that ends in `idle` instead of `done` is done.
- Any other command is working while it runs (but see the two exceptions below) and, when it ends, done (exit 0) or failed; exit 130, the user's own Ctrl+C, leaves nothing.
- A recognised agent CLI that sends no report has no mark while it runs: being open is not working.
- An open interactive SSH session without OSC 7501 reports has no `working` mark while open: sitting at a remote shell is not working.
- A command on the alternate screen (an editor, a pager, a multiplexer) that sends no report has no `working` mark while it stays there: waiting for the user is not working. The screen mode is a terminal control the program sets, not screen text.
- The status is never read from screen text or window titles (recognising which agent runs, ADR-0028, may use them), and Oxide adds no launch flags, hooks or provider configuration. The status changes only how the row looks.

## Considered options

- **Reading the spinner or "esc to interrupt" on screen.** Rejected: each CLI words it differently and changes it between releases.
- **Treating recent output as work.** Rejected: an idle agent redraws too.

## Consequences

Agent recognition lasts as long as the command (ADR-0028), so in `claude; npm run dev` the later work gets no working mark. PowerShell does not report exit 130 for Ctrl+C, so on Windows an interrupted command may show failed or done.

Work shown on the alternate screen without reports, such as a build inside `tmux` or a monitor like `htop`, gets no working mark. It still shows done or failed when it exits.

OSC 7501 is a 0.x proposal. A program that stops sending it loses its mark while open, and still shows done or failed when it exits. Any program can print a report and set its own row's mark; it can do nothing else with it.
