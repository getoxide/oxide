# A new pull request a Terminal shows opens in that Terminal's dock

Status: Accepted. Date: 2026-12-16.

> Amends [ADR-0018](0018-projects-and-plain-terminals.md) (each Terminal has its own right dock, and Oxide acts on a link a Terminal prints).
> Amends [ADR-0032](0032-workspace-layout-and-terminal-place.md) (the right dock belongs to the Terminal, not to the Project).
> Amends [ADR-0033](0033-terminal-sidebar-labels-and-status.md) (recognising an agent and the end of a reported turn are no longer only cosmetic).

A pull request an agent CLI opens from inside its session went unnoticed until the user looked for it, and the right dock, shared by the Terminals of a Project, could not stay open beside one of them only.

## Decision

- **One dock per Terminal.** Whether it is open, its Surface and the issue or pull request it has open belong to the Terminal. Its width is shared. Nothing of it is restored after a restart.
- **The link is the signal.** A link to a pull request in the output of a running command (plain, wrapped, or behind clickable text) is checked with `gh`: open, of the Project's repository, by the signed-in user, and no older than the command or agent turn (give or take 5 seconds of clock difference with GitHub). Then that Terminal's dock opens on it, without selecting the Terminal or taking focus.
- **Once.** A pull request opens by itself one time, in the first Terminal to show it.
- **Fallback.** When an agent that reports its status (OSC 7501) ends a turn, the pull request of the branch in its folder opens too, unless another running agent is on that branch.
- **A setting** turns the automatic opening off; it is on by default.

## Consequences

- No hooks, launch flags or agent configuration (ADR-0018, ADR-0028): `gh pr create` typed by hand works the same.
- Terminal output is untrusted (ADR-0016). Only a number parsed from a `https://github.com/<owner>/<repository>/pull/<number>` link reaches `gh`, and nothing opens unless GitHub confirms it.
- A pull request the user opens in the browser during an agent's turn, and that the agent then cites, is taken for the agent's.
- A Terminal in an SSH session shows nothing about this machine's Projects, so its output is ignored.
- Links are checked one at a time and only the latest 16 wait, so output full of links cannot start a `gh` process for each.
- Wrapping is read from the screen, so an interface that breaks a link in an unusual way can go unnoticed until the turn ends.

## Considered options

- **Agent hooks.** Rejected: Oxide would have to write into each agent's configuration.
- **Watching `gh` commands.** Rejected: it misses pull requests opened through an MCP server or the API.
- **Polling GitHub for new pull requests.** Rejected: it cannot say which Terminal one came from.
