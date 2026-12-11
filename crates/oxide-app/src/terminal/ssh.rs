//! Pure SSH command classification, target extraction, and label sanitization.

use super::agent_icons::{
    WRAPPERS, is_env_assignment, is_invisible, normalize_token, wrapper_value_flags,
};

/// Maximum length (in chars) for a displayed SSH target label.
pub const SSH_TARGET_LIMIT: usize = 64;
/// Maximum length (in chars) for a displayed remote window title.
pub const SSH_TITLE_LIMIT: usize = 80;

/// How an entered Terminal command relates to SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshClassification {
    /// Interactive remote session that should enter the full-screen SSH viewport.
    Interactive { target: String },
    /// Non-interactive or info-only SSH invocation that stays inline in a Command block.
    OneShot,
    /// Not an SSH command.
    NotSsh,
}

/// Classifies a command line into interactive SSH, one-shot SSH, or non-SSH.
pub fn classify_ssh_command(command: &str) -> SshClassification {
    let tokens = tokenize_first_segment(command);
    if tokens.is_empty() {
        return SshClassification::NotSsh;
    }

    let mut index = 0;
    while index < tokens.len() {
        let word = &tokens[index];
        if is_env_assignment(word) {
            index += 1;
            continue;
        }
        let base = normalize_token(word);
        if WRAPPERS.contains(&base.as_str()) {
            index += 1;
            let value_flags = wrapper_value_flags(&base);
            while index < tokens.len() && tokens[index].starts_with('-') {
                let flag = tokens[index].as_str();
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

    let Some(head) = tokens.get(index) else {
        return SshClassification::NotSsh;
    };
    let prog = normalize_token(head);
    let args = &tokens[index + 1..];
    match prog.as_str() {
        "ssh" | "slogin" => classify_openssh(args),
        "mosh" => classify_mosh(args),
        "et" => classify_et(args),
        _ => SshClassification::NotSsh,
    }
}

/// Returns `true` if a foreground process name indicates an interactive SSH client.
pub fn is_ssh_process(program: &str) -> bool {
    matches!(
        normalize_token(program).as_str(),
        "ssh" | "slogin" | "mosh" | "mosh-client" | "et"
    )
}

/// Strips invisible/control/bidi characters, normalizes whitespace, and bounds to `max_chars`.
pub fn sanitize_ssh_label(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c == '\t' || c == '\n' || c == '\r' {
                ' '
            } else {
                c
            }
        })
        .filter(|&c| !is_invisible(c))
        .collect();
    let trimmed = cleaned.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Sanitizes and bounds a remote window title for display in the SSH session bar.
pub fn sanitize_ssh_title(raw: &str) -> Option<String> {
    let title = sanitize_ssh_label(raw, SSH_TITLE_LIMIT);
    (!title.is_empty()).then_some(title)
}

fn tokenize_first_segment(command: &str) -> Vec<String> {
    let Some(line) = command.lines().find(|l| !l.trim().is_empty()) else {
        return Vec::new();
    };
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            current.push(ch);
            in_token = true;
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            in_token = true;
            i += 1;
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
            i += 1;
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
        i += 1;
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

fn classify_openssh(args: &[String]) -> SshClassification {
    const VALUE_FLAGS: &[char] = &[
        'B', 'b', 'c', 'D', 'E', 'e', 'F', 'I', 'i', 'J', 'L', 'l', 'm', 'O', 'o', 'p', 'Q', 'R',
        'S', 'W', 'w',
    ];

    let mut force_tty: Option<bool> = None;
    let mut non_interactive_flag = false;
    let mut login_user: Option<&str> = None;
    let mut destination: Option<&str> = None;
    let mut has_remote_command = false;
    let mut after_double_dash = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if after_double_dash || !arg.starts_with('-') || arg == "-" {
            if destination.is_none() {
                destination = Some(arg);
            } else {
                has_remote_command = true;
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

        let mut chars = arg[1..].char_indices();
        while let Some((offset, flag)) = chars.next() {
            if flag == 'O' {
                non_interactive_flag = true;
            }
            if VALUE_FLAGS.contains(&flag) {
                let inline_val = &arg[1 + offset + flag.len_utf8()..];
                let val = if !inline_val.is_empty() {
                    Some(inline_val)
                } else {
                    i += 1;
                    args.get(i).map(String::as_str)
                };
                if let Some(val) = val {
                    if flag == 'o' {
                        apply_ssh_option(val, &mut force_tty);
                    } else if flag == 'l' && !val.is_empty() {
                        login_user = Some(val);
                    }
                }
                break;
            }
            match flag {
                't' => force_tty = Some(true),
                'T' => force_tty = Some(false),
                'N' | 'G' | 'V' => non_interactive_flag = true,
                _ => {}
            }
        }
        i += 1;
    }

    if non_interactive_flag {
        return SshClassification::OneShot;
    }
    let Some(dest) = destination else {
        return SshClassification::OneShot;
    };
    if force_tty == Some(false) || (has_remote_command && force_tty != Some(true)) {
        return SshClassification::OneShot;
    }
    let target = format_ssh_target(dest, login_user);
    if target.is_empty() {
        return SshClassification::OneShot;
    }
    SshClassification::Interactive { target }
}

fn apply_ssh_option(option: &str, force_tty: &mut Option<bool>) {
    let trimmed = option.trim();
    let split = trimmed
        .split_once('=')
        .or_else(|| trimmed.split_once(char::is_whitespace));
    let Some((key, value)) = split else {
        return;
    };
    if key.trim().eq_ignore_ascii_case("requesttty") {
        let val = value.trim();
        if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("force") {
            *force_tty = Some(true);
        } else if val.eq_ignore_ascii_case("no") {
            *force_tty = Some(false);
        } else if val.eq_ignore_ascii_case("auto") {
            *force_tty = None;
        }
    }
}

fn classify_mosh(args: &[String]) -> SshClassification {
    const VALUE_FLAGS: &[&str] = &[
        "--client",
        "--server",
        "--predict",
        "--ssh",
        "--port",
        "-p",
        "--bind-server",
        "--family",
    ];
    classify_simple_interactive(args, VALUE_FLAGS, &["-h", "--help", "-V", "--version"])
}

fn classify_et(args: &[String]) -> SshClassification {
    const VALUE_FLAGS: &[&str] = &[
        "-c",
        "--command",
        "-t",
        "--tunnel",
        "-r",
        "--reversetunnel",
        "-p",
        "--port",
        "-u",
        "--username",
        "-x",
        "--kill-other-sessions",
        "--ssh-socket",
        "--terminal-path",
        "-l",
    ];
    classify_simple_interactive(args, VALUE_FLAGS, &["-h", "--help", "-v", "--version"])
}

fn classify_simple_interactive(
    args: &[String],
    value_flags: &[&str],
    help_flags: &[&str],
) -> SshClassification {
    let mut destination: Option<&str> = None;
    let mut after_double_dash = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if !after_double_dash && arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        if !after_double_dash && arg.starts_with('-') {
            if help_flags.contains(&arg) {
                return SshClassification::OneShot;
            }
            if value_flags.contains(&arg) {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        destination = Some(arg);
        break;
    }
    let Some(dest) = destination else {
        return SshClassification::OneShot;
    };
    let target = format_ssh_target(dest, None);
    if target.is_empty() {
        SshClassification::OneShot
    } else {
        SshClassification::Interactive { target }
    }
}

fn format_ssh_target(dest: &str, login_user: Option<&str>) -> String {
    let stripped = dest
        .strip_prefix("ssh://")
        .unwrap_or(dest)
        .trim_end_matches('/');
    let combined = if let Some(user) = login_user.filter(|u| !u.is_empty())
        && !stripped.contains('@')
    {
        format!("{user}@{stripped}")
    } else {
        stripped.to_string()
    };
    sanitize_ssh_label(&combined, SSH_TARGET_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_interactive_ssh_variants() {
        assert_eq!(
            classify_ssh_command("ssh user@host"),
            SshClassification::Interactive {
                target: "user@host".into()
            }
        );
        assert_eq!(
            classify_ssh_command("ssh -p 2222 -i ~/.ssh/id_ed25519 prod"),
            SshClassification::Interactive {
                target: "prod".into()
            }
        );
        assert_eq!(
            classify_ssh_command("ssh -l deploy -p2222 prod.internal"),
            SshClassification::Interactive {
                target: "deploy@prod.internal".into()
            }
        );
        assert_eq!(
            classify_ssh_command("ssh -t host tmux attach"),
            SshClassification::Interactive {
                target: "host".into()
            }
        );
        assert_eq!(
            classify_ssh_command("ssh -tt host 'tmux attach -t dev'"),
            SshClassification::Interactive {
                target: "host".into()
            }
        );
        assert_eq!(
            classify_ssh_command("ssh -o RequestTTY=force host cmd"),
            SshClassification::Interactive {
                target: "host".into()
            }
        );
        assert_eq!(
            classify_ssh_command("ssh -oRequestTTY=yes host cmd"),
            SshClassification::Interactive {
                target: "host".into()
            }
        );
        assert_eq!(
            classify_ssh_command("slogin alice@bastion"),
            SshClassification::Interactive {
                target: "alice@bastion".into()
            }
        );
        assert_eq!(
            classify_ssh_command("mosh user@box"),
            SshClassification::Interactive {
                target: "user@box".into()
            }
        );
        assert_eq!(
            classify_ssh_command("et -p 2022 dev@server"),
            SshClassification::Interactive {
                target: "dev@server".into()
            }
        );
    }

    #[test]
    fn strips_env_assignments_and_wrappers() {
        assert_eq!(
            classify_ssh_command("env FOO=1 TERM=xterm-256color ssh prod"),
            SshClassification::Interactive {
                target: "prod".into()
            }
        );
        assert_eq!(
            classify_ssh_command("sudo -u ops /usr/bin/ssh bastion"),
            SshClassification::Interactive {
                target: "bastion".into()
            }
        );
    }

    #[test]
    fn classifies_non_interactive_oneshot_ssh_commands() {
        assert_eq!(
            classify_ssh_command("ssh host 'ls -la'"),
            SshClassification::OneShot
        );
        assert_eq!(
            classify_ssh_command("ssh -T host uptime"),
            SshClassification::OneShot
        );
        assert_eq!(
            classify_ssh_command("ssh -o RequestTTY=no host"),
            SshClassification::OneShot
        );
        assert_eq!(
            classify_ssh_command("ssh -N -L 8080:localhost:80 host"),
            SshClassification::OneShot
        );
        assert_eq!(
            classify_ssh_command("ssh -O check host"),
            SshClassification::OneShot
        );
        assert_eq!(
            classify_ssh_command("ssh -G host"),
            SshClassification::OneShot
        );
        assert_eq!(classify_ssh_command("ssh -V"), SshClassification::OneShot);
    }

    #[test]
    fn classifies_non_ssh_commands() {
        assert_eq!(classify_ssh_command("ls -la"), SshClassification::NotSsh);
        assert_eq!(
            classify_ssh_command("git status"),
            SshClassification::NotSsh
        );
        assert_eq!(classify_ssh_command(""), SshClassification::NotSsh);
    }

    #[test]
    fn sanitizes_and_bounds_targets_and_titles() {
        assert_eq!(
            sanitize_ssh_label("  user@\u{202e}evil\u{0007}host\n ", 64),
            "user@evilhost"
        );
        let long = "a".repeat(100);
        let bounded = sanitize_ssh_label(&long, SSH_TARGET_LIMIT);
        assert_eq!(bounded.chars().count(), SSH_TARGET_LIMIT);
        assert!(bounded.ends_with('…'));

        assert_eq!(sanitize_ssh_title("\x07\u{200b}   "), None);
        assert_eq!(
            sanitize_ssh_title("vim — remote"),
            Some("vim — remote".into())
        );
    }

    #[test]
    fn detects_ssh_foreground_processes() {
        assert!(is_ssh_process("ssh"));
        assert!(is_ssh_process("/usr/bin/ssh"));
        assert!(is_ssh_process("ssh.exe"));
        assert!(is_ssh_process("mosh-client"));
        assert!(is_ssh_process("slogin"));
        assert!(is_ssh_process("et"));
        assert!(!is_ssh_process("bash"));
        assert!(!is_ssh_process("sshd"));
    }
}
