//! Native in-process SSHv2 + SFTP transport and connection multiplexing (`russh` + `russh-sftp`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use oxide_platform::ssh::{connect_ssh_agent, ssh_agent_endpoint};
use russh::Pty;
use russh::client::{AuthResult, Config, Handle, Handler};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyBase64 as _, decode_secret_key};
use russh_sftp::client::SftpSession;
use zeroize::Zeroizing;

use oxide_remote::protocol::RemoteSessionInfo;

use crate::remote_daemon::{
    PrepareRemoteDaemonOutcome, RemoteDaemonReleaseOverride, RemoteSshClient, SessionSinkEvent,
    SshTransportMode, prepare_remote_daemon,
};
use crate::ssh_known_hosts::{HostKeyVerification, check_known_hosts};
use crate::terminal::TerminalSshHost;
use crate::{
    Core, Error, LockExt as _, Result, SSH_SECRET_SERVICE, SshAuthMode, TerminalSummary, diag,
};

const KNOWN_HOSTS_FILE: &str = "known_hosts";
const MAX_JUMP_DEPTH: usize = 8;

/// Identifies which SSH host entry to connect to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SshHostTarget {
    Oxide(String),
    Config(String),
}

impl SshHostTarget {
    /// Returns the canonical connection key for this host target (`oxide:<alias>` or `config:<alias>`).
    pub fn connection_key(&self) -> String {
        match self {
            Self::Oxide(alias) => format!("oxide:{alias}"),
            Self::Config(alias) => format!("config:{alias}"),
        }
    }

    /// Parses a canonical connection key back into an [`SshHostTarget`].
    pub fn from_connection_key(key: &str) -> Option<Self> {
        if let Some(alias) = key.strip_prefix("oxide:") {
            return (!alias.is_empty()).then(|| Self::Oxide(alias.to_owned()));
        }
        if let Some(alias) = key.strip_prefix("config:") {
            return (!alias.is_empty()).then(|| Self::Config(alias.to_owned()));
        }
        None
    }
}

/// A host key explicitly approved by the user to persist in Oxide's private `known_hosts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTrustedHostKey {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub key_base64: String,
}

/// A Git repository discovered on a connected SSH host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteProject {
    pub name: String,
    pub path: String,
}

/// How [`Core::connect_ssh_host`] handles a missing `oxide-remote` binary on a persistent host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RemoteDaemonInstallPolicy {
    /// Download, verify, and install `oxide-remote` automatically when missing (default).
    #[default]
    Auto,
    /// Return [`SshConnectOutcome::NeedsRemoteDaemonInstall`] so the UI can ask the user first.
    Prompt,
    /// Skip `oxide-remote` installation and connect with direct SSHv2 fallback.
    Skip,
}

/// Options for [`Core::connect_ssh_host`].
#[derive(Clone, Default)]
pub struct SshConnectOptions {
    /// If set, persists this host key in Oxide's private `known_hosts` before connecting.
    pub trust_host_key: Option<SshTrustedHostKey>,
    /// Passphrase for an encrypted private key file (zeroized on drop).
    pub key_passphrase: Option<Zeroizing<String>>,
    /// Policy for installing `oxide-remote` when it is not yet present on the remote host.
    pub remote_daemon_install: RemoteDaemonInstallPolicy,
}

/// Summary of an active multiplexed SSHv2 connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshConnectionInfo {
    pub connection_key: String,
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub transport_mode: SshTransportMode,
}

/// Outcome of [`Core::connect_ssh_host`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshConnectOutcome {
    Connected(SshConnectionInfo),
    HostKeyUnknown {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint_sha256: String,
        key_base64: String,
    },
    HostKeyMismatch {
        host: String,
        port: u16,
        algorithm: String,
        expected_fingerprint: String,
        actual_fingerprint: String,
    },
    PassphraseRequired {
        key_path: String,
    },
    /// The host supports persistent sessions, `oxide-remote` is not installed yet, and the caller
    /// passed [`RemoteDaemonInstallPolicy::Prompt`].
    NeedsRemoteDaemonInstall {
        version: String,
    },
}

struct ActiveSshConnection {
    info: SshConnectionInfo,
    handle: Arc<Handle<OxideClientHandler>>,
    remote_client: Option<Arc<RemoteSshClient>>,
    default_remote_folder: Option<String>,
    remote_path_commands: Mutex<Option<Vec<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SshExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_status: Option<u32>,
}

pub(crate) struct SshManager {
    runtime: tokio::runtime::Runtime,
    connections: Mutex<HashMap<String, Arc<ActiveSshConnection>>>,
    remote_daemon_override: Mutex<Option<RemoteDaemonReleaseOverride>>,
}

impl SshManager {
    pub(crate) fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("oxide-ssh")
            .build()
            .map_err(|source| Error::SshHost(format!("start SSH runtime: {source}")))?;
        Ok(Self {
            runtime,
            connections: Mutex::new(HashMap::new()),
            remote_daemon_override: Mutex::new(None),
        })
    }

    /// Runs a bounded non-interactive command over an existing multiplexed SSH connection's exec
    /// channel, returning stdout, stderr, and exit status capped at `max_bytes` within `timeout`.
    pub(crate) fn exec_command_with_status(
        &self,
        connection_key: &str,
        command: &str,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> Result<SshExecOutput> {
        let conn = self
            .connections
            .lock_recover()
            .get(connection_key)
            .cloned()
            .ok_or_else(|| {
                Error::SshHost(format!("SSH host '{connection_key}' is not connected."))
            })?;
        self.runtime.block_on(async {
            tokio::time::timeout(timeout, async {
                let mut channel = conn
                    .handle
                    .channel_open_session()
                    .await
                    .map_err(|err| Error::SshHost(format!("Open SSH exec channel: {err}")))?;
                channel
                    .exec(true, command)
                    .await
                    .map_err(|err| Error::SshHost(format!("Exec SSH command: {err}")))?;
                let mut stdout = Vec::new();
                let mut stderr = Vec::new();
                let mut exit_status = None;
                let mut channel_closed = false;
                loop {
                    let Some(msg) = channel.wait().await else {
                        channel_closed = true;
                        break;
                    };
                    match msg {
                        russh::ChannelMsg::Data { data } => {
                            let remaining = max_bytes.saturating_sub(stdout.len());
                            let take = data.len().min(remaining);
                            if take > 0 {
                                stdout.extend_from_slice(&data[..take]);
                            }
                            if stdout.len() >= max_bytes {
                                break;
                            }
                        }
                        russh::ChannelMsg::ExtendedData { data, ext: 1 } => {
                            let remaining = max_bytes.saturating_sub(stderr.len());
                            let take = data.len().min(remaining);
                            if take > 0 {
                                stderr.extend_from_slice(&data[..take]);
                            }
                        }
                        russh::ChannelMsg::ExitStatus { exit_status: code } => {
                            exit_status = Some(code);
                        }
                        russh::ChannelMsg::Eof => break,
                        russh::ChannelMsg::Close => {
                            channel_closed = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if !channel_closed
                    && let Err(err) = channel.close().await
                    && !matches!(err, russh::Error::SendError)
                {
                    diag::best_effort::<(), _>("ssh exec channel close", Err(err));
                }
                Ok::<_, Error>(SshExecOutput {
                    stdout: String::from_utf8_lossy(&stdout).into_owned(),
                    stderr: crate::redact::redact_url_credentials(&String::from_utf8_lossy(
                        &stderr,
                    )),
                    exit_status,
                })
            })
            .await
            .map_err(|_| Error::SshHost("SSH exec command timed out.".into()))?
        })
    }

    /// Runs a bounded non-interactive command over an existing multiplexed SSH connection's exec
    /// channel, returning stdout capped at `max_bytes` within `timeout`.
    pub(crate) fn exec_command_bounded(
        &self,
        connection_key: &str,
        command: &str,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> Result<String> {
        let out = self.exec_command_with_status(connection_key, command, max_bytes, timeout)?;
        if out.exit_status.unwrap_or(0) != 0 {
            let msg = out.stderr.trim();
            return Err(Error::SshHost(if msg.is_empty() {
                format!(
                    "Remote command exited with status {}",
                    out.exit_status.unwrap_or(1)
                )
            } else {
                msg.to_string()
            }));
        }
        Ok(out.stdout)
    }
}

#[derive(Clone)]
struct ResolvedHostSpec {
    connection_key: String,
    alias: String,
    host: String,
    port: u16,
    user: Option<String>,
    auth_mode: SshAuthMode,
    key_file: Option<String>,
    secret_account: Option<String>,
    jump_host: Option<String>,
    default_remote_folder: Option<String>,
    persistent_session: bool,
}

pub(crate) struct OxideClientHandler {
    host: String,
    port: u16,
    known_hosts_path: PathBuf,
    user_known_hosts_path: PathBuf,
    verification: Arc<Mutex<Option<HostKeyVerification>>>,
}

impl Handler for OxideClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let (algorithm, bytes) = match server_public_key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => {
                (key.algorithm().as_str().to_owned(), key.public_key_bytes())
            }
            russh::keys::PublicKeyOrCertificate::Certificate(cert) => {
                let Ok(bytes) = cert.to_bytes() else {
                    return Ok(false);
                };
                (cert.algorithm().as_str().to_owned(), bytes)
            }
        };
        match check_known_hosts(
            &[&self.known_hosts_path, &self.user_known_hosts_path],
            &self.host,
            self.port,
            &algorithm,
            &bytes,
        ) {
            Ok(HostKeyVerification::Trusted) => Ok(true),
            Ok(other) => {
                *self.verification.lock_recover() = Some(other);
                Ok(false)
            }
            Err(_) => Ok(false),
        }
    }
}

impl Core {
    /// Overrides the `oxide-remote` release download URL, public key, and expected version in tests.
    #[doc(hidden)]
    pub fn set_remote_daemon_release_override(
        &self,
        base_url: Option<String>,
        pubkey_b64: Option<String>,
        version: Option<String>,
    ) {
        let next = if base_url.is_none() && pubkey_b64.is_none() && version.is_none() {
            None
        } else {
            Some(RemoteDaemonReleaseOverride {
                base_url,
                pubkey_b64,
                version,
            })
        };
        *self.ssh.remote_daemon_override.lock_recover() = next;
    }

    /// Connects (or reuses an existing multiplexed connection) to an SSH host.
    pub fn connect_ssh_host(
        &self,
        target: &SshHostTarget,
        options: SshConnectOptions,
    ) -> Result<SshConnectOutcome> {
        if let Some(trusted) = &options.trust_host_key {
            self.trust_ssh_host_key(
                &trusted.host,
                trusted.port,
                &trusted.algorithm,
                &trusted.key_base64,
            )?;
        }
        let mut visited = Vec::new();
        self.connect_ssh_host_inner(target, options, &mut visited)
    }

    fn connect_ssh_host_inner(
        &self,
        target: &SshHostTarget,
        options: SshConnectOptions,
        visited: &mut Vec<String>,
    ) -> Result<SshConnectOutcome> {
        let spec = self.resolve_ssh_target(target)?;
        if visited.contains(&spec.connection_key) {
            return Err(Error::SshHost(format!(
                "Circular ProxyJump detected at '{}'.",
                spec.alias
            )));
        }
        if visited.len() >= MAX_JUMP_DEPTH {
            return Err(Error::SshHost(format!(
                "ProxyJump chain exceeds maximum depth ({MAX_JUMP_DEPTH})."
            )));
        }
        visited.push(spec.connection_key.clone());

        if let Some(existing) = self
            .ssh
            .connections
            .lock_recover()
            .get(&spec.connection_key)
            .cloned()
        {
            if !existing.handle.is_closed() {
                return Ok(SshConnectOutcome::Connected(existing.info.clone()));
            }
            self.ssh
                .connections
                .lock_recover()
                .remove(&spec.connection_key);
        }

        let jump_handle = if let Some(jump_alias) = &spec.jump_host {
            let jump_target = self.resolve_jump_target(jump_alias);
            match self.connect_ssh_host_inner(
                &jump_target,
                SshConnectOptions::default(),
                visited,
            )? {
                SshConnectOutcome::Connected(jump_info) => self
                    .ssh
                    .connections
                    .lock_recover()
                    .get(&jump_info.connection_key)
                    .map(|c| Arc::clone(&c.handle)),
                other => return Ok(other),
            }
        } else {
            None
        };

        let known_hosts_path = self.home.join(KNOWN_HOSTS_FILE);
        let user_known_hosts_path = self.user_home.join(".ssh").join(KNOWN_HOSTS_FILE);
        let verification = Arc::new(Mutex::new(None));
        let handler = OxideClientHandler {
            host: spec.host.clone(),
            port: spec.port,
            known_hosts_path,
            user_known_hosts_path,
            verification: Arc::clone(&verification),
        };
        let config = Arc::new(Config {
            nodelay: true,
            keepalive_interval: Some(std::time::Duration::from_secs(15)),
            keepalive_max: 3,
            ..Config::default()
        });

        let mut handle = match self.ssh.runtime.block_on(async {
            if let Some(jump) = jump_handle {
                let channel = jump
                    .channel_open_direct_tcpip(&spec.host, u32::from(spec.port), "127.0.0.1", 0)
                    .await
                    .map_err(|err| Error::SshHost(format!("ProxyJump channel failed: {err}")))?;
                russh::client::connect_stream(config, channel.into_stream(), handler)
                    .await
                    .map_err(|err| Error::SshHost(format!("SSH handshake failed: {err}")))
            } else {
                russh::client::connect(config, (spec.host.as_str(), spec.port), handler)
                    .await
                    .map_err(|err| Error::SshHost(format!("SSH handshake failed: {err}")))
            }
        }) {
            Ok(handle) => handle,
            Err(err) => {
                if let Some(outcome) = verification_to_outcome(verification.lock_recover().take()) {
                    return Ok(outcome);
                }
                return Err(err);
            }
        };

        let install_policy = options.remote_daemon_install;
        if let Some(outcome) = self.authenticate_handle(&mut handle, &spec, options)? {
            return Ok(outcome);
        }

        let release_override = self.ssh.remote_daemon_override.lock_recover().clone();
        let outcome = self.ssh.runtime.block_on(async {
            let prep = prepare_remote_daemon(
                &handle,
                &self.home,
                spec.persistent_session,
                install_policy,
                release_override,
            )
            .await?;
            match prep {
                PrepareRemoteDaemonOutcome::NeedsInstall { version } => {
                    Ok::<_, Error>(Err(version))
                }
                PrepareRemoteDaemonOutcome::Ready(SshTransportMode::Persistent) => {
                    match RemoteSshClient::connect(&handle).await {
                        Ok(client) => {
                            Ok(Ok((SshTransportMode::Persistent, Some(Arc::new(client)))))
                        }
                        Err(err) => Ok(Ok((
                            SshTransportMode::DirectFallback {
                                reason: Some(format!("oxide-remote unavailable ({err})")),
                            },
                            None,
                        ))),
                    }
                }
                PrepareRemoteDaemonOutcome::Ready(
                    fallback @ SshTransportMode::DirectFallback { .. },
                ) => Ok(Ok((fallback, None))),
            }
        })?;
        let (transport_mode, remote_client) = match outcome {
            Ok(pair) => pair,
            Err(version) => return Ok(SshConnectOutcome::NeedsRemoteDaemonInstall { version }),
        };

        let info = SshConnectionInfo {
            connection_key: spec.connection_key.clone(),
            alias: spec.alias,
            host: spec.host,
            port: spec.port,
            user: spec.user,
            transport_mode,
        };
        let conn = Arc::new(ActiveSshConnection {
            info: info.clone(),
            handle: Arc::new(handle),
            remote_client,
            default_remote_folder: spec.default_remote_folder,
            remote_path_commands: Mutex::new(None),
        });
        self.ssh
            .connections
            .lock_recover()
            .insert(spec.connection_key, conn);
        Ok(SshConnectOutcome::Connected(info))
    }

    fn authenticate_handle(
        &self,
        handle: &mut Handle<OxideClientHandler>,
        spec: &ResolvedHostSpec,
        options: SshConnectOptions,
    ) -> Result<Option<SshConnectOutcome>> {
        let user = spec.user.as_deref().unwrap_or("root");
        match spec.auth_mode {
            SshAuthMode::Password => {
                let account = spec
                    .secret_account
                    .as_deref()
                    .ok_or_else(|| Error::SshHost("Missing credential account for host.".into()))?;
                let password = self
                    .system()
                    .load_secret(SSH_SECRET_SERVICE, account)
                    .map_err(|err| Error::SshHost(format!("Read SSH password: {err}")))?
                    .map(Zeroizing::new)
                    .ok_or_else(|| {
                        Error::SshHost(format!(
                            "No saved password found in OS credential store for '{}'.",
                            spec.alias
                        ))
                    })?;
                let auth = self
                    .ssh
                    .runtime
                    .block_on(handle.authenticate_password(user, password.as_str()))
                    .map_err(|err| {
                        Error::SshHost(format!("Password authentication failed: {err}"))
                    })?;
                drop(password);
                if auth.success() {
                    Ok(None)
                } else {
                    Err(Error::SshHost(format!(
                        "Authentication rejected by '{}' for user '{user}'.",
                        spec.alias
                    )))
                }
            }
            SshAuthMode::KeyFile => {
                let key_path = spec
                    .key_file
                    .as_deref()
                    .ok_or_else(|| Error::SshHost("No key file configured for host.".into()))?;
                let expanded = self.expand_user_path(key_path);
                let pem = Zeroizing::new(std::fs::read_to_string(&expanded).map_err(|source| {
                    Error::Io {
                        path: expanded.clone(),
                        source,
                    }
                })?);
                let key = match decode_secret_key(&pem, None) {
                    Ok(key) => key,
                    Err(_) => {
                        let Some(passphrase) = options.key_passphrase else {
                            return Ok(Some(SshConnectOutcome::PassphraseRequired {
                                key_path: expanded.to_string_lossy().into_owned(),
                            }));
                        };
                        let decoded = decode_secret_key(&pem, Some(passphrase.as_str()))
                            .map_err(|err| Error::SshHost(format!("Decrypt SSH key: {err}")))?;
                        drop(passphrase);
                        decoded
                    }
                };
                let hash_alg = self
                    .ssh
                    .runtime
                    .block_on(handle.best_supported_rsa_hash())
                    .map_err(|err| Error::SshHost(format!("Negotiate key hash: {err}")))?
                    .flatten();
                let auth = self
                    .ssh
                    .runtime
                    .block_on(handle.authenticate_publickey(
                        user,
                        PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                    ))
                    .map_err(|err| Error::SshHost(format!("Key authentication failed: {err}")))?;
                if matches!(auth, AuthResult::Success) {
                    Ok(None)
                } else {
                    Err(Error::SshHost(format!(
                        "Public key rejected by '{}' for user '{user}'.",
                        spec.alias
                    )))
                }
            }
            SshAuthMode::Agent => {
                if let Some(endpoint) = ssh_agent_endpoint() {
                    let authenticated = self.ssh.runtime.block_on(async {
                        let stream = connect_ssh_agent(&endpoint).await.map_err(|err| {
                            Error::SshHost(format!("Connect to SSH agent: {err}"))
                        })?;
                        let mut agent = russh::keys::agent::client::AgentClient::connect(stream);
                        let identities = agent.request_identities().await.map_err(|err| {
                            Error::SshHost(format!("Query SSH agent identities: {err}"))
                        })?;
                        for identity in identities {
                            if let Ok(AuthResult::Success) = handle
                                .authenticate_publickey_with(
                                    user,
                                    identity.public_key().into_owned(),
                                    None,
                                    &mut agent,
                                )
                                .await
                            {
                                return Ok(true);
                            }
                        }
                        Ok::<bool, Error>(false)
                    })?;
                    if authenticated {
                        return Ok(None);
                    }
                }
                // Fallback to unencrypted default keys in ~/.ssh if present.
                for candidate in ["id_ed25519", "id_ecdsa", "id_rsa"] {
                    let path = self.user_home.join(".ssh").join(candidate);
                    if !path.is_file() {
                        continue;
                    }
                    let Ok(pem) = std::fs::read_to_string(&path).map(Zeroizing::new) else {
                        continue;
                    };
                    let Ok(key) = decode_secret_key(&pem, None) else {
                        continue;
                    };
                    let hash_alg = self
                        .ssh
                        .runtime
                        .block_on(handle.best_supported_rsa_hash())
                        .ok()
                        .flatten()
                        .flatten();
                    if let Ok(AuthResult::Success) =
                        self.ssh.runtime.block_on(handle.authenticate_publickey(
                            user,
                            PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                        ))
                    {
                        return Ok(None);
                    }
                }
                Err(Error::SshHost(format!(
                    "SSH agent authentication failed for '{user}@{}'.",
                    spec.host
                )))
            }
        }
    }

    /// Opens a new remote Terminal on an already-connected host (via `oxide-remote` when in
    /// Opens a new SSH remote Terminal on `connection_key` (backed by `oxide-remote` when in
    /// persistent mode, or pure multiplexed SSHv2 PTY channel in fallback mode).
    pub fn open_ssh_terminal(
        &self,
        connection_key: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSummary> {
        self.open_ssh_terminal_in_cwd(connection_key, cols, rows, None)
    }

    /// Opens a new SSH remote Terminal on `connection_key`, starting in `cwd` when given.
    pub fn open_ssh_terminal_in_cwd(
        &self,
        connection_key: &str,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
    ) -> Result<TerminalSummary> {
        let conn = self.active_ssh_connection(connection_key)?;
        let ssh_host = terminal_ssh_host(&conn.info);
        let explicit_cwd = cwd;
        let target_cwd = explicit_cwd
            .clone()
            .or_else(|| conn.default_remote_folder.clone());
        if let Some(client) = &conn.remote_client {
            let (session_info, sink_rx, replay, state) = self.ssh.runtime.block_on(async {
                let created = client.create_session(cols, rows, target_cwd).await?;
                let (sink_tx, sink_rx) = tokio::sync::mpsc::unbounded_channel::<SessionSinkEvent>();
                let (attached, replay, state) = client
                    .attach_session(&created.session_id, cols, rows, sink_tx)
                    .await?;
                Ok::<_, Error>((attached, sink_rx, replay, state))
            })?;
            // Install ephemeral POSIX shell integration & `HISTCONTROL=ignorespace` on newly
            // created persistent SSH shells (never on reattach).
            diag::best_effort(
                "install remote ssh shell hook",
                client.send_input(
                    &session_info.session_id,
                    oxide_platform::terminal::posix_remote_shell_hook()
                        .as_bytes()
                        .to_vec(),
                ),
            );
            return Ok(self.register_ssh_persistent_terminal(
                ssh_host,
                session_info.session_id,
                session_info.cwd.as_deref().unwrap_or(""),
                session_info.foreground_programs,
                state.osc_7501_status,
                Arc::clone(client),
                sink_rx,
                replay,
                self.ssh.runtime.handle(),
                Arc::clone(&self.ssh),
            ));
        }

        let fallback_cwd = explicit_cwd.clone();
        let channel = self.ssh.runtime.block_on(async {
            let channel = conn
                .handle
                .channel_open_session()
                .await
                .map_err(|err| Error::SshHost(format!("Open SSH session channel: {err}")))?;
            let modes: [(Pty, u32); 0] = [];
            channel
                .request_pty(
                    true,
                    "xterm-256color",
                    u32::from(cols.max(1)),
                    u32::from(rows.max(1)),
                    0,
                    0,
                    &modes,
                )
                .await
                .map_err(|err| Error::SshHost(format!("Request SSH PTY: {err}")))?;
            // Match plain OpenSSH `SendEnv` behavior best-effort without failing the channel if
            // the remote sshd does not list a variable in `AcceptEnv`.
            diag::best_effort(
                "send COLORTERM over SSH",
                channel.set_env(false, "COLORTERM", "truecolor").await,
            );
            for (key, value) in std::env::vars() {
                if key == "LANG" || key.starts_with("LC_") {
                    diag::best_effort(
                        "send locale env over SSH",
                        channel.set_env(false, key, value).await,
                    );
                }
            }
            channel
                .request_shell(true)
                .await
                .map_err(|err| Error::SshHost(format!("Request SSH shell: {err}")))?;
            if let Some(dir) = fallback_cwd.as_deref().filter(|d| !d.is_empty()) {
                let escaped = dir.replace('\'', "'\\''");
                let cmd = format!(" cd '{escaped}' && clear\n");
                diag::best_effort(
                    "cd into remote project directory",
                    channel.data(cmd.as_bytes()).await,
                );
            }
            Ok::<_, Error>(channel)
        })?;
        let initial_cwd = explicit_cwd.unwrap_or_else(|| {
            self.with_ssh_sftp(&conn.info.connection_key, |sftp| async move {
                sftp.canonicalize(".")
                    .await
                    .map_err(|e| Error::SshHost(format!("resolve initial remote cwd: {e}")))
            })
            .unwrap_or_default()
        });
        Ok(self.register_ssh_terminal(
            ssh_host,
            &initial_cwd,
            channel,
            self.ssh.runtime.handle(),
            Arc::clone(&self.ssh),
        ))
    }

    /// Scans the remote user's `$HOME` on `connection_key` for Git repositories (up to depth 4).
    pub fn list_remote_ssh_projects(&self, connection_key: &str) -> Result<Vec<RemoteProject>> {
        const FIND_CMD: &str = "find \"$HOME\" -maxdepth 4 -type d \\( -name node_modules -o -name target -o -name .cache -o -name .local -o -name .cargo -o -name .rustup -o -name .npm -o -name .bun -o -name .nvm -o -name vendor -o -name .venv -o -name venv \\) -prune -o -name .git \\( -type d -o -type f \\) -prune -print 2>/dev/null";
        let output = self.ssh.exec_command_bounded(
            connection_key,
            FIND_CMD,
            256 * 1024,
            std::time::Duration::from_secs(6),
        )?;
        let mut seen = std::collections::HashSet::new();
        let mut projects = Vec::new();
        for line in output.lines() {
            let trimmed = line.trim();
            let Some(repo_path) = trimmed.strip_suffix("/.git") else {
                continue;
            };
            if repo_path.is_empty() || !seen.insert(repo_path.to_owned()) {
                continue;
            }
            let name = repo_path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(repo_path)
                .to_owned();
            projects.push(RemoteProject {
                name,
                path: repo_path.to_owned(),
            });
        }
        projects.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(projects)
    }

    /// Lists live persistent PTY sessions on a connected host backed by `oxide-remote`.
    pub fn list_remote_ssh_sessions(&self, connection_key: &str) -> Result<Vec<RemoteSessionInfo>> {
        let conn = self.active_ssh_connection(connection_key)?;
        let Some(client) = &conn.remote_client else {
            return Ok(Vec::new());
        };
        self.ssh.runtime.block_on(client.list_sessions())
    }

    /// Reattaches to an existing `oxide-remote` PTY session, replaying its bounded scrollback and
    /// restored passive terminal state (KKP, alt-screen, OSC 7501, title) and triggering `SIGWINCH`.
    pub fn attach_ssh_terminal(
        &self,
        connection_key: &str,
        remote_session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSummary> {
        let conn = self.active_ssh_connection(connection_key)?;
        let client = conn.remote_client.as_ref().ok_or_else(|| {
            Error::SshHost(format!(
                "SSH host '{connection_key}' is not running oxide-remote."
            ))
        })?;
        let (session_info, sink_rx, replay, state) = self.ssh.runtime.block_on(async {
            let (sink_tx, sink_rx) = tokio::sync::mpsc::unbounded_channel::<SessionSinkEvent>();
            let (attached, replay, state) = client
                .attach_session(remote_session_id, cols, rows, sink_tx)
                .await?;
            Ok::<_, Error>((attached, sink_rx, replay, state))
        })?;
        let ssh_host = terminal_ssh_host(&conn.info);
        Ok(self.register_ssh_persistent_terminal(
            ssh_host,
            session_info.session_id,
            session_info.cwd.as_deref().unwrap_or(""),
            session_info.foreground_programs,
            state.osc_7501_status,
            Arc::clone(client),
            sink_rx,
            replay,
            self.ssh.runtime.handle(),
            Arc::clone(&self.ssh),
        ))
    }

    /// Terminates a persistent `oxide-remote` PTY session on `connection_key` and closes any
    /// local Terminal bound to it in this process.
    pub fn close_remote_ssh_session(
        &self,
        connection_key: &str,
        remote_session_id: &str,
    ) -> Result<()> {
        let conn = self.active_ssh_connection(connection_key)?;
        let client = conn.remote_client.as_ref().ok_or_else(|| {
            Error::SshHost(format!(
                "SSH host '{connection_key}' is not running oxide-remote."
            ))
        })?;
        client.send_close(remote_session_id);
        let local_ids: Vec<u32> = self
            .terminals
            .lock_recover()
            .iter()
            .filter(|(_, session)| {
                session
                    .summary
                    .ssh
                    .as_ref()
                    .map(|s| s.connection_key.as_str())
                    == Some(connection_key)
                    && session.summary.remote_session_id.as_deref() == Some(remote_session_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in local_ids {
            diag::best_effort(
                "close local terminal for remote session",
                self.close_terminal(id),
            );
        }
        Ok(())
    }

    pub(crate) fn watch_ssh_folders_via_daemon(
        &self,
        connection_key: &str,
        root: &str,
        dirs: &[String],
    ) -> Result<Option<crate::FolderWatcher>> {
        let conn = self.active_ssh_connection(connection_key)?;
        let Some(client) = &conn.remote_client else {
            return Ok(None);
        };
        let (guard, rx) = client.watch_folders(root, dirs)?;
        Ok(Some(crate::FolderWatcher::from_remote(guard, rx)))
    }

    /// Returns the active [`SshTransportMode`] for `connection_key`, if connected.
    pub fn ssh_transport_mode(&self, connection_key: &str) -> Option<SshTransportMode> {
        self.ssh
            .connections
            .lock_recover()
            .get(connection_key)
            .filter(|conn| !conn.handle.is_closed())
            .map(|conn| conn.info.transport_mode.clone())
    }

    /// Installs (or verifies) `oxide-remote` on an already-connected SSH host without dropping
    /// the active SSHv2 transport, then switches the connection to persistent mode when ready.
    pub fn install_remote_daemon(&self, connection_key: &str) -> Result<SshConnectionInfo> {
        let existing = self.active_ssh_connection(connection_key)?;
        if existing.handle.is_closed() {
            return Err(Error::SshHost(format!(
                "SSH host '{connection_key}' is not connected."
            )));
        }
        let release_override = self.ssh.remote_daemon_override.lock_recover().clone();
        let (transport_mode, remote_client) = self.ssh.runtime.block_on(async {
            let prep = prepare_remote_daemon(
                &existing.handle,
                &self.home,
                true,
                RemoteDaemonInstallPolicy::Auto,
                release_override,
            )
            .await?;
            match prep {
                PrepareRemoteDaemonOutcome::Ready(SshTransportMode::Persistent) => {
                    match RemoteSshClient::connect(&existing.handle).await {
                        Ok(client) => {
                            Ok::<_, Error>((SshTransportMode::Persistent, Some(Arc::new(client))))
                        }
                        Err(err) => Ok((
                            SshTransportMode::DirectFallback {
                                reason: Some(format!("oxide-remote unavailable ({err})")),
                            },
                            None,
                        )),
                    }
                }
                PrepareRemoteDaemonOutcome::Ready(
                    fallback @ SshTransportMode::DirectFallback { .. },
                ) => Ok((fallback, None)),
                PrepareRemoteDaemonOutcome::NeedsInstall { version } => Ok((
                    SshTransportMode::DirectFallback {
                        reason: Some(format!("oxide-remote v{version} was not installed")),
                    },
                    None,
                )),
            }
        })?;
        let mut info = existing.info.clone();
        info.transport_mode = transport_mode;
        let updated = Arc::new(ActiveSshConnection {
            info: info.clone(),
            handle: Arc::clone(&existing.handle),
            remote_client,
            default_remote_folder: existing.default_remote_folder.clone(),
            remote_path_commands: Mutex::new(existing.remote_path_commands.lock_recover().clone()),
        });
        self.ssh
            .connections
            .lock_recover()
            .insert(connection_key.to_owned(), updated);
        Ok(info)
    }

    fn active_ssh_connection(&self, connection_key: &str) -> Result<Arc<ActiveSshConnection>> {
        self.ssh
            .connections
            .lock_recover()
            .get(connection_key)
            .cloned()
            .ok_or_else(|| Error::SshHost(format!("SSH host '{connection_key}' is not connected.")))
    }

    /// Completes `line` at UTF-16 offset `cursor` for an SSH terminal using SFTP directory
    /// listings and a lazily cached remote `$PATH` command list, without writing to the PTY.
    pub(crate) fn complete_ssh_terminal(
        &self,
        connection_key: &str,
        line: &str,
        cursor: usize,
        cwd: &str,
    ) -> Result<crate::TerminalCompletion> {
        if line.len() > 64 * 1024 || cursor > line.encode_utf16().count() {
            return Err(Error::Terminal("Invalid completion position.".into()));
        }
        let word = crate::terminal_completion::parse_completion_word(line, cursor);
        let need_home = cwd.is_empty() || word.parent.starts_with("~/") || word.word == "~";
        let cwd_owned = cwd.to_owned();
        let parent_owned = word.parent.clone();

        let entries = self.with_ssh_sftp(connection_key, |sftp| async move {
            let home = if need_home {
                sftp.canonicalize(".").await.unwrap_or_default()
            } else {
                String::new()
            };
            let remote_dir = crate::terminal_completion::resolve_remote_posix_dir(
                &cwd_owned,
                &home,
                &parent_owned,
            );
            let Ok(dir_entries) = sftp.read_dir(&remote_dir).await else {
                return Ok::<Vec<(String, bool)>, Error>(Vec::new());
            };
            let mut out = Vec::new();
            let mut symlink_checks = 0usize;
            for entry in dir_entries {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let file_type = entry.file_type();
                let is_dir = if file_type.is_dir() {
                    true
                } else if file_type.is_symlink() && symlink_checks < 64 {
                    symlink_checks += 1;
                    let full = format!("{}/{}", remote_dir.trim_end_matches('/'), name);
                    sftp.metadata(full).await.is_ok_and(|m| m.is_dir())
                } else {
                    false
                };
                out.push((name, is_dir));
            }
            Ok(out)
        })?;

        let path_commands = if word.is_first_word && word.parent.is_empty() {
            self.cached_remote_path_commands(connection_key)
        } else {
            Vec::new()
        };

        Ok(crate::terminal_completion::complete_remote_entries(
            line,
            cursor,
            &word,
            &entries,
            &path_commands,
        ))
    }

    fn cached_remote_path_commands(&self, connection_key: &str) -> Vec<String> {
        let Ok(conn) = self.active_ssh_connection(connection_key) else {
            return Vec::new();
        };
        if let Some(cached) = conn.remote_path_commands.lock_recover().as_ref() {
            return cached.clone();
        }
        const PATH_CMD: &str =
            "sh -c 'IFS=:; for d in $PATH; do [ -d \"$d\" ] && ls -1 \"$d\" 2>/dev/null; done'";
        let Ok(output) = self.ssh.exec_command_bounded(
            connection_key,
            PATH_CMD,
            256 * 1024,
            std::time::Duration::from_secs(3),
        ) else {
            return Vec::new();
        };
        let mut cmds: Vec<String> = output
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .map(str::to_owned)
            .collect();
        cmds.sort_unstable();
        cmds.dedup();
        *conn.remote_path_commands.lock_recover() = Some(cmds.clone());
        cmds
    }

    /// Runs an async SFTP operation over an existing multiplexed SSH connection.
    pub fn with_ssh_sftp<F, Fut, T>(&self, connection_key: &str, f: F) -> Result<T>
    where
        F: FnOnce(SftpSession) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let conn = self
            .ssh
            .connections
            .lock_recover()
            .get(connection_key)
            .cloned()
            .ok_or_else(|| {
                Error::SshHost(format!("SSH host '{connection_key}' is not connected."))
            })?;
        self.ssh.runtime.block_on(async {
            let channel = conn
                .handle
                .channel_open_session()
                .await
                .map_err(|err| Error::SshHost(format!("Open SFTP channel: {err}")))?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|err| Error::SshHost(format!("Request SFTP subsystem: {err}")))?;
            let sftp = SftpSession::new(channel.into_stream())
                .await
                .map_err(|err| Error::SshHost(format!("Initialize SFTP session: {err}")))?;
            f(sftp).await
        })
    }

    /// Runs a bounded non-interactive command over an existing multiplexed SSH connection's exec
    /// channel, returning stdout capped at `max_bytes` within `timeout`.
    pub(crate) fn exec_ssh_command_bounded(
        &self,
        connection_key: &str,
        command: &str,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> Result<String> {
        self.ssh
            .exec_command_bounded(connection_key, command, max_bytes, timeout)
    }

    /// Disconnects a connected SSH host and removes it from the active pool.
    pub fn disconnect_ssh_host(&self, connection_key: &str) -> Result<()> {
        let Some(conn) = self.ssh.connections.lock_recover().remove(connection_key) else {
            return Ok(());
        };
        diag::best_effort(
            "disconnect SSH host",
            self.ssh.runtime.block_on(conn.handle.disconnect(
                russh::Disconnect::ByApplication,
                "Disconnected by user",
                "en",
            )),
        );
        Ok(())
    }

    /// Disconnects every active SSH connection during shutdown.
    pub(crate) fn disconnect_all_ssh_hosts(&self) {
        let conns: Vec<_> = self
            .ssh
            .connections
            .lock_recover()
            .drain()
            .map(|(_, conn)| conn)
            .collect();
        if conns.is_empty() {
            return;
        }
        self.ssh.runtime.block_on(async {
            for conn in conns {
                diag::best_effort(
                    "disconnect SSH host on shutdown",
                    conn.handle
                        .disconnect(russh::Disconnect::ByApplication, "Shutdown", "en")
                        .await,
                );
            }
        });
    }

    /// Lists all currently connected SSH hosts.
    pub fn connected_ssh_hosts(&self) -> Vec<SshConnectionInfo> {
        let mut guard = self.ssh.connections.lock_recover();
        guard.retain(|_, conn| !conn.handle.is_closed());
        guard.values().map(|conn| conn.info.clone()).collect()
    }

    /// Returns whether `connection_key` currently has an open multiplexed SSH connection.
    pub fn is_ssh_host_connected(&self, connection_key: &str) -> bool {
        let mut guard = self.ssh.connections.lock_recover();
        guard.retain(|_, conn| !conn.handle.is_closed());
        guard.contains_key(connection_key)
    }

    fn resolve_ssh_target(&self, target: &SshHostTarget) -> Result<ResolvedHostSpec> {
        match target {
            SshHostTarget::Oxide(alias) => {
                let host = self
                    .oxide_ssh_hosts()?
                    .into_iter()
                    .find(|h| h.alias == *alias)
                    .ok_or_else(|| Error::SshHost(format!("Unknown SSH host '{alias}'.")))?;
                Ok(ResolvedHostSpec {
                    connection_key: target.connection_key(),
                    alias: host.alias,
                    host: host.address,
                    port: host.port,
                    user: host.user,
                    auth_mode: host.auth_mode,
                    key_file: host.key_file,
                    secret_account: Some(host.id),
                    jump_host: host.jump_host,
                    default_remote_folder: host.default_remote_folder,
                    persistent_session: host.persistent_session,
                })
            }
            SshHostTarget::Config(alias) => {
                let host = self
                    .ssh_config_hosts()
                    .into_iter()
                    .find(|h| h.alias == *alias)
                    .ok_or_else(|| Error::SshHost(format!("Unknown SSH config host '{alias}'.")))?;
                let auth_mode = if host.identity_file.is_some() {
                    SshAuthMode::KeyFile
                } else {
                    SshAuthMode::Agent
                };
                Ok(ResolvedHostSpec {
                    connection_key: target.connection_key(),
                    alias: host.alias.clone(),
                    host: host.hostname.unwrap_or(host.alias),
                    port: host.port.unwrap_or(22),
                    user: host.user,
                    auth_mode,
                    key_file: host.identity_file,
                    secret_account: None,
                    jump_host: host.proxy_jump,
                    default_remote_folder: None,
                    persistent_session: true,
                })
            }
        }
    }

    fn resolve_jump_target(&self, jump_alias: &str) -> SshHostTarget {
        if self
            .oxide_ssh_hosts()
            .ok()
            .is_some_and(|hosts| hosts.iter().any(|h| h.alias == jump_alias))
        {
            SshHostTarget::Oxide(jump_alias.to_owned())
        } else {
            SshHostTarget::Config(jump_alias.to_owned())
        }
    }

    fn expand_user_path(&self, raw: &str) -> PathBuf {
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            self.user_home.join(rest)
        } else {
            PathBuf::from(raw)
        }
    }
}

fn terminal_ssh_host(info: &SshConnectionInfo) -> TerminalSshHost {
    let endpoint = match &info.user {
        Some(user) if info.port != 22 => format!("{user}@{}:{}", info.host, info.port),
        Some(user) => format!("{user}@{}", info.host),
        None if info.port != 22 => format!("{}:{}", info.host, info.port),
        None => info.host.clone(),
    };
    TerminalSshHost {
        connection_key: info.connection_key.clone(),
        alias: info.alias.clone(),
        endpoint,
    }
}

fn verification_to_outcome(verification: Option<HostKeyVerification>) -> Option<SshConnectOutcome> {
    match verification {
        Some(HostKeyVerification::Unknown {
            host,
            port,
            algorithm,
            fingerprint_sha256,
            key_base64,
        }) => Some(SshConnectOutcome::HostKeyUnknown {
            host,
            port,
            algorithm,
            fingerprint_sha256,
            key_base64,
        }),
        Some(HostKeyVerification::Mismatch {
            host,
            port,
            algorithm,
            expected_fingerprint,
            actual_fingerprint,
        }) => Some(SshConnectOutcome::HostKeyMismatch {
            host,
            port,
            algorithm,
            expected_fingerprint,
            actual_fingerprint,
        }),
        Some(HostKeyVerification::Trusted) | None => None,
    }
}
