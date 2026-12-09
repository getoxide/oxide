//! The environment Oxide's own process runs with.

use crate::imp::env as imp;

/// Makes this process's `PATH` the one the user's terminal has, so `git`, `gh` and the tools the
/// user installed (in `~/.local/bin`, Homebrew, a Node version manager) are found. Call it once,
/// first thing at startup, before any thread starts.
///
/// macOS and Linux desktop sessions may start a GUI app without running the user's interactive
/// shell rc files, so both ask the user's login shell for its `PATH` and merge it in. Windows
/// starts the app with the session's `PATH` and changes nothing.
pub fn inherit_login_shell_path() {
    imp::inherit_login_shell_path();
}
