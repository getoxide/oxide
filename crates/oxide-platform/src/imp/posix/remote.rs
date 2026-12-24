use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

pub struct RemoteStream(UnixStream);

impl RemoteStream {
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub fn shutdown_both(&self) -> io::Result<()> {
        self.0.shutdown(Shutdown::Both)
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

pub struct RemoteListener(UnixListener);

impl RemoteListener {
    pub fn accept(&self) -> io::Result<RemoteStream> {
        let (stream, _) = self.0.accept()?;
        Ok(RemoteStream(stream))
    }
}

/// Creates `path` (and missing parents) and lets only its owner in (`0700`).
fn ensure_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

pub fn bind_socket(path: &Path) -> io::Result<RemoteListener> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    if path.exists() {
        // Remove stale socket if no live daemon is listening.
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "oxide-remote daemon already listening on socket",
            ));
        }
        crate::diag::best_effort(
            "remove stale oxide-remote socket",
            std::fs::remove_file(path),
        );
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(RemoteListener(listener))
}

pub fn connect_socket(path: &Path) -> io::Result<RemoteStream> {
    UnixStream::connect(path).map(RemoteStream)
}

#[allow(
    clippy::disallowed_methods,
    reason = "spawns the oxide-remote daemon binary itself from its explicit path (ADR-0016)"
)]
pub fn spawn_detached_daemon(exe: &Path, socket_path: &Path) -> io::Result<()> {
    let mut cmd = Command::new(exe);
    cmd.arg("daemon")
        .arg("--socket")
        .arg(socket_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid()` is async-signal-safe and detaches the child daemon from the SSH
    // session's controlling terminal and process group before `exec`.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let _child = cmd.spawn()?;
    Ok(())
}

fn signal_winch_pgid(pgid: i32) -> io::Result<()> {
    if pgid <= 0 {
        return Ok(());
    }
    // SAFETY: `kill(-pgid, SIGWINCH)` sends SIGWINCH to a valid positive process group id.
    let rc = unsafe { libc::kill(-pgid, libc::SIGWINCH) };
    if rc == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn signal_master_winch(master: &dyn portable_pty::MasterPty) -> io::Result<()> {
    if let Some(pgid) = master.process_group_leader() {
        signal_winch_pgid(pgid)?;
    }
    Ok(())
}
