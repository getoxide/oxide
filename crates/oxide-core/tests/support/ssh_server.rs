//! Deterministic in-process loopback SSHv2 + SFTP test server for macOS, Linux, and Windows.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test fixture: a failed setup or server error is a test failure"
)]

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Handler, Msg, Server as _, Session};
use russh::{Channel, ChannelId, Pty};
use russh_sftp::protocol::{
    Attrs, FileAttributes, Handle, Name, SftpHandle, Status, StatusCode, Version,
};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast};

pub type ExecResponder = Arc<dyn Fn(&str) -> Vec<u8> + Send + Sync>;
pub type InProcessRemoteStdio = Arc<dyn Fn(std::net::TcpStream) + Send + Sync>;

#[derive(Clone, Debug, Default)]
pub struct ExecStatusResponse {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_status: u32,
}

pub type ExecStatusResponder = Arc<dyn Fn(&str) -> ExecStatusResponse + Send + Sync>;

#[derive(Clone)]
pub struct TestSshServerConfig {
    pub host_key: PrivateKey,
    pub expected_user: String,
    pub expected_password: Option<String>,
    pub accepted_pubkeys: Vec<PublicKey>,
    pub allow_direct_tcpip: bool,
    pub uname_output: Option<String>,
    pub remote_daemon: Option<(PathBuf, PathBuf)>,
    pub in_process_stdio: Option<InProcessRemoteStdio>,
    pub exec_responder: Option<ExecResponder>,
    pub exec_status_responder: Option<ExecStatusResponder>,
}

impl TestSshServerConfig {
    pub fn new(user: impl Into<String>) -> Self {
        let host_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        Self {
            host_key,
            expected_user: user.into(),
            expected_password: None,
            accepted_pubkeys: Vec::new(),
            allow_direct_tcpip: false,
            uname_output: None,
            remote_daemon: None,
            in_process_stdio: None,
            exec_responder: None,
            exec_status_responder: None,
        }
    }

    pub fn with_uname(mut self, uname: impl Into<String>) -> Self {
        self.uname_output = Some(uname.into());
        self
    }

    pub fn with_remote_daemon(mut self, bin_path: PathBuf, socket_path: PathBuf) -> Self {
        self.remote_daemon = Some((bin_path, socket_path));
        self
    }

    pub fn with_in_process_remote_stdio(mut self, handler: InProcessRemoteStdio) -> Self {
        self.in_process_stdio = Some(handler);
        self
    }

    pub fn with_password(mut self, password: impl Into<String>) -> Self {
        self.expected_password = Some(password.into());
        self
    }

    pub fn with_pubkey(mut self, pubkey: PublicKey) -> Self {
        self.accepted_pubkeys.push(pubkey);
        self
    }

    pub fn with_direct_tcpip(mut self, allow: bool) -> Self {
        self.allow_direct_tcpip = allow;
        self
    }

    pub fn with_exec_responder(
        mut self,
        responder: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
    ) -> Self {
        self.exec_responder = Some(Arc::new(responder));
        self
    }

    pub fn with_exec_status_responder(
        mut self,
        responder: impl Fn(&str) -> ExecStatusResponse + Send + Sync + 'static,
    ) -> Self {
        self.exec_status_responder = Some(Arc::new(responder));
        self
    }
}

pub struct TestSshServer {
    addr: SocketAddr,
    host_public_key: PublicKey,
    auth_count: Arc<AtomicUsize>,
    connection_count: Arc<AtomicUsize>,
    channel_count: Arc<AtomicUsize>,
    sftp_entries: Arc<Mutex<HashMap<String, SftpEntry>>>,
    shutdown_tx: broadcast::Sender<()>,
    runtime: Arc<tokio::runtime::Runtime>,
}

#[derive(Clone, Debug)]
pub enum SftpEntry {
    Dir {
        permissions: u32,
        uid: u32,
    },
    File {
        data: Vec<u8>,
        permissions: u32,
        uid: u32,
    },
    Symlink {
        target: String,
        uid: u32,
    },
}

impl SftpEntry {
    fn to_attrs(&self) -> FileAttributes {
        match self {
            Self::Dir { permissions, uid } => FileAttributes {
                uid: Some(*uid),
                permissions: Some(0o040000 | (*permissions & 0o7777)),
                ..Default::default()
            },
            Self::File {
                data,
                permissions,
                uid,
            } => FileAttributes {
                size: Some(data.len() as u64),
                uid: Some(*uid),
                permissions: Some(0o100000 | (*permissions & 0o7777)),
                ..Default::default()
            },
            Self::Symlink { uid, .. } => FileAttributes {
                uid: Some(*uid),
                permissions: Some(0o120777),
                ..Default::default()
            },
        }
    }
}

fn default_sftp_entries() -> HashMap<String, SftpEntry> {
    let mut map = HashMap::new();
    for dir in ["/", "/home", "/home/test", "/etc"] {
        map.insert(
            dir.to_owned(),
            SftpEntry::Dir {
                permissions: 0o755,
                uid: 1000,
            },
        );
    }
    map.insert(
        "/tmp".to_owned(),
        SftpEntry::Dir {
            permissions: 0o1777,
            uid: 0,
        },
    );
    map.insert(
        "/etc/passwd".to_owned(),
        SftpEntry::File {
            data: b"root:x:0:0:root:/root:/bin/sh\n".to_vec(),
            permissions: 0o644,
            uid: 0,
        },
    );
    map
}

impl TestSshServer {
    pub fn start(config: TestSshServerConfig) -> Self {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        let host_public_key = config.host_key.public_key().clone();
        let auth_count = Arc::new(AtomicUsize::new(0));
        let connection_count = Arc::new(AtomicUsize::new(0));
        let channel_count = Arc::new(AtomicUsize::new(0));
        let sftp_entries = Arc::new(Mutex::new(default_sftp_entries()));
        let (shutdown_tx, _) = broadcast::channel(4);

        let russh_cfg = Arc::new(russh::server::Config {
            keys: vec![config.host_key.clone()],
            ..Default::default()
        });

        let addr = runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mut srv = SshTestServerFactory {
                config: Arc::new(config),
                auth_count: Arc::clone(&auth_count),
                connection_count: Arc::clone(&connection_count),
                channel_count: Arc::clone(&channel_count),
                sftp_entries: Arc::clone(&sftp_entries),
                shutdown_tx: shutdown_tx.clone(),
            };
            let mut shutdown_rx = shutdown_tx.subscribe();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = shutdown_rx.recv() => break,
                        accepted = listener.accept() => {
                            let Ok((socket, peer)) = accepted else { break };
                            let handler = srv.new_client(Some(peer));
                            let cfg = Arc::clone(&russh_cfg);
                            let mut conn_shutdown = srv.shutdown_tx.subscribe();
                            tokio::spawn(async move {
                                let session = russh::server::run_stream(cfg, socket, handler);
                                tokio::select! {
                                    _ = session => {}
                                    _ = conn_shutdown.recv() => {}
                                }
                            });
                        }
                    }
                }
            });
            addr
        });

        Self {
            addr,
            host_public_key,
            auth_count,
            connection_count,
            channel_count,
            sftp_entries,
            shutdown_tx,
            runtime,
        }
    }

    pub fn seed_dir(&self, path: &str) {
        self.runtime.block_on(async {
            let mut entries = self.sftp_entries.lock().await;
            entries.insert(
                normalize_posix_path(path),
                SftpEntry::Dir {
                    permissions: 0o755,
                    uid: 1000,
                },
            );
        });
    }

    pub fn seed_file(&self, path: &str, bytes: &[u8], mode: Option<u32>) {
        let mode = mode.unwrap_or(0o644) & 0o7777;
        self.runtime.block_on(async {
            let mut entries = self.sftp_entries.lock().await;
            entries.insert(
                normalize_posix_path(path),
                SftpEntry::File {
                    data: bytes.to_vec(),
                    permissions: mode,
                    uid: 1000,
                },
            );
        });
    }

    pub fn seed_symlink(&self, link_path: &str, target: &str) {
        self.runtime.block_on(async {
            let mut entries = self.sftp_entries.lock().await;
            entries.insert(
                normalize_posix_path(link_path),
                SftpEntry::Symlink {
                    target: target.to_owned(),
                    uid: 1000,
                },
            );
        });
    }

    pub fn read_remote_file(&self, path: &str) -> Option<(Vec<u8>, u32)> {
        self.runtime.block_on(async {
            let entries = self.sftp_entries.lock().await;
            let entry = entries.get(&normalize_posix_path(path))?;
            match entry {
                SftpEntry::File {
                    data, permissions, ..
                } => Some((data.clone(), 0o100000 | (*permissions & 0o7777))),
                _ => None,
            }
        })
    }

    #[allow(dead_code)]
    pub fn sftp_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.runtime.block_on(async {
            let entries = self.sftp_entries.lock().await;
            match entries.get(path) {
                Some(SftpEntry::File { data, .. }) => Some(data.clone()),
                _ => None,
            }
        })
    }

    pub fn remote_exists(&self, path: &str) -> bool {
        self.runtime.block_on(async {
            self.sftp_entries
                .lock()
                .await
                .contains_key(&normalize_posix_path(path))
        })
    }

    #[allow(dead_code)]
    pub fn sftp_permissions(&self, path: &str) -> Option<u32> {
        self.runtime.block_on(async {
            let entries = self.sftp_entries.lock().await;
            entries.get(path).and_then(|entry| match entry {
                SftpEntry::Dir { permissions, .. } | SftpEntry::File { permissions, .. } => {
                    Some(*permissions)
                }
                SftpEntry::Symlink { .. } => None,
            })
        })
    }

    #[allow(dead_code)]
    pub fn insert_sftp_symlink(&self, path: &str, target: &str, uid: u32) {
        self.runtime.block_on(async {
            self.sftp_entries.lock().await.insert(
                path.to_owned(),
                SftpEntry::Symlink {
                    target: target.to_owned(),
                    uid,
                },
            );
        });
    }

    #[allow(dead_code)]
    pub fn insert_sftp_dir(&self, path: &str, permissions: u32, uid: u32) {
        self.runtime.block_on(async {
            self.sftp_entries
                .lock()
                .await
                .insert(path.to_owned(), SftpEntry::Dir { permissions, uid });
        });
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn host_public_key(&self) -> &PublicKey {
        &self.host_public_key
    }

    pub fn auth_count(&self) -> usize {
        self.auth_count.load(Ordering::SeqCst)
    }

    pub fn connection_count(&self) -> usize {
        self.connection_count.load(Ordering::SeqCst)
    }

    pub fn channel_count(&self) -> usize {
        self.channel_count.load(Ordering::SeqCst)
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(()).ok();
    }
}

impl Drop for TestSshServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct SshTestServerFactory {
    config: Arc<TestSshServerConfig>,
    auth_count: Arc<AtomicUsize>,
    connection_count: Arc<AtomicUsize>,
    channel_count: Arc<AtomicUsize>,
    sftp_entries: Arc<Mutex<HashMap<String, SftpEntry>>>,
    shutdown_tx: broadcast::Sender<()>,
}

impl russh::server::Server for SshTestServerFactory {
    type Handler = SshTestHandler;

    fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> Self::Handler {
        self.connection_count.fetch_add(1, Ordering::SeqCst);
        SshTestHandler {
            config: Arc::clone(&self.config),
            auth_count: Arc::clone(&self.auth_count),
            channel_count: Arc::clone(&self.channel_count),
            sftp_entries: Arc::clone(&self.sftp_entries),
            channels: HashMap::new(),
            shell_channels: HashSet::new(),
        }
    }
}

struct SshTestHandler {
    config: Arc<TestSshServerConfig>,
    auth_count: Arc<AtomicUsize>,
    channel_count: Arc<AtomicUsize>,
    sftp_entries: Arc<Mutex<HashMap<String, SftpEntry>>>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    shell_channels: HashSet<ChannelId>,
}

impl Handler for SshTestHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == self.config.expected_user
            && self
                .config
                .expected_password
                .as_deref()
                .is_some_and(|expected| expected == password)
        {
            self.auth_count.fetch_add(1, Ordering::SeqCst);
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if user == self.config.expected_user
            && self
                .config
                .accepted_pubkeys
                .iter()
                .any(|accepted| accepted.to_bytes().ok() == key.public_key.to_bytes().ok())
        {
            self.auth_count.fetch_add(1, Ordering::SeqCst);
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channel_count.fetch_add(1, Ordering::SeqCst);
        let id = channel.id();
        self.channels.insert(id, channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.config.allow_direct_tcpip {
            return Ok(());
        }
        let target = format!("{host_to_connect}:{port_to_connect}");
        let Ok(mut upstream) = tokio::net::TcpStream::connect(&target).await else {
            return Ok(());
        };
        reply.accept().await;
        let mut stream = channel.into_stream();
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream)
                .await
                .ok();
            let _ = upstream.shutdown().await.ok();
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.shell_channels.insert(channel);
        session.channel_success(channel)?;
        session.data(channel, b"ready\r\n".as_slice())?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.shell_channels.contains(&channel) {
            // Echo raw bytes back untouched so Kitty keyboard, OSC 633/7501/52, truecolor, and
            // alt-screen sequences can be verified end-to-end.
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }

    #[allow(
        clippy::disallowed_methods,
        clippy::let_underscore_must_use,
        reason = "test fixture spawns the local oxide-remote binary for loopback SSH testing"
    )]
    async fn exec_request(
        &mut self,
        channel_id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data).trim().to_owned();
        if cmd == "uname -s -m" {
            if let Some(uname) = &self.config.uname_output {
                session.channel_success(channel_id)?;
                session.data(channel_id, format!("{uname}\n").into_bytes())?;
                session.exit_status_request(channel_id, 0)?;
                session.eof(channel_id)?;
                session.close(channel_id)?;
                return Ok(());
            }
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        if cmd == ".oxide/remote/oxide-remote version" {
            if self.config.in_process_stdio.is_some() {
                let ver = format!("oxide-remote {}\n", env!("CARGO_PKG_VERSION"));
                session.channel_success(channel_id)?;
                session.data(channel_id, ver.into_bytes())?;
                session.exit_status_request(channel_id, 0)?;
                session.eof(channel_id)?;
                session.close(channel_id)?;
                return Ok(());
            }
            if let Some((bin, _)) = &self.config.remote_daemon
                && let Ok(output) = std::process::Command::new(bin).arg("version").output()
            {
                session.channel_success(channel_id)?;
                session.data(channel_id, output.stdout)?;
                let code = output.status.code().unwrap_or(1) as u32;
                session.exit_status_request(channel_id, code)?;
                session.eof(channel_id)?;
                session.close(channel_id)?;
                return Ok(());
            }
            session.channel_success(channel_id)?;
            session.exit_status_request(channel_id, 127)?;
            session.eof(channel_id)?;
            session.close(channel_id)?;
            return Ok(());
        }
        if cmd == ".oxide/remote/oxide-remote stdio" {
            if let Some(handler) = self.config.in_process_stdio.clone()
                && let Some(channel) = self.channels.remove(&channel_id)
            {
                session.channel_success(channel_id)?;
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap();
                let client_tcp = std::net::TcpStream::connect(addr).unwrap();
                let (server_tcp, _) = listener.accept().unwrap();
                std::thread::spawn(move || {
                    handler(server_tcp);
                });
                let mut client_write = client_tcp.try_clone().unwrap();
                let mut client_read = client_tcp;
                let stream = channel.into_stream();
                tokio::spawn(async move {
                    let (mut ssh_read, mut ssh_write) = tokio::io::split(stream);
                    let (tx_out, mut rx_out) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
                    std::thread::spawn(move || {
                        use std::io::Read as _;
                        let mut buf = [0u8; 16 * 1024];
                        while let Ok(n) = client_read.read(&mut buf) {
                            if n == 0 {
                                break;
                            }
                            if tx_out.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    });
                    let (tx_in, rx_in) = std::sync::mpsc::channel::<Vec<u8>>();
                    std::thread::spawn(move || {
                        use std::io::Write as _;
                        while let Ok(bytes) = rx_in.recv() {
                            if client_write.write_all(&bytes).is_err()
                                || client_write.flush().is_err()
                            {
                                break;
                            }
                        }
                    });
                    let write_task = tokio::spawn(async move {
                        while let Some(bytes) = rx_out.recv().await {
                            if ssh_write.write_all(&bytes).await.is_err() {
                                break;
                            }
                            let _ = ssh_write.flush().await;
                        }
                    });
                    let mut buf = [0u8; 16 * 1024];
                    loop {
                        use tokio::io::AsyncReadExt as _;
                        match ssh_read.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if tx_in.send(buf[..n].to_vec()).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    drop(tx_in);
                    let _ = write_task.await;
                });
                return Ok(());
            }
            if let Some((bin, sock)) = self.config.remote_daemon.clone()
                && let Some(channel) = self.channels.remove(&channel_id)
            {
                session.channel_success(channel_id)?;
                let mut child = std::process::Command::new(&bin)
                    .arg("stdio")
                    .arg("--socket")
                    .arg(&sock)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut child_stdin = child.stdin.take().unwrap();
                let mut child_stdout = child.stdout.take().unwrap();
                let stream = channel.into_stream();
                tokio::spawn(async move {
                    let (mut ssh_read, mut ssh_write) = tokio::io::split(stream);
                    let (tx_out, mut rx_out) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
                    std::thread::spawn(move || {
                        use std::io::Read as _;
                        let mut buf = [0u8; 16 * 1024];
                        while let Ok(n) = child_stdout.read(&mut buf) {
                            if n == 0 {
                                break;
                            }
                            if tx_out.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    });
                    let (tx_in, rx_in) = std::sync::mpsc::channel::<Vec<u8>>();
                    std::thread::spawn(move || {
                        use std::io::Write as _;
                        while let Ok(bytes) = rx_in.recv() {
                            if child_stdin.write_all(&bytes).is_err()
                                || child_stdin.flush().is_err()
                            {
                                break;
                            }
                        }
                    });
                    let write_task = tokio::spawn(async move {
                        while let Some(bytes) = rx_out.recv().await {
                            if ssh_write.write_all(&bytes).await.is_err() {
                                break;
                            }
                            let _ = ssh_write.flush().await;
                        }
                    });
                    let mut buf = [0u8; 16 * 1024];
                    loop {
                        use tokio::io::AsyncReadExt as _;
                        match ssh_read.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if tx_in.send(buf[..n].to_vec()).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    drop(tx_in);
                    let _ = write_task.await;
                    let _ = child.kill();
                    let _ = child.wait();
                });
                return Ok(());
            }
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        if let Some(responder) = &self.config.exec_status_responder {
            session.channel_success(channel_id)?;
            let raw = String::from_utf8_lossy(data);
            let res = responder(&raw);
            if !res.stdout.is_empty() {
                session.data(channel_id, res.stdout)?;
            }
            if !res.stderr.is_empty() {
                session.extended_data(channel_id, 1, res.stderr)?;
            }
            session.exit_status_request(channel_id, res.exit_status)?;
            session.eof(channel_id)?;
            session.close(channel_id)?;
            return Ok(());
        }
        if let Some(responder) = &self.config.exec_responder {
            session.channel_success(channel_id)?;
            let raw = String::from_utf8_lossy(data);
            let out = responder(&raw);
            if !out.is_empty() {
                session.data(channel_id, out)?;
            }
            session.eof(channel_id)?;
            session.close(channel_id)?;
            return Ok(());
        }
        session.channel_failure(channel_id)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp"
            && let Some(channel) = self.channels.remove(&channel_id)
        {
            session.channel_success(channel_id)?;
            let handler = MemorySftpHandler {
                entries: Arc::clone(&self.sftp_entries),
                dir_handles: HashMap::new(),
                next_handle: 1,
            };
            russh_sftp::server::run(channel.into_stream(), handler).await;
            return Ok(());
        }
        session.channel_failure(channel_id)?;
        Ok(())
    }
}

fn normalize_posix_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let abs = raw.starts_with('/');
    if !abs {
        parts.extend(["home", "test"]);
    }
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn resolve_sftp_path(entries: &HashMap<String, SftpEntry>, raw: &str) -> String {
    let mut cur = if raw.is_empty() || raw == "." {
        "/home/test".to_owned()
    } else {
        normalize_posix_path(raw)
    };
    for _ in 0..8 {
        if let Some(SftpEntry::Symlink { target, .. }) = entries.get(&cur) {
            if target.starts_with('/') {
                cur = normalize_posix_path(target);
            } else {
                let parent = cur
                    .rsplit_once('/')
                    .map_or("/", |(p, _)| if p.is_empty() { "/" } else { p });
                cur = normalize_posix_path(&format!("{parent}/{target}"));
            }
        } else {
            break;
        }
    }
    cur
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

struct MemorySftpHandler {
    entries: Arc<Mutex<HashMap<String, SftpEntry>>>,
    dir_handles: HashMap<String, (String, bool)>,
    next_handle: u64,
}

impl russh_sftp::server::Handler for MemorySftpHandler {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let entries = self.entries.lock().await;
        let resolved = resolve_sftp_path(&entries, &path);
        Ok(Name {
            id,
            files: vec![russh_sftp::protocol::File::new(
                resolved,
                FileAttributes::default(),
            )],
        })
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: russh_sftp::protocol::OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut entries = self.entries.lock().await;
        let key = resolve_sftp_path(&entries, &filename);
        let create = pflags.contains(russh_sftp::protocol::OpenFlags::CREATE);
        let excl = pflags.contains(russh_sftp::protocol::OpenFlags::EXCLUDE);
        let truncate = pflags.contains(russh_sftp::protocol::OpenFlags::TRUNCATE);
        if excl && entries.contains_key(&key) {
            return Err(StatusCode::Failure);
        }
        if !entries.contains_key(&key) {
            if !create {
                return Err(StatusCode::NoSuchFile);
            }
            let mode = attrs.permissions.unwrap_or(0o644) & 0o7777;
            entries.insert(
                key.clone(),
                SftpEntry::File {
                    data: Vec::new(),
                    permissions: mode,
                    uid: 1000,
                },
            );
        } else if truncate && let Some(SftpEntry::File { data: buf, .. }) = entries.get_mut(&key) {
            buf.clear();
        }
        Ok(Handle {
            id,
            handle: format!("file:{key}").into_bytes().into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.entries.lock().await;
        let key = String::from_utf8_lossy(handle.as_bytes());
        let key = key.strip_prefix("file:").unwrap_or(&key);
        let Some(entry) = entries.get_mut(key) else {
            return Err(StatusCode::NoSuchFile);
        };
        let SftpEntry::File { data: buf, .. } = entry else {
            return Err(StatusCode::Failure);
        };
        let off = offset as usize;
        if buf.len() < off + data.len() {
            buf.resize(off + data.len(), 0);
        }
        buf[off..off + data.len()].copy_from_slice(&data);
        Ok(ok_status(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<russh_sftp::protocol::Data, Self::Error> {
        let entries = self.entries.lock().await;
        let key = String::from_utf8_lossy(handle.as_bytes());
        let key = key.strip_prefix("file:").unwrap_or(&key);
        let Some(entry) = entries.get(key) else {
            return Err(StatusCode::NoSuchFile);
        };
        let SftpEntry::File { data: buf, .. } = entry else {
            return Err(StatusCode::Failure);
        };
        let start = offset as usize;
        if start >= buf.len() {
            return Err(StatusCode::Eof);
        }
        let end = (start + len as usize).min(buf.len());
        Ok(russh_sftp::protocol::Data {
            id,
            data: buf[start..end].to_vec(),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let entries = self.entries.lock().await;
        let resolved = resolve_sftp_path(&entries, &path);
        let Some(entry) = entries.get(&resolved) else {
            return Err(StatusCode::NoSuchFile);
        };
        Ok(Attrs {
            id,
            attrs: entry.to_attrs(),
        })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let entries = self.entries.lock().await;
        let norm = normalize_posix_path(&path);
        let Some(entry) = entries.get(&norm) else {
            return Err(StatusCode::NoSuchFile);
        };
        Ok(Attrs {
            id,
            attrs: entry.to_attrs(),
        })
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.entries.lock().await;
        let resolved = resolve_sftp_path(&entries, &path);
        let Some(entry) = entries.get_mut(&resolved) else {
            return Err(StatusCode::NoSuchFile);
        };
        match entry {
            SftpEntry::Dir { permissions, uid }
            | SftpEntry::File {
                permissions, uid, ..
            } => {
                if let Some(p) = attrs.permissions {
                    *permissions = p & 0o7777;
                }
                if let Some(u) = attrs.uid {
                    *uid = u;
                }
            }
            SftpEntry::Symlink { .. } => {}
        }
        Ok(ok_status(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let key = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let path = key.strip_prefix("file:").unwrap_or(&key).to_owned();
        self.setstat(id, path, attrs).await
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let entries = self.entries.lock().await;
        let resolved = resolve_sftp_path(&entries, &path);
        let Some(entry) = entries.get(&resolved) else {
            return Err(StatusCode::NoSuchFile);
        };
        if !matches!(entry, SftpEntry::Dir { .. }) {
            return Err(StatusCode::Failure);
        }
        let handle = format!("dir:{}", self.next_handle);
        self.next_handle += 1;
        self.dir_handles.insert(handle.clone(), (resolved, false));
        Ok(Handle {
            id,
            handle: handle.into_bytes().into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let key = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let Some((dir_path, done)) = self.dir_handles.get_mut(&key) else {
            return Err(StatusCode::Failure);
        };
        if *done {
            return Err(StatusCode::Eof);
        }
        *done = true;
        let dir_path = dir_path.clone();
        let prefix = if dir_path == "/" {
            "/".to_owned()
        } else {
            format!("{dir_path}/")
        };
        let entries = self.entries.lock().await;
        let mut files = Vec::new();
        for (path, entry) in entries.iter() {
            if let Some(rest) = path.strip_prefix(&prefix)
                && !rest.is_empty()
                && !rest.contains('/')
            {
                files.push(russh_sftp::protocol::File::new(
                    rest.to_owned(),
                    entry.to_attrs(),
                ));
            }
        }
        Ok(Name { id, files })
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.entries.lock().await;
        let norm = normalize_posix_path(&path);
        if entries.contains_key(&norm) {
            return Err(StatusCode::Failure);
        }
        let permissions = attrs.permissions.unwrap_or(0o755) & 0o7777;
        entries.insert(
            norm,
            SftpEntry::Dir {
                permissions,
                uid: 1000,
            },
        );
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        let mut entries = self.entries.lock().await;
        let norm = normalize_posix_path(&path);
        let Some(entry) = entries.get(&norm) else {
            return Err(StatusCode::NoSuchFile);
        };
        if !matches!(entry, SftpEntry::Dir { .. }) {
            return Err(StatusCode::Failure);
        }
        let prefix = format!("{norm}/");
        if entries.keys().any(|k| k.starts_with(&prefix)) {
            return Err(StatusCode::Failure);
        }
        entries.remove(&norm);
        Ok(ok_status(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        let mut entries = self.entries.lock().await;
        let norm = normalize_posix_path(&filename);
        let Some(entry) = entries.get(&norm) else {
            return Err(StatusCode::NoSuchFile);
        };
        if matches!(entry, SftpEntry::Dir { .. }) {
            return Err(StatusCode::Failure);
        }
        entries.remove(&norm);
        Ok(ok_status(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.entries.lock().await;
        let old_norm = normalize_posix_path(&oldpath);
        let new_norm = normalize_posix_path(&newpath);
        let Some(entry) = entries.remove(&old_norm) else {
            return Err(StatusCode::NoSuchFile);
        };
        let is_dir = matches!(entry, SftpEntry::Dir { .. });
        entries.insert(new_norm.clone(), entry);
        if is_dir {
            let old_prefix = format!("{old_norm}/");
            let new_prefix = format!("{new_norm}/");
            let children: Vec<(String, SftpEntry)> = entries
                .iter()
                .filter(|(k, _)| k.starts_with(&old_prefix))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (k, v) in children {
                entries.remove(&k);
                let suffix = k.strip_prefix(&old_prefix).unwrap_or("");
                entries.insert(format!("{new_prefix}{suffix}"), v);
            }
        }
        Ok(ok_status(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        let key = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        self.dir_handles.remove(&key);
        Ok(ok_status(id))
    }
}
