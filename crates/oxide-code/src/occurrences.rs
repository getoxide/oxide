//! Whole-word occurrences of the identifier under the selection.

use std::ops::Range;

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
}
