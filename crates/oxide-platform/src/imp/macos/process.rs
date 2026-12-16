//! Shared with the other Unix implementation.

pub use crate::posix::process::*;

use crate::bounded_lines::BoundedLines;
use crate::diag;
use crate::posix::signal::session_of;
use crate::posix::terminal::{PS_LINE_CAP, PS_MAX_LINES, program_name};
use crate::{ListeningPort, ProcessRow};
use std::io::{self, BufReader};
use std::process::Stdio;

/// Reads the user's processes through one bounded `ps`, which reports resident memory in KiB.
pub fn process_table() -> io::Result<Vec<ProcessRow>> {
    // SAFETY: `getuid` takes nothing, touches no memory and cannot fail.
    let user = unsafe { libc::getuid() };
    let mut command = crate::command::os_command("ps");
    command
        .args(["-U", &user.to_string(), "-o", "pid=,ppid=,pgid=,rss=,comm="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let own_reader = child.id();
    let rows: Vec<ProcessRow> = child.stdout.take().map_or_else(Vec::new, |stdout| {
        BoundedLines::new(BufReader::new(stdout), PS_LINE_CAP)
            .take(PS_MAX_LINES)
            .map_while(Result::ok)
            .filter_map(|line| parse_row(&line))
            .filter(|row| row.pid != own_reader)
            .collect()
    });
    // A table past the cap was not read to its end: stop `ps` instead of waiting on its pipe.
    diag::best_effort("ps kill", child.kill());
    diag::best_effort("ps wait", child.wait());
    if rows.is_empty() {
        return Err(io::Error::other("ps listed no process"));
    }
    Ok(rows)
}

/// Reads the user's listening TCP sockets through one bounded `lsof`, which prints a `p` line per
/// process followed by an `n` line per socket.
pub fn listening_ports() -> io::Result<Vec<ListeningPort>> {
    // SAFETY: `getuid` takes nothing, touches no memory and cannot fail.
    let user = unsafe { libc::getuid() };
    let mut command = crate::command::os_command("lsof");
    command
        // `-a` joins the user and the socket filters; `-n` and `-P` keep addresses and ports
        // as numbers, so nothing is looked up.
        .args(["-a", "-u", &user.to_string(), "-iTCP", "-sTCP:LISTEN"])
        .args(["-n", "-P", "-F", "pn"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let mut ports = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let mut pid = None;
        for line in BoundedLines::new(BufReader::new(stdout), PS_LINE_CAP)
            .take(PS_MAX_LINES)
            .map_while(Result::ok)
        {
            if let Some(value) = line.strip_prefix('p') {
                pid = value.parse().ok();
            } else if let Some(address) = line.strip_prefix('n')
                && let Some(pid) = pid
                && let Some(port) = address
                    .rsplit_once(':')
                    .and_then(|(_, port)| port.parse().ok())
            {
                ports.push(ListeningPort { pid, port });
            }
        }
    }
    // An answer past the cap was not read to its end: stop `lsof` instead of waiting on its pipe.
    // It exits with 1 when nothing listens, so its status says nothing.
    diag::best_effort("lsof kill", child.kill());
    diag::best_effort("lsof wait", child.wait());
    Ok(ports)
}

/// One line of `ps -o pid=,ppid=,pgid=,rss=,comm=`; the command may hold spaces.
fn parse_row(line: &str) -> Option<ProcessRow> {
    let mut rest = line.trim_start();
    let mut number = || -> Option<u32> {
        let (value, tail) = rest.split_once(char::is_whitespace)?;
        rest = tail.trim_start();
        value.parse().ok()
    };
    let (pid, parent, group, kib) = (number()?, number()?, number()?, number()?);
    Some(ProcessRow {
        pid,
        parent,
        // `ps` on macOS has no session column that names the session.
        session: i32::try_from(pid)
            .ok()
            .and_then(session_of)
            .and_then(|session| u32::try_from(session).ok()),
        group: Some(group),
        name: program_name(rest.trim_end()),
        memory: u64::from(kib) * 1024,
    })
}
