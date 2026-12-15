//! Shared with the other Unix implementation.

pub use crate::posix::process::*;

use crate::ProcessRow;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt as _;

/// The longest `stat` line read; the kernel's are a few hundred bytes.
const STAT_CAP: u64 = 4096;
/// The most processes read, far above what a desktop runs.
const MAX_PROCESSES: usize = 65_536;

/// Reads the user's processes from procfs, where a process's folder belongs to its user.
pub fn process_table() -> io::Result<Vec<ProcessRow>> {
    // SAFETY: `getuid` takes nothing, touches no memory and cannot fail.
    let user = unsafe { libc::getuid() };
    // SAFETY: `sysconf` takes a plain integer and touches no memory.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = u64::try_from(page).map_err(|_| io::Error::other("the page size is unknown"))?;
    Ok(fs::read_dir("/proc")?
        .filter_map(Result::ok)
        .filter(|entry| entry.metadata().is_ok_and(|meta| meta.uid() == user))
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let mut stat = Vec::new();
            File::open(entry.path().join("stat"))
                .ok()?
                .take(STAT_CAP)
                .read_to_end(&mut stat)
                .ok()?;
            parse_stat(pid, &String::from_utf8_lossy(&stat), page)
        })
        .take(MAX_PROCESSES)
        .collect())
}

/// `pid (comm) state ppid pgrp session ... rss ...`; `comm` may hold spaces and parentheses, so
/// the fields are counted from the last `)`.
fn parse_stat(pid: u32, stat: &str, page: u64) -> Option<ProcessRow> {
    let (head, tail) = stat.rsplit_once(')')?;
    let (_, name) = head.split_once('(')?;
    let fields: Vec<&str> = tail.split_ascii_whitespace().collect();
    let number = |index: usize| fields.get(index)?.parse::<u32>().ok();
    Some(ProcessRow {
        pid,
        parent: number(1)?,
        group: number(2),
        session: number(3),
        name: name.to_string(),
        memory: fields.get(21)?.parse::<u64>().ok()?.saturating_mul(page),
    })
}
