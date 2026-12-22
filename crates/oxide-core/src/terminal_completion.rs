use crate::terminal::TerminalSession;
use crate::{Error, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalCompletion {
    pub replacement_index: usize,
    pub replacement_length: usize,
    pub matches: Vec<TerminalMatch>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalMatch {
    pub text: String,
    pub label: String,
    pub detail: String,
}

fn allow_shell_completion(is_ssh: bool) -> bool {
    !is_ssh
}

pub fn complete(
    session: &TerminalSession,
    line: &str,
    cursor: usize,
    cwd: &str,
    user_home: &Path,
) -> Result<TerminalCompletion> {
    if line.len() > 64 * 1024 || cursor > line.encode_utf16().count() {
        return Err(Error::Terminal("Invalid completion position.".into()));
    }
    // A shell that can complete for itself (PowerShell) is asked only when idle at its prompt;
    // any other (or any running block) gets files and PATH commands without writing to the PTY.
    if session.runs_block() {
        return Ok(TerminalCompletion {
            replacement_index: cursor,
            replacement_length: 0,
            matches: Vec::new(),
        });
    }
    if let Some(ssh) = ssh_host_completion(line, cursor, user_home) {
        return Ok(ssh);
    }
    // Never send local OS shell completion scripts (such as PowerShell) into a remote SSH PTY.
    if !allow_shell_completion(session.summary.ssh.is_some()) {
        return Ok(TerminalCompletion {
            replacement_index: cursor,
            replacement_length: 0,
            matches: Vec::new(),
        });
    }
    static SEQUENCE: AtomicU32 = AtomicU32::new(1);
    let token = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let Some(script) = oxide_platform::terminal::completion_script(token, line, cursor) else {
        return Ok(path_completion(
            line,
            cursor,
            Path::new(cwd),
            std::env::var_os("PATH").as_deref(),
        ));
    };
    let prefix = format!("\x1b]633;Oxide;complete;{token};");
    let receiver = session.subscribe();
    session.write(script.as_bytes())?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    while Instant::now() < deadline {
        let ended = match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(bytes) => {
                output.extend(bytes);
                false
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => false,
            // The shell's output ended (or this reader fell behind): no answer will come.
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => true,
        };
        if output.len() > 1024 * 1024 {
            break;
        }
        let text = String::from_utf8_lossy(&output);
        if let Some(start) = text.find(&prefix)
            && let Some(end) = text[start + prefix.len()..].find('\x07')
        {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&text[start + prefix.len()..start + prefix.len() + end])
                .map_err(|error| Error::Terminal(error.to_string()))?;
            return serde_json::from_slice(&bytes)
                .map_err(|error| Error::Terminal(format!("Invalid shell completion: {error}")));
        }
        if ended {
            break;
        }
    }
    Err(Error::Terminal(
        "Shell completion timed out. Try Tab again when the shell is idle.".into(),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SshCommand {
    Ssh,
    Scp,
    Sftp,
    Mosh,
}

impl SshCommand {
    fn from_token(token: &str) -> Option<Self> {
        let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
        let name = base
            .strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".EXE"))
            .unwrap_or(base);
        match name {
            "ssh" => Some(Self::Ssh),
            "scp" => Some(Self::Scp),
            "sftp" => Some(Self::Sftp),
            "mosh" => Some(Self::Mosh),
            _ => None,
        }
    }

    fn takes_value(self, flag: &str) -> bool {
        if !flag.starts_with('-') || flag == "--" || flag == "-" {
            return false;
        }
        if flag.starts_with("--") {
            return self == Self::Mosh
                && matches!(
                    flag,
                    "--port"
                        | "--ssh"
                        | "--bind-server"
                        | "--family"
                        | "--client"
                        | "--server"
                        | "--predict"
                );
        }
        // Single-dash flags: if the final character in `-...x` is a value-taking option,
        // the next token holds its argument (e.g. `-p 2222`, `-vp 2222`).
        let Some(last) = flag.chars().last() else {
            return false;
        };
        match self {
            Self::Ssh => crate::ssh_upload::SSH_VALUE_FLAGS.contains(&last),
            Self::Scp => matches!(last, 'c' | 'D' | 'F' | 'i' | 'J' | 'l' | 'o' | 'P' | 'S'),
            Self::Sftp => matches!(
                last,
                'b' | 'B' | 'c' | 'D' | 'F' | 'i' | 'J' | 'l' | 'o' | 'P' | 'R' | 'S' | 's'
            ),
            Self::Mosh => last == 'p',
        }
    }
}

struct ShellToken {
    start: usize,
    text: String,
}

/// Splits `input` (the command line up to `cursor`) into the tokens of the last simple command
/// (after any unquoted `;`, `|`, `&&`, `||`) plus the byte start offset of the token at `cursor`.
fn tokenize_simple_command(input: &str) -> (Vec<ShellToken>, usize) {
    let mut tokens: Vec<ShellToken> = Vec::new();
    let mut current = String::new();
    let mut current_start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = input.char_indices().peekable();

    while let Some((i, ch)) = chars.next() {
        if escaped {
            escaped = false;
            if current_start.is_none() {
                current_start = Some(i);
            }
            current.push(ch);
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            if current_start.is_none() {
                current_start = Some(i);
            }
            continue;
        }
        if Some(ch) == quote {
            quote = None;
            continue;
        }
        if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
            if current_start.is_none() {
                current_start = Some(i);
            }
            continue;
        }
        if quote.is_none() && (ch == ';' || ch == '|' || ch == '&') {
            // Command separator (`;`, `|`, `||`, `&&`): start a fresh simple command.
            if (ch == '|' || ch == '&')
                && let Some((_, next)) = chars.peek()
                && *next == ch
            {
                chars.next();
            }
            tokens.clear();
            current.clear();
            current_start = None;
            continue;
        }
        if quote.is_none() && ch.is_whitespace() {
            if let Some(start) = current_start.take() {
                tokens.push(ShellToken {
                    start,
                    text: std::mem::take(&mut current),
                });
            }
            continue;
        }
        if current_start.is_none() {
            current_start = Some(i);
        }
        current.push(ch);
    }

    let word_start = current_start.unwrap_or(input.len());
    if current_start.is_some() {
        tokens.push(ShellToken {
            start: word_start,
            text: current,
        });
    }
    (tokens, word_start)
}

fn utf16_offset_to_byte_index(line: &str, cursor: usize) -> usize {
    let mut units = 0;
    line.char_indices()
        .find_map(|(i, ch)| {
            if units == cursor {
                Some(i)
            } else {
                units += ch.len_utf16();
                None
            }
        })
        .unwrap_or(line.len())
}

fn ssh_host_completion(line: &str, cursor: usize, user_home: &Path) -> Option<TerminalCompletion> {
    let end = utf16_offset_to_byte_index(line, cursor);
    let input = &line[..end];
    let (tokens, word_start) = tokenize_simple_command(input);
    let ends_with_token = tokens
        .last()
        .is_some_and(|t| t.start == word_start && word_start < input.len());
    let (preceding, current_word) = if ends_with_token {
        let split = tokens.len() - 1;
        (&tokens[..split], tokens[split].text.as_str())
    } else {
        (tokens.as_slice(), "")
    };

    let preceding_texts: Vec<&str> = preceding.iter().map(|t| t.text.as_str()).collect();
    let cmd_idx = crate::ssh_upload::strip_command_wrappers(&preceding_texts);
    let cmd_token = preceding.get(cmd_idx)?;
    let cmd = SshCommand::from_token(&cmd_token.text)?;

    let mut after_double_dash = false;
    let mut expecting_flag_value = false;
    let mut positional_count = 0usize;

    for arg in &preceding[cmd_idx + 1..] {
        if expecting_flag_value {
            expecting_flag_value = false;
            continue;
        }
        if !after_double_dash && arg.text == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && arg.text.starts_with('-') {
            expecting_flag_value = cmd.takes_value(&arg.text);
            continue;
        }
        positional_count += 1;
    }

    if expecting_flag_value {
        return None;
    }
    if !after_double_dash && current_word.starts_with('-') {
        return None;
    }
    if cmd != SshCommand::Scp && positional_count > 0 {
        return None;
    }
    if current_word.contains(['/', '\\', ':'])
        || current_word.starts_with('~')
        || current_word.starts_with('.')
    {
        return None;
    }

    let (replace_byte_start, host_prefix) = if let Some((_, prefix)) = current_word.split_once('@')
        && let Some(at_offset) = input[word_start..].find('@')
    {
        (word_start + at_offset + 1, prefix)
    } else {
        (word_start, current_word)
    };

    let mut matches: Vec<TerminalMatch> = crate::ssh_config::parse_hosts(user_home)
        .into_iter()
        .filter(|host| host.starts_with(host_prefix))
        .map(|host| TerminalMatch {
            text: host.clone(),
            label: host,
            detail: "SSH Host".into(),
        })
        .collect();
    matches.sort_by(|a, b| a.text.cmp(&b.text));
    matches.dedup_by(|a, b| a.text == b.text);
    matches.truncate(200);

    if cmd == SshCommand::Scp && matches.is_empty() {
        return None;
    }

    let replacement_index = input[..replace_byte_start].encode_utf16().count();
    let replacement_length = cursor - replacement_index;
    Some(TerminalCompletion {
        replacement_index,
        replacement_length,
        matches,
    })
}

pub(crate) struct CompletionWord {
    pub(crate) start_byte: usize,
    pub(crate) word: String,
    pub(crate) parent: String,
    pub(crate) prefix: String,
    pub(crate) is_first_word: bool,
    pub(crate) dirs_only: bool,
}

/// Parses the token at UTF-16 offset `cursor` in `line` for path and command completion.
pub(crate) fn parse_completion_word(line: &str, cursor: usize) -> CompletionWord {
    let end = utf16_offset_to_byte_index(line, cursor);
    let input = &line[..end];
    let (tokens, start_byte) = tokenize_simple_command(input);
    let ends_with_token = tokens
        .last()
        .is_some_and(|t| t.start == start_byte && start_byte < input.len());
    let (preceding, raw_word) = if ends_with_token {
        let split = tokens.len() - 1;
        (&tokens[..split], tokens[split].text.as_str())
    } else {
        (tokens.as_slice(), "")
    };
    let word = raw_word.trim_matches(['\'', '"']).replace("\\ ", " ");
    let (parent, prefix) = word
        .rsplit_once('/')
        .map(|(a, b)| (format!("{a}/"), b.to_owned()))
        .unwrap_or_else(|| (String::new(), word.clone()));
    let is_first_word = preceding.is_empty();
    let dirs_only = preceding
        .first()
        .is_some_and(|cmd| matches!(cmd.text.as_str(), "cd" | "pushd" | "rmdir"));
    CompletionWord {
        start_byte,
        word,
        parent,
        prefix,
        is_first_word,
        dirs_only,
    }
}

/// Resolves a remote POSIX directory to list for completion without touching the local filesystem.
pub(crate) fn resolve_remote_posix_dir(cwd: &str, home: &str, parent: &str) -> String {
    let base_home = if home.is_empty() { "/" } else { home };
    let joined = if parent.is_empty() {
        if cwd.is_empty() {
            base_home.to_owned()
        } else {
            cwd.to_owned()
        }
    } else if parent.starts_with('/') {
        parent.to_owned()
    } else if parent == "~/" {
        base_home.to_owned()
    } else if let Some(rest) = parent.strip_prefix("~/") {
        format!("{}/{rest}", base_home.trim_end_matches('/'))
    } else {
        let base = if cwd.is_empty() { base_home } else { cwd };
        format!("{}/{parent}", base.trim_end_matches('/'))
    };
    normalize_posix_path(&joined)
}

fn normalize_posix_path(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn quote_posix_completion(text: String) -> String {
    if text
        .chars()
        .any(|c| c.is_whitespace() || "'\"$`;()&|".contains(c))
    {
        format!("'{}'", text.replace('\'', "'\"'\"'"))
    } else {
        text
    }
}

/// Builds a [`TerminalCompletion`] from remote SFTP directory entries and optional remote `$PATH`
/// command names, without evaluating user input.
pub(crate) fn complete_remote_entries(
    line: &str,
    cursor: usize,
    word: &CompletionWord,
    entries: &[(String, bool)],
    path_commands: &[String],
) -> TerminalCompletion {
    let end = utf16_offset_to_byte_index(line, cursor);
    let input = &line[..end];
    let mut matches = Vec::new();
    for (name, is_dir) in entries {
        if word.dirs_only && !*is_dir {
            continue;
        }
        if name.starts_with(&word.prefix)
            && (word.prefix.starts_with('.') || !name.starts_with('.'))
        {
            let suffix = if *is_dir { "/" } else { "" };
            let text = quote_posix_completion(format!("{}{name}{suffix}", word.parent));
            matches.push(TerminalMatch {
                text,
                label: format!("{name}{suffix}"),
                detail: if *is_dir {
                    "Directory".into()
                } else {
                    "File".into()
                },
            });
        }
    }
    if word.is_first_word && word.parent.is_empty() {
        for name in path_commands {
            if name.starts_with(&word.prefix)
                && (word.prefix.starts_with('.') || !name.starts_with('.'))
            {
                matches.push(TerminalMatch {
                    text: name.clone(),
                    label: name.clone(),
                    detail: "Command".into(),
                });
            }
        }
    }
    matches.sort_by(|a, b| a.text.cmp(&b.text));
    matches.dedup_by(|a, b| a.text == b.text);
    matches.truncate(200);
    let replacement_index = input[..word.start_byte].encode_utf16().count();
    let replacement_length = cursor.saturating_sub(replacement_index);
    TerminalCompletion {
        replacement_index,
        replacement_length,
        matches,
    }
}

/// Files and commands of `path_var` (Oxide's own `PATH`, not the shell's), without evaluating
/// user input.
fn path_completion(
    line: &str,
    cursor: usize,
    cwd: &Path,
    path_var: Option<&std::ffi::OsStr>,
) -> TerminalCompletion {
    let mut units = 0;
    let end = line
        .char_indices()
        .find_map(|(i, ch)| {
            if units == cursor {
                Some(i)
            } else {
                units += ch.len_utf16();
                None
            }
        })
        .unwrap_or(line.len());
    let input = &line[..end];
    let mut start = 0;
    let mut quote = None;
    let mut escaped = false;
    for (i, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
        } else if quote.is_none() && ch.is_whitespace() {
            start = i + ch.len_utf8();
        }
    }
    let word = input[start..].trim_matches(['\'', '"']).replace("\\ ", " ");
    let (parent, prefix) = word
        .rsplit_once('/')
        .map(|(a, b)| (format!("{a}/"), b))
        .unwrap_or((String::new(), word.as_str()));
    let directory = if let Some(relative) = parent.strip_prefix("~/") {
        let home = if cfg!(windows) {
            std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        } else {
            std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        };
        home.map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join(relative)
    } else {
        cwd.join(&parent)
    };
    let mut matches = Vec::new();
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(prefix) && (prefix.starts_with('.') || !name.starts_with('.')) {
                let directory = entry.path().is_dir();
                let text = format!("{parent}{name}{}", if directory { "/" } else { "" });
                let text = if text
                    .chars()
                    .any(|c| c.is_whitespace() || "'\"$`;()&|".contains(c))
                {
                    format!("'{}'", text.replace('\'', "'\"'\"'"))
                } else {
                    text
                };
                matches.push(TerminalMatch {
                    text,
                    label: format!("{name}{}", if directory { "/" } else { "" }),
                    detail: if directory {
                        "Directory".into()
                    } else {
                        "File".into()
                    },
                });
            }
        }
    }
    // Only a first word without a folder names a command; `tools/` is a path.
    if start == 0 && parent.is_empty() {
        for path in std::env::split_paths(path_var.unwrap_or_default()) {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(prefix)
                        && (prefix.starts_with('.') || !name.starts_with('.'))
                        && entry.path().is_file()
                    {
                        matches.push(TerminalMatch {
                            text: name.clone(),
                            label: name,
                            detail: "Command".into(),
                        });
                    }
                }
            }
        }
    }
    matches.sort_by(|a, b| a.text.cmp(&b.text));
    matches.dedup_by(|a, b| a.text == b.text);
    matches.truncate(200);
    TerminalCompletion {
        replacement_index: input[..start].encode_utf16().count(),
        replacement_length: cursor - input[..start].encode_utf16().count(),
        matches,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_are_completed_without_executing_input_and_spaces_are_quoted() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("some file.txt"), "").unwrap();
        let result = path_completion("cat so", 6, root.path(), None);
        assert_eq!(result.replacement_index, 4);
        assert_eq!(result.matches[0].text, "'some file.txt'");
    }

    #[test]
    fn a_word_with_a_slash_completes_only_files_of_that_folder() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("tools")).unwrap();
        std::fs::write(root.path().join("tools/lint.py"), "").unwrap();
        std::fs::write(root.path().join("tools/.keepme"), "").unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("2to3-3.12"), "").unwrap();
        std::fs::write(bin.path().join(".DS_Store"), "").unwrap();
        let result = path_completion("tools/", 6, root.path(), Some(bin.path().as_os_str()));
        let texts: Vec<&str> = result.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["tools/lint.py"]);
        assert_eq!(result.replacement_index, 0);
    }

    #[test]
    fn a_command_word_completes_commands_but_not_hidden_entries() {
        let root = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("2to3-3.12"), "").unwrap();
        std::fs::write(bin.path().join(".DS_Store"), "").unwrap();
        let result = path_completion("", 0, root.path(), Some(bin.path().as_os_str()));
        let texts: Vec<&str> = result.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["2to3-3.12"]);
    }

    #[test]
    fn ssh_completes_matching_host_aliases_from_ssh_config() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::write(
            ssh_dir.join("config"),
            "Host prod prod-eu staging\nHost *\n",
        )
        .unwrap();

        let result = ssh_host_completion("ssh pr", 6, home.path()).unwrap();
        let texts: Vec<&str> = result.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(result.replacement_index, 4);
        assert_eq!(result.replacement_length, 2);
        assert_eq!(texts, ["prod", "prod-eu"]);
    }

    #[test]
    fn supports_scp_sftp_mosh_leading_flags_and_user_at_prefix() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::write(ssh_dir.join("config"), "Host prod staging\n").unwrap();

        for line in [
            "ssh -p 2222 pr",
            "ssh -v -l deploy pr",
            "ssh -- pr",
            "scp pr",
            "scp local.txt pr",
            "sftp pr",
            "mosh --port 60001 pr",
            "echo hi && ssh pr",
        ] {
            let result = ssh_host_completion(line, line.len(), home.path()).unwrap();
            let texts: Vec<&str> = result.matches.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, ["prod"], "for line `{line}`");
            assert_eq!(
                result.replacement_index,
                line.len() - 2,
                "for line `{line}`"
            );
            assert_eq!(result.replacement_length, 2, "for line `{line}`");
        }

        let user_at = "ssh deploy@pr";
        let result = ssh_host_completion(user_at, user_at.len(), home.path()).unwrap();
        let texts: Vec<&str> = result.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["prod"]);
        assert_eq!(result.replacement_index, "ssh deploy@".len());
        assert_eq!(result.replacement_length, 2);
    }

    #[test]
    fn resolves_remote_posix_dirs_and_completes_cd_dirs_only_and_path_commands() {
        assert_eq!(
            resolve_remote_posix_dir("/home/alice/repo", "/home/alice", ""),
            "/home/alice/repo"
        );
        assert_eq!(
            resolve_remote_posix_dir("/home/alice/repo", "/home/alice", "src/../crates/"),
            "/home/alice/repo/crates"
        );
        assert_eq!(
            resolve_remote_posix_dir("/tmp", "/home/alice", "~/proj/"),
            "/home/alice/proj"
        );
        assert_eq!(
            resolve_remote_posix_dir("/tmp", "/home/alice", "/var/log/"),
            "/var/log"
        );
        assert_eq!(
            resolve_remote_posix_dir("", "/home/alice", ""),
            "/home/alice"
        );

        let entries = vec![
            ("src".to_owned(), true),
            ("my dir".to_owned(), true),
            ("main.rs".to_owned(), false),
            (".hidden".to_owned(), true),
        ];

        // `cd ` completes directories only, hides dotfiles unless prefixed with `.`, and quotes spaces.
        let cd_word = parse_completion_word("cd ", 3);
        assert!(cd_word.dirs_only);
        assert!(!cd_word.is_first_word);
        let cd_res = complete_remote_entries("cd ", 3, &cd_word, &entries, &[]);
        let cd_texts: Vec<&str> = cd_res.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(cd_texts, ["'my dir/'", "src/"]);
        assert_eq!(cd_res.replacement_index, 3);
        assert_eq!(cd_res.replacement_length, 0);

        // First word merges cached remote PATH commands.
        let cmd_word = parse_completion_word("gi", 2);
        assert!(cmd_word.is_first_word);
        let cmd_res = complete_remote_entries(
            "gi",
            2,
            &cmd_word,
            &entries,
            &["git".to_owned(), "grep".to_owned()],
        );
        let cmd_texts: Vec<&str> = cmd_res.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(cmd_texts, ["git"]);
        assert_eq!(cmd_res.replacement_index, 0);
        assert_eq!(cmd_res.replacement_length, 2);

        // Hidden directories show up when prefix starts with `.`.
        let dot_word = parse_completion_word("cd .", 4);
        let dot_res = complete_remote_entries("cd .", 4, &dot_word, &entries, &[]);
        let dot_texts: Vec<&str> = dot_res.matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(dot_texts, [".hidden/"]);
    }

    #[test]
    fn non_host_arguments_and_non_ssh_commands_fall_back_to_normal_completion() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::write(ssh_dir.join("config"), "Host prod staging\n").unwrap();

        for line in [
            "ssh",
            "cat pr",
            "ssh -",
            "ssh -i ",
            "ssh -F conf",
            "ssh prod ls ",
            "ssh prod:/var/",
            "sftp prod:/tmp/",
        ] {
            assert!(
                ssh_host_completion(line, line.len(), home.path()).is_none(),
                "expected None for `{line}`"
            );
        }
    }

    #[test]
    fn ssh_sessions_never_use_local_shell_completion_script() {
        assert!(!allow_shell_completion(true));
        assert!(allow_shell_completion(false));
    }
}
