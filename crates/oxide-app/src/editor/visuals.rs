//! Bracket matching, bracket pair colorization, and word occurrence highlighting.

use std::ops::Range;

use gpui_kit::Hsla;

use crate::theme::OxidePalette;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BracketPairInfo {
    pub open: Range<usize>,
    pub close: Range<usize>,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BracketMatch {
    pub bracket: Range<usize>,
    pub matching: Range<usize>,
    pub jump_target: usize,
}

/// Returns the Titanium palette colors used to cycle nested bracket pairs by depth.
pub fn bracket_pair_colors(palette: &OxidePalette) -> [Hsla; 4] {
    [
        palette.warning,
        palette.hint,
        palette.text_accent,
        palette.success,
    ]
}

fn matching_closer(open: u8) -> Option<u8> {
    match open {
        b'(' => Some(b')'),
        b'[' => Some(b']'),
        b'{' => Some(b'}'),
        _ => None,
    }
}

fn matching_opener(close: u8) -> Option<u8> {
    match close {
        b')' => Some(b'('),
        b']' => Some(b'['),
        b'}' => Some(b'{'),
        _ => None,
    }
}

fn has_slash_comments(language: &str) -> bool {
    matches!(
        language,
        "rust"
            | "c"
            | "cpp"
            | "java"
            | "typescript"
            | "tsx"
            | "javascript"
            | "go"
            | "css"
            | "scss"
            | "json"
            | "powershell"
            | "swift"
            | "csharp"
            | "proto"
    )
}

fn has_hash_comments(language: &str) -> bool {
    matches!(
        language,
        "python" | "yaml" | "toml" | "bash" | "powershell" | "cmake"
    )
}

fn has_sql_comments(language: &str) -> bool {
    language == "sql"
}

fn has_backtick_strings(language: &str) -> bool {
    matches!(
        language,
        "typescript" | "tsx" | "javascript" | "go" | "bash" | "markdown"
    )
}

fn is_rust_char_literal_end(bytes: &[u8], quote_pos: usize) -> Option<usize> {
    let rest = bytes.get(quote_pos + 1..)?;
    if rest.is_empty() {
        return None;
    }
    if rest[0] == b'\\' {
        let mut i = 2;
        while i < rest.len() && i <= 12 {
            if rest[i] == b'\n' || rest[i] == b'\r' {
                return None;
            }
            if rest[i] == b'\'' {
                return Some(quote_pos + 1 + i + 1);
            }
            i += 1;
        }
        return None;
    }
    // Single UTF-8 character followed by `'`
    let s = std::str::from_utf8(rest).ok()?;
    let ch = s.chars().next()?;
    if ch == '\n' || ch == '\r' || ch == '\'' {
        return None;
    }
    let next_idx = ch.len_utf8();
    if rest.get(next_idx) == Some(&b'\'') {
        Some(quote_pos + 1 + next_idx + 1)
    } else {
        None
    }
}

/// Scans `text` for balanced `()`, `[]`, and `{}` pairs, skipping strings and comments
/// according to `language`.
pub fn scan_brackets(text: &str, language: &str) -> Vec<BracketPairInfo> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut stack: Vec<(u8, usize, usize)> = Vec::new();
    let mut pairs = Vec::new();
    let mut i = 0;

    let slash_comments = has_slash_comments(language);
    let hash_comments = has_hash_comments(language);
    let sql_comments = has_sql_comments(language);
    let backticks = has_backtick_strings(language);
    let skip_strings = !matches!(language, "plaintext" | "diff");

    while i < len {
        let b = bytes[i];

        // Line comments
        if slash_comments && i + 1 < len && b == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if hash_comments && b == b'#' {
            i += 1;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if sql_comments && i + 1 < len && b == b'-' && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Block comments (`/* ... */`, nested in Rust)
        if (slash_comments || sql_comments) && i + 1 < len && b == b'/' && bytes[i + 1] == b'*' {
            let nested_allowed = language == "rust";
            let mut comment_depth = 1usize;
            i += 2;
            while i < len && comment_depth > 0 {
                if nested_allowed && i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    comment_depth += 1;
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    comment_depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Python triple-quoted strings
        if language == "python"
            && i + 2 < len
            && ((b == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"')
                || (b == b'\'' && bytes[i + 1] == b'\'' && bytes[i + 2] == b'\''))
        {
            let quote = b;
            i += 3;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if i + 2 < len
                    && bytes[i] == quote
                    && bytes[i + 1] == quote
                    && bytes[i + 2] == quote
                {
                    i += 3;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Double-quoted strings
        if skip_strings && b == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Single-quoted strings / Rust char literals vs lifetimes
        if skip_strings && b == b'\'' {
            if language == "rust" {
                if let Some(end) = is_rust_char_literal_end(bytes, i) {
                    i = end;
                    continue;
                }
                i += 1;
                continue;
            }
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Backtick strings
        if skip_strings && backticks && b == b'`' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'`' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        if matching_closer(b).is_some() {
            let depth = stack.len();
            stack.push((b, i, depth));
        } else if let Some(expected_open) = matching_opener(b)
            && let Some(pos) = stack
                .iter()
                .rposition(|(open, _, _)| *open == expected_open)
        {
            let (_, open_pos, depth) = stack.remove(pos);
            stack.truncate(pos);
            pairs.push(BracketPairInfo {
                open: open_pos..open_pos + 1,
                close: i..i + 1,
                depth,
            });
        }

        i += 1;
    }

    pairs
}

/// Finds the bracket adjacent to `cursor` and its balanced counterpart, if any.
pub fn find_matching_bracket(text: &str, cursor: usize, language: &str) -> Option<BracketMatch> {
    let pairs = scan_brackets(text, language);
    find_matching_bracket_in_pairs(&pairs, cursor)
}

/// Finds the bracket adjacent to `cursor` in pre-scanned `pairs`.
pub fn find_matching_bracket_in_pairs(
    pairs: &[BracketPairInfo],
    cursor: usize,
) -> Option<BracketMatch> {
    // Prefer the bracket starting at `cursor`, then the bracket ending at `cursor`.
    for pair in pairs {
        if pair.open.start == cursor {
            return Some(BracketMatch {
                bracket: pair.open.clone(),
                matching: pair.close.clone(),
                jump_target: pair.close.start,
            });
        }
        if pair.close.start == cursor {
            return Some(BracketMatch {
                bracket: pair.close.clone(),
                matching: pair.open.clone(),
                jump_target: pair.open.start,
            });
        }
    }
    if cursor > 0 {
        for pair in pairs {
            if pair.open.end == cursor {
                return Some(BracketMatch {
                    bracket: pair.open.clone(),
                    matching: pair.close.clone(),
                    jump_target: pair.close.start,
                });
            }
            if pair.close.end == cursor {
                return Some(BracketMatch {
                    bracket: pair.close.clone(),
                    matching: pair.open.clone(),
                    jump_target: pair.open.start,
                });
            }
        }
    }
    None
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_valid_identifier(word: &str) -> bool {
    !word.is_empty() && word.chars().all(is_ident_char) && word.chars().any(|c| !c.is_ascii_digit())
}

fn word_at_cursor(text: &str, cursor: usize) -> Option<&str> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }

    let before = &text[..cursor];
    let after = &text[cursor..];

    let mut start = cursor;
    for (idx, ch) in before.char_indices().rev() {
        if is_ident_char(ch) {
            start = idx;
        } else {
            break;
        }
    }

    let mut end = cursor;
    for (idx, ch) in after.char_indices() {
        if is_ident_char(ch) {
            end = cursor + idx + ch.len_utf8();
        } else {
            break;
        }
    }

    let word = &text[start..end];
    if is_valid_identifier(word) {
        Some(word)
    } else {
        None
    }
}

/// Finds all whole-word occurrences of the identifier under `selection` (caret or single-word selection).
pub fn find_word_occurrences(text: &str, selection: Range<usize>) -> Vec<Range<usize>> {
    let target = if selection.is_empty() {
        word_at_cursor(text, selection.start)
    } else {
        let start = selection.start.min(text.len());
        let end = selection.end.min(text.len());
        if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Vec::new();
        }
        let selected = &text[start..end];
        if !is_valid_identifier(selected) {
            return Vec::new();
        }
        let left_bounded = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let right_bounded = text[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if left_bounded && right_bounded {
            Some(selected)
        } else {
            None
        }
    };

    let Some(word) = target else {
        return Vec::new();
    };

    let mut occurrences = Vec::new();
    for (idx, _) in text.match_indices(word) {
        let end = idx + word.len();
        let left_ok = text[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let right_ok = text[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if left_ok && right_ok {
            occurrences.push(idx..end);
        }
    }
    occurrences
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_nested_brackets_and_skips_strings_and_comments() {
        let code = r#"
// ignored ( [ {
fn demo<'a>(x: Vec<i32>) {
    let s = "ignored ( ) [ ]";
    let c = ')';
    /* block { [ ( */
    if x.is_empty() {
        println!("{}");
    }
}
"#;
        let pairs = scan_brackets(code, "rust");
        // Expected pairs:
        // 1. `(x: Vec<i32>)` at depth 0
        // 2. `.is_empty()` at depth 1 (inside `{ ... }` of fn demo)
        // 3. `println!("{}");` parens at depth 2 (inside `if ... { ... }`)
        // 4. `if ... { ... }` braces at depth 1
        // 5. `fn demo ... { ... }` braces at depth 0
        assert_eq!(pairs.len(), 5);
        assert!(pairs.iter().all(|p| {
            let o = &code[p.open.clone()];
            let c = &code[p.close.clone()];
            matches!((o, c), ("(", ")") | ("[", "]") | ("{", "}"))
        }));
        assert!(pairs.iter().any(|p| p.depth == 2));
    }

    #[test]
    fn find_matching_bracket_handles_adjacent_and_roundtrip_jump() {
        let code = "fn f(a: [i32; 2]) {}";
        // `(` is at byte 4, matching `)` is at byte 16
        let m = find_matching_bracket(code, 4, "rust").expect("match at opening paren");
        assert_eq!(m.bracket, 4..5);
        assert_eq!(m.matching, 16..17);
        assert_eq!(m.jump_target, 16);

        // Jumping to `jump_target` (16) and jumping again returns to 4.
        let back = find_matching_bracket(code, m.jump_target, "rust").expect("match at closing");
        assert_eq!(back.bracket, 16..17);
        assert_eq!(back.matching, 4..5);
        assert_eq!(back.jump_target, 4);

        // Cursor immediately after `(` (offset 5) also matches.
        let after = find_matching_bracket(code, 5, "rust").expect("match after opening paren");
        assert_eq!(after.matching, 16..17);
    }

    #[test]
    fn find_matching_bracket_ignores_brackets_in_strings_and_comments() {
        let code = "let s = \"(\"; // )\nlet x = 1;";
        let quote_paren = code.find('(').unwrap();
        assert!(find_matching_bracket(code, quote_paren, "rust").is_none());
    }

    #[test]
    fn find_word_occurrences_matches_whole_words_and_clears_on_non_word() {
        let code = "let count = 1;\nlet counter = count + 2;\n// count";
        // Cursor inside first `count` (offset 5)
        let occs = find_word_occurrences(code, 5..5);
        assert_eq!(occs.len(), 3);
        for range in &occs {
            assert_eq!(&code[range.clone()], "count");
        }

        // Single-word selection on `count`
        let sel_occs = find_word_occurrences(code, 4..9);
        assert_eq!(sel_occs, occs);

        // Cursor on whitespace / punctuation clears occurrences
        assert!(find_word_occurrences(code, 10..10).is_empty()); // on `=` surrounded by spaces
        assert!(find_word_occurrences(code, 11..11).is_empty()); // on `=` right edge before space
        assert!(find_word_occurrences(code, 13..13).is_empty()); // on `;` (after `1`, which is digits-only)
    }

    #[test]
    fn bracket_pair_colors_differ_between_dark_and_light_palettes() {
        let dark = bracket_pair_colors(&OxidePalette::dark());
        let light = bracket_pair_colors(&OxidePalette::light());
        assert_ne!(dark, light);
    }
}
