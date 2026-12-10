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

pub fn complete(
    session: &TerminalSession,
    line: &str,
    cursor: usize,
    cwd: &str,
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
}
