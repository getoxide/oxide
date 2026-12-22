//! `oxide-remote` deployment, cryptographic verification, and multiplexed SSH stdio client.

use minisign_verify::{PublicKey, Signature};
use oxide_remote::passive_state::restore_preamble;
use oxide_remote::protocol::{
    ClientMessage, DaemonMessage, PROTOCOL_VERSION, PassiveTerminalState, RemoteSessionInfo,
    RemoteTerminalStatus, read_daemon_message, write_client_message,
};
use russh::Channel;
use russh::client::{Handle, Msg};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};

use crate::updates::signature::UPDATE_PUBKEY_LINE;
use crate::{Error, LockExt as _, Result, diag};

pub(crate) const REMOTE_DIR: &str = ".oxide";
pub(crate) const REMOTE_SUBDIR: &str = ".oxide/remote";
pub(crate) const REMOTE_BIN_PATH: &str = ".oxide/remote/oxide-remote";
const REMOTE_RELEASE_DOWNLOAD_BASE: &str = "https://dl.getoxide.dev/releases";
const EXEC_TIMEOUT: Duration = Duration::from_secs(5);
const RPC_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REMOTE_BINARY_BYTES: usize = 64 * 1024 * 1024;
const MAX_REMOTE_METADATA_BYTES: usize = 64 * 1024;

#[derive(Clone, Default)]
pub(crate) struct RemoteDaemonReleaseOverride {
    pub base_url: Option<String>,
    pub pubkey_b64: Option<String>,
    pub version: Option<String>,
}

/// Supported remote server OS/architecture targets for `oxide-remote`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteTarget {
    LinuxX86_64,
    LinuxAarch64,
    MacosArm64,
    MacosX86_64,
}

impl RemoteTarget {
    /// Maps `uname -s` and `uname -m` output to a supported [`RemoteTarget`].
    pub fn from_uname(sysname: &str, machine: &str) -> Option<Self> {
        let sys = sysname.trim();
        let arch = machine.trim();
        match (sys, arch) {
            ("Linux", "x86_64" | "amd64") => Some(Self::LinuxX86_64),
            ("Linux", "aarch64" | "arm64") => Some(Self::LinuxAarch64),
            ("Darwin", "arm64" | "aarch64") => Some(Self::MacosArm64),
            ("Darwin", "x86_64") => Some(Self::MacosX86_64),
            _ => None,
        }
    }

    /// Canonical target string (`linux-x86_64`, `linux-aarch64`, `macos-arm64`, `macos-x86_64`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxAarch64 => "linux-aarch64",
            Self::MacosArm64 => "macos-arm64",
            Self::MacosX86_64 => "macos-x86_64",
        }
    }

    /// Expected signed artifact file name bound in the minisign trusted comment.
    pub fn artifact_name(self) -> String {
        format!("oxide-remote-{}", self.as_str())
    }
}

/// How an active SSH host connection runs its remote Terminals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshTransportMode {
    /// Backed by the `oxide-remote` persistent PTY daemon.
    Persistent,
    /// Pure multiplexed SSHv2 PTY channels + SFTP (persistent sessions disabled or unsupported).
    DirectFallback { reason: Option<String> },
}

/// Verifies `bytes` locally against Oxide's compiled-in minisign public key, expected SHA-256 hex
/// digest, expected version, and target platform before any SFTP upload occurs.
pub fn verify_remote_binary(
    bytes: &[u8],
    signature_text: &str,
    expected_sha256_hex: &str,
    expected_version: &str,
    target: RemoteTarget,
) -> std::result::Result<(), String> {
    verify_remote_binary_with_key(
        bytes,
        signature_text,
        UPDATE_PUBKEY_LINE,
        expected_sha256_hex,
        expected_version,
        target,
    )
}

/// Verifies `bytes` against an explicit minisign `pubkey_b64`, SHA-256 hex digest, version, and
/// target platform.
pub fn verify_remote_binary_with_key(
    bytes: &[u8],
    signature_text: &str,
    pubkey_b64: &str,
    expected_sha256_hex: &str,
    expected_version: &str,
    target: RemoteTarget,
) -> std::result::Result<(), String> {
    let actual_sha256 = sha256_hex(bytes);
    if !actual_sha256.eq_ignore_ascii_case(expected_sha256_hex.trim()) {
        return Err(format!(
            "oxide-remote SHA-256 mismatch: expected {}, got {actual_sha256}",
            expected_sha256_hex.trim()
        ));
    }

    use base64::Engine as _;
    let key = PublicKey::from_base64(pubkey_b64)
        .map_err(|err| format!("invalid oxide-remote public key: {err}"))?;
    let trimmed = signature_text.trim();
    let decoded_sig;
    let raw_sig = if trimmed.starts_with("untrusted comment:") {
        trimmed
    } else {
        let sig_bytes = base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .map_err(|err| format!("invalid oxide-remote signature: {err}"))?;
        decoded_sig = String::from_utf8(sig_bytes)
            .map_err(|err| format!("invalid oxide-remote signature: {err}"))?;
        &decoded_sig
    };
    let sig = Signature::decode(raw_sig)
        .map_err(|err| format!("invalid oxide-remote signature: {err}"))?;
    key.verify(bytes, &sig, false)
        .map_err(|err| format!("oxide-remote signature verification failed: {err}"))?;

    let (signed_file, signed_version) = parse_trusted_comment(sig.trusted_comment())?;
    if signed_version != expected_version {
        return Err(format!(
            "oxide-remote signature version {signed_version} does not match expected {expected_version}"
        ));
    }
    let expected_file = target.artifact_name();
    if signed_file != expected_file {
        return Err(format!(
            "oxide-remote signature artifact {signed_file} does not match target {expected_file}"
        ));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        diag::best_effort("format sha256 byte", write!(hex, "{b:02x}"));
    }
    hex
}

fn parse_trusted_comment(comment: &str) -> std::result::Result<(&str, &str), String> {
    let mut file = None;
    let mut version = None;
    for part in comment.split('\t') {
        let Some((key, value)) = part.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("oxide-remote signature has empty {key} metadata"));
        }
        if key == "file" {
            file = Some(value);
        } else if key == "version" {
            version = Some(value);
        }
    }
    let file = file.ok_or_else(|| "oxide-remote signature is missing file metadata".to_owned())?;
    let version =
        version.ok_or_else(|| "oxide-remote signature is missing version metadata".to_owned())?;
    Ok((file, version))
}

/// Outcome of loading and verifying a locally staged `oxide-remote` binary.
pub(crate) enum StagedRemoteBinary {
    Verified(Vec<u8>),
    NotStaged,
}

/// Loads a locally cached `oxide-remote` binary for `target` and verifies its SHA-256 and minisign
/// signature. Returns `Err` if a binary is staged but fails verification (tampered/untrusted).
pub(crate) fn load_verified_staged_binary(
    oxide_home: &Path,
    version: &str,
    target: RemoteTarget,
    override_pubkey_b64: Option<&str>,
) -> Result<StagedRemoteBinary> {
    let dir = oxide_home
        .join("remote")
        .join(version)
        .join(target.as_str());
    let bin_path = dir.join("oxide-remote");
    if !bin_path.is_file() {
        return Ok(StagedRemoteBinary::NotStaged);
    }
    let bytes = std::fs::read(&bin_path)
        .map_err(|err| Error::SshHost(format!("Read staged oxide-remote binary: {err}")))?;
    let sig_path = dir.join("oxide-remote.minisig");
    let sha_path = dir.join("oxide-remote.sha256");
    let sig = std::fs::read_to_string(&sig_path).map_err(|err| {
        Error::SshHost(format!(
            "Missing or unreadable oxide-remote signature ({}): {err}",
            sig_path.display()
        ))
    })?;
    let sha = std::fs::read_to_string(&sha_path).map_err(|err| {
        Error::SshHost(format!(
            "Missing or unreadable oxide-remote sha256 ({}): {err}",
            sha_path.display()
        ))
    })?;
    let pubkey = override_pubkey_b64.unwrap_or(UPDATE_PUBKEY_LINE);
    verify_remote_binary_with_key(&bytes, &sig, pubkey, &sha, version, target)
        .map_err(Error::SshHost)?;
    Ok(StagedRemoteBinary::Verified(bytes))
}

async fn exec_capture(
    handle: &Handle<crate::ssh_transport::OxideClientHandler>,
    command: &str,
) -> Option<(Option<u32>, String)> {
    let mut channel = match handle.channel_open_session().await {
        Ok(ch) => ch,
        Err(err) => {
            diag::best_effort("open SSH exec channel for remote daemon", Err::<(), _>(err));
            return None;
        }
    };
    if let Err(err) = channel.exec(true, command).await {
        diag::best_effort("exec SSH command for remote daemon", Err::<(), _>(err));
        return None;
    }
    let mut stdout = Vec::new();
    let mut exit_status = None;
    let mut saw_eof = false;
    let mut deadline = tokio::time::Instant::now() + EXEC_TIMEOUT;
    loop {
        let msg = match tokio::time::timeout_at(deadline, channel.wait()).await {
            Ok(msg) => msg,
            Err(_) => {
                if saw_eof {
                    break;
                }
                diag::best_effort(
                    "wait for SSH exec command for remote daemon",
                    Err::<(), _>(format!("timed out running `{command}`")),
                );
                return None;
            }
        };
        match msg {
            Some(russh::ChannelMsg::Data { data }) => stdout.extend_from_slice(&data),
            Some(russh::ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
            // Wait briefly past EOF so OpenSSH's trailing ExitStatus arrives without stalling on
            // servers that close after EOF or omit ExitStatus.
            Some(russh::ChannelMsg::Eof) => {
                if exit_status.is_some() {
                    break;
                }
                saw_eof = true;
                let eof_deadline = tokio::time::Instant::now() + Duration::from_millis(250);
                if eof_deadline < deadline {
                    deadline = eof_deadline;
                }
            }
            Some(russh::ChannelMsg::Close) | None => break,
            Some(_) => {}
        }
    }
    let text = String::from_utf8_lossy(&stdout).trim().to_owned();
    Some((exit_status, text))
}

async fn ensure_remote_private_dir(sftp: &SftpSession, path: &str) -> Result<()> {
    if sftp.symlink_metadata(path).await.is_err() {
        sftp.create_dir(path).await.map_err(|err| {
            Error::SshHost(format!("Create remote private directory {path}: {err}"))
        })?;
    }
    sftp.set_metadata(
        path,
        FileAttributes {
            permissions: Some(0o700),
            ..Default::default()
        },
    )
    .await
    .map_err(|err| Error::SshHost(format!("Set 0700 on remote directory {path}: {err}")))?;
    Ok(())
}

async fn upload_remote_binary_atomic(
    handle: &Handle<crate::ssh_transport::OxideClientHandler>,
    bytes: &[u8],
) -> Result<()> {
    let channel = handle
        .channel_open_session()
        .await
        .map_err(|err| Error::SshHost(format!("Open SFTP channel for oxide-remote: {err}")))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|err| Error::SshHost(format!("Request SFTP for oxide-remote: {err}")))?;
    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|err| Error::SshHost(format!("Init SFTP for oxide-remote: {err}")))?;

    ensure_remote_private_dir(&sftp, REMOTE_DIR).await?;
    ensure_remote_private_dir(&sftp, REMOTE_SUBDIR).await?;

    let tmp_path = format!("{REMOTE_SUBDIR}/.oxide-remote.tmp.{}", std::process::id());
    let mut file = sftp
        .open_with_flags(
            &tmp_path,
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
        )
        .await
        .map_err(|err| Error::SshHost(format!("Open remote temp binary {tmp_path}: {err}")))?;
    file.write_all(bytes)
        .await
        .map_err(|err| Error::SshHost(format!("Write remote binary: {err}")))?;
    file.shutdown()
        .await
        .map_err(|err| Error::SshHost(format!("Flush remote binary: {err}")))?;
    drop(file);

    sftp.set_metadata(
        &tmp_path,
        FileAttributes {
            permissions: Some(0o700),
            ..Default::default()
        },
    )
    .await
    .map_err(|err| Error::SshHost(format!("Set 0700 on remote binary: {err}")))?;

    diag::best_effort(
        "remove previous oxide-remote binary",
        sftp.remove_file(REMOTE_BIN_PATH).await,
    );
    sftp.rename(&tmp_path, REMOTE_BIN_PATH)
        .await
        .map_err(|err| Error::SshHost(format!("Atomic rename of oxide-remote: {err}")))?;
    Ok(())
}

async fn fetch_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> std::result::Result<Vec<u8>, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|err| format!("fetch {url}: {err}"))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {} fetching {url}", response.status()));
    }
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Err(format!("{url} exceeds maximum allowed size ({len} bytes)"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| format!("read {url}: {err}"))?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{url} exceeds maximum allowed size"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn download_verify_and_cache_remote_binary(
    oxide_home: &Path,
    version: &str,
    target: RemoteTarget,
    release_override: &RemoteDaemonReleaseOverride,
) -> std::result::Result<Vec<u8>, String> {
    let base_url = release_override
        .base_url
        .as_deref()
        .map(|url| url.trim_end_matches('/').to_owned())
        .unwrap_or_else(|| format!("{REMOTE_RELEASE_DOWNLOAD_BASE}/v{version}"));
    let artifact = target.artifact_name();
    let bin_url = format!("{base_url}/{artifact}");
    let sig_url = format!("{base_url}/{artifact}.minisig");
    let sha_url = format!("{base_url}/{artifact}.sha256");

    let client = reqwest::Client::builder()
        .https_only(!cfg!(debug_assertions))
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(format!("Oxide/{version}"))
        .build()
        .map_err(|err| format!("build HTTP client: {err}"))?;

    let bytes = fetch_bounded_bytes(&client, &bin_url, MAX_REMOTE_BINARY_BYTES).await?;
    let sig_bytes = fetch_bounded_bytes(&client, &sig_url, MAX_REMOTE_METADATA_BYTES).await?;
    let sha_bytes = fetch_bounded_bytes(&client, &sha_url, MAX_REMOTE_METADATA_BYTES).await?;

    let sig = String::from_utf8(sig_bytes)
        .map_err(|err| format!("invalid UTF-8 in oxide-remote signature: {err}"))?;
    let sha = String::from_utf8(sha_bytes)
        .map_err(|err| format!("invalid UTF-8 in oxide-remote sha256: {err}"))?;

    let pubkey = release_override
        .pubkey_b64
        .as_deref()
        .unwrap_or(UPDATE_PUBKEY_LINE);
    verify_remote_binary_with_key(&bytes, &sig, pubkey, &sha, version, target)?;

    let cache_dir = oxide_home
        .join("remote")
        .join(version)
        .join(target.as_str());
    diag::best_effort(
        "cache verified oxide-remote binary",
        (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&cache_dir)?;
            std::fs::write(cache_dir.join("oxide-remote"), &bytes)?;
            std::fs::write(cache_dir.join("oxide-remote.minisig"), sig.as_bytes())?;
            std::fs::write(cache_dir.join("oxide-remote.sha256"), sha.as_bytes())?;
            Ok(())
        })(),
    );

    Ok(bytes)
}

/// Result of preparing the remote daemon before entering persistent or fallback mode.
pub(crate) enum PrepareRemoteDaemonOutcome {
    Ready(SshTransportMode),
    NeedsInstall { version: String },
}

/// Ensures `oxide-remote` is available on the remote host (or returns `DirectFallback` when
/// disabled/unsupported/download-failed). Fails hard if a staged local binary fails signature/hash check.
pub(crate) async fn prepare_remote_daemon(
    handle: &Handle<crate::ssh_transport::OxideClientHandler>,
    oxide_home: &Path,
    persistent_enabled: bool,
    install_policy: crate::ssh_transport::RemoteDaemonInstallPolicy,
    release_override: Option<RemoteDaemonReleaseOverride>,
) -> Result<PrepareRemoteDaemonOutcome> {
    use crate::ssh_transport::RemoteDaemonInstallPolicy;

    if !persistent_enabled {
        return Ok(PrepareRemoteDaemonOutcome::Ready(
            SshTransportMode::DirectFallback {
                reason: Some("Persistent sessions disabled for host".to_owned()),
            },
        ));
    }

    let uname_out = match exec_capture(handle, "uname -s -m").await {
        Some((Some(0), out)) => out,
        Some((code, out)) => {
            return Ok(PrepareRemoteDaemonOutcome::Ready(
                SshTransportMode::DirectFallback {
                    reason: Some(format!(
                        "Remote host uname failed (exit {code:?}, output: {out:?})"
                    )),
                },
            ));
        }
        None => {
            return Ok(PrepareRemoteDaemonOutcome::Ready(
                SshTransportMode::DirectFallback {
                    reason: Some("Remote host did not respond to uname".to_owned()),
                },
            ));
        }
    };
    let mut parts = uname_out.split_whitespace();
    let (Some(sysname), Some(machine)) = (parts.next(), parts.next()) else {
        return Ok(PrepareRemoteDaemonOutcome::Ready(
            SshTransportMode::DirectFallback {
                reason: Some(format!("Unrecognized remote uname output: {uname_out}")),
            },
        ));
    };
    let Some(target) = RemoteTarget::from_uname(sysname, machine) else {
        return Ok(PrepareRemoteDaemonOutcome::Ready(
            SshTransportMode::DirectFallback {
                reason: Some(format!("Unsupported remote platform {sysname} {machine}")),
            },
        ));
    };

    let release_override = release_override.unwrap_or_default();
    let expected_version = release_override
        .version
        .as_deref()
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let expected_banner = format!("oxide-remote {expected_version}");
    if let Some((Some(0), ver_out)) =
        exec_capture(handle, &format!("{REMOTE_BIN_PATH} version")).await
        && ver_out == expected_banner
    {
        return Ok(PrepareRemoteDaemonOutcome::Ready(
            SshTransportMode::Persistent,
        ));
    }

    if install_policy == RemoteDaemonInstallPolicy::Prompt {
        return Ok(PrepareRemoteDaemonOutcome::NeedsInstall {
            version: expected_version.to_owned(),
        });
    }
    if install_policy == RemoteDaemonInstallPolicy::Skip {
        return Ok(PrepareRemoteDaemonOutcome::Ready(
            SshTransportMode::DirectFallback {
                reason: Some("oxide-remote not installed on remote host".to_owned()),
            },
        ));
    }

    // Verify local staged binary BEFORE attempting any SFTP upload; on cache miss, download from
    // the release URL, verify signature + SHA-256, and cache locally before uploading.
    let bin_bytes = match load_verified_staged_binary(
        oxide_home,
        expected_version,
        target,
        release_override.pubkey_b64.as_deref(),
    )? {
        StagedRemoteBinary::Verified(bytes) => bytes,
        StagedRemoteBinary::NotStaged => {
            match download_verify_and_cache_remote_binary(
                oxide_home,
                expected_version,
                target,
                &release_override,
            )
            .await
            {
                Ok(bytes) => bytes,
                Err(err) => {
                    if err.contains("HTTP 404") {
                        return Ok(PrepareRemoteDaemonOutcome::Ready(
                            SshTransportMode::DirectFallback {
                                reason: Some(format!(
                                    "oxide-remote not published for v{expected_version}"
                                )),
                            },
                        ));
                    }
                    diag::best_effort(
                        "download and verify oxide-remote",
                        Err::<(), _>(err.as_str()),
                    );
                    return Ok(PrepareRemoteDaemonOutcome::Ready(
                        SshTransportMode::DirectFallback {
                            reason: Some(format!("oxide-remote unavailable ({err})")),
                        },
                    ));
                }
            }
        }
    };

    if let Err(err) = upload_remote_binary_atomic(handle, &bin_bytes).await {
        return Ok(PrepareRemoteDaemonOutcome::Ready(
            SshTransportMode::DirectFallback {
                reason: Some(format!("Remote upload unavailable ({err})")),
            },
        ));
    }
    Ok(PrepareRemoteDaemonOutcome::Ready(
        SshTransportMode::Persistent,
    ))
}

pub(crate) enum SessionSinkEvent {
    Output(Vec<u8>),
    CwdChanged(String),
    ForegroundChanged(Vec<String>),
    StatusChanged(Option<RemoteTerminalStatus>),
    Exited,
}

type SessionSink = mpsc::UnboundedSender<SessionSinkEvent>;
type WatchMap = Arc<Mutex<HashMap<String, Sender<()>>>>;

/// Guard that unregisters a remote `oxide-remote` filesystem watch when dropped.
pub(crate) struct RemoteWatchGuard {
    watch_id: String,
    cmd_tx: mpsc::UnboundedSender<ClientMessage>,
    watches: WatchMap,
}

impl Drop for RemoteWatchGuard {
    fn drop(&mut self) {
        self.watches.lock_recover().remove(&self.watch_id);
        diag::best_effort(
            "unwatch remote folders",
            self.cmd_tx.send(ClientMessage::UnwatchFolders {
                watch_id: self.watch_id.clone(),
            }),
        );
    }
}

fn reply_oneshot<T>(tx: oneshot::Sender<T>, value: T) {
    if tx.send(value).is_err() {
        diag::best_effort(
            "deliver oxide-remote rpc reply",
            Err::<(), _>("receiver dropped"),
        );
    }
}

enum PendingRpc {
    ListSessions(oneshot::Sender<Result<Vec<RemoteSessionInfo>>>),
    CreateSession(oneshot::Sender<Result<RemoteSessionInfo>>),
    AttachSession(oneshot::Sender<Result<(RemoteSessionInfo, Vec<u8>, PassiveTerminalState)>>),
}

/// Active multiplexed connection to the remote `oxide-remote` daemon over an SSH `exec` channel.
pub(crate) struct RemoteSshClient {
    cmd_tx: mpsc::UnboundedSender<ClientMessage>,
    pending: Arc<Mutex<VecDeque<PendingRpc>>>,
    sinks: Arc<Mutex<HashMap<String, SessionSink>>>,
    watches: WatchMap,
    next_watch_id: AtomicU64,
}

impl RemoteSshClient {
    /// Spawns `oxide-remote stdio` over an SSH `exec` channel and completes the `Hello`/`Welcome`
    /// handshake.
    pub(crate) async fn connect(
        handle: &Handle<crate::ssh_transport::OxideClientHandler>,
    ) -> Result<Self> {
        let channel = handle
            .channel_open_session()
            .await
            .map_err(|err| Error::SshHost(format!("Open oxide-remote channel: {err}")))?;
        channel
            .exec(true, format!("{REMOTE_BIN_PATH} stdio"))
            .await
            .map_err(|err| Error::SshHost(format!("Start oxide-remote stdio: {err}")))?;

        let stream = channel.into_stream();
        let (mut reader, mut writer) = tokio::io::split(stream);

        let mut hello_buf = Vec::new();
        write_client_message(
            &mut hello_buf,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
        )
        .map_err(|err| Error::SshHost(format!("Encode Hello: {err}")))?;
        writer
            .write_all(&hello_buf)
            .await
            .map_err(|err| Error::SshHost(format!("Send Hello: {err}")))?;
        writer
            .flush()
            .await
            .map_err(|err| Error::SshHost(format!("Flush Hello: {err}")))?;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientMessage>();
        let pending: Arc<Mutex<VecDeque<PendingRpc>>> = Arc::new(Mutex::new(VecDeque::new()));
        let sinks: Arc<Mutex<HashMap<String, SessionSink>>> = Arc::new(Mutex::new(HashMap::new()));
        let watches: WatchMap = Arc::new(Mutex::new(HashMap::new()));
        let (welcome_tx, welcome_rx) = oneshot::channel::<Result<()>>();

        tokio::spawn(async move {
            let mut frame = Vec::new();
            while let Some(msg) = cmd_rx.recv().await {
                frame.clear();
                if write_client_message(&mut frame, &msg).is_err() {
                    break;
                }
                while frame.len() < 64 * 1024 {
                    let Ok(next) = cmd_rx.try_recv() else {
                        break;
                    };
                    if write_client_message(&mut frame, &next).is_err() {
                        break;
                    }
                }
                if writer.write_all(&frame).await.is_err() {
                    break;
                }
                diag::best_effort("flush oxide-remote frame", writer.flush().await);
            }
        });

        let pending_reader = Arc::clone(&pending);
        let sinks_reader = Arc::clone(&sinks);
        let watches_reader = Arc::clone(&watches);
        tokio::spawn(async move {
            let mut welcome_tx = Some(welcome_tx);
            let mut rx_buf = Vec::<u8>::new();
            let mut tmp = [0u8; 16 * 1024];
            loop {
                let n = match reader.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                rx_buf.extend_from_slice(&tmp[..n]);
                let mut offset = 0usize;
                while rx_buf.len() - offset >= 4 {
                    let frame_len = u32::from_be_bytes([
                        rx_buf[offset],
                        rx_buf[offset + 1],
                        rx_buf[offset + 2],
                        rx_buf[offset + 3],
                    ]) as usize;
                    if frame_len == 0 || frame_len > 16 * 1024 * 1024 {
                        rx_buf.clear();
                        offset = 0;
                        break;
                    }
                    if rx_buf.len() - offset < 4 + frame_len {
                        break;
                    }
                    let mut cursor = std::io::Cursor::new(&rx_buf[offset..offset + 4 + frame_len]);
                    match read_daemon_message(&mut cursor) {
                        Ok(Some(msg)) => {
                            offset += 4 + frame_len;
                            Self::dispatch_daemon_message(
                                msg,
                                &mut welcome_tx,
                                &pending_reader,
                                &sinks_reader,
                                &watches_reader,
                            );
                        }
                        Ok(None) => break,
                        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
                        Err(_) => {
                            rx_buf.clear();
                            offset = 0;
                            break;
                        }
                    }
                }
                if offset > 0 {
                    rx_buf.drain(..offset);
                }
            }
            if let Some(tx) = welcome_tx.take() {
                reply_oneshot(
                    tx,
                    Err(Error::SshHost(
                        "oxide-remote channel closed before Welcome".to_owned(),
                    )),
                );
            }
            let mut pending_guard = pending_reader.lock_recover();
            while let Some(rpc) = pending_guard.pop_front() {
                let err = Error::SshHost("oxide-remote connection closed".to_owned());
                match rpc {
                    PendingRpc::ListSessions(tx) => reply_oneshot(tx, Err(err)),
                    PendingRpc::CreateSession(tx) => reply_oneshot(tx, Err(err)),
                    PendingRpc::AttachSession(tx) => reply_oneshot(tx, Err(err)),
                }
            }
            let mut sinks_guard = sinks_reader.lock_recover();
            for (_, sink) in sinks_guard.drain() {
                diag::best_effort(
                    "notify oxide-remote sink exited",
                    sink.send(SessionSinkEvent::Exited),
                );
            }
            watches_reader.lock_recover().clear();
        });

        match tokio::time::timeout(RPC_TIMEOUT, welcome_rx).await {
            Ok(Ok(Ok(()))) => Ok(Self {
                cmd_tx,
                pending,
                sinks,
                watches,
                next_watch_id: AtomicU64::new(1),
            }),
            Ok(Ok(Err(err))) => Err(err),
            Ok(Err(_)) => Err(Error::SshHost(
                "oxide-remote handshake cancelled".to_owned(),
            )),
            Err(_) => Err(Error::SshHost(
                "oxide-remote handshake timed out".to_owned(),
            )),
        }
    }

    fn dispatch_daemon_message(
        msg: DaemonMessage,
        welcome_tx: &mut Option<oneshot::Sender<Result<()>>>,
        pending: &Mutex<VecDeque<PendingRpc>>,
        sinks: &Mutex<HashMap<String, SessionSink>>,
        watches: &WatchMap,
    ) {
        match msg {
            DaemonMessage::Welcome { .. } => {
                if let Some(tx) = welcome_tx.take() {
                    reply_oneshot(tx, Ok(()));
                }
            }
            DaemonMessage::SessionList { sessions } => {
                if let Some(PendingRpc::ListSessions(tx)) = pending.lock_recover().pop_front() {
                    reply_oneshot(tx, Ok(sessions));
                }
            }
            DaemonMessage::SessionCreated { session } => {
                if let Some(PendingRpc::CreateSession(tx)) = pending.lock_recover().pop_front() {
                    reply_oneshot(tx, Ok(session));
                }
            }
            DaemonMessage::Attached {
                session,
                scrollback,
                state,
            } => {
                if let Some(PendingRpc::AttachSession(tx)) = pending.lock_recover().pop_front() {
                    reply_oneshot(tx, Ok((session, scrollback, state)));
                }
            }
            DaemonMessage::Output { session_id, data } => {
                if let Some(sink) = sinks.lock_recover().get(&session_id) {
                    diag::best_effort(
                        "deliver oxide-remote output",
                        sink.send(SessionSinkEvent::Output(data)),
                    );
                }
            }
            DaemonMessage::SessionExited { session_id, .. }
            | DaemonMessage::SessionClosed { session_id } => {
                if let Some(sink) = sinks.lock_recover().remove(&session_id) {
                    diag::best_effort(
                        "deliver oxide-remote exit",
                        sink.send(SessionSinkEvent::Exited),
                    );
                }
            }
            DaemonMessage::SessionCwdChanged { session_id, cwd } => {
                if let Some(sink) = sinks.lock_recover().get(&session_id) {
                    diag::best_effort(
                        "deliver oxide-remote cwd",
                        sink.send(SessionSinkEvent::CwdChanged(cwd)),
                    );
                }
            }
            DaemonMessage::SessionForegroundChanged {
                session_id,
                programs,
            } => {
                if let Some(sink) = sinks.lock_recover().get(&session_id) {
                    diag::best_effort(
                        "deliver oxide-remote foreground",
                        sink.send(SessionSinkEvent::ForegroundChanged(programs)),
                    );
                }
            }
            DaemonMessage::SessionStatusChanged { session_id, status } => {
                if let Some(sink) = sinks.lock_recover().get(&session_id) {
                    diag::best_effort(
                        "deliver oxide-remote status",
                        sink.send(SessionSinkEvent::StatusChanged(status)),
                    );
                }
            }
            DaemonMessage::WatchChanged { watch_id } => {
                if let Some(tx) = watches.lock_recover().get(&watch_id) {
                    diag::best_effort("deliver oxide-remote watch change", tx.send(()));
                }
            }
            DaemonMessage::Error { message } => {
                if let Some(tx) = welcome_tx.take() {
                    reply_oneshot(tx, Err(Error::SshHost(message)));
                    return;
                }
                if let Some(rpc) = pending.lock_recover().pop_front() {
                    let err = Error::SshHost(message);
                    match rpc {
                        PendingRpc::ListSessions(tx) => reply_oneshot(tx, Err(err)),
                        PendingRpc::CreateSession(tx) => reply_oneshot(tx, Err(err)),
                        PendingRpc::AttachSession(tx) => reply_oneshot(tx, Err(err)),
                    }
                }
            }
            DaemonMessage::Pong => {}
        }
    }

    pub(crate) async fn list_sessions(&self) -> Result<Vec<RemoteSessionInfo>> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock_recover()
            .push_back(PendingRpc::ListSessions(tx));
        self.cmd_tx
            .send(ClientMessage::ListSessions)
            .map_err(|_| Error::SshHost("oxide-remote client closed".to_owned()))?;
        tokio::time::timeout(RPC_TIMEOUT, rx)
            .await
            .map_err(|_| Error::SshHost("oxide-remote list_sessions timed out".to_owned()))?
            .map_err(|_| Error::SshHost("oxide-remote list_sessions cancelled".to_owned()))?
    }

    pub(crate) async fn create_session(
        &self,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
    ) -> Result<RemoteSessionInfo> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock_recover()
            .push_back(PendingRpc::CreateSession(tx));
        self.cmd_tx
            .send(ClientMessage::CreateSession {
                cols,
                rows,
                cwd,
                shell: None,
            })
            .map_err(|_| Error::SshHost("oxide-remote client closed".to_owned()))?;
        tokio::time::timeout(RPC_TIMEOUT, rx)
            .await
            .map_err(|_| Error::SshHost("oxide-remote create_session timed out".to_owned()))?
            .map_err(|_| Error::SshHost("oxide-remote create_session cancelled".to_owned()))?
    }

    pub(crate) async fn attach_session(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
        sink: SessionSink,
    ) -> Result<(RemoteSessionInfo, Vec<u8>, PassiveTerminalState)> {
        self.sinks
            .lock_recover()
            .insert(session_id.to_owned(), sink);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock_recover()
            .push_back(PendingRpc::AttachSession(tx));
        if self
            .cmd_tx
            .send(ClientMessage::AttachSession {
                session_id: session_id.to_owned(),
                cols,
                rows,
            })
            .is_err()
        {
            self.sinks.lock_recover().remove(session_id);
            return Err(Error::SshHost("oxide-remote client closed".to_owned()));
        }
        let res = tokio::time::timeout(RPC_TIMEOUT, rx)
            .await
            .map_err(|_| Error::SshHost("oxide-remote attach_session timed out".to_owned()))?
            .map_err(|_| Error::SshHost("oxide-remote attach_session cancelled".to_owned()))?;
        match res {
            Ok((info, scrollback, state)) => {
                let mut replay = Vec::with_capacity(scrollback.len() + 128);
                if state.alt_screen && !contains_alt_screen_enter(&scrollback) {
                    replay.extend_from_slice(b"\x1b[?1049h");
                }
                replay.extend_from_slice(&scrollback);
                // Emit live modes after scrollback so authoritative daemon state always wins over
                // older sequences inside the ring buffer.
                replay.extend_from_slice(&restore_preamble(&state));
                Ok((info, replay, state))
            }
            Err(err) => {
                self.sinks.lock_recover().remove(session_id);
                Err(err)
            }
        }
    }

    pub(crate) fn watch_folders(
        &self,
        root: &str,
        dirs: &[String],
    ) -> Result<(RemoteWatchGuard, Receiver<()>)> {
        let id = self.next_watch_id.fetch_add(1, Ordering::Relaxed);
        let watch_id = format!("watch-{id}");
        let (tx, rx) = channel();
        self.watches.lock_recover().insert(watch_id.clone(), tx);
        if self
            .cmd_tx
            .send(ClientMessage::WatchFolders {
                watch_id: watch_id.clone(),
                root: root.to_owned(),
                dirs: dirs.to_vec(),
            })
            .is_err()
        {
            self.watches.lock_recover().remove(&watch_id);
            return Err(Error::SshHost("oxide-remote client closed".to_owned()));
        }
        Ok((
            RemoteWatchGuard {
                watch_id,
                cmd_tx: self.cmd_tx.clone(),
                watches: Arc::clone(&self.watches),
            },
            rx,
        ))
    }

    pub(crate) fn send_input(&self, session_id: &str, data: Vec<u8>) -> Result<()> {
        self.cmd_tx
            .send(ClientMessage::Input {
                session_id: session_id.to_owned(),
                data,
            })
            .map_err(|_| Error::SshHost("oxide-remote client closed".to_owned()))
    }

    pub(crate) fn send_resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<()> {
        self.cmd_tx
            .send(ClientMessage::Resize {
                session_id: session_id.to_owned(),
                cols,
                rows,
            })
            .map_err(|_| Error::SshHost("oxide-remote client closed".to_owned()))
    }

    pub(crate) fn send_close(&self, session_id: &str) {
        self.sinks.lock_recover().remove(session_id);
        diag::best_effort(
            "close oxide-remote session",
            self.cmd_tx.send(ClientMessage::CloseSession {
                session_id: session_id.to_owned(),
            }),
        );
    }

    pub(crate) fn send_detach(&self, session_id: &str) {
        self.sinks.lock_recover().remove(session_id);
        diag::best_effort(
            "detach oxide-remote session",
            self.cmd_tx.send(ClientMessage::DetachSession {
                session_id: session_id.to_owned(),
            }),
        );
    }
}

fn contains_alt_screen_enter(bytes: &[u8]) -> bool {
    const MARKERS: [&[u8]; 3] = [b"\x1b[?1049h", b"\x1b[?1047h", b"\x1b[?47h"];
    MARKERS
        .iter()
        .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle))
}

/// Ensures `Channel<Msg>` type is referenced cleanly.
#[allow(dead_code)]
fn _channel_type_check(_: Channel<Msg>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_uname_to_supported_targets_and_rejects_windows() {
        assert_eq!(
            RemoteTarget::from_uname("Linux", "x86_64"),
            Some(RemoteTarget::LinuxX86_64)
        );
        assert_eq!(
            RemoteTarget::from_uname("Linux", "aarch64"),
            Some(RemoteTarget::LinuxAarch64)
        );
        assert_eq!(
            RemoteTarget::from_uname("Darwin", "arm64"),
            Some(RemoteTarget::MacosArm64)
        );
        assert_eq!(
            RemoteTarget::from_uname("Darwin", "x86_64"),
            Some(RemoteTarget::MacosX86_64)
        );
        assert_eq!(RemoteTarget::from_uname("Windows_NT", "x86_64"), None);
        assert_eq!(RemoteTarget::from_uname("FreeBSD", "amd64"), None);
    }

    #[test]
    fn rejects_corrupted_binary_or_mismatched_hash_or_signature() {
        let payload = b"fake-oxide-remote-binary";
        let sha = sha256_hex(payload);
        let err = verify_remote_binary(
            payload,
            "not-a-valid-signature",
            &sha,
            "1.0.6",
            RemoteTarget::LinuxX86_64,
        )
        .unwrap_err();
        assert!(err.contains("signature"));

        let hash_err = verify_remote_binary(
            b"tampered",
            "not-a-valid-signature",
            &sha,
            "1.0.6",
            RemoteTarget::LinuxX86_64,
        )
        .unwrap_err();
        assert!(hash_err.contains("SHA-256 mismatch"));
    }
}
