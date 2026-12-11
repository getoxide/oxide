//! The `PATH` of a Linux desktop app launched from a `.desktop` entry or AppImage.

/// Common Linux user/package-manager directories added after the login shell's `PATH`.
const FALLBACK_DIRS: [&str; 3] = [
    "/usr/local/bin",
    "/snap/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Merges the login shell's `PATH` into this process's.
pub fn inherit_login_shell_path() {
    crate::posix::env::inherit_login_shell_path("/bin/bash", &FALLBACK_DIRS);
}

/// Linux expects `ssh` on `PATH` (no separate system fallback).
pub fn fallback_ssh_executable() -> Option<std::path::PathBuf> {
    None
}
