//! The SSH hosts of the Footer and the command that connects to one (ADR-0034).

use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use oxide_platform::terminal::ShellKind;
use rusqlite::{Connection, OptionalExtension as _};
use serde::{Deserialize, Serialize};

use crate::{Core, Error, LockExt as _, Result, SshConfigHost};

/// The `app_state` key holding the hosts added in Oxide.
const SAVED_HOSTS: &str = "ssh_hosts";
/// Service name under which SSH host passwords are stored in the OS credential store.
pub const SSH_SECRET_SERVICE: &str = "oxide.ssh";
const MAX_ALIAS: usize = 64;
const MAX_ADDRESS: usize = 253;
const MAX_REMOTE_FOLDER: usize = 1024;
const MAX_KEY_DEPTH: usize = 3;
const MAX_KEY_FILES: usize = 200;
static NEXT_HOST_SEQ: AtomicU64 = AtomicU64::new(1);

/// How Oxide authenticates to an [`SshHost`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SshAuthMode {
    /// SSH agent or default keys in `~/.ssh`.
    #[default]
    Agent,
    /// A specific private key file under `~/.ssh`.
    KeyFile,
    /// Password stored exclusively in the OS-native credential store.
    Password,
}

/// The files `ssh` keeps in `~/.ssh` that are not private keys, besides `*.pub`.
const NOT_KEYS: [&str; 6] = [
    "authorized_keys",
    "config",
    "environment",
    "known_hosts",
    "known_hosts.old",
    "rc",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSshHost {
    #[serde(default)]
    id: String,
    alias: String,
    address: String,
    user: Option<String>,
    port: u16,
    #[serde(default)]
    auth_mode: Option<SshAuthMode>,
    key_file: Option<String>,
    #[serde(default)]
    jump_host: Option<String>,
    #[serde(default)]
    default_remote_folder: Option<String>,
    #[serde(default)]
    persistent_session: Option<bool>,
}

impl From<RawSshHost> for SshHost {
    fn from(raw: RawSshHost) -> Self {
        let auth_mode = raw.auth_mode.unwrap_or(if raw.key_file.is_some() {
            SshAuthMode::KeyFile
        } else {
            SshAuthMode::Agent
        });
        let id = if raw.id.is_empty() {
            format!("legacy-{}", raw.alias)
        } else {
            raw.id
        };
        Self {
            id,
            alias: raw.alias,
            address: raw.address,
            user: raw.user,
            port: raw.port,
            auth_mode,
            key_file: raw.key_file,
            jump_host: raw.jump_host,
            default_remote_folder: raw.default_remote_folder,
            persistent_session: raw.persistent_session.unwrap_or(true),
        }
    }
}

/// A host added in Oxide: Oxide's own private data (ADR-0034). It never holds a password, a
/// passphrase or any other secret (passwords live exclusively in the OS credential store).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "RawSshHost")]
pub struct SshHost {
    pub id: String,
    pub alias: String,
    pub address: String,
    pub user: Option<String>,
    pub port: u16,
    pub auth_mode: SshAuthMode,
    /// The canonical path of a key file under `~/.ssh`.
    pub key_file: Option<String>,
    pub jump_host: Option<String>,
    pub default_remote_folder: Option<String>,
    pub persistent_session: bool,
}

/// The fields of a host as they were typed, before [`Core::save_ssh_host`] checks them. An empty
/// optional field means none. `password` is never persisted to SQLite, logs, or command lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshHostDraft {
    pub alias: String,
    pub address: String,
    pub user: String,
    pub port: String,
    pub auth_mode: SshAuthMode,
    pub key_file: String,
    pub password: String,
    pub jump_host: String,
    pub default_remote_folder: String,
    pub persistent_session: bool,
}

impl Default for SshHostDraft {
    fn default() -> Self {
        Self {
            alias: String::new(),
            address: String::new(),
            user: String::new(),
            port: String::new(),
            auth_mode: SshAuthMode::Agent,
            key_file: String::new(),
            password: String::new(),
            jump_host: String::new(),
            default_remote_folder: String::new(),
            persistent_session: true,
        }
    }
}

impl From<&SshHost> for SshHostDraft {
    fn from(host: &SshHost) -> Self {
        Self {
            alias: host.alias.clone(),
            address: host.address.clone(),
            user: host.user.clone().unwrap_or_default(),
            port: host.port.to_string(),
            auth_mode: host.auth_mode,
            key_file: host.key_file.clone().unwrap_or_default(),
            password: String::new(),
            jump_host: host.jump_host.clone().unwrap_or_default(),
            default_remote_folder: host.default_remote_folder.clone().unwrap_or_default(),
            persistent_session: host.persistent_session,
        }
    }
}

/// Per-field validation errors returned by [`Core::validate_ssh_host_draft`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SshHostValidation {
    pub alias: Option<String>,
    pub address: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
    pub key_file: Option<String>,
    pub password: Option<String>,
    pub jump_host: Option<String>,
    pub default_remote_folder: Option<String>,
}

impl SshHostValidation {
    /// Whether every field in the draft is valid.
    pub fn is_valid(&self) -> bool {
        self.first_error().is_none()
    }

    /// The first validation error in form field order, if any.
    pub fn first_error(&self) -> Option<&str> {
        [
            self.alias.as_deref(),
            self.address.as_deref(),
            self.user.as_deref(),
            self.port.as_deref(),
            self.key_file.as_deref(),
            self.password.as_deref(),
            self.jump_host.as_deref(),
            self.default_remote_folder.as_deref(),
        ]
        .into_iter()
        .flatten()
        .next()
    }
}

/// A file of `~/.ssh` that can be a host's key file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshKeyFile {
    /// Relative to `~/.ssh`.
    pub name: String,
    /// What [`SshHost::key_file`] stores.
    pub path: String,
}

impl Core {
    /// The hosts added in Oxide, in the order they were added.
    pub fn oxide_ssh_hosts(&self) -> Result<Vec<SshHost>> {
        saved_hosts(&self.db.lock_recover())
    }

    /// Stores a password for an Oxide SSH host in the OS credential store.
    pub fn store_ssh_password(&self, host_id: &str, password: &str) -> Result<()> {
        self.system()
            .store_secret(SSH_SECRET_SERVICE, host_id, password)
            .map_err(|error| invalid(error.to_string()))
    }

    /// Loads the stored password for an Oxide SSH host from the OS credential store, if any.
    pub fn load_ssh_password(&self, host_id: &str) -> Result<Option<String>> {
        self.system()
            .load_secret(SSH_SECRET_SERVICE, host_id)
            .map_err(|error| invalid(error.to_string()))
    }

    /// Deletes any stored password for an Oxide SSH host from the OS credential store.
    pub fn delete_ssh_password(&self, host_id: &str) -> Result<()> {
        self.system()
            .delete_secret(SSH_SECRET_SERVICE, host_id)
            .map_err(|error| invalid(error.to_string()))
    }

    /// Whether a password is currently stored in the OS credential store for `host_id`.
    pub fn has_ssh_password(&self, host_id: &str) -> Result<bool> {
        self.load_ssh_password(host_id)
            .map(|secret| secret.is_some())
    }

    /// Validates every field of `draft` independently for inline form feedback.
    pub fn validate_ssh_host_draft(
        &self,
        previous: Option<&str>,
        draft: &SshHostDraft,
    ) -> SshHostValidation {
        let config_hosts = self.ssh_hosts();
        let saved = self.oxide_ssh_hosts().unwrap_or_default();
        let existing = previous.and_then(|prev| saved.iter().find(|host| host.alias == prev));

        let alias = match validate_ssh_host_alias(&draft.alias) {
            Err(err) => Some(err),
            Ok(()) if config_hosts.contains(&draft.alias) => Some(format!(
                "Alias {:?} is already used by a host in ~/.ssh/config.",
                draft.alias
            )),
            Ok(())
                if previous != Some(draft.alias.as_str())
                    && saved.iter().any(|host| host.alias == draft.alias) =>
            {
                Some(format!(
                    "Alias {:?} is already used by a host added in Oxide.",
                    draft.alias
                ))
            }
            Ok(()) => None,
        };

        let address = validate_ssh_host_address(&draft.address).err();

        let user = if !draft.user.is_empty() && !is_name(&draft.user) {
            Some(
                "User can have letters, digits, '.', '_' and '-', and cannot start with '-'."
                    .to_owned(),
            )
        } else {
            None
        };

        let port = parse_ssh_host_port(&draft.port).err();

        let key_file = if draft.auth_mode == SshAuthMode::KeyFile {
            if draft.key_file.is_empty() {
                Some("Key file is required for key file authentication.".to_owned())
            } else {
                self.checked_key_file(&draft.key_file)
                    .err()
                    .map(|error| error.to_string())
            }
        } else {
            None
        };

        let password = if draft.auth_mode == SshAuthMode::Password {
            if draft.password.contains('\0') {
                Some("Password cannot contain NUL bytes.".to_owned())
            } else if draft.password.is_empty() {
                let has_existing =
                    existing.is_some_and(|host| self.has_ssh_password(&host.id).unwrap_or(false));
                if has_existing {
                    None
                } else {
                    Some("Password is required for password authentication.".to_owned())
                }
            } else {
                None
            }
        } else {
            None
        };

        let jump_host = if !draft.jump_host.is_empty() && !is_jump_host(&draft.jump_host) {
            Some("Jump host must be a host alias or [user@]host[:port] without spaces.".to_owned())
        } else {
            None
        };

        let default_remote_folder = if !draft.default_remote_folder.is_empty()
            && !is_remote_folder(&draft.default_remote_folder)
        {
            Some(format!(
                "Default remote folder must be at most {MAX_REMOTE_FOLDER} characters without control characters."
            ))
        } else {
            None
        };

        SshHostValidation {
            alias,
            address,
            user,
            port,
            key_file,
            password,
            jump_host,
            default_remote_folder,
        }
    }

    /// Adds a host, or replaces the one called `previous`. Nothing is written under `~/.ssh`.
    pub fn save_ssh_host(&self, previous: Option<&str>, draft: &SshHostDraft) -> Result<SshHost> {
        let validation = self.validate_ssh_host_draft(previous, draft);
        if let Some(error) = validation.first_error() {
            return Err(invalid(error));
        }

        let db = self.db.lock_recover();
        let mut hosts = saved_hosts(&db)?;
        let existing_index = match previous {
            Some(prev) => Some(
                hosts
                    .iter()
                    .position(|saved| saved.alias == prev)
                    .ok_or_else(|| invalid(format!("{prev:?} no longer exists.")))?,
            ),
            None => None,
        };
        let previous_host = existing_index.map(|idx| hosts[idx].clone());
        let id = previous_host
            .as_ref()
            .map_or_else(generate_host_id, |host| host.id.clone());
        let host = self.checked_host(id, draft)?;

        // Keep OS credential store synchronized before committing SQLite state.
        if host.auth_mode == SshAuthMode::Password {
            if !draft.password.is_empty() {
                self.store_ssh_password(&host.id, &draft.password)?;
            } else if !self.has_ssh_password(&host.id)? {
                return Err(invalid("Password is required for password authentication."));
            }
        } else if previous_host
            .as_ref()
            .is_some_and(|prev| prev.auth_mode == SshAuthMode::Password)
        {
            self.delete_ssh_password(&host.id)?;
        }

        match existing_index {
            Some(index) => hosts[index] = host.clone(),
            None => hosts.push(host.clone()),
        }
        store_hosts(&db, &hosts)?;
        Ok(host)
    }

    /// Forgets a host added in Oxide and immediately removes any stored credential.
    pub fn delete_ssh_host(&self, alias: &str) -> Result<()> {
        let db = self.db.lock_recover();
        let mut hosts = saved_hosts(&db)?;
        let removed: Vec<SshHost> = hosts
            .iter()
            .filter(|host| host.alias == alias)
            .cloned()
            .collect();
        for host in &removed {
            if host.auth_mode == SshAuthMode::Password {
                self.delete_ssh_password(&host.id)?;
            }
        }
        hosts.retain(|host| host.alias != alias);
        store_hosts(&db, &hosts)
    }

    /// The files of `~/.ssh` to pick a key file from, by name. Only their names are read. Reads
    /// the disk, so call it off the UI thread.
    pub fn ssh_key_files(&self) -> Vec<SshKeyFile> {
        let mut files = Vec::new();
        if let Ok(ssh_dir) = std::fs::canonicalize(self.user_home.join(".ssh")) {
            collect_key_files(&ssh_dir, &ssh_dir, 1, &mut files);
        }
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    /// `draft` with every field checked. Whether the alias is free is the caller's to check.
    fn checked_host(&self, id: String, draft: &SshHostDraft) -> Result<SshHost> {
        validate_ssh_host_alias(&draft.alias).map_err(invalid)?;
        validate_ssh_host_address(&draft.address).map_err(invalid)?;
        if !draft.user.is_empty() && !is_name(&draft.user) {
            return Err(invalid(
                "User can have letters, digits, '.', '_' and '-', and cannot start with '-'.",
            ));
        }
        let port = parse_ssh_host_port(&draft.port).map_err(invalid)?;
        let key_file = if draft.auth_mode == SshAuthMode::KeyFile {
            if draft.key_file.is_empty() {
                return Err(invalid("Key file is required for key file authentication."));
            }
            Some(self.checked_key_file(&draft.key_file)?)
        } else {
            None
        };
        let jump_host = (!draft.jump_host.is_empty())
            .then(|| {
                if is_jump_host(&draft.jump_host) {
                    Ok(draft.jump_host.clone())
                } else {
                    Err(invalid(
                        "Jump host must be a host alias or [user@]host[:port] without spaces.",
                    ))
                }
            })
            .transpose()?;
        let default_remote_folder = (!draft.default_remote_folder.is_empty())
            .then(|| {
                if is_remote_folder(&draft.default_remote_folder) {
                    Ok(draft.default_remote_folder.clone())
                } else {
                    Err(invalid(format!(
                        "Default remote folder must be at most {MAX_REMOTE_FOLDER} characters without control characters."
                    )))
                }
            })
            .transpose()?;
        Ok(SshHost {
            id,
            alias: draft.alias.clone(),
            address: draft.address.clone(),
            user: (!draft.user.is_empty()).then(|| draft.user.clone()),
            port,
            auth_mode: draft.auth_mode,
            key_file,
            jump_host,
            default_remote_folder,
            persistent_session: draft.persistent_session,
        })
    }

    /// The canonical path of `typed`, which must be a regular file under `~/.ssh` once every
    /// link is followed.
    fn checked_key_file(&self, typed: &str) -> Result<String> {
        let path = Path::new(typed);
        let ssh_dir = std::fs::canonicalize(self.user_home.join(".ssh")).ok();
        path.is_absolute()
            .then(|| std::fs::canonicalize(path).ok())
            .flatten()
            .filter(|key| ssh_dir.is_some_and(|dir| key.starts_with(dir)) && key.is_file())
            .and_then(|key| stored_path(&key))
            .ok_or_else(|| invalid("Key file must be a file in ~/.ssh."))
    }

    /// The command line that connects to the host `alias` added in Oxide. Oxide types it into a
    /// new Terminal itself (ADR-0016), so what was checked on saving is checked again.
    pub fn oxide_ssh_command(&self, alias: &str) -> Result<String> {
        let host = self
            .oxide_ssh_hosts()?
            .into_iter()
            .find(|host| host.alias == alias)
            .ok_or_else(|| invalid(format!("{alias:?} no longer exists.")))?;
        let host = self.checked_host(host.id.clone(), &SshHostDraft::from(&host))?;
        command_line(&host, self.terminal_settings()?.shell)
    }

    /// The non-wildcard `Host` entries of `~/.ssh/config` and the files it includes, with their
    /// read-only connection details.
    pub fn ssh_config_hosts(&self) -> Vec<SshConfigHost> {
        crate::ssh_config::parse_config_hosts(&self.user_home)
    }

    /// The non-wildcard `Host` aliases of `~/.ssh/config` and the files it includes, in the order
    /// they are written. Read-only and bounded; reads files, so call it off the UI thread.
    pub fn ssh_hosts(&self) -> Vec<String> {
        crate::ssh_config::parse_hosts(&self.user_home)
    }

    /// The command line that connects to the `~/.ssh/config` host `alias`, the alias quoted for the
    /// Terminal's shell. Oxide types it into a new Terminal itself (ADR-0016), so anything that is
    /// not one of [`Core::ssh_hosts`] is refused.
    pub fn ssh_command(&self, alias: &str) -> Result<String> {
        if !self.ssh_hosts().iter().any(|host| host == alias) {
            return Err(Error::Terminal(format!(
                "{alias:?} is not a host of ~/.ssh/config."
            )));
        }
        let alias = quote_argument(alias, self.terminal_settings()?.shell)?;
        Ok(format!("ssh -- {alias}"))
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::SshHost(message.into())
}

/// Validates an SSH host alias, returning a user-facing error message if invalid.
pub fn validate_ssh_host_alias(alias: &str) -> std::result::Result<(), String> {
    if alias.is_empty() {
        return Err("Alias is required.".into());
    }
    if alias.len() > MAX_ALIAS || !is_name(alias) {
        return Err(format!(
            "Alias can have up to {MAX_ALIAS} letters, digits, '.', '_' and '-', and cannot start with '-'."
        ));
    }
    Ok(())
}

/// Validates an SSH host address, returning a user-facing error message if invalid.
pub fn validate_ssh_host_address(address: &str) -> std::result::Result<(), String> {
    if address.is_empty() {
        return Err("Address is required.".into());
    }
    if !is_address(address) {
        return Err("Address must be a host name or an IP address.".into());
    }
    Ok(())
}

/// Parses and validates an SSH host port string (1–65535).
pub fn parse_ssh_host_port(port: &str) -> std::result::Result<u16, String> {
    Some(port)
        .filter(|port| port.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| "Port must be a number from 1 to 65535.".into())
}

/// Letters, digits, `.`, `_` and `-`, not starting with `-`: an alias or a user.
fn is_name(value: &str) -> bool {
    !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// An IPv4 or IPv6 address, or a host name.
fn is_address(value: &str) -> bool {
    if value.len() > MAX_ADDRESS {
        return false;
    }
    if value.parse::<IpAddr>().is_ok() {
        return true;
    }
    let name = value.strip_suffix('.').unwrap_or(value);
    // A name ending in a number would be a mistyped IPv4 address.
    name.rsplit('.')
        .next()
        .is_some_and(|last| !last.bytes().all(|byte| byte.is_ascii_digit()))
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && is_name(label)
                && !label.contains('.')
        })
}

fn generate_host_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = NEXT_HOST_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ssh-{nanos:x}-{seq}")
}

fn is_jump_host(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ADDRESS
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

fn is_remote_folder(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_REMOTE_FOLDER && !value.chars().any(char::is_control)
}

/// `ssh -p <port> [-l <user>] [-i <key>] [-J <jump_host>] -- <address>`, each value one literal
/// word of `shell`.
fn command_line(host: &SshHost, shell: ShellKind) -> Result<String> {
    let mut words = vec!["ssh".to_owned(), "-p".to_owned(), host.port.to_string()];
    for (flag, value) in [
        ("-l", &host.user),
        ("-i", &host.key_file),
        ("-J", &host.jump_host),
    ] {
        if let Some(value) = value {
            words.push(flag.to_owned());
            words.push(quote_argument(value, shell)?);
        }
    }
    words.push("--".to_owned());
    words.push(quote_argument(&host.address, shell)?);
    Ok(words.join(" "))
}

/// `canonical` as it is stored and typed: Windows' `ssh` does not read the `\\?\` form
/// canonicalising gives there.
fn stored_path(canonical: &Path) -> Option<String> {
    dunce::simplified(canonical).to_str().map(str::to_owned)
}

/// Adds the files below `directory` that may be keys. Linked folders are not followed, and a
/// linked file counts only when it stays under `ssh_dir`.
fn collect_key_files(ssh_dir: &Path, directory: &Path, depth: usize, files: &mut Vec<SshKeyFile>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if files.len() >= MAX_KEY_FILES {
            return;
        }
        let path = entry.path();
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if file_name.starts_with('.') {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if depth < MAX_KEY_DEPTH {
                collect_key_files(ssh_dir, &path, depth + 1, files);
            }
            continue;
        }
        if file_name.ends_with(".pub") || NOT_KEYS.contains(&file_name.as_ref()) {
            continue;
        }
        let Some(canonical) = std::fs::canonicalize(&path)
            .ok()
            .filter(|key| key.starts_with(ssh_dir) && key.is_file())
        else {
            continue;
        };
        if let (Some(stored), Ok(name)) = (stored_path(&canonical), path.strip_prefix(ssh_dir)) {
            files.push(SshKeyFile {
                name: name.to_string_lossy().replace('\\', "/"),
                path: stored,
            });
        }
    }
}

fn saved_hosts(db: &Connection) -> Result<Vec<SshHost>> {
    let stored: Option<String> = db
        .query_row(
            "SELECT value FROM app_state WHERE key = ?1",
            [SAVED_HOSTS],
            |row| row.get(0),
        )
        .optional()?;
    // An unreadable list is an error, not an empty one: the next save would replace it.
    stored.map_or_else(
        || Ok(Vec::new()),
        |raw| {
            serde_json::from_str(&raw)
                .map_err(|error| invalid(format!("Saved SSH hosts are unreadable: {error}")))
        },
    )
}

fn store_hosts(db: &Connection, hosts: &[SshHost]) -> Result<()> {
    let encoded = serde_json::to_string(hosts)
        .map_err(|error| invalid(format!("encode SSH hosts: {error}")))?;
    db.execute(
        "INSERT INTO app_state (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [SAVED_HOSTS, &encoded],
    )?;
    Ok(())
}

/// `argument` as one literal word of `shell`.
fn quote_argument(argument: &str, shell: ShellKind) -> Result<String> {
    // Typed into the shell, a control character acts as a key, whatever quotes are around it.
    if argument.chars().any(char::is_control) {
        return Err(Error::Terminal(format!(
            "{argument:?} holds a control character."
        )));
    }
    let powershell = match shell {
        ShellKind::PowerShell | ShellKind::Pwsh => true,
        ShellKind::Zsh | ShellKind::Bash => false,
        ShellKind::Default => cfg!(windows),
    };
    if !powershell {
        return Ok(format!("'{}'", argument.replace('\'', r"'\''")));
    }
    // Windows PowerShell passes a double quote to a program unescaped, which can split the argument.
    if argument.contains('"') {
        return Err(Error::Terminal(format!(
            "{argument:?} holds a double quote, which PowerShell cannot pass on."
        )));
    }
    let mut quoted = String::from("'");
    for character in argument.chars() {
        // PowerShell reads the typographic single quotes as quotes too.
        if matches!(
            character,
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}'
        ) {
            quoted.push(character);
        }
        quoted.push(character);
    }
    quoted.push('\'');
    Ok(quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shell_reads_the_argument_back_as_one_literal_word() {
        let alias = "a b;$(x)`y`'z’";
        for shell in [ShellKind::Zsh, ShellKind::Bash] {
            assert_eq!(
                quote_argument(alias, shell).unwrap(),
                r"'a b;$(x)`y`'\''z’'"
            );
        }
        for shell in [ShellKind::PowerShell, ShellKind::Pwsh] {
            assert_eq!(quote_argument(alias, shell).unwrap(), "'a b;$(x)`y`''z’’'");
        }
    }

    #[test]
    fn an_added_host_is_typed_as_a_list_of_quoted_arguments() {
        let mut host = SshHost {
            id: "box-1".into(),
            alias: "box".into(),
            address: "example.com".into(),
            user: Some("deploy".into()),
            port: 2222,
            auth_mode: SshAuthMode::KeyFile,
            key_file: Some("/h/.ssh/my key's".into()),
            jump_host: None,
            default_remote_folder: None,
            persistent_session: true,
        };
        for shell in [ShellKind::Zsh, ShellKind::Bash] {
            assert_eq!(
                command_line(&host, shell).unwrap(),
                r"ssh -p 2222 -l 'deploy' -i '/h/.ssh/my key'\''s' -- 'example.com'"
            );
        }
        for shell in [ShellKind::PowerShell, ShellKind::Pwsh] {
            assert_eq!(
                command_line(&host, shell).unwrap(),
                "ssh -p 2222 -l 'deploy' -i '/h/.ssh/my key''s' -- 'example.com'"
            );
        }
        host.user = None;
        host.key_file = None;
        assert_eq!(
            command_line(&host, ShellKind::Bash).unwrap(),
            "ssh -p 2222 -- 'example.com'"
        );
    }

    #[test]
    fn what_no_quoting_keeps_together_is_refused() {
        for shell in [ShellKind::Zsh, ShellKind::Bash, ShellKind::PowerShell] {
            assert!(quote_argument("a\nb", shell).is_err());
            assert!(quote_argument("a\u{1b}b", shell).is_err());
        }
        assert!(quote_argument("a\" -x\"", ShellKind::PowerShell).is_err());
        assert_eq!(quote_argument("a\"b", ShellKind::Bash).unwrap(), "'a\"b'");
    }

    #[test]
    fn validates_alias_address_and_port_with_user_facing_errors() {
        assert_eq!(
            validate_ssh_host_alias(""),
            Err("Alias is required.".into())
        );
        assert!(validate_ssh_host_alias("-bad").is_err());
        assert!(validate_ssh_host_alias(&"a".repeat(MAX_ALIAS + 1)).is_err());
        assert_eq!(validate_ssh_host_alias("prod_1.eu-west"), Ok(()));

        assert_eq!(
            validate_ssh_host_address(""),
            Err("Address is required.".into())
        );
        assert_eq!(
            validate_ssh_host_address("bad host"),
            Err("Address must be a host name or an IP address.".into())
        );
        assert_eq!(validate_ssh_host_address("server.example.com"), Ok(()));
        assert_eq!(validate_ssh_host_address("192.168.1.10"), Ok(()));

        assert_eq!(
            parse_ssh_host_port(""),
            Err("Port must be a number from 1 to 65535.".into())
        );
        assert_eq!(
            parse_ssh_host_port("0"),
            Err("Port must be a number from 1 to 65535.".into())
        );
        assert_eq!(
            parse_ssh_host_port("70000"),
            Err("Port must be a number from 1 to 65535.".into())
        );
        assert_eq!(
            parse_ssh_host_port("22a"),
            Err("Port must be a number from 1 to 65535.".into())
        );
        assert_eq!(parse_ssh_host_port("2222"), Ok(2222));
    }
}
