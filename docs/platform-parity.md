# Cross-Platform Feature Parity

How Oxide guarantees that a feature built and verified on macOS works identically when opened on Windows and Linux. The architectural decision is recorded in [ADR-0031](adr/0031-platform-layer-and-cross-platform-parity.md) (which consolidates the platform layer of ADR-0019 and ADR-0022 with full behavioural parity).

Read this guide **before designing a feature** and **before opening a pull request**.

- [The parity contract](#the-parity-contract)
- [Feature parity matrix](#feature-parity-matrix)
- [Known parity gaps](#known-parity-gaps)
- [Cross-platform hazard checklist](#cross-platform-hazard-checklist)
- [Building and testing for all three OSes from macOS](#building-and-testing-for-all-three-oses-from-macos)
- [Keeping this document current](#keeping-this-document-current)

## The parity contract

Every user-facing capability in Oxide ships with **full behavioural parity across macOS, Linux, and Windows in the same pull request**.

| Category | Rule |
| --- | --- |
| **User-facing behaviour** | Must work equivalently on macOS, Linux, and Windows in the PR that introduces or changes it. No "macOS first, Windows later" and no silent no-op stubs in `oxide-platform`. |
| **Permitted OS-native adaptations** | Allowed *only* for the explicit OS conventions listed below, so Oxide feels native on each OS without losing capability. |
| **Platform contract (`oxide-platform`)** | Every function in `src/{fs,process,system,terminal,env}.rs` delivers real behaviour on all three OSes. An empty body is allowed *only* for a documented OS-convention adaptation (for example `set_dev_dock_icon` or `flash_menu_bar_title`) whose contract rustdoc explains why. |
| **Temporary OS blockers** | If an upstream or OS limitation genuinely blocks parity, ship an explicit cross-platform fallback or record the gap in [Known parity gaps](#known-parity-gaps) with a linked issue before merging. Never leave an undocumented no-op. |

### Permitted OS-native adaptations

1. **Modifier keys and shortcut labels:** `⌘` on macOS versus `Ctrl` / `Ctrl+Shift` on Windows and Linux, preserving strict **Terminal priority** so bare `Ctrl+<letter>` reaches the PTY unless rebound in **Settings**.
2. **Window chrome and native desktop conventions:** macOS transparent titlebar, traffic lights, native AppKit menu bar, and dev Dock icon versus Windows and Linux titlebar window controls and in-titlebar `AppMenuBar`; native file manager names (`Finder`, `File Explorer`, `File Manager`).
3. **Shell and PTY backend:** `zsh` / `bash` on a Unix PTY versus PowerShell / `pwsh` on Windows ConPTY — while user-visible **Terminal** behaviour stays equivalent.
4. **Packaging and update channels:** installers and channels per [ADR-0021](adr/0021-update-channels-per-platform.md) and [ADR-0025](adr/0025-native-packaging-without-bundler.md) (`.dmg`/`.app.tar.gz`, NSIS `.exe`, `.AppImage`/`.deb`/`.rpm`), plus OS package-manager hints (`brew`, `winget`, system `PATH`).

## Feature parity matrix

| Area | Required parity across macOS, Linux, Windows | Permitted OS-native adaptation | Primary test coverage |
| --- | --- | --- | --- |
| **Terminals & Command blocks** | Open/close/rename/reorder Terminals, persistent shell state (`cd`, env), Command block grouping, exit status, scrollback, clear, selection & copy, clickable links, close confirmation for running programs | `zsh`/`bash` on Unix PTY vs PowerShell/`pwsh` on ConPTY; shell quoting for `cd` and paths | `crates/oxide-core/tests/project_terminals.rs`, `workbench.rs`, `terminal_running_programs.rs`; `crates/oxide-app/tests/ui_integration.rs` |
| **Shell integration & completion** | OSC 633 markers (`start`, `end`, `prompt`), folder tracking, shared history picker, inline suggestions, Tab completion | PowerShell uses `TabExpansion2` (`complete` marker); POSIX completes files and `PATH` commands | `crates/oxide-core/tests/workbench.rs`, `terminal_places.rs`, `terminal_branch.rs` |
| **Terminal status & agent recognition** | OSC 7501 reports (`working`, `needs input`, `done`, `failed`), alternate-screen suppression, agent CLI recognition & session titles (ADR-0033), folded group urgency | PowerShell does not emit exit 130 on `Ctrl+C` (ADR-0033) | `crates/oxide-core/src/terminal.rs`, `crates/oxide-terminal-ui/src/` unit tests, `ui_integration.rs` |
| **Shortcuts & Terminal priority** | Every action is reachable by keyboard, customizable in Settings, and never lets bare `Ctrl+<letter>` get swallowed while a Terminal has focus | `⌘` on macOS vs `Ctrl` / `Ctrl+Shift` on Windows & Linux; OS-appropriate key glyphs | `crates/oxide-ui/src/shortcuts/mod.rs`, `crates/oxide-app/tests/ui_integration.rs` |
| **Projects, New Terminal picker & Files view** | Home scanning, custom scan roots, MRU ordering, register/init/clone Projects, Files view following `cd`, preview/open/reveal/copy path, files and folders dropped from the OS copied into the folder under the pointer (GPUI `ExternalPaths`), file watcher reload | Normalized path separators and verbatim `\\?\` stripping on Windows; file manager name & reveal command; a dropped folder's links become copies of the files they lead to when Windows refuses links; X11 hands over only the first 4 KB of a dropped list of paths (GPUI) | `crates/oxide-core/tests/files.rs`, `project_palette.rs`, `project_recency.rs`, `terminal_files.rs`; `crates/oxide-core/src/files/import.rs`, `crates/oxide-platform/tests/fs_contract.rs`, `crates/oxide-code-ui/src/files_view/file_drop.rs` |
| **Code workspace & LSP** | Split centre with divider & maximize/restore, tabs, tree-sitter highlighting, Find/Replace, atomic save, first-use language support install, custom `language-servers.json` | OS/arch language-server pins (`docs/contracts.md`), `.exe`/`.cmd` shims, LLVM search paths (`llvm_dirs`) | `crates/oxide-core/tests/workbench.rs`, `crates/oxide-core/src/language_pins.rs`, `crates/oxide-code-ui/tests/ui_integration.rs` |
| **Issues & Pull request Surfaces** | List, filter, search, view, comment, react, create, review, merge, format Markdown from the toolbar or the keyboard, and drag issue/PR rows onto a Terminal via `gh` (and from remote SSH repositories via `ssh_exec`) | Multi-line `gh --body-file -` stdin workaround on Windows (`docs/contracts.md`) | `crates/oxide-core/tests/github.rs`, `crates/oxide-github-ui/tests/` |
| **Native SSHv2, SFTP & `oxide-remote`** | Connect with password (OS credential store), key file, SSH agent, or `ProxyJump`; `known_hosts` verification; `oxide-remote` persistent PTYs + disconnect/reattach + offline OSC 7501 replay; remote Project-like groups, SFTP Files view, per-host Code workspace, remote Git branch chip | `oxide_platform::secrets` (Keychain, Credential Manager, Secret Service); `oxide-remote` server targets Linux/macOS (Windows OpenSSH servers use direct multiplexed SSHv2 + SFTP fallback) | `crates/oxide-core/tests/ssh_*.rs`, `crates/oxide-app/tests/ssh_*.rs`, `crates/oxide-terminal-ui/src/session_view/tests.rs` |
| **Window chrome, menus & lifecycle** | Custom titlebar controls (sidebar, Settings, Surfaces dock, update button, SSH upload status, error banner), full menu actions, window geometry restore, clean quit with unsaved-buffer prompt | macOS traffic lights + native AppKit menu bar + dev Dock icon vs Windows/Linux caption buttons + in-titlebar `AppMenuBar`; one point more under the Code status bar on macOS, where the system draws the window's edge over it; Linux `StartupWMClass` | `crates/oxide-app/tests/ui_integration.rs`, `tools/ci/startup-check.mjs` |
| **Clipboard & Drag-and-drop** | Copy/paste text, images, and copied files in Terminals (and text in Code workspace/forms); drop files onto a Terminal to type quoted paths (via `subscribe_dropped_files` / `ExternalPaths`); drag issues/PRs onto a Terminal; SFTP image/file upload over native SSH | `Cmd+C`/`Cmd+V` vs `Ctrl+Shift+C`/`Ctrl+V`/`Ctrl+Shift+V` (empty `Ctrl+V` passes `0x16` to PTY; preserving Terminal `Ctrl+C`); shell-appropriate path quoting; macOS AppKit `NSFilePromiseReceiver`/screenshot drop hooks alongside GPUI `ExternalPaths` | `crates/oxide-core/tests/ssh_upload.rs`, `crates/oxide-platform/tests/system_contract.rs`, `crates/oxide-terminal-ui/src/session_view/tests.rs`, `ui_integration.rs` |
| **Trackpad, mouse & scroll gestures** | Smooth scrolling, middle-click close, comment image zoom/pan, back-navigation in Issues and Pull requests | Trackpad pixel/touch gestures where hardware provides them, paired with equivalent scroll-line, button, or keyboard navigation | `crates/oxide-github-ui/src/widgets/back_swipe.rs`, `crates/oxide-github-ui/tests/` |
| **Session restore & local data** | Atomic `ui-state.json` and SQLite persistence, `~/.oxide-dev` isolation, private permissions, stale process reaping on crash recovery | `USERPROFILE` vs `HOME`; Windows Job Objects + creation time vs POSIX process groups | `crates/oxide-platform/tests/process_contract.rs`, `crates/oxide-core/tests/private_home.rs`, `data_dictionary.rs` |
| **In-app updates & packaging** | Feed polling, minisign verification, install & restart (or package-manager command for `.deb`/`.rpm`) | `.app.tar.gz` (macOS), NSIS `/P /UPDATE` deferred on quit (Windows), AppImage / APT / DNF (Linux) | `crates/oxide-platform/src/system.rs`, `crates/oxide-core/src/updates/`, `crates/oxide-ui/src/updates.rs`, `tools/ci/contracts.test.mjs`, `bundle (...)` |

## Known parity gaps

Tracked gaps that predate ADR-0031. Do not add new items here without an explicit trade-off and a linked issue; close existing items whenever touching the affected area.

| Area | Current gap | Target state |
| --- | --- | --- |
| **Platform contract test coverage** | `crates/oxide-platform/tests/` only has `process_contract.rs` and `system_contract.rs`; `process_contract.rs` gates two live-owner tests behind `#[cfg(unix)]`. | Add cross-platform contract suites for `terminal`, `fs`, and `env`, and make all `process_contract.rs` tests run on Windows too. |
| **Trackpad back-swipe & pinch/pan input** | `crates/oxide-github-ui/src/widgets/back_swipe.rs` and image zoom/pan were developed primarily against macOS AppKit `ScrollDelta::Pixels` and `TouchPhase` streams. | Verify and unit-test `ScrollDelta::Lines`, non-AppKit `TouchPhase` sequences, and mouse/keyboard fallbacks across Windows and Linux. |
| **Unparameterized `cfg!()` branches** | Several functions in `oxide-app` (`platform_ui/mod.rs`), `oxide-ui` (`shortcuts/mod.rs`), `oxide-terminal-ui` (`model/keys.rs`, `model/screens.rs`) and `oxide-core` (`files.rs`, `github.rs`, `desktop_tools.rs`, `language_install.rs`) read `cfg!()` directly inside business logic instead of taking an explicit platform parameter. | Refactor touched sites into parameterized helpers with 3-OS unit test tables so macOS runs test Windows and Linux logic locally. |
| **PowerShell `Ctrl+C` exit status** | PowerShell does not report exit 130 on `Ctrl+C`, so interrupted commands may show `done` or `failed` on Windows (ADR-0033). | Documented shell limitation; revisit if PowerShell / ConPTY exposes a reliable interrupt indicator. |
| **External file drag-out from file picker** | `FilesView` hands local file drags to GPUI's native `ExternalDragPayload::Files` (`wl_data_device` on Wayland, `NSDraggingSession` on macOS, OLE `DoDragDrop` on Windows), covering pure Wayland compositors without XWayland. `oxide_platform::system::start_external_file_drag` stays as the lower-level OS contract helper (including X11 XDND via `x11rb`) for other callers. | The pure-Wayland drag-out gap for the Files view is closed via GPUI's native drag-out; the lower-level helper is retained for its remaining callers. |

## Cross-platform hazard checklist

Walk through every applicable section **before opening a PR**, especially when developing on macOS.

### 1. Paths, files, and locks

- **Windows verbatim prefixes (`\\?\`):** `std::fs::canonicalize` returns `\\?\C:\...` on Windows. Strip or normalize verbatim prefixes before displaying paths, matching against Project roots, building file links, or passing paths to external tools (`git`, `gh`, editors, shells).
- **Separators and drive letters:** Never split paths on `'/'` or assume paths start with `'/'`. Use `Path` / `PathBuf` for filesystem work and normalize separators explicitly when comparing or serializing relative paths.
- **Home directory:** Do not read only `HOME`; on Windows, user home lives in `USERPROFILE` (or use `oxide-platform` / shared home helpers).
- **Locked and running files:** Windows refuses to overwrite or delete a file or executable that another handle holds open (for example, replacing `oxide-app.exe` during an update, or removing temp folders while a child process still uses them). Close handles and child processes before cleanup, and defer self-replacement until exit.
- **Symlinks and permissions:** Creating symlinks on Windows can fail with `PermissionDenied` without Developer Mode or elevation; POSIX `chmod` bits do not exist on Windows. Route permission/symlink handling through `oxide-platform::fs` (and `crates/oxide-core/tests/support/` in tests).
- **Executable extensions:** External binaries on Windows may be `.exe`, `.cmd`, or `.bat` shims (`gh.cmd`, `npm.cmd`, `node.exe`). Resolve tools through `oxide_platform::command` rather than hardcoding bare names or Unix paths like `/usr/local/bin`.

### 2. Keyboard shortcuts and Terminal priority

- **Modifier mapping:** Never hardcode `cmd` / `⌘` as the only binding or label. Every shortcut has an explicit macOS binding and Windows/Linux binding in `crates/oxide-ui/src/shortcuts/mod.rs`, and UI labels/tooltips must render via `ShortcutsGlobal` / `format_shortcut`.
- **Terminal priority:** On Windows and Linux, `Ctrl+<letter>` is both an OS app modifier *and* a Terminal control key (`Ctrl+C`, `Ctrl+D`, `Ctrl+L`, `Ctrl+R`, `Ctrl+W`, `Ctrl+N`, `Ctrl+V`). Never bind a bare `Ctrl+<letter>` in the `Root` context in a way that swallows interrupts or shell input while a Terminal has focus.
- **Text vs. image paste:** Verify `Cmd+V` (macOS) and `Ctrl+V` / `Ctrl+Shift+V` (Windows/Linux) in both the Terminal and editors/inputs, including plain text, multi-line text, and clipboard images.

### 3. Terminals, ConPTY, and shells

- **Shell quoting and syntax:** Commands synthesized by Oxide (`cd`, dropped file paths, Command block wrappers, completion scripts) must have both POSIX (`zsh`/`bash`) and PowerShell (`powershell`/`pwsh`) implementations and unit tests — including paths with spaces, quotes, `$`, `&`, and `;`.
- **ConPTY input encoding:** Windows ConPTY handles escape sequences, Kitty keyboard disambiguation, `Ctrl+C`, and line endings (`\r\n` vs `\n`) differently from Unix PTYs. Test key encoding helpers for *both* ConPTY (`is_windows = true`) and Unix PTY (`is_windows = false`).
- **Markers and process cleanup:** Any change to OSC 633 markers updates `imp/posix/terminal.rs`, `imp/windows/terminal.rs`, both parsers, and the contract in `crates/oxide-platform/src/terminal.rs` in the same PR. Child processes must be cleaned up through `oxide-platform::process` (process groups on Unix, Job Objects on Windows).

### 4. Window chrome, menus, and app lifecycle

- **Titlebar on non-macOS:** macOS uses traffic lights and the global AppKit menu bar; Windows and Linux render `AppMenuBar` and window caption controls *inside* the titlebar (`crates/oxide-app/src/platform_ui/mod.rs`). When adding titlebar controls, verify layout width, spacing, tooltips, and close handling for **both** `is_macos = true` and `is_macos = false`.
- **Menu bar sync:** Any command added to the macOS native menu bar must also work identically through the Windows/Linux in-titlebar `AppMenuBar`.
- **Window close and relaunch:** Verify closing the window quits cleanly (with unsaved-buffer confirmation), saves geometry/session, and handles deferred restart on Windows. On Linux, keep window `app_id` aligned with desktop `StartupWMClass`.

### 5. Clipboard, drag-and-drop, and external files

- **Dropped files and URLs:** External file drops and internal issue/PR drags must produce valid, shell-quoted paths/URLs on both POSIX shells and PowerShell without submitting Enter.
- **No macOS-only drop pathways:** If a drop feature relies on OS-native drag payloads, implement it for all three OSes in `oxide-platform::system` (or in GPUI shared code), never only in `imp/macos/`.

### 6. Trackpad, mouse, and scroll input

- **Scroll delta units and phases:** macOS trackpads emit `ScrollDelta::Pixels` with smooth `TouchPhase::{Started, Moved, Ended}` momentum streams. Windows Precision Touchpads, Windows mice, and Linux X11/Wayland frequently emit `ScrollDelta::Lines`, coarser `TouchPhase` transitions, or discrete wheel clicks.
- **Always provide a non-trackpad path:** Any gesture (back-swipe, pinch-to-zoom, Force Click) must also be reachable via standard mouse/button or keyboard shortcut, and gesture state machines must be unit-tested against both pixel and line/discrete scroll inputs.

### 7. Subprocesses, tools, and environment

- **No flashing consoles on Windows:** Every background child process must go through `oxide_platform::command` / `process::hide_console` so Windows never flashes `cmd.exe` or `powershell.exe` windows.
- **Windows argument limits and `.cmd` shims:** Passing newlines or special characters through `.cmd` shims can break `cmd.exe` parsing (as with `gh --body-file -`). Prefer stdin pipes or files for arbitrary user text.
- **Environment hygiene:** Remember macOS Dock launches inherit a minimal `PATH` (`env::inherit_login_shell_path`), Windows tools may live under `ProgramFiles`/`AppData`, and Linux AppImages set `APPIMAGE`/`LD_LIBRARY_PATH` that must be stripped before launching external desktop apps (`xdg-open`).

## Building and testing for all three OSes from macOS

### 1. Parameterize OS-dependent logic

Do not bury `cfg!(windows)` or `cfg!(target_os = "macos")` deep inside logic where a Mac test runner can only execute one branch. Pass the OS (or a small flag/struct) from the thin outer boundary and test all three OSes unconditionally:

```rust
// Avoid: running `cargo nextest` on macOS never tests the Windows branch.
fn format_cd(path: &str) -> String {
    if cfg!(windows) {
        format!("Set-Location -LiteralPath '{}'\n", path.replace('\'', "''"))
    } else {
        format!("cd '{}'\n", path.replace('\'', "'\\''"))
    }
}

// Prefer: thin outer wrapper + pure helper tested for all OSes on every host.
pub fn format_cd(path: &str) -> String {
    format_cd_for_os(path, cfg!(windows))
}

fn format_cd_for_os(path: &str, is_windows: bool) -> String {
    if is_windows {
        format!("Set-Location -LiteralPath '{}'\n", path.replace('\'', "''"))
    } else {
        format!("cd '{}'\n", path.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::format_cd_for_os;

    #[test]
    fn format_cd_quotes_for_posix_and_windows() {
        assert_eq!(format_cd_for_os("/tmp/a'b", false), "cd '/tmp/a'\\''b'\n");
        assert_eq!(
            format_cd_for_os(r"C:\tmp\a'b", true),
            "Set-Location -LiteralPath 'C:\\tmp\\a''b'\n"
        );
    }
}
```

### 2. Cover all three test layers

1. **Platform contract tests (`crates/oxide-platform/tests/`):** Assert the observable contract unchanged on macOS, Linux, and Windows. Do not hide failing Windows/Linux assertions behind `#[cfg(unix)]`.
2. **Core integration tests (`crates/oxide-core/tests/`):** Exercise Projects, Terminals, files, Git, GitHub, and LSP headlessly on all three CI runners. Test Windows path shapes (`\`, drive letters, `\\?\`) in unit tests even on macOS.
3. **UI integration tests (`crates/<capability>-ui/tests/` for one capability, `crates/oxide-app/tests/ui_integration.rs` for flows across capabilities):** Add `#[gpui_kit::test]` coverage for every user-facing UI flow (shortcuts, focus, modals, paste, drag-and-drop, titlebar, Surfaces, Code workspace). Because CI runs `ui_integration` on `rust (macos)`, `rust (windows)`, and `rust (linux)`, every UI test automatically validates all three OSes.

### 3. Run local checks before pushing

```sh
node tools/check.mjs fast     # rustfmt, platform-layer, process-builders, adr-numbers, maintainer-scripts
node tools/check.mjs          # full PR-lane check suite on this OS (Clippy, nextest, release build)
node tools/check.mjs windows  # macOS/Linux: cross-compile full workspace + Clippy for x86_64-pc-windows-msvc
```

Always run `node tools/check.mjs windows` after touching `crates/oxide-platform/src/imp/windows/` or any platform contract module.

### 4. Rely on CI's 3-OS lanes — and smoke-test real bundles when needed

CI's `gate` runs Clippy, `cargo nextest`, and `tools/ci/startup-check.mjs` on real `macos-26`, `windows-2025`, and `ubuntu-24.04` runners. That catches compile errors, OS-specific test failures, and launch crashes automatically.

Automated headless tests cannot fully observe a real desktop compositor, hardware trackpad driver, or interactive ConPTY session. When a PR changes any of the following, download the unsigned artifact from the PR's `bundle (windows)` / `bundle (linux)` job (or run on Windows/Linux before release) for a manual smoke test:

- Native window chrome, titlebar layout, caption buttons, or `AppMenuBar`
- ConPTY / PowerShell PTY input encoding, `Ctrl+C`, or shell-integration hooks
- Hardware trackpad gestures, drag-and-drop from external apps, or clipboard image formats
- Installers, updater relaunch, or Linux desktop integration (`.desktop`, icons, Wayland/X11)

## Keeping this document current

Update this file in the same pull request whenever a change:

- adds a user-facing capability that introduces or changes an OS-native adaptation,
- closes or discovers an item in [Known parity gaps](#known-parity-gaps), or
- reveals a new recurring cross-platform bug class that belongs in the [Cross-platform hazard checklist](#cross-platform-hazard-checklist).
