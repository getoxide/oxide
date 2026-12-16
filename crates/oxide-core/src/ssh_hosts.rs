//! The SSH hosts of the Footer and the command that connects to one (ADR-0031).

use oxide_platform::terminal::ShellKind;
use rusqlite::{Connection, OptionalExtension as _};
use serde::{Deserialize, Serialize};

use crate::{Core, Error, LockExt as _, Result};

/// The `app_state` key holding the hosts added in Oxide.
const SAVED_HOSTS: &str = "ssh_hosts";

/// A host added in Oxide: Oxide's own private data (ADR-0031). It never holds a password, a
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

impl Core {
    /// The hosts added in Oxide, in the order they were added.
    pub fn oxide_ssh_hosts(&self) -> Result<Vec<SshHost>> {
        saved_hosts(&self.db.lock_recover())
    }

    /// Adds a host, or replaces the one called `previous`. Nothing is written under `~/.ssh`.
    pub fn save_ssh_host(&self, previous: Option<&str>, draft: &SshHostDraft) -> Result<SshHost> {
        let host = SshHost {
            alias: draft.alias.clone(),
            address: draft.address.clone(),
            user: (!draft.user.is_empty()).then(|| draft.user.clone()),
            port: draft.port.parse().unwrap_or_default(),
            key_file: (!draft.key_file.is_empty()).then(|| draft.key_file.clone()),
        };
        let db = self.db.lock_recover();
        let mut hosts = saved_hosts(&db)?;
        match previous {
            Some(previous) => {
                let index = hosts
                    .iter()
                    .position(|saved| saved.alias == previous)
                    .ok_or_else(|| Error::SshHost(format!("{previous:?} no longer exists.")))?;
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
                .map_err(|error| Error::SshHost(format!("Saved SSH hosts are unreadable: {error}")))
        },
    )
}

fn store_hosts(db: &Connection, hosts: &[SshHost]) -> Result<()> {
    let encoded = serde_json::to_string(hosts)
        .map_err(|error| Error::SshHost(format!("encode SSH hosts: {error}")))?;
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
    fn what_no_quoting_keeps_together_is_refused() {
        for shell in [ShellKind::Zsh, ShellKind::Bash, ShellKind::PowerShell] {
            assert!(quote_argument("a\nb", shell).is_err());
            assert!(quote_argument("a\u{1b}b", shell).is_err());
        }
        assert!(quote_argument("a\" -x\"", ShellKind::PowerShell).is_err());
        assert_eq!(quote_argument("a\"b", ShellKind::Bash).unwrap(), "'a\"b'");
    }
}
