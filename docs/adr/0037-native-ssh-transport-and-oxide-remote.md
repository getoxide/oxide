# Native multiplexed SSH/SFTP transport and `oxide-remote` persistent sessions

Status: Accepted. Date: 2026-12-18.

> Amends [ADR-0016](0016-security-boundaries.md) (adds native `russh`/`russh-sftp` transport, `oxide_platform::secrets` credential storage, `known_hosts` verification, `Match exec` refusal, and minisign + SHA-256 verification of staged/uploaded `oxide-remote` binaries).
> Amends [ADR-0032](0032-workspace-layout-and-terminal-place.md) (connected SSH hosts appear as Project-like groups in the Terminals view, remote Files view and Code workspace operate over SFTP, and remote Git branch/GitHub Surfaces resolve from the remote repository).
> Amends [ADR-0033](0033-terminal-sidebar-labels-and-status.md) (`oxide-remote` reports out-of-band foreground processes, working directory, and offline OSC 7501 status replay on reattach, so remote agent CLIs show icons, titles, and status marks across disconnects).
> Amends [ADR-0034](0034-the-footer-reads-the-machine.md) (Footer SSH hosts support password, key-file, SSH agent, and `ProxyJump` authentication with optional persistent sessions, storing passwords exclusively in the OS-native credential store).

Oxide connects to **SSH hosts** directly through a native multiplexed SSHv2 + SFTP client (`russh` / `russh-sftp`) in `oxide-core` rather than typing an external `ssh` command into a local shell, and deploys a signed, version-pinned `oxide-remote` helper binary over SFTP to keep remote PTYs alive across network drops, disconnects, and Oxide restarts without requiring `tmux` on the server.

## Background

Previously, choosing an SSH host in the Footer opened a local Terminal and typed `ssh ...` into the local shell. That left password authentication unmanageable, relied on Unix-only `ControlMaster` sockets for SFTP uploads (breaking Windows), offered no multi-Terminal persistence without `tmux`, could not drive the remote **Files view** or **Code workspace**, and lost remote agent CLI recognition and OSC 7501 status when a connection dropped.

## Decision

### 1. Native multiplexed SSHv2 + SFTP transport (`oxide-core`)

- **Single connection per host target.** `Core` maintains one multiplexed `russh` session per connected SSH host, opening interactive PTY channels, `exec` channels (for remote `uname`, Git branch/remote inspection), and an `SftpSession` over the same authenticated connection on macOS, Linux, and Windows.
- **Read-only `~/.ssh/config` and `known_hosts` enforcement.** `~/.ssh/config` and `~/.ssh/known_hosts` are never modified by Oxide (unless the user explicitly trusts a new host key in Oxide's prompt, which appends to `known_hosts` or Oxide's trust store). `Match exec` directives in `~/.ssh/config` are refused so untrusted config files cannot execute local commands ([ADR-0016](0016-security-boundaries.md)). Host key mismatches fail closed.
- **Credentials in `oxide_platform::secrets` only.** Passwords and passphrases are never written to SQLite, `ui-state.json`, `~/.ssh`, logs, or command lines. Password authentication stores secrets exclusively in the OS-native credential store (macOS Keychain, Windows Credential Manager, Linux Secret Service D-Bus, failing closed if no unlocked keyring exists).

### 2. `oxide-remote` persistent PTY daemon and cryptographic verification

- **Zero-`tmux` persistence.** For Linux (`linux-x86_64`, `linux-aarch64`) and macOS (`macos-arm64`, `macos-x86_64`) remote targets when persistent sessions are enabled, Oxide deploys `oxide-remote` to `~/.oxide/remote/oxide-remote` (`0700` dir, `0700` binary) and communicates over a length-prefixed JSON protocol on multiplexed SSH `exec` stdio (`oxide-remote stdio`).
- **Cryptographic verification before upload.** Release builds compile and minisign-sign `oxide-remote` for all four targets (`oxide-remote-<target>`, `.minisig`, `.sha256`). Before uploading any staged binary over SFTP, `Core` verifies its SHA-256 digest and minisign signature against `UPDATE_PUBKEY_LINE` and binds the trusted comment to the exact target and version.
- **Clean fallback.** If persistent sessions are disabled, the remote target is unsupported (e.g. Windows OpenSSH), or `oxide-remote` is unavailable, Oxide falls back transparently to direct multiplexed SSHv2 PTY channels + SFTP without failing the connection.
- **Disconnect vs. close.** Explicit **Disconnect (keep running)** or network loss tears down the SSH transport while leaving `oxide-remote` PTYs running on the server; **Close** terminates the remote PTY session inside `oxide-remote`. On **Session restore** or reconnect, Oxide reattaches to live `oxide-remote` sessions, replays bounded scrollback, and replays the latest offline OSC 7501 status and working directory.

### 3. Project-like SSH groups, remote Files/Code, and 3-OS clipboard/drop parity

- **Sidebar & Footer.** Connected SSH hosts appear as Project-like groups in the **Terminals view** with SSH icons, `+` new remote Terminal, and **Disconnect (keep running)** / **Reconnect** actions.
- **Remote Files & Code workspace.** When a remote Terminal is selected, the **Files view** browses and watches the remote folder (`oxide-remote` live watch or SFTP polling fallback), and double-clicking a remote file opens it in the host's per-SSH-host **Code workspace** with tree-sitter highlighting, Find/Replace, Quick Open, media preview, and atomic SFTP write-and-rename save (without remote LSP execution).
- **Unified 3-OS paste and drop.** `Cmd+V` (macOS) and `Ctrl+V` / `Ctrl+Shift+V` (Windows/Linux, passing `0x16` when the clipboard is empty) handle text, clipboard images, and copied files uniformly, uploading images/files over SFTP for SSH Terminals and typing quoted remote paths.

## Considered options

- **Wrapping external `ssh` + `ControlMaster` + `tmux`.** Rejected: `ControlMaster` does not exist on Windows, `tmux` is not installed on many servers and breaks native scrollback/OSC 7501/KKP handling, and spawning `ssh` cannot cleanly drive SFTP Files/Code.
- **Running `oxide-remote` over a forwarded TCP port.** Rejected: SSH `exec` stdio over the authenticated `russh` session avoids extra listening ports, firewall rules, and local port conflicts.

## Consequences

- `crates/oxide-remote` is a workspace crate built and minisign-signed on release for `linux-x86_64`, `linux-aarch64`, `macos-arm64`, and `macos-x86_64`.
- Remote LSP execution remains out of scope for this decision and is deferred to a follow-up ADR.
