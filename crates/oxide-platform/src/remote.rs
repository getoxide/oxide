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

/// Sends `SIGWINCH` to the foreground process group of `master`, when supported by the OS.
pub fn signal_master_winch(master: &dyn portable_pty::MasterPty) -> io::Result<()> {
    imp::signal_master_winch(master)
}
