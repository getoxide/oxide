//! Hardened SSH file upload over `ssh` stdin (ADR-0016).

use crate::redact::redact_url_credentials;
use crate::{Core, Error, Result};
use oxide_platform::command::{find_in, resolved_command};
use oxide_platform::diag;
use oxide_platform::process::hide_console;
use oxide_platform::sync::LockExt;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt as _;

const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_STDOUT_BYTES: usize = 4 * 1024;
const MAX_STDERR_BYTES: usize = 8 * 1024;

static NEXT_REMOTE_SEQ: AtomicU64 = AtomicU64::new(1);

const WRAPPERS: &[&str] = &[
    "env",
    "sudo",
    "doas",
    "command",
    "exec",
    "nohup",
    "time",
    "nice",
    "ionice",
    "chrt",
    "setsid",
    "caffeinate",
    "stdbuf",
    "sshpass",
];

/// OpenSSH single-letter flags that consume the following argument (or inline suffix).
pub const SSH_VALUE_FLAGS: &[char] = &[
    'B', 'b', 'c', 'D', 'E', 'e', 'F', 'I', 'i', 'J', 'L', 'l', 'm', 'O', 'o', 'p', 'Q', 'R', 'S',
    'W', 'w',
];

const FORWARDED_VALUE_FLAGS: &[char] = &['p', 'i', 'J', 'F', 'l', 'S', 'c', 'b', 'B'];

const ALLOWED_SSH_OPTIONS: &[&str] = &[
    "port",
    "user",
    "identityfile",
    "identitiesonly",
    "proxyjump",
    "controlpath",
    "controlmaster",
    "stricthostkeychecking",
    "userknownhostsfile",
    "addressfamily",
    "serveraliveinterval",
    "connecttimeout",
    "pkcs11provider",
    "securitykeyprovider",
];

/// A local file queued for SSH upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshUploadItem {
    pub path: PathBuf,
    /// When `true` (e.g. materialized clipboard image), Core deletes the local file after the
    /// upload finishes, fails, or is cancelled.
    pub remove_after: bool,
}

/// Live progress snapshot reported while streaming a file over `ssh` stdin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshUploadProgress {
    pub file_index: usize,
    pub file_count: usize,
    pub file_name: String,
    pub bytes_sent: u64,
    pub total_bytes: u64,
}

/// Cooperative cancellation handle for an in-flight SSH upload.
#[derive(Debug, Clone, Default)]
pub struct SshUploadCancel(Arc<AtomicBool>);

impl SshUploadCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Seam for running SSH file uploads (real `ssh` in production, fake/mock in UI tests).
pub trait SshTransferRunner: Send + Sync + 'static {
    fn upload_files(
        &self,
        ssh_command: &str,
        items: &[SshUploadItem],
        max_bytes: u64,
        cancel: &SshUploadCancel,
        on_progress: &mut dyn FnMut(SshUploadProgress),
    ) -> Result<Vec<String>>;
}

#[derive(Default)]
pub(crate) struct RealSshTransferRunner {
    search_path: Mutex<Option<Vec<PathBuf>>>,
    control_dir: Mutex<Option<PathBuf>>,
}

impl RealSshTransferRunner {
    pub(crate) fn set_search_path(&self, dirs: Option<Vec<PathBuf>>) {
        *self.search_path.lock_recover() = dirs;
    }

    pub(crate) fn set_control_dir(&self, dir: Option<PathBuf>) {
        *self.control_dir.lock_recover() = dir;
    }
}

impl SshTransferRunner for RealSshTransferRunner {
    fn upload_files(
        &self,
        ssh_command: &str,
        items: &[SshUploadItem],
        max_bytes: u64,
        cancel: &SshUploadCancel,
        on_progress: &mut dyn FnMut(SshUploadProgress),
    ) -> Result<Vec<String>> {
        let search_path = self.search_path.lock_recover().clone();
        let control_dir = self.control_dir.lock_recover().clone();
        upload_files_real(
            ssh_command,
            items,
            max_bytes,
            search_path.as_deref(),
            control_dir.as_deref(),
            cancel,
            on_progress,
        )
    }
}

/// Removes temporary clipboard files when dropped, regardless of how the upload exits.
pub(crate) struct TempFileCleanupGuard<'a>(pub(crate) &'a [SshUploadItem]);

impl Drop for TempFileCleanupGuard<'_> {
    fn drop(&mut self) {
        for item in self.0 {
            if item.remove_after && item.path.exists() {
                diag::best_effort(
                    "ssh_upload: remove temp file",
                    std::fs::remove_file(&item.path),
                );
            }
        }
    }
}

/// Validated, transport-safe SSH connection target and flags extracted from a running command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshUploadTarget {
    pub destination: String,
    pub forwarded_args: Vec<String>,
}

impl SshUploadTarget {
    /// Builds the hardened `ssh` argument array with `BatchMode=yes`, `ConnectTimeout=10`,
    /// `-T`, forwarded transport-safe flags, `--`, destination, and the remote shell command.
    pub fn build_args(&self, remote_command: &str) -> Vec<String> {
        self.build_args_with_control_path(remote_command, None)
    }

    /// Like [`Self::build_args`], optionally injecting `-o ControlPath=<path>` so the upload
    /// multiplexes over an active Oxide terminal SSH master socket.
    pub fn build_args_with_control_path(
        &self,
        remote_command: &str,
        control_path: Option<&Path>,
    ) -> Vec<String> {
        let mut args = vec![
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            "ConnectTimeout=10".to_string(),
            "-T".to_string(),
        ];
        if let Some(path) = control_path.and_then(|p| p.to_str()) {
            args.push("-o".to_string());
            args.push(format!("ControlPath={path}"));
        }
        args.extend(self.forwarded_args.iter().cloned());
        args.push("--".to_string());
        args.push(self.destination.clone());
        args.push(remote_command.to_string());
        args
    }

    /// Whether the user's `ssh` command already specifies `-S` or `-o ControlPath=...`.
    pub fn has_control_path_or_socket(&self) -> bool {
        let mut i = 0;
        while i < self.forwarded_args.len() {
            let arg = self.forwarded_args[i].as_str();
            if arg == "-S" {
                return true;
            }
            if arg == "-o"
                && let Some(opt) = self.forwarded_args.get(i + 1)
                && opt.to_ascii_lowercase().starts_with("controlpath=")
            {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Builds arguments for `ssh -O check` to test whether a ControlMaster socket is active.
    pub fn build_control_check_args(&self, control_path: &Path) -> Option<Vec<String>> {
        let path = control_path.to_str()?;
        let mut args = vec![
            "-O".to_string(),
            "check".to_string(),
            "-o".to_string(),
            format!("ControlPath={path}"),
        ];
        args.extend(self.forwarded_args.iter().cloned());
        args.push("--".to_string());
        args.push(self.destination.clone());
        Some(args)
    }
}

/// Parses an interactive `ssh` command string and extracts only transport-safe flags and the
/// destination, rejecting command-execution `-o` keys, flag-like destinations, and control bytes.
pub fn parse_ssh_upload_target(ssh_command: &str) -> Result<SshUploadTarget> {
    if contains_control_bytes(ssh_command) {
        return Err(Error::Terminal(
            "SSH command contains invalid control characters.".into(),
        ));
    }
    let tokens = tokenize_first_segment(ssh_command);
    if tokens.is_empty() {
        return Err(Error::Terminal(
            "Cannot infer SSH target from an empty command.".into(),
        ));
    }

    let index = strip_command_wrappers(&tokens);

    let Some(head) = tokens.get(index) else {
        return Err(Error::Terminal(
            "Cannot infer SSH target from this command.".into(),
        ));
    };
    let prog = normalize_command_token(head);
    if prog != "ssh" && prog != "slogin" {
        return Err(Error::Terminal(
            "Cannot infer SSH target from this command. File upload is supported for direct `ssh` sessions only.".into(),
        ));
    }

    let args = &tokens[index + 1..];
    let mut forwarded_args = Vec::new();
    let mut destination: Option<String> = None;
    let mut after_double_dash = false;
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        if contains_control_bytes(arg) {
            return Err(Error::Terminal(
                "SSH argument contains invalid control characters.".into(),
            ));
        }
        if after_double_dash || !arg.starts_with('-') || arg == "-" {
            if destination.is_none() {
                if arg.starts_with('-') {
                    return Err(Error::Terminal(
                        "Invalid SSH destination starting with `-`.".into(),
                    ));
                }
                destination = Some(arg.to_string());
                break;
            }
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }

        for (offset, flag) in arg[1..].char_indices() {
            if SSH_VALUE_FLAGS.contains(&flag) {
                let inline_val = &arg[1 + offset + flag.len_utf8()..];
                let val = if !inline_val.is_empty() {
                    Some(inline_val)
                } else {
                    i += 1;
                    args.get(i).map(String::as_str)
                };
                let Some(val) = val else {
                    return Err(Error::Terminal(format!(
                        "SSH flag `-{flag}` is missing a value."
                    )));
                };
                if contains_control_bytes(val) {
                    return Err(Error::Terminal(
                        "SSH flag value contains invalid control characters.".into(),
                    ));
                }
                if flag == 'o' {
                    let normalized = validate_ssh_option(val)?;
                    forwarded_args.push("-o".to_string());
                    forwarded_args.push(normalized);
                } else if FORWARDED_VALUE_FLAGS.contains(&flag) {
                    forwarded_args.push(format!("-{flag}"));
                    forwarded_args.push(val.to_string());
                }
                break;
            }
            if flag == '4' || flag == '6' {
                forwarded_args.push(format!("-{flag}"));
            }
        }
        i += 1;
    }

    let Some(destination) = destination.filter(|d| !d.is_empty()) else {
        return Err(Error::Terminal(
            "Cannot infer SSH destination from this command.".into(),
        ));
    };
    if destination.starts_with('-') {
        return Err(Error::Terminal(
            "Invalid SSH destination starting with `-`.".into(),
        ));
    }
    if contains_control_bytes(&destination) {
        return Err(Error::Terminal(
            "SSH destination contains invalid control characters.".into(),
        ));
    }

    Ok(SshUploadTarget {
        destination,
        forwarded_args,
    })
}

fn validate_ssh_option(option: &str) -> Result<String> {
    let trimmed = option.trim();
    let split = trimmed
        .split_once('=')
        .or_else(|| trimmed.split_once(char::is_whitespace));
    let Some((key, value)) = split else {
        return Err(Error::Terminal(format!(
            "Invalid SSH `-o` option `{trimmed}`."
        )));
    };
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() || value.is_empty() {
        return Err(Error::Terminal(format!(
            "Invalid SSH `-o` option `{trimmed}`."
        )));
    }
    if contains_control_bytes(key) || contains_control_bytes(value) {
        return Err(Error::Terminal(
            "SSH `-o` option contains invalid control characters.".into(),
        ));
    }
    let key_lower = key.to_ascii_lowercase();
    if !ALLOWED_SSH_OPTIONS.contains(&key_lower.as_str()) {
        return Err(Error::Terminal(format!(
            "SSH option `{key}` is not allowed for background file upload."
        )));
    }
    Ok(format!("{key}={value}"))
}

fn contains_control_bytes(text: &str) -> bool {
    text.chars().any(|c| c == '\0' || c.is_control())
}

/// Generates a strictly `[A-Za-z0-9._-]` filename inside Oxide so arbitrary local filenames are
/// never interpolated into a remote shell.
pub fn safe_remote_filename(local_path: &Path) -> String {
    let seq = NEXT_REMOTE_SEQ.fetch_add(1, Ordering::Relaxed);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let ext: String = local_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();

    let raw_stem = local_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let stem: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect::<String>()
        .trim_matches(|c| c == '.' || c == '-')
        .to_string();

    let base = if stem.is_empty() {
        format!("oxide-{now_ms}-{seq}")
    } else {
        format!("oxide-{now_ms}-{seq}-{stem}")
    };

    if ext.is_empty() {
        base
    } else {
        format!("{base}.{ext}")
    }
}

/// Builds the POSIX remote command that creates/verifies the per-user private drop directory
/// (`umask 077`, `-d`, `-O`, `! -L`), reads stdin into `safe_name`, and prints the path.
pub fn remote_upload_command(safe_name: &str) -> Result<String> {
    if safe_name.is_empty()
        || safe_name.starts_with('-')
        || safe_name.starts_with('.')
        || !safe_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    {
        return Err(Error::Terminal("Invalid generated remote filename.".into()));
    }
    Ok(format!(
        "umask 077 && d=\"${{XDG_RUNTIME_DIR:-/tmp}}/oxide-drops-$(id -u)\" && mkdir -p \"$d\" && [ -d \"$d\" ] && [ -O \"$d\" ] && [ ! -L \"$d\" ] && f=\"$d/{safe_name}\" && cat > \"$f\" && printf '%s\\n' \"$f\""
    ))
}

/// Resolves the `ssh` binary via `oxide-platform::command::find_in` (and platform fallback).
fn resolve_ssh_executable_in(search_path: Option<&[PathBuf]>) -> Result<PathBuf> {
    let pathext = std::env::var_os("PATHEXT");
    if let Some(dirs) = search_path {
        let joined = std::env::join_paths(dirs).unwrap_or_else(|_| OsString::new());
        if let Some(found) = find_in(&joined, OsStr::new("ssh"), pathext.as_deref()) {
            return Ok(found);
        }
        return Err(Error::Terminal(
            "Could not find `ssh` executable on PATH.".into(),
        ));
    }

    let path_env = std::env::var_os("PATH").unwrap_or_default();
    if let Some(found) = find_in(&path_env, OsStr::new("ssh"), pathext.as_deref()) {
        return Ok(found);
    }
    if let Some(fallback) = oxide_platform::env::fallback_ssh_executable() {
        return Ok(fallback);
    }
    Err(Error::Terminal(
        "Could not find `ssh` executable on PATH.".into(),
    ))
}

fn upload_files_real(
    ssh_command: &str,
    items: &[SshUploadItem],
    max_bytes: u64,
    search_path: Option<&[PathBuf]>,
    control_dir: Option<&Path>,
    cancel: &SshUploadCancel,
    on_progress: &mut dyn FnMut(SshUploadProgress),
) -> Result<Vec<String>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let target = parse_ssh_upload_target(ssh_command)?;
    let ssh_exe = resolve_ssh_executable_in(search_path)?;
    let validated = validate_upload_items(items, max_bytes)?;

    let file_count = validated.len();
    let mut remote_paths = Vec::with_capacity(file_count);
    for (file_index, (path, total_bytes, file_name)) in validated.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(Error::Terminal("SSH upload cancelled.".into()));
        }
        let remote_path = upload_single_file(
            &SingleFileUpload {
                ssh_exe: &ssh_exe,
                target: &target,
                control_dir,
                local_path: &path,
                file_name: &file_name,
                file_index,
                file_count,
                total_bytes,
                max_bytes,
                cancel,
            },
            on_progress,
        )?;
        remote_paths.push(remote_path);
    }
    Ok(remote_paths)
}

fn validate_upload_items(
    items: &[SshUploadItem],
    max_bytes: u64,
) -> Result<Vec<(PathBuf, u64, String)>> {
    let mut validated = Vec::with_capacity(items.len());
    let limit_mb = (max_bytes / (1024 * 1024)).max(1);
    for item in items {
        let meta = std::fs::metadata(&item.path).map_err(|source| Error::Io {
            path: item.path.clone(),
            source,
        })?;
        if !meta.is_file() {
            return Err(Error::Terminal(format!(
                "`{}` is not a regular file.",
                item.path.display()
            )));
        }
        let size = meta.len();
        if size > max_bytes {
            let name = item
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file");
            return Err(Error::Terminal(format!(
                "`{name}` ({:.1} MiB) exceeds the {limit_mb} MiB SSH upload limit.",
                size as f64 / (1024.0 * 1024.0)
            )));
        }
        let file_name = item
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        validated.push((item.path.clone(), size, file_name));
    }
    Ok(validated)
}

async fn ensure_private_sftp_drop_dir(sftp: &SftpSession) -> Result<String> {
    let home_raw = sftp
        .canonicalize(".")
        .await
        .map_err(|err| Error::Terminal(format!("Resolve remote home over SFTP: {err}")))?;
    let home_meta = sftp
        .symlink_metadata(&home_raw)
        .await
        .map_err(|err| Error::Terminal(format!("Stat remote home over SFTP: {err}")))?;
    if home_meta.is_symlink() || !home_meta.is_dir() {
        return Err(Error::Terminal(
            "Remote home directory is not a regular directory.".into(),
        ));
    }
    let home_trimmed = home_raw.trim_end_matches('/');
    let drop_dir = if home_trimmed.is_empty() {
        "/.oxide-drops".to_owned()
    } else {
        format!("{home_trimmed}/.oxide-drops")
    };

    let meta = match sftp.symlink_metadata(&drop_dir).await {
        Ok(meta) => meta,
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
            sftp.create_dir(&drop_dir).await.map_err(|err| {
                Error::Terminal(format!("Create remote drop directory `{drop_dir}`: {err}"))
            })?;
            let attrs = FileAttributes {
                permissions: Some(0o700),
                ..Default::default()
            };
            sftp.set_metadata(&drop_dir, attrs).await.map_err(|err| {
                Error::Terminal(format!(
                    "Set 0700 permissions on remote drop directory `{drop_dir}`: {err}"
                ))
            })?;
            sftp.symlink_metadata(&drop_dir).await.map_err(|err| {
                Error::Terminal(format!("Verify remote drop directory `{drop_dir}`: {err}"))
            })?
        }
        Err(err) => {
            return Err(Error::Terminal(format!(
                "Stat remote drop directory `{drop_dir}`: {err}"
            )));
        }
    };

    if meta.is_symlink() {
        return Err(Error::Terminal(format!(
            "Remote drop directory `{drop_dir}` cannot be a symbolic link."
        )));
    }
    if !meta.is_dir() {
        return Err(Error::Terminal(format!(
            "Remote drop directory `{drop_dir}` is not a directory."
        )));
    }
    if let (Some(home_uid), Some(dir_uid)) = (home_meta.uid, meta.uid)
        && home_uid != dir_uid
    {
        return Err(Error::Terminal(format!(
            "Remote drop directory `{drop_dir}` is not owned by the current SSH user."
        )));
    }
    if let Some(perms) = meta.permissions
        && (perms & 0o077) != 0
    {
        let attrs = FileAttributes {
            permissions: Some(0o700),
            ..Default::default()
        };
        sftp.set_metadata(&drop_dir, attrs).await.map_err(|err| {
            Error::Terminal(format!(
                "Restrict remote drop directory `{drop_dir}` to 0700: {err}"
            ))
        })?;
        let verified = sftp.symlink_metadata(&drop_dir).await.map_err(|err| {
            Error::Terminal(format!(
                "Verify remote drop directory `{drop_dir}` permissions: {err}"
            ))
        })?;
        if verified.is_symlink()
            || !verified.is_dir()
            || verified.permissions.is_some_and(|p| (p & 0o077) != 0)
        {
            return Err(Error::Terminal(format!(
                "Remote drop directory `{drop_dir}` permissions could not be restricted to 0700."
            )));
        }
    }
    Ok(drop_dir)
}

struct SftpSingleFileUpload<'a> {
    sftp: &'a SftpSession,
    drop_dir: &'a str,
    local_path: &'a Path,
    file_name: &'a str,
    file_index: usize,
    file_count: usize,
    total_bytes: u64,
    max_bytes: u64,
    cancel: &'a SshUploadCancel,
}

async fn upload_single_file_sftp(
    upload: &SftpSingleFileUpload<'_>,
    on_progress: &mut dyn FnMut(SshUploadProgress),
) -> Result<String> {
    let SftpSingleFileUpload {
        sftp,
        drop_dir,
        local_path,
        file_name,
        file_index,
        file_count,
        total_bytes,
        max_bytes,
        cancel,
    } = *upload;
    let safe_name = safe_remote_filename(local_path);
    let remote_path = format!("{drop_dir}/{safe_name}");
    let mut local_file = File::open(local_path).map_err(|source| Error::Io {
        path: local_path.to_path_buf(),
        source,
    })?;
    let mut remote_file = sftp
        .open_with_flags_and_attributes(
            &remote_path,
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            FileAttributes {
                permissions: Some(0o600),
                ..Default::default()
            },
        )
        .await
        .map_err(|err| {
            Error::Terminal(format!("Open remote upload file `{remote_path}`: {err}"))
        })?;

    on_progress(SshUploadProgress {
        file_index,
        file_count,
        file_name: file_name.to_owned(),
        bytes_sent: 0,
        total_bytes,
    });

    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut bytes_sent = 0u64;
    let limit_mb = (max_bytes / (1024 * 1024)).max(1);

    let stream_res: Result<()> = async {
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Terminal("SSH upload cancelled.".into()));
            }
            let n = local_file.read(&mut buf).map_err(|source| Error::Io {
                path: local_path.to_path_buf(),
                source,
            })?;
            if n == 0 {
                break;
            }
            bytes_sent = bytes_sent.saturating_add(n as u64);
            if bytes_sent > max_bytes {
                return Err(Error::Terminal(format!(
                    "`{file_name}` exceeds the {limit_mb} MiB SSH upload limit."
                )));
            }
            remote_file
                .write_all(&buf[..n])
                .await
                .map_err(|err| Error::Terminal(format!("Write remote upload over SFTP: {err}")))?;
            on_progress(SshUploadProgress {
                file_index,
                file_count,
                file_name: file_name.to_owned(),
                bytes_sent,
                total_bytes: total_bytes.max(bytes_sent),
            });
        }
        remote_file
            .shutdown()
            .await
            .map_err(|err| Error::Terminal(format!("Close remote upload over SFTP: {err}")))?;
        Ok(())
    }
    .await;

    if let Err(err) = stream_res {
        drop(remote_file);
        diag::best_effort(
            "ssh_upload.sftp: remove partial remote file",
            sftp.remove_file(&remote_path).await,
        );
        return Err(err);
    }
    Ok(remote_path)
}

struct SingleFileUpload<'a> {
    ssh_exe: &'a Path,
    target: &'a SshUploadTarget,
    control_dir: Option<&'a Path>,
    local_path: &'a Path,
    file_name: &'a str,
    file_index: usize,
    file_count: usize,
    total_bytes: u64,
    max_bytes: u64,
    cancel: &'a SshUploadCancel,
}

fn active_oxide_control_path(
    ssh_exe: &Path,
    target: &SshUploadTarget,
    control_dir: Option<&Path>,
) -> Option<PathBuf> {
    let dir = control_dir?;
    if target.has_control_path_or_socket() {
        return None;
    }
    let dir_str = dir.to_str()?;
    if dir_str.len() + 42 > 104 {
        return None;
    }
    let has_socket = std::fs::read_dir(dir)
        .ok()
        .and_then(|mut entries| entries.next())
        .is_some();
    if !has_socket {
        return None;
    }
    let control_path = dir.join("%C");
    let check_args = target.build_control_check_args(&control_path)?;
    let mut check_cmd = resolved_command(ssh_exe);
    hide_console(&mut check_cmd);
    let active = check_cmd
        .args(&check_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    active.then_some(control_path)
}

fn upload_single_file(
    req: &SingleFileUpload<'_>,
    on_progress: &mut dyn FnMut(SshUploadProgress),
) -> Result<String> {
    let safe_name = safe_remote_filename(req.local_path);
    let remote_cmd = remote_upload_command(&safe_name)?;
    let active_control = active_oxide_control_path(req.ssh_exe, req.target, req.control_dir);
    let args = req
        .target
        .build_args_with_control_path(&remote_cmd, active_control.as_deref());

    let mut cmd = resolved_command(req.ssh_exe);
    hide_console(&mut cmd);
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        Error::Terminal(redact_url_credentials(&format!("Could not start ssh: {e}")))
    })?;

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| Error::Terminal("Failed to capture ssh stdout.".into()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| Error::Terminal("Failed to capture ssh stderr.".into()))?;
    let mut stdin_pipe = child
        .stdin
        .take()
        .ok_or_else(|| Error::Terminal("Failed to open ssh stdin.".into()))?;

    let stdout_handle = std::thread::spawn(move || read_bounded(stdout_pipe, MAX_STDOUT_BYTES));
    let stderr_handle = std::thread::spawn(move || read_bounded(stderr_pipe, MAX_STDERR_BYTES));

    on_progress(SshUploadProgress {
        file_index: req.file_index,
        file_count: req.file_count,
        file_name: req.file_name.to_string(),
        bytes_sent: 0,
        total_bytes: req.total_bytes,
    });

    let mut file = match File::open(req.local_path) {
        Ok(f) => f,
        Err(source) => {
            drop(stdin_pipe);
            abort_ssh_child(&mut child, stdout_handle, stderr_handle);
            return Err(Error::Io {
                path: req.local_path.to_path_buf(),
                source,
            });
        }
    };

    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut bytes_sent: u64 = 0;
    let mut stream_err: Option<Error> = None;

    loop {
        if req.cancel.is_cancelled() {
            stream_err = Some(Error::Terminal("SSH upload cancelled.".into()));
            break;
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(source) => {
                stream_err = Some(Error::Io {
                    path: req.local_path.to_path_buf(),
                    source,
                });
                break;
            }
        };
        let next_sent = bytes_sent.saturating_add(n as u64);
        if next_sent > req.max_bytes {
            stream_err = Some(Error::Terminal(
                "File grew past the configured SSH upload limit while streaming.".into(),
            ));
            break;
        }
        if let Err(err) = stdin_pipe.write_all(&buf[..n]) {
            if req.cancel.is_cancelled() {
                stream_err = Some(Error::Terminal("SSH upload cancelled.".into()));
            } else {
                // Broken pipe can happen when ssh exits early (e.g. auth failure); let stderr
                // surface the real cause below instead of masking it with EPIPE.
                diag::best_effort("ssh_upload: write stdin", Err::<(), _>(err));
            }
            break;
        }
        bytes_sent = next_sent;
        on_progress(SshUploadProgress {
            file_index: req.file_index,
            file_count: req.file_count,
            file_name: req.file_name.to_string(),
            bytes_sent,
            total_bytes: req.total_bytes.max(bytes_sent),
        });
    }

    drop(stdin_pipe);

    if let Some(err) = stream_err {
        abort_ssh_child(&mut child, stdout_handle, stderr_handle);
        return Err(err);
    }

    let status = child
        .wait()
        .map_err(|e| Error::Terminal(format!("Failed waiting for ssh: {e}")))?;
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    if req.cancel.is_cancelled() {
        return Err(Error::Terminal("SSH upload cancelled.".into()));
    }

    let stdout_text = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr_text = redact_url_credentials(String::from_utf8_lossy(&stderr_bytes).trim());

    if !status.success() {
        return Err(Error::Terminal(format_ssh_failure(
            &stderr_text,
            status.code(),
        )));
    }

    if stdout_text.is_empty()
        || contains_control_bytes(&stdout_text)
        || !stdout_text.ends_with(&format!("/{safe_name}"))
    {
        return Err(Error::Terminal(
            "Remote host did not return a verified upload path.".into(),
        ));
    }

    Ok(stdout_text)
}

fn abort_ssh_child(
    child: &mut Child,
    stdout_handle: JoinHandle<Vec<u8>>,
    stderr_handle: JoinHandle<Vec<u8>>,
) {
    kill_and_reap(child);
    diag::joined("ssh_upload: stdout reader", stdout_handle.join());
    diag::joined("ssh_upload: stderr reader", stderr_handle.join());
}

fn kill_and_reap(child: &mut Child) {
    diag::best_effort("ssh_upload: kill child", child.kill());
    diag::best_effort("ssh_upload: reap child", child.wait());
}

fn read_bounded(mut reader: impl Read, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 2048];
    while out.len() < limit {
        let to_read = buf.len().min(limit - out.len());
        match reader.read(&mut buf[..to_read]) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    out
}

fn format_ssh_failure(stderr: &str, exit_code: Option<i32>) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("authentication")
        || lower.contains("passphrase")
        || lower.contains("batchmode")
    {
        return format!(
            "SSH upload requires non-interactive auth (enable `ControlMaster auto` / `ControlPersist` in `~/.ssh/config` or `ssh-agent`). {}",
            if stderr.is_empty() {
                String::new()
            } else {
                format!("Details: {stderr}")
            }
        )
        .trim()
        .to_string();
    }
    if !stderr.is_empty() {
        return format!("SSH upload failed: {stderr}");
    }
    match exit_code {
        Some(code) => format!("SSH upload failed (exit status {code})."),
        None => "SSH upload failed.".to_string(),
    }
}

/// Returns the index of the first non-wrapper command token after stripping leading
/// `KEY=VALUE` env assignments and command wrappers (`env`, `sudo`, `doas`, `sshpass`, etc.).
pub fn strip_command_wrappers<S: AsRef<str>>(tokens: &[S]) -> usize {
    let mut index = 0;
    while index < tokens.len() {
        let word = tokens[index].as_ref();
        if is_env_assignment(word) {
            index += 1;
            continue;
        }
        let base = normalize_command_token(word);
        if WRAPPERS.contains(&base.as_str()) {
            index += 1;
            let value_flags = wrapper_value_flags(&base);
            while index < tokens.len() && tokens[index].as_ref().starts_with('-') {
                let flag = tokens[index].as_ref();
                if flag == "--" {
                    index += 1;
                    break;
                }
                index += if value_flags.contains(&flag) { 2 } else { 1 };
            }
            continue;
        }
        break;
    }
    index
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Normalizes a command token to its lowercase basename without `.exe`.
pub fn normalize_command_token(token: &str) -> String {
    let base = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(token)
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

fn wrapper_value_flags(wrapper: &str) -> &'static [&'static str] {
    match wrapper {
        "env" => &["-u", "-C", "-S"],
        "sudo" => &[
            "-u", "-g", "-h", "-p", "-C", "-D", "-R", "-T", "-t", "-r", "-U",
        ],
        "doas" => &["-u", "-C"],
        "nice" => &["-n"],
        "stdbuf" => &["-i", "-o", "-e"],
        "ionice" => &["-c", "-n", "-p", "-P", "-u"],
        "sshpass" => &["-p", "-f", "-d", "-e", "-P"],
        _ => &[],
    }
}

/// Splits the first non-empty command line up to `;`, `|`, or `&` into shell-unquoted tokens.
pub fn tokenize_first_segment(command: &str) -> Vec<String> {
    let Some(line) = command.lines().find(|l| !l.trim().is_empty()) else {
        return Vec::new();
    };
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            in_token = true;
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            in_token = true;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                current.push(ch);
            }
            in_token = true;
            continue;
        }

        match ch {
            '\\' => {
                escaped = true;
                in_token = true;
            }
            '\'' => {
                in_single = true;
                in_token = true;
            }
            '"' => {
                in_double = true;
                in_token = true;
            }
            ';' | '|' | '&' => break,
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            '(' | '{' if tokens.is_empty() && !in_token => {}
            _ => {
                current.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

impl Core {
    /// Replaces the SSH file transfer runner (used by tests to inject a deterministic runner).
    pub fn set_ssh_transfer_runner(&self, runner: Arc<dyn SshTransferRunner>) {
        *self.ssh_transfer_runner.lock_recover() = runner;
    }

    /// Replaces the directories `ssh` is looked up in for real SSH file uploads (default: the
    /// process `PATH` plus platform fallback). Tests put a fake `ssh` alone on it without
    /// mutating the process environment.
    pub fn set_ssh_search_path(&self, dirs: Option<Vec<PathBuf>>) {
        self.real_ssh_transfer_runner.set_search_path(dirs);
    }

    /// Streams local files over `ssh` stdin into a private per-user remote directory, enforcing
    /// the configured `TerminalSettings::ssh_upload_max_mb` limit and cleaning up temp files.
    pub fn upload_ssh_files(
        &self,
        ssh_command: &str,
        items: &[SshUploadItem],
        cancel: &SshUploadCancel,
        mut on_progress: impl FnMut(SshUploadProgress),
    ) -> Result<Vec<String>> {
        let _cleanup = TempFileCleanupGuard(items);
        let max_mb = self.terminal_settings()?.ssh_upload_max_mb;
        let max_bytes = u64::from(max_mb) * 1024 * 1024;
        let runner = Arc::clone(&self.ssh_transfer_runner.lock_recover());
        runner.upload_files(ssh_command, items, max_bytes, cancel, &mut on_progress)
    }

    /// Streams local files over the active SSH connection's SFTP channel into a verified private
    /// `0700` remote drop directory, enforcing `TerminalSettings::ssh_upload_max_mb` and cleaning
    /// up any temporary local files.
    pub fn upload_ssh_files_sftp(
        &self,
        connection_key: &str,
        items: &[SshUploadItem],
        cancel: &SshUploadCancel,
        mut on_progress: impl FnMut(SshUploadProgress),
    ) -> Result<Vec<String>> {
        let _cleanup = TempFileCleanupGuard(items);
        if items.is_empty() {
            return Ok(Vec::new());
        }
        if cancel.is_cancelled() {
            return Err(Error::Terminal("SSH upload cancelled.".into()));
        }
        let max_mb = self.terminal_settings()?.ssh_upload_max_mb;
        let max_bytes = u64::from(max_mb) * 1024 * 1024;
        let validated = validate_upload_items(items, max_bytes)?;
        let file_count = validated.len();

        self.with_ssh_sftp(connection_key, |sftp| async move {
            let drop_dir = ensure_private_sftp_drop_dir(&sftp).await?;
            let mut remote_paths = Vec::with_capacity(file_count);
            for (file_index, (local_path, total_bytes, file_name)) in
                validated.into_iter().enumerate()
            {
                if cancel.is_cancelled() {
                    return Err(Error::Terminal("SSH upload cancelled.".into()));
                }
                let remote_path = upload_single_file_sftp(
                    &SftpSingleFileUpload {
                        sftp: &sftp,
                        drop_dir: &drop_dir,
                        local_path: &local_path,
                        file_name: &file_name,
                        file_index,
                        file_count,
                        total_bytes,
                        max_bytes,
                        cancel,
                    },
                    &mut on_progress,
                )
                .await?;
                remote_paths.push(remote_path);
            }
            Ok(remote_paths)
        })
    }
}
