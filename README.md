<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/oxide-header-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/readme/oxide-header-light.svg" />
    <img width="270" height="84" alt="Oxide" src="assets/readme/oxide-header.svg" />
  </picture>
</p>

<p align="center">
  <strong>A terminal app that knows your GitHub Projects.</strong><br />
  Your own shells, grouped by Project, with its issues, pull requests and files one click away. No account, no telemetry.
</p>

<p align="center">
  <a href="https://github.com/getoxide/oxide/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/getoxide/oxide?label=release" /></a>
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
  <img src="assets/readme/oxide.png" />
</p>

Oxide is an open source hub for terminals, Github projects, Github issues, Github PRs, File explorer and editor.

## Features

<!-- site:features -->

- **Terminal.** Moving between terminals is easy. Terminals in the same folder are grouped together.
- **New terminal.** Oxide scans your computer for Git repositories. When you create a new terminal, you can browse them and open the one you need right away, without typing cd.
- **Issues.** Read, open and manage the issues of your GitHub repository.
- **Pull requests.** Read, create, review and merge PRs.
- **File explorer.** Browse the files of the folder your terminal is in.
- **Code editor.** Open and edit files without leaving Oxide.

<!-- /site:features -->

## Install

You can download Oxide for macOS, Windows and Linux from [getoxide.dev](https://getoxide.dev).

On Debian, Ubuntu or Fedora, you can also [add the package repository](#linux-package-repositories) and update with `apt` or `dnf`.

### Requirements

`git`. For Issues and Pull requests, the [GitHub CLI](https://cli.github.com) logged in. 

### Opening an unsigned build

The Windows installer has no Authenticode certificate. SmartScreen may warn on the first run. Choose **More info → Run anyway**.

## Build from source
```sh
cargo run -p oxide-app                         # development build
cargo build --release --locked -p oxide-app    # release binary: target/release/oxide-app
```

A development build shows up as **Oxide Dev**, with an amber band on its icon, and keeps its data in `~/.oxide-dev`, so it runs next to your installed Oxide, even from one of its terminals.

## Contributing

Contributions are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers the branch model, local checks and pull request conventions. Good places to start are issues labelled [`good first issue`](https://github.com/getoxide/oxide/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22) or [`help wanted`](https://github.com/getoxide/oxide/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22help%20wanted%22).

- [docs/contracts.md](docs/contracts.md): what Oxide reads from `gh`, the update feeds and language downloads
- [docs/data.md](docs/data.md): what Oxide stores on disk, field by field
- [AGENTS.md](AGENTS.md): instructions for coding agents working on Oxide
- [SUPPORT.md](SUPPORT.md): where to ask questions and report bugs

Please follow the [Code of Conduct](CODE_OF_CONDUCT.md), and report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).