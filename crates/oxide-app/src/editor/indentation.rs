//! Pure indentation, soft-tab, and line-ending helpers for the Code workbench.

use std::ops::Range;

/// Detected line ending style for an open buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

impl LineEnding {
    /// Detect whether `content` uses CRLF (`\r\n`) or LF (`\n`).
    pub fn detect(content: &str) -> Self {
        if content.contains("\r\n") {
            Self::Crlf
        } else {
            Self::Lf
        }
    }

    /// Human-readable status bar label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
        }
    }
}

/// Result of computing an outdent edit over a byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutdentEdit {
    pub byte_range: Range<usize>,
    pub replacement: String,
    pub new_selection: Range<usize>,
}

/// Return the byte range to delete for a soft-tab `Backspace`, or `None` when
/// standard backspace behavior should run.
pub fn soft_tab_backspace_range(
    text: &str,
    cursor_offset: usize,
    tab_size: usize,
) -> Option<Range<usize>> {
    if tab_size == 0 || cursor_offset == 0 || cursor_offset > text.len() {
        return None;
    }
    let line_start = line_start_at(text, cursor_offset);
    let prefix = &text[line_start..cursor_offset];
    if prefix.is_empty() || !prefix.bytes().all(|b| b == b' ') {
        return None;
    }
    let col = prefix.len();
    let remainder = col % tab_size;
    let delete_len = if remainder == 0 { tab_size } else { remainder };
    let delete_len = delete_len.min(col);
    Some((cursor_offset - delete_len)..cursor_offset)
}

/// Return the number of spaces to insert to align to the next tab stop when
/// `cursor_offset` is inside leading spaces (or at column 0), or `None` when
/// standard Tab behavior should run.
pub fn aligned_tab_spaces(text: &str, cursor_offset: usize, tab_size: usize) -> Option<usize> {
    if tab_size == 0 || cursor_offset > text.len() {
        return None;
    }
    let line_start = line_start_at(text, cursor_offset);
    let prefix = &text[line_start..cursor_offset];
    if !prefix.bytes().all(|b| b == b' ') {
        return None;
    }
    let col = prefix.len();
    Some(tab_size - (col % tab_size))
}

/// Compute a single atomic outdent edit covering every line touched by `sel`,
/// handling both full and partial leading indentation while preserving `sel`.
pub fn compute_outdent(
    text: &str,
    sel: Range<usize>,
    tab_size: usize,
    insert_spaces: bool,
) -> Option<OutdentEdit> {
    if tab_size == 0 || sel.start > sel.end || sel.end > text.len() {
        return None;
    }

    let span_start = line_start_at(text, sel.start);
    let mut effective_end = sel.end;
    // When a non-empty selection ends exactly at column 0 of a subsequent line,
    // do not outdent that trailing unselected line.
    if sel.start < sel.end
        && effective_end > span_start
        && text.as_bytes()[effective_end - 1] == b'\n'
    {
        effective_end -= 1;
    }
    let span_end = line_end_with_newline_at(text, effective_end);

    let span = &text[span_start..span_end];
    let mut removals: Vec<(usize, usize)> = Vec::new();
    let mut replacement = String::with_capacity(span.len());
    let mut offset_in_span = 0usize;

    for segment in span.split_inclusive('\n') {
        let abs_line_start = span_start + offset_in_span;
        let remove = removable_indent_bytes(segment, tab_size, insert_spaces);
        removals.push((abs_line_start, remove));
        replacement.push_str(&segment[remove..]);
        offset_in_span += segment.len();
    }

    if removals.iter().all(|&(_, rem)| rem == 0) {
        return None;
    }

    let shift_offset = |off: usize| -> usize {
        let mut removed = 0usize;
        for &(line_start, rem) in &removals {
            if off > line_start {
                removed += (off - line_start).min(rem);
            }
        }
        off.saturating_sub(removed)
    };

    Some(OutdentEdit {
        byte_range: span_start..span_end,
        replacement,
        new_selection: shift_offset(sel.start)..shift_offset(sel.end),
    })
}

/// Convert a UTF-8 byte range in `text` to a UTF-16 code unit range.
pub fn byte_range_to_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let start = range.start.min(text.len());
    let end = range.end.min(text.len());
    let start_utf16 = text[..start].encode_utf16().count();
    let mid_utf16 = text[start..end].encode_utf16().count();
    start_utf16..(start_utf16 + mid_utf16)
}

fn line_start_at(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |idx| idx + 1)
}

fn line_end_with_newline_at(text: &str, offset: usize) -> usize {
    match text[offset..].find('\n') {
        Some(rel) => offset + rel + 1,
        None => text.len(),
    }
}

fn removable_indent_bytes(line: &str, tab_size: usize, insert_spaces: bool) -> usize {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    if insert_spaces {
        if bytes[0] == b' ' {
            bytes
                .iter()
                .take(tab_size)
                .take_while(|&&b| b == b' ')
                .count()
        } else if bytes[0] == b'\t' {
            1
        } else {
            0
        }
    } else if bytes[0] == b'\t' {
        1
    } else if bytes[0] == b' ' {
        bytes
            .iter()
            .take(tab_size)
            .take_while(|&&b| b == b' ')
            .count()
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_lf_and_crlf() {
        assert_eq!(LineEnding::detect("a\nb\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("plain"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\r\nb\r\n"), LineEnding::Crlf);
        assert_eq!(LineEnding::Lf.label(), "LF");
        assert_eq!(LineEnding::Crlf.label(), "CRLF");
    }

    #[test]
    fn soft_tab_backspace_deletes_to_previous_tab_stop() {
        assert_eq!(soft_tab_backspace_range("    ", 4, 4), Some(0..4));
        assert_eq!(soft_tab_backspace_range("        ", 8, 4), Some(4..8));
        assert_eq!(soft_tab_backspace_range("      ", 6, 4), Some(4..6));
        assert_eq!(soft_tab_backspace_range("  foo", 2, 4), Some(0..2));
        assert_eq!(soft_tab_backspace_range("a\n      b", 8, 4), Some(6..8));
    }

    #[test]
    fn soft_tab_backspace_ignores_non_leading_spaces_and_col_zero() {
        assert_eq!(soft_tab_backspace_range("    ", 0, 4), None);
        assert_eq!(soft_tab_backspace_range("a   ", 4, 4), None);
        assert_eq!(soft_tab_backspace_range("  foo  ", 7, 4), None);
        assert_eq!(soft_tab_backspace_range("\t  ", 3, 4), None);
        assert_eq!(soft_tab_backspace_range("()", 1, 4), None);
    }

    #[test]
    fn aligned_tab_spaces_aligns_to_next_tab_stop() {
        assert_eq!(aligned_tab_spaces("", 0, 4), Some(4));
        assert_eq!(aligned_tab_spaces("  foo", 2, 4), Some(2));
        assert_eq!(aligned_tab_spaces("    foo", 4, 4), Some(4));
        assert_eq!(aligned_tab_spaces("     foo", 5, 4), Some(3));
        assert_eq!(aligned_tab_spaces("foo", 3, 4), None);
    }

    #[test]
    fn outdent_removes_partial_and_full_indentation_preserving_selection() {
        // Single line with 2 spaces, collapsed cursor at col 2.
        assert_eq!(
            compute_outdent("  foo\n", 2..2, 4, true),
            Some(OutdentEdit {
                byte_range: 0..6,
                replacement: "foo\n".to_string(),
                new_selection: 0..0,
            })
        );

        // Multi-line with mixed full (6) and partial (2) indentation and mid-line selection.
        let text = "      one\n  two\nthree\n";
        // Select from 'n' in one (7) to 'w' in two (13).
        assert_eq!(
            compute_outdent(text, 7..13, 4, true),
            Some(OutdentEdit {
                byte_range: 0..16,
                replacement: "  one\ntwo\n".to_string(),
                new_selection: 3..7,
            })
        );

        // Selection ending at col 0 of next line does not outdent the next line.
        assert_eq!(
            compute_outdent("  one\n  two\n", 0..6, 4, true),
            Some(OutdentEdit {
                byte_range: 0..6,
                replacement: "one\n".to_string(),
                new_selection: 0..4,
            })
        );

        // No leading whitespace -> None.
        assert_eq!(compute_outdent("foo\nbar\n", 0..5, 4, true), None);

        // Hard tabs & CRLF.
        assert_eq!(
            compute_outdent("\tfoo\r\n\tbar\r\n", 1..8, 4, false),
            Some(OutdentEdit {
                byte_range: 0..12,
                replacement: "foo\r\nbar\r\n".to_string(),
                new_selection: 0..6,
            })
        );
    }

    #[test]
    fn byte_range_to_utf16_handles_multibyte_chars() {
        let text = "🦀ab";
        // '🦀' is 4 UTF-8 bytes, 2 UTF-16 code units.
        assert_eq!(byte_range_to_utf16(text, 4..6), 2..4);
    }
}
