//! Composite completion provider: live LSP (with snippet expansion) when Ready,
//! and ranked buffer-word + language-keyword fallback completions otherwise.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use gpui_kit::component::input::{CompletionProvider, Rope, RopeExt as _};
use gpui_kit::{App, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    InsertTextFormat, Range as LspRange, TextEdit,
};
use oxide_core::LockExt as _;

use super::lsp::OxideLspProvider;
use super::snippets::{ParsedSnippet, parse_snippet};

const MAX_FALLBACK_ITEMS: usize = 50;
const MAX_BUFFER_WORDS: usize = 5_000;
const MAX_SNIPPET_CACHE: usize = 128;

/// Per-tab cache of recently returned expanded snippets, keyed by their expanded plain text.
#[derive(Clone, Default)]
pub struct SnippetRegistry {
    inner: Arc<Mutex<Vec<ParsedSnippet>>>,
}

impl SnippetRegistry {
    pub fn record(&self, parsed: ParsedSnippet) {
        let mut guard = self.inner.lock_recover();
        if let Some(existing) = guard.iter_mut().find(|p| p.text == parsed.text) {
            *existing = parsed;
            return;
        }
        if guard.len() >= MAX_SNIPPET_CACHE {
            guard.remove(0);
        }
        guard.push(parsed);
    }

    pub fn take_matching(&self, text: &str) -> Option<ParsedSnippet> {
        let guard = self.inner.lock_recover();
        guard.iter().rev().find(|p| p.text == text).cloned()
    }

    pub fn snapshot(&self) -> Vec<ParsedSnippet> {
        self.inner.lock_recover().clone()
    }
}

/// Completion provider attached to every text tab in the Code workspace.
///
/// Delegates to `OxideLspProvider` when a language server is `Ready`, and falls
/// back to local buffer-word + language-keyword completions otherwise.
pub struct OxideCompositeCompletionProvider {
    lsp: Option<OxideLspProvider>,
    language: String,
    snippets: SnippetRegistry,
}

impl OxideCompositeCompletionProvider {
    pub fn new(
        lsp: Option<OxideLspProvider>,
        language: impl Into<String>,
        snippets: SnippetRegistry,
    ) -> Self {
        Self {
            lsp,
            language: language.into(),
            snippets,
        }
    }
}

impl CompletionProvider for OxideCompositeCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        if let Some(lsp) = &self.lsp {
            let prefix_range = identifier_prefix_range(text, offset);
            let start_pos = text.offset_to_position(prefix_range.start.min(text.len()));
            let end_pos = text.offset_to_position(prefix_range.end.min(text.len()));
            let task = lsp.completions(text, offset, trigger, window, cx);
            let snippets = self.snippets.clone();
            let executor = cx.background_executor().clone();
            return executor.spawn(async move {
                let mut response = task.await?;
                normalize_snippet_response(
                    &mut response,
                    LspRange::new(start_pos, end_pos),
                    &snippets,
                );
                Ok(response)
            });
        }

        let items = local_fallback_completions(text, offset, &self.language);
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, offset: usize, new_text: &str, cx: &mut App) -> bool {
        if let Some(lsp) = &self.lsp {
            return lsp.is_completion_trigger(offset, new_text, cx);
        }
        is_identifier_trigger(new_text)
    }
}

pub fn is_identifier_trigger(new_text: &str) -> bool {
    !new_text.is_empty()
        && !new_text.contains('\n')
        && !new_text.contains('\r')
        && new_text.chars().all(is_ident_char)
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn identifier_prefix_range(text: &Rope, offset: usize) -> std::ops::Range<usize> {
    let clamped = offset.min(text.len());
    let word_len: usize = text
        .chars_at(clamped)
        .reversed()
        .take_while(|ch| is_ident_char(*ch))
        .map(char::len_utf8)
        .sum();
    (clamped - word_len)..clamped
}

fn normalize_snippet_response(
    response: &mut CompletionResponse,
    prefix_lsp_range: LspRange,
    snippets: &SnippetRegistry,
) {
    let items = match response {
        CompletionResponse::Array(items) => items,
        CompletionResponse::List(list) => &mut list.items,
    };

    for item in items.iter_mut() {
        if item.insert_text_format != Some(InsertTextFormat::SNIPPET) {
            continue;
        }
        let raw_snippet = match item.text_edit.as_ref() {
            Some(CompletionTextEdit::Edit(edit)) => edit.new_text.clone(),
            Some(CompletionTextEdit::InsertAndReplace(edit)) => edit.new_text.clone(),
            None => item
                .insert_text
                .clone()
                .unwrap_or_else(|| item.label.clone()),
        };

        let parsed = parse_snippet(&raw_snippet);
        let expanded = parsed.text.clone();
        snippets.record(parsed);

        match item.text_edit.as_mut() {
            Some(CompletionTextEdit::Edit(edit)) => {
                edit.new_text = expanded;
            }
            Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                edit.new_text = expanded;
            }
            None => {
                item.text_edit = Some(CompletionTextEdit::Edit(TextEdit {
                    range: prefix_lsp_range,
                    new_text: expanded,
                }));
                item.insert_text = None;
            }
        }
        item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
    }
}

/// Computes ranked buffer-word and language-keyword completions for `offset` in `text`.
pub fn local_fallback_completions(
    text: &Rope,
    offset: usize,
    language: &str,
) -> Vec<CompletionItem> {
    let clamped = offset.min(text.len());
    let prefix_range = identifier_prefix_range(text, clamped);
    let prefix = text.slice(prefix_range.clone()).to_string();

    // Find the end of the identifier currently under the cursor so we don't suggest
    // the incomplete token at the cursor unless it appears elsewhere in the buffer.
    let tail_len: usize = text
        .chars_at(clamped)
        .take_while(|ch| is_ident_char(*ch))
        .map(char::len_utf8)
        .sum();
    let active_word_range = prefix_range.start..(clamped + tail_len);

    let full_text = text.to_string();
    let buffer_words = extract_buffer_words(&full_text, &active_word_range);

    let keywords = language_keywords(language);
    let keyword_set: HashSet<&str> = keywords.iter().copied().collect();

    struct Candidate<'a> {
        label: &'a str,
        is_keyword: bool,
        count: usize,
        tier: u8,
    }

    let prefix_lower = prefix.to_ascii_lowercase();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut candidates: Vec<Candidate<'_>> = Vec::new();

    for (word, count) in &buffer_words {
        if !seen.insert(word.as_str()) {
            continue;
        }
        if let Some(tier) = match_tier(word, &prefix, &prefix_lower) {
            candidates.push(Candidate {
                label: word.as_str(),
                is_keyword: keyword_set.contains(word.as_str()),
                count: *count,
                tier,
            });
        }
    }

    for &kw in keywords {
        if !seen.insert(kw) {
            continue;
        }
        if let Some(tier) = match_tier(kw, &prefix, &prefix_lower) {
            candidates.push(Candidate {
                label: kw,
                is_keyword: true,
                count: 0,
                tier,
            });
        }
    }

    candidates.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then_with(|| a.is_keyword.cmp(&b.is_keyword))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.label.len().cmp(&b.label.len()))
            .then_with(|| a.label.cmp(b.label))
    });

    candidates
        .into_iter()
        .take(MAX_FALLBACK_ITEMS)
        .map(|c| CompletionItem {
            label: c.label.to_string(),
            kind: Some(if c.is_keyword {
                CompletionItemKind::KEYWORD
            } else {
                CompletionItemKind::TEXT
            }),
            detail: Some(if c.is_keyword {
                "keyword".to_string()
            } else {
                "buffer".to_string()
            }),
            ..Default::default()
        })
        .collect()
}

fn match_tier(candidate: &str, prefix: &str, prefix_lower: &str) -> Option<u8> {
    if prefix.is_empty() {
        return Some(0);
    }
    if candidate.starts_with(prefix) {
        return Some(0);
    }
    let cand_lower = candidate.to_ascii_lowercase();
    if cand_lower.starts_with(prefix_lower) {
        return Some(1);
    }
    if cand_lower.contains(prefix_lower) {
        return Some(2);
    }
    if is_subsequence(prefix_lower, &cand_lower) {
        return Some(3);
    }
    None
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut hay_chars = haystack.chars();
    for n in needle.chars() {
        if !hay_chars.any(|h| h == n) {
            return false;
        }
    }
    true
}

fn extract_buffer_words(
    text: &str,
    active_word_range: &std::ops::Range<usize>,
) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut start: Option<usize> = None;

    for (idx, ch) in text.char_indices() {
        if is_ident_char(ch) {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            record_word(text, s..idx, active_word_range, &mut counts);
            if counts.len() >= MAX_BUFFER_WORDS {
                break;
            }
        }
    }
    if let Some(s) = start {
        if counts.len() < MAX_BUFFER_WORDS {
            record_word(text, s..text.len(), active_word_range, &mut counts);
        }
    }

    counts.into_iter().collect()
}

fn record_word(
    text: &str,
    range: std::ops::Range<usize>,
    active_word_range: &std::ops::Range<usize>,
    counts: &mut HashMap<String, usize>,
) {
    if range == *active_word_range {
        return;
    }
    let word = &text[range];
    if word.len() < 2 {
        return;
    }
    let Some(first) = word.chars().next() else {
        return;
    };
    if first.is_ascii_digit() {
        return;
    }
    *counts.entry(word.to_string()).or_insert(0) += 1;
}

/// Language keywords for local fallback completions across all supported editor languages.
pub fn language_keywords(language: &str) -> &'static [&'static str] {
    match language {
        "rust" => &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while", "Option", "Result", "Some",
            "None", "Ok", "Err", "Vec", "String", "println!",
        ],
        "python" => &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
            "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
            "return", "try", "while", "with", "yield", "print", "len", "range", "self",
        ],
        "typescript" | "javascript" => &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "implements",
            "import",
            "in",
            "instanceof",
            "interface",
            "let",
            "new",
            "null",
            "of",
            "package",
            "private",
            "protected",
            "public",
            "readonly",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "type",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "yield",
            "console",
        ],
        "c" | "cpp" => &[
            "auto",
            "break",
            "case",
            "char",
            "class",
            "const",
            "constexpr",
            "continue",
            "default",
            "delete",
            "do",
            "double",
            "else",
            "enum",
            "explicit",
            "extern",
            "false",
            "float",
            "for",
            "friend",
            "if",
            "inline",
            "int",
            "long",
            "namespace",
            "new",
            "noexcept",
            "nullptr",
            "operator",
            "override",
            "private",
            "protected",
            "public",
            "return",
            "short",
            "signed",
            "sizeof",
            "static",
            "struct",
            "switch",
            "template",
            "this",
            "throw",
            "true",
            "try",
            "typedef",
            "typename",
            "union",
            "unsigned",
            "using",
            "virtual",
            "void",
            "volatile",
            "while",
        ],
        "go" => &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "fallthrough",
            "false",
            "for",
            "func",
            "go",
            "goto",
            "if",
            "import",
            "interface",
            "map",
            "nil",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "true",
            "type",
            "var",
            "fmt",
            "err",
            "error",
            "string",
            "int",
            "bool",
        ],
        "java" => &[
            "abstract",
            "assert",
            "boolean",
            "break",
            "byte",
            "case",
            "catch",
            "char",
            "class",
            "const",
            "continue",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "extends",
            "false",
            "final",
            "finally",
            "float",
            "for",
            "if",
            "implements",
            "import",
            "instanceof",
            "int",
            "interface",
            "long",
            "new",
            "null",
            "package",
            "private",
            "protected",
            "public",
            "return",
            "short",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "throws",
            "true",
            "try",
            "void",
            "while",
            "String",
        ],
        "bash" => &[
            "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if",
            "in", "local", "readonly", "return", "select", "then", "until", "while", "echo",
            "exit", "source", "true", "false",
        ],
        "powershell" => &[
            "begin", "break", "catch", "class", "continue", "do", "else", "elseif", "end", "enum",
            "exit", "filter", "finally", "for", "foreach", "function", "if", "in", "param",
            "process", "return", "switch", "throw", "try", "until", "while", "true", "false",
            "null",
        ],
        "sql" => &[
            "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE",
            "CREATE", "TABLE", "ALTER", "DROP", "JOIN", "INNER", "LEFT", "RIGHT", "ON", "GROUP",
            "BY", "ORDER", "HAVING", "LIMIT", "OFFSET", "AS", "AND", "OR", "NOT", "NULL", "IS",
            "IN", "EXISTS", "DISTINCT", "COUNT", "PRIMARY", "KEY",
        ],
        "json" => &["true", "false", "null"],
        "toml" => &[
            "true",
            "false",
            "package",
            "dependencies",
            "workspace",
            "version",
            "name",
        ],
        "yaml" => &[
            "true", "false", "null", "yes", "no", "name", "version", "steps", "jobs",
        ],
        "html" => &[
            "div", "span", "section", "header", "footer", "main", "nav", "article", "button",
            "input", "form", "label", "select", "option", "table", "thead", "tbody", "tr", "td",
            "th", "script", "style", "link", "meta", "title", "body", "head", "html", "class",
            "href", "src",
        ],
        "css" | "scss" => &[
            "display",
            "flex",
            "grid",
            "position",
            "relative",
            "absolute",
            "fixed",
            "width",
            "height",
            "margin",
            "padding",
            "border",
            "background",
            "color",
            "font-size",
            "font-weight",
            "justify-content",
            "align-items",
            "gap",
            "overflow",
            "z-index",
            "important",
        ],
        "markdown" => &["TODO", "NOTE", "IMPORTANT", "WARNING", "CAUTION", "TIP"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_ranks_buffer_words_and_keywords_and_excludes_cursor_token() {
        let src = "let alpha_value = 1;\nlet alpha_other = 2;\nalph";
        let rope = Rope::from(src);
        let items = local_fallback_completions(&rope, src.len(), "rust");
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"alpha_value"));
        assert!(labels.contains(&"alpha_other"));
        assert!(!labels.contains(&"alph"));
    }

    #[test]
    fn fallback_includes_language_keywords_for_non_lsp_languages() {
        let src = "fu";
        let rope = Rope::from(src);
        let items = local_fallback_completions(&rope, src.len(), "go");
        assert!(items.iter().any(|i| i.label == "func"));

        let toml_src = "tr";
        let toml_rope = Rope::from(toml_src);
        let toml_items = local_fallback_completions(&toml_rope, toml_src.len(), "toml");
        assert!(toml_items.iter().any(|i| i.label == "true"));
    }
}
