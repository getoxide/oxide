<p align="center">
  <img width="112" height="112" alt="Oxide logo" src="assets/icons/oxide-app-icon.svg" />
</p>

<h1 align="center">Oxide</h1>

<p align="center">
  <strong>A terminal app that knows your GitHub Projects.</strong><br />
  Your own shells, grouped by Project, with its issues, pull requests and files one click away. No account, no telemetry.
</p>

<p align="center">
  <a href="https://github.com/getoxide/oxide/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/getoxide/oxide?label=release" /></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg" /></a>
  <img alt="Platforms: macOS, Windows and Linux" src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey.svg" />
</p>

<p align="center">
  <a href="#install"><strong>Download</strong></a> ·
  <a href="#features">Features</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="https://getoxide.dev">Website</a>
</p>

<p align="center">
  <img alt="Oxide: three terminals of the oxide Project in the sidebar, command blocks in the centre, and a pull request with its checks in the right dock" src="assets/readme/oxide.png" />
</p>

<!-- The invisible site markers in this README delimit content that the Oxide website
     (getoxide/website) extracts during its content sync. Do not remove or rename a marker. -->

<!-- site:definition -->

Oxide is a free, open-source desktop terminal app that knows your GitHub Projects: open as many clean terminals as you like and run whatever you want in them; a terminal in a Project's folder joins that Project, with its GitHub Issues, pull requests and files at hand.

<!-- /site:definition -->

## Why Oxide

A normal day looks like this: a dev server in one tab, `claude` in another, a test watcher in a third, and the pull request you're about to merge open in a browser window somewhere behind them.

Oxide puts all of that in one native window. Your terminals sit in a sidebar, grouped by the repository they're in. Select one and the rest of the window follows it: the file tree shows its folder, and the right dock shows that repo's issues and pull requests.

The terminals themselves are left alone. It's your shell, with your aliases and your `PATH`, and Oxide doesn't wrap, prompt or rewrite what you run in it. That goes for agents too: `claude` and `codex` are commands like any other. Oxide only notices when one of them is working, waiting for you or done, and puts a mark next to its name so you can look away.

No account, no telemetry. MIT licensed, written in Rust on [GPUI](https://www.gpui.rs).

> [!NOTE]
> Oxide is young: expect rough edges, Linux most of all, and breaking changes between versions.

## Features

<!-- site:features -->

### Projects and plain terminals

- **Terminals that follow their folder.** Every terminal sits under the Project whose folder it's in. `cd` into another repo and it moves there. Two or more terminals in a Project become a group you can fold.
- **Many terminals.** Run a server, an agent and a test watcher side by side. Switching keeps each one's scrollback, folder and running process. The sidebar shows what each one is running and marks it as working, waiting for input, done or failed.
- **Command blocks.** Every command stays together with its output, how long it took and its exit status. With Session restore on, your terminals and their recent blocks come back after a restart.

### GitHub at hand

- **Issues.** List, read and open issues for the Project you're in, through the [GitHub CLI](https://cli.github.com). Drag one onto a terminal and its URL is typed there, ready to hand to whatever is running.
- **Pull requests.** Read, create, review and merge pull requests and follow their checks, or turn on auto-merge and get back to work. A pull request you or your agent opens from a terminal shows up in that terminal's dock on its own.
- **Files.** The lower half of the sidebar shows the selected terminal's folder and follows its `cd`. Open a file and it shows up in the Code workspace, a built-in editor beside the terminal, with tree-sitter highlighting and language servers for Rust, TypeScript/JavaScript, Python and C/C++, downloaded only when you click Install.

<!-- /site:features -->

## Install

Pick your platform. The links always point at the latest release; older ones are on [GitHub Releases](https://github.com/getoxide/oxide/releases).

<!-- site:install -->

| Platform | File | Notes |
| --- | --- | --- |
| macOS (Apple Silicon) | [`Oxide.dmg`](https://github.com/getoxide/oxide/releases/latest/download/Oxide.dmg) | Drag Oxide onto Applications. |
| Windows 10/11 (x64) | [`Oxide-x64.exe`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.exe) | NSIS installer. |
| Windows 11 (arm64) | [`Oxide-arm64.exe`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.exe) | NSIS installer. |
| Linux (x64) | [`Oxide-x64.AppImage`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.AppImage), [`.deb`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.deb) or [`.rpm`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.rpm) | |
| Linux (arm64) | [`Oxide-arm64.AppImage`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.AppImage), [`.deb`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.deb) or [`.rpm`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.rpm) | |

<!-- /site:install -->

On Debian, Ubuntu or Fedora, you can also [add the package repository](#linux-package-repositories) and update with `apt` or `dnf`.

### Requirements

`git`. For Issues and Pull requests, the [GitHub CLI](https://cli.github.com) logged in (`gh auth login`). Anything else you run in a terminal, agent CLIs included, is installed and logged in the same way as outside Oxide.

### Opening an unsigned build

The Windows installer has no Authenticode certificate, and macOS builds before the first notarized release are ad-hoc signed, so on those the first launch takes one extra step. Each release says whether it is signed on your platform.

- **macOS:** releases are signed with a Developer ID certificate and notarized by Apple, so Oxide opens after macOS's usual "downloaded from the internet" confirmation. Builds before the first notarized release are ad-hoc signed: open Oxide once, then go to **System Settings → Privacy & Security** and click **Open Anyway**, or from a terminal run `xattr -dr com.apple.quarantine /Applications/Oxide.app`. If a release's notes say the build is not notarized, the same steps apply.
- **Windows:** SmartScreen may warn on the first run. Choose **More info → Run anyway**.
- **Linux:** `chmod +x Oxide-x64.AppImage` and run it, or install the package with `sudo apt install ./Oxide-x64.deb` or `sudo dnf install ./Oxide-x64.rpm`. The `.rpm` is signed and the `.deb` is covered by the signed APT repository; the AppImage isn't signed, so check it against the release's checksums. Oxide needs Wayland or X11, Vulkan, `libxkbcommon` and `fontconfig`, which any modern desktop distribution ships; the packages are built on Ubuntu 22.04.

Want to check what you downloaded first? See [Verifying a download](#verifying-a-download).

## Quick start

<!-- site:quick-start -->

1. Launch Oxide. You get a terminal in your home folder.
2. Press **⌘N** (**Ctrl+N** on Windows and Linux) for another one. Pick a Project, or add one: an existing folder, a new folder with `git init`, or a clone of one of your GitHub repositories.
3. Run whatever you want in it: `npm run dev`, `cargo watch`, `claude`, `codex`. It's your shell.
4. Press **⌘⇧I** for the Project's **Issues** and **⌘⇧G** for its **Pull requests** (**Ctrl+Shift+I** and **Ctrl+Shift+G** on Windows and Linux). Its files are already in the lower half of the sidebar.

<!-- /site:quick-start -->

## FAQ

<!-- site:faq -->

**Is Oxide an AI coding tool?**
No. Oxide doesn't run, prompt or configure agents. A terminal is a plain shell: type `claude`, `codex` or anything else, like any other command. Oxide only looks at the command and what it prints, to label its terminal in the sidebar and show whether it's working or waiting for you.

**Do I need an account or an API key?**
No. Oxide has no account and no key. Whatever you run in a terminal uses its own login, exactly as it does anywhere else.

**Does Oxide send my code anywhere?**
No. Oxide has no telemetry and no server. It talks to GitHub only through your own `gh` login, when you open Issues or Pull request. Its only other connections are update checks and the language-server downloads you approve.

**Which platforms are supported?**
macOS on Apple Silicon, Windows (x64 and arm64) and Linux (x64 and arm64, as an AppImage, `.deb` and `.rpm`). Linux is the newest, so expect more rough edges there.

**Is it free?**
Yes. Oxide is open source under the [MIT License](LICENSE).

**Is it related to Oxide Computer Company?**
No. Oxide is an independent project, not affiliated with Oxide Computer Company.

<!-- /site:faq -->

## Updates

Oxide checks for a new release at launch and every few hours. When there is one, an **Update** button appears in the top-right corner with the release notes. **Install update** downloads it and checks its signature against Oxide's release key: a bad signature is refused and nothing is installed. Oxide then asks to restart. Running programs in your terminals end, unsaved files are asked about as on a normal quit, and with Session restore on your Projects, terminals and open files come back. **Later** keeps you working: on macOS and the AppImage the new version starts at the next launch. A version several releases behind goes straight to the latest.

| Installed from | How it updates |
| --- | --- |
| macOS `.dmg` | Replaces `Oxide.app` in place, asking for an administrator password if its folder isn't writable. |
| Windows installer | Runs the verified installer without its wizard when you restart, or when you quit after **Later**. |
| Linux AppImage | Replaces the AppImage file you launched. |
| Linux `.deb` / `.rpm` | Through your package manager, from the repositories below. |

A failed download or install leaves the installed Oxide untouched and offers to try again.

### Linux package repositories

Signed APT and DNF repositories serve x64 and arm64, stable releases only. Add the one for your distribution once, then `sudo apt update && sudo apt upgrade` or `sudo dnf upgrade` brings every new release.

**Debian, Ubuntu (APT)**

```sh
sudo install -d -m 0755 /usr/share/keyrings
curl -fsSL https://updates.getoxide.dev/apt/oxide-repository.gpg | sudo tee /usr/share/keyrings/oxide.gpg > /dev/null
echo "deb [signed-by=/usr/share/keyrings/oxide.gpg] https://updates.getoxide.dev/apt/ ./" | sudo tee /etc/apt/sources.list.d/oxide.list
sudo apt update && sudo apt install oxide
```

**Fedora, RHEL, openSUSE (DNF)**

```sh
sudo curl -fsSL -o /etc/yum.repos.d/oxide.repo https://updates.getoxide.dev/rpm/oxide.repo
sudo dnf install oxide
```

<details>
<summary>How the repositories are set up, and how to remove them</summary>

<br />

- `dnf` asks once to import the Oxide key from the `.repo` file's `gpgkey`, and checks both packages and repository metadata against it. The `.repo` file sets `skip_if_unavailable=1`, so an unreachable Oxide repository never breaks the rest of `dnf`.
- Installing a downloaded `.deb` or `.rpm` of a stable release adds the repository for you (the `.deb` adds the key too; a pre-release package adds nothing). Doing it by hand first and installing afterwards still leaves one source.
- `sudo apt purge oxide` or erasing the `.rpm` removes the repository again; `sudo apt remove oxide` keeps it.
- The `.rpm` can't import the key itself (rpm locks its keyring during a package script), so the key stays in the rpm keyring after an erase. Find it with `rpm -qa gpg-pubkey --qf '%{NAME}-%{VERSION}-%{RELEASE}  %{SUMMARY}\n' | grep -i oxide` and remove it with `sudo rpm -e <that name>`.
- A pre-release (`-rc`) never reaches either repository.

</details>

### Verifying a download

Every release lists SHA-256 checksums in its notes and attaches a [build-provenance attestation](https://docs.github.com/en/actions/security-guides/using-artifact-attestations-to-establish-provenance-for-builds) for each installer, tying it to the exact workflow run and commit that built it:

```sh
shasum -a 256 Oxide.dmg                                 # compare with the release notes
gh attestation verify Oxide.dmg --repo getoxide/oxide
```

Use `sha256sum` on Linux and `(Get-FileHash .\Oxide-x64.exe).Hash` in PowerShell.

## Build from source

You need [rustup](https://rustup.rs) (the toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml) and installs itself) and CMake. Node.js 22 is only needed for the scripts under `tools/`. Then, per platform:

- **macOS (Apple Silicon):** Xcode Command Line Tools (`xcode-select --install`).
- **Windows 10/11 (x64, arm64):** [Microsoft C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++** (plus **ARM64 build tools** on Windows on Arm), and LLVM for `libclang.dll` (point `LIBCLANG_PATH` at e.g. `C:\Program Files\LLVM\bin`).
- **Linux (x64, arm64):** the native graphics and packaging libraries. On Debian or Ubuntu:

  ```sh
  sudo apt install build-essential cmake curl file patchelf pkg-config xdg-utils libssl-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev \
    libvulkan-dev libfontconfig1-dev libasound2-dev libdbus-1-dev libx11-dev
  ```

```sh
git clone https://github.com/getoxide/oxide.git
cd oxide

cargo run -p oxide-app                         # development build
cargo build --release --locked -p oxide-app    # release binary: target/release/oxide-app
```

A development build shows up as **Oxide Dev**, with an amber band on its icon, and keeps its data in `~/.oxide-dev`, so it runs next to your installed Oxide, even from one of its terminals.

### Tests and checks

```sh
node tools/check.mjs        # everything the CI pull request lanes run on this OS
node tools/check.mjs fast   # rustfmt and the text/tooling checks, in seconds
```

The Rust tests run with [cargo-nextest](https://nexte.st) (`cargo install --locked cargo-nextest`). [docs/devops.md](docs/devops.md) lists every CI check, why it exists and how to run it locally.

## How it's built

```mermaid
flowchart LR
  App["oxide-app<br/>native GPUI + gpui-kit app"] --> Core["oxide-core<br/>Projects, terminals,<br/>Git, GitHub, LSP, updates"]
  App --> SettingsUI["oxide-settings-ui<br/>Settings page"]
  App --> FooterUI["oxide-footer-ui<br/>Footer and its items"]
  SettingsUI --> UI
  SettingsUI --> Core
  FooterUI --> UI
  FooterUI --> Core
  App --> Platform["oxide-platform<br/>OS-specific code, process,<br/>lock and diagnostics primitives"]
  Core --> Platform
  Core --> Tools["git · gh · language servers"]
  App --> Code["oxide-code<br/>editing rules and LSP client<br/>of the Code workspace"]
  App --> UI["oxide-ui<br/>theme, bridge, shortcuts,<br/>generic widgets"]
  App --> GitHubUI["oxide-github-ui<br/>Issues and Pull request<br/>Surfaces"]
  App --> CodeUI["oxide-code-ui<br/>Files view, Code workbench,<br/>language server adapter"]
  CodeUI --> UI
  CodeUI --> Code
  CodeUI --> Core
  GitHubUI --> UI
  GitHubUI --> Core
  App --> TerminalUI["oxide-terminal-ui<br/>Terminal session, grid,<br/>sidebar entries, New Terminal picker"]
  TerminalUI --> UI
  TerminalUI --> Core
  UI --> Core
  UI --> Platform
  Code --> Core
```

- **`oxide-platform`** is the only crate with OS-specific code: a contract module per area at its root, one private implementation per OS under `src/imp/` ([ADR-0031](docs/adr/0031-platform-layer-and-cross-platform-parity.md)). It also holds the process, lock and diagnostics primitives.
- **`oxide-core`** owns Projects, SQLite storage, terminals and their shells, files, Git, GitHub, language servers and in-app updates, behind path canonicalisation, hardened process builders and input validation ([ADR-0016](docs/adr/0016-security-boundaries.md)). It has no UI dependency.
- **`oxide-code`** owns the Code workspace's rules that do not draw: comments and line commands, indentation and auto-closed pairs, snippets, symbol navigation, a language server's workspace edits and the language server protocol client, which does no I/O. It has no UI dependency ([ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-ui`** is the UI foundation every capability builds on: theme, assets and fonts, the bridge to Core, UI storage and typed preferences, keyboard shortcuts, link opening, the update glue and generic widgets such as Markdown and images ([ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-github-ui`** owns the GitHub Surfaces: the Issues and Pull request Surfaces (each split into a model and a view), the per-Project GitHub cache and the widgets only they use, such as the Activity Timeline, the people card, reactions and the issue link drag. It depends on `oxide-ui` and Core, never on another capability or on the shell ([ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-terminal-ui`** is the Terminal's UI: the session model and view, the GPU-accelerated `vt100` grid and Command block drawing, completion and history menus, sidebar entries and drag, status marks, agent icons, the branch chip, SSH and the New Terminal picker. It depends only on `oxide-ui`, Core and UI-free crates ([ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-code-ui`** owns the Code workspace: the Files view, the multi-tab Code workbench (a model and a view), the adapter that connects the editor component to the language server client, and the previews (Markdown, images, SVG, Mermaid, delimited files). It depends on `oxide-ui`, `oxide-code` and Core, never on another capability or on the shell ([ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-settings-ui`** owns the Settings page: its sections and the controls that read and write each preference. It depends on `oxide-ui` and Core, never on another capability or on the shell ([ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-footer-ui`** owns the Footer, the thin bar along the bottom of the window, and its items: Oxygen, Memory, Local servers and SSH hosts. It depends on `oxide-ui` and Core, never on another capability or on the shell ([ADR-0034](docs/adr/0034-the-footer-reads-the-machine.md), [ADR-0036](docs/adr/0036-structure-the-workspace-by-capability.md)).
- **`oxide-app`** is the shell of the native GPUI + `gpui-kit` app, all in Rust, with blocking work kept off the UI thread: start-up, windows, the workspace that composes the Terminals, the Code workspace, the Surfaces, Settings and the Footer, the command palette and the platform window chrome. It holds no capability's state, rules or views except the Terminals sidebar (`workspace/shell/sidebar.rs`: row drawing, drag and keyboard reorder), which still lives in the shell and which a follow-up moves into `oxide-terminal-ui`.

A terminal is a plain shell that Oxide doesn't interpret ([ADR-0018](docs/adr/0018-projects-and-plain-terminals.md)). The running parts and the contract of each flow are in [docs/architecture.md](docs/architecture.md), the domain language (Project, Terminal, Surface…) in [GLOSSARY.md](GLOSSARY.md), and every architecture decision in [docs/adr/](docs/adr/).

## Contributing

Contributions are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers the branch model, local checks and pull request conventions. Good places to start are issues labelled [`good first issue`](https://github.com/getoxide/oxide/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22) or [`help wanted`](https://github.com/getoxide/oxide/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22help%20wanted%22).

- [docs/contracts.md](docs/contracts.md): what Oxide reads from `gh`, the update feeds and language downloads
- [docs/data.md](docs/data.md): what Oxide stores on disk, field by field
- [AGENTS.md](AGENTS.md): instructions for coding agents working on Oxide
- [SUPPORT.md](SUPPORT.md): where to ask questions and report bugs

Please follow the [Code of Conduct](CODE_OF_CONDUCT.md), and report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE). Claude Code, Codex and Antigravity are trademarks of their respective owners; Oxide is an independent project, not affiliated with or endorsed by Anthropic, OpenAI or Google, nor with Oxide Computer Company.
