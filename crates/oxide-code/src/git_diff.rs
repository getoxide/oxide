//! Pure line-level Git diff hunk computation, navigation, peek formatting, and
//! single-hunk revert edits with no I/O or UI dependencies.

use crate::editing::TextEdit;
use crate::indentation::LineEnding;

/// Classification of a single contiguous diff hunk against the baseline (`HEAD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffHunkKind {
    /// New lines were inserted that do not exist in the baseline.
    Added,
    /// Existing baseline lines were replaced with different lines.
    Modified,
    /// Baseline lines were removed with no replacement lines.
    Deleted,
}

/// A contiguous change hunk between the baseline (`HEAD`) and the working buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub kind: DiffHunkKind,
    /// 0-based starting line index in the baseline text.
    pub old_start: usize,
    /// Original baseline lines (without trailing `\r` or `\n`).
    pub old_lines: Vec<String>,
    /// 0-based starting line index in the current buffer.
    ///
    /// For [`DiffHunkKind::Deleted`], this is the insertion boundary line in the
    /// current buffer (where the removed lines used to sit; `0` if deleted from
    /// the top of the file, `current_lines.len()` if deleted from the end).
    pub new_start: usize,
    /// Current buffer lines covered by the hunk (empty for [`DiffHunkKind::Deleted`]).
    pub new_lines: Vec<String>,
}

impl DiffHunk {
    /// 0-based exclusive end line in the current buffer (equals `new_start` for deletions).
    pub fn new_end(&self) -> usize {
        self.new_start.saturating_add(self.new_lines.len())
    }

    /// Short human-readable label for the inline diff peek header.
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            DiffHunkKind::Added => "Added",
            DiffHunkKind::Modified => "Modified",
            DiffHunkKind::Deleted => "Deleted",
        }
    }
}

/// Maximum number of lines on each side for the exact LCS diff table.
/// Above this threshold we fall back to common-prefix/common-suffix hunking
/// to keep memory strictly bounded on huge files.
const MAX_LCS_LINES: usize = 2000;

/// Splits text into logical lines without trailing `\r` or `\n`.
///
/// An empty string yields an empty `Vec`. A trailing newline does not produce a
/// phantom empty line at the end, matching `git diff`.
pub fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect::<Vec<_>>()
        .tap_trim_trailing_empty(text.ends_with('\n'))
}

trait TrimTrailingEmpty<'a> {
    fn tap_trim_trailing_empty(self, ended_with_newline: bool) -> Vec<&'a str>;
}

impl<'a> TrimTrailingEmpty<'a> for Vec<&'a str> {
    fn tap_trim_trailing_empty(mut self, ended_with_newline: bool) -> Vec<&'a str> {
        if ended_with_newline && self.last().is_some_and(|s| s.is_empty()) {
            self.pop();
        }
        self
    }
}

/// Computes diff hunks between an optional `HEAD` baseline and `current` buffer text.
///
/// Line endings (`LF` vs `CRLF`) are normalized during comparison so a working copy
/// with different line endings does not mark unchanged lines as modified.
/// When `baseline` is `None` (untracked or newly added file), all lines of `current`
/// form a single [`DiffHunkKind::Added`] hunk.
pub fn compute_diff_hunks(baseline: Option<&str>, current: &str) -> Vec<DiffHunk> {
    let cur_lines = split_lines(current);
    let Some(base_text) = baseline else {
        if cur_lines.is_empty() {
            return Vec::new();
        }
        return vec![DiffHunk {
            kind: DiffHunkKind::Added,
            old_start: 0,
            old_lines: Vec::new(),
            new_start: 0,
            new_lines: cur_lines.into_iter().map(str::to_owned).collect(),
        }];
    };

    let old_lines = split_lines(base_text);
    if old_lines == cur_lines {
        return Vec::new();
    }

    // Trim common prefix and suffix to shrink the diff core dramatically.
    let mut prefix = 0;
    let min_len = old_lines.len().min(cur_lines.len());
    while prefix < min_len && old_lines[prefix] == cur_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    let max_suffix = min_len - prefix;
    while suffix < max_suffix
        && old_lines[old_lines.len() - 1 - suffix] == cur_lines[cur_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let cur_mid = &cur_lines[prefix..cur_lines.len() - suffix];

    if old_mid.is_empty() && cur_mid.is_empty() {
        return Vec::new();
    }

    // Fast path for pure insert, pure delete, or oversized middle region.
    if old_mid.is_empty()
        || cur_mid.is_empty()
        || old_mid.len().saturating_mul(cur_mid.len()) > MAX_LCS_LINES * MAX_LCS_LINES
    {
        return vec![make_hunk(prefix, old_mid, prefix, cur_mid)];
    }

    // Compute LCS DP table on the trimmed middle slices.
    let m = old_mid.len();
    let n = cur_mid.len();
    let width = n + 1;
    let mut dp = vec![0u32; (m + 1) * width];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * width + j] = if old_mid[i] == cur_mid[j] {
                dp[(i + 1) * width + (j + 1)] + 1
            } else {
                dp[(i + 1) * width + j].max(dp[i * width + (j + 1)])
            };
        }
    }

    // Walk the table to emit contiguous change hunks separated by equal lines.
    let mut hunks = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    let mut hunk_old_start: Option<usize> = None;
    let mut hunk_new_start: Option<usize> = None;
    let mut hunk_old: Vec<&str> = Vec::new();
    let mut hunk_new: Vec<&str> = Vec::new();

    let flush = |hunks: &mut Vec<DiffHunk>,
                 os: &mut Option<usize>,
                 ns: &mut Option<usize>,
                 ho: &mut Vec<&str>,
                 hn: &mut Vec<&str>| {
        if let (Some(old_start), Some(new_start)) = (os.take(), ns.take()) {
            hunks.push(make_hunk(old_start, ho, new_start, hn));
            ho.clear();
            hn.clear();
        }
    };

    while i < m && j < n {
        if old_mid[i] == cur_mid[j] {
            flush(
                &mut hunks,
                &mut hunk_old_start,
                &mut hunk_new_start,
                &mut hunk_old,
                &mut hunk_new,
            );
            i += 1;
            j += 1;
        } else if dp[(i + 1) * width + j] >= dp[i * width + (j + 1)] {
            hunk_old_start.get_or_insert(prefix + i);
            hunk_new_start.get_or_insert(prefix + j);
            hunk_old.push(old_mid[i]);
            i += 1;
        } else {
            hunk_old_start.get_or_insert(prefix + i);
            hunk_new_start.get_or_insert(prefix + j);
            hunk_new.push(cur_mid[j]);
            j += 1;
        }
    }
    while i < m {
        hunk_old_start.get_or_insert(prefix + i);
        hunk_new_start.get_or_insert(prefix + j);
        hunk_old.push(old_mid[i]);
        i += 1;
    }
    while j < n {
        hunk_old_start.get_or_insert(prefix + i);
        hunk_new_start.get_or_insert(prefix + j);
        hunk_new.push(cur_mid[j]);
        j += 1;
    }
    flush(
        &mut hunks,
        &mut hunk_old_start,
        &mut hunk_new_start,
        &mut hunk_old,
        &mut hunk_new,
    );

    hunks
}

fn make_hunk(
    old_start: usize,
    old_lines: &[&str],
    new_start: usize,
    new_lines: &[&str],
) -> DiffHunk {
    let kind = match (old_lines.is_empty(), new_lines.is_empty()) {
        (true, false) => DiffHunkKind::Added,
        (false, true) => DiffHunkKind::Deleted,
        _ => DiffHunkKind::Modified,
    };
    DiffHunk {
        kind,
        old_start,
        old_lines: old_lines.iter().map(|s| (*s).to_owned()).collect(),
        new_start,
        new_lines: new_lines.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// Returns the index of the next or previous hunk relative to `current_line`
/// (0-based), wrapping around at the ends of the file.
pub fn next_hunk_index(hunks: &[DiffHunk], current_line: usize, forward: bool) -> Option<usize> {
    if hunks.is_empty() {
        return None;
    }
    if forward {
        hunks
            .iter()
            .position(|h| h.new_start > current_line)
            .or(Some(0))
    } else {
        hunks
            .iter()
            .rposition(|h| h.new_start < current_line)
            .or(Some(hunks.len() - 1))
    }
}

/// Finds the hunk covering `line` (0-based). For [`DiffHunkKind::Deleted`] hunks,
/// matches the anchor line or the line immediately above it when at EOF.
pub fn hunk_at_line(hunks: &[DiffHunk], line: usize) -> Option<usize> {
    hunks.iter().position(|h| match h.kind {
        DiffHunkKind::Deleted => {
            line == h.new_start || (h.new_start > 0 && line == h.new_start - 1)
        }
        DiffHunkKind::Added | DiffHunkKind::Modified => line >= h.new_start && line < h.new_end(),
    })
}

/// Formats a hunk's lines for display in the inline diff peek panel.
///
/// Original `HEAD` lines carry `'-'`; current lines carry `'+'`.
pub fn format_hunk_peek_lines(hunk: &DiffHunk) -> Vec<(char, String)> {
    let mut out = Vec::with_capacity(hunk.old_lines.len() + hunk.new_lines.len());
    for line in &hunk.old_lines {
        out.push(('-', line.clone()));
    }
    for line in &hunk.new_lines {
        out.push(('+', line.clone()));
    }
    out
}

/// Computes an atomic [`TextEdit`] that reverts `hunk` in `current` back to its
/// `HEAD` baseline lines, preserving the document's line ending style (`LF` / `CRLF`).
pub fn compute_revert_hunk_edit(current: &str, hunk: &DiffHunk) -> Option<TextEdit> {
    let ending = LineEnding::detect(current);
    let eol = ending.as_str();
    let ends_with_newline = current.ends_with('\n');
    let lines = line_byte_ranges(current);

    let (start_byte, end_byte, needs_leading_eol) = match hunk.kind {
        DiffHunkKind::Deleted => {
            if lines.is_empty() {
                (0, 0, false)
            } else if hunk.new_start >= lines.len() {
                let last_end = current.len();
                (last_end, last_end, !ends_with_newline)
            } else {
                (lines[hunk.new_start].0, lines[hunk.new_start].0, false)
            }
        }
        DiffHunkKind::Added | DiffHunkKind::Modified => {
            if hunk.new_lines.is_empty() || hunk.new_start >= lines.len() {
                return None;
            }
            let first = hunk.new_start;
            let last = (hunk.new_start + hunk.new_lines.len() - 1).min(lines.len() - 1);
            let start = lines[first].0;
            let end = lines[last].1;
            // When reverting an `Added` hunk at the very end of a file with no trailing newline,
            // also remove the preceding newline so no stray blank line remains.
            if hunk.kind == DiffHunkKind::Added
                && last + 1 == lines.len()
                && !ends_with_newline
                && first > 0
            {
                let prev_line_end = lines[first - 1].1;
                let prev_content_end = current[..prev_line_end]
                    .trim_end_matches(['\r', '\n'])
                    .len();
                (prev_content_end, end, false)
            } else {
                (start, end, false)
            }
        }
    };

    let mut replacement = String::new();
    if !hunk.old_lines.is_empty() {
        if needs_leading_eol {
            replacement.push_str(eol);
        }
        for (idx, line) in hunk.old_lines.iter().enumerate() {
            if idx > 0 {
                replacement.push_str(eol);
            }
            replacement.push_str(line);
        }
        // Preserve trailing newline when replacing a slice that ended with one,
        // or when inserting before an existing line in the buffer.
        let replaced_ended_with_newline = if start_byte == end_byte {
            hunk.new_start < lines.len() || ends_with_newline
        } else {
            current[start_byte..end_byte].ends_with('\n')
        };
        if replaced_ended_with_newline {
            replacement.push_str(eol);
        }
    }

    let cursor = start_byte.min(current.len());
    Some(TextEdit {
        byte_range: start_byte..end_byte,
        new_selection: cursor..cursor,
        replacement,
    })
}

/// Returns `(start_byte, end_byte_including_eol)` for each logical line in `text`.
fn line_byte_ranges(text: &str) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, idx + 1));
            start = idx + 1;
        }
    }
    if start < text.len() {
        ranges.push((start, text.len()));
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_edit(text: &str, edit: &TextEdit) -> String {
        let mut out = String::with_capacity(text.len() + edit.replacement.len());
        out.push_str(&text[..edit.byte_range.start]);
        out.push_str(&edit.replacement);
        out.push_str(&text[edit.byte_range.end..]);
        out
    }

    #[test]
    fn identical_lf_and_crlf_produce_no_hunks() {
        let base = "alpha\nbeta\ngamma\n";
        let cur = "alpha\r\nbeta\r\ngamma\r\n";
        assert!(compute_diff_hunks(Some(base), cur).is_empty());
    }

    #[test]
    fn untracked_file_is_single_added_hunk() {
        let cur = "line 1\nline 2\n";
        let hunks = compute_diff_hunks(None, cur);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].kind, DiffHunkKind::Added);
        assert_eq!(hunks[0].new_start, 0);
        assert_eq!(hunks[0].new_lines, vec!["line 1", "line 2"]);
        assert!(hunks[0].old_lines.is_empty());
    }

    #[test]
    fn detects_added_modified_and_deleted_hunks() {
        let base = "a\nb\nc\nd\ne\nf\n";
        let cur = "a\nB\nc\ne\ne2\nf\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 3);

        assert_eq!(hunks[0].kind, DiffHunkKind::Modified);
        assert_eq!(hunks[0].new_start, 1);
        assert_eq!(hunks[0].old_lines, vec!["b"]);
        assert_eq!(hunks[0].new_lines, vec!["B"]);

        assert_eq!(hunks[1].kind, DiffHunkKind::Deleted);
        assert_eq!(hunks[1].new_start, 3);
        assert_eq!(hunks[1].old_lines, vec!["d"]);
        assert!(hunks[1].new_lines.is_empty());

        assert_eq!(hunks[2].kind, DiffHunkKind::Added);
        assert_eq!(hunks[2].new_start, 4);
        assert!(hunks[2].old_lines.is_empty());
        assert_eq!(hunks[2].new_lines, vec!["e2"]);
    }

    #[test]
    fn next_hunk_navigation_wraps_forward_and_backward() {
        let base = "a\nb\nc\nd\ne\n";
        let cur = "A\nb\nc\nD\ne\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 2);

        assert_eq!(next_hunk_index(&hunks, 0, true), Some(1));
        assert_eq!(next_hunk_index(&hunks, 3, true), Some(0));
        assert_eq!(next_hunk_index(&hunks, 3, false), Some(0));
        assert_eq!(next_hunk_index(&hunks, 0, false), Some(1));
    }

    #[test]
    fn hunk_at_line_matches_added_modified_and_deleted() {
        let base = "a\nb\nc\nd\n";
        let cur = "a\nB\nd\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunk_at_line(&hunks, 0), None);
        assert_eq!(hunk_at_line(&hunks, 1), Some(0));
        assert_eq!(hunk_at_line(&hunks, 2), None);

        let del_base = "a\nb\nc\n";
        let del_cur = "a\nc\n";
        let del_hunks = compute_diff_hunks(Some(del_base), del_cur);
        assert_eq!(hunk_at_line(&del_hunks, 1), Some(0));
    }

    #[test]
    fn revert_modified_hunk_preserves_crlf() {
        let base = "one\ntwo\nthree\n";
        let cur = "one\r\nTWO\r\nthree\r\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 1);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "one\r\ntwo\r\nthree\r\n");
    }

    #[test]
    fn revert_added_hunk_removes_only_that_hunk() {
        let base = "a\nb\nc\n";
        let cur = "a\nextra\nb\nC\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 2);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "a\nb\nC\n");
    }

    #[test]
    fn revert_deleted_hunk_restores_deleted_lines() {
        let base = "a\nb\nc\n";
        let cur = "a\nc\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].kind, DiffHunkKind::Deleted);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "a\nb\nc\n");
    }

    #[test]
    fn revert_deleted_hunk_at_eof_without_trailing_newline() {
        let base = "a\nb";
        let cur = "a";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 1);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "a\nb");
    }

    #[test]
    fn format_hunk_peek_lines_prefixes_old_and_new() {
        let base = "old\n";
        let cur = "new\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(
            format_hunk_peek_lines(&hunks[0]),
            vec![('-', "old".to_string()), ('+', "new".to_string())]
        );
    }
}
