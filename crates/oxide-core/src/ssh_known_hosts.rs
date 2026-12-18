//! Oxide's private `known_hosts` store (`<home>/known_hosts`, `0600`), separate from `~/.ssh`.

use std::io::{Read as _, Write as _};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use oxide_platform::fs::{create_private_file, open_nonblocking};
use sha2::{Digest as _, Sha256};

use crate::{Core, Error, LockExt as _, Result};

const KNOWN_HOSTS_FILE: &str = "known_hosts";

/// Result of checking a server's public host key against Oxide's private `known_hosts` store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyVerification {
    Trusted,
    Unknown {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint_sha256: String,
        key_base64: String,
    },
    Mismatch {
        host: String,
        port: u16,
        algorithm: String,
        expected_fingerprint: String,
        actual_fingerprint: String,
    },
}

/// Formats a host/port pair in OpenSSH `known_hosts` notation (`host` for 22, `[host]:port` otherwise).
pub fn host_entry_name(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    }
}

/// Returns `SHA256:<base64-unpadded>` for raw SSH public key wire bytes.
pub fn sha256_fingerprint(key_bytes: &[u8]) -> String {
    let digest = Sha256::digest(key_bytes);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
}

fn validate_token(value: &str, field: &str) -> Result<()> {
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return Err(Error::SshHost(format!(
            "Invalid {field} in known_hosts entry."
        )));
    }
    Ok(())
}

fn read_known_hosts_entries(path: &Path) -> Result<Vec<(String, String, String)>> {
    let mut file = match open_nonblocking(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;

    let mut entries = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(hosts), Some(algo), Some(key_b64)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        for host_pattern in hosts.split(',') {
            entries.push((host_pattern.to_owned(), algo.to_owned(), key_b64.to_owned()));
        }
    }
    Ok(entries)
}

pub fn check_known_host(
    known_hosts_path: &Path,
    host: &str,
    port: u16,
    algorithm: &str,
    key_bytes: &[u8],
) -> Result<HostKeyVerification> {
    let entry_host = host_entry_name(host, port);
    let actual_b64 = STANDARD.encode(key_bytes);
    let actual_fp = sha256_fingerprint(key_bytes);
    let entries = read_known_hosts_entries(known_hosts_path)?;

    let mut first_mismatch: Option<(String, String)> = None;
    for (recorded_host, recorded_algo, recorded_b64) in entries {
        if recorded_host != entry_host {
            continue;
        }
        if recorded_algo == algorithm && recorded_b64 == actual_b64 {
            return Ok(HostKeyVerification::Trusted);
        }
        if first_mismatch.is_none() {
            let expected_fp = STANDARD
                .decode(recorded_b64.as_bytes())
                .map(|bytes| sha256_fingerprint(&bytes))
                .unwrap_or_else(|_| recorded_b64.clone());
            first_mismatch = Some((recorded_algo, expected_fp));
        }
    }

    if let Some((_, expected_fingerprint)) = first_mismatch {
        return Ok(HostKeyVerification::Mismatch {
            host: host.to_owned(),
            port,
            algorithm: algorithm.to_owned(),
            expected_fingerprint,
            actual_fingerprint: actual_fp,
        });
    }

    Ok(HostKeyVerification::Unknown {
        host: host.to_owned(),
        port,
        algorithm: algorithm.to_owned(),
        fingerprint_sha256: actual_fp,
        key_base64: actual_b64,
    })
}

/// Checks a server's public key against multiple `known_hosts` files (read-only).
/// Returns `Mismatch` if any file mismatches, `Trusted` if at least one matches and none mismatch,
/// or `Unknown` otherwise.
pub fn check_known_hosts(
    known_hosts_paths: &[&Path],
    host: &str,
    port: u16,
    algorithm: &str,
    key_bytes: &[u8],
) -> Result<HostKeyVerification> {
    let mut trusted = false;
    for path in known_hosts_paths {
        match check_known_host(path, host, port, algorithm, key_bytes)? {
            HostKeyVerification::Mismatch {
                host,
                port,
                algorithm,
                expected_fingerprint,
                actual_fingerprint,
            } => {
                return Ok(HostKeyVerification::Mismatch {
                    host,
                    port,
                    algorithm,
                    expected_fingerprint,
                    actual_fingerprint,
                });
            }
            HostKeyVerification::Trusted => trusted = true,
            HostKeyVerification::Unknown { .. } => {}
        }
    }
    if trusted {
        return Ok(HostKeyVerification::Trusted);
    }
    Ok(HostKeyVerification::Unknown {
        host: host.to_owned(),
        port,
        algorithm: algorithm.to_owned(),
        fingerprint_sha256: sha256_fingerprint(key_bytes),
        key_base64: STANDARD.encode(key_bytes),
    })
}

pub fn trust_known_host(
    known_hosts_path: &Path,
    host: &str,
    port: u16,
    algorithm: &str,
    key_base64: &str,
) -> Result<()> {
    validate_token(host, "host")?;
    validate_token(algorithm, "algorithm")?;
    validate_token(key_base64, "key")?;
    let entry_host = host_entry_name(host, port);
    let existing = match open_nonblocking(known_hosts_path) {
        Ok(mut file) => {
            let mut s = String::new();
            file.read_to_string(&mut s).map_err(|source| Error::Io {
                path: known_hosts_path.to_path_buf(),
                source,
            })?;
            s
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(Error::Io {
                path: known_hosts_path.to_path_buf(),
                source,
            });
        }
    };

    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    let line = format!("{entry_host} {algorithm} {key_base64}\n");
    if !next
        .lines()
        .any(|existing_line| existing_line.trim() == line.trim())
    {
        next.push_str(&line);
    }

    let mut file = create_private_file(known_hosts_path).map_err(|source| Error::Io {
        path: known_hosts_path.to_path_buf(),
        source,
    })?;
    file.write_all(next.as_bytes())
        .map_err(|source| Error::Io {
            path: known_hosts_path.to_path_buf(),
            source,
        })?;
    file.sync_all().map_err(|source| Error::Io {
        path: known_hosts_path.to_path_buf(),
        source,
    })?;
    Ok(())
}

impl Core {
    /// Checks a remote host's public key against Oxide's private `known_hosts` store and the
    /// user's `~/.ssh/known_hosts` (read-only).
    pub fn check_ssh_host_key(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        key_bytes: &[u8],
    ) -> Result<HostKeyVerification> {
        let _guard = self.known_hosts_lock.lock_recover();
        let oxide_known_hosts = self.home.join(KNOWN_HOSTS_FILE);
        let user_known_hosts = self.user_home.join(".ssh").join(KNOWN_HOSTS_FILE);
        check_known_hosts(
            &[&oxide_known_hosts, &user_known_hosts],
            host,
            port,
            algorithm,
            key_bytes,
        )
    }

    /// Persists a trusted remote host key in Oxide's private `known_hosts` store (`0600`).
    pub fn trust_ssh_host_key(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        key_base64: &str,
    ) -> Result<()> {
        let _guard = self.known_hosts_lock.lock_recover();
        trust_known_host(
            &self.home.join(KNOWN_HOSTS_FILE),
            host,
            port,
            algorithm,
            key_base64,
        )
    }
}
