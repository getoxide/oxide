//! Cosmetic CLI agent detection, embedded icon lookup and the row name read from an agent's window
//! title (ADR-0018, ADR-0028).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliAgent {
    pub id: &'static str,
    pub name: &'static str,
    pub asset_path: &'static str,
}

pub(crate) const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "command", "builtin", "exec", "nohup", "time", "nice",
];
const RUNNERS: &[&str] = &["npx", "pnpx", "bunx", "uvx", "dlx"];
const RUNNER_VALUE_FLAGS: &[&str] = &["-p", "--package", "--from", "-c", "--call"];

pub(crate) fn wrapper_value_flags(wrapper: &str) -> &'static [&'static str] {
    match wrapper {
        "sudo" => &["-u", "-g", "-C", "-D", "-h", "-p", "-U", "-r", "-t"],
        "doas" => &["-u", "-C"],
        "env" => &["-u", "-C", "-S"],
        "nice" => &["-n"],
        _ => &[],
    }
}

fn agent_for_token(token: &str) -> Option<CliAgent> {
    match token {
        "agy" | "antigravity" | "antigravity-cli" | "@google/antigravity" => Some(CliAgent {
            id: "antigravity",
            name: "Antigravity",
            asset_path: "agent-icons/antigravity.svg",
        }),
        "claude" | "claude-cli" | "claude-code" | "@anthropic-ai/claude-code" => Some(CliAgent {
            id: "claude",
            name: "Claude Code",
            asset_path: "agent-icons/claude.svg",
        }),
        "codex" | "codex-cli" | "@openai/codex" => Some(CliAgent {
            id: "codex",
            name: "Codex",
            asset_path: "agent-icons/codex.svg",
        }),
        "gemini" | "gemini-cli" | "@google/gemini-cli" => Some(CliAgent {
            id: "gemini",
            name: "Gemini CLI",
            asset_path: "agent-icons/gemini.svg",
        }),
        "copilot" | "@github/copilot" | "@githubnext/github-copilot-cli" => Some(CliAgent {
            id: "copilot",
            name: "GitHub Copilot",
            asset_path: "agent-icons/copilot.svg",
        }),
        "aider" | "aider-chat" => Some(CliAgent {
            id: "aider",
            name: "Aider",
            asset_path: "agent-icons/aider.png",
        }),
        "opencode" | "opencode-ai" => Some(CliAgent {
            id: "opencode",
            name: "OpenCode",
            asset_path: "agent-icons/opencode.svg",
        }),
        "goose" => Some(CliAgent {
            id: "goose",
            name: "Goose",
            asset_path: "agent-icons/goose.svg",
        }),
        "amp" | "@sourcegraph/amp" => Some(CliAgent {
            id: "amp",
            name: "Amp",
            asset_path: "agent-icons/amp.svg",
        }),
        "agent" | "cursor-agent" | "cursor" => Some(CliAgent {
            id: "cursor",
            name: "Cursor",
            asset_path: "agent-icons/cursor.svg",
        }),
        "cline" => Some(CliAgent {
            id: "cline",
            name: "Cline",
            asset_path: "agent-icons/cline.svg",
        }),
        "droid" => Some(CliAgent {
            id: "droid",
            name: "Factory Droid",
            asset_path: "agent-icons/droid.svg",
        }),
        "kiro" | "kiro-cli" => Some(CliAgent {
            id: "kiro",
            name: "Kiro",
            asset_path: "agent-icons/kiro.svg",
        }),
        "qwen" | "qwen-code" | "@qwen-code/qwen-code" => Some(CliAgent {
            id: "qwen",
            name: "Qwen Code",
            asset_path: "agent-icons/qwen.svg",
        }),
        "vibe" | "mistral-vibe" => Some(CliAgent {
            id: "vibe",
            name: "Mistral Vibe",
            asset_path: "agent-icons/vibe.svg",
        }),
        "pi" | "pi-coding-agent" | "@mariozechner/pi-coding-agent" => Some(CliAgent {
            id: "pi",
            name: "Pi",
            asset_path: "agent-icons/pi.svg",
        }),
        "kimi" | "kimi-cli" => Some(CliAgent {
            id: "kimi",
            name: "Kimi",
            asset_path: "agent-icons/kimi.svg",
        }),
        "crush" => Some(CliAgent {
            id: "crush",
            name: "Crush",
            asset_path: "agent-icons/crush.svg",
        }),
        "roo" | "roo-code" => Some(CliAgent {
            id: "roo",
            name: "Roo Code",
            asset_path: "agent-icons/roo.svg",
        }),
        "kilo" | "kilocode" | "@kilocode/cli" => Some(CliAgent {
            id: "kilo",
            name: "Kilo Code",
            asset_path: "agent-icons/kilo.svg",
        }),
        "auggie" | "augment" | "@augmentcode/auggie" => Some(CliAgent {
            id: "augment",
            name: "Augment",
            asset_path: "agent-icons/augment.svg",
        }),
        "openhands" => Some(CliAgent {
            id: "openhands",
            name: "OpenHands",
            asset_path: "agent-icons/openhands.svg",
        }),
        _ => None,
    }
}

pub(crate) fn normalize_token(raw: &str) -> String {
    let unquoted = raw.trim_matches(|c| c == '"' || c == '\'');
    if unquoted.starts_with('@')
        && let Some(slash) = unquoted.find('/')
    {
        let tail = &unquoted[slash + 1..];
        let trimmed = match tail.find('@') {
            Some(at) => &unquoted[..slash + 1 + at],
            None => unquoted,
        };
        return trimmed.to_ascii_lowercase();
    }
    let base = unquoted
        .split(['/', '\\'])
        .rfind(|seg| !seg.is_empty())
        .unwrap_or("");
    let lower = base.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat"] {
        if let Some(stripped) = lower.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    lower
}

pub(crate) fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Detects common CLI coding agents from a command string for cosmetic icon display.
pub fn detect_cli_agent(command: Option<&str>) -> Option<CliAgent> {
    let command = command?;
    let line = command.lines().find(|l| !l.trim().is_empty())?;
    let segment = line
        .split("||")
        .next()
        .unwrap_or(line)
        .split("&&")
        .next()
        .unwrap_or(line)
        .split(['|', ';', '&'])
        .next()
        .unwrap_or(line)
        .trim_start_matches(|c: char| c.is_whitespace() || c == '(' || c == '{');
    let words: Vec<&str> = segment.split_whitespace().collect();
    let mut index = 0;

    while index < words.len() {
        let word = words[index];
        if is_env_assignment(word) {
            index += 1;
            continue;
        }
        let base = normalize_token(word);
        if WRAPPERS.contains(&base.as_str()) {
            index += 1;
            let value_flags = wrapper_value_flags(&base);
            while index < words.len() && words[index].starts_with('-') {
                index += if value_flags.contains(&words[index]) {
                    2
                } else {
                    1
                };
            }
            continue;
        }
        break;
    }

    let head = words.get(index)?;
    let normalized = normalize_token(head);
    if RUNNERS.contains(&normalized.as_str()) {
        let mut next = index + 1;
        while next < words.len() && words[next].starts_with('-') {
            next += if RUNNER_VALUE_FLAGS.contains(&words[next]) {
                2
            } else {
                1
            };
        }
        let pkg = words
            .get(next)
            .map(|w| normalize_token(w))
            .unwrap_or_default();
        return agent_for_token(&pkg);
    }

    if normalized == "gh"
        && words
            .get(index + 1)
            .is_some_and(|w| w.eq_ignore_ascii_case("copilot"))
    {
        return agent_for_token("copilot");
    }

    if normalized == "q"
        && words
            .get(index + 1)
            .is_some_and(|w| w.eq_ignore_ascii_case("chat"))
    {
        return agent_for_token("kiro");
    }

    agent_for_token(&normalized)
}

/// The agent CLI a process is, from its whole name: a name is not a command line, so one with
/// spaces (`Cursor Helper`) is not split, and the generic `agent` says nothing.
pub fn detect_cli_agent_process(name: &str) -> Option<CliAgent> {
    let name = normalize_token(name);
    (name != "agent").then(|| agent_for_token(&name))?
}

/// Names an agent CLI may put in the window title, and the agent each one means.
const TITLE_NAMES: &[(&str, &str)] = &[
    ("antigravity", "antigravity"),
    ("claude", "claude"),
    ("codex", "codex"),
    ("gemini", "gemini"),
    ("copilot", "copilot"),
    ("aider", "aider"),
    ("opencode", "opencode"),
    ("goose", "goose"),
    ("cursor agent", "cursor"),
    ("qwen", "qwen"),
    ("droid", "droid"),
    ("crush", "crush"),
    ("kimi", "kimi"),
];

/// Text only an agent's own interface prints, and the agent it means.
const SCREEN_MARKS: &[(&str, &str)] = &[
    ("Antigravity CLI", "antigravity"),
    ("Welcome to the Antigravity CLI", "antigravity"),
    ("Welcome to Claude Code", "claude"),
    ("OpenAI Codex", "codex"),
    ("Gemini CLI", "gemini"),
];

/// The longest session name kept from a window title, in characters.
const SESSION_NAME_LIMIT: usize = 80;

/// The name of the session an agent CLI is in, read from the window title it set, or `None` when
/// the title only names the product or the folder (a new or cleared session). Only the agents whose
/// title format is known are read; the title is program output, so it is stripped and bounded.
pub fn session_name(agent: &str, window_title: &str) -> Option<String> {
    let title: String = window_title.chars().filter(|&c| !is_invisible(c)).collect();
    let title = without_status_glyph(title.trim());
    let name = match agent {
        "claude" => (title != "Claude Code").then_some(title)?,
        "codex" => {
            let title = ["[ ! ] Action Required", "[ . ] Action Required"]
                .iter()
                .find_map(|prefix| title.strip_prefix(prefix))
                .map_or(title, |rest| rest.trim_start_matches([' ', '|']));
            // `thread | project`: a lone item is the project folder, not a thread name.
            title.rsplit_once(" | ")?.0
        }
        "opencode" => title.strip_prefix("OC | ")?,
        "antigravity" => (!matches!(title, "Antigravity" | "Antigravity CLI")).then_some(title)?,
        _ => return None,
    };
    let name: String = name.trim().chars().take(SESSION_NAME_LIMIT).collect();
    (!name.is_empty()).then_some(name)
}

/// Control, zero-width and bidirectional characters, which could blank or disguise a row name.
pub(crate) fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// Whether `title` holds `name` as words of its own, not as part of a host, folder or file name.
fn mentions(title: &str, name: &str) -> bool {
    let joins = |c: char| c.is_alphanumeric() || "-_@./\\".contains(c);
    title.match_indices(name).any(|(at, _)| {
        !title[..at].chars().next_back().is_some_and(joins)
            && !title[at + name.len()..].chars().next().is_some_and(joins)
    })
}

/// `title` without the spinner or state symbol agents put before it (`✳`, `◐`, a braille frame).
fn without_status_glyph(title: &str) -> &str {
    match title.split_once(' ') {
        Some((first, rest))
            if first.chars().count() == 1
                && first.chars().all(|c| !c.is_ascii() && !c.is_alphanumeric()) =>
        {
            rest.trim_start()
        }
        _ => title,
    }
}

/// The titles a program set with OSC 0, 1 or 2 (ended by BEL or ST).
fn window_titles(output: &str) -> impl Iterator<Item = &str> {
    output.split("\x1b]").skip(1).filter_map(|rest| {
        let (kind, body) = rest.split_once(';')?;
        if !matches!(kind, "0" | "1" | "2") {
            return None;
        }
        let end = body.find(['\x07', '\x1b']).unwrap_or(body.len());
        Some(&body[..end])
    })
}

/// Recognises an agent CLI from what it printed, whatever the command that started it was
/// called (an alias, a function, a script): the window title it set, or text only its
/// interface shows, drawn by a program that took over the terminal (hid the cursor, turned on
/// bracketed paste or the alternate screen), so a file that merely mentions an agent is not one.
pub fn detect_cli_agent_in_output(output: &str) -> Option<CliAgent> {
    for title in window_titles(output) {
        let title = title.to_ascii_lowercase();
        if let Some((_, id)) = TITLE_NAMES.iter().find(|(name, _)| mentions(&title, name)) {
            return agent_for_token(id);
        }
    }
    let interactive = ["\x1b[?25l", "\x1b[?2004h", "\x1b[?1049h"]
        .iter()
        .any(|seq| output.contains(seq));
    if !interactive {
        return None;
    }
    SCREEN_MARKS
        .iter()
        .find(|(mark, _)| output.contains(mark))
        .and_then(|(_, id)| agent_for_token(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_agents_from_what_they_print() {
        assert_eq!(
            detect_cli_agent_in_output("\x1b]0;✳ Claude Code\x07hello").map(|a| a.id),
            Some("claude")
        );
        assert_eq!(
            detect_cli_agent_in_output("\x1b]2;codex\x1b\\").map(|a| a.id),
            Some("codex")
        );
        assert_eq!(
            detect_cli_agent_in_output("\x1b[?25lWelcome to Claude Code").map(|a| a.id),
            Some("claude")
        );
        assert_eq!(
            detect_cli_agent_in_output(
                "\x1b[?25l\x1b[?2004hAntigravity CLI 1.5.30\nGemini 4 Hydrogen (Medium)"
            )
            .map(|a| a.id),
            Some("antigravity")
        );
        assert_eq!(
            detect_cli_agent_in_output(
                "\x1b[?25lAntigravity CLI 1.5.30\nImport extensions from Gemini CLI"
            )
            .map(|a| a.id),
            Some("antigravity")
        );
        assert_eq!(
            detect_cli_agent_in_output("\x1b[?25l>> auto mode on (shift+tab to cycle)"),
            None
        );
        // A file that only mentions an agent is not one.
        assert_eq!(
            detect_cli_agent_in_output("Welcome to Claude Code, see README"),
            None
        );
        assert_eq!(detect_cli_agent_in_output("\x1b]0;zsh\x07ls"), None);
        // A host, a folder or a file named after an agent is not that agent.
        for title in ["me@claude-box: ~", "~/code/codex", "CLAUDE.md - vim"] {
            let output = format!("\x1b]0;{title}\x07");
            assert_eq!(detect_cli_agent_in_output(&output), None, "{title}");
        }
    }

    #[test]
    fn a_process_is_an_agent_only_by_its_whole_name() {
        let id = |name| detect_cli_agent_process(name).map(|agent| agent.id);

        assert_eq!(id("codex"), Some("codex"));
        assert_eq!(id("claude.exe"), Some("claude"));
        assert_eq!(id("Cursor Helper (Plugin)"), None);
        assert_eq!(id("agent"), None);
    }

    /// The titles below are the ones Claude Code 2.1, Codex 0.167, OpenCode 2.2 and
    /// Antigravity 1.5 printed.
    #[test]
    fn reads_the_session_name_from_each_agents_window_title() {
        let name = |agent, title| session_name(agent, title);
        let some = |name: &str| Some(name.to_string());

        assert_eq!(name("claude", "Claude Code"), None);
        assert_eq!(name("claude", "\u{2733} Claude Code"), None);
        assert_eq!(
            name("claude", "\u{25d0} Login button color"),
            some("Login button color")
        );
        assert_eq!(
            name("claude", "\u{2733} Login button color"),
            some("Login button color")
        );
        assert_eq!(name("claude", "[WIP] login"), some("[WIP] login"));

        // Codex titles are `thread | project`, only `project` while the thread has no name.
        assert_eq!(name("codex", "repo"), None);
        assert_eq!(name("codex", "\u{2819} repo"), None);
        assert_eq!(
            name("codex", "\u{2827} Change login button color | repo"),
            some("Change login button color")
        );
        assert_eq!(name("codex", "A | B | repo"), some("A | B"));
        assert_eq!(
            name("codex", "[ ! ] Action Required | Fix login | repo"),
            some("Fix login")
        );
        assert_eq!(name("codex", "[ . ] Action Required | repo"), None);

        assert_eq!(name("opencode", "OpenCode"), None);
        assert_eq!(
            name("opencode", "OC | Login button color change"),
            some("Login button color change")
        );

        // Antigravity titles are whatever the user's `title` command prints.
        assert_eq!(name("antigravity", ""), None);
        assert_eq!(name("antigravity", "Antigravity CLI"), None);
        assert_eq!(
            name("antigravity", "Login button color"),
            some("Login button color")
        );

        // Other agents' titles are not read, and a title cannot smuggle control characters.
        assert_eq!(name("aider", "anything"), None);
        assert_eq!(name("claude", "a\u{9b}b"), some("ab"));
        assert_eq!(name("claude", "a\u{202e}b\u{200b}"), some("ab"));
        assert_eq!(name("claude", "\u{200b}"), None);
        assert_eq!(name("claude", "a\u{61c}b\u{2028}\u{e0041}"), some("ab"));
        assert_eq!(name("claude", &"x".repeat(500)).map(|n| n.len()), Some(80));
    }

    #[test]
    fn detects_agents_through_wrappers_and_runners() {
        assert_eq!(
            detect_cli_agent(Some("env FOO=1 npx -y @anthropic-ai/claude-code@latest"))
                .map(|a| a.id),
            Some("claude")
        );
        assert_eq!(
            detect_cli_agent(Some("gh copilot suggest")).map(|a| a.id),
            Some("copilot")
        );
        assert_eq!(detect_cli_agent(Some("cargo test")), None);
    }
}
