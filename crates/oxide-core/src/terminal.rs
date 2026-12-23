use crate::branch::BranchTracker;
use crate::place::{KnownProjects, PlaceTracker};
use crate::{
    AvailableShell, Core, Error, Result, TerminalCompletion, TerminalPlace, github,
    terminal_completion,
};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded, unbounded};
use oxide_platform::ShellKind;
use oxide_platform::diag;
use oxide_platform::diag::SenderExt as _;
use oxide_platform::registry::{ProcessRegistry, SHUTDOWN_GRACE};
use oxide_platform::sync::LockExt as _;
use oxide_platform::terminal as os;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::Serialize;
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod blocks;
pub use blocks::{
    AltScreenFilter, AltScreenSplit, BlockEvent, BlockParser, normalize_vt_sequences,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSshHost {
    pub connection_key: String,
    pub alias: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub id: u32,
    pub pid: u32,
    pub cwd: String,
    /// The shell the Terminal runs, as the header names it: `zsh`, `bash` or `PowerShell`.
    pub shell: String,
    /// Present when this Terminal runs over a managed in-process SSHv2 PTY channel.
    pub ssh: Option<TerminalSshHost>,
    /// Persistent `oxide-remote` PTY session identifier when backed by `oxide-remote`.
    pub remote_session_id: Option<String>,
    /// Number of initial replay bytes queued for a reattached persistent session.
    #[serde(default)]
    pub replay_bytes: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RemoteShellInfo {
    pub pid: Option<u32>,
    pub tty: Option<String>,
}

/// Out-of-band state pushed by `oxide-remote` for a persistent SSH Terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteTerminalEvent {
    ForegroundPrograms(Vec<String>),
    Status(Option<oxide_remote::protocol::RemoteTerminalStatus>),
}

pub struct TerminalSession {
    pub summary: TerminalSummary,
    commands: Sender<SessionCommand>,
    subscribers: Arc<Mutex<Subscribers>>,
    /// The folder the shell reported at the end of its last block; `summary.cwd` until then.
    live_cwd: Arc<Mutex<String>>,
    /// The token of the block that runs now: only its `end` marker may move `live_cwd`.
    block_token: Arc<Mutex<Option<String>>>,
    /// Remote shell PID and TTY reported by the ephemeral SSH hook, for per-Terminal `ps` filtering.
    remote_info: Arc<Mutex<RemoteShellInfo>>,
    /// Out-of-band foreground programs reported by `oxide-remote`.
    remote_foreground: Arc<Mutex<Vec<String>>>,
    /// Out-of-band OSC 7501 status reported by `oxide-remote` (including offline replay on reattach).
    remote_status: Arc<Mutex<Option<oxide_remote::protocol::RemoteTerminalStatus>>>,
    /// Subscribers notified of out-of-band `oxide-remote` foreground/status updates.
    remote_event_senders: Arc<Mutex<Vec<Sender<RemoteTerminalEvent>>>>,
    /// Where the Terminal is, worked out again each time `live_cwd` moves.
    pub place: Arc<PlaceTracker>,
    /// The branch of the repository it is in, worked out again at each prompt and whenever the
    /// repository's Git folder changes.
    pub branch: Arc<BranchTracker>,
    /// Set once [`Self::close`] has finished so [`Drop`] does not send a second `Close` while the
    /// actor thread is unwinding.
    closed: AtomicBool,
}

enum SessionCommand {
    Write(Vec<u8>, Sender<std::io::Result<()>>),
    /// A Command block's script: typed a line at a time, at prompts (see [`InputGate`]).
    Block(Vec<u8>, Sender<std::io::Result<()>>),
    /// The shell printed a marker at a prompt.
    Prompt,
    Interrupt(Sender<std::io::Result<()>>),
    Resize(PtySize, Sender<std::result::Result<(), String>>),
    Detach(Sender<()>),
    Close(Sender<()>),
}

fn remote_branch_tracker(
    cwd: &str,
    connection_key: &str,
    ssh_manager: Arc<crate::ssh_transport::SshManager>,
) -> Arc<BranchTracker> {
    let branch_key = connection_key.to_owned();
    Arc::new(BranchTracker::new_remote(
        cwd,
        Arc::new(move |folder| {
            crate::branch::read_remote_with_dirs(folder, &|cmd| {
                ssh_manager.exec_command_bounded(
                    &branch_key,
                    cmd,
                    256 * 1024,
                    Duration::from_secs(3),
                )
            })
        }),
    ))
}

impl TerminalSession {
    pub fn run_block(&self, command: &str, token: &str) -> Result<()> {
        if token.is_empty()
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || command.len() > 64 * 1024
        {
            return Err(Error::Terminal(
                "Invalid command block or command exceeds 64 KiB.".into(),
            ));
        }
        let script = if self.summary.ssh.is_some() {
            os::posix_block_script(token, command)
        } else {
            os::block_script(token, command)
        }
        .map_err(|error| Error::Terminal(error.to_string()))?;
        *self.block_token.lock_recover() = Some(token.to_string());
        self.send_input(script.into_bytes(), SessionCommand::Block)
    }

    /// Whether a Command block is running: started and not yet reported ended.
    pub fn runs_block(&self) -> bool {
        self.block_token.lock_recover().is_some()
    }

    pub fn start(
        id: u32,
        home: &Path,
        cwd: &Path,
        registry: Arc<ProcessRegistry>,
        projects: KnownProjects,
        shell: ShellKind,
        load_user_config: bool,
    ) -> Result<Self> {
        let shell_init =
            os::create_shell_init_file(home, id, shell, load_user_config).map_err(|error| {
                Error::Terminal(format!("create terminal shell init file: {error}"))
            })?;
        let (command, shell_name) =
            shell_command(cwd, shell_init.as_deref(), shell, load_user_config);
        let shell = Shell {
            command,
            name: shell_name,
            init: shell_init,
        };
        Self::spawn(id, cwd, registry, shell, projects)
    }

    fn spawn(
        id: u32,
        cwd: &Path,
        registry: Arc<ProcessRegistry>,
        shell: Shell,
        projects: KnownProjects,
    ) -> Result<Self> {
        let Shell {
            mut command,
            name: shell_name,
            init: shell_init,
        } = shell;
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| Error::Terminal(format!("open terminal: {e}")))?;
        // Installers can update PATH after the GUI process started. New shells must
        // see the same Git/GitHub CLI executables that Core just detected.
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        for tool in ["git", "gh"] {
            if let Some(binary) = crate::desktop_tools::resolve(tool)
                && let Some(parent) = binary.parent()
            {
                dirs.push(parent.to_path_buf());
            }
        }
        if let Ok(path) = std::env::join_paths(dirs) {
            command.env("PATH", path);
        }
        let shell = command
            .get_argv()
            .first()
            .map(|arg| arg.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut child = match pair.slave.spawn_command(command) {
            Ok(child) => child,
            Err(error) => {
                if let Some(path) = &shell_init {
                    remove_shell_init(path);
                }
                return Err(Error::Terminal(format!("start terminal shell: {error}")));
            }
        };
        let pid = match require_pid(child.process_id()) {
            Ok(pid) => pid,
            Err(error) => {
                diag::best_effort("kill", child.kill());
                diag::best_effort("wait", child.wait());
                if let Some(path) = &shell_init {
                    remove_shell_init(path);
                }
                return Err(error);
            }
        };
        if let Err(error) = oxide_platform::process::attach_running_to_job(pid) {
            diag::best_effort("kill", child.kill());
            diag::best_effort("wait", child.wait());
            return Err(Error::Terminal(format!(
                "contain terminal shell process: {error}"
            )));
        }
        // The PTY child is a session leader, so it also leads its own process group (Unix only).
        let process_group = os::session_group(pid, pair.master.as_ref());
        if let Some(group) = process_group {
            registry.register(group, &shell);
        }
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| Error::Terminal(format!("read terminal output: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| Error::Terminal(format!("write terminal input: {e}")))?;
        let subscribers = Arc::new(Mutex::new(Subscribers::default()));
        let output_subscribers = Arc::clone(&subscribers);
        let start_cwd = dunce::simplified(cwd).to_string_lossy().into_owned();
        let live_cwd = Arc::new(Mutex::new(start_cwd.clone()));
        let output_cwd = Arc::clone(&live_cwd);
        let block_token = Arc::new(Mutex::new(None::<String>));
        let output_token = Arc::clone(&block_token);
        let remote_info = Arc::new(Mutex::new(RemoteShellInfo::default()));
        let (commands, receiver) = unbounded();
        let place = Arc::new(PlaceTracker::new(&start_cwd, projects));
        let branch = Arc::new(BranchTracker::new(&start_cwd));
        let output = OutputState {
            subscribers: output_subscribers,
            cwd: output_cwd,
            block_token: output_token,
            is_ssh: false,
            remote_info: Arc::clone(&remote_info),
            place: Arc::clone(&place),
            branch: Arc::clone(&branch),
        };
        let prompts = commands.clone();
        let writer_token = Arc::clone(&block_token);
        std::thread::spawn(move || read_output(reader, &output, &prompts));
        std::thread::spawn(move || {
            let mut writer = writer;
            let master = pair.master;
            let mut gate = InputGate::default();
            // When what waits in the gate is typed anyway, if no prompt comes first.
            let mut give_up_at: Option<Instant> = None;
            let mut write = |pending: Vec<Pending<Sender<std::io::Result<()>>>>| {
                let wrote = !pending.is_empty();
                for (input, reply) in pending {
                    let result = os::write_input(&mut writer, &input, pid, master.as_ref());
                    // A failed line without a reply fails the lines after it too: the last one
                    // reports it.
                    if let Some(reply) = reply {
                        reply.tell(result);
                    }
                }
                wrote
            };
            // Drops a block that waits (and what waits behind it): it never ran, so it never ends.
            let cancel_waiting = |gate: &mut InputGate<Sender<std::io::Result<()>>>| {
                for waiting in gate.cancel() {
                    waiting.tell(Err(std::io::Error::other(Error::CommandBlockStopped)));
                }
                *writer_token.lock_recover() = None;
            };
            loop {
                let command = match give_up_at {
                    Some(at) => match receiver.recv_deadline(at) {
                        Ok(command) => command,
                        Err(RecvTimeoutError::Timeout) => {
                            write(gate.give_up());
                            give_up_at = None;
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                    None => {
                        let Ok(command) = receiver.recv() else {
                            break;
                        };
                        command
                    }
                };
                let wrote = match command {
                    SessionCommand::Write(input, reply) => {
                        // Ctrl+C typed while a block waits stops it, as `Interrupt` does.
                        if gate.holds() && input.contains(&0x03) {
                            cancel_waiting(&mut gate);
                        }
                        write(gate.admit(input, false, reply))
                    }
                    SessionCommand::Block(input, reply) => write(gate.admit(input, true, reply)),
                    SessionCommand::Prompt => write(gate.prompt()),
                    SessionCommand::Interrupt(reply) => {
                        if gate.holds() {
                            cancel_waiting(&mut gate);
                        }
                        let result = os::force_interrupt_foreground(pid, master.as_ref());
                        reply.tell(result);
                        false
                    }
                    SessionCommand::Resize(size, reply) => {
                        let result = master.resize(size).map_err(|error| error.to_string());
                        reply.tell(result);
                        false
                    }
                    SessionCommand::Detach(reply) | SessionCommand::Close(reply) => {
                        os::close_session(
                            process_group,
                            SHUTDOWN_GRACE,
                            &mut PtyShell(&mut *child),
                        );
                        if let Some(group) = process_group {
                            registry.unregister(group);
                        }
                        diag::best_effort("wait", child.wait());
                        if let Some(path) = shell_init {
                            remove_shell_init(&path);
                        }
                        reply.tell(());
                        break;
                    }
                };
                // The wait for a prompt starts again with each line typed.
                give_up_at = match give_up_at {
                    _ if !gate.holds() => None,
                    Some(at) if !wrote => Some(at),
                    _ => Some(Instant::now() + PROMPT_WAIT),
                };
            }
        });
        Ok(Self {
            summary: TerminalSummary {
                id,
                pid,
                cwd: start_cwd,
                shell: shell_name,
                ssh: None,
                remote_session_id: None,
                replay_bytes: 0,
            },
            commands,
            subscribers,
            live_cwd,
            block_token,
            remote_info,
            remote_foreground: Arc::new(Mutex::new(Vec::new())),
            remote_status: Arc::new(Mutex::new(None)),
            remote_event_senders: Arc::new(Mutex::new(Vec::new())),
            place,
            branch,
            closed: AtomicBool::new(false),
        })
    }

    /// Starts a Terminal backed by an already-opened multiplexed SSH PTY channel.
    ///
    /// Installs non-invasive ephemeral POSIX shell integration hooks on session start (without
    /// modifying remote user dotfiles) so Command blocks, remote `cwd` tracking, and `InputGate`
    /// prompt gating work identically to local Terminals, while raw output bytes (including Kitty
    /// Keyboard Protocol, OSC 633/7501/52, truecolor, and alternate-screen sequences) are
    /// forwarded untouched.
    pub(crate) fn start_ssh(
        id: u32,
        ssh: TerminalSshHost,
        cwd: &str,
        projects: KnownProjects,
        mut channel: russh::Channel<russh::client::Msg>,
        runtime: &tokio::runtime::Handle,
        ssh_manager: Arc<crate::ssh_transport::SshManager>,
    ) -> Self {
        let subscribers = Arc::new(Mutex::new(Subscribers::default()));
        let output_subscribers = Arc::clone(&subscribers);
        let live_cwd = Arc::new(Mutex::new(cwd.to_owned()));
        let block_token = Arc::new(Mutex::new(None::<String>));
        let remote_info = Arc::new(Mutex::new(RemoteShellInfo::default()));
        let place = Arc::new(PlaceTracker::new_remote(cwd, projects));
        let branch = remote_branch_tracker(cwd, &ssh.connection_key, ssh_manager);
        let output = OutputState {
            subscribers: Arc::clone(&output_subscribers),
            cwd: Arc::clone(&live_cwd),
            block_token: Arc::clone(&block_token),
            is_ssh: true,
            remote_info: Arc::clone(&remote_info),
            place: Arc::clone(&place),
            branch: Arc::clone(&branch),
        };
        let writer_token = Arc::clone(&block_token);
        let (commands, receiver) = unbounded::<SessionCommand>();
        let (async_tx, mut async_rx) = tokio::sync::mpsc::unbounded_channel::<SessionCommand>();

        std::thread::spawn(move || {
            while let Ok(cmd) = receiver.recv() {
                if async_tx.send(cmd).is_err() {
                    break;
                }
            }
        });

        runtime.spawn(async move {
            let mut markers = ShellMarkers::default();
            let mut gate = InputGate::<Sender<std::io::Result<()>>>::default();
            let mut give_up_at: Option<Instant> = None;

            // Install ephemeral POSIX shell integration hooks on session start without touching
            // remote user dotfiles.
            diag::best_effort(
                "install remote ssh shell hook",
                channel
                    .data(os::posix_remote_shell_hook().as_bytes())
                    .await,
            );

            let flush_pending = async |pending: Vec<Pending<Sender<std::io::Result<()>>>>,
                                       channel: &mut russh::Channel<russh::client::Msg>|
                   -> bool {
                let wrote = !pending.is_empty();
                for (input, reply) in pending {
                    let res = channel
                        .data(&input[..])
                        .await
                        .map_err(|err| std::io::Error::other(err.to_string()));
                    if let Some(reply) = reply {
                        reply.tell(res);
                    }
                }
                wrote
            };

            let cancel_waiting = |gate: &mut InputGate<Sender<std::io::Result<()>>>| {
                for waiting in gate.cancel() {
                    waiting.tell(Err(std::io::Error::other(Error::CommandBlockStopped)));
                }
                *writer_token.lock_recover() = None;
            };

            loop {
                let next_deadline = give_up_at.map(tokio::time::Instant::from_std);
                let wrote = tokio::select! {
                    _ = async {
                        if let Some(deadline) = next_deadline {
                            tokio::time::sleep_until(deadline).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    }, if next_deadline.is_some() => {
                        let wrote = flush_pending(gate.give_up(), &mut channel).await;
                        give_up_at = None;
                        let _ = wrote;
                        continue;
                    }
                    cmd = async_rx.recv() => {
                        let Some(cmd) = cmd else {
                            diag::best_effort("ssh channel eof", channel.eof().await);
                            diag::best_effort("ssh channel close", channel.close().await);
                            output_subscribers.lock_recover().end();
                            break;
                        };
                        match cmd {
                            SessionCommand::Write(input, reply) => {
                                if gate.holds() && input.contains(&0x03) {
                                    cancel_waiting(&mut gate);
                                }
                                flush_pending(gate.admit(input, false, reply), &mut channel).await
                            }
                            SessionCommand::Block(input, reply) => {
                                flush_pending(gate.admit(input, true, reply), &mut channel).await
                            }
                            SessionCommand::Prompt => {
                                flush_pending(gate.prompt(), &mut channel).await
                            }
                            SessionCommand::Interrupt(reply) => {
                                if gate.holds() {
                                    cancel_waiting(&mut gate);
                                }
                                let res = channel
                                    .data(&[0x03][..])
                                    .await
                                    .map_err(|err| std::io::Error::other(err.to_string()));
                                reply.tell(res);
                                false
                            }
                            SessionCommand::Resize(size, reply) => {
                                let res = channel
                                    .window_change(u32::from(size.cols), u32::from(size.rows), 0, 0)
                                    .await
                                    .map_err(|err| err.to_string());
                                reply.tell(res);
                                false
                            }
                            SessionCommand::Detach(reply) | SessionCommand::Close(reply) => {
                                diag::best_effort("ssh channel eof", channel.eof().await);
                                diag::best_effort("ssh channel close", channel.close().await);
                                output_subscribers.lock_recover().end();
                                reply.tell(());
                                break;
                            }
                        }
                    }
                    msg = channel.wait() => {
                        match msg {
                            Some(russh::ChannelMsg::Data { data })
                            | Some(russh::ChannelMsg::ExtendedData { data, .. }) => {
                                let mut released = false;
                                for marker in markers.push(&data) {
                                    if matches!(
                                        marker,
                                        ShellMarker::Prompt { .. } | ShellMarker::End { .. }
                                    ) {
                                        released |= flush_pending(gate.prompt(), &mut channel).await;
                                    }
                                    follow(&output, marker);
                                }
                                deliver(&output_subscribers, &data);
                                released
                            }
                            Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close) | None => {
                                output_subscribers.lock_recover().end();
                                break;
                            }
                            Some(_) => false,
                        }
                    }
                };
                give_up_at = match give_up_at {
                    _ if !gate.holds() => None,
                    Some(_) if !wrote => give_up_at,
                    Some(_) | None => Some(Instant::now() + PROMPT_WAIT),
                };
            }
        });

        Self {
            summary: TerminalSummary {
                id,
                pid: 0,
                cwd: cwd.to_owned(),
                shell: ssh.alias.clone(),
                ssh: Some(ssh),
                remote_session_id: None,
                replay_bytes: 0,
            },
            commands,
            subscribers,
            live_cwd,
            block_token,
            remote_info,
            remote_foreground: Arc::new(Mutex::new(Vec::new())),
            remote_status: Arc::new(Mutex::new(None)),
            remote_event_senders: Arc::new(Mutex::new(Vec::new())),
            place,
            branch,
            closed: AtomicBool::new(false),
        }
    }

    /// Starts a Terminal backed by a persistent `oxide-remote` PTY session.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_ssh_persistent(
        id: u32,
        ssh: TerminalSshHost,
        remote_session_id: String,
        cwd: &str,
        initial_foreground: Vec<String>,
        initial_status: Option<oxide_remote::protocol::RemoteTerminalStatus>,
        projects: KnownProjects,
        remote_client: Arc<crate::remote_daemon::RemoteSshClient>,
        mut sink_rx: tokio::sync::mpsc::UnboundedReceiver<crate::remote_daemon::SessionSinkEvent>,
        replay_bytes: Vec<u8>,
        runtime: &tokio::runtime::Handle,
        ssh_manager: Arc<crate::ssh_transport::SshManager>,
    ) -> Self {
        let replay_bytes_len = replay_bytes.len();
        let subscribers = Arc::new(Mutex::new(Subscribers {
            senders: Vec::new(),
            ended: false,
            pending_replay: (!replay_bytes.is_empty()).then_some(replay_bytes),
        }));
        let output_subscribers = Arc::clone(&subscribers);
        let live_cwd = Arc::new(Mutex::new(cwd.to_owned()));
        let output_cwd = Arc::clone(&live_cwd);
        let block_token = Arc::new(Mutex::new(None::<String>));
        let remote_info = Arc::new(Mutex::new(RemoteShellInfo::default()));
        let remote_foreground = Arc::new(Mutex::new(initial_foreground));
        let fg_for_actor = Arc::clone(&remote_foreground);
        let remote_status = Arc::new(Mutex::new(initial_status));
        let status_for_actor = Arc::clone(&remote_status);
        let remote_event_senders = Arc::new(Mutex::new(Vec::<Sender<RemoteTerminalEvent>>::new()));
        let events_for_actor = Arc::clone(&remote_event_senders);
        let place = Arc::new(PlaceTracker::new_remote(cwd, projects));
        let place_for_actor = Arc::clone(&place);
        let branch = remote_branch_tracker(cwd, &ssh.connection_key, ssh_manager);
        let output = OutputState {
            subscribers: Arc::clone(&output_subscribers),
            cwd: Arc::clone(&live_cwd),
            block_token: Arc::clone(&block_token),
            is_ssh: true,
            remote_info: Arc::clone(&remote_info),
            place: Arc::clone(&place),
            branch: Arc::clone(&branch),
        };
        let (commands, receiver) = unbounded::<SessionCommand>();
        let (async_tx, mut async_rx) = tokio::sync::mpsc::unbounded_channel::<SessionCommand>();
        let session_id = remote_session_id.clone();

        std::thread::spawn(move || {
            while let Ok(cmd) = receiver.recv() {
                if async_tx.send(cmd).is_err() {
                    break;
                }
            }
        });

        runtime.spawn(async move {
            let mut markers = ShellMarkers::default();
            loop {
                tokio::select! {
                    cmd = async_rx.recv() => {
                        let Some(cmd) = cmd else {
                            // Local actor dropped without explicit Close: detach only, keep remote PTY alive.
                            output_subscribers.lock_recover().end();
                            break;
                        };
                        match cmd {
                            SessionCommand::Write(input, reply) | SessionCommand::Block(input, reply) => {
                                let res = remote_client
                                    .send_input(&session_id, input)
                                    .map_err(|err| std::io::Error::other(err.to_string()));
                                reply.tell(res);
                            }
                            SessionCommand::Prompt => {}
                            SessionCommand::Interrupt(reply) => {
                                let res = remote_client
                                    .send_input(&session_id, vec![0x03])
                                    .map_err(|err| std::io::Error::other(err.to_string()));
                                reply.tell(res);
                            }
                            SessionCommand::Resize(size, reply) => {
                                let res = remote_client
                                    .send_resize(&session_id, size.cols, size.rows)
                                    .map_err(|err| err.to_string());
                                reply.tell(res);
                            }
                            SessionCommand::Detach(reply) => {
                                // Detach leaves the remote PTY running inside oxide-remote.
                                remote_client.send_detach(&session_id);
                                output_subscribers.lock_recover().end();
                                reply.tell(());
                                break;
                            }
                            SessionCommand::Close(reply) => {
                                // Explicit close terminates the remote PTY session inside oxide-remote.
                                remote_client.send_close(&session_id);
                                output_subscribers.lock_recover().end();
                                reply.tell(());
                                break;
                            }
                        }
                    }
                    event = sink_rx.recv() => {
                        match event {
                            Some(crate::remote_daemon::SessionSinkEvent::Output(data)) => {
                                for marker in markers.push(&data) {
                                    follow(&output, marker);
                                }
                                deliver(&output_subscribers, &data);
                            }
                            Some(crate::remote_daemon::SessionSinkEvent::CwdChanged(new_cwd)) => {
                                if new_cwd.starts_with('/') {
                                    *output_cwd.lock_recover() = new_cwd.clone();
                                    place_for_actor.moved_to(&new_cwd);
                                }
                            }
                            Some(crate::remote_daemon::SessionSinkEvent::ForegroundChanged(
                                programs,
                            )) => {
                                *fg_for_actor.lock_recover() = programs.clone();
                                broadcast_remote_event(
                                    &events_for_actor,
                                    &RemoteTerminalEvent::ForegroundPrograms(programs),
                                );
                            }
                            Some(crate::remote_daemon::SessionSinkEvent::StatusChanged(
                                status,
                            )) => {
                                *status_for_actor.lock_recover() = status;
                                broadcast_remote_event(
                                    &events_for_actor,
                                    &RemoteTerminalEvent::Status(status),
                                );
                            }
                            Some(crate::remote_daemon::SessionSinkEvent::Exited) | None => {
                                output_subscribers.lock_recover().end();
                                events_for_actor.lock_recover().clear();
                                break;
                            }
                        }
                    }
                }
            }
        });

        Self {
            summary: TerminalSummary {
                id,
                pid: 0,
                cwd: cwd.to_owned(),
                shell: ssh.alias.clone(),
                ssh: Some(ssh),
                remote_session_id: Some(remote_session_id),
                replay_bytes: replay_bytes_len,
            },
            commands,
            subscribers,
            live_cwd,
            block_token,
            remote_info,
            remote_foreground,
            remote_status,
            remote_event_senders,
            place,
            branch,
            closed: AtomicBool::new(false),
        }
    }

    pub(crate) fn remote_shell_info(&self) -> RemoteShellInfo {
        self.remote_info.lock_recover().clone()
    }

    pub(crate) fn remote_foreground_programs(&self) -> Vec<String> {
        self.remote_foreground.lock_recover().clone()
    }

    /// Subscribes to out-of-band `oxide-remote` foreground process and OSC 7501 status updates.
    /// Immediately delivers any already-known foreground programs or replayed status.
    pub fn subscribe_remote_events(&self) -> Receiver<RemoteTerminalEvent> {
        let (tx, rx) = bounded(VIEW_BUFFER);
        let fg = self.remote_foreground.lock_recover().clone();
        if !fg.is_empty() {
            diag::best_effort(
                "seed remote foreground programs",
                tx.try_send(RemoteTerminalEvent::ForegroundPrograms(fg)),
            );
        }
        let status = *self.remote_status.lock_recover();
        if status.is_some() {
            diag::best_effort(
                "seed remote OSC 7501 status",
                tx.try_send(RemoteTerminalEvent::Status(status)),
            );
        }
        if !self.output_ended() {
            self.remote_event_senders.lock_recover().push(tx);
        }
        rx
    }

    /// The shell's current folder, as its last block `end` marker reported it.
    pub fn live_cwd(&self) -> String {
        self.live_cwd.lock_recover().clone()
    }

    /// A view's copy of the output. The channel ends when the shell's output ends, so the end
    /// cannot be faked by anything the shell prints.
    pub fn subscribe(&self) -> Receiver<Vec<u8>> {
        self.subscribers.lock_recover().subscribe()
    }

    /// Whether the shell's output has ended. A view's channel also ends when the view falls
    /// behind and is dropped (`deliver`), so a view asks this before it shows the shell exited.
    pub fn output_ended(&self) -> bool {
        self.subscribers.lock_recover().ended
    }

    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        self.send_input(bytes.to_vec(), SessionCommand::Write)
    }

    /// Hands `bytes` to the writer as `command` and waits until they are written.
    fn send_input(
        &self,
        bytes: Vec<u8>,
        command: fn(Vec<u8>, Sender<std::io::Result<()>>) -> SessionCommand,
    ) -> Result<()> {
        let (reply, result) = bounded(1);
        self.commands
            .send(command(bytes, reply))
            .map_err(|_| Error::Terminal("terminal actor stopped".into()))?;
        result
            .recv()
            .map_err(|_| Error::Terminal("terminal actor stopped".into()))?
            .map_err(input_error)
    }

    pub fn interrupt(&self) -> Result<()> {
        let (reply, result) = bounded(1);
        self.commands
            .send(SessionCommand::Interrupt(reply))
            .map_err(|_| Error::Terminal("terminal actor stopped".into()))?;
        result
            .recv()
            .map_err(|_| Error::Terminal("terminal actor stopped".into()))?
            .map_err(|e| Error::Terminal(format!("interrupt terminal: {e}")))
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let (reply, result) = bounded(1);
        self.commands
            .send(SessionCommand::Resize(
                PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                reply,
            ))
            .map_err(|_| Error::Terminal("terminal actor stopped".into()))?;
        result
            .recv()
            .map_err(|_| Error::Terminal("terminal actor stopped".into()))?
            .map_err(|e| Error::Terminal(format!("resize terminal: {e}")))
    }

    pub fn close(&self) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let (reply, result) = bounded(1);
        if self.commands.send(SessionCommand::Close(reply)).is_ok() {
            // Disconnected only means the actor already exited from a concurrent close.
            match result.recv() {
                Ok(()) | Err(_) => {}
            }
        }
        self.closed.store(true, Ordering::Release);
    }

    /// Detaches from a persistent `oxide-remote` SSH session without killing the remote PTY.
    /// Returns `false` if this terminal is not backed by a persistent remote session.
    pub fn detach(&self) -> bool {
        if self.summary.remote_session_id.is_none() || self.closed.load(Ordering::Acquire) {
            return false;
        }
        let (reply, result) = bounded(1);
        if self.commands.send(SessionCommand::Detach(reply)).is_ok() {
            match result.recv() {
                Ok(()) | Err(_) => {}
            }
        }
        self.closed.store(true, Ordering::Release);
        true
    }
}

/// Why input was not written: the writer's own [`Error`] when it gave one, else the failed write.
fn input_error(error: std::io::Error) -> Error {
    error
        .downcast::<Error>()
        .unwrap_or_else(|error| Error::Terminal(format!("write terminal input: {error}")))
}

/// The shell to start: its command line, the name the header shows and its startup files.
struct Shell {
    command: CommandBuilder,
    name: String,
    init: Option<PathBuf>,
}

/// The PTY child, as the platform layer closes it.
struct PtyShell<'a>(&'a mut (dyn portable_pty::Child + Send + Sync));

impl oxide_platform::ShellProcess for PtyShell<'_> {
    fn reap(&mut self) {
        diag::best_effort("try_wait", self.0.try_wait());
    }

    fn kill(&mut self) {
        diag::best_effort("kill", self.0.kill());
    }
}

/// The shell's process id; a PTY child that has none (or reports 0) fails the start instead of
/// letting 0 stand in as a process or group id.
fn require_pid(pid: Option<u32>) -> Result<u32> {
    match pid {
        Some(pid) if pid > 0 => Ok(pid),
        _ => Err(Error::Terminal(
            "terminal shell has no process id".to_string(),
        )),
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Removes what [`os::create_shell_init_file`] made: one rc file, or a folder of startup files.
fn remove_shell_init(path: &Path) {
    if path.is_dir() {
        diag::best_effort("remove_dir_all", std::fs::remove_dir_all(path));
    } else {
        diag::best_effort("remove_file", std::fs::remove_file(path));
    }
}

/// Every Terminal's shell reports Command blocks and its folder.
fn shell_command(
    cwd: &Path,
    shell_init: Option<&Path>,
    shell: ShellKind,
    load_user_config: bool,
) -> (CommandBuilder, String) {
    let launch = os::shell_launch(true, shell_init, shell, load_user_config);
    let mut command = CommandBuilder::new(launch.program);
    command.args(launch.args);
    for (name, value) in launch.env {
        command.env(name, value);
    }
    command.cwd(dunce::simplified(cwd));
    command.env("TERM", "xterm-256color");
    // The renderer draws 24-bit colour; CLIs only use it when they are told so.
    command.env("COLORTERM", "truecolor");
    (command, launch.name)
}

/// How many chunks a terminal view may fall behind before the terminal gives up
/// on it. A terminal chunk is one PTY read, often a handful of bytes, so this is
/// the room a renderer gets to keep up with a chatty command.
const VIEW_BUFFER: usize = 1024;

/// Hands a chunk to every view, without ever waiting for one of them. A view that
/// stops reading (a backgrounded window, a test that stopped listening) would
/// otherwise block this reader — and with it the shell and every other view — as
/// soon as its buffer is full. Such a view has already missed output it can never
/// render, so it is dropped instead: its receiver ends and its reader stops.
fn deliver(subscribers: &Mutex<Subscribers>, chunk: &[u8]) {
    let mut subscribers = subscribers.lock_recover();
    subscribers
        .senders
        .retain(|sender| match sender.try_send(chunk.to_vec()) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
        });
}

fn broadcast_remote_event(
    senders: &Mutex<Vec<Sender<RemoteTerminalEvent>>>,
    event: &RemoteTerminalEvent,
) {
    let mut guard = senders.lock_recover();
    guard.retain(|sender| match sender.try_send(event.clone()) {
        Ok(()) => true,
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
    });
}

/// What the output thread shares with the session.
struct OutputState {
    subscribers: Arc<Mutex<Subscribers>>,
    cwd: Arc<Mutex<String>>,
    block_token: Arc<Mutex<Option<String>>>,
    is_ssh: bool,
    remote_info: Arc<Mutex<RemoteShellInfo>>,
    place: Arc<PlaceTracker>,
    branch: Arc<BranchTracker>,
}

/// How long typed lines of a Command block wait for the shell's next prompt before the rest is
/// typed anyway.
const PROMPT_WAIT: Duration = Duration::from_secs(15);

/// What to write to the shell, and the reply to send once it is written.
type Pending<R> = (Vec<u8>, Option<R>);

/// Types a Command block one line at a time, each at a prompt. Outside its line editor (while it
/// starts, or runs a line just read) a shell reads input a line at a time, and the terminal keeps
/// about 1 KiB of it: what comes beyond is dropped (macOS rings the bell for each byte). So with
/// a busy machine or long startup files, a long block typed in one go loses lines and never
/// runs. Each line of a block waits for the shell's marker of a prompt (its first one, then the
/// one after the line before), and input that comes after a waiting block waits behind it, in
/// order. Other input goes through at once: startup files may ask a question before the first
/// prompt; when it ends a line, the shell has left its prompt until it marks the next one. A shell
/// that marks no prompt (user config that dropped the hook) gets what waits after
/// [`PROMPT_WAIT`], as it did before the gate, until it marks a prompt again. On Windows a
/// block's script is one line (ending in `\r`), so it only waits for the first prompt.
///
/// The writer hears of an `end` marker as of a prompt: after Ctrl+C the prompt hook prints it
/// instead of a `prompt` marker. After a block that ends normally the wrapper prints `end` and
/// the prompt hook `prompt` right after it, so a block sent between the two has its first line
/// typed while the wrapper line finishes: one line, which the terminal holds.
struct InputGate<R> {
    at_prompt: bool,
    given_up: bool,
    queue: VecDeque<(Vec<u8>, bool, Option<R>)>,
}

impl<R> Default for InputGate<R> {
    fn default() -> Self {
        Self {
            at_prompt: false,
            given_up: false,
            queue: VecDeque::new(),
        }
    }
}

impl<R> InputGate<R> {
    /// Queues `input` (a block's script when `block`, its lines ending in `\n`) and returns
    /// what may be written now. `reply` goes with the last line.
    fn admit(&mut self, input: Vec<u8>, block: bool, reply: R) -> Vec<Pending<R>> {
        if block {
            let mut lines: Vec<Vec<u8>> = input
                .split_inclusive(|&byte| byte == b'\n')
                .map(<[u8]>::to_vec)
                .collect();
            let last = lines.pop().unwrap_or_default();
            for line in lines {
                self.queue.push_back((line, true, None));
            }
            self.queue.push_back((last, true, Some(reply)));
        } else {
            if self.queue.is_empty() && input.iter().any(|&byte| matches!(byte, b'\n' | b'\r')) {
                // Enter: the shell runs what was typed and is no longer at its prompt.
                self.at_prompt = false;
            }
            self.queue.push_back((input, false, Some(reply)));
        }
        self.release()
    }

    /// The shell printed a marker at a prompt: it reads the next line.
    fn prompt(&mut self) -> Vec<Pending<R>> {
        self.at_prompt = true;
        self.given_up = false;
        self.release()
    }

    /// No prompt came in time: write what waits, and stop waiting until the next prompt.
    fn give_up(&mut self) -> Vec<Pending<R>> {
        self.given_up = true;
        self.release()
    }

    /// The user stopped the block before the shell read it: drops everything that waits and
    /// returns its replies.
    fn cancel(&mut self) -> Vec<R> {
        self.queue
            .drain(..)
            .filter_map(|(_, _, reply)| reply)
            .collect()
    }

    fn holds(&self) -> bool {
        !self.queue.is_empty()
    }

    fn release(&mut self) -> Vec<Pending<R>> {
        let mut ready = Vec::new();
        while let Some((_, waits, _)) = self.queue.front() {
            if *waits && !self.given_up {
                if !self.at_prompt {
                    break;
                }
                self.at_prompt = false;
            }
            if let Some((input, _, reply)) = self.queue.pop_front() {
                ready.push((input, reply));
            }
        }
        ready
    }
}

/// Reads the shell's output until it ends, and tells the writer through `prompts` each time the
/// shell marks a prompt, or a block's end (see [`InputGate`]). `Prompt` goes on the writer's
/// command channel so it is ordered with the input it releases.
fn read_output(
    mut reader: Box<dyn Read + Send>,
    state: &OutputState,
    prompts: &Sender<SessionCommand>,
) {
    let mut buffer = [0_u8; 16 * 1024];
    let mut markers = ShellMarkers::default();
    // The writer stops when the Terminal closes; the output may go on a little longer.
    let mut writer_open = true;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                for marker in markers.push(&buffer[..count]) {
                    if writer_open && prompts.send(SessionCommand::Prompt).is_err() {
                        writer_open = false;
                    }
                    follow(state, marker);
                }
                deliver(&state.subscribers, &buffer[..count]);
            }
        }
    }
    state.subscribers.lock_recover().end();
}

/// The views reading a Terminal's output. The end of the output is the end of their channels,
/// never a marker in the stream: a program could print a fake one.
#[derive(Default)]
struct Subscribers {
    senders: Vec<Sender<Vec<u8>>>,
    ended: bool,
    pending_replay: Option<Vec<u8>>,
}

impl Subscribers {
    fn subscribe(&mut self) -> Receiver<Vec<u8>> {
        let (tx, rx) = bounded(VIEW_BUFFER);
        if !self.ended {
            if let Some(replay) = self.pending_replay.take() {
                diag::best_effort("deliver oxide-remote replay", tx.try_send(replay));
            }
            self.senders.push(tx);
        }
        rx
    }

    fn end(&mut self) {
        self.ended = true;
        self.senders.clear();
    }
}

/// Moves the live folder to where the shell reports it is: at the end of the block that runs
/// now, or at a prompt outside any block. A marker a program prints inside a block, without its
/// random token, moves nothing.
fn follow(state: &OutputState, marker: ShellMarker) {
    if let ShellMarker::SshInfo { pid, tty } = marker {
        if state.is_ssh {
            *state.remote_info.lock_recover() = RemoteShellInfo {
                pid: Some(pid),
                tty: (!tty.is_empty()).then_some(tty),
            };
        }
        return;
    }
    let mut token = state.block_token.lock_recover();
    let folder = match marker {
        ShellMarker::Prompt { folder } => {
            if token.is_some() {
                return;
            }
            folder
        }
        ShellMarker::End {
            token: marked,
            folder,
        } => {
            if token.as_deref() != Some(marked.as_str()) {
                return;
            }
            *token = None;
            folder
        }
        ShellMarker::SshInfo { .. } => unreachable!(),
    };
    let valid_folder = if state.is_ssh {
        folder.starts_with('/')
    } else {
        Path::new(&folder).is_absolute() && Path::new(&folder).is_dir()
    };
    if valid_folder {
        *state.cwd.lock_recover() = folder.clone();
        state.place.moved_to(&folder);
        // Also in the same folder: the command may have committed, switched branch or edited.
        state.branch.look(&folder);
    }
}

/// A marker the shell hooks print: `ESC ] 633;Oxide;<token>;end;<exit>;<folder> BEL` at the end
/// of a block, `ESC ] 633;Oxide;prompt;<folder> BEL` at a prompt outside one. See the marker
/// contract in `oxide_platform::terminal` (`crates/oxide-platform/src/terminal.rs`).
#[derive(Debug, PartialEq)]
enum ShellMarker {
    End { token: String, folder: String },
    Prompt { folder: String },
    SshInfo { pid: u32, tty: String },
}

/// Finds the `end` and `prompt` markers in PTY output, across reads.
#[derive(Default)]
struct ShellMarkers {
    pending: Vec<u8>,
}

impl ShellMarkers {
    const PREFIX: &'static [u8] = b"\x1b]633;Oxide;";
    /// Longer than any marker a shell prints; an unterminated one past it is dropped.
    const LIMIT: usize = 8 * 1024;

    /// The markers this chunk completed, in order.
    fn push(&mut self, chunk: &[u8]) -> Vec<ShellMarker> {
        self.pending.extend_from_slice(chunk);
        let mut found = Vec::new();
        let mut rest = 0;
        let mut open = false;
        while let Some(start) = find(&self.pending[rest..], Self::PREFIX).map(|at| rest + at) {
            let body = start + Self::PREFIX.len();
            let Some(length) = self.pending[body..].iter().position(|&b| b == 0x07) else {
                rest = start;
                open = true;
                break;
            };
            let marker = String::from_utf8_lossy(&self.pending[body..body + length]);
            if let Some(folder) = marker.strip_prefix("prompt;") {
                found.push(ShellMarker::Prompt {
                    folder: folder.to_string(),
                });
            } else if let Some(rest) = marker.strip_prefix("ssh-info;") {
                if let Some((pid_str, tty)) = rest.split_once(';')
                    && let Ok(pid) = pid_str.parse::<u32>()
                {
                    found.push(ShellMarker::SshInfo {
                        pid,
                        tty: tty.to_string(),
                    });
                }
            } else {
                let mut fields = marker.splitn(4, ';');
                if let (Some(token), Some("end"), Some(_exit), Some(folder)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                {
                    found.push(ShellMarker::End {
                        token: token.to_string(),
                        folder: folder.to_string(),
                    });
                }
            }
            rest = body + length + 1;
        }
        // Keep an open marker, or else only a tail that could start the next prefix.
        let keep_from = if open {
            rest
        } else {
            let tail = self.pending.len().saturating_sub(Self::PREFIX.len() - 1);
            tail.max(rest)
        };
        self.pending.drain(..keep_from);
        if self.pending.len() > Self::LIMIT {
            self.pending.clear();
        }
        found
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub fn next_id(counter: &AtomicU32) -> u32 {
    counter.fetch_add(1, Ordering::Relaxed)
}

/// Parses `ps -eo pid=,pgid=,tpgid=,tty=,comm=` output from a remote POSIX host into foreground
/// program names, optionally filtered to a single remote shell's PID and TTY.
fn parse_remote_ps_output(
    output: &str,
    remote_pid: Option<u32>,
    remote_tty: Option<&str>,
) -> Vec<String> {
    let expected_tty = remote_tty
        .map(|t| t.trim().trim_start_matches("/dev/"))
        .filter(|t| !t.is_empty() && *t != "?" && *t != "??");
    let mut programs = Vec::new();
    for line in output.lines().take(65_536) {
        let mut rest = line.trim_start();
        let mut next_field = || -> Option<&str> {
            let split = rest.find(char::is_whitespace)?;
            let field = &rest[..split];
            rest = rest[split..].trim_start();
            Some(field)
        };
        let Some(pid) = next_field().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(pgid) = next_field().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let Some(tpgid) = next_field().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let Some(tty) = next_field() else {
            continue;
        };
        let comm = rest.trim();
        if comm.is_empty() || tpgid <= 0 || pgid != tpgid {
            continue;
        }
        if remote_pid == Some(pid) {
            continue;
        }
        if let Some(expected) = expected_tty {
            let actual = tty.trim_start_matches("/dev/");
            if actual != expected {
                continue;
            }
        }
        let base = comm.rsplit('/').next().unwrap_or(comm);
        let name = base.strip_prefix('-').unwrap_or(base);
        if !name.is_empty() {
            programs.push(name.to_string());
        }
    }
    programs
}

/// Validates an `http` or `https` link clicked in a Terminal (no whitespace, control characters,
/// or embedded credentials).
pub fn validate_terminal_url(url: &str) -> Result<&str> {
    github::terminal_url(url)
}

/// Default maximum size (in MiB) for SSH image paste and file drag-and-drop uploads.
pub const DEFAULT_SSH_UPLOAD_MAX_MB: u32 = 25;

/// Minimum allowed SSH upload size limit (in MiB).
pub const MIN_SSH_UPLOAD_MAX_MB: u32 = 1;

/// Maximum allowed SSH upload size limit (in MiB).
pub const MAX_SSH_UPLOAD_MAX_MB: u32 = 512;

fn default_ssh_upload_max_mb() -> u32 {
    DEFAULT_SSH_UPLOAD_MAX_MB
}

/// Persisted Terminal preferences (ADR-0016: shell is validated against the OS allowlist).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSettings {
    pub shell: ShellKind,
    pub load_user_config: bool,
    #[serde(default = "default_ssh_upload_max_mb")]
    pub ssh_upload_max_mb: u32,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            shell: ShellKind::Default,
            load_user_config: true,
            ssh_upload_max_mb: DEFAULT_SSH_UPLOAD_MAX_MB,
        }
    }
}

impl Core {
    /// Ends every terminal of every Project and returns once their shells are gone. Each
    /// terminal's output stream ends with it.
    pub fn close_all_terminals(&self) {
        close_sessions(&self.take_all_terminals());
    }

    /// Detaches persistent `oxide-remote` SSH terminals (leaving their remote PTYs running) and
    /// closes every other terminal, returning once local shells are gone.
    pub(crate) fn detach_persistent_and_close_local_terminals(&self) {
        let sessions = self.take_all_terminals();
        if sessions.is_empty() {
            return;
        }
        std::thread::scope(|scope| {
            for session in &sessions {
                scope.spawn(|| {
                    if session.summary.remote_session_id.is_some() {
                        let _ = session.detach();
                    } else {
                        session.close();
                    }
                });
            }
        });
    }

    /// Takes every terminal out of Core at once, so none can be written to or listed, and ends
    /// their shells on a background thread: a shell that ignores the hangup takes up to its
    /// grace period to end, and the caller may be the UI thread. For when nothing shows the
    /// terminals anymore, such as a window whose page reloaded: they would otherwise run on
    /// unseen. A terminal started afterwards is not affected. Shutdown waits for the closes.
    pub fn close_all_terminals_in_background(&self) {
        let sessions = self.take_all_terminals();
        if sessions.is_empty() {
            return;
        }
        let handle = std::thread::spawn(move || close_sessions(&sessions));
        let mut closing = self.closing_terminals.lock_recover();
        closing.retain(|handle| !handle.is_finished());
        closing.push(handle);
    }

    fn take_all_terminals(&self) -> Vec<Arc<TerminalSession>> {
        let taken: Vec<_> = self.terminals.lock_recover().drain().collect();
        self.acted_terminals.lock_recover().clear();
        taken.into_iter().map(|(_, session)| session).collect()
    }

    /// Supported shells installed on this OS (ADR-0016 allowlist).
    pub fn available_shells(&self) -> Vec<AvailableShell> {
        oxide_platform::terminal::available_shells()
    }

    /// Persisted Terminal shell and user-config loading preferences.
    pub fn terminal_settings(&self) -> Result<TerminalSettings> {
        use rusqlite::OptionalExtension as _;
        let db = self.db.lock_recover();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM app_state WHERE key = 'terminal_settings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = stored else {
            return Ok(TerminalSettings::default());
        };
        let mut settings = serde_json::from_str::<TerminalSettings>(&raw)
            .unwrap_or_else(|_| TerminalSettings::default());
        if !(MIN_SSH_UPLOAD_MAX_MB..=MAX_SSH_UPLOAD_MAX_MB).contains(&settings.ssh_upload_max_mb) {
            settings.ssh_upload_max_mb = DEFAULT_SSH_UPLOAD_MAX_MB;
        }
        if oxide_platform::terminal::is_shell_supported(settings.shell) {
            Ok(settings)
        } else {
            Ok(TerminalSettings::default())
        }
    }

    /// Validates and persists Terminal shell settings in `app_state`.
    pub fn set_terminal_settings(&self, settings: TerminalSettings) -> Result<TerminalSettings> {
        if !oxide_platform::terminal::is_shell_supported(settings.shell) {
            return Err(Error::Terminal(format!(
                "Shell {:?} is not supported or not installed on this OS.",
                settings.shell
            )));
        }
        if !(MIN_SSH_UPLOAD_MAX_MB..=MAX_SSH_UPLOAD_MAX_MB).contains(&settings.ssh_upload_max_mb) {
            return Err(Error::Terminal(format!(
                "SSH upload limit must be between {MIN_SSH_UPLOAD_MAX_MB} and {MAX_SSH_UPLOAD_MAX_MB} MiB."
            )));
        }
        let encoded = serde_json::to_string(&settings)
            .map_err(|error| Error::Terminal(format!("encode terminal settings: {error}")))?;
        let db = self.db.lock_recover();
        db.execute(
            "INSERT INTO app_state (key, value) VALUES ('terminal_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [encoded],
        )?;
        Ok(settings)
    }

    /// Starts a shell with Command blocks in the Project's folder, or in the user's home folder
    /// when `project_id` is `None`; an unknown Project id fails. Starts a process. Core owns the
    /// PTY process until it is explicitly closed, every terminal is closed or Core shuts down.
    pub fn start_block_terminal(&self, project_id: Option<u32>) -> Result<TerminalSummary> {
        let settings = self.terminal_settings()?;
        let cwd = match project_id {
            Some(project_id) => PathBuf::from(self.checkout_path(project_id)?),
            None => self.user_home.clone(),
        };
        // Marked before the shell starts: a failure afterwards would leave a shell nobody owns.
        if let Some(project_id) = project_id {
            self.mark_project_used(project_id)?;
        }
        let id = next_id(&self.next_terminal_id);
        let session = Arc::new(TerminalSession::start(
            id,
            &self.home,
            &cwd,
            Arc::clone(&self.processes),
            Arc::clone(&self.known_projects),
            settings.shell,
            settings.load_user_config,
        )?);
        let summary = session.summary.clone();
        self.terminals.lock_recover().insert(id, session);
        Ok(summary)
    }

    pub(crate) fn register_ssh_terminal(
        &self,
        ssh: TerminalSshHost,
        cwd: &str,
        channel: russh::Channel<russh::client::Msg>,
        runtime: &tokio::runtime::Handle,
        ssh_manager: Arc<crate::ssh_transport::SshManager>,
    ) -> TerminalSummary {
        let id = next_id(&self.next_terminal_id);
        let session = Arc::new(TerminalSession::start_ssh(
            id,
            ssh,
            cwd,
            Arc::clone(&self.known_projects),
            channel,
            runtime,
            ssh_manager,
        ));
        let summary = session.summary.clone();
        self.terminals.lock_recover().insert(id, session);
        summary
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_ssh_persistent_terminal(
        &self,
        ssh: TerminalSshHost,
        remote_session_id: String,
        cwd: &str,
        initial_foreground: Vec<String>,
        initial_status: Option<oxide_remote::protocol::RemoteTerminalStatus>,
        remote_client: Arc<crate::remote_daemon::RemoteSshClient>,
        sink_rx: tokio::sync::mpsc::UnboundedReceiver<crate::remote_daemon::SessionSinkEvent>,
        replay_bytes: Vec<u8>,
        runtime: &tokio::runtime::Handle,
        ssh_manager: Arc<crate::ssh_transport::SshManager>,
    ) -> TerminalSummary {
        let id = next_id(&self.next_terminal_id);
        let session = Arc::new(TerminalSession::start_ssh_persistent(
            id,
            ssh,
            remote_session_id,
            cwd,
            initial_foreground,
            initial_status,
            Arc::clone(&self.known_projects),
            remote_client,
            sink_rx,
            replay_bytes,
            runtime,
            ssh_manager,
        ));
        let summary = session.summary.clone();
        self.terminals.lock_recover().insert(id, session);
        summary
    }

    /// Subscribes to out-of-band `oxide-remote` foreground process and OSC 7501 status updates.
    pub fn subscribe_terminal_remote_events(
        &self,
        terminal_id: u32,
    ) -> Result<Receiver<RemoteTerminalEvent>> {
        Ok(self.terminal(terminal_id)?.subscribe_remote_events())
    }

    /// Where the Terminal is now: its folder, its Project and, outside every Project, the Git
    /// repository it is in.
    pub fn terminal_place(&self, terminal_id: u32) -> Result<TerminalPlace> {
        Ok(self.terminal(terminal_id)?.place.current())
    }

    /// The Terminal's place now, then each time it changes, until the Terminal ends.
    pub fn subscribe_terminal_place(&self, terminal_id: u32) -> Result<Receiver<TerminalPlace>> {
        Ok(self.terminal(terminal_id)?.place.subscribe())
    }

    /// The programs still running in the Terminals `terminal_ids` besides their shells, sorted and
    /// without duplicates (unknown and ended Terminals add none), so the app can ask before
    /// closing them ends those programs. Reads the process table once (`ps` on Unix, or over the
    /// SSH exec channel for managed remote Terminals), so call it off the UI thread.
    pub fn terminal_running_programs(&self, terminal_ids: &[u32]) -> Vec<String> {
        let mut local_shells = Vec::new();
        let mut ssh_sessions = Vec::new();
        let mut remote_persistent_programs = Vec::new();
        for &id in terminal_ids {
            let Ok(session) = self.terminal(id) else {
                continue;
            };
            if session.output_ended() {
                continue;
            }
            if let Some(ssh) = session.summary.ssh.clone() {
                if session.summary.remote_session_id.is_some() {
                    remote_persistent_programs.extend(session.remote_foreground_programs());
                } else {
                    ssh_sessions.push((ssh.connection_key, session.remote_shell_info()));
                }
            } else {
                local_shells.push(session.summary.pid);
            }
        }
        let mut programs = if local_shells.is_empty() {
            Vec::new()
        } else {
            oxide_platform::terminal::running_programs(&local_shells)
        };
        programs.extend(remote_persistent_programs);
        for (connection_key, info) in ssh_sessions {
            programs.extend(self.remote_running_programs(&connection_key, &info));
        }
        programs.sort_unstable();
        programs.dedup();
        programs
    }

    fn remote_running_programs(&self, connection_key: &str, info: &RemoteShellInfo) -> Vec<String> {
        const REMOTE_PS_CMD: &str = "LC_ALL=C ps -eo pid=,pgid=,tpgid=,tty=,comm= 2>/dev/null || LC_ALL=C ps -A -o pid=,pgid=,tpgid=,tty=,comm= 2>/dev/null";
        const REMOTE_PS_MAX_BYTES: usize = 256 * 1024;
        const REMOTE_PS_TIMEOUT: Duration = Duration::from_secs(3);

        let Ok(output) = self.exec_ssh_command_bounded(
            connection_key,
            REMOTE_PS_CMD,
            REMOTE_PS_MAX_BYTES,
            REMOTE_PS_TIMEOUT,
        ) else {
            return Vec::new();
        };
        parse_remote_ps_output(&output, info.pid, info.tty.as_deref())
    }

    pub fn close_terminal(&self, terminal_id: u32) -> Result<()> {
        let session = self
            .terminals
            .lock_recover()
            .remove(&terminal_id)
            .ok_or_else(|| Error::Terminal(format!("unknown terminal {terminal_id}")))?;
        self.acted_terminals
            .lock_recover()
            .retain(|(terminal, _)| *terminal != terminal_id);
        session.close();
        Ok(())
    }

    /// Detaches a persistent `oxide-remote` SSH terminal without stopping its remote process.
    /// Returns `Ok(true)` if detached, or `Ok(false)` if the terminal is not a persistent session.
    pub fn detach_terminal(&self, terminal_id: u32) -> Result<bool> {
        let is_persistent = self
            .terminals
            .lock_recover()
            .get(&terminal_id)
            .ok_or_else(|| Error::Terminal(format!("unknown terminal {terminal_id}")))?
            .summary
            .remote_session_id
            .is_some();
        if !is_persistent {
            return Ok(false);
        }
        let session = self
            .terminals
            .lock_recover()
            .remove(&terminal_id)
            .ok_or_else(|| Error::Terminal(format!("unknown terminal {terminal_id}")))?;
        self.acted_terminals
            .lock_recover()
            .retain(|(terminal, _)| *terminal != terminal_id);
        Ok(session.detach())
    }

    /// Opens an `http` or `https` link explicitly clicked by the user in a Terminal.
    pub fn open_terminal_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::terminal_url(url)?);
        Ok(())
    }

    pub fn subscribe_terminal(&self, terminal_id: u32) -> Result<Receiver<Vec<u8>>> {
        Ok(self.terminal(terminal_id)?.subscribe())
    }

    /// Whether a Terminal's shell output has ended (see `TerminalSession::output_ended`).
    pub fn terminal_output_ended(&self, terminal_id: u32) -> Result<bool> {
        Ok(self.terminal(terminal_id)?.output_ended())
    }

    pub fn write_terminal(&self, terminal_id: u32, bytes: &[u8]) -> Result<()> {
        let session = self.terminal(terminal_id)?;
        self.mark_terminal_project_acted_upon(terminal_id)?;
        session.write(bytes)
    }

    pub fn interrupt_terminal(&self, terminal_id: u32) -> Result<()> {
        self.terminal(terminal_id)?.interrupt()
    }

    pub fn run_terminal_block(&self, terminal_id: u32, command: &str, token: &str) -> Result<()> {
        let session = self.terminal(terminal_id)?;
        self.mark_terminal_project_acted_upon(terminal_id)?;
        session.run_block(command, token)
    }

    /// Marks the Project the Terminal is in now acted upon, once per Terminal and Project.
    fn mark_terminal_project_acted_upon(&self, terminal_id: u32) -> Result<()> {
        let Some(project) = self.terminal(terminal_id)?.place.current().project_id else {
            return Ok(());
        };
        let first = self
            .acted_terminals
            .lock_recover()
            .insert((terminal_id, project));
        if !first {
            return Ok(());
        }
        let result = self.mark_project_acted_upon(project);
        if result.is_err() {
            // Not written: the next keystroke tries again.
            self.acted_terminals
                .lock_recover()
                .remove(&(terminal_id, project));
        }
        result
    }

    /// Completes `line` at `cursor` in the folder the terminal's shell is in now.
    pub fn complete_terminal(
        &self,
        terminal_id: u32,
        line: &str,
        cursor: usize,
    ) -> Result<TerminalCompletion> {
        let session = self.terminal(terminal_id)?;
        if session.runs_block() {
            return Ok(TerminalCompletion {
                replacement_index: cursor,
                replacement_length: 0,
                matches: Vec::new(),
            });
        }
        let cwd = session.live_cwd();
        if let Some(ssh) = session.summary.ssh.as_ref() {
            return self.complete_ssh_terminal(&ssh.connection_key, line, cursor, &cwd);
        }
        terminal_completion::complete(&session, line, cursor, &cwd, &self.user_home)
    }

    pub fn resize_terminal(&self, terminal_id: u32, rows: u16, cols: u16) -> Result<()> {
        self.terminal(terminal_id)?.resize(rows, cols)
    }

    pub(crate) fn terminal(&self, id: u32) -> Result<Arc<TerminalSession>> {
        self.terminals
            .lock_recover()
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::Terminal(format!("unknown terminal {id}")))
    }
}

/// Ends the shells together, so their grace periods overlap instead of adding up.
fn close_sessions(sessions: &[Arc<TerminalSession>]) {
    std::thread::scope(|scope| {
        for session in sessions {
            scope.spawn(|| session.close());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_are_read_across_split_reads() {
        let mut markers = ShellMarkers::default();
        assert_eq!(
            markers.push(b"out\x1b]633;Oxide;t1;start\x07error\r\n\x1b]63"),
            vec![]
        );
        assert_eq!(markers.push(b"3;Oxide;t1;end;1;/Users/some;one"), vec![]);
        assert_eq!(
            markers.push(b"\x07\x1b]633;Oxide;prompt;/a;b\x07"),
            vec![
                ShellMarker::End {
                    token: "t1".into(),
                    folder: "/Users/some;one".into()
                },
                ShellMarker::Prompt {
                    folder: "/a;b".into()
                },
            ]
        );
    }

    #[test]
    fn only_end_and_prompt_markers_are_read_and_an_unfinished_one_is_dropped_past_8_kib() {
        let mut markers = ShellMarkers::default();
        // start, complete, a printed closed and unknown markers, and an end without its folder, are not Core's.
        assert_eq!(
            markers.push(
                b"\x1b]633;Oxide;t1;start\x07\x1b]633;Oxide;complete;7;e30=\x07\x1b]633;Oxide;closed\x07\x1b]633;Oxide;t1;end;0\x07\x1b]633;Oxide;t1;other;1;/a\x07"
            ),
            vec![]
        );
        // A marker that never ends is kept while it can still end, then dropped past the limit.
        let mut unfinished = b"\x1b]633;Oxide;prompt;".to_vec();
        unfinished.resize(ShellMarkers::LIMIT + 1, b'x');
        assert_eq!(markers.push(&unfinished), vec![]);
        assert_eq!(
            markers.push(b"\x1b]633;Oxide;prompt;/a\x07"),
            vec![ShellMarker::Prompt {
                folder: "/a".into()
            }]
        );
    }

    fn state(token: Option<&str>) -> OutputState {
        OutputState {
            subscribers: Arc::default(),
            cwd: Arc::new(Mutex::new("start".into())),
            block_token: Arc::new(Mutex::new(token.map(str::to_string))),
            is_ssh: false,
            remote_info: Arc::default(),
            place: Arc::new(PlaceTracker::new("start", Arc::default())),
            branch: Arc::new(BranchTracker::new("start")),
        }
    }

    #[test]
    fn parse_remote_ps_output_filters_by_foreground_tty_and_shell_pid() {
        let ps = "\
  100   100   100 pts/7    -zsh\n\
  201   201   201 /dev/pts/7 /usr/local/bin/claude\n\
  301   301   301 pts/8    vim\n\
  401   401   500 pts/7    node\n\
  501   501   501 ?        sshd\n";
        assert_eq!(
            parse_remote_ps_output(ps, Some(100), Some("pts/7")),
            vec!["claude".to_string()]
        );
    }

    #[test]
    fn only_the_running_block_or_a_prompt_outside_one_moves_the_folder() {
        let here = std::env::temp_dir().to_string_lossy().into_owned();
        let end = |token: &str, folder: &str| ShellMarker::End {
            token: token.into(),
            folder: folder.into(),
        };
        let prompt = |folder: &str| ShellMarker::Prompt {
            folder: folder.into(),
        };
        let state = state(Some("mine"));
        let cwd = || state.cwd.lock_recover().clone();
        // A program inside the block prints markers: neither moves the folder.
        follow(&state, end("other", &here));
        follow(&state, prompt(&here));
        assert_eq!(cwd(), "start");
        // A folder that is relative or does not exist is not one the shell is in.
        follow(&state, end("mine", "/no/such/oxide/folder"));
        assert_eq!(cwd(), "start");
        // The block's end counts once; then a prompt outside a block counts.
        let state = self::state(Some("mine"));
        let cwd = || state.cwd.lock_recover().clone();
        follow(&state, end("mine", &here));
        assert_eq!(cwd(), here);
        assert_eq!(*state.block_token.lock_recover(), None);
        follow(&state, end("mine", "/"));
        assert_eq!(cwd(), here);
        let root = std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        follow(&state, prompt(&root));
        assert_eq!(cwd(), root);
    }

    #[test]
    fn a_project_added_while_a_block_runs_regroups_the_terminal_at_once() {
        use crate::place::KnownProject;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_string_lossy().into_owned();
        let projects = KnownProjects::default();
        let state = OutputState {
            place: Arc::new(PlaceTracker::new(&folder, Arc::clone(&projects))),
            ..state(Some("mine"))
        };
        assert_eq!(state.place.current().project_id, None);

        // The shell has not moved and its block still runs, but the new Project holds its folder.
        *projects.lock_recover() = Arc::new(vec![KnownProject {
            id: 7,
            root: dir.path().canonicalize().unwrap(),
        }]);
        state.place.refresh();

        assert_eq!(state.place.current().project_id, Some(7));
        assert_eq!(state.block_token.lock_recover().as_deref(), Some("mine"));
    }

    fn written(pending: Vec<Pending<u32>>) -> Vec<(String, Option<u32>)> {
        pending
            .into_iter()
            .map(|(input, reply)| (String::from_utf8(input).unwrap(), reply))
            .collect()
    }

    #[test]
    fn a_block_is_typed_a_line_per_prompt_and_input_after_it_waits_behind_it() {
        let mut gate = InputGate::default();
        // Before any prompt, keystrokes go through: startup files may ask a question.
        assert_eq!(
            written(gate.admit(b"y\n".to_vec(), false, 1)),
            [("y\n".into(), Some(1))]
        );
        assert!(written(gate.admit(b"one\ntwo\nrun\n".to_vec(), true, 2)).is_empty());
        assert!(written(gate.admit(b"typed".to_vec(), false, 3)).is_empty());

        assert_eq!(written(gate.prompt()), [("one\n".into(), None)]);
        assert_eq!(written(gate.prompt()), [("two\n".into(), None)]);
        // The block's reply goes with its last line; what waited behind it follows.
        assert_eq!(
            written(gate.prompt()),
            [("run\n".into(), Some(2)), ("typed".into(), Some(3))]
        );
        assert!(!gate.holds());
        // The block runs now: the next one waits for the prompt after it.
        assert!(written(gate.admit(b"next\n".to_vec(), true, 4)).is_empty());
        assert_eq!(written(gate.prompt()), [("next\n".into(), Some(4))]);
    }

    #[test]
    fn a_shell_that_marks_no_prompt_gets_its_block_after_the_wait_until_it_marks_one_again() {
        let mut gate = InputGate::default();
        assert!(written(gate.admit(b"one\nrun\n".to_vec(), true, 1)).is_empty());
        assert_eq!(
            written(gate.give_up()),
            [("one\n".into(), None), ("run\n".into(), Some(1))]
        );
        assert_eq!(
            written(gate.admit(b"next\n".to_vec(), true, 2)),
            [("next\n".into(), Some(2))]
        );
        // A prompt again: blocks wait for prompts again.
        assert!(written(gate.prompt()).is_empty());
        assert_eq!(
            written(gate.admit(b"a\nb\n".to_vec(), true, 3)),
            [("a\n".into(), None)]
        );
        assert!(gate.holds());
    }

    #[test]
    fn a_line_typed_at_the_prompt_makes_the_next_block_wait_for_the_prompt_after_it() {
        let mut gate = InputGate::default();
        assert!(written(gate.prompt()).is_empty());
        assert_eq!(
            written(gate.admit(b"sleep 10\r".to_vec(), false, 1)),
            [("sleep 10\r".into(), Some(1))]
        );
        assert!(written(gate.admit(b"run\n".to_vec(), true, 2)).is_empty());
        assert_eq!(written(gate.prompt()), [("run\n".into(), Some(2))]);
    }

    #[test]
    fn stopping_a_block_that_waits_drops_it_and_what_waits_behind_it() {
        let mut gate = InputGate::default();
        assert!(written(gate.admit(b"one\nrun\n".to_vec(), true, 1)).is_empty());
        assert!(written(gate.admit(b"typed".to_vec(), false, 2)).is_empty());
        assert_eq!(gate.cancel(), [1, 2]);
        assert!(!gate.holds());
        assert!(written(gate.prompt()).is_empty());
    }

    /// Every line of the block waits for a prompt of its own, so the shell cannot have read it all
    /// when the stop, next on the same channel, arrives.
    #[test]
    fn stopping_a_waiting_block_answers_that_it_was_stopped() {
        for stop in [
            TerminalSession::interrupt as fn(&TerminalSession) -> Result<()>,
            |session| session.write(b"\x03"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let session = TerminalSession::start(
                1,
                home.path(),
                home.path(),
                Arc::new(ProcessRegistry::open(home.path().join("pids.json"))),
                KnownProjects::default(),
                ShellKind::Default,
                false,
            )
            .unwrap();
            let (reply, result) = bounded(1);
            let block = SessionCommand::Block(b"\n".repeat(200), reply);
            assert!(session.commands.send(block).is_ok());

            stop(&session).unwrap();

            let error = input_error(result.recv().unwrap().unwrap_err());
            assert!(matches!(error, Error::CommandBlockStopped), "{error}");
            session.close();
        }
    }

    #[test]
    fn a_stopped_block_is_told_apart_from_a_failed_write() {
        assert!(matches!(
            input_error(std::io::Error::other(Error::CommandBlockStopped)),
            Error::CommandBlockStopped
        ));
        assert_eq!(
            input_error(std::io::Error::other("broken pipe")).to_string(),
            "terminal error: write terminal input: broken pipe"
        );
    }

    #[test]
    fn the_output_ends_by_closing_every_view_channel_not_by_a_marker() {
        let state = state(None);
        let early = state.subscribers.lock_recover().subscribe();
        let output = b"out\x1b]633;Oxide;closed\x07".to_vec();

        let (prompts, _writer) = unbounded();
        read_output(
            Box::new(std::io::Cursor::new(output.clone())),
            &state,
            &prompts,
        );

        // What the shell printed arrives unchanged, a fake marker included, and nothing after it.
        assert_eq!(early.recv().unwrap(), output);
        assert!(matches!(early.recv(), Err(crossbeam_channel::RecvError)));
        // A view that subscribes once the output has ended sees its end at once.
        let late = state.subscribers.lock_recover().subscribe();
        assert!(late.recv().is_err());
    }

    #[test]
    fn a_view_dropped_for_falling_behind_is_not_the_end_of_the_output() {
        let state = state(None);
        let slow = state.subscribers.lock_recover().subscribe();
        for _ in 0..=VIEW_BUFFER {
            deliver(&state.subscribers, b"x");
        }
        // Its channel ends once it has read what it was given, but the shell's output goes on.
        while slow.recv().is_ok() {}
        assert!(!state.subscribers.lock_recover().ended);
        let (prompts, _writer) = unbounded();
        read_output(Box::new(std::io::Cursor::new(Vec::new())), &state, &prompts);
        assert!(state.subscribers.lock_recover().ended);
    }

    #[test]
    fn a_pty_child_without_a_pid_fails_the_start() {
        assert!(matches!(require_pid(None), Err(Error::Terminal(_))));
        assert!(matches!(require_pid(Some(0)), Err(Error::Terminal(_))));
        assert_eq!(require_pid(Some(4242)).unwrap(), 4242);
    }
}
