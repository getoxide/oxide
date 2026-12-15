//! Shared with the other Unix implementation.

pub use crate::posix::process::*;

use crate::ProcessRow;
use crate::bounded_lines::BoundedLines;
use crate::diag;
use crate::posix::signal::session_of;
use crate::posix::terminal::{PS_LINE_CAP, PS_MAX_LINES, program_name};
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
