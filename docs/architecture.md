# Architecture

Oxide's running parts, the systems it talks to, and the contract of each flow. Read it before adding a process, a network call or a file that another party reads. For what each crate owns, see "How it works" in [README.md](../README.md) and "Layout" in [AGENTS.md](../AGENTS.md).

```mermaid
flowchart LR
  subgraph App["Oxide app process"]
    UI["oxide-app, oxide-ui, oxide-github-ui, oxide-code-ui<br/>GPUI UI"]
    Core["oxide-core<br/>Core, in-process"]
    UI -- "bridge::run_core, bridge_channel (1)" --> Core
    Code["oxide-code<br/>editing rules and LSP client, no UI"]
    UI --> Code
    Code --> Core
  end
  Core -- "PTY bytes + shell-integration markers (2)" --> Shell["one shell per Terminal<br/>zsh, bash or PowerShell"]
  Core -- "argument array, stdout text (3)" --> Git["git child process"]
  Core -- "argument array, JSON on stdout (4)" --> Gh["gh child process"]
  Gh -- "HTTPS" --> GitHub[("GitHub")]
  Core -- "LSP over stdio (5)" --> LS["one language server<br/>per managed language"]
  Core -- "HTTPS GET (6)" --> Feeds[("update feeds<br/>updates.getoxide.dev,<br/>GitHub releases API")]
  Core -- "HTTPS GET + checksum (7)" --> Sources[("language support sources<br/>GitHub releases, nodejs.org, npm")]
  Pkg[("APT and DNF repositories<br/>updates.getoxide.dev")] -- "package manager (8)" --> Installed["installed Oxide"]
  Readme["README.md"] -- "content sync (9)" --> Site[("getoxide/website")]
  Core -. "process group ids (10)" .-> Reg[("processes.json")]
  Core -- "process and port tables (11)" --> Os["the OS:<br/>ps and lsof, procfs or Win32"]
```

All child processes (shells, `git`, `gh`, language servers) are started through `oxide-platform` (ADR-0016, ADR-0019). Core owns files, repositories and shells; the UI never starts one.

## Communication matrix

"Defined by the code" means no document holds the contract: the named source is the contract. When a ticket writes one, replace the cell with a link.

| # | Flow | From → to | Protocol | Purpose | Contract |
| --- | --- | --- | --- | --- | --- |
| 1 | UI calls Core and receives streams | `oxide-app` → `Core`, in-process | Rust calls; background work through `bridge::run_core`, long-lived streams through `bridge::bridge_channel` | Keep blocking work off the UI thread | [ADR-0024](adr/0024-native-gpui-frontend.md); otherwise defined by the code: `crates/oxide-ui/src/bridge.rs`, `crates/oxide-core/src/lib.rs` (the `Core` type) and the area modules that implement it |
| 2 | Terminal I/O | Core ↔ the Terminal's shell | PTY bytes; shell hooks emit integration markers (a block's end, the prompt, each with the folder) | Run commands in Command blocks, follow the folder, complete with Tab | [docs/workbench.md](workbench.md) for behaviour. Markers: contract in the module docs of [`crates/oxide-platform/src/terminal.rs`](../crates/oxide-platform/src/terminal.rs) |
| 3 | Git | Core → `git` | Child process, argument array, text on stdout | Repository status and changes for a Project's folder | Security rules (filters, hooks, home): [ADR-0016](adr/0016-security-boundaries.md). Output read: defined by the code (`git.rs`, `git_command.rs`) |
| 4 | GitHub | Core → `gh` → GitHub | Child process, argument array, JSON on stdout; HTTPS from `gh` | Issues and Pull Requests | Invocation: [ADR-0016](adr/0016-security-boundaries.md). Subcommands, JSON fields and what happens when `gh` is missing or logged out: [docs/contracts.md](contracts.md#the-gh-cli) (fake `gh` in `crates/oxide-core/fixtures/gh/gh.py`) |
| 5 | Language servers | Core ↔ server | LSP over stdio | Editor diagnostics, completion | The LSP standard. Which servers and how they start: [docs/workbench.md](workbench.md) "First-use language support"; processes: `crates/oxide-core/src/language_server.rs`; the client: `crates/oxide-code/src/lsp.rs` |
| 6 | Update check | Core → update feeds | HTTPS GET of `latest.json` (stable: `updates.getoxide.dev`; pre-release: GitHub releases API), then of the package | Offer an in-app update, download it and verify its signature. Core owns the flow (`crates/oxide-core/src/updates.rs` and `updates/`); the app only triggers it | Addresses, redirects, signing key: [docs/devops.md](devops.md) "The update feeds", [ADR-0021](adr/0021-update-channels-per-platform.md). Manifest fields and the signature check: [docs/contracts.md](contracts.md#the-update-feeds) |
| 7 | Language support download | Core → GitHub releases, nodejs.org, npm | HTTPS GET, SHA-256 checked against pins | Install a language server on first use | Behaviour: [docs/workbench.md](workbench.md) "First-use language support". Sources, pins and checksum rules: [docs/contracts.md](contracts.md#language-support-downloads) |
| 8 | Linux package install and upgrade | APT and DNF repositories → the user's package manager | Signed APT flat repository and DNF metadata over HTTPS | Install and upgrade the `.deb` and `.rpm` | [ADR-0021](adr/0021-update-channels-per-platform.md); addresses, key and checks: [docs/devops.md](devops.md) |
| 9 | Website content sync | `README.md` → `getoxide/website` | The website copies the parts between the `site:` markers | Publish the README's definition, features, install, quick start and FAQ | A comment under the README title: do not remove or rename a marker. What the website does with each part is in its own repository |
| 10 | Process registry | Core and `oxide-platform` → `processes.json` | JSON file of process group ids | Stop shells and language servers a crash left behind at the next launch | Defined by the code: `crates/oxide-platform/src/registry.rs`. Layout of the file: [docs/data.md](data.md) "processes.json" |
| 11 | Process and port tables | Core → `oxide-platform` → the OS (`ps` and `lsof` child processes on macOS, procfs on Linux, ToolHelp and `GetExtendedTcpTable` on Windows) | Pid, parent, session, group, program name and resident memory of the user's processes; the TCP ports they listen on | The memory the Footer shows, split by Terminal, and its Local servers | [ADR-0034](adr/0034-the-footer-reads-the-machine.md); fields: `ProcessRow` and `ListeningPort` in `crates/oxide-platform/src/process.rs` |

The one written contract between crates is the platform contract ([ADR-0031](adr/0031-platform-layer-and-cross-platform-parity.md)): it is not a flow here, because it is a compile-time boundary, not a running one. Its cross-platform behavioural parity rules, feature matrix, and hazard checklist live in [docs/platform-parity.md](platform-parity.md).

## Keeping it current

Change this file in the same pull request that adds or removes a running part (a process, a child program, a network host, a repository) or changes a flow's protocol or purpose. A flow whose contract a ticket writes gets its cell replaced by a link. No check enforces it; the pull request review does, using the "Layout" section of [AGENTS.md](../AGENTS.md) as the trigger.
