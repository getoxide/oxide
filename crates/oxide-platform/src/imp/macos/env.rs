//! The `PATH` of a macOS app launched from the Dock or Finder.

/// Directories where these CLIs are usually installed, in case the login shell can't be read.
const FALLBACK_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// Merges the login shell's `PATH` into this process's.
pub fn inherit_login_shell_path() {
    crate::posix::env::inherit_login_shell_path("/bin/zsh", &FALLBACK_DIRS);
}

/// macOS expects `ssh` on `PATH` (no separate system fallback).
pub fn fallback_ssh_executable() -> Option<std::path::PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::posix::env::{merge_path, parse_marked_path};
    use std::path::Path;

    /// `~/.local/bin` of the test home, joined the way the platform joins paths.
    fn local_bin() -> String {
        Path::new("/Users/a")
            .join(".local/bin")
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn the_login_shell_path_and_the_usual_install_dirs_are_added_after_the_apps_own() {
        let merged = merge_path(
            "/usr/bin:/bin",
            "/Users/a/.nvm/bin:/usr/bin",
            Some(Path::new("/Users/a")),
            &FALLBACK_DIRS,
        );
        assert_eq!(
            merged,
            format!(
                "/usr/bin:/bin:/Users/a/.nvm/bin:{}:/opt/homebrew/bin:/usr/local/bin",
                local_bin()
            )
        );
    }

    #[test]
    fn a_failed_login_shell_still_finds_the_usual_install_dirs() {
        let merged = merge_path(
            "/usr/bin:/bin",
            "",
            Some(Path::new("/Users/a")),
            &FALLBACK_DIRS,
        );
        assert_eq!(
            merged,
            format!(
                "/usr/bin:/bin:{}:/opt/homebrew/bin:/usr/local/bin",
                local_bin()
            )
        );
    }

    #[test]
    fn merging_twice_changes_nothing_and_empty_entries_vanish() {
        let once = merge_path("/usr/bin::/bin", "", None, &FALLBACK_DIRS);
        assert_eq!(once, "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin");
        assert_eq!(merge_path(&once, "", None, &FALLBACK_DIRS), once);
    }

    #[test]
    fn only_what_sits_between_the_markers_is_the_path() {
        let noisy = "Last login: today\nwelcome\n__OXIDE_PATH__/a:/b__OXIDE_PATH__\nbye";
        assert_eq!(parse_marked_path(noisy), Some("/a:/b"));
        assert_eq!(parse_marked_path("__OXIDE_PATH__/a"), None);
        assert_eq!(parse_marked_path("nothing"), None);
    }
}
