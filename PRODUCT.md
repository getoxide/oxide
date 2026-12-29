# Oxide

Oxide is a desktop terminal app that knows your GitHub Projects. Developers open a
local Project, open as many clean terminals as they like in its folder, and run
whatever they want in them, an agent CLI included, with the Project's GitHub Issues,
pull requests and files at hand. Project and Terminal terminology is defined in
GLOSSARY.md.

## Who it is for

Oxide is for developers who live in the terminal and work on GitHub. It stays out of
the way: a Terminal is a plain shell that Oxide does not interpret, so any CLI works
as it does anywhere else. Oxide does not know about agents; if one is wanted, it is
a command typed in a Terminal. See ADR-0018.

## Platform

Native desktop application built with Rust and GPUI (`gpui-kit`), targeting macOS (Apple Silicon), Windows (x64 and arm64), and Linux (x64 and arm64). Files, Git/GitHub operations, language servers, and child processes belong to Core (`ADR-0016`), never directly to UI views.

## Workflows

The sidebar lists the Terminals, grouped by the Project their folder is in; New
terminal opens a fresh shell in the home folder or in a Project picked in the New
Terminal picker. The centre of the window is
one large Terminal: the one selected in the sidebar. The right dock holds Issues
and Pull request. Open Files, on the menu of a Project's group or row, opens its Files view;
opening a file shows the Project's Code workspace in a half beside the Terminal. Switching Terminals, tools or Projects
keeps scrollback, running processes, open files and unsaved changes. Settings take the
whole window, with eight pages (`General`, `Appearance`, `Shortcuts`, `Terminal`, `Code`, `Languages`,
`Projects`, `GitHub`), a search across them and a reset for each option; customizable keyboard shortcuts honor
strict Terminal priority.

Python, C/C++, JavaScript/TypeScript and Rust are the first supported languages for
the editor. Opening the first file of a language offers to download its support, as
in Zed. Downloads happen only after Install is pressed.

## Stack

The established stack is Rust Core (`oxide-core`), the OS platform layer (`oxide-platform`), and a native GPUI + `gpui-kit` desktop app (`oxide-app`, on the `oxide-ui` foundation).
The editor uses `gpui-kit`'s native `Editor` with tree-sitter syntax highlighting; terminal rendering uses a custom GPU-accelerated `vt100` GPUI element (`TerminalGridElement`).
Local language servers provide language intelligence without an extension system.

## Brand and interaction commitments

Oxide's identity is the Braces mark, always in Titanium, on warm Titanium neutral
surfaces. GitHub blue is for actions, focus and links and never appears in the
logo. The mark doubles as a mascot, a still picture. On empty lists it is always
asleep, whatever the filter or search. In the Files view it is alarmed, under an
exclamation mark in the warning colour, when the Terminal's folder no longer exists. The interface uses bundled Inter; the editor and terminal use bundled JetBrains Mono
with ligatures off. Keep a clean geometric/Octicons-inspired icon vocabulary (rendered via `gpui-kit` icons). `assets/palette/` and `crates/oxide-ui/src/theme/` are the
source of truth for the colours.
Keep working controls compact and the primary content prominent. Use restrained
motion, honor reduced motion, and preserve keyboard access and visible focus.
