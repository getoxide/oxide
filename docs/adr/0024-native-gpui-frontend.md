# Native GPUI and gpui-kit desktop application

> Supersedes [ADR-0003](0003-react-frontend.md) (React webview frontend) and amends the Tauri, webview, TypeScript/ESLint, Monaco, xterm, and IPC-bindings mechanics of [ADR-0015](0015-code-hygiene.md), [ADR-0016](0016-security-boundaries.md), [ADR-0019](0019-platform-layer.md), [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md), [ADR-0021](0021-update-channels-per-platform.md), [ADR-0022](0022-platform-contract-and-implementations.md), and [ADR-0023](0023-terminals-follow-their-folder-into-projects.md).
> Amended by [ADR-0025](0025-native-packaging-without-bundler.md) (its packaging consequence: installers and updater packages come from Oxide's own per-platform packaging, not a bundler framework).
> Amended by [ADR-0036](0036-structure-the-workspace-by-capability.md) (the updater's feed, download and signature logic moves to Core, the language server protocol client moves to a UI-free crate, and the app is split into a UI foundation, capability crates and a shell).

Oxide's desktop shell and user interface are implemented directly in Rust using GPUI and `gpui-kit` inside `crates/oxide-app`, replacing the Tauri 2 shell, React/TypeScript webview (`web/`), `tauri-specta` IPC bindings, Monaco, and xterm.

## Background and problem

Running Oxide inside a webview over Tauri IPC required maintaining two language toolchains (Rust and Node.js/pnpm/TypeScript/Vite), generating and parity-testing `tauri-specta` bindings, keeping browser-sandbox workarounds (CSP, HTML sinks, prototype-freeze exemptions, xterm/Monaco DOM bridges), and copying terminal/editor state across an IPC boundary. Moving the entire UI to GPUI + `gpui-kit` unifies the codebase in Rust, enables GPU-accelerated terminal and editor rendering, and removes the webview attack surface and frontend dependency tree.

## Decision

- **Pure-Rust workspace.** `crates/oxide-platform`, `crates/oxide-core`, and `crates/oxide-app` form the whole application. `web/`, `pnpm`, `tauri`, `tauri-specta`, Monaco, and xterm are removed.
- **Core remains UI-independent.** `crates/oxide-core` still depends on neither GPUI nor `gpui-kit` and stays headlessly testable. `oxide-app` calls `Core` in-process via `CoreGlobal`, offloading blocking filesystem, Git, GitHub, LSP, and network work off the UI thread through `bridge::run_core` and streaming synchronous channel updates through `bridge::bridge_channel`.
- **Native Terminal and Code workbench.**
  - Terminals render through `TerminalGridElement` (a custom GPUI `Element` backed by `vt100`, cached shaped lines, and custom box-drawing/block-character quads) alongside Command blocks, inline history suggestions, history picker, and completion menu.
  - The Code workspace renders through `gpui-kit`'s native `Editor` with tree-sitter syntax highlighting and local LSP integration (`crates/oxide-app/src/editor/lsp.rs`).
- **UI state and themes.** UI preferences (theme selection, per-role fonts/sizes/weights, code editor options, split layouts, shortcuts, session restore) persist atomically in `~/.oxide/ui-state.json` via `UiStorage`. Themes (`System`, `Oxide Dark`, `Oxide Light`) and Titanium tokens live in `crates/oxide-app/src/theme/mod.rs` and `crates/oxide-app/assets/` embeds the icons and bundled `Inter` and `JetBrains Mono` fonts.
- **Pure-Rust in-app updater.** `crates/oxide-app/src/updates.rs` implements the update feed polling, `minisign-verify` signature check against `UPDATE_PUBKEY_LINE`, and download flow directly in Rust, delegating platform installation to `oxide_platform::system::install_update_package`. The feed format (`latest.json`), channels (`InApp`, `Apt`, `Dnf`, `Development`), and debug-only override invariant (`tests/update_override_is_debug_only.rs`) remain unchanged from [ADR-0021](0021-update-channels-per-platform.md) and [ADR-0016](0016-security-boundaries.md).
- **Testing and CI.** Headless UI integration tests run natively in Rust with `#[gpui_kit::test]` (`crates/oxide-app/tests/ui_integration.rs`). CI runs pure-Rust + Node tooling lanes (`rust-fmt`, `rust`, `supply-chain`, `automation`, `pr-title`, `bundle`, `gate`).

## Consequences

- There is no webview, no `web/` build, no `pnpm` lockfile, and no generated IPC bindings file to keep in sync.
- `oxide-platform` remains the sole home of OS-specific code (`ADR-0019`, `ADR-0022`); `oxide-app`'s `Cargo.toml` brings in `gpui-kit` and platform-appropriate windowing (such as `x11` on Linux) while `main.rs` retains `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`.
- Release packaging (`build.yml` with `release: true`) requires native GPUI bundle and minisign packaging steps to produce the platform installers (`.dmg`, `.app.tar.gz`, NSIS `.exe`, `.AppImage`, `.deb`, `.rpm`) and `.sig` files expected by `release.yml`.
