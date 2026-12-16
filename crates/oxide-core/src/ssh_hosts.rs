//! The SSH hosts of the Footer and the command that connects to one (ADR-0031).

use oxide_platform::terminal::ShellKind;

use crate::{Core, Error, Result};

impl Core {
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
