//! Inheriting the login shell's `PATH` on Unix (macOS Dock/Finder and Linux desktop sessions).

use crate::diag;
use std::ffi::OsStr;
use std::path::Path;

const MARKER: &str = "__OXIDE_PATH__";

/// The app's own entries first, then the login shell's, then `~/.local/bin`, `~/.cargo/bin` (if
/// not already present), and `extra_fallbacks`. Empty entries and duplicates are dropped.
pub(crate) fn merge_path(
    current: &str,
    login: &str,
    home: Option<&Path>,
    extra_fallbacks: &[&str],
) -> String {
    let fallback = home
        .map(|home| home.join(".local/bin").to_string_lossy().into_owned())
        .into_iter()
        .chain(extra_fallbacks.iter().map(|dir| (*dir).to_string()));
    let mut merged: Vec<String> = Vec::new();
    for entry in current
        .split(':')
        .chain(login.split(':'))
        .map(str::to_string)
        .chain(fallback)
    {
        if !entry.is_empty() && !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    merged.join(":")
}

/// What the login shell printed between two markers, so a noisy rc file can't corrupt it.
pub(crate) fn parse_marked_path(output: &str) -> Option<&str> {
    let start = output.find(MARKER)? + MARKER.len();
    let len = output[start..].find(MARKER)?;
    Some(&output[start..start + len])
}

/// Merges the login shell's `PATH` into this process's.
pub(crate) fn inherit_login_shell_path(default_shell: &str, extra_fallbacks: &[&str]) {
    let current = std::env::var("PATH").unwrap_or_default();
    let login = login_shell_path(default_shell).unwrap_or_default();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let merged = merge_path(&current, &login, home.as_deref(), extra_fallbacks);
    // SAFETY: the contract (`crate::env`) is called first at startup, while the process is still
    // single-threaded, so no other thread reads the environment during the write.
    unsafe { std::env::set_var("PATH", merged) };
}

fn login_shell_path(default_shell: &str) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_shell.to_string());
    let is_fish = Path::new(&shell).file_name() == Some(OsStr::new("fish"));
    let script = if is_fish {
        format!("printf '{MARKER}%s{MARKER}' (string join : $PATH)")
    } else {
        format!("printf '{MARKER}%s{MARKER}' \"$PATH\"")
    };
    // `-i` too: many people set their PATH in `.zshrc` / `.bashrc`, not only in profile files.
    let mut child = crate::command::resolved_command(shell)
        .args(["-ilc", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        diag::best_effort("read_to_string", stdout.read_to_string(&mut out));
        out
    });

    // A slow or interactive rc file must not keep the app from opening.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                diag::best_effort("kill", child.kill());
                diag::best_effort("wait", child.wait());
                return None;
            }
        }
    }
    let output = reader.join().ok()?;
    parse_marked_path(&output).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_merge_path_deduplicates_and_appends_fallbacks() {
        let home = Path::new("/home/ada");
        let merged = merge_path(
            "/usr/bin:/bin",
            "/home/ada/.cargo/bin:/usr/bin",
            Some(home),
            &["/usr/local/bin", "/snap/bin"],
        );
        assert_eq!(
            merged,
            format!(
                "/usr/bin:/bin:/home/ada/.cargo/bin:{}:/usr/local/bin:/snap/bin",
                home.join(".local/bin").display()
            )
        );
    }

    #[test]
    fn posix_parse_marked_path_extracts_between_markers() {
        assert_eq!(
            parse_marked_path("noise\n__OXIDE_PATH__/a:/b__OXIDE_PATH__\ntrailer"),
            Some("/a:/b")
        );
        assert_eq!(parse_marked_path("__OXIDE_PATH__/a"), None);
    }
}
