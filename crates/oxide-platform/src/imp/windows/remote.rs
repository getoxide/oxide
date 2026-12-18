use std::io::{self, Read, Write};
use std::path::Path;

use crate::remote::PtyInspection;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "oxide-remote daemon is only supported on Linux and macOS",
    )
}

pub struct RemoteStream(());

impl RemoteStream {
    pub fn try_clone(&self) -> io::Result<Self> {
        Err(unsupported())
    }

    pub fn shutdown_both(&self) -> io::Result<()> {
        Err(unsupported())
    }
}

impl Read for RemoteStream {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(unsupported())
    }
}

impl Write for RemoteStream {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(unsupported())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(unsupported())
    }
}

pub struct RemoteListener(());

impl RemoteListener {
    pub fn accept(&self) -> io::Result<RemoteStream> {
        Err(unsupported())
    }
}

pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

pub fn bind_socket(_path: &Path) -> io::Result<RemoteListener> {
    Err(unsupported())
}

pub fn connect_socket(_path: &Path) -> io::Result<RemoteStream> {
    Err(unsupported())
}

pub fn spawn_detached_daemon(_exe: &Path, _socket_path: &Path) -> io::Result<()> {
    Err(unsupported())
}

pub fn signal_winch_pgid(_pgid: i32) -> io::Result<()> {
    Err(unsupported())
}

pub fn signal_master_winch(_master: &dyn portable_pty::MasterPty) -> io::Result<()> {
    Err(unsupported())
}

pub fn inspect_pty_session(
    _shell_pid: u32,
    _master: &dyn portable_pty::MasterPty,
) -> PtyInspection {
    PtyInspection::default()
}
