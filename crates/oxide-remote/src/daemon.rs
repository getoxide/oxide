//! Persistent PTY daemon and client bridge for `oxide-remote`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use crossbeam_channel::{Sender, unbounded};
use oxide_platform::diag::{self, SenderExt as _};
use oxide_platform::remote::{RemoteListener, RemoteStream, bind_socket, signal_master_winch};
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
    writer: Mutex<Box<dyn Write + Send>>,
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

    fn handle_client(&self, mut reader: RemoteStream) -> io::Result<()> {
        let mut writer = reader.try_clone()?;
        let client_id = self.next_client_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = unbounded::<DaemonMessage>();
        let mut attached_sessions: Vec<String> = Vec::new();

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
            }
        }

        // Client disconnected (network drop / explicit disconnect): detach without killing PTYs!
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
            .unwrap_or_else(|| "/bin/sh".to_owned());
        let mut cmd = CommandBuilder::new(&shell_program);
        if let Some(dir) = cwd.as_deref().filter(|d| !d.is_empty()) {
            cmd.cwd(dir);
        }
        cmd.env("TERM", "xterm-256color");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| io::Error::other(format!("spawn shell: {err}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| io::Error::other(format!("clone pty reader: {err}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| io::Error::other(format!("take pty writer: {err}")))?;

        let seq = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("oxide-pty-{seq}");
        let info = RemoteSessionInfo {
            session_id: session_id.clone(),
            cols: cols.max(1),
            rows: rows.max(1),
            cwd,
            alive: true,
            exit_code: None,
        };
        let state = Arc::new(Mutex::new(PtyState {
            info: info.clone(),
            scrollback: ScrollbackBuffer::new(DEFAULT_SCROLLBACK_BYTES),
            passive: PassiveStateTracker::new(),
            clients: HashMap::new(),
        }));
        let managed = Arc::new(ManagedPty {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            state: Arc::clone(&state),
        });
        self.sessions
            .lock_recover()
            .insert(session_id.clone(), Arc::clone(&managed));

        let managed_for_reader = Arc::clone(&managed);
        let sid_for_reader = session_id;
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = buf[..n].to_vec();
                        let targets: Vec<ClientSender> = {
                            let mut st = managed_for_reader.state.lock_recover();
                            st.scrollback.push(&chunk);
                            st.passive.feed(&chunk);
                            st.clients.values().cloned().collect()
                        };
                        for tx in targets {
                            tx.tell(DaemonMessage::Output {
                                session_id: sid_for_reader.clone(),
                                data: chunk.clone(),
                            });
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
        let mut writer = pty.writer.lock_recover();
        writer.write_all(data)?;
        writer.flush()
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
}
