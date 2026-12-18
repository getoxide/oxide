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

pub type ExecResponder = Arc<dyn Fn(&str) -> Vec<u8> + Send + Sync>;

#[derive(Clone)]
pub struct TestSshServerConfig {
    pub host_key: PrivateKey,
    pub expected_user: String,
    pub expected_password: Option<String>,
    pub accepted_pubkeys: Vec<PublicKey>,
    pub allow_direct_tcpip: bool,
    pub exec_responder: Option<ExecResponder>,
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
            exec_responder: None,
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

    pub fn with_exec_responder(
        mut self,
        responder: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
    ) -> Self {
        self.exec_responder = Some(Arc::new(responder));
        self
    }
}

pub struct TestSshServer {
    addr: SocketAddr,
    host_public_key: PublicKey,
    auth_count: Arc<AtomicUsize>,
    connection_count: Arc<AtomicUsize>,
    channel_count: Arc<AtomicUsize>,
    shutdown_tx: broadcast::Sender<()>,
    runtime: Arc<tokio::runtime::Runtime>,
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
                sftp_files: Arc::new(Mutex::new(HashMap::new())),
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
            shutdown_tx,
            runtime,
        }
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
    sftp_files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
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
            sftp_files: Arc::clone(&self.sftp_files),
            channels: HashMap::new(),
            shell_channels: HashSet::new(),
        }
    }
}

struct SshTestHandler {
    config: Arc<TestSshServerConfig>,
    auth_count: Arc<AtomicUsize>,
    channel_count: Arc<AtomicUsize>,
    sftp_files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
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

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data);
        session.channel_success(channel)?;
        if let Some(responder) = &self.config.exec_responder {
            let out = responder(&cmd);
            if !out.is_empty() {
                session.data(channel, out)?;
            }
        }
        session.eof(channel)?;
        session.close(channel)?;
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
                files: Arc::clone(&self.sftp_files),
            };
            russh_sftp::server::run(channel.into_stream(), handler).await;
            return Ok(());
        }
        session.channel_failure(channel_id)?;
        Ok(())
    }
}

struct MemorySftpHandler {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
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
        let resolved = if path.is_empty() || path == "." {
            "/home/test".to_owned()
        } else {
            path
        };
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
        _pflags: russh_sftp::protocol::OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut files = self.files.lock().await;
        files.entry(filename.clone()).or_default();
        Ok(Handle {
            id,
            handle: filename.into_bytes().into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut files = self.files.lock().await;
        let key = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let buf = files.entry(key).or_default();
        let off = offset as usize;
        if buf.len() < off + data.len() {
            buf.resize(off + data.len(), 0);
        }
        buf[off..off + data.len()].copy_from_slice(&data);
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<russh_sftp::protocol::Data, Self::Error> {
        let files = self.files.lock().await;
        let key = String::from_utf8_lossy(handle.as_bytes());
        let Some(buf) = files.get(key.as_ref()) else {
            return Err(StatusCode::NoSuchFile);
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
        let files = self.files.lock().await;
        let Some(buf) = files.get(&path) else {
            return Err(StatusCode::NoSuchFile);
        };
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                size: Some(buf.len() as u64),
                ..Default::default()
            },
        })
    }

    async fn close(&mut self, id: u32, _handle: SftpHandle) -> Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
}
