//! The SSH hosts of the Footer and the command that connects to one (ADR-0034).

use std::net::IpAddr;
use std::path::Path;

use oxide_platform::terminal::ShellKind;
use rusqlite::{Connection, OptionalExtension as _};
use serde::{Deserialize, Serialize};

use crate::{Core, Error, LockExt as _, Result};

/// The `app_state` key holding the hosts added in Oxide.
const SAVED_HOSTS: &str = "ssh_hosts";
const MAX_ALIAS: usize = 64;
const MAX_ADDRESS: usize = 253;
const MAX_KEY_DEPTH: usize = 3;
const MAX_KEY_FILES: usize = 200;
/// The files `ssh` keeps in `~/.ssh` that are not private keys, besides `*.pub`.
const NOT_KEYS: [&str; 6] = [
    "authorized_keys",
    "config",
    "environment",
    "known_hosts",
    "known_hosts.old",
    "rc",
];

/// A host added in Oxide: Oxide's own private data (ADR-0034). It never holds a password, a
/// passphrase or any other secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshHost {
    pub alias: String,
    pub address: String,
    pub user: Option<String>,
    pub port: u16,
    /// The canonical path of a key file under `~/.ssh`.
    pub key_file: Option<String>,
}

/// The fields of a host as they were typed, before [`Core::save_ssh_host`] checks them. An empty
/// `user` or `key_file` means none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SshHostDraft {
    pub alias: String,
    pub address: String,
    pub user: String,
    pub port: String,
    pub key_file: String,
}

impl From<&SshHost> for SshHostDraft {
    fn from(host: &SshHost) -> Self {
        Self {
            alias: host.alias.clone(),
            address: host.address.clone(),
            user: host.user.clone().unwrap_or_default(),
            port: host.port.to_string(),
            key_file: host.key_file.clone().unwrap_or_default(),
        }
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

    /// Adds a host, or replaces the one called `previous`. Nothing is written under `~/.ssh`.
    pub fn save_ssh_host(&self, previous: Option<&str>, draft: &SshHostDraft) -> Result<SshHost> {
        let config_hosts = self.ssh_hosts();
        let host = self.checked_host(draft)?;
        let db = self.db.lock_recover();
        let mut hosts = saved_hosts(&db)?;
        let alias = &host.alias;
        if config_hosts.contains(alias) {
            return Err(invalid(format!(
                "Alias {alias:?} is already used by a host in ~/.ssh/config."
            )));
        }
        if previous != Some(alias.as_str()) && hosts.iter().any(|saved| saved.alias == *alias) {
            return Err(invalid(format!(
                "Alias {alias:?} is already used by a host added in Oxide."
            )));
        }
        match previous {
            Some(previous) => {
                let index = hosts
                    .iter()
                    .position(|saved| saved.alias == previous)
                    .ok_or_else(|| invalid(format!("{previous:?} no longer exists.")))?;
                hosts[index] = host.clone();
            }
            None => hosts.push(host.clone()),
        }
        store_hosts(&db, &hosts)?;
        Ok(host)
    }

    /// Forgets a host added in Oxide.
    pub fn delete_ssh_host(&self, alias: &str) -> Result<()> {
        let db = self.db.lock_recover();
        let mut hosts = saved_hosts(&db)?;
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
    fn checked_host(&self, draft: &SshHostDraft) -> Result<SshHost> {
        validate_ssh_host_alias(&draft.alias).map_err(invalid)?;
        validate_ssh_host_address(&draft.address).map_err(invalid)?;
        if !draft.user.is_empty() && !is_name(&draft.user) {
            return Err(invalid(
                "User can have letters, digits, '.', '_' and '-', and cannot start with '-'.",
            ));
        }
        let port = parse_ssh_host_port(&draft.port).map_err(invalid)?;
        let key_file = (!draft.key_file.is_empty())
            .then(|| self.checked_key_file(&draft.key_file))
            .transpose()?;
        Ok(SshHost {
            alias: draft.alias.clone(),
            address: draft.address.clone(),
            user: (!draft.user.is_empty()).then(|| draft.user.clone()),
            port,
            key_file,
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
        let host = self.checked_host(&SshHostDraft::from(&host))?;
        command_line(&host, self.terminal_settings()?.shell)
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

/// `ssh -p <port> [-l <user>] [-i <key>] -- <address>`, each value one literal word of `shell`.
fn command_line(host: &SshHost, shell: ShellKind) -> Result<String> {
    let mut words = vec!["ssh".to_owned(), "-p".to_owned(), host.port.to_string()];
    for (flag, value) in [("-l", &host.user), ("-i", &host.key_file)] {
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
            alias: "box".into(),
            address: "example.com".into(),
            user: Some("deploy".into()),
            port: 2222,
            key_file: Some("/h/.ssh/my key's".into()),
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
