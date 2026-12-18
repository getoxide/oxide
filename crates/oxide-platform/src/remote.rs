//! OS primitives for the `oxide-remote` persistent PTY daemon (Unix domain sockets, private
//! `0700` directories, detached daemon spawn, and `SIGWINCH` delivery).
//!
//! `oxide-remote` targets Linux and macOS remote hosts; on Windows these operations return
//! [`io::ErrorKind::Unsupported`].

use std::io::{self, Read, Write};
use std::path::Path;

use crate::imp::remote as imp;

/// Bidirectional stream connected to an `oxide-remote` daemon socket.
pub struct RemoteStream(imp::RemoteStream);

impl RemoteStream {
    /// Clones the underlying socket handle so one thread can read while another writes.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    /// Shuts down both read and write halves of the stream.
    pub fn shutdown_both(&self) -> io::Result<()> {
        self.0.shutdown_both()
    }
}

impl Read for RemoteStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for RemoteStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Listening socket for incoming `oxide-remote` client connections.
pub struct RemoteListener(imp::RemoteListener);

impl RemoteListener {
    /// Accepts the next incoming client connection.
    pub fn accept(&self) -> io::Result<RemoteStream> {
        self.0.accept().map(RemoteStream)
    }
}

/// Creates `path` (and missing parents) and enforces `0700` owner-only permissions on Unix.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    imp::ensure_private_dir(path)
}

/// Binds a private Unix domain socket at `path` (owner-only `0600` on Unix).
pub fn bind_socket(path: &Path) -> io::Result<RemoteListener> {
    imp::bind_socket(path).map(RemoteListener)
}

/// Connects to an `oxide-remote` Unix domain socket at `path`.
pub fn connect_socket(path: &Path) -> io::Result<RemoteStream> {
    imp::connect_socket(path).map(RemoteStream)
}

/// Spawns `exe daemon --socket <socket_path>` detached from the caller's session and stdio.
pub fn spawn_detached_daemon(exe: &Path, socket_path: &Path) -> io::Result<()> {
    imp::spawn_detached_daemon(exe, socket_path)
}

/// Sends `SIGWINCH` to the foreground process group `pgid` so full-screen programs redraw cleanly.
pub fn signal_winch_pgid(pgid: i32) -> io::Result<()> {
    imp::signal_winch_pgid(pgid)
}

/// Snapshot of a PTY session's live working directory and foreground process names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PtyInspection {
    pub cwd: Option<String>,
    pub foreground_programs: Vec<String>,
}

/// Inspects the live working directory and foreground process tree of a PTY session led by
/// `shell_pid` (with `master` PTY handle for foreground process-group lookup).
pub fn inspect_pty_session(shell_pid: u32, master: &dyn portable_pty::MasterPty) -> PtyInspection {
    imp::inspect_pty_session(shell_pid, master)
}

/// Parses `/proc/<pid>/stat` into `(pid, pgrp)`, handling process names with spaces or `)`.
pub fn parse_linux_proc_stat(stat: &str) -> Option<(u32, i32)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let pid = stat[..open].trim().parse::<u32>().ok()?;
    let after = stat.get(close + 1..)?.trim_start();
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    let pgrp = fields.next()?.parse::<i32>().ok()?;
    Some((pid, pgrp))
}

/// Extracts program/script basenames from a NUL-separated `/proc/<pid>/cmdline` buffer (or
/// whitespace-separated `ps -o args=` line).
pub fn extract_cmdline_program_names<'a, I>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut out = Vec::new();
    let mut iter = args.into_iter().filter(|s| !s.is_empty());
    let Some(argv0) = iter.next() else {
        return out;
    };
    let base0 = argv0.rsplit('/').next().unwrap_or(argv0);
    let base0 = base0.strip_prefix('-').unwrap_or(base0);
    if !base0.is_empty() {
        out.push(base0.to_owned());
    }
    // If argv0 is a script/runtime wrapper (node, python, sh, env, etc.), also inspect subsequent
    // non-flag arguments so wrapped agent CLIs (`node .../claude`, `python .../antigravity`) are
    // recognized immediately.
    let lower0 = base0.to_ascii_lowercase();
    let is_wrapper = matches!(
        lower0.as_str(),
        "env"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "node"
            | "nodejs"
            | "bun"
            | "deno"
            | "npx"
            | "ruby"
    ) || lower0.starts_with("python");
    if is_wrapper {
        for arg in iter.take(4) {
            if arg.starts_with('-') || arg.contains('=') {
                continue;
            }
            let base = arg.rsplit('/').next().unwrap_or(arg);
            if !base.is_empty() {
                let owned = base.to_owned();
                if !out.contains(&owned) {
                    out.push(owned);
                }
            }
        }
    }
    out
}

/// Parses `lsof -a -d cwd -p <pid> -Fn` stdout into the working directory path.
pub fn parse_macos_lsof_cwd(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|line| line.strip_prefix('n'))
        .map(str::trim)
        .filter(|path| path.starts_with('/'))
        .map(ToOwned::to_owned)
}

/// Parses `ps -A -o pid=,pgid=,args=` stdout into foreground program names for `fg_pgid`.
pub fn parse_macos_ps_foreground(output: &str, shell_pid: u32, fg_pgid: i32) -> Vec<String> {
    if fg_pgid <= 1 || fg_pgid == shell_pid as i32 {
        return Vec::new();
    }
    let mut programs = Vec::new();
    for line in output.lines().take(65_536) {
        let mut rest = line.trim_start();
        let mut next_field = || -> Option<&str> {
            let split = rest.find(char::is_whitespace)?;
            let field = &rest[..split];
            rest = rest[split..].trim_start();
            Some(field)
        };
        let Some(pid) = next_field().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(pgid) = next_field().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if pid == shell_pid || pgid != fg_pgid {
            continue;
        }
        for name in extract_cmdline_program_names(rest.split_whitespace()) {
            if !programs.contains(&name) {
                programs.push(name);
            }
        }
    }
    programs
}

/// Sends `SIGWINCH` to the foreground process group of `master`, when supported by the OS.
pub fn signal_master_winch(master: &dyn portable_pty::MasterPty) -> io::Result<()> {
    imp::signal_master_winch(master)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_with_spaces_and_parens_in_comm() {
        let stat = "12345 (Web Content (1)) S 100 12345 100 0 -1 4194304";
        assert_eq!(parse_linux_proc_stat(stat), Some((12345, 12345)));
    }

    #[test]
    fn extracts_wrapped_agent_cli_names_from_cmdline() {
        let names = extract_cmdline_program_names(["/usr/bin/node", "/opt/bin/claude", "--chat"]);
        assert_eq!(names, vec!["node", "claude"]);

        let py = extract_cmdline_program_names(["python3", "-m", "/usr/local/bin/antigravity"]);
        assert_eq!(py, vec!["python3", "antigravity"]);
    }

    #[test]
    fn parses_macos_lsof_cwd_and_ps_foreground() {
        let lsof = "p100\nfcwd\nn/Users/alice/repo\n";
        assert_eq!(
            parse_macos_lsof_cwd(lsof).as_deref(),
            Some("/Users/alice/repo")
        );

        let ps = "  100   100 -zsh\n  205   205 /usr/local/bin/node /Users/alice/.npm/bin/codex --help\n";
        assert_eq!(
            parse_macos_ps_foreground(ps, 100, 205),
            vec!["node".to_owned(), "codex".to_owned()]
        );
    }
}
