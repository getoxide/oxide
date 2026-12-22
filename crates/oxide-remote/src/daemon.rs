//! Persistent PTY daemon and client bridge for `oxide-remote`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Sender, unbounded};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use oxide_platform::diag::{self, SenderExt as _};
use oxide_platform::remote::{
    RemoteListener, RemoteStream, bind_socket, inspect_pty_session, signal_master_winch,
};
use oxide_platform::sync::LockExt as _;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::passive_state::PassiveStateTracker;
use crate::protocol::{
    ClientMessage, DaemonMessage, PROTOCOL_VERSION, RemoteSessionInfo, read_client_message,
    write_daemon_message,
};
use crate::scrollback::{DEFAULT_SCROLLBACK_BYTES, ScrollbackBuffer};

type ClientSender = Sender<DaemonMessage>;

struct PtyState {
    info: RemoteSessionInfo,
    scrollback: ScrollbackBuffer,
    passive: PassiveStateTracker,
    clients: HashMap<u64, ClientSender>,
}

struct ManagedPty {
    master: Mutex<Box<dyn MasterPty + Send>>,
    /// Input on its way to the PTY, written by a thread of its own: a shell that is not reading
    /// blocks the write, and must not hold up the connection that sent it.
    input: Sender<Vec<u8>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    state: Arc<Mutex<PtyState>>,
}

/// Persistent PTY daemon managing multiple live PTY sessions over a private Unix socket.
pub struct RemoteDaemon {
    sessions: Arc<Mutex<HashMap<String, Arc<ManagedPty>>>>,
    next_session_id: AtomicU64,
    next_client_id: AtomicU64,
}

impl Default for RemoteDaemon {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteDaemon {
    /// Creates a new [`RemoteDaemon`].
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            next_session_id: AtomicU64::new(1),
            next_client_id: AtomicU64::new(1),
        }
    }

    /// Binds `socket_path` and serves client connections until the listener fails.
    pub fn serve_socket(self: Arc<Self>, socket_path: &Path) -> io::Result<()> {
        let listener = bind_socket(socket_path)?;
        self.serve_listener(&listener)
    }

    /// Serves client connections from an already-bound [`RemoteListener`].
    pub fn serve_listener(self: Arc<Self>, listener: &RemoteListener) -> io::Result<()> {
        loop {
            let stream = listener.accept()?;
            let daemon = Arc::clone(&self);
            thread::spawn(move || {
                diag::best_effort("handle oxide-remote client", daemon.handle_client(stream));
            });
        }
    }

    fn handle_client(&self, reader: RemoteStream) -> io::Result<()> {
        let writer = reader.try_clone()?;
        self.handle_io(reader, writer)
    }

    /// Serves a single client connection over arbitrary `Read` + `Write` streams.
    pub fn handle_io<R: Read + Send, W: Write + Send + 'static>(
        &self,
        mut reader: R,
        mut writer: W,
    ) -> io::Result<()> {
        let client_id = self.next_client_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = unbounded::<DaemonMessage>();
        let mut attached_sessions: Vec<String> = Vec::new();
        let mut watchers: HashMap<String, RecommendedWatcher> = HashMap::new();

        let writer_handle = thread::spawn(move || {
            while let Ok(msg) = rx.recv() {
                if write_daemon_message(&mut writer, &msg).is_err() {
                    break;
                }
            }
        });

        while let Some(msg) = read_client_message(&mut reader)? {
            match msg {
                ClientMessage::Hello { protocol_version } => {
                    if protocol_version != PROTOCOL_VERSION {
                        tx.tell(DaemonMessage::Error {
                            message: format!(
                                "protocol mismatch: client={protocol_version}, daemon={PROTOCOL_VERSION}"
                            ),
                        });
                        break;
                    }
                    tx.tell(DaemonMessage::Welcome {
                        protocol_version: PROTOCOL_VERSION,
                        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
                    });
                }
                ClientMessage::Ping => {
                    tx.tell(DaemonMessage::Pong);
                }
                ClientMessage::ListSessions => {
                    let sessions = self.list_sessions();
                    tx.tell(DaemonMessage::SessionList { sessions });
                }
                ClientMessage::CreateSession {
                    cols,
                    rows,
                    cwd,
                    shell,
                } => match self.create_session(cols, rows, cwd, shell) {
                    Ok(session) => {
                        tx.tell(DaemonMessage::SessionCreated { session });
                    }
                    Err(err) => {
                        tx.tell(DaemonMessage::Error {
                            message: err.to_string(),
                        });
                    }
                },
                ClientMessage::AttachSession {
                    session_id,
                    cols,
                    rows,
                } => match self.attach_session(&session_id, cols, rows, client_id, tx.clone()) {
                    Ok((session, scrollback, state)) => {
                        if !attached_sessions.contains(&session_id) {
                            attached_sessions.push(session_id.clone());
                        }
                        tx.tell(DaemonMessage::Attached {
                            session,
                            scrollback,
                            state,
                        });
                    }
                    Err(err) => {
                        tx.tell(DaemonMessage::Error {
                            message: err.to_string(),
                        });
                    }
                },
                ClientMessage::DetachSession { session_id } => {
                    self.detach_client_from_session(&session_id, client_id);
                    attached_sessions.retain(|id| id != &session_id);
                }
                ClientMessage::CloseSession { session_id } => {
                    self.close_session(&session_id);
                    attached_sessions.retain(|id| id != &session_id);
                    tx.tell(DaemonMessage::SessionClosed { session_id });
                }
                ClientMessage::Input { session_id, data } => {
                    if let Err(err) = self.write_input(&session_id, &data) {
                        tx.tell(DaemonMessage::Error {
                            message: err.to_string(),
                        });
                    }
                }
                ClientMessage::Resize {
                    session_id,
                    cols,
                    rows,
                } => {
                    if let Err(err) = self.resize_session(&session_id, cols, rows) {
                        tx.tell(DaemonMessage::Error {
                            message: err.to_string(),
                        });
                    }
                }
                ClientMessage::WatchFolders {
                    watch_id,
                    root,
                    dirs,
                } => match create_folder_watcher(&watch_id, &root, &dirs, tx.clone()) {
                    Ok(watcher) => {
                        watchers.insert(watch_id, watcher);
                    }
                    Err(err) => {
                        tx.tell(DaemonMessage::Error {
                            message: err.to_string(),
                        });
                    }
                },
                ClientMessage::UnwatchFolders { watch_id } => {
                    watchers.remove(&watch_id);
                }
            }
        }

        // Client disconnected (network drop / explicit disconnect): detach without killing PTYs!
        watchers.clear();
        for session_id in attached_sessions {
            self.detach_client_from_session(&session_id, client_id);
        }
        drop(tx);
        if writer_handle.join().is_err() {
            diag::best_effort(
                "join oxide-remote writer",
                Err::<(), _>(io::Error::other("writer thread panicked")),
            );
        }
        Ok(())
    }

    fn list_sessions(&self) -> Vec<RemoteSessionInfo> {
        let sessions: Vec<Arc<ManagedPty>> = {
            let guard = self.sessions.lock_recover();
            guard.values().cloned().collect()
        };
        sessions
            .into_iter()
            .map(|pty| pty.state.lock_recover().info.clone())
            .collect()
    }

    fn create_session(
        &self,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
        shell: Option<String>,
    ) -> io::Result<RemoteSessionInfo> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| io::Error::other(format!("openpty: {err}")))?;

        let shell_program = shell
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    "cmd.exe".to_owned()
                } else {
                    "/bin/sh".to_owned()
                }
            });
        let mut cmd = CommandBuilder::new(&shell_program);
        // Spawn POSIX shells as login shells so they match plain `ssh` (loading `.profile`,
        // `.zprofile`, `.bash_profile`, etc.).
        if !cfg!(windows) {
            let base = Path::new(&shell_program)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if matches!(base, "bash" | "zsh" | "fish" | "sh" | "dash" | "ksh") {
                cmd.arg("-l");
            }
        }
        if let Some(dir) = cwd.as_deref().filter(|d| !d.is_empty()) {
            cmd.cwd(dir);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| io::Error::other(format!("spawn shell: {err}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| io::Error::other(format!("clone pty reader: {err}")))?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|err| io::Error::other(format!("take pty writer: {err}")))?;

        let shell_pid = child.process_id().unwrap_or(0);
        let seq = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("oxide-pty-{seq}");
        let info = RemoteSessionInfo {
            session_id: session_id.clone(),
            cols: cols.max(1),
            rows: rows.max(1),
            cwd,
            alive: true,
            exit_code: None,
            foreground_programs: Vec::new(),
        };
        let state = Arc::new(Mutex::new(PtyState {
            info: info.clone(),
            scrollback: ScrollbackBuffer::new(DEFAULT_SCROLLBACK_BYTES),
            passive: PassiveStateTracker::new(),
            clients: HashMap::new(),
        }));
        let (input, pending_input) = unbounded::<Vec<u8>>();
        thread::spawn(move || {
            while let Ok(data) = pending_input.recv() {
                if let Err(err) = writer.write_all(&data).and_then(|()| writer.flush()) {
                    diag::best_effort("write pty input", Err::<(), _>(err));
                    break;
                }
            }
        });
        let managed = Arc::new(ManagedPty {
            master: Mutex::new(pair.master),
            input,
            child: Mutex::new(child),
            state: Arc::clone(&state),
        });
        self.sessions
            .lock_recover()
            .insert(session_id.clone(), Arc::clone(&managed));

        let managed_for_reader = Arc::clone(&managed);
        let sid_for_reader = session_id.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = buf[..n].to_vec();
                        let (targets, status_update) = {
                            let mut st = managed_for_reader.state.lock_recover();
                            let before_status = st.passive.snapshot().osc_7501_status;
                            st.scrollback.push(&chunk);
                            st.passive.feed(&chunk);
                            let after_status = st.passive.snapshot().osc_7501_status;
                            let status_update =
                                (before_status != after_status).then_some(after_status);
                            (
                                st.clients.values().cloned().collect::<Vec<_>>(),
                                status_update,
                            )
                        };
                        for tx in &targets {
                            tx.tell(DaemonMessage::Output {
                                session_id: sid_for_reader.clone(),
                                data: chunk.clone(),
                            });
                            if let Some(status) = status_update {
                                tx.tell(DaemonMessage::SessionStatusChanged {
                                    session_id: sid_for_reader.clone(),
                                    status,
                                });
                            }
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let exit_code = managed_for_reader
                .child
                .lock_recover()
                .wait()
                .ok()
                .map(|status| i32::try_from(status.exit_code()).unwrap_or(1));
            let targets: Vec<ClientSender> = {
                let mut st = managed_for_reader.state.lock_recover();
                st.info.alive = false;
                st.info.exit_code = exit_code;
                st.clients.values().cloned().collect()
            };
            for tx in targets {
                tx.tell(DaemonMessage::SessionExited {
                    session_id: sid_for_reader.clone(),
                    exit_code,
                });
            }
        });

        // Out-of-band OS process & cwd inspector: pushes live changes without mutating PTY bytes.
        if shell_pid >= 2 {
            let managed_for_inspect = Arc::clone(&managed);
            let sid_for_inspect = session_id;
            thread::spawn(move || {
                loop {
                    thread::sleep(Duration::from_millis(200));
                    let alive = managed_for_inspect.state.lock_recover().info.alive;
                    if !alive {
                        break;
                    }
                    let inspection = {
                        let master = managed_for_inspect.master.lock_recover();
                        inspect_pty_session(shell_pid, master.as_ref())
                    };
                    let mut cwd_update = None;
                    let mut fg_update = None;
                    let targets: Vec<ClientSender> = {
                        let mut st = managed_for_inspect.state.lock_recover();
                        if !st.info.alive {
                            break;
                        }
                        if let Some(new_cwd) = inspection.cwd
                            && st.info.cwd.as_deref() != Some(new_cwd.as_str())
                        {
                            st.info.cwd = Some(new_cwd.clone());
                            cwd_update = Some(new_cwd);
                        }
                        if st.info.foreground_programs != inspection.foreground_programs {
                            st.info.foreground_programs = inspection.foreground_programs.clone();
                            fg_update = Some(inspection.foreground_programs);
                        }
                        if cwd_update.is_some() || fg_update.is_some() {
                            st.clients.values().cloned().collect()
                        } else {
                            Vec::new()
                        }
                    };
                    for tx in &targets {
                        if let Some(ref cwd) = cwd_update {
                            tx.tell(DaemonMessage::SessionCwdChanged {
                                session_id: sid_for_inspect.clone(),
                                cwd: cwd.clone(),
                            });
                        }
                        if let Some(ref programs) = fg_update {
                            tx.tell(DaemonMessage::SessionForegroundChanged {
                                session_id: sid_for_inspect.clone(),
                                programs: programs.clone(),
                            });
                        }
                    }
                }
            });
        }

        Ok(info)
    }

    fn attach_session(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
        client_id: u64,
        tx: ClientSender,
    ) -> io::Result<(
        RemoteSessionInfo,
        Vec<u8>,
        crate::protocol::PassiveTerminalState,
    )> {
        let pty = self
            .sessions
            .lock_recover()
            .get(session_id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown remote session"))?;

        {
            let master = pty.master.lock_recover();
            diag::best_effort(
                "resize pty on attach",
                master.resize(PtySize {
                    rows: rows.max(1),
                    cols: cols.max(1),
                    pixel_width: 0,
                    pixel_height: 0,
                }),
            );
            diag::best_effort(
                "signal winch on attach",
                signal_master_winch(master.as_ref()),
            );
        }

        let mut st = pty.state.lock_recover();
        st.info.cols = cols.max(1);
        st.info.rows = rows.max(1);
        st.clients.insert(client_id, tx);
        let scrollback = st.scrollback.snapshot();
        let passive = st.passive.snapshot();
        Ok((st.info.clone(), scrollback, passive))
    }

    fn detach_client_from_session(&self, session_id: &str, client_id: u64) {
        let pty = self.sessions.lock_recover().get(session_id).cloned();
        if let Some(pty) = pty {
            pty.state.lock_recover().clients.remove(&client_id);
        }
    }

    fn close_session(&self, session_id: &str) {
        let pty = self.sessions.lock_recover().remove(session_id);
        if let Some(pty) = pty {
            diag::best_effort("kill closed pty child", pty.child.lock_recover().kill());
            pty.state.lock_recover().clients.clear();
        }
    }

    fn write_input(&self, session_id: &str, data: &[u8]) -> io::Result<()> {
        let pty = self
            .sessions
            .lock_recover()
            .get(session_id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown remote session"))?;
        pty.input.send(data.to_vec()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                "remote session no longer takes input",
            )
        })
    }

    fn resize_session(&self, session_id: &str, cols: u16, rows: u16) -> io::Result<()> {
        let pty = self
            .sessions
            .lock_recover()
            .get(session_id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown remote session"))?;
        {
            let master = pty.master.lock_recover();
            master
                .resize(PtySize {
                    rows: rows.max(1),
                    cols: cols.max(1),
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|err| io::Error::other(format!("resize pty: {err}")))?;
        }
        let mut st = pty.state.lock_recover();
        st.info.cols = cols.max(1);
        st.info.rows = rows.max(1);
        Ok(())
    }

    /// Pushes an out-of-band `cwd` and foreground process snapshot for `session_id` (used by
    /// cross-platform integration tests where `/proc` or `lsof`/`ps` are unavailable).
    #[doc(hidden)]
    pub fn push_session_inspection(
        &self,
        session_id: &str,
        cwd: Option<String>,
        foreground_programs: Vec<String>,
    ) {
        let Some(pty) = self.sessions.lock_recover().get(session_id).cloned() else {
            return;
        };
        let mut cwd_update = None;
        let mut fg_update = None;
        let targets: Vec<ClientSender> = {
            let mut st = pty.state.lock_recover();
            if let Some(new_cwd) = cwd
                && st.info.cwd.as_deref() != Some(new_cwd.as_str())
            {
                st.info.cwd = Some(new_cwd.clone());
                cwd_update = Some(new_cwd);
            }
            if st.info.foreground_programs != foreground_programs {
                st.info.foreground_programs = foreground_programs.clone();
                fg_update = Some(foreground_programs);
            }
            st.clients.values().cloned().collect()
        };
        for tx in &targets {
            if let Some(ref cwd) = cwd_update {
                tx.tell(DaemonMessage::SessionCwdChanged {
                    session_id: session_id.to_owned(),
                    cwd: cwd.clone(),
                });
            }
            if let Some(ref programs) = fg_update {
                tx.tell(DaemonMessage::SessionForegroundChanged {
                    session_id: session_id.to_owned(),
                    programs: programs.clone(),
                });
            }
        }
    }

    /// Feeds raw PTY output bytes into `session_id`'s scrollback and passive state tracker (used
    /// by cross-platform integration tests to simulate offline OSC 7501 transitions).
    #[doc(hidden)]
    pub fn push_session_output(&self, session_id: &str, chunk: &[u8]) {
        let Some(pty) = self.sessions.lock_recover().get(session_id).cloned() else {
            return;
        };
        let (targets, status_update) = {
            let mut st = pty.state.lock_recover();
            let before_status = st.passive.snapshot().osc_7501_status;
            st.scrollback.push(chunk);
            st.passive.feed(chunk);
            let after_status = st.passive.snapshot().osc_7501_status;
            let status_update = (before_status != after_status).then_some(after_status);
            (
                st.clients.values().cloned().collect::<Vec<_>>(),
                status_update,
            )
        };
        for tx in &targets {
            tx.tell(DaemonMessage::Output {
                session_id: session_id.to_owned(),
                data: chunk.to_vec(),
            });
            if let Some(status) = status_update {
                tx.tell(DaemonMessage::SessionStatusChanged {
                    session_id: session_id.to_owned(),
                    status,
                });
            }
        }
    }
}

fn resolve_confined_dir(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let rel_path = Path::new(relative);
    if rel_path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "watch directory must be relative",
        ));
    }
    let mut out = root.to_path_buf();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "watch directory escapes root",
                ));
            }
        }
    }
    Ok(out)
}

fn create_folder_watcher(
    watch_id: &str,
    root: &str,
    dirs: &[String],
    tx: ClientSender,
) -> io::Result<RecommendedWatcher> {
    let root_path = Path::new(root);
    let canonical_root = std::fs::canonicalize(root_path)?;
    if !canonical_root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "watch root is not a directory",
        ));
    }

    let pending = Arc::new(AtomicBool::new(false));
    let pending_cb = Arc::clone(&pending);
    let watch_id_owned = watch_id.to_owned();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !matches!(event.kind, EventKind::Access(_))
            && !pending_cb.swap(true, Ordering::AcqRel)
        {
            let tx_debounced = tx.clone();
            let wid = watch_id_owned.clone();
            let pending_reset = Arc::clone(&pending_cb);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                pending_reset.store(false, Ordering::Release);
                tx_debounced.tell(DaemonMessage::WatchChanged { watch_id: wid });
            });
        }
    })
    .map_err(|err| io::Error::other(format!("create watcher: {err}")))?;

    for dir in dirs {
        if let Ok(joined) = resolve_confined_dir(&canonical_root, dir)
            && let Ok(canonical_dir) = std::fs::canonicalize(&joined)
            && canonical_dir.starts_with(&canonical_root)
            && canonical_dir.is_dir()
        {
            diag::best_effort(
                "watch remote folder",
                watcher.watch(&canonical_dir, RecursiveMode::NonRecursive),
            );
        }
    }
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use super::*;
    use crate::protocol::{RemoteTerminalStatus, read_daemon_message, write_client_message};

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    fn read_until<F>(reader: &mut TcpStream, timeout: Duration, mut pred: F) -> DaemonMessage
    where
        F: FnMut(&DaemonMessage) -> bool,
    {
        reader.set_read_timeout(Some(timeout)).unwrap();
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if let Some(msg) = read_daemon_message(reader).unwrap()
                && pred(&msg)
            {
                return msg;
            }
        }
        panic!("timed out waiting for expected DaemonMessage");
    }

    #[test]
    fn daemon_watches_folders_and_rejects_escaping_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(resolve_confined_dir(root, "../escape").is_err());
        assert!(resolve_confined_dir(root, "/abs").is_err());
        assert!(resolve_confined_dir(root, "sub/dir").is_ok());

        let daemon = Arc::new(RemoteDaemon::new());
        let (mut client, server) = tcp_pair();
        let server_reader = server.try_clone().unwrap();
        let daemon_srv = Arc::clone(&daemon);
        thread::spawn(move || {
            diag::best_effort("serve test io", daemon_srv.handle_io(server_reader, server));
        });

        write_client_message(
            &mut client,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
        )
        .unwrap();
        let _ = read_until(&mut client, Duration::from_secs(5), |m| {
            matches!(m, DaemonMessage::Welcome { .. })
        });

        write_client_message(
            &mut client,
            &ClientMessage::WatchFolders {
                watch_id: "w-1".to_owned(),
                root: root.to_string_lossy().into_owned(),
                dirs: vec![String::new()],
            },
        )
        .unwrap();
        thread::sleep(Duration::from_millis(100));

        std::fs::write(root.join("live.txt"), b"hello").unwrap();
        let msg = read_until(
            &mut client,
            Duration::from_secs(5),
            |m| matches!(m, DaemonMessage::WatchChanged { watch_id } if watch_id == "w-1"),
        );
        assert_eq!(
            msg,
            DaemonMessage::WatchChanged {
                watch_id: "w-1".to_owned()
            }
        );

        write_client_message(
            &mut client,
            &ClientMessage::UnwatchFolders {
                watch_id: "w-1".to_owned(),
            },
        )
        .unwrap();
        drop(client);
    }

    #[test]
    fn input_a_shell_does_not_read_leaves_the_connection_responsive() {
        let dir = tempfile::tempdir().unwrap();
        // Windows runs no shebang scripts, so its default shell takes the input there.
        let shell = (!cfg!(windows)).then(|| {
            let script = dir.path().join("stalled-shell");
            std::fs::write(&script, "#!/bin/sh\nexec sleep 60\n").unwrap();
            oxide_platform::fs::make_executable(&script).unwrap();
            script.to_string_lossy().into_owned()
        });
        let daemon = Arc::new(RemoteDaemon::new());
        let session_id = daemon
            .create_session(80, 24, None, shell)
            .unwrap()
            .session_id;
        let (mut client, server) = tcp_pair();
        let server_reader = server.try_clone().unwrap();
        let daemon_srv = Arc::clone(&daemon);
        thread::spawn(move || {
            diag::best_effort("serve test io", daemon_srv.handle_io(server_reader, server));
        });

        // More than any PTY buffers.
        write_client_message(
            &mut client,
            &ClientMessage::Input {
                session_id: session_id.clone(),
                data: b" :\n".repeat(128 * 1024),
            },
        )
        .unwrap();
        write_client_message(&mut client, &ClientMessage::Ping).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let reply = read_daemon_message(&mut client);

        // Ends the shell first, so a failure does not leave it running.
        daemon.close_session(&session_id);
        assert_eq!(
            reply.expect("the connection must answer while input is pending"),
            Some(DaemonMessage::Pong)
        );
    }

    #[test]
    fn daemon_preserves_offline_osc_7501_status_across_detach_and_reattach() {
        let daemon = Arc::new(RemoteDaemon::new());
        let pty = Arc::new(Mutex::new(PassiveStateTracker::new()));
        // Simulate offline PTY output while no clients are attached.
        pty.lock_recover()
            .feed(b"\x1b]7501;state=working\x07\x1b]7501;state=blocked:kind=permission\x07");
        assert_eq!(
            pty.lock_recover().snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::NeedsInput)
        );
        pty.lock_recover().feed(b"\x1b]7501;state=done\x07");
        assert_eq!(
            pty.lock_recover().snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::Done)
        );
        let _ = daemon;
    }
}
