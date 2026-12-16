<p align="center">
  <img width="128" height="128" alt="Oxide logo" src="assets/icons/oxide-app-icon.svg" />
</p>

<h1 align="center">Oxide</h1>

<p align="center">
  <strong>A terminal app that knows your GitHub Projects.</strong><br />
  Open as many clean terminals as you like, anywhere, and run whatever you want in them; a terminal in a Project's folder joins that Project.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg" /></a>
  <img alt="Platforms: macOS (Apple Silicon), Windows and Linux (x64 and arm64)" src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey.svg" />
  <img alt="Built with Rust and GPUI" src="https://img.shields.io/badge/built%20with-Rust%20%2B%20GPUI-orange.svg" />
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#features">Features</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<!-- The invisible site markers in this README delimit content that the Oxide website
     (getoxide/website) extracts during its content sync. Do not remove or rename a marker. -->

## What is Oxide?

<!-- site:definition -->

Oxide is a free, open-source desktop terminal app that knows your GitHub Projects: open as many clean terminals as you like and run whatever you want in them; a terminal in a Project's folder joins that Project, with its GitHub Issues, pull requests and files at hand.

<!-- /site:definition -->

Oxide does not know about agents. A terminal is a plain shell that Oxide does not interpret, so if you want an agent you type `claude`, `codex` or anything else in it, like any other command. No Oxide launch flags, prompts or permissions are involved ([ADR-0018](docs/adr/0018-projects-and-plain-terminals.md)). The sidebar labels such a terminal with the agent's name, or the session name it puts in the window title ([ADR-0028](docs/adr/0028-agent-clis-name-their-terminal-row.md)), and marks it as working, waiting for you, done or failed from what the program reports or how the command exits ([ADR-0029](docs/adr/0029-terminal-status-from-program-reports.md)).

> [!NOTE]
> **Oxide is pre-release software.** Official builds target **macOS on Apple Silicon**, **Windows** (x64 and arm64) and **Linux** (x64 and arm64). Expect rough edges and breaking changes between versions.

## Features

<!-- site:features -->

### Projects and plain terminals

- **Terminals that follow their folder.** The sidebar lists your terminals. **New terminal** opens one in your home folder or in a Project you pick; a terminal belongs to the Project whose folder it is in, and moves with `cd`. A Project with two or more terminals becomes a foldable group; it leaves the sidebar when its last terminal closes and stays in the picker ([ADR-0023](docs/adr/0023-terminals-follow-their-folder-into-projects.md)).
- **Many terminals.** Run a server, an agent and a test watcher side by side. The selected terminal fills the centre; switching keeps each one's scrollback, working directory and running process.
- **Command blocks.** The Warp-like grouping of command, output and exit status.

### GitHub at hand

- **Issues.** List, read and create GitHub Issues for the Project, through the [GitHub CLI](https://cli.github.com).
- **Pull requests.** List, read, create, review and merge pull requests, or turn on auto-merge while checks run. A pull request you or your agent opens from a terminal shows up in that terminal's dock on its own.
- **Files.** The lower part of the sidebar lists the folder the selected terminal is in and follows it as you `cd`; open a file of a Project in the Code workspace, the built-in editor that opens in a half beside the terminals: a native GPUI editor with tree-sitter syntax highlighting and language servers for Rust, TypeScript/JavaScript, Python and C/C++, installed on first use, only when you press Install.

<!-- /site:features -->

## Install

Download the installer for your platform from [GitHub Releases](https://github.com/getoxide/oxide/releases):

<!-- site:install -->

| Platform | File | Notes |
| --- | --- | --- |
| macOS (Apple Silicon) | [`Oxide.dmg`](https://github.com/getoxide/oxide/releases/latest/download/Oxide.dmg) | Drag Oxide onto Applications. |
| Windows 10/11 (x64) | [`Oxide-x64.exe`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.exe) | NSIS installer. |
| Windows 11 (arm64) | [`Oxide-arm64.exe`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.exe) | NSIS installer. |
| Linux (x64) | [`Oxide-x64.AppImage`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.AppImage), [`.deb`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.deb) or [`.rpm`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-x64.rpm) | |
| Linux (arm64) | [`Oxide-arm64.AppImage`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.AppImage), [`.deb`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.deb) or [`.rpm`](https://github.com/getoxide/oxide/releases/latest/download/Oxide-arm64.rpm) | |

<!-- /site:install -->

The file names carry no version: each link always downloads the latest stable release. Older releases are on [GitHub Releases](https://github.com/getoxide/oxide/releases).

### Requirements

`git` is required. The [GitHub CLI](https://cli.github.com) (`gh`, logged in) is optional and enables the pull request and Issues features. Anything else you run in a terminal, an agent CLI included, is installed and logged in the way it is outside Oxide.

### Updates

Oxide checks for a newer release at launch and every few hours. When one exists, an **Update** button appears in the top-right of the window, left of the Tools panel button. Its popover shows the new version and its release notes. **Install update** downloads the package with visible progress, verifies its signature against Oxide's release key (a mismatch is refused and nothing is installed) and installs it. Oxide then asks to restart: running Terminal programs will end, and unsaved files are asked about as on a normal quit. With Session restore on, Projects, Terminals and open files come back. **Later** keeps the session running. A failed download, signature or install leaves the installed Oxide untouched, shows what went wrong and offers the install again.

How the update is applied depends on the platform:

- **macOS:** Oxide replaces `Oxide.app` in place and asks for an administrator password when its folder is not writable. Later: the new version starts at the next launch.
- **Windows:** the verified installer runs in passive mode (no wizard pages) when you choose **Restart now**, or when you quit Oxide after choosing **Later**. The installer ends Oxide and starts the new version.
- **Linux AppImage:** the AppImage file you launched is replaced. Later: the new version starts at the next launch.
- **Linux `.deb` and `.rpm`:** Oxide does not update these itself; use your package manager.

A version several releases behind goes straight to the latest release.

Linux `.deb` and `.rpm` installs update through the signed APT and DNF repositories, which serve x64 and arm64. Add the one for your distribution once:

#### Linux: add the APT repository (Debian, Ubuntu)

```sh
sudo install -d -m 0755 /usr/share/keyrings
curl -fsSL https://updates.getoxide.dev/apt/oxide-repository.gpg | sudo tee /usr/share/keyrings/oxide.gpg > /dev/null
echo "deb [signed-by=/usr/share/keyrings/oxide.gpg] https://updates.getoxide.dev/apt/ ./" | sudo tee /etc/apt/sources.list.d/oxide.list
sudo apt update && sudo apt install oxide
```

#### Linux: add the DNF repository (Fedora, RHEL, openSUSE)

```sh
sudo curl -fsSL -o /etc/yum.repos.d/oxide.repo https://updates.getoxide.dev/rpm/oxide.repo
sudo dnf install oxide
```

`dnf` asks once to import the Oxide repository key from the `.repo` file's `gpgkey`; it checks both the packages and the repository metadata against it. The `.repo` file sets `skip_if_unavailable=1`, so an unreachable Oxide repository never breaks the rest of `dnf`.

Installing the downloaded `.deb` or `.rpm` of a stable release does this step for you (the `.deb` also adds the key; a pre-release package adds nothing), and doing it first and installing afterwards leaves one source. Purging the `.deb` (`sudo apt purge oxide`) or erasing the `.rpm` removes the repository again; `sudo apt remove oxide` keeps it. The `.rpm` cannot import the key itself (rpm locks its keyring during a package script), so `dnf` imports it on first use and the key stays in the rpm keyring after the erase. To remove it by hand, find it with `rpm -qa gpg-pubkey --qf '%{NAME}-%{VERSION}-%{RELEASE}  %{SUMMARY}\n' | grep -i oxide` and run `sudo rpm -e <that name>`.

After that, `sudo apt update && sudo apt upgrade` or `sudo dnf upgrade` brings each new release. Both repositories only ever serve stable releases: a pre-release (`-rc`) never reaches them.

### Verifying a download

Every release lists the SHA-256 checksums in its release notes and attaches a [build-provenance attestation](https://docs.github.com/en/actions/security-guides/using-artifact-attestations-to-establish-provenance-for-builds) for each installer, which ties it to the exact workflow run and commit that built it:

```sh
shasum -a 256 Oxide.dmg   # macOS; compare with the release notes
gh attestation verify Oxide.dmg --repo getoxide/oxide
```

On Windows, compare `(Get-FileHash .\Oxide-x64.exe).Hash` with the release notes (`Oxide-arm64.exe` on Windows on Arm). On Linux, use `sha256sum Oxide-x64.AppImage`.

### Opening an unsigned build

Each release says whether it is code-signed on your platform.

**macOS.** Oxide does not join the Apple Developer Program, so its releases are **ad-hoc signed and not notarized**, and Gatekeeper blocks them on first launch. To open one:

1. Drag `Oxide.app` from the `.dmg` into `/Applications` and try to open it once.
2. Open **System Settings → Privacy & Security**, scroll to the message about Oxide, and click **Open Anyway**.

Alternatively, remove the quarantine flag from the terminal: `xattr -dr com.apple.quarantine /Applications/Oxide.app`.

**Windows.** The installer is **not Authenticode-signed**, so SmartScreen may warn on first run. Choose **More info → Run anyway** after verifying the download as above.

**Linux.** The `.rpm` is signed with the Oxide repository key and the `.deb` is covered by the signed APT `InRelease`; the AppImage is not signed, so verify every download with the checksums and attestations above. Make an AppImage executable (`chmod +x Oxide-x64.AppImage`) and run it, or install the package with `sudo apt install ./Oxide-x64.deb` or `sudo dnf install ./Oxide-x64.rpm`. Oxide uses native Linux graphics and windowing libraries (Wayland or X11, Vulkan, `libxkbcommon`, and `fontconfig`), which modern desktop distributions ship; the packages are built on Ubuntu 22.04.

## Quick start

<!-- site:quick-start -->

1. Launch Oxide: a terminal opens in your home folder. For another, click **New terminal** (or press ⌘N): pick Home or a Project, or add a Project from a folder, create one with `git init`, or clone a repository (from a URL, or one of your GitHub repositories through `gh`).
2. You get a shell in that folder. Run whatever you want, `claude` or `codex` included.
3. Open as many terminals as you like and switch between them in the sidebar. It lists your terminals, each under the Project its folder is in, and follows them as you `cd` from one folder to another.
4. The selected terminal's Project gives the rest of the window: **Files** below the terminals in the sidebar, and the right dock for **Issues** and **Pull request**.

<!-- /site:quick-start -->

## How it works

```mermaid
flowchart LR
  App["oxide-app<br/>native GPUI + gpui-kit app"] --> Core["oxide-core<br/>Projects, terminals,<br/>Git, GitHub, LSP"]
  App --> Platform["oxide-platform<br/>OS-specific code, process,<br/>lock and diagnostics primitives"]
  Core --> Platform
  Core --> Tools["git · gh · language servers"]
```

The running parts, the external systems and the contract of each flow are in [docs/architecture.md](docs/architecture.md).

- `crates/oxide-platform`: the only crate with OS-specific code, plus the process, lock and diagnostics primitives: contract modules at its root, one private implementation per OS under `src/imp/` ([ADR-0019](docs/adr/0019-platform-layer.md), [ADR-0022](docs/adr/0022-platform-contract-and-implementations.md)).
- `crates/oxide-core`: Projects, SQLite storage, terminals and their shells, files, Git, GitHub and language servers. It has no UI dependency.
- `crates/oxide-app`: the native GPUI + `gpui-kit` desktop app, grouped into `theme/`, `shortcuts/`, `workspace/`, `projects/`, `terminal/`, `editor/`, `issues/`, `pull_requests/`, `settings/`, `shared/`, `updates/`, and `platform_ui/`. It renders a custom GPU-accelerated `vt100` terminal grid, the native `gpui-kit` Code editor with tree-sitter syntax highlighting, and the GitHub Surfaces directly in Rust, keeping blocking work off the UI thread.
- `assets/` and `crates/oxide-app/assets/`: the app icon masters, Titanium palette tokens, bundled Inter and JetBrains Mono fonts, and embedded SVG/agent icons ([assets/README.md](assets/README.md)).

- **Core owns files, repositories and shells.** Filesystem reads/writes, Git/GitHub commands, language servers, and PTY processes live in `oxide-core`, behind path canonicalisation, hardened process builders, and input validation ([ADR-0016](docs/adr/0016-security-boundaries.md)).
- **A terminal is a plain shell.** Oxide does not interpret what runs in it ([ADR-0018](docs/adr/0018-projects-and-plain-terminals.md)).

The domain language (Project, Terminal, Surface…) is defined in [GLOSSARY.md](GLOSSARY.md), and every architecture decision is recorded in [docs/adr/](docs/adr/).

## Build from source

### macOS (Apple Silicon)

- Xcode Command Line Tools (`xcode-select --install`)
- [rustup](https://rustup.rs). The toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml) and installed automatically.
- CMake (for native dependencies) and optionally Node.js 22 (only required to run the local CI runner and build scripts under `tools/`).

```sh
git clone https://github.com/getoxide/oxide.git
cd oxide

# Run the app in development mode.
# Debug builds show the "Oxide Dev" Dock icon with the amber band,
# so they are never mistaken for an installed release.
cargo run -p oxide-app

# Build the release binary into target/release/oxide-app
cargo build --release --locked -p oxide-app
```

### Windows (x64 and arm64)

- Windows 10 or Windows 11.
- [Microsoft C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload (add **ARM64 build tools** on Windows on Arm).
- LLVM (providing `libclang.dll`, e.g. `C:\Program Files\LLVM\bin` via `LIBCLANG_PATH`) and CMake.
- [rustup](https://rustup.rs) (and optionally Node.js 22 for `tools/check.mjs` and `tools/build.mjs`).

In PowerShell:

```powershell
git clone https://github.com/getoxide/oxide.git
Set-Location oxide

# Run the app in development mode.
cargo run -p oxide-app

# Build the release binary into target\release\oxide-app.exe.
cargo build --release --locked -p oxide-app
```

### Linux (x64 and arm64)

- Native GPUI, graphics, and packaging libraries. On Debian or Ubuntu:

  ```sh
  sudo apt install build-essential cmake curl file patchelf pkg-config xdg-utils libssl-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev \
    libvulkan-dev libfontconfig1-dev libasound2-dev libdbus-1-dev libx11-dev
  ```

- [rustup](https://rustup.rs) (and optionally Node.js 22 for `tools/check.mjs` and `tools/build.mjs`).

```sh
git clone https://github.com/getoxide/oxide.git
cd oxide

# Run the app in development mode.
cargo run -p oxide-app

# Build the release binary into target/release/oxide-app.
cargo build --release --locked -p oxide-app
```

### Tests and checks

```sh
node tools/check.mjs        # everything the CI pull request lanes run on this OS
node tools/check.mjs fast   # rustfmt, process-builders and platform-layer, in seconds
```

The Rust tests run with [cargo-nextest](https://nexte.st) (`cargo install --locked cargo-nextest`).

[docs/devops.md](docs/devops.md) lists every check CI runs, why it exists and its local equivalent.

## FAQ

<!-- site:faq -->

**What is Oxide?**
Oxide is a free, open-source desktop terminal app that knows your GitHub Projects: open as many clean terminals as you like and run whatever you want in them; a terminal in a Project's folder joins that Project, with its Issues, pull requests and files at hand.

Oxide is not a coding agent and does not drive one: a terminal is a plain shell. Oxide is not affiliated with Oxide Computer Company.

**Do I need an API key?**
No. Oxide has no account and no key. Whatever you run in a terminal uses its own login, exactly as it does anywhere else.

**Does Oxide send my code anywhere?**
Oxide has no telemetry and no server. It talks to GitHub only through your own `gh` login, when you open Issues or Pull request.

**Can I run Claude Code or Codex in it?**
Yes: type `claude` or `codex` in a terminal like any other command. Oxide adds nothing around it.

**Which platforms are supported?**
Official builds target macOS on Apple Silicon, Windows (x64 and arm64) and Linux (x64 and arm64, as an AppImage, `.deb` and `.rpm`). Linux is new, so expect more rough edges there than on macOS and Windows.

**Is it free?**
Yes. Oxide is open source under the [MIT License](LICENSE).

<!-- /site:faq -->

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for the branch model, local checks and pull request conventions, and look for issues labelled [`good first issue`](https://github.com/getoxide/oxide/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22) or [`help wanted`](https://github.com/getoxide/oxide/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22help%20wanted%22).

- [GLOSSARY.md](GLOSSARY.md): the domain language
- [docs/adr/](docs/adr/): architecture decisions
- [docs/devops.md](docs/devops.md): CI, releases and the release runbook
- [docs/contracts.md](docs/contracts.md): what Oxide reads from `gh`, the update feeds and language downloads
- [docs/data.md](docs/data.md): what Oxide stores on disk, field by field
- [AGENTS.md](AGENTS.md): instructions for coding agents working on Oxide
- [SUPPORT.md](SUPPORT.md): where to ask questions and report bugs

Please follow the [Code of Conduct](CODE_OF_CONDUCT.md). Report security vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).

## License

Oxide is released under the [MIT License](LICENSE). Claude Code, Codex and Antigravity are trademarks of their respective owners; Oxide is an independent project, not affiliated with or endorsed by Anthropic, OpenAI or Google. It is also not affiliated with Oxide Computer Company.
