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

#[derive(Clone)]
pub struct TestSshServerConfig {
    pub host_key: PrivateKey,
    pub expected_user: String,
    pub expected_password: Option<String>,
    pub accepted_pubkeys: Vec<PublicKey>,
    pub allow_direct_tcpip: bool,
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
        }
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
}

pub struct TestSshServer {
    addr: SocketAddr,
    host_public_key: PublicKey,
    auth_count: Arc<AtomicUsize>,
    connection_count: Arc<AtomicUsize>,
    channel_count: Arc<AtomicUsize>,
    sftp_entries: Arc<Mutex<HashMap<String, MemoryFsEntry>>>,
    shutdown_tx: broadcast::Sender<()>,
    runtime: Arc<tokio::runtime::Runtime>,
}

#[derive(Clone, Debug)]
pub struct MemoryFsEntry {
    pub kind: MemoryFsKind,
    pub permissions: u32,
}

#[derive(Clone, Debug)]
pub enum MemoryFsKind {
    Dir,
    File(Vec<u8>),
    Symlink(String),
}

fn default_sftp_entries() -> HashMap<String, MemoryFsEntry> {
    let mut map = HashMap::new();
    for dir in ["/", "/home", "/home/test", "/etc"] {
        map.insert(
            dir.to_owned(),
            MemoryFsEntry {
                kind: MemoryFsKind::Dir,
                permissions: 0o040755,
            },
        );
    }
    map.insert(
        "/etc/passwd".to_owned(),
        MemoryFsEntry {
            kind: MemoryFsKind::File(b"root:x:0:0:root:/root:/bin/sh\n".to_vec()),
            permissions: 0o100644,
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
                MemoryFsEntry {
                    kind: MemoryFsKind::Dir,
                    permissions: 0o040755,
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
                MemoryFsEntry {
                    kind: MemoryFsKind::File(bytes.to_vec()),
                    permissions: 0o100000 | mode,
                },
            );
        });
    }

    pub fn seed_symlink(&self, link_path: &str, target: &str) {
        self.runtime.block_on(async {
            let mut entries = self.sftp_entries.lock().await;
            entries.insert(
                normalize_posix_path(link_path),
                MemoryFsEntry {
                    kind: MemoryFsKind::Symlink(target.to_owned()),
                    permissions: 0o120777,
                },
            );
        });
    }

    pub fn read_remote_file(&self, path: &str) -> Option<(Vec<u8>, u32)> {
        self.runtime.block_on(async {
            let entries = self.sftp_entries.lock().await;
            let entry = entries.get(&normalize_posix_path(path))?;
            match &entry.kind {
                MemoryFsKind::File(bytes) => Some((bytes.clone(), entry.permissions)),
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
    sftp_entries: Arc<Mutex<HashMap<String, MemoryFsEntry>>>,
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
    sftp_entries: Arc<Mutex<HashMap<String, MemoryFsEntry>>>,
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

fn resolve_sftp_path(entries: &HashMap<String, MemoryFsEntry>, raw: &str) -> String {
    let mut cur = if raw.is_empty() || raw == "." {
        "/home/test".to_owned()
    } else {
        normalize_posix_path(raw)
    };
    for _ in 0..8 {
        if let Some(MemoryFsEntry {
            kind: MemoryFsKind::Symlink(target),
            ..
        }) = entries.get(&cur)
        {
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

fn entry_attrs(entry: &MemoryFsEntry) -> FileAttributes {
    let size = match &entry.kind {
        MemoryFsKind::File(bytes) => Some(bytes.len() as u64),
        MemoryFsKind::Dir => Some(0),
        MemoryFsKind::Symlink(t) => Some(t.len() as u64),
    };
    FileAttributes {
        size,
        permissions: Some(entry.permissions),
        ..Default::default()
    }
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
    entries: Arc<Mutex<HashMap<String, MemoryFsEntry>>>,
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
                MemoryFsEntry {
                    kind: MemoryFsKind::File(Vec::new()),
                    permissions: 0o100000 | mode,
                },
            );
        } else if truncate
            && let Some(MemoryFsEntry {
                kind: MemoryFsKind::File(buf),
                ..
            }) = entries.get_mut(&key)
        {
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
        let MemoryFsKind::File(buf) = &mut entry.kind else {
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
        let MemoryFsKind::File(buf) = &entry.kind else {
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
            attrs: entry_attrs(entry),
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
            attrs: entry_attrs(entry),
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
        if let Some(perms) = attrs.permissions {
            let type_bits = entry.permissions & 0o170000;
            entry.permissions = type_bits | (perms & 0o7777);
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
        if !matches!(entry.kind, MemoryFsKind::Dir) {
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
                    entry_attrs(entry),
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
        let mode = attrs.permissions.unwrap_or(0o755) & 0o7777;
        entries.insert(
            norm,
            MemoryFsEntry {
                kind: MemoryFsKind::Dir,
                permissions: 0o040000 | mode,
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
        if !matches!(entry.kind, MemoryFsKind::Dir) {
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
        if matches!(entry.kind, MemoryFsKind::Dir) {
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
        let is_dir = matches!(entry.kind, MemoryFsKind::Dir);
        entries.insert(new_norm.clone(), entry);
        if is_dir {
            let old_prefix = format!("{old_norm}/");
            let new_prefix = format!("{new_norm}/");
            let children: Vec<(String, MemoryFsEntry)> = entries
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
