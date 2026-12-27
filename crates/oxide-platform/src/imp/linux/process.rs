//! Shared with the other Unix implementation.

pub use crate::posix::process::*;

use crate::bounded_lines::BoundedLines;
use crate::{ListeningPort, ProcessRow};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::io::AsRawFd as _;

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
    // The `stat` file of the process being read, cleared and refilled for the next one.
    let mut stat = Vec::new();
    let mut rows = Vec::new();
    for entry in fs::read_dir("/proc")?
        .filter_map(Result::ok)
        .take(MAX_PROCESSES)
    {
        // The name is read first, so the `/proc` folders that name no process are never statted.
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|text| text.parse::<u32>().ok())
        else {
            continue;
        };
        // A folder of another user's process holds none of this user's.
        if !entry.metadata().is_ok_and(|meta| meta.uid() == user) {
            continue;
        }
        stat.clear();
        let Ok(file) = File::open(entry.path().join("stat")) else {
            continue;
        };
        // A process that ends while its `stat` is read leaves a file that cannot be read.
        if file.take(STAT_CAP).read_to_end(&mut stat).is_err() {
            continue;
        }
        if let Some(row) = parse_stat(pid, &String::from_utf8_lossy(&stat), page) {
            rows.push(row);
        }
    }
    Ok(rows)
}

/// The longest line of `/proc/net/tcp`; the kernel's are under 200 bytes.
const NET_LINE_CAP: usize = 512;
/// The most sockets and the most open files of one process read.
const MAX_SOCKETS: usize = 65_536;
/// The longest name of an open file plus the NUL that ends it: the kernel caps a file name at
/// `NAME_MAX` bytes.
const NAME_CAP: usize = libc::NAME_MAX as usize + 1;
/// The longest link target of an open file: the kernel caps a path at `PATH_MAX` bytes, and a
/// `socket:[1234]` target is far shorter.
const LINK_CAP: usize = libc::PATH_MAX as usize;

/// Reads the listening sockets from `/proc/net/tcp` and `tcp6`, which name a socket by its inode,
/// and finds the user's processes that hold those inodes among their open files.
pub fn listening_ports() -> io::Result<Vec<ListeningPort>> {
    // SAFETY: `getuid` takes nothing, touches no memory and cannot fail.
    let user = unsafe { libc::getuid() };
    // The ports of one socket inode, so a process that holds it finds them without a scan.
    let mut sockets: HashMap<u64, Vec<u16>> = HashMap::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        // A kernel without IPv6 has no `tcp6`.
        let Ok(file) = File::open(table) else {
            continue;
        };
        for line in BoundedLines::new(BufReader::new(file), NET_LINE_CAP)
            .take(MAX_SOCKETS)
            .map_while(Result::ok)
            .filter_map(|line| parse_listener(&line, user))
        {
            sockets.entry(line.0).or_default().push(line.1);
        }
    }
    if sockets.is_empty() {
        return Ok(Vec::new());
    }
    // The name and the target of the link being read, held for every open file of every process.
    let mut path = [0u8; NAME_CAP];
    let mut target = [0u8; LINK_CAP];
    let mut ports = Vec::new();
    for entry in fs::read_dir("/proc")?.filter_map(Result::ok) {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|text| text.parse::<u32>().ok())
        else {
            continue;
        };
        // A folder of another user's process is left before its open files are opened.
        if !entry.metadata().is_ok_and(|meta| meta.uid() == user) {
            continue;
        }
        // Another user's folder of open files cannot be opened, and a process that ended has none.
        let folder = entry.path().join("fd");
        let Ok(open) = File::open(&folder) else {
            continue;
        };
        let Ok(files) = fs::read_dir(folder) else {
            continue;
        };
        // The descriptor the links are read through; std lists the folder from its path, so no open
        // file builds a path of its own.
        let dir = open.as_raw_fd();
        for file in files.filter_map(Result::ok).take(MAX_SOCKETS) {
            let Some(link) = link_target(dir, file.file_name().as_bytes(), &mut path, &mut target)
            else {
                continue;
            };
            let Some(inode) = socket_inode(link) else {
                continue;
            };
            // Every process that holds the socket reports it, once per address it listens on.
            if let Some(listening) = sockets.get(&inode) {
                ports.extend(listening.iter().map(|&port| ListeningPort { pid, port }));
            }
        }
    }
    Ok(ports)
}

/// The link target of the open file `name` of the directory `dir`, read into `target` and returned
/// as its bytes. `path` is the NUL-terminated copy of `name` that the call reads.
fn link_target<'a>(
    dir: libc::c_int,
    name: &[u8],
    path: &mut [u8],
    target: &'a mut [u8],
) -> Option<&'a [u8]> {
    // procfs names are file names of at most `NAME_MAX` bytes, which `path` holds with the NUL that
    // ends it; a longer name is not one this reads.
    if name.len() >= path.len() {
        return None;
    }
    path[..name.len()].copy_from_slice(name);
    path[name.len()] = 0;
    // SAFETY: `readlinkat` reads `path`, a NUL-terminated C string built from the entry name above
    // (a name from a directory listing holds no NUL of its own, and the copy writes exactly one
    // past its last byte), relative to `dir`, an open directory descriptor of this process. It
    // writes at most `target.len()` bytes into `target`, which is live and not aliased by the call,
    // and returns the number of bytes it wrote, so a negative result is an error and the bytes
    // before it are the target.
    let read = unsafe {
        libc::readlinkat(
            dir,
            path.as_ptr().cast::<libc::c_char>(),
            target.as_mut_ptr().cast::<libc::c_char>(),
            target.len(),
        )
    };
    usize::try_from(read).ok().map(|read| &target[..read])
}

/// `sl local_address rem_address st queues timers retrnsmt uid timeout inode ...`: the inode and
/// port of a socket of `user` in the listening state (`0A`).
fn parse_listener(line: &str, user: u32) -> Option<(u64, u16)> {
    // One pass from field 1, past the `sl` number: the port comes from field 1, the state from
    // field 3, the uid from field 7 and the inode from field 9, each `nth` skipping the fields
    // between the ones read so far.
    let mut fields = line.split_ascii_whitespace().skip(1);
    let local = fields.next()?;
    if fields.nth(1)? != "0A" || fields.nth(3)?.parse::<u32>().ok()? != user {
        return None;
    }
    let (_, port) = local.rsplit_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    Some((fields.nth(1)?.parse().ok()?, port))
}

/// The inode of a `socket:[1234]` link target.
fn socket_inode(link: &[u8]) -> Option<u64> {
    let digits = link.strip_prefix(b"socket:[")?.strip_suffix(b"]")?;
    // The digits are ASCII, so the target is a `str` when it holds no other byte.
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// `pid (comm) state ppid pgrp session ... rss ...`; `comm` may hold spaces and parentheses, so
/// the fields are counted from the last `)`.
fn parse_stat(pid: u32, stat: &str, page: u64) -> Option<ProcessRow> {
    let (head, tail) = stat.rsplit_once(')')?;
    let (_, name) = head.split_once('(')?;
    // One pass over `state ppid pgrp session ... rss ...`: the state is skipped and the three ids
    // follow in order, then `rss`, which is field 21 of the tail, four fields further on.
    let mut fields = tail.split_ascii_whitespace().skip(1);
    let parent = fields.next();
    let group = fields.next();
    let session = fields.next();
    let memory = fields.nth(17)?.parse::<u64>().ok()?;
    Some(ProcessRow {
        pid,
        parent: parent?.parse().ok()?,
        group: group.and_then(|field| field.parse().ok()),
        session: session.and_then(|field| field.parse().ok()),
        name: name.to_string(),
        memory: memory.saturating_mul(page),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `sl local_address rem_address st queues timers retrnsmt uid timeout inode ...`, with the
    /// port `1F90` (8080), the uid `1000` and the inode `4567`.
    const LISTENER: &str = "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 \
                            00000000   1000        0 4567 1 0000000000000000 100 0 0 10 0";

    #[test]
    fn a_listening_socket_line_names_its_inode_and_port() {
        assert_eq!(parse_listener(LISTENER, 1000), Some((4567, 8080)));
        // A socket of another user, and one that is not listening.
        assert_eq!(parse_listener(LISTENER, 1001), None);
        assert_eq!(
            parse_listener(&LISTENER.replace(" 0A ", " 06 "), 1000),
            None
        );
    }

    #[test]
    fn a_socket_link_target_names_its_inode() {
        assert_eq!(socket_inode(b"socket:[4567]"), Some(4567));
        let links: [&[u8]; 4] = [b"/dev/null", b"socket:[12", b"socket:[abc]", b""];
        for link in links {
            assert_eq!(socket_inode(link), None, "{link:?}");
        }
    }

    #[test]
    fn a_stat_line_names_the_process_and_its_memory() {
        // `comm` holds spaces and parentheses; field 21 of the tail is 333 pages.
        let stat = "4242 (my proc (x)) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 333";
        let row = parse_stat(4242, stat, 4096).expect("the row is parsed");
        assert_eq!(row.pid, 4242);
        assert_eq!(row.parent, 1);
        assert_eq!(row.group, Some(2));
        assert_eq!(row.session, Some(3));
        assert_eq!(row.name, "my proc (x)");
        assert_eq!(row.memory, 333 * 4096);
        // A tail too short for the memory field names no process.
        assert_eq!(parse_stat(4242, "4242 (my proc) S 1 2 3", 4096), None);
    }

    #[test]
    fn a_link_is_read_from_the_directory_descriptor() {
        let dir = tempfile::tempdir().expect("the temp dir");
        std::os::unix::fs::symlink("socket:[4567]", dir.path().join("3")).expect("the symlink");
        let open = File::open(dir.path()).expect("the directory opens");
        let mut path = [0u8; NAME_CAP];
        let mut target = [0u8; LINK_CAP];
        let link = link_target(open.as_raw_fd(), b"3", &mut path, &mut target)
            .expect("the target is read");
        assert_eq!(socket_inode(link), Some(4567));
        // A name the directory holds has no target.
        assert!(link_target(open.as_raw_fd(), b"none", &mut path, &mut target).is_none());
        // A name too long for the buffer is not read.
        assert!(link_target(open.as_raw_fd(), &[b'x'; NAME_CAP], &mut path, &mut target).is_none());
    }
}
