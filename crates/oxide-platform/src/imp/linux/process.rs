//! Shared with the other Unix implementation.

pub use crate::posix::process::*;

use crate::bounded_lines::BoundedLines;
use crate::{ListeningPort, ProcessRow};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, Read as _};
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

/// The longest line of `/proc/net/tcp`; the kernel's are under 200 bytes.
const NET_LINE_CAP: usize = 512;
/// The most sockets and the most open files of one process read.
const MAX_SOCKETS: usize = 65_536;

/// Reads the listening sockets from `/proc/net/tcp` and `tcp6`, which name a socket by its inode,
/// and finds the user's processes that hold those inodes among their open files.
pub fn listening_ports() -> io::Result<Vec<ListeningPort>> {
    // SAFETY: `getuid` takes nothing, touches no memory and cannot fail.
    let user = unsafe { libc::getuid() };
    let mut sockets = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        // A kernel without IPv6 has no `tcp6`.
        let Ok(file) = File::open(table) else {
            continue;
        };
        sockets.extend(
            BoundedLines::new(BufReader::new(file), NET_LINE_CAP)
                .take(MAX_SOCKETS)
                .map_while(Result::ok)
                .filter_map(|line| parse_listener(&line, user)),
        );
    }
    if sockets.is_empty() {
        return Ok(Vec::new());
    }
    let inodes: HashSet<u64> = sockets.iter().map(|&(inode, _)| inode).collect();
    let mut ports = Vec::new();
    for entry in fs::read_dir("/proc")?.filter_map(Result::ok) {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        // Another user's folder of open files cannot be listed.
        let Ok(files) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for file in files.filter_map(Result::ok).take(MAX_SOCKETS) {
            let Some(inode) = fs::read_link(file.path())
                .ok()
                .and_then(|link| socket_inode(link.to_str()?))
                .filter(|inode| inodes.contains(inode))
            else {
                continue;
            };
            ports.extend(
                sockets
                    .iter()
                    .filter(|&&(socket, _)| socket == inode)
                    .map(|&(_, port)| ListeningPort { pid, port }),
            );
        }
    }
    Ok(ports)
}

/// `sl local_address rem_address st queues timers retrnsmt uid timeout inode ...`: the inode and
/// port of a socket of `user` in the listening state (`0A`).
fn parse_listener(line: &str, user: u32) -> Option<(u64, u16)> {
    let fields: Vec<&str> = line.split_ascii_whitespace().collect();
    if *fields.get(3)? != "0A" || fields.get(7)?.parse::<u32>().ok()? != user {
        return None;
    }
    let (_, port) = fields.get(1)?.rsplit_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    Some((fields.get(9)?.parse().ok()?, port))
}

/// The inode of a `socket:[1234]` link target.
fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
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
