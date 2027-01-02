//! Bracket scanning and matching, skipping strings and comments per language.

use std::ops::Range;

/// Lines longer than this many bytes are not scanned for brackets. A pathological file — a
/// 900 KB single-line JSON log, for example — would otherwise emit tens of thousands of
/// decorations and re-scan the whole line on every change.
pub const LONG_LINE_GUARD_BYTES: usize = 10_000;

/// Returns `true` when any line of `text` (split on `\n`) is longer than
/// [`LONG_LINE_GUARD_BYTES`] bytes.
pub fn text_has_long_lines(text: &str) -> bool {
    text.split('\n')
        .any(|line| line.len() > LONG_LINE_GUARD_BYTES)
}

/// Byte ranges `(line_start, line_end)` of the lines of `text` longer than `max_line_bytes`,
/// where `line_end` is the offset of the terminating `\n` (`text.len()` for the last line).
fn long_line_ranges(text: &str, max_line_bytes: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut line_start = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            if idx - line_start > max_line_bytes {
                ranges.push((line_start, idx));
            }
            line_start = idx + 1;
        }
    }
    if bytes.len() - line_start > max_line_bytes {
        ranges.push((line_start, bytes.len()));
    }
    ranges
}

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

fn is_rust_char_literal_end(text: &str, quote_pos: usize) -> Option<usize> {
    // `text.as_bytes()[quote_pos]` is `b'\''`, so `quote_pos + 1` is always a char
    // boundary and slicing here is O(1) rather than validating the whole remainder.
    let rest = text.get(quote_pos + 1..)?;
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'\\' {
        let mut i = 2;
        while i < bytes.len() && i <= 12 {
            if bytes[i] == b'\n' || bytes[i] == b'\r' {
                return None;
            }
            if bytes[i] == b'\'' {
                return Some(quote_pos + 1 + i + 1);
            }
            i += 1;
        }
        return None;
    }
    // Single UTF-8 character followed by `'`
    let ch = rest.chars().next()?;
    if ch == '\n' || ch == '\r' || ch == '\'' {
        return None;
    }
    let next_idx = ch.len_utf8();
    if bytes.get(next_idx) == Some(&b'\'') {
        Some(quote_pos + 1 + next_idx + 1)
    } else {
        None
    }
}

/// Scans `text` for balanced `()`, `[]`, and `{}` pairs, skipping strings and comments
/// according to `language`. Lines longer than [`LONG_LINE_GUARD_BYTES`] bytes are skipped
/// whole, so pathological files cannot flood the scanner (and its decoration output).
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

    let long_lines = long_line_ranges(text, LONG_LINE_GUARD_BYTES);
    let mut long_line_idx = 0;

    while i < len {
        // Advance past long lines fully behind the scanner, then skip the rest of the long
        // line the scanner has entered (even one a string or comment started inside).
        while long_line_idx < long_lines.len() && long_lines[long_line_idx].1 <= i {
            long_line_idx += 1;
        }
        if long_line_idx < long_lines.len() && i >= long_lines[long_line_idx].0 {
            i = long_lines[long_line_idx].1;
            continue;
        }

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
                if let Some(end) = is_rust_char_literal_end(text, i) {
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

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
    fn rust_char_literal_end_accepts_ascii_multibyte_and_escaped_literals() {
        // A complete literal starting at byte 0 ends one past its closing quote.
        let cases: &[&str] = &[
            r"'a'",
            "'é'",
            "'🦀'",
            r"'\n'",
            r"'\t'",
            r"'\''",
            r"'\u{0}'",
            r"'\u{1f600}'",
            r"'\u{1F600}'",
        ];
        for text in cases {
            assert_eq!(
                is_rust_char_literal_end(text, 0),
                Some(text.len()),
                "{text:?}"
            );
        }
        // The end points just past the quote, not past what follows it.
        assert_eq!(is_rust_char_literal_end("'🦀' + x", 0), Some(6));
    }

    #[test]
    fn rust_char_literal_end_rejects_lifetimes_and_degenerate_quotes() {
        let cases: &[(&str, Option<usize>)] = &[
            (r"'a", None), // lifetime, no closing quote
            (r"'ab'", None),
            (r"'static", None),
            ("''", None),  // empty quote
            ("'", None),   // quote at the very end
            ("'\n", None), // quote followed by a newline
            ("'\r", None), // quote followed by a carriage return
            (r"'\", None), // dangling escape
        ];
        for (text, expected) in cases {
            assert_eq!(is_rust_char_literal_end(text, 0), *expected, "{text:?}");
        }
    }

    #[test]
    fn rust_lifetimes_and_char_literals_pair_exactly() {
        let code = r"fn f<'a>(v: &'a [char]) { let d = ['(', ')', 'é', '🦀', '\n', '\u{1f600}']; }";
        let pairs = scan_brackets(code, "rust");
        assert_eq!(pairs.len(), 4, "{pairs:?}");
        assert!(pairs.iter().all(|p| {
            let o = &code[p.open.clone()];
            let c = &code[p.close.clone()];
            matches!((o, c), ("(", ")") | ("[", "]") | ("{", "}"))
        }));
        // The `(` and `)` inside the array literal stay skipped, so they never pair up.
        let array_open = code.find("['('").unwrap();
        assert!(pairs.iter().any(|p| p.open.start == array_open));
        assert!(
            pairs
                .iter()
                .any(|p| p.depth == 1 && p.open.start == array_open)
        );
    }

    #[test]
    fn text_has_long_lines_flags_only_lines_over_the_guard() {
        // A line of exactly the guard length is not "long"; one byte more is.
        let at_limit = "a".repeat(LONG_LINE_GUARD_BYTES);
        assert!(!text_has_long_lines(&at_limit));
        assert!(!text_has_long_lines(&format!("{at_limit}\nshort line\n")));

        let over_limit = "a".repeat(LONG_LINE_GUARD_BYTES + 1);
        assert!(text_has_long_lines(&over_limit));
        assert!(text_has_long_lines(&format!(
            "fn ok() {{}}\n{over_limit}\nlast\n"
        )));

        // The guard counts bytes, not characters.
        assert!(text_has_long_lines(
            &"é".repeat(LONG_LINE_GUARD_BYTES / 2 + 1)
        ));
        assert!(!text_has_long_lines(&"é".repeat(LONG_LINE_GUARD_BYTES / 2)));
    }

    #[test]
    fn scan_brackets_skips_long_lines_and_keeps_normal_ones() {
        // A line over the guard carries brackets that must not be scanned or emitted.
        let long_line = format!("{}(ignored {{}})\n", "x".repeat(LONG_LINE_GUARD_BYTES + 1));
        let text = format!("fn a() {{}}\n{long_line}fn b() {{}}\n");
        let long_start = "fn a() {}\n".len();
        let long_end = long_start + long_line.len();

        let pairs = scan_brackets(&text, "rust");
        // Only the two short `fn` lines contribute: `()` and `{}` each.
        assert_eq!(pairs.len(), 4, "{pairs:?}");
        for pair in &pairs {
            assert!(
                pair.open.start < long_start || pair.open.start >= long_end,
                "pair {pair:?} was emitted from the long line"
            );
        }
    }

    #[test]
    fn scan_brackets_keeps_stack_intact_across_a_skipped_long_line() {
        // An odd number of quotes on the long line would open a string that swallows the
        // rest of the file without the guard; the guard skips the line whole instead.
        let long_line = format!("{}\"", "x".repeat(LONG_LINE_GUARD_BYTES + 1));
        let text = format!("fn f() {{\n{long_line}\n    let x = g();\n}}\n");
        let pairs = scan_brackets(&text, "rust");
        // `fn f() (...)` and the `{ ... }` body with `g()` at depth 1 — the long line
        // contributes nothing.
        assert_eq!(pairs.len(), 3, "{pairs:?}");
        assert!(pairs.iter().any(|p| p.depth == 1));
    }

    #[test]
    fn scan_brackets_emits_no_pairs_for_a_huge_single_line() {
        // A 900 KB single-line JSON log: the guard skips the line, so neither the scan nor
        // the decorations it feeds pay for its tens of thousands of brackets.
        let chunk = r#"{"ts":1,"msg":"hello","data":{"a":[1,2]},"ok":true},"#;
        let line: String = chunk.repeat(900_000 / chunk.len() + 1);
        assert!(line.len() > 900_000);

        let started = Instant::now();
        let pairs = scan_brackets(&line, "json");
        let elapsed = started.elapsed();
        assert!(pairs.is_empty(), "{} pairs on a guarded line", pairs.len());
        assert!(elapsed.as_millis() < 100, "scan took {elapsed:?}");
    }

    // Scanning must stay linear in file size: re-validating the remainder of the file for
    // every quote turns this 20,000-line input (100,000 lifetimes) into a multi-second scan.
    #[test]
    fn large_rust_file_with_many_lifetimes_pairs_exactly_without_quadratic_slowdown() {
        const LINES: usize = 20_000;
        let mut text = String::with_capacity(LINES * 80);
        for line in 0..LINES {
            text.push_str(&format!(
                "fn f{line}<'a, 'b>(x: &'a [u8], y: &'static str) -> &'b str {{ let v = [1, 2]; }}\n"
            ));
        }

        let started = Instant::now();
        let pairs = scan_brackets(&text, "rust");
        let elapsed = started.elapsed();

        // Per line: `[u8]` (depth 1), `(...)` (depth 0), `[1, 2]` (depth 1), `{...}` (depth 0).
        assert_eq!(pairs.len(), LINES * 4, "{} pairs", pairs.len());
        for (idx, pair) in pairs.iter().enumerate() {
            let (open, close, depth) = match idx % 4 {
                0 | 2 => ("[", "]", 1),
                1 => ("(", ")", 0),
                _ => ("{", "}", 0),
            };
            assert_eq!(&text[pair.open.clone()], open, "pair {idx}");
            assert_eq!(&text[pair.close.clone()], close, "pair {idx}");
            assert_eq!(pair.depth, depth, "pair {idx}");
            assert!(pair.open.start < pair.close.start, "pair {idx}");
        }

        // Measured: ~40ms linear, ~1.4s once the per-quote remainder scan returns.
        assert!(elapsed.as_millis() < 500, "scan took {elapsed:?}");
    }
}
