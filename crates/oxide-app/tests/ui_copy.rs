//! A scan of the interface copy in the app's source (spec #770, ticket #791): one vocabulary,
//! sentence case, honest ellipses, and the pointing-hand cursor only over browser links.
//!
//! The scan reads the string literals of `src/` outside its `#[cfg(test)] mod tests` blocks and
//! skips log, panic and assertion lines, whose text the user never sees.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support: a failed unwrap is a test failure"
)]

use std::path::{Path, PathBuf};

/// One string literal of the app's source, with the line it sits on.
struct Literal {
    file: String,
    line: usize,
    text: String,
    source_line: String,
    /// The literal's line and the three before it, where a call that spans lines names its role.
    context: String,
}

impl Literal {
    fn at(&self) -> String {
        format!("{}:{}: {:?}", self.file, self.line, self.text)
    }

    /// Text a person reads: words with a space between them, or a capitalised word.
    fn is_user_text(&self) -> bool {
        let reads_as_words =
            self.text.contains(' ') || self.text.chars().next().is_some_and(char::is_uppercase);
        let internal = [
            "log::",
            "tracing::",
            "debug!",
            "info!",
            "warn!",
            "error!",
            "trace!",
            "panic!",
            "unreachable!",
            "assert",
            ".expect(",
            "#[",
            "///",
            "//!",
        ];
        reads_as_words
            && !internal
                .iter()
                .any(|marker| self.source_line.contains(marker))
    }
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The source of `file` without its unit-test module.
fn production_source(file: &Path) -> String {
    // A Windows checkout ends lines with CRLF.
    let source = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
    match source.find("#[cfg(test)]\nmod tests") {
        Some(cut) => source[..cut].to_string(),
        None => source,
    }
}

/// The string literals of `source`, skipping comments, character literals and raw strings.
fn literals_of(file: &str, source: &str) -> Vec<Literal> {
    let lines: Vec<&str> = source.lines().collect();
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    if bytes[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i += 2;
            }
            b'\'' => {
                // A character literal ('"', '\'', 'x') or a lifetime ('a).
                if bytes.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    while i < bytes.len() && bytes[i] != b'\'' {
                        i += 1;
                    }
                    i += 1;
                } else if bytes.get(i + 2) == Some(&b'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
            }
            b'r' if matches!(bytes.get(i + 1), Some(b'#') | Some(b'"'))
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                let mut hashes = 0;
                let mut j = i + 1;
                while bytes.get(j) == Some(&b'#') {
                    hashes += 1;
                    j += 1;
                }
                if bytes.get(j) != Some(&b'"') {
                    i += 1;
                    continue;
                }
                let close = format!("\"{}", "#".repeat(hashes));
                let start = j + 1;
                let end = source[start..]
                    .find(&close)
                    .map_or(bytes.len(), |e| start + e);
                line += source[i..end].matches('\n').count();
                i = end + close.len();
            }
            b'"' => {
                let start_line = line;
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() && bytes[j] != b'"' {
                    if bytes[j] == b'\\' {
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'\n') {
                        line += 1;
                    }
                    j += 1;
                }
                out.push(Literal {
                    file: file.to_string(),
                    line: start_line,
                    text: source[start..j.min(bytes.len())].to_string(),
                    source_line: lines.get(start_line - 1).unwrap_or(&"").to_string(),
                    context: lines[start_line.saturating_sub(4)..start_line.min(lines.len())]
                        .join("\n"),
                });
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn app_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    source_files(&root, &mut files);
    files.sort();
    files
        .iter()
        .map(|path| {
            let name = path.strip_prefix(&root).unwrap().display().to_string();
            (name, production_source(path))
        })
        .collect()
}

fn user_text() -> Vec<Literal> {
    app_sources()
        .iter()
        .flat_map(|(name, source)| literals_of(name, source))
        .filter(Literal::is_user_text)
        .collect()
}

fn assert_none(rule: &str, offenders: &[String]) {
    assert!(
        offenders.is_empty(),
        "{rule}:\n  {}",
        offenders.join("\n  ")
    );
}

fn contains_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|w| w == word)
}

#[test]
fn the_ui_says_language_server_not_lsp() {
    assert_none(
        "write \"language server\", not \"LSP\"",
        &user_text()
            .iter()
            .filter(|lit| contains_word(&lit.text, "LSP"))
            .map(Literal::at)
            .collect::<Vec<_>>(),
    );
}

#[test]
fn no_tooltip_says_click_to() {
    assert_none(
        "describe the result, not the gesture: no \"Click to…\"",
        &user_text()
            .iter()
            .filter(|lit| lit.text.contains("Click to"))
            .map(Literal::at)
            .collect::<Vec<_>>(),
    );
}

/// Whether `needle` starts somewhere other than the start of `text` or of one of its sentences.
fn appears_mid_sentence(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(at, _)| {
        let before = text[..at].trim_end_matches(' ');
        !(before.is_empty() || before.ends_with(['.', '\n', '?', '!', '·', '←', ':']))
    })
}

#[test]
fn pull_requests_and_the_right_panel_have_one_name_each() {
    let offenders: Vec<String> = user_text()
        .iter()
        .filter(|lit| {
            let text = &lit.text;
            text.contains("Pull Request")
                || contains_word(text, "PR")
                || contains_word(text, "PRs")
                // "Pull requests" names the tab and the list; a sentence writes "pull request".
                || appears_mid_sentence(text, "Pull request ")
                || text.ends_with(" Pull request")
                || text.contains("Issues & ")
                || text.contains("Issues and Pull")
                || text.contains("Issues and PR")
                || text.to_lowercase().contains("right dock")
                || contains_word(text, "Surfaces")
        })
        .map(Literal::at)
        .collect();
    assert_none(
        "write \"Pull requests\" for the tab, \"pull request\" in sentences and \"Issues and pull requests\" for the right panel",
        &offenders,
    );
}

/// Words that keep their capital inside a sentence: product and platform names, Oxide's domain
/// objects and views (GLOSSARY.md), and key names.
const PROPER_NOUNS: &[&str] = &[
    "Oxide",
    "GitHub",
    "Git",
    "CLI",
    "Project",
    "Terminal",
    "Home",
    "Code",
    "Files",
    "Issues",
    "Settings",
    "Quick",
    "Open",
    "Trash",
    "Finder",
    "Explorer",
    "Recycle",
    "Bin",
    "macOS",
    "Linux",
    "Windows",
    "PowerShell",
    "Markdown",
    "Enter",
    "Esc",
    "Shift",
    "Ctrl",
    "Cmd",
    "Alt",
    "Option",
    "Ln",
    "Col",
    "MiB",
    "Pull",
    "Applications",
    "Recheck",
    "Light",
    "Dark",
    "System",
];

/// Whether `line` puts a literal where a label, menu item, button, title, tooltip or placeholder
/// takes its text.
fn is_label_position(line: &str) -> bool {
    [
        ".label(",
        "label: ",
        "label(p,",
        ".tooltip(",
        "Tooltip::new(",
        ".title(",
        "_text(",
        ".placeholder(",
        "group_title(",
        "MenuItem::",
        "menu_item",
        "PopupMenuItem::new(",
        "title_with_shortcut(",
        ".child(\"",
    ]
    .iter()
    .any(|marker| line.contains(marker))
}

/// The capitalised words of `text` that are not the first word of a sentence nor a proper noun.
fn title_case_words(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for sentence in text.split(['.', '?', '!', ':', '·', '\n', '(']) {
        let without_placeholders: String = sentence
            .split('{')
            .map(|part| part.split_once('}').map_or(part, |(_, rest)| rest))
            .collect::<Vec<_>>()
            .join(" ");
        for word in without_placeholders.split_whitespace().skip(1) {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            let mut chars = word.chars();
            let capitalised = chars.next().is_some_and(char::is_uppercase)
                && chars.next().is_some_and(char::is_lowercase);
            let singular = word.strip_suffix('s').unwrap_or(word);
            if capitalised && !PROPER_NOUNS.contains(&word) && !PROPER_NOUNS.contains(&singular) {
                found.push(word.to_string());
            }
        }
    }
    found
}

#[test]
fn labels_menu_items_and_buttons_are_sentence_case() {
    let offenders: Vec<String> = user_text()
        .iter()
        .filter(|lit| is_label_position(&lit.context) || lit.text.ends_with('…'))
        .filter_map(|lit| {
            let words = title_case_words(&lit.text);
            (!words.is_empty()).then(|| format!("{} ({})", lit.at(), words.join(", ")))
        })
        .collect();
    assert_none("write labels in sentence case", &offenders);
}

#[test]
fn routine_messages_end_without_an_exclamation_mark_and_use_one_ellipsis_character() {
    let offenders: Vec<String> = user_text()
        .iter()
        .filter(|lit| {
            (is_label_position(&lit.context) && lit.text.trim_end().ends_with('!'))
                || lit.text.contains("...")
        })
        .map(Literal::at)
        .collect();
    assert_none(
        "no \"!\" in routine feedback, and \"…\" instead of three periods",
        &offenders,
    );
}

/// The calls that open a page in the browser.
const BROWSER_LINK_CALLS: &[&str] = &[
    "open_external_link(",
    "open_link(",
    "open_confirmed_link(",
    "open_terminal_link(",
];

#[test]
fn the_pointing_hand_only_appears_over_links_that_open_a_browser() {
    let mut offenders: Vec<String> = Vec::new();
    for (name, source) in app_sources() {
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if !line.contains("cursor_pointer()") || line.trim_start().starts_with("//") {
                continue;
            }
            // The element's click handler follows in the same builder chain.
            let chain = lines[index..(index + 20).min(lines.len())].join("\n");
            if !BROWSER_LINK_CALLS.iter().any(|call| chain.contains(call)) {
                offenders.push(format!("{name}:{}", index + 1));
            }
        }
    }
    assert_none(
        "in-app commands are buttons: the pointing hand is only for browser links",
        &offenders,
    );
}
